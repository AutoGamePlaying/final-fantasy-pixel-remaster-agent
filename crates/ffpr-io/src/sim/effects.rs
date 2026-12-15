//! Story-effect executor of the offline fake game (`docs/migration-plan.md` §2 principles 1–2,
//! §6 M4, §9 first two risks; `docs/rust-plan.md` §2 R2).
//!
//! Corresponds to TypeScript `src/io/sim/effects.ts`. It replays the effects that
//! `ffpr_data::script` extracted from the real game scripts, in script order, on the single
//! mutable game state. Effects that the fake game cannot replay return a Chinese
//! "假游戏不支持效果 X（脚本 Y 第 Z 条）" error instead of being skipped, so a chapter run stops
//! exactly where the offline copy would misrepresent the game.
//!
//! Choices stop the replay at the `choice` scene; the caller resumes at `nextIndex` with the
//! selected `MessageSelection` value. Battles stop at the `battle` scene and report the group,
//! boss bit and continuation script; the battle module wins first and then replays the
//! `afterBattle` effects through events.ts.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ffpr_data::shared::{format_js_number, js_round};
use ffpr_data::{
    Condition, EntityOperation, EntityTarget, EventEffect, FlagState, ItemOperation, PathCondition,
    PathNode, PuppetEffect, RandomRange, ScriptEffectPayload, StateKind, SysCallMeaning,
    TimerOperation, Truth, ValueOperand, VehicleOperation, flag_key, format_path, map_layer_at,
    point_by_id, world_point,
};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use super::puppets::PuppetRuntime;
use super::repository::{GameRepository, SimRepositoryError};
use super::state::{GameState, PartyMemberPatch, SimStateError, is_js_whitespace};
use super::types::{Facing, GameScene, VehicleKind, VehicleState};

/// Variable bits with missing entries treated as 0, the same convention as flags.
pub type VariableState = IndexMap<String, i64>;

/// Errors returned by effect evaluation and replay.
///
/// Chinese error messages match `src/io/sim/effects.ts` verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct SimEffectsError(pub String);

impl SimEffectsError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl From<SimStateError> for SimEffectsError {
    fn from(error: SimStateError) -> Self {
        Self(error.0)
    }
}

impl From<SimRepositoryError> for SimEffectsError {
    fn from(error: SimRepositoryError) -> Self {
        Self(error.0)
    }
}

/// Visible event layers are not part of `GameState`; a caller keeps one shared recorder per run.
#[derive(Debug, Clone)]
pub struct EventLayers {
    layers: Arc<Mutex<IndexMap<String, bool>>>,
}

impl Default for EventLayers {
    fn default() -> Self {
        Self::new()
    }
}

impl EventLayers {
    pub fn new() -> Self {
        Self {
            layers: Arc::new(Mutex::new(IndexMap::new())),
        }
    }

    fn lock(&self) -> MutexGuard<'_, IndexMap<String, bool>> {
        self.layers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn show(&self, name: &str) {
        self.lock().insert(name.to_owned(), true);
    }

    pub fn hide(&self, name: &str) {
        self.lock().insert(name.to_owned(), false);
    }

    pub fn is_visible(&self, name: &str) -> bool {
        self.lock().get(name).copied().unwrap_or(false)
    }

    pub fn visible(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .lock()
            .iter()
            .filter(|(_, visible)| **visible)
            .map(|(name, _)| name.clone())
            .collect();
        names.sort_by(|left, right| utf16_compare(left, right));
        names
    }
}

fn utf16_compare(left: &str, right: &str) -> std::cmp::Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

/// Selected `MessageSelection` number (or ordered answers for multiple `Select`s); 0-based.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventSelection {
    Single(i64),
    Multiple(Vec<i64>),
}

impl EventSelection {
    fn answers(&self) -> Vec<i64> {
        match self {
            Self::Single(value) => vec![*value],
            Self::Multiple(values) => values.clone(),
        }
    }
}

impl From<i64> for EventSelection {
    fn from(value: i64) -> Self {
        Self::Single(value)
    }
}

impl From<Vec<i64>> for EventSelection {
    fn from(values: Vec<i64>) -> Self {
        Self::Multiple(values)
    }
}

/// Deterministic source for `SetRandomValue`; bounds are inclusive.
pub type RandomIntCallback = Arc<dyn Fn(i64, i64) -> i64 + Send + Sync>;

/// Opens the current clerk's shop and pauses the script until the player leaves it.
pub type OpenShopCallback = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

/// Options for [`EventScriptExecution`] and [`apply_event_effects`].
#[derive(Clone)]
pub struct ApplyEventEffectsOptions {
    pub repository: GameRepository,
    /// The selected `MessageSelection` number (or ordered answers for multiple `Select`s).
    pub selection: Option<EventSelection>,
    /// Effect list index to start from; pass the previous result's `nextIndex` after a choice.
    pub start_index: Option<i64>,
    /// Shared recorder so layer changes survive between events; a fresh one is used if omitted.
    pub layers: Option<EventLayers>,
    /// The event object being replayed; needed when a script changes its own trigger script.
    pub event_id: Option<String>,
    /// Shared puppet state; story passes one for the whole run.
    pub puppets: Option<PuppetRuntime>,
    pub signal: Option<CancellationToken>,
    /// Player facing, used by the script's `BranchByPlayerDirection` effects.
    pub facing: Option<Facing>,
    pub random_int: Option<RandomIntCallback>,
    pub open_shop: Option<OpenShopCallback>,
}

impl ApplyEventEffectsOptions {
    /// Creates options with only the repository set; every optional field stays `None`.
    pub fn new(repository: GameRepository) -> Self {
        Self {
            repository,
            selection: None,
            start_index: None,
            layers: None,
            event_id: None,
            puppets: None,
            signal: None,
            facing: None,
            random_int: None,
            open_shop: None,
        }
    }
}

/// Choice information returned when a script pauses at a `Select`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingChoice {
    pub mode: i64,
    pub default_choice: i64,
}

/// Battle information returned when a script pauses at `Encount`/`EncountBoss`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingBattle {
    pub group_id: i64,
    pub boss: bool,
    pub continuation: Option<String>,
}

/// Scene or completion state a replay returned at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EventScriptStatus {
    Done,
    Dialog,
    Choice,
    Battle,
    Name,
    Shop,
}

impl EventScriptStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Dialog => "dialog",
            Self::Choice => "choice",
            Self::Battle => "battle",
            Self::Name => "name",
            Self::Shop => "shop",
        }
    }
}

impl std::fmt::Display for EventScriptStatus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Result of running or resuming an event script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyEventEffectsResult {
    pub status: EventScriptStatus,
    pub next_index: i64,
    pub choice: Option<PendingChoice>,
    pub battle: Option<PendingBattle>,
    pub name: Option<String>,
    pub map_changed: bool,
    pub visible_layers: Vec<String>,
}

/// The current flag table with missing bits treated as 0, which is what the game starts from.
pub fn flag_state_of(state: &GameState) -> FlagState {
    let mut flags = FlagState::new();
    for entry in state.snapshot().flags {
        flags.insert(flag_key(&entry.kind, entry.index), entry.value);
    }
    flags
}

/// The current variable table with missing bits treated as 0.
pub fn variable_state_of(state: &GameState) -> VariableState {
    let mut variables = VariableState::new();
    for entry in state.snapshot().variables {
        variables.insert(flag_key(&entry.kind, entry.index), entry.value);
    }
    variables
}

/// Evaluate a script path with game semantics: an absent flag is 0, `MessageSelection` is the
/// chosen number, and `BranchByLeader` compares the first party member's character id. Entity
/// activity and variables stay unknown when the caller has no data for them; callers must stop
/// rather than guess.
pub fn evaluate_event_path(
    path: &PathCondition,
    flags: &FlagState,
    selection: Option<&[i64]>,
    variables: &VariableState,
    facing: Option<Facing>,
    leader: Option<i64>,
) -> Truth {
    match path.node() {
        PathNode::Always => Truth::True,
        PathNode::Unknown { .. } => Truth::Unknown,
        PathNode::Not { value } => invert(evaluate_event_path(
            value, flags, selection, variables, facing, leader,
        )),
        PathNode::All { values } => {
            evaluate_all(values, flags, selection, variables, facing, leader)
        }
        PathNode::Any { values } => {
            evaluate_any(values, flags, selection, variables, facing, leader)
        }
        PathNode::Atom { condition } => {
            evaluate_condition(condition, flags, selection, variables, facing, leader)
        }
    }
}

const DIRECTION_SLOT: [usize; 4] = [0, 1, 2, 3];

