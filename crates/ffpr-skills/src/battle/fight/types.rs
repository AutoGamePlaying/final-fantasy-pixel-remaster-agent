//! Battle execution loop types (task 14; control plan §4.6). The rule table decides what each
//! character does; this module only describes the loop's inputs, the small cross-turn state it
//! keeps explicitly, and what a finished fight reports. No I/O and no key presses live here.
//!
//! Corresponds to TypeScript `src/skills/battle/fight/types.ts` (`docs/migration-plan.md` §3 and
//! §6 M5).

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use ffpr_io::replies::{BattleUnit, ReplyError};
use ffpr_io::types::GameIoError;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use thiserror::Error;

use crate::battle::record::{
    BattleGap, BattleLog, BattleLogError, BattleRecordEvent, BattleSession, BattleSkipped,
    BattleTurnInput, BattleUnit as RecordBattleUnit, ElementLearner, ElementsError,
};
use crate::battle::rules::{
    Action, BattleCatalog, BattleSnapshot, Element, ElementKnowledge, InstinctOptions, OrderedMap,
    StrategyRuntime,
};
use crate::menu::MenuError;

/// Serializes an `f64` matching JavaScript `JSON.stringify` (integers without `.0`).
pub(crate) fn serialize_js_f64<S>(value: &f64, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    if *value == 0.0 {
        serializer.serialize_i64(0)
    } else if value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 {
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

/// Serializes an `Option<f64>` matching JavaScript `JSON.stringify`.
pub(crate) fn serialize_opt_js_f64<S>(value: &Option<f64>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match value {
        Some(number) => serialize_js_f64(number, serializer),
        None => serializer.serialize_none(),
    }
}

/// Failure returned by battle fight skills: transport/menu error, element-knowledge persistence
/// error, battle log error, or a Chinese failure message.
#[derive(Debug, Error)]
pub enum FightError {
    #[error(transparent)]
    Menu(#[from] MenuError),
    #[error(transparent)]
    Elements(#[from] ElementsError),
    #[error(transparent)]
    BattleLog(#[from] BattleLogError),
    #[error("{0}")]
    Failed(String),
}

impl FightError {
    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }
}

impl From<GameIoError> for FightError {
    fn from(error: GameIoError) -> Self {
        Self::Menu(MenuError::Io(error))
    }
}

impl From<ReplyError> for FightError {
    fn from(error: ReplyError) -> Self {
        Self::Menu(MenuError::Reply(error))
    }
}

/// The user-facing line sink the old battle code passed around (`say`).
pub type Say<'a> = &'a mut (dyn FnMut(String) + Send);

/// One completed turn, for a caller watching the battle (records and table checks).
///
/// Field order matches the object literal constructed in `src/skills/battle/fight/fight.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FightTurn {
    pub actor: String,
    pub rule: i64,
    pub condition: String,
    pub basis: String,
    pub text: String,
    pub skipped: Vec<BattleSkipped>,
    pub command: String,
    pub ability: String,
    pub target: String,
    pub target_name: String,
    pub done: String,
    pub item: Option<String>,
    pub before_enemies: Vec<RecordBattleUnit>,
    pub after_enemies: Vec<RecordBattleUnit>,
    pub before_players: Vec<RecordBattleUnit>,
    pub after_players: Vec<RecordBattleUnit>,
}

impl FightTurn {
    /// Converts this turn into the narrower `BattleTurnInput` recorded by [`BattleSession::turn`].
    pub fn to_turn_input(&self) -> BattleTurnInput {
        BattleTurnInput {
            actor: self.actor.clone(),
            rule: self.rule,
            condition: self.condition.clone(),
            basis: Some(self.basis.clone()),
            text: Some(self.text.clone()),
            skipped: self.skipped.clone(),
            command: self.command.clone(),
            ability: self.ability.clone(),
            target_name: self.target_name.clone(),
            done: self.done.clone(),
            item: self.item.clone(),
            before_enemies: self.before_enemies.clone(),
            after_enemies: self.after_enemies.clone(),
            before_players: self.before_players.clone(),
            after_players: self.after_players.clone(),
        }
    }
}

/// What `act()` decided and why, kept for the battle record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActDecision {
    pub action: Action,
    pub condition: String,
    /// Rule origin label, e.g. `对策 1` / `阶段「合翅膀」第 2 条` / `规则 3` / `兜底` (task 41).
    pub basis: String,
    /// The rule in Chinese, as `describe_rule` / `describe_reaction` wrote it.
    pub text: String,
    pub skipped: Vec<BattleSkipped>,
    pub done: bool,
    /// 11-05: this turn's `逃跑` (Flee) rule got the party out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fled: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_opt_js_f64"
    )]
    pub fled_seconds: Option<f64>,
}

