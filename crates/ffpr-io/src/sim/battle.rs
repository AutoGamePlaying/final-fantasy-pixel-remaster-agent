//! Normal battles of the offline fake game (`docs/migration-plan.md` §2 principle 1, §4 and §6
//! M4; `docs/rust-plan.md` §2 R2).
//!
//! Corresponds to TypeScript `src/io/sim/battle.ts`. Walking feeds the encounter table and a
//! per-map step counter. Every map takes its target from `map.csv`'s
//! `required_steps_min`/`required_steps_max` band minus `subtract_steps`, while one cell adds
//! `foot_information.csv`'s 5 counter units; world-map `NonEncountArea` cells and
//! encounter-disabled vehicles pause the counter (task 71). When the counter reaches the target
//! the fake game rolls one formation with a seeded generator and enters the battle scene.
//! `keys`/`battle` then award the win directly: every enemy is registered in the bestiary,
//! experience and gil come from the monster rows, and the scene returns to free.
//!
//! Story battles, wipes and fleeing are not modeled yet. A request for one of those throws a
//! Chinese "假游戏还不支持" error instead of pretending the battle happened.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ffpr_data::shared::format_js_number;
use ffpr_data::{
    CellTuple, EncounterGroup, EncounterRow, EncounterScope, FlagGraph, GameData, MonsterRow,
    boss_group_by_id, encounter_group_by_id, encounters_for_map, encounters_for_world_cell,
    monster_by_id, monster_reward_by_id,
};
use indexmap::IndexSet;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use thiserror::Error;

use crate::replies::BattleUnit;
use crate::types::{Fields, Reply};

use super::field::position_body;
use super::repository::GameRepository;
use super::state::{GameState, SimStateError};
use super::types::{GameScene, PartyMemberState, VehicleKind};

/// Errors returned by [`SimBattle`] and [`seeded_random`].
///
/// Chinese error messages match `src/io/sim/battle.ts` verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct SimBattleError(pub String);

impl SimBattleError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl From<SimStateError> for SimBattleError {
    fn from(error: SimStateError) -> Self {
        Self(error.0)
    }
}

