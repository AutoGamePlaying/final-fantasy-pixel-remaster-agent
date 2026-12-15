//! Story-event lookup of the offline fake game (`docs/migration-plan.md` §2 principles 1–2,
//! §6 M4, §9 first two risks; `docs/rust-plan.md` §2 R2).
//!
//! Corresponds to TypeScript `src/io/sim/events.ts`. It turns "stepped on a cell / pressed
//! confirm in front of an object / entered a map / a battle ended" into the event nodes whose
//! object and event-layer conditions hold for the current flag values. The graph comes from
//! data/script, so the fake game replays the real scripts instead of a hand-written story.
//!
//! An event object is one-off, but the id only goes into `GameState.triggered_events` after its
//! script (including every continuation) has finished; story.rs owns that marking, so a script
//! stopped by an unsupported effect can be retried. NPC scripts stay repeatable. Effects keep the
//! graph's order, with a battle continuation inserted right after its `Encount` instruction; the
//! story executor therefore resumes at `nextIndex` and runs the continuation before the rest.

use std::collections::HashSet;

use ffpr_data::{
    BoundObjectKind, CellTuple, EventEffect, EventNode, EventTrigger, FlagGraph, TriggerMode,
    TriggerObject, Truth, trigger_basis_of, trigger_mode_of,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::effects::{evaluate_event_path, flag_state_of, variable_state_of};
use super::repository::GameRepository;
use super::state::GameState;
use super::types::Facing;
use super::vehicles::travel_mode;

/// Errors returned by [`find_triggered_events`].
///
/// Chinese error messages match `src/io/sim/events.ts` verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct SimEventError(pub String);

impl SimEventError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// What starts an event lookup, matching `SimEventTrigger` in `src/io/sim/events.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum SimEventTrigger {
    Step {
        map_id: i64,
        cell: CellTuple,
        /// An event exit is unconditional once entered; its transport tag must not hide the script.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ignore_transport: Option<bool>,
    },
    Confirm {
        map_id: i64,
        cell: CellTuple,
        facing: Facing,
    },
    MapEnter {
        map_id: i64,
        cell: CellTuple,
    },
    BattleEnd {
        map_id: i64,
        /// The event whose `Encount`/`EncountBoss` started the battle.
        event_id: String,
    },
}

/// Confirm-key trigger passed to [`crate::sim::interactions::interact_at`].
///
/// Matches `ConfirmEventTrigger` in `src/io/sim/events.ts`; `kind` is always `"confirm"` and is
/// implied by the type rather than stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmEventTrigger {
    pub map_id: i64,
    pub cell: CellTuple,
    pub facing: Facing,
}

impl From<ConfirmEventTrigger> for SimEventTrigger {
    fn from(trigger: ConfirmEventTrigger) -> Self {
        Self::Confirm {
            map_id: trigger.map_id,
            cell: trigger.cell,
            facing: trigger.facing,
        }
    }
}

impl From<&ConfirmEventTrigger> for SimEventTrigger {
    fn from(trigger: &ConfirmEventTrigger) -> Self {
        Self::Confirm {
            map_id: trigger.map_id,
            cell: trigger.cell,
            facing: trigger.facing,
        }
    }
}

/// One triggered event node and the filtered effects that should run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggeredEvent {
    pub node: EventNode,
    /// The script in graph order, including continuations inserted after their battle. A
    /// battle-end lookup keeps only the post-battle continuation.
    pub effects: Vec<EventEffect>,
}

/// The cell in front of the party; `interactions.rs` uses the same rule as confirm triggers.
pub fn cell_in_front(cell: CellTuple, facing: Facing) -> CellTuple {
    let (dx, dy) = match facing {
        Facing::Up => (0, -1),
        Facing::Right => (1, 0),
        Facing::Down => (0, 1),
        Facing::Left => (-1, 0),
    };
    [cell[0] + dx, cell[1] + dy]
}

/// Finds the event nodes whose object and availability conditions hold for `trigger`.
pub fn find_triggered_events(
    state: &GameState,
    repository: &GameRepository,
    graph: &FlagGraph,
    trigger: &SimEventTrigger,
) -> Result<Vec<TriggeredEvent>, SimEventError> {
    let (map_id, after_battle, target, event_id) = match trigger {
        SimEventTrigger::Step { map_id, cell, .. } => (*map_id, false, Some(*cell), None),
        SimEventTrigger::Confirm {
            map_id,
            cell,
            facing,
        } => (*map_id, false, Some(cell_in_front(*cell, *facing)), None),
        SimEventTrigger::MapEnter { map_id, cell } => (*map_id, false, Some(*cell), None),
        SimEventTrigger::BattleEnd { map_id, event_id } => {
            (*map_id, true, None, Some(event_id.as_str()))
        }
    };
    if repository.map(map_id).is_none() {
        return Err(SimEventError::new(format!(
            "假游戏找不到地图 {map_id}，不能找触发事件"
        )));
    }
    let snapshot = state.snapshot();
    let flags = flag_state_of(state);
    let variables = variable_state_of(state);
    // BranchByLeader compares the first party slot's character id; scripts use character ids.
    let leader = snapshot
        .party
        .first()
        .and_then(|member| member.character_id);
    let facing = snapshot.position.facing;
    let triggered: HashSet<&str> = snapshot
        .triggered_events
        .iter()
        .map(String::as_str)
        .collect();
    let mut found = Vec::new();
    for node in &graph.nodes {
        if node.map_id != map_id {
            continue;
        }
        if after_battle {
            if event_id != Some(node.id.as_str()) {
                continue;
            }
        } else if target.is_none() || node.cell.is_none() {
            continue;
        }
        let runtime = node
            .entity_id
            .and_then(|entity_id| state.entity_state(node.map_id, entity_id));
        let node_cell = runtime.map(|entity| entity.cell).or(node.cell);
        if !after_battle
            && !matches!((node_cell, target), (Some(left), Some(right)) if same_cell(left, right))
        {
            continue;
        }
        if !after_battle
            && let Some(static_cell) = node.cell
            && !repository.event_active(state, node.map_id, static_cell, node.entity_id)
        {
            continue;
        }
        if !after_battle && is_one_off(repository, node, &triggered) {
            continue;
        }
        if !after_battle && !trigger_mode_matches(state, repository, node, trigger) {
            continue;
        }
        let effective = override_node(state, graph, node)?;
        if evaluate_event_path(
            &effective.availability,
            &flags,
            None,
            &variables,
            Some(facing),
            leader,
        ) != Truth::True
        {
            continue;
        }
        let effects: Vec<EventEffect> = effective
            .effects
            .iter()
            .filter(|effect| {
                if after_battle && !effect.after_battle {
                    return false;
                }
                evaluate_event_path(&effect.path, &flags, None, &variables, Some(facing), leader)
                    != Truth::False
            })
            .cloned()
            .collect();
        if effects.is_empty() {
            continue;
        }
        found.push(TriggeredEvent {
            node: node.clone(),
            effects,
        });
    }
    Ok(found)
}