fn direction_slot(facing: Facing) -> usize {
    match facing {
        Facing::Up => DIRECTION_SLOT[0],
        Facing::Right => DIRECTION_SLOT[1],
        Facing::Down => DIRECTION_SLOT[2],
        Facing::Left => DIRECTION_SLOT[3],
    }
}

/// A script replayed one instruction at a time.
///
/// The execution keeps the effect list, the next instruction index, the flag/variable snapshot
/// the paths were entered with, and the current choice selection; `run`/`resume` return when the
/// script needs the player (dialog page, choice, battle or naming box) and continue from the
/// stored index afterwards. The flattened graph already places a battle continuation right after
/// its `Encount` instruction, so resuming at `nextIndex` runs the continuation and then the rest
/// of the original script.
pub struct EventScriptExecution {
    state: GameState,
    effects: Vec<EventEffect>,
    options: ApplyEventEffectsOptions,
    layers: EventLayers,
    flags: FlagState,
    variables: VariableState,
    facing: Option<Facing>,
    leader: Option<i64>,
    index: i64,
    /// Answers recorded in `Select` order; slot 0 is the first `Select`, slot 1 the second, etc.
    selections: Vec<i64>,
    map_changed: bool,
    pause: Option<ApplyEventEffectsResult>,
    finished: bool,
}

impl EventScriptExecution {
    pub fn new(
        state: GameState,
        effects: &[EventEffect],
        options: ApplyEventEffectsOptions,
    ) -> Result<Self, SimEffectsError> {
        if options
            .signal
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return Err(SimEffectsError::new("假游戏事件脚本已取消"));
        }
        let layers = options.layers.clone().unwrap_or_default();
        // Paths describe how the script was entered, so they use the flags from before this
        // replay. A script that sets a flag itself must still run its later instructions, as the
        // real script does; the next findTriggeredEvents call sees the new flag.
        let flags = flag_state_of(&state);
        let variables = variable_state_of(&state);
        let facing = options.facing;
        // Entity -1001 is the leader; the party table is already in slot order, so slot 0 is the
        // character the script's BranchByLeader compares (FF5 uses character ids, not party names).
        let leader = state
            .snapshot()
            .party
            .first()
            .and_then(|member| member.character_id);
        let selections = options
            .selection
            .as_ref()
            .map_or_else(Vec::new, EventSelection::answers);
        let start = options.start_index.unwrap_or(0);
        let length = effects.len() as i64;
        if start < 0 || start > length {
            return Err(SimEffectsError::new(format!(
                "假游戏的效果起始下标不对：{start}"
            )));
        }
        Ok(Self {
            state,
            effects: effects.to_vec(),
            options,
            layers,
            flags,
            variables,
            facing,
            leader,
            index: start,
            selections,
            map_changed: false,
            pause: None,
            finished: false,
        })
    }

    /// The instruction index that a resumed run starts from.
    pub fn next_index(&self) -> i64 {
        self.index
    }

    /// The scene that stopped the last run, or `None` when it reached the end.
    pub fn paused(&self) -> Option<&ApplyEventEffectsResult> {
        self.pause.as_ref()
    }

    pub fn run(&mut self) -> Result<ApplyEventEffectsResult, SimEffectsError> {
        self.advance()
    }

    /// Continue after dialog/choice/battle/name; `selection` is only valid after a choice.
    pub fn resume(
        &mut self,
        selection: Option<i64>,
    ) -> Result<ApplyEventEffectsResult, SimEffectsError> {
        if self.finished {
            return Err(SimEffectsError::new(
                "假游戏的这段事件脚本已经结束，不能再接着执行",
            ));
        }
        if let Some(selection) = selection {
            let status = self
                .pause
                .as_ref()
                .map_or(EventScriptStatus::Done, |result| result.status);
            if status != EventScriptStatus::Choice {
                return Err(SimEffectsError::new(format!(
                    "假游戏只在选项处接受选择，当前停在 {status}"
                )));
            }
            let mode = self
                .pause
                .as_ref()
                .and_then(|result| result.choice.as_ref())
                .map_or(0, |choice| choice.mode);
            if selection < 0 || selection >= mode {
                return Err(SimEffectsError::new(format!(
                    "假游戏的选项 {selection} 不在 0..{} 内",
                    mode - 1
                )));
            }
            self.selections.push(selection);
        }
        self.advance()
    }

    fn advance(&mut self) -> Result<ApplyEventEffectsResult, SimEffectsError> {
        self.pause = None;
        self.finished = false;
        while self.index < self.effects.len() as i64 {
            if self
                .options
                .signal
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
            {
                return Err(SimEffectsError::new("假游戏事件脚本已取消"));
            }
            let Some(entry) = usize::try_from(self.index)
                .ok()
                .and_then(|index| self.effects.get(index))
                .cloned()
            else {
                self.index += 1;
                continue;
            };
            let reachable = evaluate_event_path(
                &entry.path,
                &self.flags,
                Some(self.selections.as_slice()),
                &self.variables,
                self.facing,
                self.leader,
            );
            if reachable == Truth::False {
                self.index += 1;
                continue;
            }
            if reachable == Truth::Unknown {
                self.clear_wait_scene();
                return Err(unsupported(
                    &entry,
                    format!("条件 {}", format_path(&entry.path)),
                ));
            }
            let outcome = match apply_effect(
                &self.state,
                &entry.effect.payload,
                &self.options,
                &self.layers,
                self.selections.as_slice(),
            ) {
                Ok(outcome) => outcome,
                Err(EffectError::Unsupported(detail)) => {
                    self.clear_wait_scene();
                    return Err(unsupported(&entry, detail));
                }
                Err(EffectError::Message(message)) => {
                    self.clear_wait_scene();
                    return Err(SimEffectsError::new(message));
                }
            };
            self.index += 1;
            match outcome {
                EffectOutcome::Done => {}
                EffectOutcome::MapChanged => self.map_changed = true,
                EffectOutcome::Choice(choice) => {
                    self.state.set_scene(GameScene::Choice);
                    return self.stop_at(EventScriptStatus::Choice, Some(choice), None, None);
                }
                EffectOutcome::Battle(battle) => {
                    self.state.set_scene(GameScene::Battle);
                    return self.stop_at(EventScriptStatus::Battle, None, Some(battle), None);
                }
                EffectOutcome::NameInput(name) => {
                    self.state.set_name_input(name.clone())?;
                    return self.stop_at(EventScriptStatus::Name, None, None, Some(name));
                }
                EffectOutcome::Shop => {
                    return self.stop_at(EventScriptStatus::Shop, None, None, None);
                }
                EffectOutcome::Message(key) => {
                    // A dialog page is a pause like a choice: the player pages it with
                    // `story`/Enter and the next instruction then runs from the stored index.
                    self.state.open_dialog(key);
                    self.state.set_scene(GameScene::Dialog);
                    return self.stop_at(EventScriptStatus::Dialog, None, None, None);
                }
            }
        }
        self.finished = true;
        if !self.state.has_dialog() {
            self.state.set_scene(GameScene::Free);
        }
        Ok(self.result(EventScriptStatus::Done, None, None, None))
    }

    fn stop_at(
        &mut self,
        status: EventScriptStatus,
        choice: Option<PendingChoice>,
        battle: Option<PendingBattle>,
        name: Option<String>,
    ) -> Result<ApplyEventEffectsResult, SimEffectsError> {
        let result = self.result(status, choice, battle, name);
        self.pause = Some(result.clone());
        Ok(result)
    }

    fn result(
        &self,
        status: EventScriptStatus,
        choice: Option<PendingChoice>,
        battle: Option<PendingBattle>,
        name: Option<String>,
    ) -> ApplyEventEffectsResult {
        ApplyEventEffectsResult {
            status,
            next_index: self.index,
            choice,
            battle,
            name,
            map_changed: self.map_changed,
            visible_layers: self.layers.visible(),
        }
    }

    /// An instruction the fake game cannot replay must not leave the player stuck in a scene.
    fn clear_wait_scene(&self) {
        if self.state.snapshot().scene != GameScene::Dialog {
            self.state.set_scene(GameScene::Free);
        }
    }
}

/// Run a whole effect list once; stops at the first dialog page or interactive scene.
pub fn apply_event_effects(
    state: &GameState,
    effects: &[EventEffect],
    options: ApplyEventEffectsOptions,
) -> Result<ApplyEventEffectsResult, SimEffectsError> {
    EventScriptExecution::new(state.clone(), effects, options)?.run()
}

enum EffectOutcome {
    Done,
    MapChanged,
    Choice(PendingChoice),
    Battle(PendingBattle),
    NameInput(String),
    Shop,
    Message(String),
}

enum EffectError {
    Unsupported(String),
    Message(String),
}

