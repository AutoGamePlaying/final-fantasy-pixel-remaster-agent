//! A save/load world with a party and a movable field cell, for the save/restore point tests.
//! The save list, overwrite confirmation and slot checking come from the existing
//! [`FakeSaveWorld`]; this wrapper only adds the sample party and a `wait` reply.
//!
//! Corresponds to TypeScript `test/fixtures/skills/recovery/fake-point-world.ts`.

use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use ffpr_data::query::{BuildIndexesExtras, ExportInput, StaticTables, build_indexes};
use ffpr_data::{Cell, GameData, GameDataSummary, parse_game_map_file};
use ffpr_io::types::{Fields, GameIO, GameIoError, Reply};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::menu_io::reply_object;
use super::save_world::{FakeSaveWorld, FakeSaveWorldOptions};

/// Self-made map carrying one stepped and one confirmed restore point for recovery tests.
pub const POINT_MAP: i64 = 502;
/// Cell of the stepped restore point on [`POINT_MAP`].
pub const POINT_STEP_CELL: Cell = [3, 1];
/// Cell of the confirmed restore point on [`POINT_MAP`].
pub const POINT_CONFIRM_CELL: Cell = [4, 1];

/// One party member in the fake point world.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakePointMember {
    pub name: String,
    pub hp: i64,
    pub max_hp: i64,
    pub mp: i64,
    pub max_mp: i64,
    pub status: Vec<String>,
}

impl FakePointMember {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            hp: 100,
            max_hp: 100,
            mp: 20,
            max_mp: 20,
            status: Vec::new(),
        }
    }

    pub fn with_vitals(
        name: impl Into<String>,
        hp: i64,
        max_hp: i64,
        mp: i64,
        max_mp: i64,
    ) -> Self {
        Self {
            name: name.into(),
            hp,
            max_hp,
            mp,
            max_mp,
            status: Vec::new(),
        }
    }
}

/// Options for [`FakePointWorld`].
#[derive(Debug, Clone, Default)]
pub struct FakePointOptions {
    pub save: FakeSaveWorldOptions,
    pub map_id: Option<i64>,
    pub cell: Option<Cell>,
    pub party: Option<Vec<FakePointMember>>,
}

struct PointWorldState {
    map_id: i64,
    cell: Cell,
    party: Vec<FakePointMember>,
}

/// Save world wrapper with a movable field cell and party, mirroring `FakePointWorld`.
pub struct FakePointWorld {
    base: FakeSaveWorld,
    state: Mutex<PointWorldState>,
}

