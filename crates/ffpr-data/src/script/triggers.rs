//! The one place that decides how a map event object is started (`docs/migration-plan.md` §2
//! principle 2: game data is the skeleton).
//!
//! Corresponds to `src/data/script/triggers.ts`. The fake game and the submit gate used to infer
//! this separately; they now read this answer instead.
//!
//! FF5 evidence (all exported event objects, `.deps` not in the repository):
//! - `object_type` 5: 425 objects, 422 carry `collision=true`; doors/switches are examined with
//!   the confirm button, never by walking onto their cell.
//! - `object_type` 2: 957 objects, none sets `collision`; they are event regions triggered by the
//!   party stepping onto the cell.
//! - `object_type` 6: NPCs, talked to with the confirm button.
//! - `object_type` 10: decorative puppets, except the scripted ones (bosses, crystal shards, ...);
//!   the scripted ones carry `collision=true` or are examined like an item.
//! - `object_type` 0: event-layer markers with no script; the map script activates the layer with
//!   `SetEntities`/`Call` after a map change, so nothing is stepped on or confirmed.
//! - `object_type` 28: percentage encounter regions (`percentage`/`percentage_rate`), stepped on.
//!
//! Object types not listed, and objects with no script, stay `Unknown`: no nearest behaviour is
//! invented.
//!
//! 11-24 live map 192 (9,11): the restore spring is an `Event` object with `object_type` 2,
//! `action_id` 2 (`RunScript`), no collision, and the live entity reports the same `RunScript`.
//! `action_id` says which action runs, not when it runs; the trigger comes from `object_type` 2
//! plus the absence of collision, so the party steps onto the cell. A save/restore marker only
//! keeps the cell and `object_type`, so the same-cell event row supplies `script_id`/`collision`.
//!
//! 11-25 live map 39 (4,9) `ベッド頭(左)`: decompiled `MapConstants.ObjectType` defines 10 as
//! `AnimEntity` (`PropertyDefaultAnimEntity` / `FieldMapObjectAnimDefault`), and
//! `EventActionDefine.NoneActionId` / `action.csv` define `action_id=0` as no action
//! (`2=RunScript`). Of all 397 `object_type=10` objects in FF5, 386 (including all 24 `ベッド頭`
//! overlays) have `action_id=0`, `script_id=0`, `collision=false` and cannot be triggered; 0 are
//! sleepable beds. Real FF5 free beds are scripted `object_type=5` (`Entity`, `collision=true`,
//! confirm) or `object_type=2` (`Event`, step) running `Select` (`MSG_SYSTEM_099`/`100`, yes/no)
//! -> `Branch(MessageSelection=0)` -> `RemoveCondition(0)` + `RecoveryHP` + `RecoveryMP`
//! (`Last.Interpreter.Instructions.External.Misc.RecoveryHP`/`RecoveryMP`, full HP/MP/status,
//! free).

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::export::{CellTuple, EventTrigger, Marker};

use super::bindings::BoundObjectKind;
use super::cfg::{Condition, PathCondition, PathNode, StateKind, ValueOperand};
use super::effects::ScriptEffectPayload;
use super::graph::{EventEffect, FlagGraph};

/// How a map event object starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TriggerMode {
    Step,
    Confirm,
    Auto,
    Unknown,
}

impl TriggerMode {
    /// Returns the canonical wire string matching TypeScript `TriggerMode`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Step => "step",
            Self::Confirm => "confirm",
            Self::Auto => "auto",
            Self::Unknown => "unknown",
        }
    }
}

/// Subset of [`EventTrigger`] fields used to classify trigger semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerObject {
    pub object_type: Option<i64>,
    pub script_id: Option<i64>,
    pub inline: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solid: Option<bool>,
}

impl From<&TriggerObject> for TriggerObject {
    fn from(value: &TriggerObject) -> Self {
        *value
    }
}

