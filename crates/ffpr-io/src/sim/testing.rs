//! Shared test helpers for offline fake game unit tests (`docs/rust-plan.md` §2 R2).
//!
//! Corresponds to TypeScript `test/io/sim/helpers.ts` and `test/io/sim/field-helpers.ts`.
//! Helpers that depend on later R2 modules (`load_start_state`, `create_sim_game_io`) will be
//! added by the tasks that introduce `start.rs` and `game_io.rs`.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ffpr_data::shared::Env;
use ffpr_data::{
    CellTuple, CollisionLayer, GameData, GameMap, ToLayer, load_flag_graph, load_game_data,
};
use serde_json::{Value, json};

use super::repository::GameRepository;
use super::start::{LoadStartStateOptions, load_start_state};
use super::state::GameState;
use super::types::{Facing, GameStateInit, PartyMemberState, PositionState, VehicleState};

/// Self-written export under `test/fixtures/io/sim`, never real game data.
pub fn sim_fixture_deps() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("test")
        .join("fixtures")
        .join("io")
        .join("sim")
}

/// Hermetic environment pointing `FFPR_DEPS` and `FFPR_GAME_EXPORT` at [`sim_fixture_deps`].
pub fn fixture_env() -> Env {
    let root = sim_fixture_deps().to_string_lossy().into_owned();
    Env::from_pairs([
        ("FFPR_DEPS", root.as_str()),
        ("FFPR_GAME_EXPORT", root.as_str()),
    ])
}

pub fn fixture_game_data() -> Arc<GameData> {
    load_game_data("ff1", &fixture_env()).expect("fixture ff1 game data should load")
}

pub fn fixture_repository() -> GameRepository {
    GameRepository::new(fixture_game_data(), Some(fixture_env()))
}

pub async fn fixture_start_state() -> GameState {
    load_start_state(
        "ff1",
        LoadStartStateOptions {
            data: Some(fixture_game_data()),
            env: Some(fixture_env()),
        },
        None,
    )
    .await
    .expect("fixture ff1 start state should load")
}

pub fn test_party() -> Vec<PartyMemberState> {
    vec![PartyMemberState {
        character_id: Some(1),
        name: "测试勇者".to_owned(),
        job_id: Some(1),
        job: "自由人".to_owned(),
        level: 1,
        hp: 30,
        max_hp: 30,
        mp: 5,
        max_mp: 5,
        statuses: Vec::new(),
        skills: Vec::new(),
        equipment: None,
        experience: None,
        stats: None,
    }]
}

#[derive(Debug, Clone)]
pub struct FieldStateOptions {
    pub layer: Option<i64>,
    pub facing: Facing,
    pub vehicle: Option<VehicleState>,
    pub clock_ms: i64,
}

impl Default for FieldStateOptions {
    fn default() -> Self {
        Self {
            layer: Some(1),
            facing: Facing::Right,
            vehicle: None,
            clock_ms: 0,
        }
    }
}

pub fn state_at(map_id: i64, cell: CellTuple, options: FieldStateOptions) -> GameState {
    let mut init = GameStateInit::new(PositionState {
        map_id,
        cell,
        layer: options.layer,
        facing: options.facing,
    });
    init.vehicle = options.vehicle;
    init.party = Some(test_party());
    init.money = Some(100);
    init.clock_ms = Some(options.clock_ms);
    GameState::new(init).expect("field test state")
}

pub fn repository_and_data() -> (GameRepository, Arc<GameData>) {
    let data = fixture_game_data();
    let repository = GameRepository::new(Arc::clone(&data), Some(fixture_env()));
    (repository, data)
}

/// Remove one exit so the reverse test can prove the route no longer crosses maps.
pub fn without_exit(data: &GameData, map_id: i64, cell: CellTuple) -> GameData {
    let maps: Vec<GameMap> = data
        .maps
        .iter()
        .cloned()
        .map(|mut map| {
            if map.id == map_id {
                map.file.exits.retain(|exit| exit.cell != cell);
            }
            map
        })
        .collect();
    let key = format!("{map_id}:{},{}", cell[0], cell[1]);
    let mut updated = with_maps(data, maps);
    updated
        .exits
        .retain(|exit| exit.map_id != map_id || exit.cell != cell);
    updated.indexes.exits.shift_remove(&key);
    updated.indexes.objects.shift_remove(&key);
    updated
}

fn with_maps(data: &GameData, maps: Vec<GameMap>) -> GameData {
    let mut updated = data.clone();
    for (map_id, rows) in &mut updated.indexes.maps {
        if let Some(replacement) = maps.iter().find(|map| map.id == *map_id) {
            for row in rows.iter_mut() {
                *row = replacement.clone();
            }
        }
    }
    updated.maps = maps;
    updated
}