impl From<SimStateError> for EffectError {
    fn from(error: SimStateError) -> Self {
        Self::Message(error.0)
    }
}

impl From<SimRepositoryError> for EffectError {
    fn from(error: SimRepositoryError) -> Self {
        Self::Message(error.0)
    }
}

impl From<super::puppets::SimPuppetError> for EffectError {
    fn from(error: super::puppets::SimPuppetError) -> Self {
        Self::Message(error.0)
    }
}

fn apply_effect(
    state: &GameState,
    effect: &ScriptEffectPayload,
    options: &ApplyEventEffectsOptions,
    layers: &EventLayers,
    selection: &[i64],
) -> Result<EffectOutcome, EffectError> {
    match effect {
        ScriptEffectPayload::FlagWrite { flag, value } => {
            write_flag(state, flag, *value)?;
            Ok(EffectOutcome::Done)
        }
        ScriptEffectPayload::MapChange {
            map_id,
            arrival_point,
            ..
        } => {
            change_map(state, options, *map_id, *arrival_point)?;
            Ok(EffectOutcome::MapChanged)
        }
        ScriptEffectPayload::Item {
            operation,
            item_id,
            quantity,
        } => {
            change_item(state, *operation, *item_id, *quantity)?;
            Ok(EffectOutcome::Done)
        }
        ScriptEffectPayload::Entity { operation, target } => {
            change_entity(*operation, target, layers, options.puppets.as_ref())?;
            Ok(EffectOutcome::Done)
        }
        ScriptEffectPayload::Choice {
            mode,
            default_choice,
        } => choose(*mode, *default_choice),
        ScriptEffectPayload::Battle {
            group,
            boss,
            continuation,
        } => {
            let Some(group) = group else {
                return Err(unsupported_effect("战斗缺少怪物组号"));
            };
            Ok(EffectOutcome::Battle(PendingBattle {
                group_id: *group,
                boss: *boss,
                continuation: continuation.clone(),
            }))
        }
        ScriptEffectPayload::SysCall { name, meaning } => {
            apply_sys_call(state, name, meaning, options)
        }
        ScriptEffectPayload::VariableWrite {
            variable,
            operator,
            value,
            random_range,
        } => {
            write_variable(
                state,
                variable,
                operator,
                value,
                *random_range,
                options,
                selection,
            )?;
            Ok(EffectOutcome::Done)
        }
        ScriptEffectPayload::Timer {
            operation,
            script,
            seconds,
            repeating,
            ..
        } => {
            apply_timer(state, *operation, script.as_deref(), *seconds, *repeating)?;
            Ok(EffectOutcome::Done)
        }
        ScriptEffectPayload::ScriptChange { script, on_trigger } => {
            change_script(state, script.as_deref(), *on_trigger, options)?;
            Ok(EffectOutcome::Done)
        }
        ScriptEffectPayload::StateChange {
            operation,
            operands,
            puppet,
        } => {
            apply_state_change(state, operation, operands, puppet.as_ref(), options)?;
            Ok(EffectOutcome::Done)
        }
        ScriptEffectPayload::Message { key, .. } => {
            // The fake game does not need the real text: one page per Msg/MsgFunfare keeps the
            // dialog open and makes a talk station's "dialog appeared" evidence real. The
            // executor pauses after opening the page and continues at the next instruction when
            // it is paged.
            Ok(EffectOutcome::Message(key.clone()))
        }
        ScriptEffectPayload::Unknown { mnemonic, .. } => {
            Err(unsupported_effect(format!("未知指令 {mnemonic}")))
        }
    }
}

fn write_flag(state: &GameState, flag: &ValueOperand, value: bool) -> Result<(), EffectError> {
    let ValueOperand::State {
        state_kind: StateKind::Flag,
        name,
        index,
    } = flag
    else {
        return Err(unsupported_effect(format!(
            "写非旗标值 {}",
            describe_operand(flag)
        )));
    };
    state.set_flag(name.clone(), *index, if value { 1 } else { 0 });
    Ok(())
}

struct ScriptLanding {
    cell: [i64; 2],
    layer: Option<i64>,
}

fn change_map(
    state: &GameState,
    options: &ApplyEventEffectsOptions,
    map_id: Option<i64>,
    arrival_point: Option<i64>,
) -> Result<(), EffectError> {
    let snapshot = state.snapshot();
    let Some(map_id) = map_id else {
        return Err(unsupported_effect("换图缺少目标地图号"));
    };
    let Some(map) = options.repository.map(map_id) else {
        return Err(EffectError::Message(format!(
            "假游戏换图失败：地图 {map_id} 没有数据"
        )));
    };
    let Some(arrival_point) = arrival_point else {
        return Err(EffectError::Message(format!(
            "假游戏换图失败：落点未知（地图 {map_id} 到达点未给出）"
        )));
    };
    let Some(landing) = script_landing(&options.repository, map, arrival_point) else {
        return Err(EffectError::Message(format!(
            "假游戏换图失败：落点未知（地图 {map_id} 到达点 {arrival_point}）"
        )));
    };
    state.change_map(map_id, landing.cell, landing.layer)?;
    if let Some(vehicle) = snapshot.vehicle
        && vehicle.riding
    {
        let land_vehicle = matches!(
            vehicle.kind,
            VehicleKind::Chocobo | VehicleKind::BlackChocobo
        );
        if !land_vehicle || map.world.is_some() {
            state.set_vehicle(Some(VehicleState {
                map_id,
                cell: landing.cell,
                ..vehicle
            }));
        }
    }
    Ok(())
}

fn script_landing(
    repository: &GameRepository,
    map: &ffpr_data::GameMap,
    arrival_point: i64,
) -> Option<ScriptLanding> {
    if let Some(world) = &map.world {
        let cell = world_point(world, arrival_point)?;
        return Some(ScriptLanding {
            cell,
            layer: map_layer_at(&map.file, cell).map(i64::from),
        });
    }
    let point = point_by_id(repository.game_data(), map.id, arrival_point).value?;
    Some(ScriptLanding {
        cell: point.cell,
        layer: point
            .layer
            .or_else(|| map_layer_at(&map.file, point.cell).map(i64::from)),
    })
}

fn item_operation_name(operation: ItemOperation) -> &'static str {
    match operation {
        ItemOperation::Get => "get",
        ItemOperation::Treasure => "treasure",
        ItemOperation::Use => "use",
        ItemOperation::Remove => "remove",
    }
}

fn change_item(
    state: &GameState,
    operation: ItemOperation,
    item_id: Option<i64>,
    quantity: Option<i64>,
) -> Result<(), EffectError> {
    let Some(item_id) = item_id else {
        return Err(unsupported_effect(format!(
            "道具效果缺少道具 id（{}）",
            item_operation_name(operation)
        )));
    };
    let count = quantity.unwrap_or(1);
    if count <= 0 {
        return Err(unsupported_effect(format!("道具数量不是正整数（{count}）")));
    }
    match operation {
        ItemOperation::Get | ItemOperation::Treasure => state.add_item(item_id, count)?,
        ItemOperation::Remove | ItemOperation::Use => state.remove_item(item_id, count)?,
    }
    Ok(())
}

fn entity_operation_name(operation: EntityOperation) -> &'static str {
    match operation {
        EntityOperation::Show => "show",
        EntityOperation::Hide => "hide",
        EntityOperation::ActivateLayer => "activate-layer",
        EntityOperation::Restore => "restore",
    }
}

fn change_entity(
    operation: EntityOperation,
    target: &EntityTarget,
    layers: &EventLayers,
    puppets: Option<&PuppetRuntime>,
) -> Result<(), EffectError> {
    match target {
        EntityTarget::Unknown { reason } => {
            Err(unsupported_effect(format!("显示/隐藏未知实体（{reason}）")))
        }
        EntityTarget::Player => {
            // HidePlayer/ShowPlayer split the party into the -1..-5 actors or put it back on the
            // leader. The puppet runtime owns that state; it is not only cosmetic (sc_e_0187_2 etc.).
            if let Some(puppets) = puppets {
                puppets.set_player_visible(operation == EntityOperation::Show)?;
            }
            Ok(())
        }
        EntityTarget::Puppet | EntityTarget::Mob => {
            // Puppet and mob visibility is cosmetic; no game rule depends on it here.
            Ok(())
        }
        EntityTarget::Layer { name } => match operation {
            EntityOperation::Hide => {
                layers.hide(name);
                Ok(())
            }
            EntityOperation::ActivateLayer | EntityOperation::Show => {
                layers.show(name);
                Ok(())
            }
            EntityOperation::Restore => Err(unsupported_effect(format!(
                "实体操作 {}",
                entity_operation_name(operation)
            ))),
        },
    }
}