impl From<&EventTrigger> for TriggerObject {
    fn from(event: &EventTrigger) -> Self {
        Self {
            object_type: event.object_type,
            script_id: event.script_id,
            inline: event.inline,
            solid: event.solid.flatten(),
        }
    }
}

impl From<EventTrigger> for TriggerObject {
    fn from(event: EventTrigger) -> Self {
        Self::from(&event)
    }
}

/// What a save/restore marker exports: its cell and Tiled `object_type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerPoint {
    pub cell: CellTuple,
    pub object_type: Option<i64>,
}

impl From<&TriggerPoint> for TriggerPoint {
    fn from(value: &TriggerPoint) -> Self {
        *value
    }
}

impl From<&Marker> for TriggerPoint {
    fn from(marker: &Marker) -> Self {
        Self {
            cell: marker.cell,
            object_type: marker.object_type,
        }
    }
}

impl From<Marker> for TriggerPoint {
    fn from(marker: Marker) -> Self {
        Self::from(&marker)
    }
}

/// Script-derived recovery behavior of a restore point (e.g. healing pot, spring, or free bed).
///
/// Every field comes from the bound script's [`FlagGraph`] effects rather than object names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestorePointBehavior {
    pub restores_hp: bool,
    pub restores_mp: bool,
    pub clears_conditions: bool,
    pub has_choice: bool,
    /// Unique `MessageSelection` index leading to HP/MP recovery, or `None` (`null`) if absent or
    /// ambiguous.
    pub choice_index: Option<i64>,
    /// Scripted `RemoveGil` cost on a recovery path; `Some(0)` when free, `None` (`null`) when
    /// unreadable/ambiguous.
    pub cost_gil: Option<i64>,
    pub basis: String,
}

fn has_script(event: TriggerObject) -> bool {
    event.inline || event.script_id.is_some_and(|id| id > 0)
}

fn format_object_type(object_type: Option<i64>) -> String {
    object_type.map_or_else(|| "?".to_owned(), |value| value.to_string())
}

/// How the object starts.
///
/// `Confirm` means stand in front and press the action button; `Step` means walking onto the
/// object's cell; `Auto` means a map change runs the layer by itself.
pub fn trigger_mode_of(event: impl Into<TriggerObject>) -> TriggerMode {
    let event = event.into();
    let Some(object_type) = event.object_type else {
        return TriggerMode::Unknown;
    };
    if object_type == 0 {
        return if has_script(event) {
            TriggerMode::Unknown
        } else {
            TriggerMode::Auto
        };
    }
    // Without a script the object is a collision/dressing placeholder, not an interactable.
    if !has_script(event) {
        return TriggerMode::Unknown;
    }
    // A solid object can never be stepped on; the player examines it from a neighbour.
    if event.solid == Some(true) {
        return TriggerMode::Confirm;
    }
    match object_type {
        5 | 6 | 10 => TriggerMode::Confirm,
        2 | 28 => TriggerMode::Step,
        _ => TriggerMode::Unknown,
    }
}

/// How a save/restore point starts.
///
/// The marker alone has no script or collision, so the one event object on the same cell with the
/// marker's `object_type` decides it; zero or several candidates stay `Unknown` instead of falling
/// back to a nearby object.
pub fn trigger_mode_of_point(
    point: impl Into<TriggerPoint>,
    events: &[EventTrigger],
) -> TriggerMode {
    let point = point.into();
    event_of_point(point, events).map_or(TriggerMode::Unknown, trigger_mode_of)
}