/// What one elemental spell is expected to hit, remembered until the next menu reading.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ElementalCast {
    pub element: Element,
    pub name: String,
    pub book: Option<i64>,
    pub slot: usize,
    pub before_hp: i64,
}

/// The small state the old loop kept in local variables or on the Game: how often each actor
/// has acted, what was ordered from the bag, what the bag held at the start, the pending casts,
/// the last rows read and how long the menu has been idle. Passed explicitly instead.
#[derive(Debug, Clone)]
pub struct FightState {
    pub turns: Vec<String>,
    pub learned: Vec<String>,
    pub counts: HashMap<String, i64>,
    /// Items ordered this battle: ATB queues commands before they act, so the bag still shows
    /// them (10-20: three potions went where one was meant).
    pub ordered: OrderedMap<i64>,
    pub bag: OrderedMap<i64>,
    pub pending: Vec<ElementalCast>,
    pub idle_since: f64,
    pub last_players: Vec<BattleUnit>,
    pub last_enemies: Vec<BattleUnit>,
}

/// Both sides of one battle reading, after the menu or the older sample fallback.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleRows {
    pub players: Vec<BattleUnit>,
    pub enemies: Vec<BattleUnit>,
}

/// What the loop needs to read a strategy snapshot and the record's legacy condition text.
pub struct ActContext<'a> {
    pub snapshot: &'a BattleSnapshot,
    /// The typed battle-menu rows, kept for element knowledge keyed by bestiary number.
    pub rows: &'a BattleRows,
    pub elements: Option<&'a dyn ElementKnowledge>,
    pub runtime: Option<&'a mut StrategyRuntime>,
    pub instinct: Option<InstinctOptions>,
}

/// Outcome of one [`fight`](super::fight) run.
///
/// Field order matches the object literals constructed in `src/skills/battle/fight/fight.ts`
/// (`error` and `fled`/`fledSeconds` are mutually exclusive).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FightResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// 11-05: the party escaped; no result judging and no patch-up after it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fled: Option<bool>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_opt_js_f64"
    )]
    pub fled_seconds: Option<f64>,
    pub turns: Vec<String>,
    /// What this battle learned about enemy elements, for the result text.
    pub learned: Vec<String>,
    /// The last party and enemies read from the battle menu, for judging without another query.
    pub players: Vec<BattleUnit>,
    pub enemies: Vec<BattleUnit>,
    /// Rules that kept hitting a missing item (task 41).
    pub gaps: Vec<BattleGap>,
}

/// Callback invoked synchronously after each completed turn in [`fight`](super::fight).
pub type OnTurnCallback<'a> = &'a mut (dyn FnMut(FightTurn) + Send);

/// Provider of bridge `battle.act` / `battle.hit` pushes for the strategy snapshot.
pub type EventsProvider<'a> = &'a (dyn Fn() -> Vec<BattleRecordEvent> + Send + Sync);

/// Let the caller watch the battle. `on_turn` must not await: the ATB keeps moving. The recorder
/// gets each turn as it is read. The tactician's live table rewrite and hold branch are not
/// migrated (`docs/migration-plan.md` §5).
#[derive(Default)]
pub struct FightOptions<'a> {
    pub on_turn: Option<OnTurnCallback<'a>>,
    /// The live record this battle writes to; each turn is added as it is read.
    pub record: Option<BattleSession>,
    /// Bridge `battle.act` / `battle.hit` pushes for the strategy snapshot; the record supplies them.
    pub events: Option<EventsProvider<'a>>,
    /// Task 104: timer flee and the emergency potion, from Config.
    pub instinct: Option<InstinctOptions>,
    /// Item and spell ids for the rule table (task 66); absent uses the FF5 default catalog.
    pub catalog: Option<BattleCatalog>,
}