/// Put a wall on one cell so the reverse test can prove the walk stops before it.
pub fn with_wall(data: &GameData, map_id: i64, cell: CellTuple) -> GameData {
    let maps: Vec<GameMap> = data
        .maps
        .iter()
        .cloned()
        .map(|mut map| {
            if map.id == map_id {
                map.file.collision = collide_at(&map.file.collision, cell);
            }
            map
        })
        .collect();
    with_maps(data, maps)
}

fn collide_at(layers: &[CollisionLayer], cell: CellTuple) -> Vec<CollisionLayer> {
    let Ok(x) = usize::try_from(cell[0]) else {
        return layers.to_vec();
    };
    let Ok(y) = usize::try_from(cell[1]) else {
        return layers.to_vec();
    };
    layers
        .iter()
        .cloned()
        .map(|mut layer| {
            if layer.name != "GroundCollision" {
                return layer;
            }
            if let Some(row) = layer.rows.get_mut(y)
                && x < row.len()
            {
                let mut next = String::with_capacity(row.len());
                next.push_str(&row[..x]);
                next.push('1');
                next.push_str(&row[x + 1..]);
                *row = next;
            }
            layer
        })
        .collect()
}

/// Make one cell a `ToLayer`: walled on the ground floor, open on a new bottom floor, like the
/// export's layer cells. Walking onto it must switch the party to the bottom floor.
pub fn with_layer_change(
    data: &GameData,
    map_id: i64,
    cell: CellTuple,
    target_layer: i64,
) -> GameData {
    let Ok(x) = usize::try_from(cell[0]) else {
        return data.clone();
    };
    let Ok(y) = usize::try_from(cell[1]) else {
        return data.clone();
    };
    let maps: Vec<GameMap> = data
        .maps
        .iter()
        .cloned()
        .map(|mut map| {
            if map.id != map_id {
                return map;
            }
            let ground = map
                .file
                .collision
                .iter()
                .find(|layer| layer.name == "GroundCollision")
                .cloned()
                .expect("test map must have GroundCollision");
            let blocked: Vec<String> = ground
                .rows
                .iter()
                .enumerate()
                .map(|(row_y, row)| {
                    if row_y == y && x < row.len() {
                        format!("{}1{}", &row[..x], &row[x + 1..])
                    } else {
                        row.clone()
                    }
                })
                .collect();
            let bottom: Vec<String> = ground
                .rows
                .iter()
                .map(|row| "0".repeat(row.len()))
                .collect();
            map.file.collision = vec![
                CollisionLayer {
                    name: "BottomCollision".to_owned(),
                    width: ground.width,
                    height: ground.height,
                    rows: bottom,
                },
                CollisionLayer {
                    rows: blocked,
                    ..ground
                },
            ];
            map.file.to_layers.push(ToLayer {
                cell,
                layer: Some(target_layer),
            });
            map
        })
        .collect();
    with_maps(data, maps)
}

/// Make an exit's target have no `PointIn` data, so the landing is unknown, not guessed.
pub fn without_landing(data: &GameData, target_map_id: i64) -> GameData {
    let maps: Vec<GameMap> = data
        .maps
        .iter()
        .cloned()
        .map(|mut map| {
            if map.id == target_map_id {
                map.file.points = Some(Vec::new());
                map.file.exits.clear();
            }
            map
        })
        .collect();
    with_maps(data, maps)
}

/// Hermetic environment pointing at one fixture group under `test/fixtures/io/sim`.
pub fn fixture_env_for(group: &str) -> Env {
    let root = sim_fixture_deps()
        .join(group)
        .to_string_lossy()
        .into_owned();
    Env::from_pairs([
        ("FFPR_DEPS", root.as_str()),
        ("FFPR_GAME_EXPORT", root.as_str()),
    ])
}

/// Environment and repository for the shared `events` fixture, with `prepare` already done.
pub async fn events_fixture_repository() -> (GameRepository, ffpr_data::FlagGraph) {
    let env = fixture_env_for("events");
    let data = load_game_data("ff1", &env).expect("events fixture game data");
    let graph = ffpr_data::load_flag_graph("ff1", &env).expect("events fixture flag graph");
    let repository = GameRepository::new(data, Some(env));
    repository
        .prepare(None)
        .await
        .expect("events repository prepare");
    (repository, graph)
}

/// Repository for the `jumps` fixture; it has no bound event graph.
pub fn jumps_fixture_repository() -> GameRepository {
    let env = fixture_env_for("jumps");
    let data = load_game_data("ff1", &env).expect("jumps fixture game data");
    GameRepository::new(data, Some(env))
}