fn choose(mode: Option<i64>, default_choice: Option<i64>) -> Result<EffectOutcome, EffectError> {
    // Select(0) is the engine's ordinary yes/no prompt, using MSG_SYSTEM_099/100. Other positive
    // modes set the number of choices; the following Branch reads MessageSelection as usual.
    // 12-15 (task 110): every Select pauses for its own answer rather than reusing an earlier
    // selection from this execution, so multi-question scripts (sc_e_0210 etc.) stop at each one.
    let mode = match mode {
        None | Some(0) => 2,
        Some(value) => value,
    };
    if mode <= 0 {
        return Err(unsupported_effect(format!("选项数量不对（{mode}）")));
    }
    Ok(EffectOutcome::Choice(PendingChoice {
        mode,
        default_choice: default_choice.unwrap_or(0),
    }))
}

fn apply_state_change(
    state: &GameState,
    operation: &str,
    operands: &ffpr_data::ScriptOperands,
    puppet: Option<&PuppetEffect>,
    options: &ApplyEventEffectsOptions,
) -> Result<(), EffectError> {
    match operation {
        "AutoSave" => {
            // The real game writes an autosave file; no game state changes, and the fake game
            // never writes save files.
        }
        "ChangeGpsData" => {
            // 11-23: GPS/area display refresh after a cutscene map change (sc_e_0480_2). It does
            // not move the party or change flags/items; the fake game has no GPS display to update.
            state.note("ChangeGpsData 只刷新 GPS/区域显示，假游戏没有对应状态");
        }
        "ChangeMapRenderArea" => {
            // Render-texture scale/area only; it does not alter collision, position or story flags.
            state.note("ChangeMapRenderArea 只改变地图渲染区域，假游戏没有对应状态");
        }
        "AddAirShipRotateChangeTask" | "StartAirShipAutoManipulate" | "AddAirShipMoveTask" => {
            // These build and start a cutscene's visual flight tasks. Their real-valued distances
            // and angles are not world-grid moves; scripted vehicle availability is handled
            // separately.
            state.note(format!("{operation} 只控制剧情中的飞空艇演出"));
        }
        "SwitchVehicleActive" => {
            // 11-23: the instruction switches the vehicle object of the running cutscene, not the
            // party's owned vehicles. Walse King's inline world-map script sc_e_0038_2 uses it
            // around AddAirShip* tasks to show the airship; applying it to the one owned drake
            // disabled the drake and made every post-event route to Walse Tower fail.
            state.note("SwitchVehicleActive 只切换剧情里的交通工具显示，不改队伍拥有的交通工具");
        }
        "RemoveTelepoCache" => {
            // Teleport-point cache used by the map screen; no party/flag/item state (world-edge
            // scripts clear it after leaving a town).
            state.note("RemoveTelepoCache 只清传送点缓存，假游戏没有对应状态");
        }
        "LoseVehicle" => {
            // 11-24 live map 189: LoseVehicle disables the owned vehicle off-map. Boko keeps its
            // last world-map cell; the visible waiting bird is a separate NPC moved by the puppet
            // script.
            if let Some(vehicle) = state.snapshot().vehicle {
                state.set_vehicle(Some(VehicleState {
                    map_id: -1,
                    riding: false,
                    enabled: Some(false),
                    ..vehicle
                }));
            }
        }
        "SetVehicle" => set_vehicle(state, operands, options)?,
        "OnTheVehicle" => {
            if state.snapshot().vehicle.is_none() {
                return Err(unsupported_effect("OnTheVehicle 时没有交通工具"));
            }
            state.set_riding(true)?;
        }
        "RemoveGil" => remove_gil(state, operands)?,
        "SetGilTag" => {
            // The tag only labels the amount the following message shows; RemoveGil moves the money.
        }
        "RecoveryHP" => {
            for member in state.snapshot().party {
                state.update_party_member(
                    member.name.as_str(),
                    PartyMemberPatch {
                        hp: Some(member.max_hp),
                        ..PartyMemberPatch::default()
                    },
                )?;
            }
        }
        "RecoveryMP" => {
            for member in state.snapshot().party {
                state.update_party_member(
                    member.name.as_str(),
                    PartyMemberPatch {
                        mp: Some(member.max_mp),
                        ..PartyMemberPatch::default()
                    },
                )?;
            }
        }
        "AddCondition" | "RemoveCondition" => {
            change_condition(state, operation, operands, options)?;
        }
        "ChangePartySlot" | "OrganizePartySlot" => {
            return Err(unsupported_effect(format!(
                "{operation} 的队伍槽位含义未确认"
            )));
        }
        "SetPuppet" => apply_puppet_bind(puppet, options)?,
        "ExecPuppet" => apply_puppet_exec(puppet, options)?,
        "FinishPuppet" => require_puppets(options)?.finish(),
        "SetEventSkipMode" => {
            return Err(unsupported_effect(
                "SetEventSkipMode 的事件跳过模式没有可回放的状态",
            ));
        }
        _ => {
            return Err(unsupported_effect(format!(
                "状态变更 state-change.{operation}"
            )));
        }
    }
    Ok(())
}

fn apply_puppet_bind(
    puppet: Option<&PuppetEffect>,
    options: &ApplyEventEffectsOptions,
) -> Result<(), EffectError> {
    let Some(PuppetEffect::Bind {
        slot,
        entity,
        program,
        ..
    }) = puppet
    else {
        return Err(unsupported_effect("SetPuppet 缺少结构化的木偶绑定"));
    };
    require_puppets(options)?.bind(*slot, entity.clone(), program.clone());
    Ok(())
}

fn apply_puppet_exec(
    puppet: Option<&PuppetEffect>,
    options: &ApplyEventEffectsOptions,
) -> Result<(), EffectError> {
    if !matches!(puppet, Some(PuppetEffect::Exec { .. })) {
        return Err(unsupported_effect("ExecPuppet 缺少结构化的木偶执行参数"));
    }
    require_puppets(options)?.execute()?;
    Ok(())
}

fn require_puppets(options: &ApplyEventEffectsOptions) -> Result<&PuppetRuntime, EffectError> {
    let Some(puppets) = options.puppets.as_ref() else {
        return Err(unsupported_effect(
            "木偶效果没有运行器（缺少 PuppetRuntime）",
        ));
    };
    Ok(puppets)
}

fn set_vehicle(
    state: &GameState,
    operands: &ffpr_data::ScriptOperands,
    options: &ApplyEventEffectsOptions,
) -> Result<(), EffectError> {
    let values = &operands.i_values;
    let (Some(transportation_id), Some(map_id), Some(x), Some(y)) =
        (values.first(), values.get(1), values.get(2), values.get(3))
    else {
        return Err(unsupported_effect("SetVehicle 缺少交通工具、地图或格子"));
    };
    let Some(kind) = options.repository.vehicle_kind(*transportation_id) else {
        return Err(unsupported_effect(format!(
            "SetVehicle 的交通工具 {transportation_id} 类型未知"
        )));
    };
    if options.repository.map(*map_id).is_none() {
        return Err(EffectError::Message(format!(
            "假游戏 SetVehicle 失败：地图 {map_id} 没有数据"
        )));
    }
    state.set_vehicle(Some(VehicleState {
        kind,
        map_id: *map_id,
        cell: [*x, *y],
        riding: false,
        enabled: Some(true),
        transportation_id: Some(Some(*transportation_id)),
    }));
    Ok(())
}

fn remove_gil(state: &GameState, operands: &ffpr_data::ScriptOperands) -> Result<(), EffectError> {
    let amount = operands.i_values.first().copied();
    let Some(amount) = amount.filter(|value| *value >= 0) else {
        let display = amount.map_or_else(|| "undefined".to_owned(), |value| value.to_string());
        return Err(unsupported_effect(format!(
            "RemoveGil 的金额不对（{display}）"
        )));
    };
    let money = state.snapshot().money;
    state.remove_money(amount.min(money))?;
    Ok(())
}