/// Restore points (healing springs, pots, and free beds) stay repeatable like NPCs: stepping on
/// the Pirate Cave spring (`sc_e_0205`) a second time or retrying a bed after declining still
/// replays the script in the real game.
fn is_repeatable_restore_point(repository: &GameRepository, node: &EventNode) -> bool {
    if node.object_kind != BoundObjectKind::Event {
        return false;
    }
    let Some(node_cell) = node.cell else {
        return false;
    };
    let Some(map) = repository.map(node.map_id) else {
        return false;
    };
    let Some(object) = event_object_of(repository, node) else {
        return false;
    };
    map.restore_points
        .iter()
        .any(|point| same_cell(point.cell, node_cell) && point.object_type == object.object_type)
}

/// 12-13: a door switch re-arms on every map load. Map 193's Init_obj shows both the door
/// collision (entity 29) and the skull switch (entity 11), and sc_e_0206 writes no flag, so the
/// real game lets the party press it again after leaving and coming back. Marking it one-off
/// closed the cave behind the party in chapter 1 segment 2 (heal on 192, then back through 193).
fn is_repeatable_door_switch(repository: &GameRepository, node: &EventNode) -> bool {
    if node.object_kind != BoundObjectKind::Event {
        return false;
    }
    let Some(node_cell) = node.cell else {
        return false;
    };
    let Some(map) = repository.map(node.map_id) else {
        return false;
    };
    map.doors.as_deref().unwrap_or(&[]).iter().any(|door| {
        door.switch.as_ref().is_some_and(|switch| {
            same_cell(switch.cell, node_cell)
                && node
                    .entity_id
                    .is_none_or(|entity_id| switch.entity_id == entity_id)
        })
    })
}

fn is_repeatable(repository: &GameRepository, node: &EventNode) -> bool {
    is_repeatable_restore_point(repository, node) || is_repeatable_door_switch(repository, node)
}

fn is_one_off(repository: &GameRepository, node: &EventNode, triggered: &HashSet<&str>) -> bool {
    if node.object_kind != BoundObjectKind::Event {
        return false;
    }
    if is_repeatable(repository, node) {
        return false;
    }
    triggered.contains(node.id.as_str())
}

/// Mark a one-off event only after its script and all continuations have finished.
pub fn finish_triggered_event(
    state: &GameState,
    node: &EventNode,
    repository: Option<&GameRepository>,
) {
    if node.object_kind != BoundObjectKind::Event {
        return;
    }
    if repository.is_some_and(|repository| is_repeatable(repository, node)) {
        return;
    }
    state.trigger_event(node.id.clone());
}

/// The exported map object behind a graph node, or `None` when the export has no matching row.
pub fn event_object_of(repository: &GameRepository, node: &EventNode) -> Option<EventTrigger> {
    let map = repository.map(node.map_id)?;
    let events: Vec<&EventTrigger> = map
        .events
        .iter()
        .filter(|event| {
            event.script_id == Some(node.script_id) && same_cell_option(event.cell, node.cell)
        })
        .collect();
    if let Some(entity_id) = node.entity_id
        && let Some(exact) = events
            .iter()
            .find(|event| event.entity_id == Some(entity_id))
    {
        return Some((*exact).clone());
    }
    if events.len() == 1 {
        Some(events[0].clone())
    } else {
        None
    }
}

/// How this node starts, from task 40's single data-layer answer. NPC nodes have no
/// `EventTrigger` row, but object_type 6 is the documented confirm-only NPC type.
pub fn trigger_mode_of_node(repository: &GameRepository, node: &EventNode) -> TriggerMode {
    if node.object_kind == BoundObjectKind::Npc {
        return trigger_mode_of(TriggerObject {
            object_type: Some(6),
            script_id: Some(node.script_id),
            inline: false,
            solid: Some(false),
        });
    }
    let Some(object) = event_object_of(repository, node) else {
        return TriggerMode::Unknown;
    };
    trigger_mode_of(&object)
}