impl FakePointWorld {
    pub fn new(options: FakePointOptions) -> Self {
        let map_id = options.map_id.unwrap_or(5);
        let cell = options.cell.unwrap_or([1, 1]);
        let party = options
            .party
            .unwrap_or_else(|| vec![FakePointMember::new("角色甲")]);
        Self {
            base: FakeSaveWorld::new(options.save),
            state: Mutex::new(PointWorldState {
                map_id,
                cell,
                party,
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, PointWorldState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn map_id(&self) -> i64 {
        self.state().map_id
    }

    pub fn cell(&self) -> Cell {
        self.state().cell
    }

    pub fn set_cell(&self, cell: Cell) {
        self.state().cell = cell;
    }

    pub fn party(&self) -> Vec<FakePointMember> {
        self.state().party.clone()
    }

    pub fn set_party(&self, party: Vec<FakePointMember>) {
        self.state().party = party;
    }

    pub fn saves(&self) -> i64 {
        self.base.saves()
    }

    fn sample(&self) -> Value {
        let state = self.state();
        let party: Vec<Value> = state
            .party
            .iter()
            .map(|member| {
                json!({
                    "name": member.name,
                    "hp": member.hp,
                    "maxHp": member.max_hp,
                    "mp": member.mp,
                    "maxMp": member.max_mp,
                    "status": member.status,
                    "abilities": [],
                })
            })
            .collect();
        json!({
            "sample": {
                "user": { "gil": 5000 },
                "field": { "moveState": "Walk", "cell": state.cell },
                "party": party,
            }
        })
    }
}

#[async_trait]
impl GameIO for FakePointWorld {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        match op {
            "wait" => Ok(reply_object(json!({ "ok": true, "error": null }))),
            "pos" => {
                let saves = self.base.saves();
                let state = self.state();
                let pos = json!({
                    "state": "Player",
                    "map": state.map_id,
                    "cell": state.cell,
                    "saves": saves,
                    "moving": false,
                    "dialog": false,
                    "battle": false,
                });
                Ok(reply_object(json!({ "pos": pos })))
            }
            _ => self.base.send(op, fields, wait_ms, cancellation).await,
        }
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        if query == "sample" {
            let sample = self.sample();
            return match sample {
                Value::Object(mut map) => Ok(match map.remove("sample") {
                    Some(value) => {
                        let mut reply = Fields::new();
                        reply.insert("sample".to_owned(), value);
                        reply
                    }
                    None => Fields::new(),
                }),
                _ => Ok(Fields::new()),
            };
        }
        self.base.query(query, fields, cancellation).await
    }

    async fn run_ps(
        &self,
        script: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        self.base.run_ps(script, cancellation).await
    }

    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        self.base.sleep(ms, cancellation).await
    }

    fn now(&self) -> f64 {
        self.base.now()
    }
}

fn grind_map(id: i64, fields: Value) -> ffpr_data::GameMapFile {
    let mut base = json!({
        "id": id,
        "name": format!("GrindMap_{id}"),
        "title": null,
        "packageName": format!("grind_{id}"),
        "assetName": format!("grind_{id}"),
        "titleKey": null,
        "areaId": 7,
        "saveAvailable": null,
        "width": null,
        "height": null,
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
        "collision": [],
        "damage": [],
        "hiddenPassages": [],
        "toLayers": [],
        "unresolved": [],
    });
    if let (Some(target), Some(extra)) = (base.as_object_mut(), fields.as_object()) {
        for (key, value) in extra {
            target.insert(key.clone(), value.clone());
        }
    }
    parse_game_map_file(&base).unwrap_or_else(|| panic!("测试地图 {id} 解析失败"))
}

/// Self-made game data for the recovery tests: three maps including the restore point map.
pub fn grind_game_data() -> GameData {
    let point_event =
        |name: &str, cell: Cell, object_type: i64, script_id: i64, solid: Option<bool>| {
            json!({
                "file": "ev_point.json",
                "name": name,
                "cell": cell,
                "rect": { "x1": cell[0], "y1": cell[1], "x2": cell[0], "y2": cell[1] },
                "scriptId": script_id,
                "objectType": object_type,
                "entityId": script_id,
                "solid": solid,
                "encounterGroupId": null,
                "monsterIds": null,
                "layer": null,
                "condition": null,
                "inline": false,
            })
        };
    let maps = vec![
        grind_map(500, json!({})),
        grind_map(501, json!({})),
        grind_map(
            POINT_MAP,
            json!({
                "restorePoints": [
                    { "cell": POINT_STEP_CELL, "name": "踩上回复点", "objectType": 2 },
                    { "cell": POINT_CONFIRM_CELL, "name": "调查回复点", "objectType": 5 },
                ],
                "events": [
                    point_event("踩上回复点", POINT_STEP_CELL, 2, 9001, None),
                    point_event("调查回复点", POINT_CONFIRM_CELL, 5, 9002, Some(true)),
                ],
            }),
        ),
    ];
    let count = maps.len() as i64;
    build_indexes(
        "grind-fixture",
        ExportInput {
            maps,
            items: Vec::new(),
            characters: None,
            summary: GameDataSummary {
                game: "grind-fixture".to_owned(),
                maps: count,
            },
        },
        StaticTables::default(),
        BuildIndexesExtras::default(),
    )
}
