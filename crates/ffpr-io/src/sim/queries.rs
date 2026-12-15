//! Read-only queries of the offline fake game (`docs/migration-plan.md` §2 principle 1, §4 and
//! §6 M4; `docs/rust-plan.md` §2 R2).
//!
//! Corresponds to TypeScript `src/io/sim/queries.ts`. Party, bag, bestiary, treasure flags,
//! achievements and encounters come from the one game state; static tables (monsters, magic,
//! items, encounter rows) come from `data/query`. Everything is deterministic: encounter rows
//! stay in the data's order and the battle module owns the only seeded choice.
//!
//! Missing static sections are reported as "not read" (`null`) rather than as progress. Menus,
//! shops, save UI and the naming box are answered in `menus.rs`.

use std::collections::{BTreeMap, HashMap, HashSet};

use ffpr_data::shared::format_js_number;
use ffpr_data::{
    CellTuple, EncounterRow, FlagGraph, GameData, GameItemDetails, ItemKind, MagicRow, MonsterRow,
    encounters_for_map, flag_key, item_by_id, monster_by_id, monster_reward_by_id,
    move_state_of_world_mode,
};
use serde_json::{Map, Value, json};

use crate::types::Reply;

use super::battle::{BattleStats, SimBattle};
use super::field::scene_state;
use super::repository::GameRepository;
use super::state::GameState;
use super::story::SimStory;
use super::types::{GameScene, GameStateSnapshot, VehicleKind};
use super::vehicles::travel_mode;

const SCENARIO_FLAG_BANKS: [&str; 4] = [
    "ScenarioFlag1",
    "ScenarioFlag2",
    "ScenarioFlag3",
    "ScenarioFlag4",
];
const SCENARIO_FLAG_BANK_WIDTH: i64 = 512;
const SCENARIO_VARIABLE_BANKS: [&str; 4] = [
    "ScenarioVariable",
    "AreaLocalVariable",
    "MapLocalVariable",
    "ScriptLocalVariable",
];
const SCENARIO_VARIABLE_BANK_WIDTH: i64 = 256;

const ZERO_STATS: BattleStats = BattleStats {
    battles: 0,
    wins: 0,
    escapes: 0,
    kills: 0,
};

fn make_object<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    let mut map = Map::with_capacity(N);
    for (key, value) in entries {
        map.insert(key.to_owned(), value);
    }
    map
}

fn cell_value(cell: CellTuple) -> Value {
    json!([cell[0], cell[1]])
}

fn opt_i64(value: Option<i64>) -> Value {
    value.map_or(Value::Null, Value::from)
}

fn opt_string(value: Option<String>) -> Value {
    value.map_or(Value::Null, Value::String)
}

fn js_number_value(value: f64) -> Value {
    serde_json::from_str(&format_js_number(value)).unwrap_or(Value::Null)
}

/// Match bridge 0.14.11: every slot is present, including unset flags and zero variables.
pub fn scenario_flags_reply(state: &GameState, graph: Option<&FlagGraph>) -> Reply {
    let snapshot = state.snapshot();
    let stored_flags: HashMap<String, i64> = snapshot
        .flags
        .iter()
        .map(|flag| (format!("{}[{}]", flag.kind, flag.index), flag.value))
        .collect();
    let mut flags = Map::new();
    let mut banks = Map::new();
    for kind in SCENARIO_FLAG_BANKS {
        let mut set_indices = Vec::new();
        for index in 0..SCENARIO_FLAG_BANK_WIDTH {
            let key = format!("{kind}[{index}]");
            let value = if stored_flags.get(&key) == Some(&1) {
                1
            } else {
                0
            };
            flags.insert(key, json!(value));
            if value == 1 {
                set_indices.push(json!(index));
            }
        }
        banks.insert(kind.to_owned(), Value::Array(set_indices));
    }
    // Self-written fixtures may use extra flag banks; graph writes make their unset slots visible.
    if let Some(graph) = graph {
        for node in &graph.nodes {
            for write in &node.writes {
                let key = flag_key(&write.flag, write.index);
                if !flags.contains_key(&key) {
                    let value = if stored_flags.get(&key) == Some(&1) {
                        1
                    } else {
                        0
                    };
                    flags.insert(key, json!(value));
                }
            }
        }
    }
    let stored_variables: HashMap<String, i64> = snapshot
        .variables
        .iter()
        .map(|variable| {
            (
                format!("{}[{}]", variable.kind, variable.index),
                variable.value,
            )
        })
        .collect();
    let mut variables = Map::new();
    for kind in SCENARIO_VARIABLE_BANKS {
        for index in 0..SCENARIO_VARIABLE_BANK_WIDTH {
            let key = format!("{kind}[{index}]");
            let value = stored_variables.get(&key).copied().unwrap_or(0);
            variables.insert(key, json!(value));
        }
    }
    let total = flags.len() as i64;
    let variable_total = variables.len() as i64;
    make_object([
        ("ok", json!(true)),
        (
            "scenarioflags",
            Value::Object(make_object([
                ("ready", json!(true)),
                ("flags", Value::Object(flags)),
                ("banks", Value::Object(banks)),
                ("variables", Value::Object(variables)),
                ("total", json!(total)),
                ("variableTotal", json!(variable_total)),
            ])),
        ),
    ])
}