fn trigger_mode_matches(
    state: &GameState,
    repository: &GameRepository,
    node: &EventNode,
    trigger: &SimEventTrigger,
) -> bool {
    let mode = trigger_mode_of_node(repository, node);
    if mode == TriggerMode::Unknown {
        let basis = event_object_of(repository, node).map_or_else(
            || "导出数据里找不到对应的事件对象".to_owned(),
            |object| trigger_basis_of(&object),
        );
        state.note(format!(
            "地图 {} 事件「{}」触发方式未知，不触发：{}（脚本 {}）",
            node.map_id, node.object_name, basis, node.script_name
        ));
        return false;
    }
    let ignore_transport = matches!(
        trigger,
        SimEventTrigger::Step {
            ignore_transport: Some(true),
            ..
        }
    );
    if !matches!(trigger, SimEventTrigger::BattleEnd { .. })
        && !ignore_transport
        && !transport_allows(state, repository, node)
    {
        return false;
    }
    match trigger {
        SimEventTrigger::Step { .. } => mode == TriggerMode::Step,
        SimEventTrigger::Confirm { .. } => mode == TriggerMode::Confirm,
        SimEventTrigger::MapEnter { .. } => {
            // Arriving on a stepped event region is a step; an auto event layer runs by itself.
            mode == TriggerMode::Step || mode == TriggerMode::Auto
        }
        SimEventTrigger::BattleEnd { .. } => true,
    }
}

/// `target_transportation_ids` on an event is the same allow-list as on an exit (task 53).
/// Map 189's chocobo-wait event allows only chocobo; walking over it must not dismount the
/// party and strand the bird inside, which made world-map 1→191 unreachable.
fn transport_allows(state: &GameState, repository: &GameRepository, node: &EventNode) -> bool {
    let Some(object) = event_object_of(repository, node) else {
        return true;
    };
    let allowed = object.allowed_transport.as_deref();
    let required = object.requires_vehicle;
    if allowed.is_none() && required.is_none() {
        return true;
    }
    let snapshot = state.snapshot();
    let current = travel_mode(&snapshot);
    if let Some(allowed) = allowed {
        return allowed.iter().any(|kind| kind.as_str() == current.as_str());
    }
    required.is_some_and(|kind| kind.as_str() == current.as_str())
}

/// A `ChangeScriptAtOnTrigger` recorded by effects.rs replaces this object's script on its next
/// trigger. The flag graph does not inline that target, so find its node and use those effects.
fn override_node(
    state: &GameState,
    graph: &FlagGraph,
    node: &EventNode,
) -> Result<EventNode, SimEventError> {
    let Some(script) = state.script_override(&node.id) else {
        return Ok(node.clone());
    };
    let candidates: Vec<&EventNode> = graph
        .nodes
        .iter()
        .filter(|candidate| candidate.map_id == node.map_id && candidate.script_name == script)
        .collect();
    if candidates.is_empty() {
        return Err(SimEventError::new(format!(
            "假游戏换脚本失败：地图 {} 的旗标图里没有脚本 {script} 的节点",
            node.map_id
        )));
    }
    if candidates.len() > 1 {
        return Err(SimEventError::new(format!(
            "假游戏换脚本失败：地图 {} 的脚本 {script} 有 {} 个节点，不能确定",
            node.map_id,
            candidates.len()
        )));
    }
    Ok(candidates[0].clone())
}

const fn same_cell(left: CellTuple, right: CellTuple) -> bool {
    left[0] == right[0] && left[1] == right[1]
}