/// Options for [`SimBattle::new`], mirroring `SimBattleOptions` in `battle.ts`.
///
/// Numbers are `f64` because they are JavaScript numbers in TypeScript and the fake game
/// validates them with `Number.isInteger` (passing a non-integer is a Chinese error, not a type
/// mismatch).
#[derive(Debug, Clone, Default)]
pub struct SimBattleOptions {
    /// Walked cells between normal battles; 0 turns walking-triggered battles off.
    pub encounter_every_steps: Option<f64>,
    /// Seed for the weighted formation choice; the same seed and inputs pick the same battle.
    pub seed: Option<f64>,
    /// Flag graph for event-only boss groups (`EncountBoss`); without it story battles stop.
    pub graph: Option<FlagGraph>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleStats {
    pub battles: i64,
    pub wins: i64,
    pub escapes: i64,
    pub kills: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleEnemy {
    pub monster_id: i64,
    pub name: String,
    pub book_id: Option<i64>,
    pub level: Option<i64>,
    pub hp: i64,
    pub max_hp: i64,
    pub mp: i64,
    pub boss: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveBattle {
    pub group_id: i64,
    pub enemies: Vec<BattleEnemy>,
    pub not_escape: bool,
    pub started_ms: i64,
    /// The event whose Encount/EncountBoss started this battle; `None` (`null`) for a random one.
    pub event_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BattleReward {
    pub exp: i64,
    pub gil: i64,
    pub books: Vec<i64>,
    /// Enemy names whose monster.csv row (or exp/gil cell) is missing.
    pub unknown: Vec<String>,
}

const CONFIRM_KEYS: [&str; 2] = ["Enter", "TextEnter"];
const FLEE_KEYS: [&str; 3] = ["Escape", "Flee", "Run"];

struct Progress {
    units: i64,
    target: f64,
}

struct SimBattleInner {
    state: GameState,
    repository: GameRepository,
    /// Test/host override; `None` means use the map's `map.csv` step range.
    fixed_every_steps: Option<f64>,
    graph: Option<FlagGraph>,
    random: Box<dyn FnMut() -> f64 + Send + Sync>,
    /// Per-map walked steps and the random target for this visit. `SaveMapData.MoveCount`
    /// restores the counter when a map is re-entered, so the fake game keeps one entry per map
    /// instead of one global counter: dungeon steps must not make the first world-map step fight.
    progress: HashMap<i64, Progress>,
    current_battle: Option<ActiveBattle>,
    counters: BattleStats,
}

impl SimBattleInner {
    fn step(&mut self, steps: i64) -> Result<bool, SimBattleError> {
        if steps <= 0 || self.current_battle.is_some() {
            return Ok(false);
        }
        if !self.vehicle_encounters() {
            return Ok(false);
        }
        let snapshot = self.state.snapshot();
        let map_id = snapshot.position.map_id;
        if self.in_no_encount_area(map_id, snapshot.position.cell) {
            return Ok(false);
        }
        let rows = self.encounter_rows()?;
        if rows.is_empty() {
            return Ok(false);
        }
        let target = match self.progress.get(&map_id) {
            Some(entry) => entry.target,
            None => {
                let target = self.roll_target(map_id)?;
                self.progress.insert(map_id, Progress { units: 0, target });
                target
            }
        };
        let added = steps.saturating_mul(self.step_units());
        let units = match self.progress.get_mut(&map_id) {
            Some(entry) => {
                entry.units = entry.units.saturating_add(added);
                entry.units
            }
            None => 0,
        };
        if (units as f64) < target {
            return Ok(false);
        }
        let next_target = self.roll_target(map_id)?;
        self.progress.insert(
            map_id,
            Progress {
                units: 0,
                target: next_target,
            },
        );
        self.begin(&rows)?;
        Ok(true)
    }

    /// Counter units per walked cell; 1 only for self-written fixtures without the master table.
    fn step_units(&self) -> i64 {
        self.repository.encounter_step_units().unwrap_or(1)
    }

    /// Draw the next encounter target in counter units. The map gives the band; `subtract_steps`
    /// lowers its floor (dungeons 5, world maps 0). One walked cell then adds `step_units()`, so
    /// the same formula covers dungeons (100..150 / 5 = 20..30 cells) and world maps (125..175 / 5
    /// = 25..35 cells). A test/host override fixes the target in **cells**, not units.
    fn roll_target(&mut self, map_id: i64) -> Result<f64, SimBattleError> {
        if let Some(fixed) = self.fixed_every_steps {
            return Ok(if fixed <= 0.0 {
                f64::INFINITY
            } else {
                fixed * self.step_units() as f64
            });
        }
        let map = self.repository.map(map_id);
        let min = map.and_then(|map| map.required_steps_min.flatten());
        let max = map.and_then(|map| map.required_steps_max.flatten());
        let (Some(min), Some(max)) = (min, max) else {
            return Err(SimBattleError::new(format!(
                "假游戏地图 {map_id} 有遇敌表，但导出没有 required_steps_min/max；重新导出地图数据"
            )));
        };
        if min <= 0 || max <= 0 {
            return Err(SimBattleError::new(format!(
                "假游戏地图 {map_id} 有遇敌表，但导出没有 required_steps_min/max；重新导出地图数据"
            )));
        }
        let low = min.min(max);
        let high = min.max(max);
        let drawn = low as f64 + ((self.random)() * ((high - low + 1) as f64)).floor();
        let subtract = map
            .and_then(|map| map.subtract_steps.flatten())
            .unwrap_or(0)
            .max(0);
        Ok((drawn - subtract as f64).max(1.0))
    }

    /// `object_type` 23 (`NonEncountArea`) on the loaded world map, inclusive rectangle.
    fn in_no_encount_area(&self, map_id: i64, cell: CellTuple) -> bool {
        let data = self.repository.game_data();
        let Some(mapping) = data.world_encounters.maps.get(&map_id) else {
            return false;
        };
        mapping.non_encount_areas.iter().any(|rect| {
            cell[0] >= rect.x1 && cell[0] <= rect.x2 && cell[1] >= rect.y1 && cell[1] <= rect.y2
        })
    }

    fn start_story_battle(
        &mut self,
        group_id: i64,
        boss: bool,
        event_id: &str,
    ) -> Result<(), SimBattleError> {
        if let Some(current) = &self.current_battle {
            return Err(SimBattleError::new(format!(
                "假游戏不能在战斗 {} 里再开始战斗 {group_id}",
                current.group_id
            )));
        }
        let data = self.repository.game_data_arc();
        let found = if boss {
            boss_group_by_id(&data, group_id, self.graph.as_ref())
        } else {
            encounter_group_by_id(&data, group_id, self.graph.as_ref())
        };
        let Some(group) = found.value else {
            return Err(SimBattleError::new(format!(
                "假游戏不能开始剧情战 {group_id}：{}",
                found.reason.as_deref().unwrap_or("undefined")
            )));
        };
        let enemies = self.enemies_of(&group, group_id)?;
        let started_ms = self.state.snapshot().clock_ms;
        self.current_battle = Some(ActiveBattle {
            group_id,
            enemies,
            not_escape: boss,
            started_ms,
            event_id: Some(event_id.to_owned()),
        });
        self.counters.battles += 1;
        self.state.set_scene(GameScene::Battle);
        Ok(())
    }

    /// The in-battle menu; closed when no battle is running.
    fn menu_reply(&self) -> Reply {
        let Some(battle) = &self.current_battle else {
            return make_object([
                ("ok", json!(true)),
                ("battlemenu", Value::Object(empty_battle_menu())),
            ]);
        };
        let snapshot = self.state.snapshot();
        let actor = first_alive_name(&snapshot.party);
        let commands = vec![
            Value::Object(make_object([
                ("name", json!("攻击")),
                ("id", json!(1)),
                ("enabled", json!(true)),
            ])),
            Value::Object(make_object([
                ("name", json!("防御")),
                ("id", json!(2)),
                ("enabled", json!(true)),
            ])),
        ];
        let target = Value::Object(make_object([
            ("state", json!("None")),
            ("cursor", Value::Null),
        ]));
        let battlemenu = make_object([
            ("battle", json!(true)),
            ("menuState", json!("CommandSelecting")),
            ("commandState", json!("CommandSelecting")),
            ("actor", opt_string(actor.as_deref())),
            ("commands", Value::Array(commands)),
            ("cursor", json!(0)),
            ("target", target),
            ("itemState", json!("None")),
            ("items", json!([])),
            ("itemCursor", Value::Null),
            ("abilities", json!([])),
            ("abilityCursor", Value::Null),
            ("abilityState", json!("None")),
            ("ability", Value::Null),
            ("shown", json!([])),
            ("players", json!(party_units(&snapshot.party))),
            ("enemies", json!(enemy_units(battle))),
            ("notEscape", json!(battle.not_escape)),
            ("boss", json!(battle.enemies.iter().any(|enemy| enemy.boss))),
        ]);
        make_object([
            ("ok", json!(true)),
            ("battlemenu", Value::Object(battlemenu)),
        ])
    }

    /// The `sample.battle` section while a battle runs; `None` outside battle.
    fn sample_battle(&self) -> Option<Reply> {
        let battle = self.current_battle.as_ref()?;
        let snapshot = self.state.snapshot();
        Some(make_object([
            ("active", json!(true)),
            // The same key the bridge's Battle() section already sends (`MonsterParty.Id`).
            ("party", json!(battle.group_id)),
            ("eventId", opt_string(battle.event_id.as_deref())),
            ("atb", Value::Null),
            ("enemies", json!(enemy_units(battle))),
            ("players", json!(party_units(&snapshot.party))),
            ("notEscape", json!(battle.not_escape)),
            ("boss", json!(battle.enemies.iter().any(|enemy| enemy.boss))),
        ]))
    }

    /// The pilot's composite battle op: outside battle it reports a failure, never a fake win.
    fn battle_reply(&mut self, fields: &Fields) -> Result<Reply, SimBattleError> {
        if is_flee_request(fields) {
            return Err(SimBattleError::new("假游戏还不支持逃跑"));
        }
        let Some(battle) = self.current_battle.clone() else {
            return Ok(make_object([
                ("ok", json!(false)),
                ("presses", json!(0)),
                ("seconds", json!(0)),
                (
                    "pos",
                    Value::Object(position_body(&self.state.snapshot(), &self.repository)),
                ),
                ("error", json!("假游戏现在不在战斗中")),
            ]));
        };
        if party_wiped(&self.state.snapshot().party) {
            return Err(SimBattleError::new("假游戏还不支持全灭"));
        }
        let reward = self.win(&battle)?;
        let snapshot = self.state.snapshot();
        let seconds = ((snapshot.clock_ms - battle.started_ms) as f64 / 1000.0).max(0.0);
        Ok(make_object([
            ("ok", json!(true)),
            ("presses", json!(1)),
            ("seconds", js_number_value(seconds)),
            (
                "pos",
                Value::Object(position_body(&snapshot, &self.repository)),
            ),
            ("error", Value::Null),
            ("exp", json!(reward.exp)),
            ("gil", json!(reward.gil)),
            ("rewardUnknown", json!(!reward.unknown.is_empty())),
            (
                "rewardError",
                reward_error(&reward.unknown).map_or(Value::Null, Value::String),
            ),
        ]))
    }

    /// Battle keys: Enter accepts the attack and wins; fleeing is not modeled yet.
    fn keys_reply(&mut self, fields: &Fields) -> Result<Reply, SimBattleError> {
        let keys = keys_field(fields.get("keys"))?;
        if self.current_battle.is_none() {
            return Err(SimBattleError::new("假游戏现在不在战斗中，不能按战斗键"));
        }
        if keys.iter().any(|key| FLEE_KEYS.contains(&key.as_str())) {
            return Err(SimBattleError::new("假游戏还不支持逃跑"));
        }
        let reward = if keys.iter().any(|key| CONFIRM_KEYS.contains(&key.as_str())) {
            match self.current_battle.clone() {
                Some(battle) => Some(self.win(&battle)?),
                None => None,
            }
        } else {
            None
        };
        Ok(make_object([
            ("ok", json!(true)),
            ("sent", json!(keys.len())),
            ("via", json!("game")),
            ("error", Value::Null),
            (
                "rewardUnknown",
                json!(
                    reward
                        .as_ref()
                        .is_some_and(|reward| !reward.unknown.is_empty())
                ),
            ),
            (
                "rewardError",
                match &reward {
                    None => Value::Null,
                    Some(reward) => {
                        reward_error(&reward.unknown).map_or(Value::Null, Value::String)
                    }
                },
            ),
        ]))
    }

    /// A world map's table depends on the party's current cell: `encount_grid.json` gives the
    /// area grid number, the attribute layer gives the foot/terrain column, and that column names
    /// the weighted `monster_set` parties (task 69). Ordinary maps keep using their own
    /// `monster_set_id`; the old map `area_id` fallback stays out (11-23 task 62).
    fn encounter_rows(&self) -> Result<Vec<EncounterRow>, SimBattleError> {
        let data = self.repository.game_data_arc();
        let snapshot = self.state.snapshot();
        let map_id = snapshot.position.map_id;
        if data.world_encounters.maps.contains_key(&map_id) {
            return self.world_encounter_rows(&data, map_id, snapshot.position.cell);
        }
        Ok(encounters_for_map(&data, map_id)
            .values
            .into_iter()
            .filter(|row| !row.monster_ids.is_empty() && row.weight.unwrap_or(0) > 0)
            .collect())
    }

    fn world_encounter_rows(
        &self,
        data: &GameData,
        map_id: i64,
        cell: CellTuple,
    ) -> Result<Vec<EncounterRow>, SimBattleError> {
        let mapping = data.world_encounters.maps.get(&map_id);
        let Some(mapping) = mapping else {
            return Err(SimBattleError::new(format!(
                "假游戏有世界地图 {map_id}，但没有它的遇敌格数据"
            )));
        };
        if !data.world_encounters.grids.contains_key(&mapping.grid_id) {
            return Err(SimBattleError::new(format!(
                "假游戏有世界地图 {map_id}，但没有它的遇敌格数据"
            )));
        }
        if cell[0] < 0 || cell[1] < 0 || cell[0] >= mapping.width || cell[1] >= mapping.height {
            return Err(SimBattleError::new(format!(
                "假游戏不能在世界地图 {map_id} 的格 ({},{}) 抽遇敌：超出 {}×{}",
                cell[0], cell[1], mapping.width, mapping.height
            )));
        }
        let found = encounters_for_world_cell(data, map_id, cell);
        let Some(area) = found.value else {
            // No grid number, no terrain attribute, or a zero foot column is a real "no encounter
            // here" on the world map. A missing area for a non-zero grid number is bad data.
            if let Some(reason) = found.reason.as_deref()
                && reason.contains("没有对应的遇敌区")
            {
                return Err(SimBattleError::new(format!(
                    "假游戏的世界地图 {map_id} 格 ({},{}) {reason}",
                    cell[0], cell[1]
                )));
            }
            return Ok(Vec::new());
        };
        Ok(area
            .groups
            .into_iter()
            .filter(|group| !group.monster_ids.is_empty() && group.weight > 0)
            .map(|group| EncounterRow {
                scope: Some(EncounterScope::Area),
                map_id: None,
                area_id: Some(area.area_id),
                group_id: group.party_id,
                weight: Some(group.weight),
                monster_ids: group.monster_ids,
            })
            .collect())
    }

    /// `TransportationInfo.EncountFlag` is `transportation.csv.encounter_flag` for the row a
    /// script put the party on. Task 71: rows of type 2 are not interchangeable (ids 2/10/14/15/
    /// 17/18 are 1/1/1/1/1/1, id 12 is 0), so the fake game stores the script's row id. The kind
    /// is only a fallback for self-written fixtures that have no row id: ship rolls, the other
    /// vehicles do not.
    fn vehicle_encounters(&self) -> bool {
        let vehicle = self.state.snapshot().vehicle;
        let Some(vehicle) = vehicle else {
            return true;
        };
        if !vehicle.riding {
            return true;
        }
        if let Some(Some(transportation_id)) = vehicle.transportation_id
            && let Some(flag) = self.repository.vehicle_encounter(transportation_id)
        {
            return flag;
        }
        match vehicle.kind {
            VehicleKind::Ship => true,
            VehicleKind::Chocobo
            | VehicleKind::BlackChocobo
            | VehicleKind::Drake
            | VehicleKind::Airship
            | VehicleKind::Submarine => false,
        }
    }

    fn begin(&mut self, rows: &[EncounterRow]) -> Result<(), SimBattleError> {
        let row = self.pick(rows)?;
        let enemies = self.enemies_of_monster_ids(&row.monster_ids, row.group_id)?;
        let started_ms = self.state.snapshot().clock_ms;
        self.current_battle = Some(ActiveBattle {
            group_id: row.group_id,
            enemies,
            not_escape: false,
            started_ms,
            event_id: None,
        });
        self.counters.battles += 1;
        self.state.set_scene(GameScene::Battle);
        Ok(())
    }

    fn enemies_of(
        &self,
        group: &EncounterGroup,
        group_id: i64,
    ) -> Result<Vec<BattleEnemy>, SimBattleError> {
        if group.monster_ids.is_empty() {
            return Err(SimBattleError::new(format!(
                "遇敌组 {group_id} 没有怪物，不能开战"
            )));
        }
        self.enemies_of_monster_ids(&group.monster_ids, group_id)
    }

    fn enemies_of_monster_ids(
        &self,
        monster_ids: &[i64],
        group_id: i64,
    ) -> Result<Vec<BattleEnemy>, SimBattleError> {
        let data = self.repository.game_data_arc();
        let mut enemies = Vec::with_capacity(monster_ids.len());
        for &monster_id in monster_ids {
            let found = monster_by_id(&data, monster_id);
            let Some(monster) = found.value else {
                return Err(SimBattleError::new(format!(
                    "遇敌组 {group_id} 的怪物 {monster_id} 没有数据：{}",
                    found.reason.as_deref().unwrap_or("undefined")
                )));
            };
            enemies.push(enemy_of(&monster));
        }
        if enemies.is_empty() {
            return Err(SimBattleError::new(format!(
                "遇敌组 {group_id} 没有怪物，不能开战"
            )));
        }
        Ok(enemies)
    }

    fn pick(&mut self, rows: &[EncounterRow]) -> Result<EncounterRow, SimBattleError> {
        let total: i64 = rows.iter().map(|row| row.weight.unwrap_or(0).max(0)).sum();
        if total <= 0 {
            let Some(first) = rows.first() else {
                return Err(SimBattleError::new("遇敌表是空的，不能开战"));
            };
            return Ok(first.clone());
        }
        let mut roll = (self.random)() * total as f64;
        for row in rows {
            roll -= row.weight.unwrap_or(0).max(0) as f64;
            if roll < 0.0 {
                return Ok(row.clone());
            }
        }
        let Some(last) = rows.last() else {
            return Err(SimBattleError::new("遇敌表是空的，不能开战"));
        };
        Ok(last.clone())
    }

    fn win(&mut self, battle: &ActiveBattle) -> Result<BattleReward, SimBattleError> {
        let mut exp = 0_i64;
        let mut gil = 0_i64;
        let mut books = Vec::new();
        let mut unknown: IndexSet<String> = IndexSet::new();
        let data = self.repository.game_data_arc();
        for enemy in &battle.enemies {
            if let Some(book_id) = enemy.book_id {
                self.state.register_bestiary(book_id);
                books.push(book_id);
            }
            let found = monster_reward_by_id(&data, enemy.monster_id);
            let Some(reward) = found.value else {
                unknown.insert(enemy.name.clone());
                continue;
            };
            if reward.exp.is_none() || reward.gil.is_none() {
                unknown.insert(enemy.name.clone());
            }
            exp = exp.saturating_add(reward.exp.unwrap_or(0));
            gil = gil.saturating_add(reward.gil.unwrap_or(0));
        }
        self.state.add_experience(exp, &data)?;
        self.state.add_money(gil)?;
        self.counters.kills += battle.enemies.len() as i64;
        self.counters.wins += 1;
        self.current_battle = None;
        self.state.set_scene(GameScene::Free);
        Ok(BattleReward {
            exp,
            gil,
            books,
            unknown: unknown.into_iter().collect(),
        })
    }
}

/// Thread-safe handle to the offline normal-battle state machine.
///
/// Cloning shares the underlying mutable state (via `Arc<Mutex<_>>`), matching TypeScript's
/// shared `SimBattle` instance inside `createSimGameIO`.
#[derive(Clone)]
pub struct SimBattle {
    inner: Arc<Mutex<SimBattleInner>>,
}

impl std::fmt::Debug for SimBattle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.lock();
        formatter
            .debug_struct("SimBattle")
            .field("current_battle", &inner.current_battle)
            .field("counters", &inner.counters)
            .finish()
    }
}

impl SimBattle {
    pub fn new(
        state: GameState,
        repository: GameRepository,
        options: SimBattleOptions,
    ) -> Result<Self, SimBattleError> {
        let fixed_every_steps = match options.encounter_every_steps {
            None => None,
            Some(value) => Some(step_interval(value)?),
        };
        let seed = options.seed.unwrap_or(1.0);
        let random: Box<dyn FnMut() -> f64 + Send + Sync> = Box::new(seeded_random(seed)?);
        Ok(Self {
            inner: Arc::new(Mutex::new(SimBattleInner {
                state,
                repository,
                fixed_every_steps,
                graph: options.graph,
                random,
                progress: HashMap::new(),
                current_battle: None,
                counters: BattleStats::default(),
            })),
        })
    }

    fn lock(&self) -> MutexGuard<'_, SimBattleInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn active(&self) -> Option<ActiveBattle> {
        self.lock().current_battle.clone()
    }

    /// The counters the sample/achievement queries report.
    pub fn stats(&self) -> BattleStats {
        self.lock().counters
    }

    /// Account for `steps` walked cells. Returns `Ok(true)` only when this call starts a battle.
    pub fn step(&self, steps: i64) -> Result<bool, SimBattleError> {
        self.lock().step(steps)
    }

    /// Start the battle a story effect asked for. Bosses must come from `EncountBoss` in the flag
    /// graph; an ordinary `Encount` group is not accepted as a boss.
    pub fn start_story_battle(
        &self,
        group_id: i64,
        boss: bool,
        event_id: &str,
    ) -> Result<(), SimBattleError> {
        self.lock().start_story_battle(group_id, boss, event_id)
    }

    /// The in-battle menu; closed when no battle is running.
    pub fn menu_reply(&self) -> Reply {
        self.lock().menu_reply()
    }

    /// The `sample.battle` section while a battle runs; `None` outside battle.
    pub fn sample_battle(&self) -> Option<Reply> {
        self.lock().sample_battle()
    }

    /// The pilot's composite battle op: outside battle it reports a failure, never a fake win.
    pub fn battle_reply(&self, fields: &Fields) -> Result<Reply, SimBattleError> {
        self.lock().battle_reply(fields)
    }

    /// Battle keys: Enter accepts the attack and wins; fleeing is not modeled yet.
    pub fn keys_reply(&self, fields: &Fields) -> Result<Reply, SimBattleError> {
        self.lock().keys_reply(fields)
    }
}

/// Battle units for `sample` and `battlemenu`, read from the live party rows.
pub fn party_units(party: &[PartyMemberState]) -> Vec<BattleUnit> {
    party
        .iter()
        .map(|member| BattleUnit {
            name: Some(member.name.clone()),
            id: None,
            book: None,
            hp: Some(member.hp),
            max_hp: Some(member.max_hp),
            mp: Some(member.mp),
            status: member.statuses.clone(),
            boss: false,
        })
        .collect()
}

pub fn enemy_units(battle: &ActiveBattle) -> Vec<BattleUnit> {
    battle
        .enemies
        .iter()
        .map(|enemy| BattleUnit {
            name: Some(enemy.name.clone()),
            id: Some(enemy.monster_id),
            book: enemy.book_id,
            hp: Some(enemy.hp),
            max_hp: Some(enemy.max_hp),
            mp: Some(enemy.mp),
            status: Vec::new(),
            boss: enemy.boss,
        })
        .collect()
}

pub fn empty_battle_menu() -> Map<String, Value> {
    make_object([
        ("battle", json!(false)),
        ("menuState", Value::Null),
        ("commandState", Value::Null),
        ("actor", Value::Null),
        ("commands", json!([])),
        ("cursor", Value::Null),
        ("target", Value::Null),
        ("itemState", Value::Null),
        ("items", json!([])),
        ("itemCursor", Value::Null),
        ("abilities", json!([])),
        ("abilityCursor", Value::Null),
        ("abilityState", Value::Null),
        ("ability", Value::Null),
        ("shown", json!([])),
        ("players", json!([])),
        ("enemies", json!([])),
        ("notEscape", json!(false)),
        ("boss", json!(false)),
    ])
}

fn enemy_of(monster: &MonsterRow) -> BattleEnemy {
    let hp = match monster.hp {
        Some(hp) if hp > 0 => hp,
        _ => 1,
    };
    BattleEnemy {
        monster_id: monster.id,
        name: monster
            .name
            .clone()
            .unwrap_or_else(|| format!("怪物{}", monster.id)),
        book_id: monster.book_id,
        level: monster.level,
        hp,
        max_hp: hp,
        mp: monster.mp.unwrap_or(0),
        boss: monster.boss == Some(true),
    }
}

fn reward_error(unknown: &[String]) -> Option<String> {
    if unknown.is_empty() {
        return None;
    }
    Some(format!(
        "奖励未知：{} 没有 monster.csv 奖励",
        unknown.join("、")
    ))
}

fn first_alive_name(party: &[PartyMemberState]) -> Option<String> {
    party
        .iter()
        .find(|member| member.hp > 0)
        .map(|member| member.name.clone())
}

fn party_wiped(party: &[PartyMemberState]) -> bool {
    !party.is_empty() && party.iter().all(|member| member.hp <= 0)
}

fn is_flee_request(fields: &Fields) -> bool {
    fields.get("flee") == Some(&Value::Bool(true))
        || fields.get("action").and_then(Value::as_str) == Some("flee")
        || fields.get("mode").and_then(Value::as_str) == Some("flee")
        || fields.get("command").and_then(Value::as_str) == Some("flee")
}

fn step_interval(value: f64) -> Result<f64, SimBattleError> {
    if !value.is_finite() || value.fract() != 0.0 || value < 0.0 {
        return Err(SimBattleError::new(format!(
            "假游戏的遇敌步数必须是正整数或 0，实际是 {}",
            format_js_number(value)
        )));
    }
    Ok(value)
}

fn make_object<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    let mut map = Map::with_capacity(N);
    for (key, value) in entries {
        map.insert(key.to_owned(), value);
    }
    map
}