/// AddCondition/RemoveCondition carry a condition name plus an optional character name, or a
/// numeric condition id plus the target party index. `condition.csv` names the id through the
/// system message table; an id without a name stays `状态<id>` and is noted in the debug log.
/// RemoveCondition with id 0 clears every status, which is what the field recovery scripts use.
fn change_condition(
    state: &GameState,
    operation: &str,
    operands: &ffpr_data::ScriptOperands,
    options: &ApplyEventEffectsOptions,
) -> Result<(), EffectError> {
    let strings: Vec<&str> = operands
        .s_values
        .iter()
        .map(String::as_str)
        .filter(|value| !value.is_empty())
        .collect();
    if !strings.is_empty() {
        return change_named_condition(state, operation, &strings);
    }
    let Some(id) = operands.i_values.first().copied().filter(|id| *id >= 0) else {
        return Err(unsupported_effect(format!("{operation} 缺少状态编号")));
    };
    if operation == "RemoveCondition" && id == 0 {
        for member in state.snapshot().party {
            state.update_party_member(
                member.name.as_str(),
                PartyMemberPatch {
                    statuses: Some(Vec::new()),
                    ..PartyMemberPatch::default()
                },
            )?;
        }
        return Ok(());
    }
    let condition = match options.repository.condition_name(id) {
        Some(name) => name.to_owned(),
        None => numeric_condition(state, id),
    };
    let targets = numeric_condition_targets(state, operands.i_values.get(1).copied())?;
    let add = operation == "AddCondition";
    for member in targets {
        let statuses = next_statuses(&member.statuses, &condition, add);
        state.update_party_member(
            member.name.as_str(),
            PartyMemberPatch {
                statuses: Some(statuses),
                ..PartyMemberPatch::default()
            },
        )?;
    }
    Ok(())
}

fn next_statuses(current: &[String], condition: &str, add: bool) -> Vec<String> {
    if add {
        if current.iter().any(|status| status == condition) {
            current.to_vec()
        } else {
            let mut statuses = current.to_vec();
            statuses.push(condition.to_owned());
            statuses
        }
    } else {
        current
            .iter()
            .filter(|status| status.as_str() != condition)
            .cloned()
            .collect()
    }
}

fn change_named_condition(
    state: &GameState,
    operation: &str,
    strings: &[&str],
) -> Result<(), EffectError> {
    let Some(condition) = strings.last().copied() else {
        return Err(unsupported_effect(format!("{operation} 缺少状态名")));
    };
    let character = if strings.len() >= 2 {
        Some(strings[0])
    } else {
        None
    };
    let targets: Vec<_> = state
        .snapshot()
        .party
        .into_iter()
        .filter(|member| character.is_none_or(|name| member.name == name))
        .collect();
    if targets.is_empty() {
        return Err(unsupported_effect(format!(
            "{operation} 找不到角色「{}」",
            character.unwrap_or("")
        )));
    }
    let add = operation == "AddCondition";
    for member in targets {
        let statuses = next_statuses(&member.statuses, condition, add);
        state.update_party_member(
            member.name.as_str(),
            PartyMemberPatch {
                statuses: Some(statuses),
                ..PartyMemberPatch::default()
            },
        )?;
    }
    Ok(())
}

/// Numeric conditions target one party slot; an omitted slot means the whole party.
fn numeric_condition_targets(
    state: &GameState,
    slot: Option<i64>,
) -> Result<Vec<super::types::PartyMemberState>, EffectError> {
    let party = state.snapshot().party;
    let Some(slot) = slot else {
        return Ok(party);
    };
    if slot < 0 || usize::try_from(slot).map_or(true, |index| index >= party.len()) {
        return Err(unsupported_effect(format!(
            "状态目标队员 {slot} 不在队伍里"
        )));
    }
    let Ok(index) = usize::try_from(slot) else {
        return Ok(Vec::new());
    };
    Ok(party.get(index).cloned().into_iter().collect())
}

fn numeric_condition(state: &GameState, id: i64) -> String {
    let name = format!("状态{id}");
    state.note(format!("假游戏的状态名表里没有编号 {id}，按「{name}」记录"));
    name
}

fn vehicle_kind_named(name: &str) -> Option<VehicleKind> {
    match name {
        "チョコボ" => Some(VehicleKind::Chocobo),
        "黒チョコボ" => Some(VehicleKind::BlackChocobo),
        "船" => Some(VehicleKind::Ship),
        "飛竜" => Some(VehicleKind::Drake),
        "飛空艇" => Some(VehicleKind::Airship),
        "潜水艇" => Some(VehicleKind::Submarine),
        _ => None,
    }
}

fn apply_sys_call(
    state: &GameState,
    name: &str,
    meaning: &SysCallMeaning,
    options: &ApplyEventEffectsOptions,
) -> Result<EffectOutcome, EffectError> {
    match meaning {
        SysCallMeaning::Party {
            operation,
            character,
        } => {
            let character = options.repository.character_named(character)?;
            let present = state
                .snapshot()
                .party
                .iter()
                .any(|member| member.character_id == Some(character.id));
            match operation {
                ffpr_data::PartyOperation::Join => {
                    // 11-23: External.Corps.AddMemberToCorps checks CheckHaveCharacter first.
                    // Joining a character who is already present is a no-op, not an exception
                    // that aborts the script.
                    if !present {
                        let member = options.repository.initial_party_member(character.id)?;
                        state.add_party_member(member)?;
                    }
                }
                ffpr_data::PartyOperation::Leave => {
                    // 11-23: RemoveMemberFromCorps finds the member before removing; a script
                    // that removes someone already outside the party (Tycoon's sleep branch 2/5)
                    // is a no-op, not a failure that aborts the branch.
                    if present {
                        state.remove_party_member(character.id)?;
                    }
                }
            }
            Ok(EffectOutcome::Done)
        }
        SysCallMeaning::Vehicle { operation, vehicle } => {
            change_vehicle(state, *operation, vehicle.as_deref())?;
            Ok(EffectOutcome::Done)
        }
        SysCallMeaning::BattleResult | SysCallMeaning::Presentation { .. } => {
            // Battle is always won by the fake game; presentation calls only change sound/pictures.
            Ok(EffectOutcome::Done)
        }
        SysCallMeaning::Bestiary { entry } => {
            let Some(book_id) = bestiary_id(entry) else {
                return Err(unsupported_effect(format!("图鉴条目不是编号（{entry}）")));
            };
            state.register_bestiary(book_id);
            Ok(EffectOutcome::Done)
        }
        SysCallMeaning::Unknown { reason } => {
            Err(unsupported_effect(format!("SysCall（{reason}）")))
        }
        SysCallMeaning::JobUnlock { job } => {
            state.unlock_job(job.clone())?;
            Ok(EffectOutcome::Done)
        }
        SysCallMeaning::NameInput { character } => {
            // The real game opens an editable name box and waits for the player. Story skills keep
            // the default text and press TextEnter + Enter; the fake game pauses here and resumes
            // the remaining effects only after that confirmation.
            Ok(EffectOutcome::NameInput(character.clone()))
        }
        SysCallMeaning::Tutorial { topic } => {
            // Tutorial boxes teach controls but do not change party, inventory, position or flags.
            state.note(format!("教程「{topic}」不改写假游戏状态"));
            Ok(EffectOutcome::Done)
        }
        SysCallMeaning::Shop { .. } => {
            let Some(open_shop) = options.open_shop.as_ref() else {
                return Err(unsupported_effect(format!(
                    "系统调用 {name} 找不到店员商店"
                )));
            };
            open_shop().map_err(EffectError::Message)?;
            Ok(EffectOutcome::Shop)
        }
        SysCallMeaning::LeaderChange { .. }
        | SysCallMeaning::PartySave
        | SysCallMeaning::PartyRestore => Err(unsupported_effect(format!("系统调用 {name}"))),
    }
}

fn bestiary_id(entry: &str) -> Option<i64> {
    let value = parse_js_number(entry)?;
    if !value.is_finite() || value.fract() != 0.0 || value <= 0.0 {
        return None;
    }
    if value > i64::MAX as f64 {
        return None;
    }
    Some(value as i64)
}

fn parse_js_number(text: &str) -> Option<f64> {
    let value = text.trim_matches(is_js_whitespace);
    if value.is_empty() {
        return Some(0.0);
    }
    match value {
        "Infinity" | "+Infinity" => return Some(f64::INFINITY),
        "-Infinity" => return Some(f64::NEG_INFINITY),
        _ => {}
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0b", 2),
        ("0B", 2),
        ("0o", 8),
        ("0O", 8),
    ] {
        if let Some(digits) = value.strip_prefix(prefix) {
            if digits.is_empty() {
                return None;
            }
            let parsed = u128::from_str_radix(digits, radix).ok()?;
            return Some(parsed as f64);
        }
    }
    if !is_decimal_number(value) {
        return None;
    }
    value.parse::<f64>().ok()
}

fn is_decimal_number(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut index = 0usize;
    if matches!(bytes.first(), Some(b'+') | Some(b'-')) {
        index += 1;
    }
    let mut digits = 0usize;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
        digits += 1;
    }
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return false;
    }
    if matches!(bytes.get(index), Some(b'e') | Some(b'E')) {
        index += 1;
        if matches!(bytes.get(index), Some(b'+') | Some(b'-')) {
            index += 1;
        }
        let exponent_start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == exponent_start {
            return false;
        }
    }
    index == bytes.len()
}