/// Why [`trigger_mode_of_point`] chose its answer; mirrors [`trigger_basis_of`] for a point marker.
pub fn trigger_basis_of_point(point: impl Into<TriggerPoint>, events: &[EventTrigger]) -> String {
    let point = point.into();
    let candidates = point_events(point, events);
    if candidates.is_empty() {
        if point.object_type == Some(10) {
            return concat!(
                "object_type 10（AnimEntity）在地图数据里没有同格脚本事件对象；",
                "无脚本的 AnimEntity 是装饰/演出精灵（如ベッド頭），不是可触发的存档/回复点"
            )
            .to_owned();
        }
        return format!(
            "地图数据里没有与 object_type {} 的存档/回复点同格的唯一事件对象",
            format_object_type(point.object_type)
        );
    }
    if candidates.len() > 1 {
        return format!(
            "同格有 {} 个 object_type {} 的事件对象，不能猜是哪一个",
            candidates.len(),
            format_object_type(point.object_type)
        );
    }
    trigger_basis_of(candidates[0])
}

fn selection_comparison(condition: &Condition) -> Option<i64> {
    let Condition::Comparison {
        left,
        operator,
        right,
    } = condition
    else {
        return None;
    };
    if operator != "＝" && operator != "=" {
        return None;
    }
    if matches!(
        left,
        ValueOperand::State {
            state_kind: StateKind::Selection,
            ..
        }
    ) && let ValueOperand::Immediate { value } = *right
    {
        return Some(value);
    }
    if matches!(
        right,
        ValueOperand::State {
            state_kind: StateKind::Selection,
            ..
        }
    ) && let ValueOperand::Immediate { value } = *left
    {
        return Some(value);
    }
    None
}

/// Whether `path` can hold when `MessageSelection === selection`.
///
/// Non-selection guards (story flags, player direction, variables) are treated as satisfiable so
/// only the choice branch is tested.
fn path_allows_selection(path: &PathCondition, selection: i64) -> bool {
    let mut memo = HashMap::new();
    path_allows_selection_memo(path, selection, &mut memo)
}

fn path_allows_selection_memo(
    path: &PathCondition,
    selection: i64,
    memo: &mut HashMap<*const PathNode, bool>,
) -> bool {
    if let Some(&cached) = memo.get(&path.as_ptr()) {
        return cached;
    }
    let result = match path.node() {
        PathNode::Always | PathNode::Unknown { .. } => true,
        PathNode::Atom { condition } => {
            selection_comparison(condition).is_none_or(|value| value == selection)
        }
        PathNode::Not { value } => {
            if let PathNode::Atom { condition } = value.node() {
                selection_comparison(condition).is_none_or(|expected| expected != selection)
            } else {
                true
            }
        }
        PathNode::All { values } => values
            .iter()
            .all(|entry| path_allows_selection_memo(entry, selection, memo)),
        PathNode::Any { values } => values
            .iter()
            .any(|entry| path_allows_selection_memo(entry, selection, memo)),
    };
    memo.insert(path.as_ptr(), result);
    result
}

fn unique_selection_for(paths: &[&PathCondition], option_count: i64) -> Option<i64> {
    if paths.is_empty() || option_count <= 0 {
        return None;
    }
    let mut matching = Vec::new();
    for index in 0..option_count {
        if paths.iter().any(|path| path_allows_selection(path, index)) {
            matching.push(index);
        }
    }
    if matching.len() == 1 {
        matching.first().copied()
    } else {
        None
    }
}

fn recovery_cost(effects: &[EventEffect], choice_index: Option<i64>) -> Option<i64> {
    let gil_effects: Vec<&EventEffect> = effects
        .iter()
        .filter(|entry| {
            matches!(
                &entry.effect.payload,
                ScriptEffectPayload::StateChange { operation, .. } if operation == "RemoveGil"
            ) && choice_index.is_none_or(|index| path_allows_selection(&entry.path, index))
        })
        .collect();
    if gil_effects.is_empty() {
        return Some(0);
    }
    let mut amounts = HashSet::new();
    for entry in gil_effects {
        let ScriptEffectPayload::StateChange { operands, .. } = &entry.effect.payload else {
            continue;
        };
        let &amount = operands.i_values.first()?;
        if amount < 0 {
            return None;
        }
        amounts.insert(amount);
    }
    if amounts.len() == 1 {
        amounts.into_iter().next()
    } else {
        None
    }
}