fn opt_string(value: Option<&str>) -> Value {
    value.map_or(Value::Null, |value| json!(value))
}

fn js_number_value(value: f64) -> Value {
    serde_json::from_str(&format_js_number(value)).unwrap_or(Value::Null)
}

/// mulberry32: small, deterministic, and enough for weighted encounter picks.
///
/// Mirrors ECMAScript number semantics bit-for-bit: `Math.imul` (32-bit low product), `>>> 0`
/// (ToUint32), `| 0` (ToInt32) and division by `2^32`.
pub fn seeded_random(
    seed: f64,
) -> Result<impl FnMut() -> f64 + Send + Sync + 'static, SimBattleError> {
    if !seed.is_finite() || seed.fract() != 0.0 {
        return Err(SimBattleError::new(format!(
            "假游戏的遇敌种子必须是整数，实际是 {}",
            format_js_number(seed)
        )));
    }
    let mut current = js_to_uint32(seed);
    Ok(move || {
        current = current.wrapping_add(0x6d2b_79f5);
        let value = current;
        let value = imul32(value ^ (value >> 15), value | 1);
        let mixed = value ^ value.wrapping_add(imul32(value ^ (value >> 7), value | 61));
        let result = mixed ^ (mixed >> 14);
        f64::from(result) / 4_294_967_296.0
    })
}

