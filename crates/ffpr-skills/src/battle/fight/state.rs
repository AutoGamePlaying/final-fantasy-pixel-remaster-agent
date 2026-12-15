//! Reading one battle turn and the predicates the loop branches on (task 14): the typed battle
//! menu, party wipes, both sides after the older-bridge sample fallback, the bag, and the
//! strategy snapshot built by task 07's `battle_snapshot`. The old loop narrowed raw replies and
//! translated status names itself; `io` and the rule engine now do both.
//!
//! Corresponds to TypeScript `src/skills/battle/fight/state.ts` (`docs/migration-plan.md` §3 and
//! §6 M5).

use std::collections::{BTreeMap, HashMap};

use ffpr_data::shared::Json;
use ffpr_io::replies::{BattleMenu, BattleUnit, PartyMember, Sample};
use ffpr_io::types::GameIO;
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::battle::record::BattleRecordEvent;
use crate::battle::rules::{
    BattleCatalog, BattleSnapshot, BattleSnapshotInput, ElementKnowledge, OrderedMap, Situation,
    battle_snapshot, snapshot_events, statuses,
};
use crate::menu::{MenuContext, MenuError, menu_context};

use super::types::{BattleRows, FightState};

// The bridge translates UnableFight to `战斗不能`; a bridge that sends the game's own Chinese
// words sends `无法战斗`. Either means the member cannot act.
pub const DOWN_STATUS: &[&str] = &["战斗不能", "无法战斗"];

/// The battle menu as the typed client reads it.
pub async fn read_menu(context: &MenuContext<'_>) -> Result<BattleMenu, MenuError> {
    context.battlemenu().await
}

/// The sample, or `None` when it cannot be read (a test fake without the op, or a transient
/// failure); then there is no countdown to flee and no job data. Cancellation still reaches the
/// tool boundary.
pub async fn read_sample(context: &MenuContext<'_>) -> Result<Option<Sample>, MenuError> {
    match context.sample().await {
        Ok(sample) => Ok(Some(sample)),
        Err(error) => {
            if is_abort_error(context.cancel) {
                Err(error)
            } else {
                Ok(None)
            }
        }
    }
}

/// True when the current tool call has been cancelled.
pub fn is_abort_error(cancel: &CancellationToken) -> bool {
    cancel.is_cancelled()
}

/// Minimal unit fields needed by [`fallen`] and [`party_wiped`].
pub trait HasHpStatus {
    fn unit_hp(&self) -> Option<i64>;
    fn unit_status(&self) -> &[String];
}

impl HasHpStatus for BattleUnit {
    fn unit_hp(&self) -> Option<i64> {
        self.hp
    }

    fn unit_status(&self) -> &[String] {
        &self.status
    }
}

impl HasHpStatus for PartyMember {
    fn unit_hp(&self) -> Option<i64> {
        self.hp
    }

    fn unit_status(&self) -> &[String] {
        &self.status
    }
}

/// True when the unit has no HP or the game's "cannot fight" state.
pub fn fallen<U: HasHpStatus>(unit: &U) -> bool {
    if let Some(hp) = unit.unit_hp()
        && hp <= 0
    {
        return true;
    }
    let row = Value::Object(Map::from_iter([(
        "status".to_owned(),
        Value::Array(
            unit.unit_status()
                .iter()
                .cloned()
                .map(Value::String)
                .collect(),
        ),
    )]));
    statuses(&row)
        .iter()
        .any(|status| DOWN_STATUS.iter().any(|word| status.contains(word)))
}

/// Nobody in the party can act: every member has no HP or the game's "cannot fight" state.
pub fn party_wiped<U: HasHpStatus>(players: &[U]) -> bool {
    !players.is_empty() && players.iter().all(fallen)
}

/// Both sides of a reading: a side falls back to `sample.battle` only when the menu could not
/// read it (`None`); an empty slice is a real "no rows", the same rule `battle_snapshot` uses
/// (task 38).
pub fn battle_rows(menu: &BattleMenu, sample: Option<&Sample>) -> BattleRows {
    let fallback = sample.and_then(|s| s.battle.as_ref());
    let players = menu
        .players
        .as_ref()
        .or_else(|| fallback.and_then(|battle| battle.players.as_ref()))
        .cloned()
        .unwrap_or_default();
    let enemies = menu
        .enemies
        .as_ref()
        .or_else(|| fallback.and_then(|battle| battle.enemies.as_ref()))
        .cloned()
        .unwrap_or_default();
    BattleRows { players, enemies }
}

/// The enemy names for a wipe report, once each. `io` has already stripped icon markers.
pub fn enemy_names(enemies: &[BattleUnit]) -> String {
    let mut seen: Vec<&str> = Vec::new();
    for enemy in enemies {
        let name = enemy.name.as_deref().map(str::trim).unwrap_or("");
        if !name.is_empty() && !seen.contains(&name) {
            seen.push(name);
        }
    }
    seen.join("、")
}