/// Inspects a restore script's effects for HP/MP/status recovery, gil cost, and the unique choice
/// index leading to recovery. Ambiguous choices stay `None` (`null`) rather than being guessed.
pub fn restore_behavior_of_effects(effects: &[EventEffect]) -> RestorePointBehavior {
    let hp_effects: Vec<&EventEffect> = effects
        .iter()
        .filter(|entry| {
            matches!(
                &entry.effect.payload,
                ScriptEffectPayload::StateChange { operation, .. } if operation == "RecoveryHP"
            )
        })
        .collect();
    let mp_effects: Vec<&EventEffect> = effects
        .iter()
        .filter(|entry| {
            matches!(
                &entry.effect.payload,
                ScriptEffectPayload::StateChange { operation, .. } if operation == "RecoveryMP"
            )
        })
        .collect();
    let clears_conditions = effects.iter().any(|entry| {
        matches!(
            &entry.effect.payload,
            ScriptEffectPayload::StateChange {
                operation,
                operands,
                ..
            } if operation == "RemoveCondition" && operands.i_values.first() == Some(&0)
        )
    });
    let choices: Vec<&EventEffect> = effects
        .iter()
        .filter(|entry| matches!(entry.effect.payload, ScriptEffectPayload::Choice { .. }))
        .collect();
    let restores_hp = !hp_effects.is_empty();
    let restores_mp = !mp_effects.is_empty();
    let has_choice = !choices.is_empty();
    let recovery_paths: Vec<&PathCondition> = hp_effects
        .iter()
        .chain(mp_effects.iter())
        .map(|entry| &entry.path)
        .collect();
    let mut choice_index = None;
    if has_choice && choices.len() == 1 {
        let mode = match choices[0].effect.payload {
            ScriptEffectPayload::Choice {
                mode: Some(mode), ..
            } if mode > 0 => mode,
            _ => 2,
        };
        choice_index = unique_selection_for(&recovery_paths, mode);
    }
    let cost_gil = recovery_cost(effects, choice_index);

    let mut parts = Vec::new();
    if restores_hp || restores_mp {
        let mut bars = Vec::new();
        if restores_hp {
            bars.push("HP");
        }
        if restores_mp {
            bars.push("MP");
        }
        if clears_conditions {
            bars.push("状态");
        }
        parts.push(format!("脚本回复 {}", bars.join("/")));
    } else {
        parts.push("脚本里没有 RecoveryHP/RecoveryMP".to_owned());
    }
    if has_choice {
        match choice_index {
            None => parts.push("脚本有选项但无法唯一确定回复分支的 MessageSelection".to_owned()),
            Some(index) => parts.push(format!("选项 MessageSelection={index} 走回复分支")),
        }
    }
    match cost_gil {
        Some(0) => parts.push("免费".to_owned()),
        Some(cost) => parts.push(format!("收费 {cost} 吉尔")),
        None => parts.push("收费金额无法确定".to_owned()),
    }

    RestorePointBehavior {
        restores_hp,
        restores_mp,
        clears_conditions,
        has_choice,
        choice_index,
        cost_gil,
        basis: parts.join("，"),
    }
}

/// Derives recovery and choice metadata for a restore marker from its unique same-cell event in
/// [`FlagGraph`]. Returns `None` when no unique event or graph node matches.
pub fn restore_behavior_of_point(
    map_id: i64,
    point: impl Into<TriggerPoint>,
    events: &[EventTrigger],
    graph: &FlagGraph,
) -> Option<RestorePointBehavior> {
    let point = point.into();
    let event = event_of_point(point, events)?;
    let nodes: Vec<_> = graph
        .nodes
        .iter()
        .filter(|node| {
            node.map_id == map_id
                && node.object_kind == BoundObjectKind::Event
                && node.cell == Some(point.cell)
                && event.script_id.is_none_or(|id| node.script_id == id)
                && event
                    .entity_id
                    .is_none_or(|id| node.entity_id.is_none_or(|node_id| node_id == id))
        })
        .collect();
    if nodes.len() != 1 {
        return None;
    }
    Some(restore_behavior_of_effects(&nodes[0].effects))
}