// --- NPC door fixture shared by the full fake-game door tests ---

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ffpr-sim-field-{label}-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write_json(path: &std::path::Path, value: &Value) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir");
    }
    fs::write(
        path,
        format!(
            "{}\n",
            serde_json::to_string_pretty(value).expect("serialize fixture")
        ),
    )
    .expect("write fixture json");
}

fn raw_script(name: &str, segments: Value, mnemonics: Vec<Value>) -> Value {
    json!({
        "Name": name,
        "Segments": segments,
        "Mnemonics": mnemonics
    })
}

fn instruction(
    mnemonic: &str,
    type_value: i64,
    label: &str,
    i_values: &[i64],
    s_values: &[&str],
) -> Value {
    json!({
        "label": label,
        "mnemonic": mnemonic,
        "type": type_value,
        "comment": "",
        "operands": {
            "iValues": i_values,
            "rValues": [],
            "sValues": s_values
        }
    })
}

pub(crate) fn npc_door_fixture() -> (TempDir, GameRepository, ffpr_data::FlagGraph) {
    let temp = TempDir::new("npc-doors-full");
    let export_root = temp.path.join("game-export");
    let files_root = export_root.join("ff1").join("export");
    let master_dir = files_root.join("Data").join("Master");
    let message_dir = files_root.join("Data").join("Message");
    let hall_script_dir = files_root
        .join("Res")
        .join("Map")
        .join("Map_TestHall")
        .join("Map_TestHall");
    let maps_dir = temp
        .path
        .join("knowledge")
        .join("ff1")
        .join("files")
        .join("maps");
    let static_dir = temp.path.join("knowledge").join("ff1").join("static");
    for dir in [
        &master_dir,
        &message_dir,
        &hall_script_dir,
        &maps_dir,
        &static_dir,
    ] {
        fs::create_dir_all(dir).expect("mkdir fixture");
    }
    write_json(
        &files_root.join("manifest.json"),
        &json!({
            "tool": "ffpr-export",
            "toolVersion": "0.0.0-test",
            "command": "export",
            "status": "completed",
            "game": { "id": "ff1" },
            "steamBuildId": "test-build-1",
            "failures": []
        }),
    );
    fs::write(
        master_dir.join("monster.csv"),
        "id,mes_id_name,boss,exp,gil\n",
    )
    .expect("monster.csv");
    fs::write(
        master_dir.join("monster_party.csv"),
        "id,monster1,monster2,monster3,get_ap\n",
    )
    .expect("monster_party.csv");
    fs::write(
        master_dir.join("script.csv"),
        "id,script_name\n4001,sc_npc_test_hall\n4002,sc_npc_test_ambiguous\n4003,sc_npc_test_guard\n",
    )
    .expect("script.csv");
    fs::write(
        message_dir.join("system_zhc.txt"),
        "MSG_SYSTEM_099\t是\nMSG_SYSTEM_100\t否\n",
    )
    .expect("system messages");
    fs::write(
        message_dir.join("story_mes_zhc.txt"),
        "TEST_HALL_ASK\t你是新手吗？\nTEST_HALL_WELCOME\t请进！\nTEST_HALL_KICK\t请出去！\nTEST_HALL_ALREADY\t欢迎再来。\nTEST_GUARD_OPEN\t门已打开。\n",
    )
    .expect("story messages");

    let full_choice = raw_script(
        "sc_npc_test_hall",
        json!([
            { "Label": "Main", "EntryPoint": 0, "Count": 16 },
            { "Label": "HideDoor1", "EntryPoint": 16, "Count": 3 },
            { "Label": "HideDoor2", "EntryPoint": 19, "Count": 3 }
        ]),
        vec![
            instruction("Nop", 1, "Main", &[], &[]),
            instruction(
                "Branch",
                1,
                "",
                &[1, 1, 14],
                &["ScenarioFlag3", "＝", "imm"],
            ),
            instruction("Msg", 1, "", &[], &["TEST_HALL_ASK"]),
            instruction("Select", 1, "", &[0, 0], &[]),
            instruction(
                "Branch",
                1,
                "",
                &[0, 1, 11],
                &["MessageSelection", "＝", "imm"],
            ),
            instruction("Msg", 1, "", &[], &["TEST_HALL_WELCOME"]),
            instruction("SetPuppet", 1, "", &[0, 40, 16], &[]),
            instruction("SetPuppet", 1, "", &[1, 41, 19], &[]),
            instruction("ExecPuppet", 1, "", &[0], &[]),
            instruction("SetFlag", 1, "", &[1], &["ScenarioFlag3"]),
            instruction("Exit", 1, "", &[], &[]),
            instruction("Msg", 1, "", &[], &["TEST_HALL_KICK"]),
            instruction("ChangeMap", 1, "", &[51, 2], &[]),
            instruction("Exit", 1, "", &[], &[]),
            instruction("Msg", 1, "", &[], &["TEST_HALL_ALREADY"]),
            instruction("Exit", 1, "", &[], &[]),
            instruction("Nop", 2, "HideDoor1", &[], &[]),
            instruction("Hide", 2, "", &[], &[]),
            instruction("Exit", 2, "", &[], &[]),
            instruction("Nop", 2, "HideDoor2", &[], &[]),
            instruction("Hide", 2, "", &[], &[]),
            instruction("Exit", 2, "", &[], &[]),
        ],
    );
    let ambiguous = raw_script(
        "sc_npc_test_ambiguous",
        json!([
            { "Label": "Main", "EntryPoint": 0, "Count": 11 },
            { "Label": "HideDoor", "EntryPoint": 11, "Count": 3 }
        ]),
        vec![
            instruction("Nop", 1, "Main", &[], &[]),
            instruction("Select", 1, "", &[0, 0], &[]),
            instruction(
                "Branch",
                1,
                "",
                &[0, 1, 7],
                &["MessageSelection", "＝", "imm"],
            ),
            instruction("SetPuppet", 1, "", &[0, 42, 11], &[]),
            instruction("ExecPuppet", 1, "", &[0], &[]),
            instruction("Exit", 1, "", &[], &[]),
            instruction("Nop", 1, "", &[], &[]),
            instruction("SetPuppet", 1, "", &[0, 42, 11], &[]),
            instruction("ExecPuppet", 1, "", &[0], &[]),
            instruction("Exit", 1, "", &[], &[]),
            instruction("Exit", 1, "", &[], &[]),
            instruction("Nop", 2, "HideDoor", &[], &[]),
            instruction("Hide", 2, "", &[], &[]),
            instruction("Exit", 2, "", &[], &[]),
        ],
    );
    let no_choice = raw_script(
        "sc_npc_test_guard",
        json!([
            { "Label": "Main", "EntryPoint": 0, "Count": 6 },
            { "Label": "HideGate", "EntryPoint": 6, "Count": 3 }
        ]),
        vec![
            instruction("Nop", 1, "Main", &[], &[]),
            instruction("Msg", 1, "", &[], &["TEST_GUARD_OPEN"]),
            instruction("SetPuppet", 1, "", &[0, 45, 6], &[]),
            instruction("ExecPuppet", 1, "", &[0], &[]),
            instruction("SetFlag", 1, "", &[2], &["ScenarioFlag3"]),
            instruction("Exit", 1, "", &[], &[]),
            instruction("Nop", 2, "HideGate", &[], &[]),
            instruction("Hide", 2, "", &[], &[]),
            instruction("Exit", 2, "", &[], &[]),
        ],
    );
    write_json(&hall_script_dir.join("sc_npc_test_hall.json"), &full_choice);
    write_json(
        &hall_script_dir.join("sc_npc_test_ambiguous.json"),
        &ambiguous,
    );
    write_json(&hall_script_dir.join("sc_npc_test_guard.json"), &no_choice);

    write_json(
        &maps_dir.join("50.json"),
        &json!({
            "id": 50,
            "name": "Map_TestHall",
            "title": { "ja": "テスト館", "en": "Test Hall", "zhc": "测试馆" },
            "packageName": "Map_TestHall",
            "assetName": "map_test_hall",
            "titleKey": "TEST_HALL",
            "areaId": 50,
            "saveAvailable": true,
            "width": 8,
            "height": 6,
            "chests": [],
            "exits": [],
            "events": [],
            "jumps": [],
            "npcs": [
                {
                    "cell": [2, 1],
                    "name": "测试接待员",
                    "objectType": 6,
                    "file": "entity_default.json",
                    "entityId": 8,
                    "messageKey": null,
                    "scriptId": 4001,
                    "shopId": null,
                    "acceptActionDirection": 15
                },
                {
                    "cell": [6, 1],
                    "name": "测试模糊员",
                    "objectType": 6,
                    "file": "entity_default.json",
                    "entityId": 9,
                    "messageKey": null,
                    "scriptId": 4002,
                    "shopId": null,
                    "acceptActionDirection": 15
                },
                {
                    "cell": [5, 1],
                    "name": "测试卫兵",
                    "objectType": 6,
                    "file": "entity_default.json",
                    "entityId": 10,
                    "messageKey": null,
                    "scriptId": 4003,
                    "shopId": null,
                    "acceptActionDirection": 15
                }
            ],
            "hiddenItems": [],
            "hiddenItemSkipped": 0,
            "savePoints": [],
            "restorePoints": [],
            "moveAreas": [],
            "collision": [
                {
                    "name": "GroundCollision",
                    "width": 8,
                    "height": 6,
                    "rows": ["11111111", "10000001", "11111001", "10000001", "10000001", "11111111"]
                }
            ],
            "damage": [],
            "hiddenPassages": [],
            "toLayers": [],
            "unresolved": [],
            "solids": [
                { "entityId": 40, "cell": [4, 3], "name": "测试柜台门上", "objectType": 5, "scriptId": 0, "file": "entity_default.json", "layer": "entity_default" },
                { "entityId": 41, "cell": [4, 4], "name": "测试柜台门下", "objectType": 5, "scriptId": 0, "file": "entity_default.json", "layer": "entity_default" },
                { "entityId": 42, "cell": [6, 3], "name": "测试未知门", "objectType": 5, "scriptId": 0, "file": "entity_default.json", "layer": "entity_default" },
                { "entityId": 45, "cell": [5, 3], "name": "测试卫兵门", "objectType": 5, "scriptId": 0, "file": "entity_default.json", "layer": "entity_default" }
            ],
            "doors": [
                {
                    "door": { "entityId": 40, "cell": [4, 3], "name": "测试柜台门上" },
                    "switch": null,
                    "scriptId": 4001,
                    "scriptName": "sc_npc_test_hall",
                    "self": false
                },
                {
                    "door": { "entityId": 41, "cell": [4, 4], "name": "测试柜台门下" },
                    "switch": null,
                    "scriptId": 4001,
                    "scriptName": "sc_npc_test_hall",
                    "self": false
                },
                {
                    "door": { "entityId": 42, "cell": [6, 3], "name": "测试未知门" },
                    "switch": null,
                    "scriptId": 4002,
                    "scriptName": "sc_npc_test_ambiguous",
                    "self": false
                },
                {
                    "door": { "entityId": 45, "cell": [5, 3], "name": "测试卫兵门" },
                    "switch": null,
                    "scriptId": 4003,
                    "scriptName": "sc_npc_test_guard",
                    "self": false
                }
            ]
        }),
    );
    write_json(
        &maps_dir.join("51.json"),
        &json!({
            "id": 51,
            "name": "Map_Outside",
            "title": { "ja": "外", "en": "Outside", "zhc": "外面" },
            "packageName": "Map_Outside",
            "assetName": "map_outside",
            "titleKey": "TEST_OUTSIDE",
            "areaId": 51,
            "saveAvailable": true,
            "width": 4,
            "height": 4,
            "chests": [],
            "exits": [],
            "events": [],
            "jumps": [],
            "npcs": [],
            "hiddenItems": [],
            "hiddenItemSkipped": 0,
            "savePoints": [],
            "restorePoints": [],
            "moveAreas": [],
            "points": [{ "id": 2, "name": "馆外落点", "cell": [1, 1], "layer": 1 }],
            "collision": [
                {
                    "name": "GroundCollision",
                    "width": 4,
                    "height": 4,
                    "rows": ["1111", "1001", "1001", "1111"]
                }
            ],
            "damage": [],
            "hiddenPassages": [],
            "toLayers": [],
            "unresolved": []
        }),
    );
    write_json(
        &temp
            .path
            .join("knowledge")
            .join("ff1")
            .join("files")
            .join("items.json"),
        &json!({ "items": [] }),
    );
    write_json(
        &temp
            .path
            .join("knowledge")
            .join("ff1")
            .join("files")
            .join("summary.json"),
        &json!({ "game": "ff1", "maps": 2 }),
    );
    for name in [
        "encounters",
        "items",
        "magic",
        "maps",
        "monsters",
        "shops",
        "treasures",
    ] {
        write_json(
            &static_dir.join(format!("{name}.json")),
            &json!({ "game": "ff1", "table": name, "rows": [] }),
        );
    }
    let export = export_root.to_string_lossy().into_owned();
    let deps = temp.path.to_string_lossy().into_owned();
    let env = Env::from_pairs([
        ("FFPR_DEPS", deps.as_str()),
        ("FFPR_GAME_EXPORT", export.as_str()),
    ]);
    let data = load_game_data("ff1", &env).expect("npc door fixture data");
    let graph = load_flag_graph("ff1", &env).expect("npc door fixture graph");
    let repository = GameRepository::new(data, Some(env));
    (temp, repository, graph)
}