fn write_variable(
    state: &GameState,
    variable: &ValueOperand,
    operator: &str,
    value_operand: &ValueOperand,
    random_range: Option<RandomRange>,
    options: &ApplyEventEffectsOptions,
    selection: &[i64],
) -> Result<(), EffectError> {
    let ValueOperand::State {
        state_kind: StateKind::Variable,
        name,
        index,
    } = variable
    else {
        return Err(unsupported_effect(format!(
            "写非变量值 {}",
            describe_operand(variable)
        )));
    };
    if let Some(range) = random_range {
        let RandomRange { minimum, maximum } = range;
        if maximum < minimum {
            return Err(unsupported_effect(format!(
                "随机数范围不对（{minimum}..{maximum}）"
            )));
        }
        let value = options
            .random_int
            .as_ref()
            .map_or(minimum, |random_int| random_int(minimum, maximum));
        if value < minimum || value > maximum {
            return Err(EffectError::Message(format!(
                "假游戏的随机数 {value} 不在 {minimum}..{maximum} 内"
            )));
        }
        state.set_variable(name.clone(), *index, value);
        return Ok(());
    }
    let Some(right) = variable_operand_value(value_operand, state, Some(selection)) else {
        return Err(unsupported_effect(format!(
            "变量右操作数 {} 读不到",
            describe_operand(value_operand)
        )));
    };
    let current = state.variable_value(name, *index).unwrap_or(0);
    let value = match operator {
        "←" | "=" => right,
        "+" | "＋" => current.saturating_add(right),
        "-" | "－" => current.saturating_sub(right),
        "*" | "×" => current.saturating_mul(right),
        "/" | "÷" => {
            if right == 0 {
                return Err(unsupported_effect("变量除法除以 0"));
            }
            current.checked_div(right).unwrap_or(i64::MIN)
        }
        _ => return Err(unsupported_effect(format!("变量运算 {operator}"))),
    };
    state.set_variable(name.clone(), *index, value);
    Ok(())
}

fn variable_operand_value(
    operand: &ValueOperand,
    state: &GameState,
    selection: Option<&[i64]>,
) -> Option<i64> {
    match operand {
        ValueOperand::Immediate { value } => Some(*value),
        ValueOperand::State {
            state_kind,
            name,
            index,
        } => match state_kind {
            StateKind::Variable => Some(state.variable_value(name, *index).unwrap_or(0)),
            StateKind::Flag => Some(state.flag_value(name, *index).unwrap_or(0)),
            StateKind::Selection => selection_at(selection, *index),
            StateKind::Unknown => None,
        },
        ValueOperand::Unknown { .. } => None,
    }
}

fn apply_timer(
    state: &GameState,
    operation: TimerOperation,
    script: Option<&str>,
    seconds: Option<f64>,
    repeating: Option<i64>,
) -> Result<(), EffectError> {
    match operation {
        TimerOperation::Finish => {
            state.finish_timer(script);
            return Ok(());
        }
        TimerOperation::Reset => {
            state.reset_timer(script);
            return Ok(());
        }
        TimerOperation::Set => {}
    }
    let Some(script) = script.filter(|script| !script.is_empty()) else {
        return Err(unsupported_effect("开始计时器但没有脚本名"));
    };
    let seconds = seconds.unwrap_or(0.0);
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(unsupported_effect(format!(
            "计时器秒数不对（{}）",
            format_js_number(seconds)
        )));
    }
    let milliseconds = js_round(seconds * 1000.0) as i64;
    state.start_timer(script.to_owned(), milliseconds, repeating.unwrap_or(0) != 0)?;
    Ok(())
}

fn change_script(
    state: &GameState,
    script: Option<&str>,
    on_trigger: bool,
    options: &ApplyEventEffectsOptions,
) -> Result<(), EffectError> {
    let Some(script) = script.filter(|script| !script.is_empty()) else {
        return Err(unsupported_effect("换脚本但没有目标脚本名"));
    };
    if !on_trigger {
        // The flag graph already inlined the effects of a ChangeScript target into this event.
        return Ok(());
    }
    let Some(event_id) = options.event_id.as_deref() else {
        return Err(unsupported_effect(format!(
            "ChangeScriptAtOnTrigger {script} 不知道改的是哪个事件对象"
        )));
    };
    state.set_script_override(event_id, script)?;
    Ok(())
}

fn change_vehicle(
    state: &GameState,
    operation: VehicleOperation,
    vehicle: Option<&str>,
) -> Result<(), EffectError> {
    if operation == VehicleOperation::Dismount {
        if state.snapshot().vehicle.is_none() {
            return Err(EffectError::Message(
                "假游戏不能在没骑交通工具时下车".to_owned(),
            ));
        }
        state.set_riding(false)?;
        return Ok(());
    }
    let Some(kind) = vehicle.and_then(vehicle_kind_named) else {
        return Err(unsupported_effect(format!(
            "上下未知交通工具「{}」",
            vehicle.unwrap_or("")
        )));
    };
    let snapshot = state.snapshot();
    let current = snapshot
        .vehicle
        .as_ref()
        .filter(|current| current.kind == kind);
    state.set_vehicle(Some(VehicleState {
        kind,
        map_id: snapshot.position.map_id,
        cell: snapshot.position.cell,
        riding: true,
        enabled: Some(true),
        transportation_id: Some(
            current
                .and_then(|current| current.transportation_id)
                .flatten(),
        ),
    }));
    Ok(())
}

fn evaluate_condition(
    condition: &Condition,
    flags: &FlagState,
    selection: Option<&[i64]>,
    variables: &VariableState,
    facing: Option<Facing>,
    leader: Option<i64>,
) -> Truth {
    match condition {
        Condition::PlayerDirection { target_slot } => {
            let Some(facing) = facing else {
                return Truth::Unknown;
            };
            truth(direction_slot(facing) == *target_slot)
        }
        Condition::Leader { leader_id } => {
            let Some(leader) = leader else {
                return Truth::Unknown;
            };
            truth(leader == *leader_id)
        }
        Condition::Comparison {
            left,
            operator,
            right,
        } => {
            let Some(left) = operand_value(left, flags, selection, variables) else {
                return Truth::Unknown;
            };
            let Some(right) = operand_value(right, flags, selection, variables) else {
                return Truth::Unknown;
            };
            match operator.as_str() {
                "＝" | "=" => truth(left == right),
                "≠" | "!=" => truth(left != right),
                "＜" | "<" => truth(left < right),
                "＞" | ">" => truth(left > right),
                "≤" | "<=" => truth(left <= right),
                "≥" | ">=" => truth(left >= right),
                _ => Truth::Unknown,
            }
        }
        Condition::EntityActive { .. }
        | Condition::OriginalAudioType
        | Condition::Unknown { .. } => Truth::Unknown,
    }
}

fn operand_value(
    operand: &ValueOperand,
    flags: &FlagState,
    selection: Option<&[i64]>,
    variables: &VariableState,
) -> Option<i64> {
    match operand {
        ValueOperand::Immediate { value } => Some(*value),
        ValueOperand::State {
            state_kind,
            name,
            index,
        } => match state_kind {
            StateKind::Flag => Some(flags.get(&flag_key(name, *index)).copied().unwrap_or(0)),
            StateKind::Variable => {
                Some(variables.get(&flag_key(name, *index)).copied().unwrap_or(0))
            }
            StateKind::Selection => selection_at(selection, *index),
            StateKind::Unknown => None,
        },
        ValueOperand::Unknown { .. } => None,
    }
}

fn selection_at(selection: Option<&[i64]>, index: i64) -> Option<i64> {
    let selection = selection?;
    let index = usize::try_from(index).ok()?;
    selection.get(index).copied()
}

fn evaluate_all(
    values: &[PathCondition],
    flags: &FlagState,
    selection: Option<&[i64]>,
    variables: &VariableState,
    facing: Option<Facing>,
    leader: Option<i64>,
) -> Truth {
    let mut unknown = false;
    for value in values {
        let current = evaluate_event_path(value, flags, selection, variables, facing, leader);
        if current == Truth::False {
            return Truth::False;
        }
        if current == Truth::Unknown {
            unknown = true;
        }
    }
    if unknown { Truth::Unknown } else { Truth::True }
}

fn evaluate_any(
    values: &[PathCondition],
    flags: &FlagState,
    selection: Option<&[i64]>,
    variables: &VariableState,
    facing: Option<Facing>,
    leader: Option<i64>,
) -> Truth {
    let mut unknown = false;
    for value in values {
        let current = evaluate_event_path(value, flags, selection, variables, facing, leader);
        if current == Truth::True {
            return Truth::True;
        }
        if current == Truth::Unknown {
            unknown = true;
        }
    }
    if unknown {
        Truth::Unknown
    } else {
        Truth::False
    }
}