fn member_ability(data: &GameData, name: &str) -> Value {
    let spell = data
        .magic
        .iter()
        .find(|row| row.name.as_deref() == Some(name));
    Value::Object(make_object([
        ("name", json!(name)),
        ("type", Value::Null),
        ("mp", opt_i64(spell.and_then(|row| row.mp))),
    ]))
}

pub fn sample_reply(
    state: &GameState,
    repository: &GameRepository,
    battle: Option<&SimBattle>,
    story: Option<&SimStory>,
) -> Result<Reply, String> {
    let snapshot = state.snapshot();
    let map = repository.map(snapshot.position.map_id);
    let stats = battle.map_or(ZERO_STATS, SimBattle::stats);
    let data = repository.game_data();
    let choice = story.and_then(SimStory::current_choice);
    let dialog = match &choice {
        Some(choice) if choice.question.is_some() => Value::Object(make_object([
            ("open", json!(true)),
            ("playing", json!(false)),
            ("speaker", Value::Null),
            ("lines", json!(choice.question.clone().unwrap_or_default())),
        ])),
        _ => match &snapshot.dialog {
            None => Value::Null,
            Some(dialog) => Value::Object(make_object([
                ("open", json!(dialog.open)),
                ("playing", json!(dialog.playing)),
                ("speaker", opt_string(dialog.speaker.clone())),
                ("lines", json!(dialog.lines.clone())),
            ])),
        },
    };
    let move_state = move_state_of_world_mode(travel_mode(&snapshot).to_world_mode())
        .map_err(|error| error.to_string())?
        .as_str();
    let user = make_object([
        ("mapId", json!(snapshot.position.map_id)),
        ("areaId", opt_i64(map.and_then(|map| map.area_id))),
        (
            "area",
            opt_string(map.and_then(|map| map.title_key.clone())),
        ),
        (
            "areaType",
            area_type_number(map.and_then(|map| map.area_type.as_deref())),
        ),
        (
            "areaText",
            opt_string(map.and_then(|map| map.area_name.clone())),
        ),
        ("locationText", Value::Null),
        ("gil", json!(snapshot.money)),
        ("wins", json!(stats.wins)),
        ("escapes", json!(stats.escapes)),
        ("chests", json!(snapshot.opened_chests.len() as i64)),
        ("saves", json!(snapshot.saves)),
    ]);
    let member_values: Vec<Value> = snapshot
        .party
        .iter()
        .map(|member| {
            let abilities: Vec<Value> = member
                .skills
                .iter()
                .map(|skill| member_ability(data, skill))
                .collect();
            Value::Object(make_object([
                ("id", opt_i64(member.character_id)),
                ("name", json!(member.name)),
                ("job", opt_i64(member.job_id)),
                ("jobName", json!(member.job)),
                ("lv", json!(member.level)),
                ("hp", json!(member.hp)),
                ("maxHp", json!(member.max_hp)),
                ("mp", json!(member.mp)),
                ("maxMp", json!(member.max_mp)),
                ("status", json!(member.statuses.clone())),
                ("abilities", Value::Array(abilities)),
            ]))
        })
        .collect();
    let choice_value = match &choice {
        None => Value::Null,
        Some(choice) => Value::Object(make_object([
            (
                "select",
                Value::Object(make_object([
                    ("open", json!(true)),
                    ("options", json!(choice.options.clone())),
                    ("labels", json!(choice.options.clone())),
                    ("cursor", json!(choice.cursor)),
                ])),
            ),
            ("multiple", Value::Null),
        ])),
    };
    let battle_value = match battle.and_then(SimBattle::sample_battle) {
        None => Value::Null,
        Some(reply) => Value::Object(reply),
    };
    let gameover = gameover_of(&snapshot).unwrap_or(Value::Null);
    Ok(make_object([
        ("ok", json!(true)),
        (
            "sample",
            Value::Object(make_object([
                (
                    "scene",
                    Value::Object(make_object([
                        ("name", json!("Field")),
                        ("state", json!(scene_state(snapshot.scene))),
                    ])),
                ),
                ("user", Value::Object(user)),
                (
                    "field",
                    Value::Object(make_object([
                        ("cell", cell_value(snapshot.position.cell)),
                        ("moveState", json!(move_state)),
                    ])),
                ),
                ("party", Value::Array(member_values)),
                ("dialog", dialog),
                ("choice", choice_value),
                ("battle", battle_value),
                ("timer", timer_of(&snapshot)),
                ("gameover", gameover),
            ])),
        ),
    ]))
}

