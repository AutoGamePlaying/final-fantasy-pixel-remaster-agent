//! Self-written station fixture game (`test/runner/station/fake-game.ts`): data comes from
//! `test/fixtures/runner/station`, never from the real game. The real sim supplies walking,
//! chests, battles and script dialog; this wrapper adds custom dialog/choice screens and
//! delegates ordinary story paging back to it.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use ffpr_data::shared::Env;
use ffpr_data::{Cell, FlagGraph, GameData, load_game_data};
use ffpr_io::sim::events::ConfirmEventTrigger;
use ffpr_io::sim::interactions::{InteractionOptions, interact_at};
use ffpr_io::sim::{
    Facing, GameRepository, GameScene, GameState, GameStateInit, PartyMemberState, PositionState,
    SimGameIO, SimGameIOOptions, create_sim_game_io,
};
use ffpr_io::{Fields, GameIO, GameIoError, Reply};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::character::{TEST_CHARACTER_ID, TEST_CHARACTER_STATS, with_test_character_data};

/// Self-written fixture export, never real game data.
pub fn station_fixture_deps() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("test")
        .join("fixtures")
        .join("runner")
        .join("station")
}

pub fn station_fixture_env() -> Env {
    let root = station_fixture_deps().to_string_lossy().into_owned();
    Env::from_pairs([
        ("FFPR_DEPS", root.as_str()),
        ("FFPR_GAME_EXPORT", root.as_str()),
    ])
}

pub fn fixture_game_data() -> Arc<GameData> {
    load_game_data("ff1", &station_fixture_env()).expect("station fixture game data loads")
}