fn invert(value: Truth) -> Truth {
    match value {
        Truth::True => Truth::False,
        Truth::False => Truth::True,
        Truth::Unknown => Truth::Unknown,
    }
}

fn truth(value: bool) -> Truth {
    if value { Truth::True } else { Truth::False }
}

fn describe_operand(operand: &ValueOperand) -> String {
    match operand {
        ValueOperand::Immediate { value } => value.to_string(),
        ValueOperand::State { name, index, .. } => format!("{name}[{index}]"),
        ValueOperand::Unknown { name } => name.clone(),
    }
}

fn unsupported(entry: &EventEffect, detail: impl std::fmt::Display) -> SimEffectsError {
    SimEffectsError::new(format!(
        "假游戏不支持效果 {detail}（脚本 {} 第 {} 条）",
        entry.script_name, entry.instruction_index
    ))
}

fn unsupported_effect(detail: impl Into<String>) -> EffectError {
    EffectError::Unsupported(detail.into())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ffpr_data::{
        Condition, EffectOccurrence, EventEffect, ItemOperation, PartyOperation, PathCondition,
        RandomRange, ScriptEffect, ScriptEffectPayload, ScriptOperands, StateKind, SysCallMeaning,
        Truth, ValueOperand, always,
    };
    use serde_json::json;

    use super::{
        ApplyEventEffectsOptions, EventLayers, EventScriptStatus, EventSelection, PendingBattle,
        PendingChoice, SimEffectsError, apply_event_effects, evaluate_event_path,
    };
    use crate::sim::repository::GameRepository;
    use crate::sim::state::GameState;
    use crate::sim::testing::{events_fixture_repository, test_party};
    use crate::sim::types::{
        Facing, FlagEntry, GameScene, GameStateInit, ItemStack, PositionState, TimerEntry,
        VehicleKind, VehicleState,
    };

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

    fn flag(kind: &str, index: i64, value: i64) -> FlagEntry {
        FlagEntry {
            kind: kind.to_owned(),
            index,
            value,
        }
    }

    fn events_state(
        cell: [i64; 2],
        facing: Facing,
        flags: Vec<FlagEntry>,
        items: Vec<ItemStack>,
    ) -> GameState {
        let mut init = GameStateInit::new(PositionState {
            map_id: 10,
            cell,
            layer: Some(1),
            facing,
        });
        init.party = Some(test_party());
        init.flags = Some(flags);
        init.items = Some(items);
        GameState::new(init).expect("events test state")
    }

    fn events_state_at(cell: [i64; 2], facing: Facing) -> GameState {
        events_state(cell, facing, Vec::new(), Vec::new())
    }

    fn node_effects(graph: &ffpr_data::FlagGraph, script_name: &str) -> Vec<EventEffect> {
        graph
            .nodes
            .iter()
            .find(|node| node.script_name == script_name)
            .map(|node| node.effects.clone())
            .unwrap_or_else(|| panic!("fixture graph should have node {script_name}"))
    }

    fn leader_path(leader_id: i64) -> PathCondition {
        PathCondition::atom(Condition::Leader { leader_id })
    }

    // --- Ported from test/io/sim/conditions.test.ts ---

    #[test]
    fn branch_by_leader_compares_the_first_party_slots_character_id() {
        let flags = ffpr_data::FlagState::new();
        let variables = super::VariableState::new();
        assert_eq!(
            evaluate_event_path(&leader_path(1), &flags, None, &variables, None, Some(1)),
            Truth::True
        );
        assert_eq!(
            evaluate_event_path(&leader_path(1), &flags, None, &variables, None, Some(2)),
            Truth::False
        );
        assert_eq!(
            evaluate_event_path(&leader_path(4), &flags, None, &variables, None, Some(4)),
            Truth::True
        );
    }

    #[test]
    fn a_leader_branch_is_unknown_when_the_party_has_no_character_id() {
        let flags = ffpr_data::FlagState::new();
        let variables = super::VariableState::new();
        // TypeScript covers both `null` and `undefined`; Rust represents both as `None`.
        assert_eq!(
            evaluate_event_path(&leader_path(1), &flags, None, &variables, None, None),
            Truth::Unknown
        );
    }

    // --- Ported from test/io/sim/events.test.ts (cases that only need effects/jumps) ---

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
        let state = events_state(
            [2, 2],
            Facing::Down,
            Vec::new(),
            vec![ItemStack {
                item_id: 57,
                count: 2,
            }],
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
        let state = events_state_at([2, 2], Facing::Down);
        let effects = node_effects(&graph, "sc_e_step");

        let result = apply_event_effects(&state, &effects, options(&repository))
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
    async fn a_choice_stops_the_replay_and_resumes_on_the_selected_branch() {
        let (repository, graph) = events_fixture_repository().await;
        let effects = node_effects(&graph, "sc_e_choice");
        let first = events_state_at([3, 5], Facing::Up);
        let stopped = apply_event_effects(&first, &effects, options(&repository))
            .expect("choice should pause");
        assert_eq!(stopped.status, EventScriptStatus::Choice);
        assert_eq!(
            stopped.choice,
            Some(PendingChoice {
                mode: 2,
                default_choice: 0
            })
        );
        assert_eq!(first.snapshot().scene, GameScene::Choice);
        assert_eq!(first.flag_value("ScenarioFlag1", 31), None);

        let mut true_options = options(&repository);
        true_options.selection = Some(EventSelection::Single(1));
        true_options.start_index = Some(stopped.next_index);
        let true_branch = apply_event_effects(&first, &effects, true_options)
            .expect("selected branch should apply");
        assert_eq!(true_branch.status, EventScriptStatus::Done);
        assert_eq!(first.flag_value("ScenarioFlag1", 31), Some(1));
        assert_eq!(first.flag_value("ScenarioFlag1", 30), None);

        let second = events_state_at([3, 5], Facing::Up);
        let second_stopped = apply_event_effects(&second, &effects, options(&repository))
            .expect("second choice should pause");
        let mut second_options = options(&repository);
        second_options.selection = Some(EventSelection::Single(0));
        second_options.start_index = Some(second_stopped.next_index);
        apply_event_effects(&second, &effects, second_options)
            .expect("second selected branch should apply");
        assert_eq!(second.flag_value("ScenarioFlag1", 30), Some(1));
        assert_eq!(second.flag_value("ScenarioFlag1", 31), None);
    }

    #[tokio::test]
    async fn a_battle_stops_at_the_battle_scene_and_the_after_battle_continuation_runs() {
        let (repository, graph) = events_fixture_repository().await;
        let state = events_state(
            [3, 3],
            Facing::Up,
            vec![flag("ScenarioFlag1", 1, 1), flag("ScenarioFlag1", 24, 0)],
            vec![ItemStack {
                item_id: 44,
                count: 1,
            }],
        );
        let layers = EventLayers::new();
        let effects = node_effects(&graph, "sc_e_door");
        let mut battle_options = options(&repository);
        battle_options.layers = Some(layers.clone());
        let result = apply_event_effects(&state, &effects, battle_options)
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
        let after: Vec<EventEffect> = effects
            .into_iter()
            .filter(|effect| effect.after_battle)
            .collect();
        let mut after_options = options(&repository);
        after_options.layers = Some(layers);
        let continued = apply_event_effects(&state, &after, after_options)
            .expect("after-battle continuation should apply");
        assert_eq!(continued.status, EventScriptStatus::Done);
        assert_eq!(state.flag_value("ScenarioFlag1", 25), Some(1));
        assert_eq!(state.snapshot().scene, GameScene::Free);
    }

    #[tokio::test]
    async fn a_script_map_change_moves_the_party_to_the_exported_arrival_point() {
        let (repository, graph) = events_fixture_repository().await;
        let state = events_state_at([4, 3], Facing::Down);
        let effects = node_effects(&graph, "sc_e_map");

        let result = apply_event_effects(&state, &effects, options(&repository))
            .expect("map change should apply");
        assert_eq!(result.status, EventScriptStatus::Done);
        assert!(result.map_changed);
        assert_eq!(state.snapshot().position.map_id, 11);
        assert_eq!(state.snapshot().position.cell, [2, 2]);
    }

    #[tokio::test]
    async fn a_map_change_without_an_exported_arrival_point_stops_instead_of_guessing() {
        let (repository, graph) = events_fixture_repository().await;
        let state = events_state_at([0, 1], Facing::Down);
        let effects = node_effects(&graph, "sc_e_missing_landing");

        let error = apply_event_effects(&state, &effects, options(&repository))
            .expect_err("missing landing should fail");
        assert!(
            error.to_string().contains("落点未知（地图 11 到达点 999）"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn party_join_and_leave_follow_the_scripted_sys_call() {
        let (repository, graph) = events_fixture_repository().await;
        let state = events_state_at([3, 4], Facing::Up);
        let join = node_effects(&graph, "sc_e_join");
        apply_event_effects(&state, &join, options(&repository)).expect("party join");
        assert!(
            state
                .snapshot()
                .party
                .iter()
                .any(|member| member.name == "仮想員")
        );

        let leave = node_effects(&graph, "sc_e_leave");
        apply_event_effects(&state, &leave, options(&repository)).expect("party leave");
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
        let state = events_state_at([3, 4], Facing::Up);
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
        let state = events_state_at([3, 4], Facing::Up);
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
        let state = events_state_at([3, 4], Facing::Up);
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
        let state = events_state_at([5, 4], Facing::Up);
        state.set_vehicle(Some(VehicleState {
            kind: VehicleKind::Ship,
            map_id: 10,
            cell: [5, 4],
            riding: true,
            enabled: None,
            transportation_id: None,
        }));
        let effects = node_effects(&graph, "sc_e_dismount");
        apply_event_effects(&state, &effects, options(&repository)).expect("dismount");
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
        let state = events_state_at([5, 3], Facing::Up);
        let effects = node_effects(&graph, "sc_e_bad");
        let error = apply_event_effects(&state, &effects, options(&repository))
            .expect_err("unsupported effect should fail");
        assert_eq!(
            error.to_string(),
            "假游戏不支持效果 SetEventSkipMode 的事件跳过模式没有可回放的状态（脚本 sc_e_bad 第 0 条）"
        );
    }

    #[tokio::test]
    async fn a_numeric_condition_id_resolves_its_name_through_condition_csv() {
        let (repository, graph) = events_fixture_repository().await;
        let state = events_state_at([2, 1], Facing::Up);
        let effects = node_effects(&graph, "sc_e_condition_number");
        apply_event_effects(&state, &effects, options(&repository)).expect("add condition");
        assert_eq!(
            state.snapshot().party[0].statuses,
            vec!["无法战斗".to_owned()]
        );
    }

    #[tokio::test]
    async fn an_unknown_numeric_condition_keeps_its_number_and_notes_it_in_debug() {
        let (repository, graph) = events_fixture_repository().await;
        let state = events_state_at([3, 1], Facing::Up);
        let effects = node_effects(&graph, "sc_e_condition_unknown");
        apply_event_effects(&state, &effects, options(&repository)).expect("add unknown condition");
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
        let state = events_state_at([2, 1], Facing::Up);
        let add = node_effects(&graph, "sc_e_condition_number");
        apply_event_effects(&state, &add, options(&repository)).expect("add condition");
        state.move_to([4, 1]);
        let remove = node_effects(&graph, "sc_e_remove_condition_number");
        apply_event_effects(&state, &remove, options(&repository)).expect("remove condition");
        assert!(state.snapshot().party[0].statuses.is_empty());
    }

    #[tokio::test]
    async fn set_vehicle_places_the_named_transportation_at_its_exported_cell() {
        let (repository, graph) = events_fixture_repository().await;
        let state = events_state_at([2, 2], Facing::Up);
        let effects = node_effects(&graph, "sc_e_set_vehicle");
        apply_event_effects(&state, &effects, options(&repository)).expect("SetVehicle");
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
        let state = events_state_at([3, 2], Facing::Up);
        state.set_vehicle(Some(VehicleState {
            kind: VehicleKind::Ship,
            map_id: 10,
            cell: [3, 1],
            riding: false,
            enabled: None,
            transportation_id: None,
        }));
        let effects = node_effects(&graph, "sc_e_on_vehicle");
        apply_event_effects(&state, &effects, options(&repository)).expect("OnTheVehicle");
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
        let state = events_state_at([4, 2], Facing::Up);
        state.add_money(100).expect("add money");
        let effects = node_effects(&graph, "sc_e_remove_gil");
        apply_event_effects(&state, &effects, options(&repository)).expect("RemoveGil");
        assert_eq!(state.snapshot().money, 60);
    }

    #[tokio::test]
    async fn msg_pages_pause_dialog_and_close_before_the_next_page() {
        let (repository, graph) = events_fixture_repository().await;
        let state = events_state_at([0, 4], Facing::Down);
        let effects = node_effects(&graph, "sc_e_gift");

        let first =
            apply_event_effects(&state, &effects, options(&repository)).expect("first page");
        assert_eq!(first.status, EventScriptStatus::Dialog);
        assert_eq!(first.next_index, 1);
        assert_eq!(
            state
                .snapshot()
                .dialog
                .as_ref()
                .map(|dialog| dialog.lines.clone()),
            Some(vec!["TEST_GIFT_1".to_owned()])
        );
        state.close_dialog_page();

        let mut second_options = options(&repository);
        second_options.start_index = Some(1);
        let second = apply_event_effects(&state, &effects, second_options).expect("second page");
        assert_eq!(second.status, EventScriptStatus::Dialog);
        assert_eq!(
            state
                .snapshot()
                .dialog
                .as_ref()
                .map(|dialog| dialog.lines.clone()),
            Some(vec!["TEST_GIFT_2".to_owned()])
        );
        state.close_dialog_page();

        let mut third_options = options(&repository);
        third_options.start_index = Some(2);
        let third = apply_event_effects(&state, &effects, third_options).expect("gift item");
        assert_eq!(third.status, EventScriptStatus::Done);
        assert_eq!(state.snapshot().scene, GameScene::Free);
        assert_eq!(
            state.snapshot().items,
            vec![ItemStack {
                item_id: 10,
                count: 5
            }]
        );
    }

    #[tokio::test]
    async fn calc_writes_variables_and_change_script_records_only_on_trigger_overrides() {
        let (repository, graph) = events_fixture_repository().await;
        let state = events_state_at([0, 3], Facing::Up);

        let calc = node_effects(&graph, "sc_e_calc");
        apply_event_effects(&state, &calc, options(&repository)).expect("Calc");
        assert_eq!(state.variable_value("Variable1", 0), Some(7));

        let change = node_effects(&graph, "sc_e_change");
        apply_event_effects(&state, &change, options(&repository)).expect("ChangeScript");
        assert_eq!(state.flag_value("ScenarioFlag1", 70), Some(1));
        assert_eq!(state.script_override("ev_test"), None);

        let mut at_trigger_options = options(&repository);
        at_trigger_options.event_id = Some("ev_test".to_owned());
        let at_trigger = node_effects(&graph, "sc_e_at_trigger");
        apply_event_effects(&state, &at_trigger, at_trigger_options)
            .expect("ChangeScriptAtOnTrigger");
        assert_eq!(state.flag_value("ScenarioFlag1", 73), Some(1));
        assert_eq!(
            state.script_override("ev_test").as_deref(),
            Some("sc_e_changed")
        );
    }

    #[tokio::test]
    async fn timer_effects_start_and_finish_the_scripted_timer() {
        let (repository, graph) = events_fixture_repository().await;
        let state = events_state_at([0, 0], Facing::Up);

        let start = node_effects(&graph, "sc_e_timer");
        apply_event_effects(&state, &start, options(&repository)).expect("SetTimer");
        assert_eq!(
            state.snapshot().timers,
            vec![TimerEntry {
                script: "sc_timer_timeout".to_owned(),
                milliseconds: 2500,
                remaining_ms: 2500,
                repeating: false,
            }]
        );

        let finish = node_effects(&graph, "sc_e_finish_timer");
        apply_event_effects(&state, &finish, options(&repository)).expect("FinishTimer");
        assert!(state.snapshot().timers.is_empty());
    }

    #[test]
    fn effect_results_serialize_with_ts_field_order_and_null_fields() {
        let result = super::ApplyEventEffectsResult {
            status: EventScriptStatus::Battle,
            next_index: 2,
            choice: None,
            battle: Some(PendingBattle {
                group_id: 441,
                boss: true,
                continuation: None,
            }),
            name: None,
            map_changed: false,
            visible_layers: vec!["ev_lobster".to_owned()],
        };
        let encoded = serde_json::to_value(&result).expect("serialize result");
        assert_eq!(
            encoded,
            json!({
                "status": "battle",
                "nextIndex": 2,
                "choice": null,
                "battle": {"groupId": 441, "boss": true, "continuation": null},
                "name": null,
                "mapChanged": false,
                "visibleLayers": ["ev_lobster"]
            })
        );
    }

    #[test]
    fn error_type_preserves_the_chinese_message() {
        let error = SimEffectsError("测试错误".to_owned());
        assert_eq!(error.to_string(), "测试错误");
    }
}