fn same_cell_option(left: Option<CellTuple>, right: Option<CellTuple>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => same_cell(left, right),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ffpr_data::{
        EffectOccurrence, EventEffect, ItemOperation, PartyOperation, RandomRange, ScriptEffect,
        ScriptEffectPayload, ScriptOperands, StateKind, SysCallMeaning, ValueOperand, always,
    };

    use super::{
        ConfirmEventTrigger, SimEventTrigger, find_triggered_events, finish_triggered_event,
    };
    use crate::sim::effects::{
        ApplyEventEffectsOptions, EventLayers, EventScriptStatus, PendingBattle,
        apply_event_effects,
    };
    use crate::sim::repository::GameRepository;
    use crate::sim::state::GameState;
    use crate::sim::testing::{events_fixture_repository, test_party};
    use crate::sim::types::{
        Facing, FlagEntry, GameScene, GameStateInit, ItemStack, PositionState, VehicleKind,
        VehicleState,
    };

    #[derive(Default)]
    struct StateOptions {
        facing: Option<Facing>,
        flags: Vec<FlagEntry>,
        items: Vec<ItemStack>,
    }

    fn flag(kind: &str, index: i64, value: i64) -> FlagEntry {
        FlagEntry {
            kind: kind.to_owned(),
            index,
            value,
        }
    }

    fn state_at(cell: [i64; 2], options: StateOptions) -> GameState {
        let mut init = GameStateInit::new(PositionState {
            map_id: 10,
            cell,
            layer: Some(1),
            facing: options.facing.unwrap_or(Facing::Down),
        });
        init.party = Some(test_party());
        init.flags = Some(options.flags);
        init.items = Some(options.items);
        GameState::new(init).expect("events test state")
    }

    fn events_state_at(cell: [i64; 2], facing: Facing) -> GameState {
        state_at(
            cell,
            StateOptions {
                facing: Some(facing),
                ..StateOptions::default()
            },
        )
    }

    fn options(repository: &GameRepository) -> ApplyEventEffectsOptions {
        ApplyEventEffectsOptions::new(repository.clone())
    }

    fn event_effect(payload: ScriptEffectPayload) -> EventEffect {
        EventEffect {
            script_name: "sc_test".to_owned(),
            script_location: "test".to_owned(),
            instruction_index: 0,
            path: always(),
            after_battle: false,
            effect: ScriptEffect {
                instruction_index: 0,
                entry_point: 0,
                segment: "Main".to_owned(),
                path: always(),
                occurrence: EffectOccurrence::Unconditional,
                payload,
            },
        }
    }

    fn sys_call_event(name: &str, meaning: SysCallMeaning) -> EventEffect {
        event_effect(ScriptEffectPayload::SysCall {
            name: name.to_owned(),
            meaning,
        })
    }

    fn state_change_event(operation: &str, i_values: &[i64]) -> EventEffect {
        event_effect(ScriptEffectPayload::StateChange {
            operation: operation.to_owned(),
            operands: ScriptOperands {
                i_values: i_values.to_vec(),
                r_values: Vec::new(),
                s_values: Vec::new(),
            },
            puppet: None,
        })
    }

    fn step_trigger(cell: [i64; 2]) -> SimEventTrigger {
        SimEventTrigger::Step {
            map_id: 10,
            cell,
            ignore_transport: None,
        }
    }

    fn confirm_trigger(cell: [i64; 2], facing: Facing) -> ConfirmEventTrigger {
        ConfirmEventTrigger {
            map_id: 10,
            cell,
            facing,
        }
    }

    #[tokio::test]
    async fn a_name_input_sys_call_pauses_the_script_and_exposes_the_default_text() {
        let (repository, _graph) = events_fixture_repository().await;
        let state = events_state_at([2, 2], Facing::Down);
        let effects = vec![
            sys_call_event(
                "名前入力：バッツ",
                SysCallMeaning::NameInput {
                    character: "バッツ".to_owned(),
                },
            ),
            sys_call_event(
                "パーティ加入：レナ",
                SysCallMeaning::Party {
                    operation: PartyOperation::Join,
                    character: "レナ".to_owned(),
                },
            ),
        ];

        let paused = apply_event_effects(&state, &effects, options(&repository))
            .expect("name input should pause");
        assert_eq!(paused.status, EventScriptStatus::Name);
        assert_eq!(paused.next_index, 1);
        assert_eq!(state.snapshot().scene, GameScene::NameInput);
        assert_eq!(state.snapshot().name_input.as_deref(), Some("バッツ"));
        assert_eq!(state.snapshot().party.len(), 1);

        let mut resumed_options = options(&repository);
        resumed_options.start_index = Some(1);
        let resumed = apply_event_effects(&state, &effects, resumed_options)
            .expect("script should continue after name input");
        assert_eq!(resumed.status, EventScriptStatus::Done);
        assert_eq!(state.snapshot().party.len(), 2);
        let joined = &state.snapshot().party[1];
        assert_eq!(joined.character_id, Some(2));
        assert_eq!(joined.name, "蕾娜");
        assert_eq!(joined.job, "自由人");
        assert_eq!(joined.hp, 20);
    }

    #[tokio::test]
    async fn lose_vehicle_disables_the_vehicle_off_map_and_preserves_its_world_cell() {
        let (repository, _graph) = events_fixture_repository().await;
        let state = events_state_at([3, 2], Facing::Down);
        state.set_vehicle(Some(VehicleState {
            kind: VehicleKind::Chocobo,
            map_id: 1,
            cell: [30, 40],
            riding: true,
            enabled: None,
            transportation_id: None,
        }));

        apply_event_effects(
            &state,
            &[state_change_event("LoseVehicle", &[])],
            options(&repository),
        )
        .expect("LoseVehicle should apply");

        assert_eq!(
            state.snapshot().vehicle,
            Some(VehicleState {
                kind: VehicleKind::Chocobo,
                map_id: -1,
                cell: [30, 40],
                riding: false,
                enabled: Some(false),
                transportation_id: None,
            })
        );
    }

    #[tokio::test]
    async fn use_item_consumes_the_scripts_item_just_like_remove_item() {
        let (repository, _graph) = events_fixture_repository().await;
        let state = state_at(
            [2, 2],
            StateOptions {
                facing: Some(Facing::Down),
                items: vec![ItemStack {
                    item_id: 57,
                    count: 2,
                }],
                ..StateOptions::default()
            },
        );
        let effect = event_effect(ScriptEffectPayload::Item {
            operation: ItemOperation::Use,
            item_id: Some(57),
            quantity: Some(1),
        });

        let result = apply_event_effects(&state, &[effect], options(&repository))
            .expect("UseItem should apply");
        assert_eq!(result.status, EventScriptStatus::Done);
        assert_eq!(
            state.snapshot().items,
            vec![ItemStack {
                item_id: 57,
                count: 1
            }]
        );
    }

    #[tokio::test]
    async fn switch_vehicle_active_only_shows_a_cutscene_vehicle_and_keeps_the_partys_vehicle() {
        let (repository, _graph) = events_fixture_repository().await;
        let state = events_state_at([2, 2], Facing::Down);
        let vehicle = VehicleState {
            kind: VehicleKind::Drake,
            map_id: 10,
            cell: [2, 2],
            riding: false,
            enabled: None,
            transportation_id: None,
        };
        state.set_vehicle(Some(vehicle.clone()));

        apply_event_effects(
            &state,
            &[state_change_event("SwitchVehicleActive", &[0])],
            options(&repository),
        )
        .expect("first SwitchVehicleActive");
        assert_eq!(state.snapshot().vehicle, Some(vehicle.clone()));

        apply_event_effects(
            &state,
            &[state_change_event("SwitchVehicleActive", &[1])],
            options(&repository),
        )
        .expect("second SwitchVehicleActive");
        assert_eq!(state.snapshot().vehicle, Some(vehicle));
    }

    #[tokio::test]
    async fn set_random_value_uses_the_inclusive_range_from_the_shared_deterministic_source() {
        let (repository, _graph) = events_fixture_repository().await;
        let state = events_state_at([2, 2], Facing::Down);
        let effect = event_effect(ScriptEffectPayload::VariableWrite {
            variable: ValueOperand::State {
                state_kind: StateKind::Variable,
                name: "AreaLocalVariable".to_owned(),
                index: 1,
            },
            operator: "随机数".to_owned(),
            value: ValueOperand::Unknown {
                name: "随机范围".to_owned(),
            },
            random_range: Some(RandomRange {
                minimum: 0,
                maximum: 5,
            }),
        });
        let mut options = options(&repository);
        options.random_int = Some(Arc::new(|_, _| 5));

        apply_event_effects(&state, &[effect], options).expect("SetRandomValue should apply");
        assert_eq!(state.variable_value("AreaLocalVariable", 1), Some(5));
    }

    #[tokio::test]
    async fn render_airship_flight_and_tutorial_effects_keep_their_non_gameplay_semantics() {
        let (repository, _graph) = events_fixture_repository().await;
        let state = events_state_at([2, 2], Facing::Down);
        let effects = vec![
            state_change_event("ChangeMapRenderArea", &[]),
            state_change_event("AddAirShipRotateChangeTask", &[]),
            state_change_event("AddAirShipMoveTask", &[]),
            state_change_event("StartAirShipAutoManipulate", &[]),
            sys_call_event(
                "チュートリアル：ジョブ",
                SysCallMeaning::Tutorial {
                    topic: "ジョブ".to_owned(),
                },
            ),
        ];

        let result = apply_event_effects(&state, &effects, options(&repository))
            .expect("presentation effects should apply");
        assert_eq!(result.status, EventScriptStatus::Done);
        assert_eq!(state.snapshot().debug.len(), effects.len());
    }

    #[tokio::test]
    async fn stepping_on_a_trigger_cell_returns_the_event_and_applies_its_effects() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at([2, 2], StateOptions::default());

        let events = find_triggered_events(&state, &repository, &graph, &step_trigger([2, 2]))
            .expect("step lookup");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].node.script_name, "sc_e_step");

        let result = apply_event_effects(&state, &events[0].effects, options(&repository))
            .expect("step event should apply");
        assert_eq!(result.status, EventScriptStatus::Done);
        assert_eq!(state.flag_value("ScenarioFlag1", 10), Some(1));
        assert_eq!(
            state
                .snapshot()
                .items
                .iter()
                .find(|item| item.item_id == 50)
                .map(|item| item.count),
            Some(1)
        );
    }

    #[tokio::test]
    async fn confirm_in_front_of_a_door_needs_the_event_layer_to_be_visible() {
        let (repository, graph) = events_fixture_repository().await;
        let hidden = state_at(
            [3, 3],
            StateOptions {
                facing: Some(Facing::Up),
                flags: vec![flag("ScenarioFlag1", 24, 0)],
                ..StateOptions::default()
            },
        );
        assert!(
            find_triggered_events(
                &hidden,
                &repository,
                &graph,
                &SimEventTrigger::Confirm {
                    map_id: 10,
                    cell: [3, 3],
                    facing: Facing::Up,
                }
            )
            .expect("hidden lookup")
            .is_empty()
        );

        let visible = state_at(
            [3, 3],
            StateOptions {
                facing: Some(Facing::Up),
                flags: vec![flag("ScenarioFlag1", 1, 1), flag("ScenarioFlag1", 24, 0)],
                ..StateOptions::default()
            },
        );
        let events = find_triggered_events(
            &visible,
            &repository,
            &graph,
            &SimEventTrigger::Confirm {
                map_id: 10,
                cell: [3, 3],
                facing: Facing::Up,
            },
        )
        .expect("visible lookup");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].node.script_name, "sc_e_door");
    }

    #[tokio::test]
    async fn an_event_layer_disappears_again_when_its_flag_turns_off() {
        let (repository, graph) = events_fixture_repository().await;
        let trigger = SimEventTrigger::Confirm {
            map_id: 10,
            cell: [3, 3],
            facing: Facing::Up,
        };
        let on = state_at(
            [3, 3],
            StateOptions {
                facing: Some(Facing::Up),
                flags: vec![flag("ScenarioFlag1", 1, 1), flag("ScenarioFlag1", 24, 0)],
                ..StateOptions::default()
            },
        );
        assert_eq!(
            find_triggered_events(&on, &repository, &graph, &trigger)
                .expect("on lookup")
                .len(),
            1
        );
        let off = state_at(
            [3, 3],
            StateOptions {
                facing: Some(Facing::Up),
                flags: vec![flag("ScenarioFlag1", 1, 0), flag("ScenarioFlag1", 24, 0)],
                ..StateOptions::default()
            },
        );
        assert!(
            find_triggered_events(&off, &repository, &graph, &trigger)
                .expect("off lookup")
                .is_empty()
        );
    }

    #[tokio::test]
    async fn setting_a_flag_makes_the_next_event_triggerable() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at(
            [5, 5],
            StateOptions {
                facing: Some(Facing::Up),
                ..StateOptions::default()
            },
        );
        assert!(
            find_triggered_events(&state, &repository, &graph, &step_trigger([5, 4]))
                .expect("before lookup")
                .is_empty()
        );

        let first = find_triggered_events(&state, &repository, &graph, &step_trigger([4, 4]))
            .expect("first lookup");
        assert_eq!(first.len(), 1);
        apply_event_effects(&state, &first[0].effects, options(&repository)).expect("first apply");
        assert_eq!(state.flag_value("ScenarioFlag1", 50), Some(1));

        let after = find_triggered_events(
            &state,
            &repository,
            &graph,
            &SimEventTrigger::Confirm {
                map_id: 10,
                cell: [5, 5],
                facing: Facing::Up,
            },
        )
        .expect("after lookup");
        assert_eq!(after.len(), 1);
        apply_event_effects(&state, &after[0].effects, options(&repository)).expect("after apply");
        assert_eq!(state.flag_value("ScenarioFlag1", 51), Some(1));
    }

    #[tokio::test]
    async fn a_one_off_event_is_recorded_and_does_not_trigger_again() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at([2, 4], StateOptions::default());
        let trigger = step_trigger([2, 4]);

        let first =
            find_triggered_events(&state, &repository, &graph, &trigger).expect("first lookup");
        assert_eq!(first.len(), 1);
        apply_event_effects(&state, &first[0].effects, options(&repository)).expect("apply");
        assert_eq!(state.flag_value("ScenarioFlag1", 40), Some(1));
        assert_eq!(
            find_triggered_events(&state, &repository, &graph, &trigger)
                .expect("second lookup")
                .len(),
            1
        );
        finish_triggered_event(&state, &first[0].node, None);

        assert!(
            find_triggered_events(&state, &repository, &graph, &trigger)
                .expect("third lookup")
                .is_empty()
        );
        assert!(
            state
                .snapshot()
                .triggered_events
                .contains(&first[0].node.id)
        );
    }

    #[tokio::test]
    async fn a_choice_stops_the_replay_and_resumes_on_the_selected_branch() {
        let (repository, graph) = events_fixture_repository().await;
        let trigger = confirm_trigger([3, 5], Facing::Up);

        let first = state_at(
            [3, 5],
            StateOptions {
                facing: Some(Facing::Up),
                ..StateOptions::default()
            },
        );
        let events = find_triggered_events(&first, &repository, &graph, &trigger.into())
            .expect("choice lookup");
        assert_eq!(events.len(), 1);
        let effects = events[0].effects.clone();
        let stopped = apply_event_effects(&first, &effects, options(&repository))
            .expect("choice should pause");
        assert_eq!(stopped.status, EventScriptStatus::Choice);
        assert_eq!(stopped.choice.as_ref().map(|choice| choice.mode), Some(2));
        assert_eq!(first.snapshot().scene, GameScene::Choice);
        assert_eq!(first.flag_value("ScenarioFlag1", 31), None);

        let mut true_options = options(&repository);
        true_options.selection = Some(1.into());
        true_options.start_index = Some(stopped.next_index);
        let true_branch = apply_event_effects(&first, &effects, true_options)
            .expect("selected branch should apply");
        assert_eq!(true_branch.status, EventScriptStatus::Done);
        assert_eq!(first.flag_value("ScenarioFlag1", 31), Some(1));
        assert_eq!(first.flag_value("ScenarioFlag1", 30), None);

        let second = state_at(
            [3, 5],
            StateOptions {
                facing: Some(Facing::Up),
                ..StateOptions::default()
            },
        );
        let second_stopped = apply_event_effects(&second, &effects, options(&repository))
            .expect("second choice should pause");
        let mut second_options = options(&repository);
        second_options.selection = Some(0.into());
        second_options.start_index = Some(second_stopped.next_index);
        apply_event_effects(&second, &effects, second_options)
            .expect("second selected branch should apply");
        assert_eq!(second.flag_value("ScenarioFlag1", 30), Some(1));
        assert_eq!(second.flag_value("ScenarioFlag1", 31), None);
    }

    #[tokio::test]
    async fn a_battle_stops_at_the_battle_scene_and_the_after_battle_continuation_runs() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at(
            [3, 3],
            StateOptions {
                facing: Some(Facing::Up),
                flags: vec![flag("ScenarioFlag1", 1, 1), flag("ScenarioFlag1", 24, 0)],
                items: vec![ItemStack {
                    item_id: 44,
                    count: 1,
                }],
            },
        );
        let layers = EventLayers::new();
        let trigger = confirm_trigger([3, 3], Facing::Up);
        let events = find_triggered_events(&state, &repository, &graph, &trigger.into())
            .expect("battle lookup");
        let mut battle_options = options(&repository);
        battle_options.layers = Some(layers.clone());
        let result = apply_event_effects(&state, &events[0].effects, battle_options)
            .expect("battle script should pause");
        assert_eq!(result.status, EventScriptStatus::Battle);
        assert_eq!(
            result.battle,
            Some(PendingBattle {
                group_id: 441,
                boss: true,
                continuation: Some("sc_e_door_after".to_owned()),
            })
        );
        assert_eq!(state.snapshot().scene, GameScene::Battle);
        assert_eq!(state.flag_value("ScenarioFlag1", 24), Some(1));
        assert!(!state.snapshot().items.iter().any(|item| item.item_id == 44));
        let vehicle = state.snapshot().vehicle.expect("ship should be active");
        assert_eq!(vehicle.kind, VehicleKind::Ship);
        assert!(vehicle.riding);
        assert_eq!(result.visible_layers, vec!["ev_lobster".to_owned()]);

        state.set_scene(GameScene::Free);
        let after = find_triggered_events(
            &state,
            &repository,
            &graph,
            &SimEventTrigger::BattleEnd {
                map_id: 10,
                event_id: events[0].node.id.clone(),
            },
        )
        .expect("battle-end lookup");
        assert_eq!(after.len(), 1);
        let mut after_options = options(&repository);
        after_options.layers = Some(layers);
        let continued = apply_event_effects(&state, &after[0].effects, after_options)
            .expect("after-battle continuation should apply");
        assert_eq!(continued.status, EventScriptStatus::Done);
        assert_eq!(state.flag_value("ScenarioFlag1", 25), Some(1));
        assert_eq!(state.snapshot().scene, GameScene::Free);
    }

    #[tokio::test]
    async fn a_script_map_change_moves_the_party_to_the_exported_arrival_point() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at([4, 3], StateOptions::default());

        let events = find_triggered_events(
            &state,
            &repository,
            &graph,
            &SimEventTrigger::Confirm {
                map_id: 10,
                cell: [4, 3],
                facing: Facing::Up,
            },
        )
        .expect("map-change lookup");
        let result = apply_event_effects(&state, &events[0].effects, options(&repository))
            .expect("map change should apply");
        assert_eq!(result.status, EventScriptStatus::Done);
        assert!(result.map_changed);
        assert_eq!(state.snapshot().position.map_id, 11);
        assert_eq!(state.snapshot().position.cell, [2, 2]);
    }

    #[tokio::test]
    async fn a_map_change_without_an_exported_arrival_point_stops_instead_of_guessing() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at([0, 1], StateOptions::default());
        let events = find_triggered_events(&state, &repository, &graph, &step_trigger([0, 1]))
            .expect("missing landing lookup");
        assert_eq!(events[0].node.script_name, "sc_e_missing_landing");
        let error = apply_event_effects(&state, &events[0].effects, options(&repository))
            .expect_err("missing landing should fail");
        assert!(
            error.to_string().contains("落点未知（地图 11 到达点 999）"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn party_join_and_leave_follow_the_scripted_sys_call() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at([3, 4], StateOptions::default());
        let join_trigger = confirm_trigger([3, 4], Facing::Up);
        let join = find_triggered_events(&state, &repository, &graph, &join_trigger.into())
            .expect("join lookup");
        apply_event_effects(&state, &join[0].effects, options(&repository)).expect("party join");
        assert!(
            state
                .snapshot()
                .party
                .iter()
                .any(|member| member.name == "仮想員")
        );

        let leave_trigger = confirm_trigger([4, 4], Facing::Up);
        let leave = find_triggered_events(&state, &repository, &graph, &leave_trigger.into())
            .expect("leave lookup");
        apply_event_effects(&state, &leave[0].effects, options(&repository)).expect("party leave");
        assert!(
            !state
                .snapshot()
                .party
                .iter()
                .any(|member| member.name == "仮想員")
        );
    }

    #[tokio::test]
    async fn leaving_a_character_who_is_not_in_the_party_is_a_no_op_and_the_script_continues() {
        let (repository, _graph) = events_fixture_repository().await;
        let state = state_at([3, 4], StateOptions::default());
        let before = state.snapshot().party;
        let leave = sys_call_event(
            "パーティ離脱：レナ",
            SysCallMeaning::Party {
                operation: PartyOperation::Leave,
                character: "レナ".to_owned(),
            },
        );
        let write = event_effect(ScriptEffectPayload::FlagWrite {
            flag: ValueOperand::State {
                state_kind: StateKind::Flag,
                name: "ScenarioFlag1".to_owned(),
                index: 61,
            },
            value: true,
        });

        let result = apply_event_effects(&state, &[leave, write], options(&repository))
            .expect("leave no-op should not abort");
        assert_eq!(result.status, EventScriptStatus::Done);
        assert_eq!(state.snapshot().party, before);
        assert_eq!(state.flag_value("ScenarioFlag1", 61), Some(1));
    }

    #[tokio::test]
    async fn joining_an_existing_party_member_is_a_no_op_and_the_script_continues() {
        let (repository, _graph) = events_fixture_repository().await;
        let state = state_at([3, 4], StateOptions::default());
        state
            .add_party_member(
                repository
                    .initial_party_member(2)
                    .expect("fixture party member 2"),
            )
            .expect("add member 2");
        let before = state.snapshot().party;
        let join = sys_call_event(
            "パーティ加入：レナ",
            SysCallMeaning::Party {
                operation: PartyOperation::Join,
                character: "レナ".to_owned(),
            },
        );
        let write = event_effect(ScriptEffectPayload::FlagWrite {
            flag: ValueOperand::State {
                state_kind: StateKind::Flag,
                name: "ScenarioFlag1".to_owned(),
                index: 60,
            },
            value: true,
        });

        let result = apply_event_effects(&state, &[join, write], options(&repository))
            .expect("join no-op should not abort");
        assert_eq!(result.status, EventScriptStatus::Done);
        assert_eq!(state.snapshot().party, before);
        assert_eq!(state.flag_value("ScenarioFlag1", 60), Some(1));
    }

    #[tokio::test]
    async fn party_join_rejects_a_character_missing_from_master_data() {
        let (repository, _graph) = events_fixture_repository().await;
        let state = state_at([3, 4], StateOptions::default());
        let unknown = sys_call_event(
            "パーティ加入：未知",
            SysCallMeaning::Party {
                operation: PartyOperation::Join,
                character: "未知".to_owned(),
            },
        );
        let error = apply_event_effects(&state, &[unknown], options(&repository))
            .expect_err("unknown character should fail");
        assert!(error.to_string().contains("没有找到三语名"), "{error}");
    }

    #[tokio::test]
    async fn a_script_can_dismount_the_vehicle_before_another_effect() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at(
            [5, 4],
            StateOptions {
                facing: Some(Facing::Up),
                ..StateOptions::default()
            },
        );
        state.set_vehicle(Some(VehicleState {
            kind: VehicleKind::Ship,
            map_id: 10,
            cell: [5, 4],
            riding: true,
            enabled: None,
            transportation_id: None,
        }));
        let trigger = confirm_trigger([5, 4], Facing::Up);
        let events = find_triggered_events(&state, &repository, &graph, &trigger.into())
            .expect("dismount lookup");
        assert_eq!(events[0].node.script_name, "sc_e_dismount");
        apply_event_effects(&state, &events[0].effects, options(&repository)).expect("dismount");
        assert_eq!(
            state
                .snapshot()
                .vehicle
                .as_ref()
                .map(|vehicle| vehicle.riding),
            Some(false)
        );
    }

    #[tokio::test]
    async fn an_unsupported_effect_stops_with_the_script_name_and_instruction_index() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at([5, 3], StateOptions::default());
        let trigger = confirm_trigger([5, 3], Facing::Up);
        let events = find_triggered_events(&state, &repository, &graph, &trigger.into())
            .expect("bad script lookup");
        assert_eq!(events.len(), 1);
        let error = apply_event_effects(&state, &events[0].effects, options(&repository))
            .expect_err("unsupported effect should fail");
        assert_eq!(
            error.to_string(),
            "假游戏不支持效果 SetEventSkipMode 的事件跳过模式没有可回放的状态（脚本 sc_e_bad 第 0 条）"
        );
    }

    #[tokio::test]
    async fn map_enter_triggers_the_event_on_the_arrival_cell() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at([2, 2], StateOptions::default());
        let events = find_triggered_events(
            &state,
            &repository,
            &graph,
            &SimEventTrigger::MapEnter {
                map_id: 10,
                cell: [2, 2],
            },
        )
        .expect("map-enter lookup");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].node.script_name, "sc_e_step");
    }

    #[tokio::test]
    async fn a_numeric_condition_id_resolves_its_name_through_condition_csv() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at(
            [2, 1],
            StateOptions {
                facing: Some(Facing::Up),
                ..StateOptions::default()
            },
        );
        let trigger = confirm_trigger([2, 1], Facing::Up);
        let events = find_triggered_events(&state, &repository, &graph, &trigger.into())
            .expect("condition lookup");
        assert_eq!(events[0].node.script_name, "sc_e_condition_number");
        apply_event_effects(&state, &events[0].effects, options(&repository))
            .expect("add condition");
        assert_eq!(
            state.snapshot().party[0].statuses,
            vec!["无法战斗".to_owned()]
        );
    }

    #[tokio::test]
    async fn an_unknown_numeric_condition_keeps_its_number_and_notes_it_in_debug() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at(
            [3, 1],
            StateOptions {
                facing: Some(Facing::Up),
                ..StateOptions::default()
            },
        );
        let trigger = confirm_trigger([3, 1], Facing::Up);
        let events = find_triggered_events(&state, &repository, &graph, &trigger.into())
            .expect("condition lookup");
        apply_event_effects(&state, &events[0].effects, options(&repository))
            .expect("add unknown condition");
        assert_eq!(
            state.snapshot().party[0].statuses,
            vec!["状态999".to_owned()]
        );
        assert!(
            state
                .snapshot()
                .debug
                .iter()
                .any(|note| note.contains("没有编号 999")),
            "debug should explain the missing condition name"
        );
    }

    #[tokio::test]
    async fn remove_condition_with_a_numeric_id_clears_that_condition() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at(
            [2, 1],
            StateOptions {
                facing: Some(Facing::Up),
                ..StateOptions::default()
            },
        );
        let add_trigger = confirm_trigger([2, 1], Facing::Up);
        let add = find_triggered_events(&state, &repository, &graph, &add_trigger.into())
            .expect("add lookup");
        apply_event_effects(&state, &add[0].effects, options(&repository)).expect("add condition");
        state.move_to([4, 1]);
        let remove_trigger = confirm_trigger([4, 1], Facing::Up);
        let remove = find_triggered_events(&state, &repository, &graph, &remove_trigger.into())
            .expect("remove lookup");
        assert_eq!(remove[0].node.script_name, "sc_e_remove_condition_number");
        apply_event_effects(&state, &remove[0].effects, options(&repository))
            .expect("remove condition");
        assert!(state.snapshot().party[0].statuses.is_empty());
    }

    #[tokio::test]
    async fn set_vehicle_places_the_named_transportation_at_its_exported_cell() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at(
            [2, 2],
            StateOptions {
                facing: Some(Facing::Up),
                ..StateOptions::default()
            },
        );
        let trigger = confirm_trigger([2, 2], Facing::Up);
        let events = find_triggered_events(&state, &repository, &graph, &trigger.into())
            .expect("vehicle lookup");
        assert_eq!(events[0].node.script_name, "sc_e_set_vehicle");
        apply_event_effects(&state, &events[0].effects, options(&repository)).expect("SetVehicle");
        assert_eq!(
            state.snapshot().vehicle,
            Some(VehicleState {
                kind: VehicleKind::Airship,
                map_id: 10,
                cell: [4, 5],
                riding: false,
                enabled: Some(true),
                transportation_id: Some(Some(12)),
            })
        );
    }

    #[tokio::test]
    async fn on_the_vehicle_makes_the_party_ride_the_vehicle_it_stands_on() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at(
            [3, 2],
            StateOptions {
                facing: Some(Facing::Up),
                ..StateOptions::default()
            },
        );
        state.set_vehicle(Some(VehicleState {
            kind: VehicleKind::Ship,
            map_id: 10,
            cell: [3, 1],
            riding: false,
            enabled: None,
            transportation_id: None,
        }));
        let trigger = confirm_trigger([3, 2], Facing::Up);
        let events = find_triggered_events(&state, &repository, &graph, &trigger.into())
            .expect("vehicle lookup");
        assert_eq!(events[0].node.script_name, "sc_e_on_vehicle");
        apply_event_effects(&state, &events[0].effects, options(&repository))
            .expect("OnTheVehicle");
        assert_eq!(
            state
                .snapshot()
                .vehicle
                .as_ref()
                .map(|vehicle| vehicle.riding),
            Some(true)
        );
    }

    #[tokio::test]
    async fn remove_gil_subtracts_the_scripted_amount_without_going_negative() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at(
            [4, 2],
            StateOptions {
                facing: Some(Facing::Up),
                ..StateOptions::default()
            },
        );
        state.add_money(100).expect("add money");
        let trigger = confirm_trigger([4, 2], Facing::Up);
        let events = find_triggered_events(&state, &repository, &graph, &trigger.into())
            .expect("gil lookup");
        assert_eq!(events[0].node.script_name, "sc_e_remove_gil");
        apply_event_effects(&state, &events[0].effects, options(&repository)).expect("RemoveGil");
        assert_eq!(state.snapshot().money, 60);
    }
}