fn timer_of(snapshot: &GameStateSnapshot) -> Value {
    let mut nearest: Option<&super::types::TimerEntry> = None;
    for timer in &snapshot.timers {
        if nearest.is_none_or(|current| timer.remaining_ms < current.remaining_ms) {
            nearest = Some(timer);
        }
    }
    let Some(nearest) = nearest else {
        return Value::Null;
    };
    Value::Object(make_object([
        ("active", json!(true)),
        (
            "seconds",
            js_number_value((nearest.remaining_ms as f64 / 1000.0).max(0.0)),
        ),
        ("paused", json!(false)),
    ]))
}

fn item_name(item: &GameItemDetails) -> Option<String> {
    item.names
        .zhc
        .clone()
        .or_else(|| item.names.en.clone())
        .or_else(|| item.names.ja.clone())
}

fn item_name_by_id(data: &GameData, item_id: Option<i64>) -> Option<String> {
    let item_id = item_id?;
    item_by_id(data, item_id).value.as_ref().and_then(item_name)
}

pub fn items_reply(state: &GameState, repository: &GameRepository) -> Reply {
    let data = repository.game_data();
    let mut normal = Vec::new();
    let mut important = Vec::new();
    for stack in state.snapshot().items {
        let item = item_by_id(data, stack.item_id).value;
        let row = Value::Object(make_object([
            (
                "name",
                item.as_ref()
                    .and_then(item_name)
                    .map_or(Value::Null, Value::String),
            ),
            ("count", json!(stack.count)),
        ]));
        if item
            .as_ref()
            .is_some_and(|item| matches!(item.kind, ItemKind::Other | ItemKind::Gil))
        {
            important.push(row);
        } else {
            normal.push(row);
        }
    }
    make_object([
        ("ok", json!(true)),
        (
            "items",
            Value::Object(make_object([
                ("normal", Value::Array(normal)),
                ("important", Value::Array(important)),
            ])),
        ),
    ])
}

fn encounter_party(data: &GameData, row: &EncounterRow) -> Value {
    let monsters: Vec<Value> = row
        .monster_ids
        .iter()
        .map(|&monster_id| {
            let found = monster_by_id(data, monster_id);
            let monster: Option<&MonsterRow> = found.value.as_ref();
            Value::Object(make_object([
                ("name", opt_string(monster.and_then(|row| row.name.clone()))),
                ("book", opt_i64(monster.and_then(|row| row.book_id))),
            ]))
        })
        .collect();
    Value::Object(make_object([
        ("id", json!(row.group_id)),
        ("rate", json!(row.weight.unwrap_or(0))),
        ("notEscape", json!(false)),
        ("monsters", Value::Array(monsters)),
    ]))
}

pub fn encounters_reply(state: &GameState, repository: &GameRepository) -> Reply {
    let snapshot = state.snapshot();
    let data = repository.game_data();
    let rows = encounters_for_map(data, snapshot.position.map_id).values;
    let parties: Vec<(i64, Value)> = rows
        .iter()
        .map(|row| (row.group_id, encounter_party(data, row)))
        .collect();
    let mut seen = HashSet::new();
    let mut groups = Vec::new();
    let mut set_ids = Vec::new();
    for (group_id, party) in &parties {
        if !seen.insert(*group_id) {
            continue;
        }
        groups.push(party.clone());
        set_ids.push(json!(group_id));
    }
    let first_id = parties.first().map(|(group_id, _)| *group_id);
    let vehicle = match &snapshot.vehicle {
        None => Value::Null,
        Some(vehicle) => {
            let id = vehicle.transportation_id.flatten().unwrap_or(0);
            let encounter = repository
                .vehicle_encounter(id)
                .unwrap_or(vehicle.kind == VehicleKind::Ship);
            Value::Object(make_object([
                ("id", json!(id)),
                ("encounter", json!(encounter)),
            ]))
        }
    };
    make_object([
        ("ok", json!(true)),
        (
            "encounters",
            Value::Object(make_object([
                ("monsterSet", opt_i64(first_id)),
                (
                    "parties",
                    Value::Array(parties.into_iter().map(|(_, party)| party).collect()),
                ),
                ("region", Value::Null),
                ("regions", json!([])),
                ("enabled", json!(snapshot.scene == GameScene::Free)),
                ("vehicle", vehicle),
                (
                    "map",
                    Value::Object(make_object([
                        ("scope", json!("map")),
                        ("grids", json!([])),
                        ("parties", Value::Array(groups)),
                        (
                            "debug",
                            Value::Object(make_object([("setIds", Value::Array(set_ids))])),
                        ),
                        ("error", Value::Null),
                    ])),
                ),
            ])),
        ),
    ])
}