impl fmt::Debug for FightOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FightOptions")
            .field("on_turn", &self.on_turn.as_ref().map(|_| "<fn>"))
            .field("record", &self.record.as_ref().map(|_| "<session>"))
            .field("events", &self.events.as_ref().map(|_| "<fn>"))
            .field("instinct", &self.instinct)
            .field("catalog", &self.catalog.as_ref().map(|_| "<catalog>"))
            .finish()
    }
}

/// Task 91's after-battle and pre-boss healing knobs (Config; the defaults are the request's).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchUpOptions {
    /// Heal anyone below this HP percentage (70 by default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hp_target: Option<i64>,
    /// Keep at least this share of a caster's max MP (30 by default); 0 before a boss/save point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mp_reserve_percent: Option<i64>,
    /// Use a healing item only below this HP percentage (40 by default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_hp_percent: Option<i64>,
    /// At a save point a tent/cottage may restore everyone, MP included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_tent: Option<bool>,
}

/// 11-05 (go/explore flee): try to run before the rule table fights.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegularOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flee: Option<bool>,
}

/// Async result returned by [`BattleHooks::report`].
pub type ReportFuture = Pin<Box<dyn Future<Output = Result<String, FightError>> + Send>>;

/// Hook selecting a map's battle table (`tableFor`).
pub type TableForHook = Arc<dyn Fn(Option<i64>) -> Option<Value> + Send + Sync>;

/// Hook selecting the 0-based index of a map's battle table (`tableIndexFor`).
pub type TableIndexForHook = Arc<dyn Fn(Option<i64>) -> Option<i64> + Send + Sync>;

/// Hook reporting a battle outcome (`report(mapId, verdict, detail)`).
pub type ReportHook = Arc<dyn Fn(Option<i64>, String, String) -> ReportFuture + Send + Sync>;

/// Activity log sink for a refused item-cursor move after battle (`onIncident`).
pub type IncidentHook = Arc<dyn Fn(String) + Send + Sync>;

/// The old Game's battle hooks: the table in use for a map's monsters, where the result goes,
/// and what battles learned about enemy elements. The tactician's rewrite hook is not migrated.
#[derive(Clone, Default)]
pub struct BattleHooks {
    pub table_for: Option<TableForHook>,
    /// Which of the map's tables `table_for` returned, 0-based; `None` when it is not a player table.
    pub table_index_for: Option<TableIndexForHook>,
    /// Where battle records go (task 36); absent in tests that only drive the keys.
    pub recorder: Option<BattleLog>,
    pub report: Option<ReportHook>,
    /// Task 82: the activity log sink for a refused item-cursor move after battle.
    pub on_incident: Option<IncidentHook>,
    pub elements: Option<Arc<dyn ElementLearner>>,
    /// Task 91: the after-battle HP/MP thresholds and reserve from Config.
    pub heal: Option<PatchUpOptions>,
    /// Task 104: the in-battle instinct knobs.
    pub instinct: Option<InstinctOptions>,
}

impl fmt::Debug for BattleHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BattleHooks")
            .field("table_for", &self.table_for.as_ref().map(|_| "<fn>"))
            .field(
                "table_index_for",
                &self.table_index_for.as_ref().map(|_| "<fn>"),
            )
            .field("recorder", &self.recorder.as_ref().map(|_| "<log>"))
            .field("report", &self.report.as_ref().map(|_| "<fn>"))
            .field("on_incident", &self.on_incident.as_ref().map(|_| "<fn>"))
            .field("elements", &self.elements.as_ref().map(|_| "<elements>"))
            .field("heal", &self.heal)
            .field("instinct", &self.instinct)
            .finish()
    }
}

/// Options for [`flee`](super::flee) / [`flee_with`](super::flee_with).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FleeOptions {
    /// Close an open magic/item list before holding, when `FLEE_CLOSE_MENU` is tuned to true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close_menu: Option<bool>,
}

/// Outcome of [`flee`](super::flee) / [`flee_with`](super::flee_with).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FleeResult {
    pub fled: bool,
    /// Seconds from the first hold to the battle scene ending.
    #[serde(serialize_with = "serialize_js_f64")]
    pub seconds: f64,
    /// Why it did not escape; `""` when it did.
    pub reason: String,
}