fn empty_graph() -> FlagGraph {
    FlagGraph {
        nodes: Vec::new(),
        edges: Vec::new(),
        bindings: Vec::new(),
        issues: Vec::new(),
        layer_stats: Vec::new(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogSpec {
    pub speaker: String,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceSpec {
    pub options: Vec<String>,
    pub cursor: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct StationBehaviors {
    pub dialogs: HashMap<String, DialogSpec>,
    pub choices: HashMap<String, ChoiceSpec>,
    pub shops: HashSet<String>,
}

pub fn empty_behaviors() -> StationBehaviors {
    StationBehaviors::default()
}

pub fn cell_key(map_id: i64, cell: Cell) -> String {
    format!("{map_id}:{},{}", cell[0], cell[1])
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChosenOption {
    pub index: i64,
    pub option: String,
}

#[derive(Debug, Clone)]
struct ChoiceRuntime {
    options: Vec<String>,
    cursor: i64,
}

/// Mutable extras observed by tests after a fake game call.
pub struct FakeExtras {
    pub chosen: Option<ChosenOption>,
    pub interactions: i64,
    dialog: Option<DialogSpec>,
    choice: Option<ChoiceRuntime>,
}

pub struct FakeGame {
    pub io: StationFakeIo,
    pub state: GameState,
    pub repository: GameRepository,
    pub data: Arc<GameData>,
    pub behaviors: StationBehaviors,
    pub extras: Arc<Mutex<FakeExtras>>,
}

#[derive(Debug, Clone, Default)]
pub struct FakeGameOptions {
    pub encounter_every_steps: Option<f64>,
    pub seed: Option<f64>,
    /// Script flag graph for story events and `EncountBoss` groups.
    pub graph: Option<FlagGraph>,
}

pub struct FakeGameStart {
    pub map_id: i64,
    pub cell: Cell,
    pub facing: Option<Facing>,
}

fn test_party_member() -> PartyMemberState {
    PartyMemberState {
        character_id: Some(TEST_CHARACTER_ID),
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
        stats: Some(TEST_CHARACTER_STATS),
    }
}

fn cell_in_front(cell: Cell, facing: Facing) -> Cell {
    match facing {
        Facing::Up => [cell[0], cell[1] - 1],
        Facing::Right => [cell[0] + 1, cell[1]],
        Facing::Down => [cell[0], cell[1] + 1],
        Facing::Left => [cell[0] - 1, cell[1]],
    }
}

fn string_array(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn key_name(raw: &str) -> &str {
    raw.split(':').next().unwrap_or(raw)
}

fn reply_map<const N: usize>(entries: [(&str, Value); N]) -> Reply {
    let mut map = Map::with_capacity(N);
    for (key, value) in entries {
        map.insert(key.to_owned(), value);
    }
    map
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Behavior {
    Choice,
    Dialog,
    Shop,
    Chest,
}

pub struct StationFakeIo {
    base: SimGameIO,
    state: GameState,
    repository: GameRepository,
    behaviors: StationBehaviors,
    extras: Arc<Mutex<FakeExtras>>,
}

impl StationFakeIo {
    fn behavior_at(&self, map_id: i64, cell: Cell) -> Option<Behavior> {
        let key = cell_key(map_id, cell);
        if self.behaviors.choices.contains_key(&key) {
            return Some(Behavior::Choice);
        }
        if self.behaviors.dialogs.contains_key(&key) {
            return Some(Behavior::Dialog);
        }
        if self.behaviors.shops.contains(&key) {
            return Some(Behavior::Shop);
        }
        let objects = self.repository.objects_on(map_id, cell, None);
        if !objects.chests.is_empty() {
            return Some(Behavior::Chest);
        }
        if !objects.npcs.is_empty() {
            return Some(if objects.npcs.iter().any(|npc| npc.shop_id.is_some()) {
                Behavior::Shop
            } else {
                Behavior::Dialog
            });
        }
        None
    }

    fn apply_dialog(&self, map_id: i64, front: Cell) {
        let key = cell_key(map_id, front);
        let spec = self
            .behaviors
            .dialogs
            .get(&key)
            .cloned()
            .unwrap_or_else(|| DialogSpec {
                speaker: "测试旅人".to_owned(),
                lines: vec!["测试对话".to_owned()],
            });
        let mut extras = self.extras.lock().unwrap_or_else(PoisonError::into_inner);
        extras.dialog = Some(spec);
        self.state.set_scene(GameScene::Dialog);
    }

    fn apply_choice(&self, map_id: i64, front: Cell) {
        let key = cell_key(map_id, front);
        let spec = self
            .behaviors
            .choices
            .get(&key)
            .cloned()
            .unwrap_or_else(|| ChoiceSpec {
                options: vec!["是".to_owned(), "否".to_owned()],
                cursor: None,
            });
        let mut extras = self.extras.lock().unwrap_or_else(PoisonError::into_inner);
        extras.choice = Some(ChoiceRuntime {
            options: spec.options,
            cursor: spec.cursor.unwrap_or(0),
        });
        self.state.set_scene(GameScene::Choice);
    }

    fn custom_story(&self) -> Option<Reply> {
        let mut extras = self.extras.lock().unwrap_or_else(PoisonError::into_inner);
        let snapshot = self.state.snapshot();
        let map = snapshot.position.map_id;
        let cell = snapshot.position.cell;
        if let Some(choice) = extras.choice.clone() {
            let reply = reply_map([
                ("ok", json!(true)),
                ("error", Value::Null),
                ("stop", json!("choice")),
                ("kind", json!("select")),
                ("options", json!(choice.options)),
                ("pages", json!(0)),
                ("map", json!(map)),
                ("cell", json!(cell)),
            ]);
            return Some(reply);
        }
        if extras.dialog.is_some() {
            extras.dialog = None;
            drop(extras);
            self.state.set_scene(GameScene::Free);
            return Some(reply_map([
                ("ok", json!(true)),
                ("error", Value::Null),
                ("stop", json!("free")),
                ("kind", Value::Null),
                ("options", json!([])),
                ("pages", json!(1)),
                ("map", json!(map)),
                ("cell", json!(cell)),
            ]));
        }
        None
    }

    fn handle_keys(&self, fields: &Fields) -> Reply {
        let keys = string_array(fields.get("keys"));
        for raw in &keys {
            let name = key_name(raw);
            if matches!(name, "Up" | "Down" | "Left" | "Right") {
                let mut extras = self.extras.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(choice) = extras.choice.as_mut() {
                    let size = choice.options.len() as i64;
                    let delta = if name == "Down" {
                        1
                    } else if name == "Up" {
                        -1
                    } else {
                        0
                    };
                    choice.cursor = (choice.cursor + delta).min(size - 1).max(0);
                } else {
                    drop(extras);
                    if let Some(facing) = Facing::parse(name) {
                        self.state.set_facing(facing);
                    }
                }
                continue;
            }
            if name != "Enter" && name != "TextEnter" {
                continue;
            }
            let mut extras = self.extras.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(choice) = extras.choice.take() {
                let index = choice.cursor;
                let option = choice
                    .options
                    .get(index as usize)
                    .cloned()
                    .unwrap_or_else(|| index.to_string());
                extras.chosen = Some(ChosenOption { index, option });
                drop(extras);
                self.state.set_scene(GameScene::Free);
                continue;
            }
            if extras.dialog.is_some() {
                extras.dialog = None;
                drop(extras);
                self.state.set_scene(GameScene::Free);
                continue;
            }
            drop(extras);
            let snapshot = self.state.snapshot();
            let front = cell_in_front(snapshot.position.cell, snapshot.position.facing);
            let Some(behavior) = self.behavior_at(snapshot.position.map_id, front) else {
                continue;
            };
            match behavior {
                Behavior::Chest => {
                    let graph = empty_graph();
                    let _ = interact_at(
                        &self.state,
                        &self.repository,
                        &graph,
                        &ConfirmEventTrigger {
                            map_id: snapshot.position.map_id,
                            cell: snapshot.position.cell,
                            facing: snapshot.position.facing,
                        },
                        InteractionOptions::default(),
                    );
                    let mut extras = self.extras.lock().unwrap_or_else(PoisonError::into_inner);
                    extras.interactions += 1;
                }
                Behavior::Dialog => self.apply_dialog(snapshot.position.map_id, front),
                Behavior::Choice => self.apply_choice(snapshot.position.map_id, front),
                Behavior::Shop => self.state.set_scene(GameScene::Shop),
            }
        }
        reply_map([
            ("ok", json!(true)),
            ("sent", json!(keys.len())),
            ("via", json!("game")),
            ("error", Value::Null),
        ])
    }
}

#[async_trait]
impl GameIO for StationFakeIo {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let fields = fields.unwrap_or_default();
        if op == "story"
            && let Some(reply) = self.custom_story()
        {
            return Ok(reply);
        }
        if op == "leave" {
            {
                let mut extras = self.extras.lock().unwrap_or_else(PoisonError::into_inner);
                extras.dialog = None;
                extras.choice = None;
            }
            self.state.set_scene(GameScene::Free);
            return self
                .base
                .send(op, Some(fields), wait_ms, cancellation)
                .await;
        }
        if op != "keys" {
            return self
                .base
                .send(op, Some(fields), wait_ms, cancellation)
                .await;
        }
        if self.state.snapshot().scene == GameScene::Battle {
            return self
                .base
                .send(op, Some(fields), wait_ms, cancellation)
                .await;
        }
        Ok(self.handle_keys(&fields))
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let mut reply = self.base.query(query, fields, cancellation).await?;
        if query != "sample" {
            return Ok(reply);
        }
        let extras = self.extras.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(Value::Object(sample)) = reply.get_mut("sample") else {
            return Ok(reply);
        };
        if let Some(dialog) = &extras.dialog {
            sample.insert(
                "dialog".to_owned(),
                json!({
                    "open": true,
                    "playing": true,
                    "speaker": dialog.speaker,
                    "lines": dialog.lines,
                }),
            );
            sample.insert("choice".to_owned(), Value::Null);
            sample.insert(
                "scene".to_owned(),
                json!({ "name": "Field", "state": "Event" }),
            );
        } else if let Some(choice) = &extras.choice {
            let options = choice.options.clone();
            sample.insert(
                "dialog".to_owned(),
                json!({
                    "open": true,
                    "playing": false,
                    "speaker": Value::Null,
                    "lines": ["测试问题"],
                }),
            );
            sample.insert(
                "choice".to_owned(),
                json!({
                    "select": {
                        "open": true,
                        "options": options,
                        "labels": options,
                        "cursor": choice.cursor,
                    },
                    "multiple": Value::Null,
                }),
            );
            sample.insert(
                "scene".to_owned(),
                json!({ "name": "Field", "state": "Event" }),
            );
        }
        Ok(reply)
    }

    async fn run_ps(
        &self,
        script: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        self.base.run_ps(script, cancellation).await
    }

    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        self.base.sleep(ms, cancellation).await
    }

    fn now(&self) -> f64 {
        self.base.now()
    }
}

pub fn create_fake_game(
    start: FakeGameStart,
    behaviors: StationBehaviors,
    options: FakeGameOptions,
) -> Result<FakeGame, String> {
    let data = Arc::new(with_test_character_data(&fixture_game_data()));
    let repository = GameRepository::new(Arc::clone(&data), Some(station_fixture_env()));
    let mut init = GameStateInit::new(PositionState {
        map_id: start.map_id,
        cell: start.cell,
        layer: Some(1),
        facing: start.facing.unwrap_or(Facing::Right),
    });
    init.party = Some(vec![test_party_member()]);
    init.money = Some(100);
    let state = GameState::new(init).map_err(|error| error.to_string())?;
    let base = create_sim_game_io(
        state.clone(),
        repository.clone(),
        SimGameIOOptions {
            milliseconds_per_cell: Some(100.0),
            encounter_every_steps: options.encounter_every_steps,
            seed: options.seed,
            graph: options.graph,
            layers: None,
            signal: None,
        },
    )?;
    let extras = Arc::new(Mutex::new(FakeExtras {
        chosen: None,
        interactions: 0,
        dialog: None,
        choice: None,
    }));
    let io = StationFakeIo {
        base,
        state: state.clone(),
        repository: repository.clone(),
        behaviors: behaviors.clone(),
        extras: Arc::clone(&extras),
    };
    Ok(FakeGame {
        io,
        state,
        repository,
        data,
        behaviors,
        extras,
    })
}