pub fn bestiary_reply(repository: &GameRepository) -> Reply {
    let data = repository.game_data();
    let mut rows: Vec<&MonsterRow> = data
        .monsters
        .iter()
        .filter(|monster| monster.book_id.is_some())
        .collect();
    rows.sort_by_key(|monster| (monster.book_id.unwrap_or(0), monster.id));
    let bestiary: Vec<Value> = rows
        .into_iter()
        .map(|monster| {
            Value::Object(make_object([
                ("id", json!(monster.id)),
                ("monster", json!(monster.id)),
                ("name", opt_string(monster.name.clone())),
                ("scenario", Value::Null),
                ("display", Value::Null),
                ("habitat", Value::Null),
                ("group", opt_i64(monster.book_id)),
                ("groupType", Value::Null),
            ]))
        })
        .collect();
    make_object([("ok", json!(true)), ("bestiary", Value::Array(bestiary))])
}

fn bestiary_books(repository: &GameRepository) -> Vec<(i64, Option<String>)> {
    let mut books: BTreeMap<i64, Option<String>> = BTreeMap::new();
    for monster in &repository.game_data().monsters {
        let Some(book_id) = monster.book_id else {
            continue;
        };
        books.entry(book_id).or_insert_with(|| monster.name.clone());
    }
    books.into_iter().collect()
}

pub fn achievements_reply(
    state: &GameState,
    repository: &GameRepository,
    battle: Option<&SimBattle>,
) -> Reply {
    let snapshot = state.snapshot();
    let stats = battle.map_or(ZERO_STATS, SimBattle::stats);
    let books = bestiary_books(repository);
    let members: Vec<Value> = snapshot
        .party
        .iter()
        .map(|member| {
            Value::Object(make_object([
                ("id", Value::Null),
                ("name", json!(member.name)),
                ("level", json!(member.level)),
                ("jobs", json!([])),
            ]))
        })
        .collect();
    let save = make_object([
        ("playTime", json!(snapshot.clock_ms.div_euclid(1000))),
        ("saveCount", json!(snapshot.saves)),
        ("gil", json!(snapshot.money)),
        ("totalGil", json!(snapshot.money)),
        ("kills", json!(stats.kills)),
        ("battles", json!(stats.battles)),
        ("chests", json!(snapshot.opened_chests.len() as i64)),
        ("openChestCount", json!(snapshot.opened_chests.len() as i64)),
        ("hiddenItems", Value::Null),
        ("treasure", Value::Null),
        ("members", Value::Array(members)),
        ("releasedJobs", Value::Null),
        ("flags", Value::Null),
    ]);
    let entries: Vec<Value> = books
        .into_iter()
        .map(|(book, name)| {
            Value::Object(make_object([
                ("number", json!(book)),
                ("name", opt_string(name)),
                ("registered", json!(snapshot.bestiary.contains(&book))),
                ("areas", json!([])),
            ]))
        })
        .collect();
    make_object([
        ("ok", json!(true)),
        (
            "achievements",
            Value::Object(make_object([
                ("defs", json!([])),
                ("account", Value::Null),
                ("save", Value::Object(save)),
                (
                    "bestiary",
                    Value::Object(make_object([
                        ("entries", Value::Array(entries)),
                        ("areas", Value::Object(Map::new())),
                    ])),
                ),
            ])),
        ),
    ])
}

/// JS object enumeration puts canonical array-index keys first in numeric order, then other
/// keys in insertion order. Used for the numeric treasure flag keys.
fn js_property_order(entries: Vec<(String, Value)>) -> Map<String, Value> {
    let mut indexed: Vec<(u32, String, Value)> = Vec::new();
    let mut named: Vec<(String, Value)> = Vec::new();
    for (key, value) in entries {
        match canonical_array_index(&key) {
            Some(index) => indexed.push((index, key, value)),
            None => named.push((key, value)),
        }
    }
    indexed.sort_by_key(|(index, _, _)| *index);
    let mut out = Map::with_capacity(indexed.len() + named.len());
    for (_, key, value) in indexed {
        out.insert(key, value);
    }
    for (key, value) in named {
        out.insert(key, value);
    }
    out
}

fn canonical_array_index(key: &str) -> Option<u32> {
    if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if key.len() > 1 && key.starts_with('0') {
        return None;
    }
    let parsed: u32 = key.parse().ok()?;
    if parsed == u32::MAX {
        return None;
    }
    Some(parsed)
}