/// Someone's command list has the keys.
pub fn ready(menu: &BattleMenu) -> bool {
    if menu.actor.as_deref().unwrap_or("").is_empty() || menu.commands.is_empty() {
        return false;
    }
    if menu.menu_state.as_deref() != Some("CommandSelecting") {
        return false;
    }
    let state = menu
        .target
        .as_ref()
        .and_then(|target| target.state.as_deref());
    state.is_none() || state == Some("None")
}

pub fn target_open(menu: &BattleMenu) -> bool {
    let state = menu
        .target
        .as_ref()
        .and_then(|target| target.state.as_deref());
    state.is_some() && state != Some("None")
}

pub fn list_open(menu: &BattleMenu) -> bool {
    let open = |state: Option<&str>| state.is_some() && state != Some("None");
    open(menu.ability_state.as_deref()) || open(menu.item_state.as_deref())
}

/// The command list has the keys, with no magic/item list drawn over it. `ready()` alone was
/// true while an item list was open (the battle menu keeps CommandSelecting underneath), so a
/// failed item rule left the list open and the next keys passed the turn (task 41).
pub fn command_ready(menu: &BattleMenu) -> bool {
    ready(menu) && !list_open(menu)
}

/// Input bundle for [`snapshot_of`].
pub struct SnapshotOfInput<'a> {
    pub menu: &'a BattleMenu,
    pub sample: Option<&'a Sample>,
    pub actor: &'a str,
    pub turn: i64,
    pub seconds: f64,
    pub items: &'a OrderedMap<i64>,
    pub events: &'a [BattleRecordEvent],
    pub catalog: Option<BattleCatalog>,
}

/// One battle reading as the strategy snapshot task 07 defines.
pub fn snapshot_of(input: SnapshotOfInput<'_>) -> BattleSnapshot {
    let items: BTreeMap<String, i64> = input
        .items
        .iter()
        .map(|(name, &count)| (name.to_owned(), count))
        .collect();
    battle_snapshot(BattleSnapshotInput {
        menu: input.menu,
        sample: input.sample,
        actor: Some(input.actor),
        turn: Some(input.turn),
        seconds: Some(input.seconds),
        items: Some(items),
        events: Some(snapshot_events(input.events)),
        catalog: input.catalog,
    })
}

/// The legacy situation the record's condition text is filled from. The new executor reads the
/// pure snapshot; this object exists only so a converted old table records values, as before:
/// `ally.hp_pct(38) < 50`. Rows are plain JSON so gambit's old expression reader can use them.
pub fn situation_of_rows<'a>(
    rows: &BattleRows,
    snapshot: &BattleSnapshot,
    elements: Option<&'a dyn ElementKnowledge>,
) -> Situation<'a> {
    let players: Vec<Json> = rows.players.iter().map(json_row).collect();
    let enemies: Vec<Json> = rows.enemies.iter().map(json_row).collect();
    Situation::new(snapshot.actor.as_deref().unwrap_or(""), players, enemies)
        .with_turn(snapshot.turn.unwrap_or(1))
        .with_boss(snapshot.boss == Some(true))
        .with_items(snapshot.items.clone().unwrap_or_default())
        .with_elements(elements)
        .with_not_escape(snapshot.not_escape == Some(true))
}

fn json_row(row: &BattleUnit) -> Json {
    let mut map = Json::new();
    if let Some(name) = &row.name {
        map.insert("name".to_owned(), Value::String(name.clone()));
    }
    if let Some(id) = row.id {
        map.insert("id".to_owned(), Value::from(id));
    }
    if let Some(book) = row.book {
        map.insert("book".to_owned(), Value::from(book));
    }
    map.insert("hp".to_owned(), Value::from(row.hp.unwrap_or(0)));
    if let Some(max_hp) = row.max_hp {
        map.insert("maxHp".to_owned(), Value::from(max_hp));
    }
    if let Some(mp) = row.mp {
        map.insert("mp".to_owned(), Value::from(mp));
    }
    map.insert(
        "status".to_owned(),
        Value::Array(row.status.iter().cloned().map(Value::String).collect()),
    );
    map.insert("boss".to_owned(), Value::Bool(row.boss));
    map
}

/// The initial cross-turn state of one battle.
pub fn new_fight_state(bag: &OrderedMap<i64>, now: f64) -> FightState {
    FightState {
        turns: Vec::new(),
        learned: Vec::new(),
        counts: HashMap::new(),
        ordered: OrderedMap::new(),
        bag: bag.clone(),
        pending: Vec::new(),
        idle_since: now,
        last_players: Vec::new(),
        last_enemies: Vec::new(),
    }
}

/// A convenience for callers that only have a `GameIO`, matching the menu skills' style.
pub fn state_context<'a>(io: &'a dyn GameIO, cancel: &'a CancellationToken) -> MenuContext<'a> {
    menu_context(io, cancel)
}
