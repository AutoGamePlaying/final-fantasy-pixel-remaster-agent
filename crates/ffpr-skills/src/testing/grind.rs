//! A scripted GameIO for the grind tests. It answers only the reads the loop makes: position,
//! sample, bestiary achievements, blue magic, encounters and the dismount key. Walking, travel
//! and battle are injected through GrindContext, so this fake never pretends to execute them.
//!
//! Corresponds to TypeScript `test/fixtures/skills/grind/fake-grind.ts`.

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use ffpr_data::Cell;
use ffpr_io::{Fields, GameIO, GameIoError, Reply};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::menu_io::reply_object;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeGrindMember {
    pub name: String,
    pub level: i64,
    pub hp: i64,
    pub max_hp: i64,
    pub mp: i64,
    pub max_mp: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeGrindVehicle {
    pub id: Option<i64>,
    pub encounter: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeGrindMonster {
    pub name: String,
    pub book: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeGrindParty {
    pub id: Option<i64>,
    pub rate: i64,
    pub not_escape: bool,
    pub monsters: Vec<FakeGrindMonster>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeGrindRegion {
    pub grid: Option<i64>,
    pub start: Option<Cell>,
    pub end: Option<Cell>,
    pub current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeGrindEncounter {
    pub enabled: Option<bool>,
    pub vehicle: Option<FakeGrindVehicle>,
    pub parties: Option<Vec<FakeGrindParty>>,
    pub region: Option<FakeGrindRegion>,
}

impl Default for FakeGrindEncounter {
    fn default() -> Self {
        Self {
            enabled: Some(true),
            vehicle: None,
            parties: Some(vec![FakeGrindParty {
                id: Some(1),
                rate: 100,
                not_escape: false,
                monsters: vec![
                    FakeGrindMonster {
                        name: "测试史莱姆".to_owned(),
                        book: Some(101),
                    },
                    FakeGrindMonster {
                        name: "测试哥布林".to_owned(),
                        book: Some(102),
                    },
                ],
            }]),
            region: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeGrindBlueMagic {
    pub id: Option<i64>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeGrindBlueMagicAll {
    pub id: Option<i64>,
    pub name: Option<String>,
    pub learned_by: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct FakeGrindOptions {
    pub map_id: Option<i64>,
    pub cell: Option<Cell>,
    pub ride: Option<String>,
    pub gil: Option<i64>,
    pub party: Option<Vec<FakeGrindMember>>,
    pub bestiary: Option<Vec<i64>>,
    pub blue_magic: Option<Vec<FakeGrindBlueMagic>>,
    pub blue_magic_all: Option<Vec<FakeGrindBlueMagicAll>>,
    pub encounters: Option<FakeGrindEncounter>,
    /// Make the encounters query fail, as an unreadable table.
    pub unreadable_encounters: bool,
    /// Return a null bestiary section, as a failed book read.
    pub unreadable_bestiary: bool,
    /// Return a null learned list, as an unreadable blue-magic read.
    pub unreadable_blue_magic: bool,
}

/// Mutable simulated state backing [`FakeGrindWorld`].
pub struct FakeGrindWorldState {
    pub map_id: i64,
    pub cell: Cell,
    pub ride: String,
    pub gil: i64,
    pub party: Vec<FakeGrindMember>,
    pub bestiary: HashSet<i64>,
    pub blue_magic: Vec<FakeGrindBlueMagic>,
    pub blue_magic_all: Vec<FakeGrindBlueMagicAll>,
    pub encounters: FakeGrindEncounter,
    pub unreadable_encounters: bool,
    pub unreadable_bestiary: bool,
    pub unreadable_blue_magic: bool,
    pub keys_sent: Vec<Vec<String>>,
    clock: f64,
}

/// Scripted grind test double mirroring TypeScript `FakeGrindWorld`.
pub struct FakeGrindWorld {
    state: Mutex<FakeGrindWorldState>,
}

impl Default for FakeGrindWorld {
    fn default() -> Self {
        Self::new(FakeGrindOptions::default())
    }
}

impl FakeGrindWorld {
    pub fn new(options: FakeGrindOptions) -> Self {
        let map_id = options.map_id.unwrap_or(500);
        let cell = options.cell.unwrap_or([1, 1]);
        let ride = options.ride.unwrap_or_else(|| "Walk".to_owned());
        let gil = options.gil.unwrap_or(100);
        let party = options.party.unwrap_or_else(|| {
            vec![FakeGrindMember {
                name: "角色甲".to_owned(),
                level: 10,
                hp: 100,
                max_hp: 100,
                mp: 20,
                max_mp: 20,
            }]
        });
        let bestiary = options.bestiary.unwrap_or_default().into_iter().collect();
        let blue_magic = options.blue_magic.unwrap_or_default();
        let blue_magic_all = options.blue_magic_all.unwrap_or_default();
        let encounters = options.encounters.unwrap_or_default();
        Self {
            state: Mutex::new(FakeGrindWorldState {
                map_id,
                cell,
                ride,
                gil,
                party,
                bestiary,
                blue_magic,
                blue_magic_all,
                encounters,
                unreadable_encounters: options.unreadable_encounters,
                unreadable_bestiary: options.unreadable_bestiary,
                unreadable_blue_magic: options.unreadable_blue_magic,
                keys_sent: Vec::new(),
                clock: 0.0,
            }),
        }
    }

    pub fn state(&self) -> MutexGuard<'_, FakeGrindWorldState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn edit(&self, update: impl FnOnce(&mut FakeGrindWorldState)) {
        let mut guard = self.state();
        update(&mut guard);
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

    pub fn ride(&self) -> String {
        self.state().ride.clone()
    }

    pub fn gil(&self) -> i64 {
        self.state().gil
    }

    pub fn party(&self) -> Vec<FakeGrindMember> {
        self.state().party.clone()
    }

    pub fn keys_sent(&self) -> Vec<Vec<String>> {
        self.state().keys_sent.clone()
    }

    pub fn advance_clock(&self, ms: f64) {
        self.state().clock += ms;
    }

    /// The one battle this fake can model: gil and the given book go up.
    pub fn win_battle(&self, book: Option<i64>) {
        self.win_battle_with_gil(book, 10);
    }

    /// Like [`Self::win_battle`] with an explicit gil reward (default 10 in TypeScript).
    pub fn win_battle_with_gil(&self, book: Option<i64>, gil: i64) {
        let mut state = self.state();
        state.gil += gil;
        if let Some(book) = book {
            state.bestiary.insert(book);
        }
    }

    fn sample(&self, state: &FakeGrindWorldState) -> Value {
        let party: Vec<Value> = state
            .party
            .iter()
            .map(|member| {
                json!({
                    "name": member.name,
                    "lv": member.level,
                    "hp": member.hp,
                    "maxHp": member.max_hp,
                    "mp": member.mp,
                    "maxMp": member.max_mp,
                    "status": [],
                    "abilities": [],
                })
            })
            .collect();
        json!({
            "sample": {
                "user": { "gil": state.gil },
                "field": { "moveState": state.ride, "cell": state.cell },
                "party": party,
            }
        })
    }

    fn encounters_reply(&self, state: &FakeGrindWorldState) -> Value {
        let parties: Vec<Value> = state
            .encounters
            .parties
            .as_ref()
            .map(|parties| {
                parties
                    .iter()
                    .map(|party| {
                        let monsters: Vec<Value> = party
                            .monsters
                            .iter()
                            .map(|monster| json!({ "name": monster.name, "book": monster.book }))
                            .collect();
                        json!({
                            "id": party.id,
                            "rate": party.rate,
                            "notEscape": party.not_escape,
                            "monsters": monsters,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let region = state
            .encounters
            .region
            .as_ref()
            .map_or(Value::Null, |region| {
                json!({
                    "grid": region.grid,
                    "start": region.start,
                    "end": region.end,
                    "current": region.current,
                    "parties": [],
                })
            });
        let vehicle = state.encounters.vehicle.as_ref().map_or(
            Value::Null,
            |vehicle| json!({ "id": vehicle.id, "encounter": vehicle.encounter }),
        );
        json!({
            "encounters": {
                "monsterSet": 1,
                "parties": parties,
                "region": region,
                "regions": [],
                "enabled": state.encounters.enabled.unwrap_or(true),
                "vehicle": vehicle,
                "map": null,
            }
        })
    }

    fn achievements_reply(&self, state: &FakeGrindWorldState) -> Value {
        let bestiary = if state.unreadable_bestiary {
            Value::Null
        } else {
            let entries: Vec<Value> = [101, 102, 103]
                .iter()
                .map(|book| {
                    json!({
                        "number": book,
                        "name": format!("测试图鉴 {book}"),
                        "registered": state.bestiary.contains(book),
                        "areas": [],
                    })
                })
                .collect();
            json!({ "entries": entries, "areas": {} })
        };
        json!({
            "achievements": {
                "defs": [],
                "account": null,
                "save": null,
                "bestiary": bestiary,
            }
        })
    }

    fn bluemagic_reply(&self, state: &FakeGrindWorldState) -> Value {
        let learned = if state.unreadable_blue_magic {
            Value::Null
        } else {
            Value::Array(
                state
                    .blue_magic
                    .iter()
                    .map(|row| json!({ "id": row.id, "name": row.name }))
                    .collect(),
            )
        };
        let all: Vec<Value> = state
            .blue_magic_all
            .iter()
            .map(|row| {
                json!({
                    "id": row.id,
                    "name": row.name,
                    "learnedBy": row.learned_by,
                })
            })
            .collect();
        json!({ "bluemagic": { "learned": learned, "all": all } })
    }
}

#[async_trait]
impl GameIO for FakeGrindWorld {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        _wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        match op {
            "pos" => {
                let state = self.state();
                Ok(reply_object(json!({
                    "pos": {
                        "map": state.map_id,
                        "cell": state.cell,
                        "state": "Player",
                        "moving": false,
                        "dialog": false,
                        "battle": false,
                        "saves": 0,
                    }
                })))
            }
            "keys" => {
                let keys: Vec<String> = fields
                    .as_ref()
                    .and_then(|fields| fields.get("keys"))
                    .and_then(Value::as_array)
                    .map(|raw| {
                        raw.iter()
                            .filter_map(Value::as_str)
                            .map(ToOwned::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let mut state = self.state();
                state.keys_sent.push(keys.clone());
                if keys.iter().any(|key| key == "Backspace") && state.ride == "Chocobo" {
                    state.ride = "Walk".to_owned();
                }
                Ok(reply_object(json!({
                    "ok": true,
                    "sent": keys.len(),
                    "via": "game",
                    "error": null,
                })))
            }
            "wait" => Ok(reply_object(json!({ "ok": true, "error": null }))),
            "leave" => Ok(reply_object(json!({
                "ok": true,
                "presses": 1,
                "pos": { "state": "Player" },
            }))),
            _ => Err(GameIoError::new(format!("假刷怪世界没有 op「{op}」"))),
        }
    }

    async fn query(
        &self,
        query: &str,
        _fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        let state = self.state();
        match query {
            "sample" => Ok(reply_object(self.sample(&state))),
            "encounters" => {
                if state.unreadable_encounters {
                    return Err(GameIoError::new("测试:读不到遇敌表"));
                }
                Ok(reply_object(self.encounters_reply(&state)))
            }
            "achievements" => Ok(reply_object(self.achievements_reply(&state))),
            "bluemagic" => Ok(reply_object(self.bluemagic_reply(&state))),
            "items" => Ok(reply_object(json!({
                "items": { "normal": [], "important": [] }
            }))),
            _ => Err(GameIoError::new(format!("假刷怪世界没有 query「{query}」"))),
        }
    }

    async fn run_ps(
        &self,
        _script: &str,
        _cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        Err(GameIoError::new("假刷怪世界离线不可用"))
    }

    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        self.state().clock += ms as f64;
        Ok(())
    }

    fn now(&self) -> f64 {
        self.state().clock
    }
}