pub fn treasure_flags_reply(state: &GameState, repository: &GameRepository) -> Reply {
    let snapshot = state.snapshot();
    let data = repository.game_data();
    let opened: HashSet<i64> = snapshot
        .opened_chests
        .iter()
        .map(|chest| chest.flag_id)
        .collect();
    let mut known: Vec<i64> = data
        .chests
        .iter()
        .filter_map(|chest| chest.flag_id)
        .chain(data.hidden_items.iter().filter_map(|item| item.flag_id))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    known.sort_unstable();
    let mut entries: Vec<(String, bool)> = known
        .into_iter()
        .map(|flag| (flag.to_string(), opened.contains(&flag)))
        .collect();
    for flag in opened {
        let key = flag.to_string();
        if let Some(entry) = entries.iter_mut().find(|(existing, _)| *existing == key) {
            entry.1 = true;
        } else {
            entries.push((key, true));
        }
    }
    let flag_values = js_property_order(
        entries
            .into_iter()
            .map(|(key, value)| (key, json!(value)))
            .collect(),
    );
    let total = flag_values.len() as i64;
    make_object([
        ("ok", json!(true)),
        (
            "treasureflags",
            Value::Object(make_object([
                ("ready", json!(true)),
                ("flags", Value::Object(flag_values)),
                ("total", json!(total)),
            ])),
        ),
    ])
}

fn is_blue_magic(school: Option<&str>) -> bool {
    school.is_some_and(|school| {
        let lowered = school.to_lowercase();
        lowered.contains("blue") || school.contains('青')
    })
}

pub fn blue_magic_reply(state: &GameState, repository: &GameRepository) -> Reply {
    let data = repository.game_data();
    let blue: Vec<&MagicRow> = data
        .magic
        .iter()
        .filter(|row| is_blue_magic(row.school.as_deref()))
        .collect();
    let learned_names: HashSet<String> = state
        .snapshot()
        .party
        .into_iter()
        .flat_map(|member| member.skills)
        .collect();
    let learned: Vec<Value> = blue
        .iter()
        .filter(|row| {
            row.name
                .as_ref()
                .is_some_and(|name| learned_names.contains(name))
        })
        .map(|row| {
            Value::Object(make_object([
                ("id", json!(row.id)),
                ("name", opt_string(row.name.clone())),
            ]))
        })
        .collect();
    let all: Vec<Value> = blue
        .into_iter()
        .map(|row| {
            Value::Object(make_object([
                ("id", json!(row.id)),
                ("name", opt_string(row.name.clone())),
                ("learnedBy", Value::Null),
            ]))
        })
        .collect();
    make_object([
        ("ok", json!(true)),
        (
            "bluemagic",
            Value::Object(make_object([
                ("learned", Value::Array(learned)),
                ("all", Value::Array(all)),
            ])),
        ),
    ])
}

fn monster_attributes(monster: &MonsterRow) -> Vec<Value> {
    let mut out = Vec::new();
    for name in &monster.weak {
        out.push(Value::Object(make_object([
            ("id", Value::Null),
            ("name", json!(name)),
            ("type", json!(1)),
        ])));
    }
    for name in &monster.nullify {
        out.push(Value::Object(make_object([
            ("id", Value::Null),
            ("name", json!(name)),
            ("type", json!(3)),
        ])));
    }
    for name in &monster.absorb {
        out.push(Value::Object(make_object([
            ("id", Value::Null),
            ("name", json!(name)),
            ("type", json!(4)),
        ])));
    }
    out
}

fn drop_names(data: &GameData, drops: &[ffpr_data::MonsterDropRow]) -> Vec<Value> {
    drops
        .iter()
        .map(|drop| match &drop.name {
            Some(name) => json!(name),
            None => opt_string(item_name_by_id(data, drop.item_id)),
        })
        .collect()
}

pub fn monsters_reply(repository: &GameRepository) -> Reply {
    let data = repository.game_data();
    let monsters: Vec<Value> = data
        .monsters
        .iter()
        .map(|monster| {
            let reward = monster_reward_by_id(data, monster.id);
            let reward = reward.value.as_ref();
            Value::Object(make_object([
                ("number", opt_i64(monster.book_id)),
                ("monster", json!(monster.id)),
                ("name", opt_string(monster.name.clone())),
                ("lv", opt_i64(monster.level)),
                ("hp", opt_i64(monster.hp)),
                ("mp", opt_i64(monster.mp)),
                ("exp", opt_i64(reward.and_then(|row| row.exp))),
                ("gil", opt_i64(reward.and_then(|row| row.gil))),
                ("boss", monster.boss.map_or(Value::Null, Value::Bool)),
                ("species", Value::Null),
                ("resistanceAttribute", Value::Null),
                ("resistanceCondition", Value::Null),
                ("attributes", Value::Array(monster_attributes(monster))),
                ("conditions", json!(monster.status_immune.clone())),
                ("drops", Value::Array(drop_names(data, &monster.drops))),
                ("steals", Value::Array(drop_names(data, &monster.steal))),
            ]))
        })
        .collect();
    make_object([("ok", json!(true)), ("monsters", Value::Array(monsters))])
}