fn point_events(point: TriggerPoint, events: &[EventTrigger]) -> Vec<&EventTrigger> {
    events
        .iter()
        .filter(|event| event.cell == Some(point.cell) && event.object_type == point.object_type)
        .collect()
}

fn event_of_point(point: TriggerPoint, events: &[EventTrigger]) -> Option<&EventTrigger> {
    let candidates = point_events(point, events);
    if candidates.len() == 1 {
        candidates.first().copied()
    } else {
        None
    }
}

/// Why [`trigger_mode_of`] chose its answer, for the chapter facts and problem reports.
pub fn trigger_basis_of(event: impl Into<TriggerObject>) -> String {
    let event = event.into();
    match trigger_mode_of(event) {
        TriggerMode::Auto => {
            "object_type 0 是事件层定位标记；换图后由地图脚本 SetEntities/Call 启动该层，不经过踩格或确认"
                .to_owned()
        }
        TriggerMode::Confirm => {
            if event.solid == Some(true) {
                return "对象的 collision=true（实心），只能面朝它按确认".to_owned();
            }
            format!(
                "object_type {} 是可调查物件或 NPC，面朝它按确认",
                format_object_type(event.object_type)
            )
        }
        TriggerMode::Step => format!(
            "object_type {} 是事件/遇敌区域，没有 collision，踩上触发",
            format_object_type(event.object_type)
        ),
        TriggerMode::Unknown => {
            let Some(object_type) = event.object_type else {
                return "对象没有 object_type，无法判断触发方式".to_owned();
            };
            if object_type == 0 {
                return "object_type 0 却绑定了脚本，不能确定是自动层还是别的方式".to_owned();
            }
            if !has_script(event) {
                return format!("object_type {object_type} 没有脚本，是碰撞或装饰占位，不触发");
            }
            format!("object_type {object_type} 没有已知的触发语义")
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::export::{CellRect, EventTrigger};
    use crate::script::bindings::BoundObjectKind;
    use crate::script::cfg::{Condition, PathCondition, StateKind, ValueOperand, always, atom};
    use crate::script::effects::{EffectOccurrence, ScriptEffect, ScriptEffectPayload};
    use crate::script::graph::{EventEffect, EventNode, FlagGraph};
    use crate::script::ir::ScriptOperands;

    use super::{
        TriggerMode, TriggerPoint, restore_behavior_of_effects, restore_behavior_of_point,
        trigger_basis_of, trigger_basis_of_point, trigger_mode_of, trigger_mode_of_point,
    };

    #[derive(Default)]
    struct EventOptions {
        script_id: Option<Option<i64>>,
        solid: Option<Option<bool>>,
        inline: bool,
    }

    fn event(object_type: Option<i64>, options: EventOptions) -> EventTrigger {
        EventTrigger {
            file: "ev_test.json".to_owned(),
            name: "测试对象".to_owned(),
            cell: Some([2, 3]),
            rect: Some(CellRect {
                x1: 2,
                y1: 3,
                x2: 2,
                y2: 3,
            }),
            script_id: options.script_id.unwrap_or(Some(1)),
            object_type,
            entity_id: Some(1),
            solid: options.solid,
            encounter_group_id: None,
            monster_ids: None,
            layer: Some("ev_test".to_owned()),
            condition: None,
            inline: options.inline,
            allowed_transport: None,
            requires_vehicle: None,
            accept_action_direction: None,
        }
    }

    fn mode_of(value: &EventTrigger) -> TriggerMode {
        trigger_mode_of(value)
    }

    #[test]
    fn stepped_event_regions_are_step() {
        let stepped = event(Some(2), EventOptions::default());
        assert_eq!(mode_of(&stepped), TriggerMode::Step);
        assert!(trigger_basis_of(&stepped).contains("踩上触发"));
        assert_eq!(
            mode_of(&event(Some(28), EventOptions::default())),
            TriggerMode::Step,
            "percentage encounter regions are stepped on"
        );
    }

    #[test]
    fn solid_objects_npcs_and_scripted_type_10_are_confirm() {
        assert_eq!(
            mode_of(&event(
                Some(5),
                EventOptions {
                    solid: Some(Some(true)),
                    ..Default::default()
                }
            )),
            TriggerMode::Confirm
        );
        assert_eq!(
            mode_of(&event(
                Some(5),
                EventOptions {
                    solid: Some(Some(false)),
                    ..Default::default()
                }
            )),
            TriggerMode::Confirm,
            "type 5 stays investigable"
        );
        assert_eq!(
            mode_of(&event(Some(6), EventOptions::default())),
            TriggerMode::Confirm
        );
        assert_eq!(
            mode_of(&event(
                Some(10),
                EventOptions {
                    solid: Some(Some(true)),
                    ..Default::default()
                }
            )),
            TriggerMode::Confirm
        );
        assert_eq!(
            mode_of(&event(
                Some(10),
                EventOptions {
                    solid: Some(Some(false)),
                    ..Default::default()
                }
            )),
            TriggerMode::Confirm
        );
        assert!(
            trigger_basis_of(event(
                Some(5),
                EventOptions {
                    solid: Some(Some(true)),
                    ..Default::default()
                }
            ))
            .contains("collision=true")
        );
    }

    #[test]
    fn solid_wins_over_stepped_object_type() {
        assert_eq!(
            mode_of(&event(
                Some(2),
                EventOptions {
                    solid: Some(Some(true)),
                    ..Default::default()
                }
            )),
            TriggerMode::Confirm
        );
    }

    #[test]
    fn unscripted_event_layer_marker_is_auto() {
        let marker = event(
            Some(0),
            EventOptions {
                script_id: Some(None),
                ..Default::default()
            },
        );
        assert_eq!(mode_of(&marker), TriggerMode::Auto);
        assert!(trigger_basis_of(&marker).contains("换图后"));
        assert_eq!(
            mode_of(&event(
                Some(0),
                EventOptions {
                    script_id: Some(Some(9)),
                    ..Default::default()
                }
            )),
            TriggerMode::Unknown
        );
    }

    #[test]
    fn unscripted_placeholders_decorations_and_unknown_types_are_unknown() {
        assert_eq!(
            mode_of(&event(
                Some(5),
                EventOptions {
                    script_id: Some(None),
                    ..Default::default()
                }
            )),
            TriggerMode::Unknown
        );
        assert_eq!(
            mode_of(&event(
                Some(10),
                EventOptions {
                    script_id: Some(Some(0)),
                    ..Default::default()
                }
            )),
            TriggerMode::Unknown
        );
        assert_eq!(
            mode_of(&event(Some(11), EventOptions::default())),
            TriggerMode::Unknown
        );
        assert_eq!(
            mode_of(&event(
                Some(21),
                EventOptions {
                    inline: true,
                    ..Default::default()
                }
            )),
            TriggerMode::Unknown
        );
        let missing_type = event(None, EventOptions::default());
        assert_eq!(mode_of(&missing_type), TriggerMode::Unknown);
        assert!(trigger_basis_of(&missing_type).contains("没有 object_type"));
    }

    #[test]
    fn inline_event_counts_as_scripted() {
        assert_eq!(
            mode_of(&event(
                Some(2),
                EventOptions {
                    script_id: Some(None),
                    inline: true,
                    ..Default::default()
                }
            )),
            TriggerMode::Step
        );
    }

    #[test]
    fn save_or_restore_point_trigger_mode_comes_from_same_cell_same_type_event() {
        let spring = event(
            Some(2),
            EventOptions {
                script_id: Some(Some(2002)),
                solid: Some(None),
                ..Default::default()
            },
        );
        let point2 = TriggerPoint {
            cell: [2, 3],
            object_type: Some(2),
        };
        assert_eq!(
            trigger_mode_of_point(point2, std::slice::from_ref(&spring)),
            TriggerMode::Step
        );
        assert!(trigger_basis_of_point(point2, std::slice::from_ref(&spring)).contains("踩上触发"));

        let pot = event(
            Some(5),
            EventOptions {
                script_id: Some(Some(1087)),
                solid: Some(Some(true)),
                ..Default::default()
            },
        );
        let point5 = TriggerPoint {
            cell: [2, 3],
            object_type: Some(5),
        };
        assert_eq!(
            trigger_mode_of_point(point5, std::slice::from_ref(&pot)),
            TriggerMode::Confirm
        );
        assert!(
            trigger_basis_of_point(point5, std::slice::from_ref(&pot)).contains("collision=true")
        );

        assert_eq!(
            trigger_mode_of_point(
                point2,
                &[event(
                    Some(5),
                    EventOptions {
                        solid: Some(Some(true)),
                        ..Default::default()
                    }
                )]
            ),
            TriggerMode::Unknown,
            "a marker whose object_type has no same-cell event stays unknown"
        );
        assert_eq!(
            trigger_mode_of_point(point2, &[spring, event(Some(2), EventOptions::default())]),
            TriggerMode::Unknown,
            "two candidate events are not narrowed by first row"
        );
        assert!(
            trigger_basis_of_point(point2, &[]).contains("没有与 object_type 2 的存档/回复点同格")
        );

        let point10 = TriggerPoint {
            cell: [2, 3],
            object_type: Some(10),
        };
        assert_eq!(trigger_mode_of_point(point10, &[]), TriggerMode::Unknown);
        let basis10 = trigger_basis_of_point(point10, &[]);
        assert!(basis10.contains("AnimEntity") && basis10.contains("装饰"));
    }

    fn effect_entry(
        instruction_index: usize,
        effect: ScriptEffect,
        path: PathCondition,
    ) -> EventEffect {
        EventEffect {
            script_name: "sc_test_bed".to_owned(),
            script_location: "test/sc_test_bed.json".to_owned(),
            instruction_index,
            path,
            after_battle: false,
            effect,
        }
    }

    fn selection_equals(value: i64) -> PathCondition {
        atom(Condition::Comparison {
            left: ValueOperand::State {
                state_kind: StateKind::Selection,
                name: "MessageSelection".to_owned(),
                index: 0,
            },
            operator: "＝".to_owned(),
            right: ValueOperand::Immediate { value },
        })
    }

    fn script_effect(
        instruction_index: usize,
        path: PathCondition,
        occurrence: EffectOccurrence,
        payload: ScriptEffectPayload,
    ) -> ScriptEffect {
        ScriptEffect {
            instruction_index,
            entry_point: 0,
            segment: "Main".to_owned(),
            path,
            occurrence,
            payload,
        }
    }

    #[test]
    fn restore_behavior_of_effects_derives_choice_index_recovery_bars_and_gil_cost() {
        let yes_path = selection_equals(0);
        let bed_effects = vec![
            effect_entry(
                1,
                script_effect(
                    1,
                    always(),
                    EffectOccurrence::Unconditional,
                    ScriptEffectPayload::Choice {
                        mode: Some(2),
                        default_choice: Some(1),
                    },
                ),
                always(),
            ),
            effect_entry(
                2,
                script_effect(
                    2,
                    yes_path.clone(),
                    EffectOccurrence::Conditional,
                    ScriptEffectPayload::StateChange {
                        operation: "RemoveCondition".to_owned(),
                        operands: ScriptOperands {
                            i_values: vec![0],
                            r_values: vec![],
                            s_values: vec![],
                        },
                        puppet: None,
                    },
                ),
                yes_path.clone(),
            ),
            effect_entry(
                3,
                script_effect(
                    3,
                    yes_path.clone(),
                    EffectOccurrence::Conditional,
                    ScriptEffectPayload::StateChange {
                        operation: "RecoveryHP".to_owned(),
                        operands: ScriptOperands {
                            i_values: vec![0, 1, 1],
                            r_values: vec![],
                            s_values: vec![],
                        },
                        puppet: None,
                    },
                ),
                yes_path.clone(),
            ),
            effect_entry(
                4,
                script_effect(
                    4,
                    yes_path.clone(),
                    EffectOccurrence::Conditional,
                    ScriptEffectPayload::StateChange {
                        operation: "RecoveryMP".to_owned(),
                        operands: ScriptOperands {
                            i_values: vec![0, 1, 1, 1],
                            r_values: vec![],
                            s_values: vec![],
                        },
                        puppet: None,
                    },
                ),
                yes_path.clone(),
            ),
        ];

        let free_bed = restore_behavior_of_effects(&bed_effects);
        assert!(free_bed.restores_hp);
        assert!(free_bed.restores_mp);
        assert!(free_bed.clears_conditions);
        assert!(free_bed.has_choice);
        assert_eq!(free_bed.choice_index, Some(0));
        assert_eq!(free_bed.cost_gil, Some(0));
        assert!(free_bed.basis.contains("MessageSelection=0"));
        assert!(free_bed.basis.contains("免费"));

        let mut paid_effects = bed_effects.clone();
        paid_effects.push(effect_entry(
            5,
            script_effect(
                5,
                yes_path.clone(),
                EffectOccurrence::Conditional,
                ScriptEffectPayload::StateChange {
                    operation: "RemoveGil".to_owned(),
                    operands: ScriptOperands {
                        i_values: vec![20],
                        r_values: vec![],
                        s_values: vec![],
                    },
                    puppet: None,
                },
            ),
            yes_path,
        ));
        let paid_bed = restore_behavior_of_effects(&paid_effects);
        assert_eq!(paid_bed.cost_gil, Some(20));
        assert!(paid_bed.basis.contains("收费 20 吉尔"));

        let ambiguous = restore_behavior_of_effects(&[
            bed_effects[0].clone(),
            effect_entry(
                2,
                script_effect(
                    2,
                    always(),
                    EffectOccurrence::Unconditional,
                    ScriptEffectPayload::StateChange {
                        operation: "RecoveryHP".to_owned(),
                        operands: ScriptOperands {
                            i_values: vec![0, 1, 1],
                            r_values: vec![],
                            s_values: vec![],
                        },
                        puppet: None,
                    },
                ),
                always(),
            ),
        ]);
        assert_eq!(ambiguous.choice_index, None);

        let bed_object = event(
            Some(5),
            EventOptions {
                script_id: Some(Some(713)),
                solid: Some(Some(true)),
                ..Default::default()
            },
        );
        let graph = FlagGraph {
            nodes: vec![EventNode {
                id: "10:bed".to_owned(),
                map_id: 10,
                map_name: "测试船舱".to_owned(),
                object_kind: BoundObjectKind::Event,
                object_name: "测试床".to_owned(),
                cell: Some([2, 3]),
                entity_id: Some(1),
                script_id: 713,
                script_name: "sc_test_bed".to_owned(),
                script_location: "test/sc_test_bed.json".to_owned(),
                layer: Some("ev_test".to_owned()),
                availability: always(),
                effects: bed_effects,
                writes: vec![],
                reads: vec![],
            }],
            edges: vec![],
            bindings: vec![],
            issues: vec![],
            layer_stats: vec![],
        };
        let point_behavior = restore_behavior_of_point(
            10,
            TriggerPoint {
                cell: [2, 3],
                object_type: Some(5),
            },
            &[bed_object],
            &graph,
        )
        .expect("restore behavior should resolve");
        assert_eq!(point_behavior.choice_index, Some(0));
        assert_eq!(point_behavior.cost_gil, Some(0));
    }
}