fn imul32(left: u32, right: u32) -> u32 {
    left.wrapping_mul(right)
}

fn js_to_uint32(value: f64) -> u32 {
    const MODULUS: f64 = 4_294_967_296.0;
    let remainder = value % MODULUS;
    let positive = if remainder < 0.0 {
        remainder + MODULUS
    } else {
        remainder
    };
    (positive % MODULUS) as u32
}

fn keys_field(value: Option<&Value>) -> Result<Vec<String>, SimBattleError> {
    let Some(Value::Array(items)) = value else {
        return Err(SimBattleError::new("假游戏的战斗键不是按键名数组"));
    };
    let mut keys = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let Some(text) = item.as_str() else {
            return Err(SimBattleError::new(format!(
                "假游戏的战斗键[{index}] 不是按键名"
            )));
        };
        let name = text.split(':').next().unwrap_or(text);
        keys.push(name.to_owned());
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::bool_assert_comparison)]

    use std::sync::Arc;

    use ffpr_data::{CellRect, GameData, monster_reward_by_id, parse_world_encounters};
    use serde_json::{Value, json};

    use crate::replies::{parse_battle, parse_battle_menu, parse_keys, parse_walk_result};
    use crate::sim::field::{
        FieldOptions, keys_reply as field_keys_reply, scene_state, walkpath_reply,
    };
    use crate::sim::repository::GameRepository;
    use crate::sim::state::{GameState, PartyMemberPatch};
    use crate::sim::testing::{FieldStateOptions, fixture_env, repository_and_data, state_at};
    use crate::sim::types::{CellTuple, GameScene};
    use crate::types::{Fields, Reply};

    use super::{SimBattle, SimBattleOptions, seeded_random};

    #[derive(Clone)]
    struct TestIo {
        state: GameState,
        repository: GameRepository,
        battle: SimBattle,
    }

    impl TestIo {
        fn field_options(&self) -> FieldOptions {
            let battle = self.battle.clone();
            FieldOptions {
                milliseconds_per_cell: 200,
                after_step: Some(Arc::new(move || battle.step(1).map_err(|error| error.0))),
                ..FieldOptions::default()
            }
        }

        fn walkpath(&self, path: &[CellTuple]) -> Result<Reply, String> {
            if self.state.snapshot().scene == GameScene::Battle {
                return Err("假游戏在战斗中不能走路".to_owned());
            }
            let mut fields = Fields::new();
            fields.insert(
                "path".to_owned(),
                Value::Array(path.iter().map(|cell| json!([cell[0], cell[1]])).collect()),
            );
            walkpath_reply(
                &self.state,
                &self.repository,
                &fields,
                &self.field_options(),
            )
            .map_err(|error| error.0)
        }

        fn send_battle(&self, fields: &Fields) -> Result<Reply, String> {
            self.battle.battle_reply(fields).map_err(|error| error.0)
        }

        fn keys(&self, keys: &[&str]) -> Result<Reply, String> {
            let mut fields = Fields::new();
            fields.insert("keys".to_owned(), json!(keys));
            if self.battle.active().is_some() {
                self.battle.keys_reply(&fields).map_err(|error| error.0)
            } else {
                field_keys_reply(
                    &self.state,
                    &self.repository,
                    &fields,
                    &self.field_options(),
                )
                .map_err(|error| error.0)
            }
        }

        fn battlemenu(&self) -> Value {
            Value::Object(self.battle.menu_reply())
        }
    }

    async fn make_io(
        state: GameState,
        repository: GameRepository,
        options: SimBattleOptions,
    ) -> TestIo {
        repository
            .prepare(None)
            .await
            .expect("fixture repository should prepare");
        let battle = SimBattle::new(state.clone(), repository.clone(), options)
            .expect("sim battle should construct");
        TestIo {
            state,
            repository,
            battle,
        }
    }

    async fn repository_with(data: GameData) -> GameRepository {
        let repository = GameRepository::new(data, Some(fixture_env()));
        repository
            .prepare(None)
            .await
            .expect("fixture repository should prepare");
        repository
    }

    /// A hand-written world table where map 1's cells are all grid 900 on terrain foot 5.
    fn with_world_table(data: &GameData) -> GameData {
        let rows: Vec<String> = (0..8)
            .map(|_| (0..8).map(|_| "900").collect::<Vec<_>>().join(","))
            .collect();
        let feet8: Vec<String> = (0..8)
            .map(|_| (0..8).map(|_| "5").collect::<Vec<_>>().join(","))
            .collect();
        let feet5: Vec<String> = (0..5)
            .map(|_| (0..8).map(|_| "5").collect::<Vec<_>>().join(","))
            .collect();
        let world = parse_world_encounters(
            &json!({
                "game": &data.game,
                "grids": [
                    { "id": 4, "width": 8, "height": 8, "rows": rows }
                ],
                "maps": [
                    { "mapId": 1, "gridId": 4, "width": 8, "height": 8, "feet": feet8 },
                    { "mapId": 6, "gridId": 4, "width": 8, "height": 5, "feet": feet5 }
                ],
                "areas": [
                    {
                        "id": 990,
                        "gridNumber": 900,
                        "feet": [
                            {
                                "foot": 5,
                                "monsterSetId": 30,
                                "groups": [
                                    { "partyId": 701, "weight": 100, "monsterIds": [51] }
                                ]
                            }
                        ]
                    }
                ]
            }),
            Some(&data.game),
        )
        .expect("world encounters fixture");
        let mut updated = data.clone();
        updated.world_encounters = world;
        updated
    }

    /// Add `map.csv`'s encounter step band and optional no-encounter rectangles to maps 1 and 6.
    fn with_world_steps(
        data: &GameData,
        min: i64,
        max: i64,
        non_encount_areas: Vec<CellRect>,
    ) -> GameData {
        let mut updated = data.clone();
        for map in &mut updated.maps {
            if map.id == 1 || map.id == 6 {
                map.file.required_steps_min = Some(Some(min));
                map.file.required_steps_max = Some(Some(max));
                map.file.subtract_steps = Some(Some(0));
            }
        }
        for rows in updated.indexes.maps.values_mut() {
            for row in rows {
                if row.id == 1 || row.id == 6 {
                    row.file.required_steps_min = Some(Some(min));
                    row.file.required_steps_max = Some(Some(max));
                    row.file.subtract_steps = Some(Some(0));
                }
            }
        }
        if let Some(mapping) = updated.world_encounters.maps.get_mut(&1) {
            mapping.non_encount_areas = non_encount_areas;
        }
        updated
    }

    fn cell(x: i64, y: i64) -> CellTuple {
        [x, y]
    }

    async fn walk_into_battle(seed: i64) -> TestIo {
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let io = make_io(
            state,
            repository,
            SimBattleOptions {
                encounter_every_steps: Some(2.0),
                seed: Some(seed as f64),
                graph: None,
            },
        )
        .await;
        let walked = parse_walk_result(&Value::Object(
            io.walkpath(&[[1, 1], [2, 1], [3, 1]])
                .expect("walkpath should work"),
        ))
        .expect("parse walk result");
        assert_eq!(walked.reason.as_deref(), Some("battle"));
        io
    }

    #[test]
    fn seeded_random_matches_typescript_bit_for_bit_for_five_seeds() {
        let expected: [(i64, [u64; 20]); 5] = [
            (
                1,
                [
                    0x3fe410fd5e600000,
                    0x3f66693920000000,
                    0x3fe0e0d89d600000,
                    0x3fef64c4ffa00000,
                    0x3feefcf3a5600000,
                    0x3fd1fd998c000000,
                    0x3fe39c603e000000,
                    0x3fe71053eb800000,
                    0x3fdb4041dc000000,
                    0x3fefd596ee200000,
                    0x3fdd232982800000,
                    0x3fdf484ecb800000,
                    0x3fc1c8935e800000,
                    0x3fd9d6f448800000,
                    0x3fcfaedcf0000000,
                    0x3fc3c66e59000000,
                    0x3fdf4e2232800000,
                    0x3fb13f2716000000,
                    0x3fd9417160400000,
                    0x3fe88c2621800000,
                ],
            ),
            (
                7,
                [
                    0x3f87f8a960000000,
                    0x3fafb8fe24000000,
                    0x3fef42d3cbc00000,
                    0x3fe65e7172c00000,
                    0x3fe0afadfce00000,
                    0x3fd9f4113d000000,
                    0x3fddd6c165400000,
                    0x3fceb5de55800000,
                    0x3fe1b4d7e5a00000,
                    0x3fe75ab3db000000,
                    0x3fd0800cd6c00000,
                    0x3fc3f61db1800000,
                    0x3fe8736ca2400000,
                    0x3fe096c0ef800000,
                    0x3fc93bcb32800000,
                    0x3fd78ca233400000,
                    0x3fd2c4907b800000,
                    0x3fe11c9610c00000,
                    0x3fd2f71325400000,
                    0x3fef4b55a1000000,
                ],
            ),
            (
                42,
                [
                    0x3fe33c3def800000,
                    0x3fdcb0cae2800000,
                    0x3feb476658000000,
                    0x3fe56e7615a00000,
                    0x3fc6604d45000000,
                    0x3fe0d9d89a600000,
                    0x3fd17c9145000000,
                    0x3fe3fde880200000,
                    0x3febb1f7e3c00000,
                    0x3fde3a7150400000,
                    0x3fcffd803c800000,
                    0x3fec39d372600000,
                    0x3fe7dd1506a00000,
                    0x3fd3a5e9ad000000,
                    0x3fc93f9d1f800000,
                    0x3fe005f9d8c00000,
                    0x3fe5f8b9c4400000,
                    0x3fe38a34d6a00000,
                    0x3f6f7b4120000000,
                    0x3fde214a81800000,
                ],
            ),
            (
                3_735_928_559,
                [
                    0x3fee1fb32b400000,
                    0x3fd119bc33c00000,
                    0x3fe8b47f4cc00000,
                    0x3fd6ec1b1c000000,
                    0x3fde6f465c800000,
                    0x3fead2caa6800000,
                    0x3fbcdec0b4000000,
                    0x3fd44d25f2000000,
                    0x3fb6a4b5d2000000,
                    0x3fcf59be09000000,
                    0x3fe932201a600000,
                    0x3fd9ed7777000000,
                    0x3fe742b5f1600000,
                    0x3fe08ff08c200000,
                    0x3fe7afcd16000000,
                    0x3febb5a4dac00000,
                    0x3fefa95f1ba00000,
                    0x3fdbcda9c2800000,
                    0x3fd53d7abb400000,
                    0x3fe6c677cea00000,
                ],
            ),
            (
                -12_345,
                [
                    0x3fe514d8df400000,
                    0x3f979f6a7c000000,
                    0x3fe3acf897200000,
                    0x3fd67ca550c00000,
                    0x3fec70ab6de00000,
                    0x3fd10f11bf800000,
                    0x3feae03cb1c00000,
                    0x3fd27396da000000,
                    0x3fdf53da07400000,
                    0x3fe906bb6d400000,
                    0x3fee805c58a00000,
                    0x3fdcdd9d4c400000,
                    0x3fea80e935800000,
                    0x3fd75664a7400000,
                    0x3fd9795bc6000000,
                    0x3fda5bd64ac00000,
                    0x3fce21c4ec000000,
                    0x3fda0986b9400000,
                    0x3f83874940000000,
                    0x3fe9632a87400000,
                ],
            ),
        ];
        for (seed, bits) in expected {
            let mut random = seeded_random(seed as f64).expect("valid seed");
            for (index, expected_bits) in bits.into_iter().enumerate() {
                let value = random();
                assert_eq!(value.to_bits(), expected_bits, "seed {seed} value {index}");
            }
        }
    }

    #[test]
    fn seeded_random_and_step_interval_reject_non_integers_with_chinese_messages() {
        let error = seeded_random(1.5).err().expect("non-integer seed");
        assert_eq!(error.to_string(), "假游戏的遇敌种子必须是整数，实际是 1.5");
        let error = seeded_random(f64::NAN).err().expect("NaN seed");
        assert_eq!(error.to_string(), "假游戏的遇敌种子必须是整数，实际是 NaN");
        let options = SimBattleOptions {
            encounter_every_steps: Some(-1.0),
            ..SimBattleOptions::default()
        };
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let error = SimBattle::new(state, repository, options).expect_err("negative steps");
        assert_eq!(
            error.to_string(),
            "假游戏的遇敌步数必须是正整数或 0，实际是 -1"
        );
        let options = SimBattleOptions {
            encounter_every_steps: Some(2.5),
            ..SimBattleOptions::default()
        };
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let error = SimBattle::new(state, repository, options).expect_err("fractional steps");
        assert_eq!(
            error.to_string(),
            "假游戏的遇敌步数必须是正整数或 0，实际是 2.5"
        );
    }

    #[tokio::test]
    async fn battle_replies_keep_typescript_key_orders() {
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let io = make_io(state, repository, SimBattleOptions::default()).await;
        let closed = Value::Object(io.battle.menu_reply());
        assert_eq!(
            serde_json::to_string(&closed).expect("json"),
            r#"{"ok":true,"battlemenu":{"battle":false,"menuState":null,"commandState":null,"actor":null,"commands":[],"cursor":null,"target":null,"itemState":null,"items":[],"itemCursor":null,"abilities":[],"abilityCursor":null,"abilityState":null,"ability":null,"shown":[],"players":[],"enemies":[],"notEscape":false,"boss":false}}"#
        );
        let failure = Value::Object(io.send_battle(&Fields::new()).expect("battle reply"));
        assert_eq!(
            serde_json::to_string(&failure).expect("json"),
            r#"{"ok":false,"presses":0,"seconds":0,"pos":{"map":5,"area":50,"areaType":1,"areaText":"测试走廊","state":"Player","cell":[1,1],"dir":"Right","moving":false,"dialog":false,"battle":false,"saves":0,"timer":null},"error":"假游戏现在不在战斗中"}"#
        );

        let io = walk_into_battle(7).await;
        let menu = Value::Object(io.battle.menu_reply());
        let battlemenu = menu
            .get("battlemenu")
            .and_then(Value::as_object)
            .expect("menu");
        let menu_keys: Vec<&str> = battlemenu.keys().map(String::as_str).collect();
        assert_eq!(
            menu_keys,
            vec![
                "battle",
                "menuState",
                "commandState",
                "actor",
                "commands",
                "cursor",
                "target",
                "itemState",
                "items",
                "itemCursor",
                "abilities",
                "abilityCursor",
                "abilityState",
                "ability",
                "shown",
                "players",
                "enemies",
                "notEscape",
                "boss",
            ]
        );
        let sample = io.battle.sample_battle().expect("sample battle");
        let sample_keys: Vec<&str> = sample.keys().map(String::as_str).collect();
        assert_eq!(
            sample_keys,
            vec![
                "active",
                "party",
                "eventId",
                "atb",
                "enemies",
                "players",
                "notEscape",
                "boss",
            ]
        );
        let reply = io.send_battle(&Fields::new()).expect("battle reply");
        let reply_keys: Vec<&str> = reply.keys().map(String::as_str).collect();
        assert_eq!(
            reply_keys,
            vec![
                "ok",
                "presses",
                "seconds",
                "pos",
                "error",
                "exp",
                "gil",
                "rewardUnknown",
                "rewardError",
            ]
        );
        let stats = serde_json::to_value(io.battle.stats()).expect("stats");
        let stat_keys: Vec<&str> = stats
            .as_object()
            .expect("stats")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(stat_keys, vec!["battles", "wins", "escapes", "kills"]);
    }

    // --- Ported from test/io/sim/battle.test.ts ---

    #[tokio::test]
    async fn a_world_map_cell_rolls_the_foot_columns_parties_not_the_maps_area_table() {
        let (_, data) = repository_and_data();
        let state = state_at(
            1,
            cell(1, 2),
            FieldStateOptions {
                layer: Some(0),
                ..FieldStateOptions::default()
            },
        );
        let repository = repository_with(with_world_table(&data)).await;
        let io = make_io(
            state,
            repository,
            SimBattleOptions {
                encounter_every_steps: Some(1.0),
                seed: Some(7.0),
                graph: None,
            },
        )
        .await;
        let walked = parse_walk_result(&Value::Object(
            io.walkpath(&[[1, 2], [2, 2]]).expect("walk"),
        ))
        .expect("walk result");
        assert_eq!(walked.reason.as_deref(), Some("battle"));
        let menu = parse_battle_menu(&io.battlemenu()).expect("battlemenu should parse");
        let ids: Vec<i64> = menu
            .enemies
            .unwrap_or_default()
            .into_iter()
            .filter_map(|enemy| enemy.id)
            .collect();
        assert_eq!(ids, vec![51]);
    }

    #[tokio::test]
    async fn an_airship_does_not_roll_encounters_but_a_ship_does() {
        let (_, data) = repository_and_data();
        let with_world = repository_with(with_world_table(&data)).await;
        let airship = state_at(
            1,
            cell(1, 2),
            FieldStateOptions {
                layer: Some(0),
                vehicle: Some(crate::sim::types::VehicleState {
                    kind: crate::sim::types::VehicleKind::Airship,
                    map_id: 1,
                    cell: [1, 2],
                    riding: true,
                    enabled: None,
                    transportation_id: None,
                }),
                ..FieldStateOptions::default()
            },
        );
        let airship_io = make_io(
            airship,
            with_world.clone(),
            SimBattleOptions {
                encounter_every_steps: Some(1.0),
                seed: Some(7.0),
                graph: None,
            },
        )
        .await;
        let flown = parse_walk_result(&Value::Object(
            airship_io.walkpath(&[[2, 2]]).expect("air walk"),
        ))
        .expect("walk result");
        assert_eq!(flown.reason.as_deref(), Some("arrived"));
        assert_eq!(airship_io.state.snapshot().scene, GameScene::Free);

        let ship = state_at(
            6,
            cell(0, 1),
            FieldStateOptions {
                layer: Some(0),
                vehicle: Some(crate::sim::types::VehicleState {
                    kind: crate::sim::types::VehicleKind::Ship,
                    map_id: 6,
                    cell: [0, 1],
                    riding: true,
                    enabled: None,
                    transportation_id: None,
                }),
                ..FieldStateOptions::default()
            },
        );
        let ship_io = make_io(
            ship,
            with_world,
            SimBattleOptions {
                encounter_every_steps: Some(1.0),
                seed: Some(7.0),
                graph: None,
            },
        )
        .await;
        let sailed = parse_walk_result(&Value::Object(ship_io.walkpath(&[[1, 1]]).expect("sail")))
            .expect("walk result");
        assert_eq!(sailed.reason.as_deref(), Some("battle"));
        assert_eq!(ship_io.state.snapshot().scene, GameScene::Battle);
    }

    #[tokio::test]
    async fn the_same_seed_and_walk_enter_the_same_battle() {
        let first = walk_into_battle(7).await;
        let second = walk_into_battle(7).await;
        let first_menu = parse_battle_menu(&first.battlemenu()).expect("first menu");
        let second_menu = parse_battle_menu(&second.battlemenu()).expect("second menu");
        let first_rows: Vec<(Option<i64>, Option<i64>, Option<String>)> = first_menu
            .enemies
            .unwrap_or_default()
            .into_iter()
            .map(|enemy| (enemy.id, enemy.book, enemy.name))
            .collect();
        let second_rows: Vec<(Option<i64>, Option<i64>, Option<String>)> = second_menu
            .enemies
            .unwrap_or_default()
            .into_iter()
            .map(|enemy| (enemy.id, enemy.book, enemy.name))
            .collect();
        assert_eq!(first_rows, second_rows);
    }

    #[tokio::test]
    async fn a_long_walk_stops_on_the_cell_where_the_encounter_starts() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            1,
            cell(1, 2),
            FieldStateOptions {
                layer: Some(0),
                ..FieldStateOptions::default()
            },
        );
        let io = make_io(
            state,
            repository,
            SimBattleOptions {
                encounter_every_steps: Some(4.0),
                seed: Some(7.0),
                graph: None,
            },
        )
        .await;
        let path = [
            [1, 2],
            [2, 2],
            [3, 2],
            [4, 2],
            [5, 2],
            [6, 2],
            [7, 2],
            [6, 2],
            [5, 2],
            [4, 2],
            [3, 2],
        ];
        let walked =
            parse_walk_result(&Value::Object(io.walkpath(&path).expect("walk"))).expect("result");
        assert_eq!(walked.ok, false);
        assert_eq!(walked.reason.as_deref(), Some("battle"));
        assert_eq!(walked.steps, Some(4));
        assert_eq!(walked.index, Some(4));
        assert_eq!(walked.pos.as_ref().and_then(|pos| pos.cell), Some([5, 2]));
        assert_eq!(io.state.snapshot().position.cell, [5, 2]);
        assert_eq!(io.state.snapshot().scene, GameScene::Battle);
    }

    #[tokio::test]
    async fn walking_short_of_the_encounter_interval_keeps_the_party_free() {
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let io = make_io(
            state,
            repository,
            SimBattleOptions {
                encounter_every_steps: Some(3.0),
                seed: Some(7.0),
                graph: None,
            },
        )
        .await;
        let walked = parse_walk_result(&Value::Object(
            io.walkpath(&[[1, 1], [2, 1]]).expect("walk"),
        ))
        .expect("result");
        assert_eq!(walked.ok, true);
        assert_eq!(walked.reason.as_deref(), Some("arrived"));
        assert_eq!(io.state.snapshot().scene, GameScene::Free);
    }

    #[tokio::test]
    async fn a_map_without_its_own_table_does_not_inherit_its_areas_encounter_rows() {
        let (repository, _) = repository_and_data();
        let state = state_at(2, [1, 1], FieldStateOptions::default());
        let io = make_io(
            state,
            repository,
            SimBattleOptions {
                encounter_every_steps: Some(1.0),
                seed: Some(7.0),
                graph: None,
            },
        )
        .await;
        let walked = parse_walk_result(&Value::Object(
            io.walkpath(&[[1, 1], [2, 1]]).expect("walk"),
        ))
        .expect("result");
        assert_eq!(walked.ok, true);
        assert_eq!(walked.reason.as_deref(), Some("arrived"));
        assert_eq!(io.state.snapshot().scene, GameScene::Free);
    }

    #[tokio::test]
    async fn a_battle_menu_shows_both_sides_and_winning_registers_and_rewards_the_party() {
        let io = walk_into_battle(7).await;
        io.state.register_bestiary(500);
        let money_before = io.state.snapshot().money;
        let raw_menu = io.battlemenu();
        let menu = parse_battle_menu(&raw_menu).expect("menu");
        assert_eq!(menu.battle, true);
        assert_eq!(menu.menu_state.as_deref(), Some("CommandSelecting"));
        assert_eq!(menu.actor.as_deref(), Some("测试勇者"));
        let players = menu.players.clone().unwrap_or_default();
        let enemies = menu.enemies.clone().unwrap_or_default();
        assert_eq!(players.len(), 1);
        assert_eq!(players[0].name.as_deref(), Some("测试勇者"));
        assert!(!enemies.is_empty());
        assert_eq!(menu.boss, Some(enemies.iter().any(|enemy| enemy.boss)));
        assert_eq!(
            menu.commands
                .first()
                .and_then(|command| command.name.as_deref()),
            Some("攻击")
        );

        let sample = io.battle.sample_battle().expect("sample battle");
        assert_eq!(scene_state(io.state.snapshot().scene), "Battle");
        assert_eq!(sample.get("active"), Some(&json!(true)));
        assert_eq!(
            sample
                .get("enemies")
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(enemies.len())
        );
        assert!(sample.get("party").and_then(Value::as_i64).is_some());

        let mut expected_exp = 0;
        let mut expected_gil = 0;
        for enemy in &enemies {
            assert!(enemy.book.is_some());
            let monster_id = enemy.id.expect("enemy monster id");
            let reward = monster_reward_by_id(io.repository.game_data(), monster_id)
                .value
                .expect("fixture monster reward");
            expected_exp += reward.exp.unwrap_or(0);
            expected_gil += reward.gil.unwrap_or(0);
        }

        let won = parse_battle(&Value::Object(
            io.send_battle(&Fields::new()).expect("battle reply"),
        ))
        .expect("parse battle");
        assert_eq!(won.ok, true);
        assert_eq!(won.error, None);
        assert_eq!(io.state.snapshot().scene, GameScene::Free);
        assert_eq!(io.state.snapshot().money, money_before + expected_gil);
        assert_eq!(io.state.snapshot().party[0].experience, Some(expected_exp));
        let bestiary = io.state.snapshot().bestiary;
        for enemy in &enemies {
            if let Some(book) = enemy.book {
                assert!(bestiary.contains(&book));
            }
        }

        let closed = parse_battle_menu(&io.battlemenu()).expect("closed menu");
        assert_eq!(closed.battle, false);
        assert!(io.battle.sample_battle().is_none());
        let stats = io.battle.stats();
        assert_eq!(stats.wins, 1);
        assert_eq!(io.state.snapshot().money, money_before + expected_gil);
    }

    #[tokio::test]
    async fn enter_in_the_battle_keys_also_wins_and_returns_to_the_field() {
        let io = walk_into_battle(7).await;
        assert_eq!(io.state.snapshot().scene, GameScene::Battle);
        let keys =
            parse_keys(&Value::Object(io.keys(&["Enter"]).expect("keys"))).expect("parse keys");
        assert_eq!(keys.ok, true);
        assert_eq!(io.state.snapshot().scene, GameScene::Free);
    }

    #[tokio::test]
    async fn a_monster_without_a_reward_is_reported_instead_of_inventing_exp_or_gil() {
        let (_, data) = repository_and_data();
        let mut modified = (*data).clone();
        modified.indexes.monster_rewards.clear();
        let repository = repository_with(modified).await;
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let io = make_io(
            state,
            repository,
            SimBattleOptions {
                encounter_every_steps: Some(2.0),
                seed: Some(7.0),
                graph: None,
            },
        )
        .await;
        parse_walk_result(&Value::Object(
            io.walkpath(&[[1, 1], [2, 1], [3, 1]]).expect("walk"),
        ))
        .expect("walk result");
        let raw = io.send_battle(&Fields::new()).expect("battle reply");
        assert_eq!(
            parse_battle(&Value::Object(raw.clone()))
                .expect("parse battle")
                .ok,
            true
        );
        assert_eq!(raw.get("rewardUnknown"), Some(&json!(true)));
        assert!(
            raw.get("rewardError")
                .and_then(Value::as_str)
                .is_some_and(|text| text.contains("奖励未知"))
        );
        assert_eq!(io.state.snapshot().money, 100);
        assert_eq!(io.state.snapshot().party[0].experience, Some(0));
    }

    #[tokio::test]
    async fn the_battle_op_outside_a_battle_reports_a_failure_not_a_fake_victory() {
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let io = make_io(state, repository, SimBattleOptions::default()).await;
        let result = parse_battle(&Value::Object(
            io.send_battle(&Fields::new()).expect("battle reply"),
        ))
        .expect("parse battle");
        assert_eq!(result.ok, false);
        assert!(
            result
                .error
                .as_deref()
                .is_some_and(|text| text.contains("不在战斗中"))
        );
        assert_eq!(io.state.snapshot().scene, GameScene::Free);
        assert_eq!(io.state.snapshot().money, 100);
    }

    #[tokio::test]
    async fn fleeing_and_a_wiped_party_report_the_unsupported_message() {
        let fleeing = walk_into_battle(7).await;
        let error = fleeing.keys(&["Escape"]).expect_err("fleeing must fail");
        assert!(error.contains("假游戏还不支持逃跑"), "{error}");

        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        state
            .update_party_member(
                "测试勇者",
                PartyMemberPatch {
                    hp: Some(0),
                    ..PartyMemberPatch::default()
                },
            )
            .expect("update party");
        let io = make_io(
            state,
            repository,
            SimBattleOptions {
                encounter_every_steps: Some(2.0),
                seed: Some(7.0),
                graph: None,
            },
        )
        .await;
        parse_walk_result(&Value::Object(
            io.walkpath(&[[1, 1], [2, 1], [3, 1]]).expect("walk"),
        ))
        .expect("walk result");
        assert_eq!(io.state.snapshot().scene, GameScene::Battle);
        let error = io
            .send_battle(&Fields::new())
            .expect_err("wiped party must fail");
        assert!(error.contains("假游戏还不支持全灭"), "{error}");
    }

    #[tokio::test]
    async fn a_world_map_draws_its_encounter_target_from_map_csvs_step_band() {
        let (_, data) = repository_and_data();
        let state = state_at(
            1,
            cell(1, 2),
            FieldStateOptions {
                layer: Some(0),
                ..FieldStateOptions::default()
            },
        );
        let repository = repository_with(with_world_steps(
            &with_world_table(&data),
            10,
            10,
            Vec::new(),
        ))
        .await;
        let io = make_io(
            state,
            repository,
            SimBattleOptions {
                seed: Some(7.0),
                ..SimBattleOptions::default()
            },
        )
        .await;
        let first = parse_walk_result(&Value::Object(io.walkpath(&[[2, 2]]).expect("first")))
            .expect("result");
        assert_eq!(first.reason.as_deref(), Some("arrived"));
        let second = parse_walk_result(&Value::Object(io.walkpath(&[[3, 2]]).expect("second")))
            .expect("result");
        assert_eq!(second.reason.as_deref(), Some("battle"));
    }

    #[tokio::test]
    async fn a_world_map_non_encount_area_pauses_the_counter_instead_of_rolling() {
        let (_, data) = repository_and_data();
        let state = state_at(
            1,
            cell(1, 2),
            FieldStateOptions {
                layer: Some(0),
                ..FieldStateOptions::default()
            },
        );
        let repository = repository_with(with_world_steps(
            &with_world_table(&data),
            5,
            5,
            vec![CellRect {
                x1: 2,
                y1: 2,
                x2: 2,
                y2: 2,
            }],
        ))
        .await;
        let io = make_io(
            state,
            repository,
            SimBattleOptions {
                seed: Some(7.0),
                ..SimBattleOptions::default()
            },
        )
        .await;
        let stopped = parse_walk_result(&Value::Object(io.walkpath(&[[2, 2]]).expect("stopped")))
            .expect("result");
        assert_eq!(stopped.reason.as_deref(), Some("arrived"));
        assert_eq!(io.state.snapshot().scene, GameScene::Free);
        let out = parse_walk_result(&Value::Object(io.walkpath(&[[3, 2]]).expect("out")))
            .expect("result");
        assert_eq!(out.reason.as_deref(), Some("battle"));
    }

    #[tokio::test]
    async fn a_ship_row_with_encounter_flag_0_does_not_roll_but_row_2_does() {
        let (_, data) = repository_and_data();
        let quiet = state_at(
            6,
            cell(0, 1),
            FieldStateOptions {
                layer: Some(0),
                vehicle: Some(crate::sim::types::VehicleState {
                    kind: crate::sim::types::VehicleKind::Ship,
                    map_id: 6,
                    cell: [0, 1],
                    riding: true,
                    enabled: None,
                    transportation_id: Some(Some(12)),
                }),
                ..FieldStateOptions::default()
            },
        );
        let quiet_io = make_io(
            quiet,
            repository_with(with_world_steps(&with_world_table(&data), 5, 5, Vec::new())).await,
            SimBattleOptions {
                seed: Some(7.0),
                ..SimBattleOptions::default()
            },
        )
        .await;
        let sailed = parse_walk_result(&Value::Object(
            quiet_io.walkpath(&[[1, 1], [2, 1]]).expect("sail"),
        ))
        .expect("result");
        assert_eq!(sailed.reason.as_deref(), Some("arrived"));
        assert_eq!(quiet_io.state.snapshot().scene, GameScene::Free);

        let loud = state_at(
            6,
            cell(0, 1),
            FieldStateOptions {
                layer: Some(0),
                vehicle: Some(crate::sim::types::VehicleState {
                    kind: crate::sim::types::VehicleKind::Ship,
                    map_id: 6,
                    cell: [0, 1],
                    riding: true,
                    enabled: None,
                    transportation_id: Some(Some(2)),
                }),
                ..FieldStateOptions::default()
            },
        );
        let loud_io = make_io(
            loud,
            repository_with(with_world_steps(&with_world_table(&data), 5, 5, Vec::new())).await,
            SimBattleOptions {
                seed: Some(7.0),
                ..SimBattleOptions::default()
            },
        )
        .await;
        let fought = parse_walk_result(&Value::Object(loud_io.walkpath(&[[1, 1]]).expect("fight")))
            .expect("result");
        assert_eq!(fought.reason.as_deref(), Some("battle"));
    }
}