pub fn config_reply(state: &GameState) -> Reply {
    let battle_auto = if state.snapshot().scene == GameScene::Battle {
        json!(false)
    } else {
        Value::Null
    };
    make_object([
        ("ok", json!(true)),
        (
            "config",
            Value::Object(make_object([
                ("isKeepAutoBattle", json!(false)),
                ("battleModeIndex", json!(0)),
                ("battleMode", json!("wait")),
                ("battleSpeedIndex", json!(0)),
                ("battleMessageSpeedIndex", json!(0)),
                ("messageSpeed", json!(0)),
                ("isAutoDash", json!(0)),
                ("reequipIndex", json!(0)),
                ("isCursorMemory", json!(true)),
                ("battleModeButton", json!(0)),
                ("battleModeButtonName", json!("Wait")),
                ("battleAuto", battle_auto),
            ])),
        ),
    ])
}

fn gameover_of(snapshot: &GameStateSnapshot) -> Option<Value> {
    if snapshot.scene != GameScene::GameOver {
        return None;
    }
    Some(Value::Object(make_object([
        ("open", json!(true)),
        ("prompt", json!("to-title")),
        ("cursor", json!(0)),
        ("autosave", Value::Null),
    ])))
}

pub fn gameover_reply(state: &GameState) -> Reply {
    let open = gameover_of(&state.snapshot()).unwrap_or_else(|| {
        Value::Object(make_object([
            ("open", json!(false)),
            ("prompt", Value::Null),
            ("cursor", Value::Null),
            ("autosave", Value::Null),
        ]))
    });
    make_object([("ok", json!(true)), ("gameover", open)])
}

fn area_type_number(value: Option<&str>) -> Value {
    let Some(text) = value else {
        return Value::Null;
    };
    let trimmed = text.trim();
    let parsed = if trimmed.is_empty() {
        Some(0.0)
    } else if let Some(rest) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u64::from_str_radix(rest, 16).ok().map(|value| value as f64)
    } else if let Some(rest) = trimmed
        .strip_prefix("0b")
        .or_else(|| trimmed.strip_prefix("0B"))
    {
        u64::from_str_radix(rest, 2).ok().map(|value| value as f64)
    } else if let Some(rest) = trimmed
        .strip_prefix("0o")
        .or_else(|| trimmed.strip_prefix("0O"))
    {
        u64::from_str_radix(rest, 8).ok().map(|value| value as f64)
    } else {
        trimmed.parse::<f64>().ok()
    };
    match parsed {
        Some(number) if number.is_finite() => js_number_value(number),
        _ => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::bool_assert_comparison)]
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use crate::replies::parse_sample;
    use crate::types::GameIO;

    use super::super::game_io::{SimGameIOOptions, create_sim_game_io};
    use super::super::repository::GameRepository;
    use super::super::state::{GameState, PartyMemberPatch};
    use super::super::testing::{
        FieldStateOptions, fixture_repository, fixture_start_state, repository_and_data, state_at,
    };
    use super::super::types::GameScene;

    async fn query(io: &super::super::game_io::SimGameIO, name: &str) -> Value {
        let reply = io
            .query(name, None, &CancellationToken::new())
            .await
            .expect("query should succeed");
        Value::Object(reply)
    }

    async fn start_io() -> (super::super::game_io::SimGameIO, GameState) {
        let repository = fixture_repository();
        let state = fixture_start_state().await;
        let io = create_sim_game_io(state.clone(), repository, SimGameIOOptions::default())
            .expect("start io");
        (io, state)
    }

    fn io_for(state: GameState, repository: GameRepository) -> super::super::game_io::SimGameIO {
        create_sim_game_io(state, repository, SimGameIOOptions::default()).expect("io")
    }

    #[tokio::test]
    async fn sample_reports_user_party_field_and_the_unread_sections() {
        let (io, _) = start_io().await;
        let sample = parse_sample(&query(&io, "sample").await).expect("parse sample");
        assert_eq!(
            sample.scene.and_then(|scene| scene.state).as_deref(),
            Some("Player")
        );
        let user = sample.user.expect("user");
        assert_eq!(user.map_id, Some(1));
        // 11-24 live: sample.user.area is the map's message key; the numeric id stays in areaId.
        assert_eq!(user.area.as_deref(), Some("TEST_WORLD"));
        assert_eq!(user.area_id, Some(30));
        assert_eq!(user.area_text.as_deref(), Some("测试世界"));
        assert_eq!(user.gil, Some(500));
        assert_eq!(user.wins, Some(0));
        assert_eq!(user.escapes, Some(0));
        assert_eq!(user.chests, Some(1));
        let field = sample.field.expect("field");
        assert_eq!(field.cell, Some([2, 2]));
        assert_eq!(field.move_state.as_deref(), Some("Chocobo"));
        let member = &sample.party[0];
        assert_eq!(member.name.as_deref(), Some("测试勇者"));
        assert_eq!(member.job_name.as_deref(), Some("自由人"));
        assert_eq!(member.abilities, Some(Vec::new()));
        assert!(sample.dialog.is_none());
        assert!(sample.choice.is_none());
        assert!(sample.battle.is_none());
        assert!(sample.timer.is_none());
        assert!(sample.gameover.is_none());
    }

    #[tokio::test]
    async fn items_lists_ordinary_stacks_with_counts_from_the_bag() {
        let (io, _) = start_io().await;
        let items = query(&io, "items").await;
        let rows: Vec<(Value, Value)> = items["items"]["normal"]
            .as_array()
            .expect("normal")
            .iter()
            .map(|row| (row["name"].clone(), row["count"].clone()))
            .collect();
        assert_eq!(
            rows,
            vec![(json!("测试药水"), json!(1)), (json!("测试剑"), json!(2))]
        );
        assert_eq!(items["items"]["important"], json!([]));
    }

    #[tokio::test]
    async fn encounters_returns_the_current_maps_own_rows_in_data_order() {
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let io = io_for(state, repository);
        let first = query(&io, "encounters").await;
        let second = query(&io, "encounters").await;
        assert_eq!(first["encounters"]["enabled"], json!(true));
        let parties = first["encounters"]["parties"].as_array().expect("parties");
        assert_eq!(parties.len(), 2);
        let ids_rates: Vec<(Value, Value)> = parties
            .iter()
            .map(|party| (party["id"].clone(), party["rate"].clone()))
            .collect();
        assert_eq!(
            ids_rates,
            vec![(json!(703), json!(50)), (json!(704), json!(50))]
        );
        let names: Vec<Vec<Value>> = parties
            .iter()
            .map(|party| {
                party["monsters"]
                    .as_array()
                    .expect("monsters")
                    .iter()
                    .map(|monster| monster["name"].clone())
                    .collect()
            })
            .collect();
        assert_eq!(names, vec![vec![json!("测试怪")], vec![json!("测试怪影")]]);
        assert_eq!(
            first["encounters"]["map"]["debug"]["setIds"],
            json!([703, 704])
        );
        assert_eq!(second, first);
    }

    #[tokio::test]
    async fn area_rows_of_the_maps_area_do_not_become_that_maps_encounters() {
        let (repository, _) = repository_and_data();
        // Map 2 is in area 20, which has area rows; without its own monster_set_id table it must
        // not inherit them (11-23 task 62: Tule village rolled the world-map sea table this way).
        let io = io_for(
            state_at(2, [1, 1], FieldStateOptions::default()),
            repository,
        );
        let encounters = query(&io, "encounters").await;
        assert_eq!(encounters["encounters"]["parties"], json!([]));
        assert_eq!(
            encounters["encounters"]["map"]["debug"]["setIds"],
            json!([])
        );
    }

    #[tokio::test]
    async fn bestiary_lists_the_static_monster_rows_by_book_number() {
        let (repository, _) = repository_and_data();
        let io = io_for(
            state_at(
                1,
                [2, 2],
                FieldStateOptions {
                    layer: Some(0),
                    ..FieldStateOptions::default()
                },
            ),
            repository,
        );
        let reply = query(&io, "bestiary").await;
        let rows: Vec<(Value, Value, Value)> = reply["bestiary"]
            .as_array()
            .expect("bestiary")
            .iter()
            .map(|row| {
                (
                    row["group"].clone(),
                    row["monster"].clone(),
                    row["name"].clone(),
                )
            })
            .collect();
        assert_eq!(
            rows,
            vec![
                (json!(500), json!(50), json!("测试怪")),
                (json!(501), json!(51), json!("测试怪影")),
            ]
        );
    }

    #[tokio::test]
    async fn achievements_reads_gil_battles_and_bestiary_progress_from_state() {
        let (io, _) = start_io().await;
        let reply = query(&io, "achievements").await;
        let achievements = &reply["achievements"];
        assert_eq!(achievements["defs"], json!([]));
        assert_eq!(achievements["account"], Value::Null);
        assert_eq!(achievements["save"]["gil"], json!(500));
        assert_eq!(achievements["save"]["battles"], json!(0));
        assert_eq!(achievements["save"]["chests"], json!(1));
        assert_eq!(achievements["save"]["treasure"], Value::Null);
        let entries: Vec<(Value, Value)> = achievements["bestiary"]["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .map(|entry| (entry["number"].clone(), entry["registered"].clone()))
            .collect();
        assert_eq!(
            entries,
            vec![(json!(500), json!(true)), (json!(501), json!(false))]
        );
    }

    #[tokio::test]
    async fn treasureflags_reports_known_chest_flags_with_the_opened_one_true() {
        let (io, _) = start_io().await;
        let flags = &query(&io, "treasureflags").await["treasureflags"];
        assert_eq!(flags["ready"], json!(true));
        assert_eq!(flags["total"], json!(2));
        assert_eq!(flags["flags"]["11"], json!(true));
        assert_eq!(flags["flags"]["12"], json!(false));
    }

    #[tokio::test]
    async fn scenarioflags_returns_every_flag_and_variable_slot_with_unset_entries_as_zero() {
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        state.set_flag("ScenarioFlag1", 7, 1);
        state.set_variable("MapLocalVariable", 3, 12);
        let io = io_for(state, repository);
        let reply = query(&io, "scenarioflags").await;
        let scenario = &reply["scenarioflags"];
        assert_eq!(scenario["ready"], json!(true));
        assert_eq!(scenario["total"], json!(2048));
        assert_eq!(scenario["flags"].as_object().expect("flags").len(), 2048);
        assert_eq!(scenario["flags"]["ScenarioFlag1[7]"], json!(1));
        assert_eq!(scenario["flags"]["ScenarioFlag1[8]"], json!(0));
        assert_eq!(scenario["flags"]["ScenarioFlag4[511]"], json!(0));
        assert_eq!(scenario["banks"]["ScenarioFlag1"], json!([7]));
        assert_eq!(scenario["banks"]["ScenarioFlag2"], json!([]));
        assert_eq!(scenario["variables"].as_object().expect("vars").len(), 1024);
        assert_eq!(scenario["variableTotal"], json!(1024));
        assert_eq!(scenario["variables"]["MapLocalVariable[3]"], json!(12));
        assert_eq!(scenario["variables"]["ScenarioVariable[0]"], json!(0));
        assert_eq!(scenario["banks"]["ScenarioFlag2"], json!([]));
        assert_eq!(scenario["banks"]["ScenarioFlag3"], json!([]));
        assert_eq!(scenario["banks"]["ScenarioFlag4"], json!([]));
    }

    #[tokio::test]
    async fn bluemagic_lists_blue_spells_and_the_ones_the_party_learned() {
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        state
            .update_party_member(
                "测试勇者",
                PartyMemberPatch {
                    skills: Some(vec!["测试青魔法".to_owned()]),
                    ..PartyMemberPatch::default()
                },
            )
            .expect("learn skill");
        let io = io_for(state, repository);
        let blue = &query(&io, "bluemagic").await["bluemagic"];
        assert_eq!(
            blue["all"],
            json!([{ "id": 901, "name": "测试青魔法", "learnedBy": null }])
        );
        assert_eq!(
            blue["learned"],
            json!([{ "id": 901, "name": "测试青魔法" }])
        );
    }

    #[tokio::test]
    async fn monsters_returns_the_static_table_with_data_backed_rewards_and_drops() {
        let (repository, _) = repository_and_data();
        let io = io_for(
            state_at(5, [1, 1], FieldStateOptions::default()),
            repository,
        );
        let reply = query(&io, "monsters").await;
        let monsters = reply["monsters"].as_array().expect("monsters");
        let summary: Vec<(Value, Value, Value, Value)> = monsters
            .iter()
            .map(|monster| {
                (
                    monster["number"].clone(),
                    monster["name"].clone(),
                    monster["exp"].clone(),
                    monster["gil"].clone(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                (json!(500), json!("测试怪"), json!(30), json!(15)),
                (json!(501), json!("测试怪影"), json!(40), json!(20)),
            ]
        );
        let first = &monsters[0];
        let second = &monsters[1];
        assert_eq!(first["drops"], json!(["测试药水"]));
        assert_eq!(second["steals"], json!(["测试剑"]));
        assert_eq!(
            first["attributes"],
            json!([{ "id": null, "name": "火", "type": 1 }])
        );
    }

    #[tokio::test]
    async fn config_is_the_fixed_wait_mode_configuration() {
        let (io, _) = start_io().await;
        let config = &query(&io, "config").await["config"];
        assert_eq!(config["battleMode"], json!("wait"));
        assert_eq!(config["isCursorMemory"], json!(true));
        assert_eq!(config["battleAuto"], Value::Null);
    }

    #[tokio::test]
    async fn gameover_follows_the_states_scene() {
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let io = io_for(state.clone(), repository);
        assert_eq!(
            query(&io, "gameover").await["gameover"]["open"],
            json!(false)
        );
        state.set_scene(GameScene::GameOver);
        let open = &query(&io, "gameover").await["gameover"];
        assert_eq!(open["open"], json!(true));
        assert_eq!(open["prompt"], json!("to-title"));
    }

    #[tokio::test]
    async fn a_zero_skill_member_sends_empty_abilities_but_an_unreadable_list_still_parses_as_none()
    {
        let (io, _) = start_io().await;
        let sample = parse_sample(&query(&io, "sample").await).expect("sample");
        assert_eq!(sample.party[0].abilities, Some(Vec::new()));
        let unreadable = parse_sample(&json!({
            "ok": true,
            "sample": { "party": [{ "name": "测试勇者", "abilities": null }] }
        }))
        .expect("unreadable sample");
        assert_eq!(unreadable.party[0].abilities, None);
    }
}
