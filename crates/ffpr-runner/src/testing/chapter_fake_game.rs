//! Self-written chapter fixture game (`test/runner/chapter/fake-game.ts`): data comes from
//! `test/fixtures/runner/chapter`, never from the real game. The flag graph gives one replayable
//! confirm-triggered boss on map 10 and the wrapped IO lets a test decide how many boss battles
//! the party loses. Losing is simulated by zeroing HP just before the fake game's direct win, so
//! `judge` sees a wipe without the fake game needing a full damage model. Each won battle raises
//! the level by one, standing in for the experience table the fake game does not model.

use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use ffpr_data::shared::Env;
use ffpr_data::{
    BoundObjectKind, Cell, EffectOccurrence, EventEffect, EventFlagWrite, EventNode, FlagGraph,
    GameData, ScriptEffect, ScriptEffectPayload, ScriptOperands, StateKind, ValueOperand, always,
    load_game_data,
};
use ffpr_io::sim::events::ConfirmEventTrigger;
use ffpr_io::sim::interactions::{InteractionOptions, interact_at};
use ffpr_io::sim::{
    Facing, GameRepository, GameScene, GameState, GameStateInit, PartyMemberPatch,
    PartyMemberState, PositionState, SimGameIO, SimGameIOOptions, create_sim_game_io,
};
use ffpr_io::{Fields, GameIO, GameIoError, Reply};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::character::{TEST_CHARACTER_ID, TEST_CHARACTER_STATS, with_test_character_data};

pub const CHAPTER_FIXTURE_DEPS: &str = "test/fixtures/runner/chapter";
const BOSS_GROUP: i64 = 900;
const BOSS_EVENT_ID: &str = "ff1:10:ev_boss:6";
const RESTORE_EVENT_ID: &str = "ff1:10:ev_restore:7";

pub fn chapter_fixture_deps() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join(CHAPTER_FIXTURE_DEPS)
}

pub fn chapter_fixture_env() -> Env {
    let root = chapter_fixture_deps().to_string_lossy().into_owned();
    Env::from_pairs([
        ("FFPR_DEPS", root.as_str()),
        ("FFPR_GAME_EXPORT", root.as_str()),
    ])
}

pub fn fixture_game_data() -> Arc<GameData> {
    load_game_data("ff1", &chapter_fixture_env()).expect("chapter fixture game data loads")
}

fn boss_node() -> EventNode {
    let always_path = always();
    EventNode {
        id: BOSS_EVENT_ID.to_owned(),
        map_id: 10,
        map_name: "Map_ChapterCamp".to_owned(),
        object_kind: BoundObjectKind::Event,
        object_name: "测试营地首领".to_owned(),
        cell: Some([2, 1]),
        entity_id: Some(6),
        script_id: 78,
        script_name: "ev_boss".to_owned(),
        script_location: "fixture/ev_boss".to_owned(),
        layer: Some("ev_boss".to_owned()),
        availability: always(),
        effects: vec![
            EventEffect {
                script_name: "ev_boss".to_owned(),
                script_location: "fixture/ev_boss".to_owned(),
                instruction_index: 0,
                path: always_path.clone(),
                after_battle: false,
                effect: ScriptEffect {
                    instruction_index: 0,
                    entry_point: 0,
                    segment: "main".to_owned(),
                    path: always(),
                    occurrence: EffectOccurrence::Unconditional,
                    payload: ScriptEffectPayload::Battle {
                        group: Some(BOSS_GROUP),
                        boss: true,
                        continuation: None,
                    },
                },
            },
            EventEffect {
                script_name: "ev_boss".to_owned(),
                script_location: "fixture/ev_boss".to_owned(),
                instruction_index: 1,
                path: always_path.clone(),
                after_battle: true,
                effect: ScriptEffect {
                    instruction_index: 1,
                    entry_point: 0,
                    segment: "main".to_owned(),
                    path: always(),
                    occurrence: EffectOccurrence::Unconditional,
                    payload: ScriptEffectPayload::FlagWrite {
                        flag: ValueOperand::State {
                            state_kind: StateKind::Flag,
                            name: "ScenarioFlag1".to_owned(),
                            index: 1,
                        },
                        value: true,
                    },
                },
            },
        ],
        writes: vec![EventFlagWrite {
            flag: "ScenarioFlag1".to_owned(),
            index: 1,
            value: true,
            path: always_path,
            after_battle: true,
            script_name: "ev_boss".to_owned(),
        }],
        reads: Vec::new(),
    }
}

fn restore_effect(operation: &str, instruction_index: usize) -> EventEffect {
    EventEffect {
        script_name: "ev_restore".to_owned(),
        script_location: "fixture/ev_restore".to_owned(),
        instruction_index,
        path: always(),
        after_battle: false,
        effect: ScriptEffect {
            instruction_index,
            entry_point: 0,
            segment: "main".to_owned(),
            path: always(),
            occurrence: EffectOccurrence::Unconditional,
            payload: ScriptEffectPayload::StateChange {
                operation: operation.to_owned(),
                operands: ScriptOperands::default(),
                puppet: None,
            },
        },
    }
}

fn restore_node() -> EventNode {
    EventNode {
        id: RESTORE_EVENT_ID.to_owned(),
        map_id: 10,
        map_name: "Map_ChapterCamp".to_owned(),
        object_kind: BoundObjectKind::Event,
        object_name: "测试回复点事件".to_owned(),
        cell: Some([3, 3]),
        entity_id: Some(7),
        script_id: 79,
        script_name: "ev_restore".to_owned(),
        script_location: "fixture/ev_restore".to_owned(),
        layer: None,
        availability: always(),
        effects: vec![
            restore_effect("RecoveryHP", 0),
            restore_effect("RecoveryMP", 1),
        ],
        writes: Vec::new(),
        reads: Vec::new(),
    }
}

pub fn chapter_graph() -> FlagGraph {
    FlagGraph {
        nodes: vec![boss_node(), restore_node()],
        edges: Vec::new(),
        bindings: Vec::new(),
        issues: Vec::new(),
        layer_stats: Vec::new(),
    }
}

/// Make the scripted boss a fresh node id so a retry is a real second battle, exactly like
/// walking back to a replayable event trigger.
pub fn retry_boss(graph: &mut FlagGraph) {
    for node in &mut graph.nodes {
        if node.id == BOSS_EVENT_ID {
            node.id = format!("{BOSS_EVENT_ID}:retry");
        }
    }
}

pub struct ChapterGame {
    pub io: ChapterFakeIo,
    pub state: GameState,
    pub data: Arc<GameData>,
    pub graph: Arc<Mutex<FlagGraph>>,
    /// Battle attempts that will be forced to a loss, from now on.
    pub fail_next_battles: Arc<AtomicI64>,
    /// Raise every member's level after a won battle (the fake game has no exp table).
    pub level_up_after_battle: bool,
}

pub struct ChapterStart {
    pub map_id: i64,
    pub cell: Cell,
    pub facing: Option<Facing>,
}

#[derive(Default)]
pub struct ChapterGameOptions {
    pub start: Option<ChapterStart>,
    pub encounter_every_steps: Option<f64>,
    pub fail_next_battles: Option<i64>,
    pub level_up_after_battle: Option<bool>,
    pub seed: Option<f64>,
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

fn keys_of(fields: &Fields) -> Vec<String> {
    fields
        .get("keys")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|key| key.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn battle_won(state: &GameState, before: GameScene, reply: &Reply) -> bool {
    before == GameScene::Battle
        && state.snapshot().scene == GameScene::Free
        && reply.get("ok") == Some(&Value::Bool(true))
}

fn front_cell(cell: Cell, facing: Facing) -> Cell {
    match facing {
        Facing::Up => [cell[0], cell[1] - 1],
        Facing::Right => [cell[0] + 1, cell[1]],
        Facing::Down => [cell[0], cell[1] + 1],
        Facing::Left => [cell[0] - 1, cell[1]],
    }
}

fn reply_map<const N: usize>(entries: [(&str, Value); N]) -> Reply {
    let mut map = Map::with_capacity(N);
    for (key, value) in entries {
        map.insert(key.to_owned(), value);
    }
    map
}

pub struct ChapterFakeIo {
    base: tokio::sync::Mutex<SimGameIO>,
    state: GameState,
    repository: GameRepository,
    graph: Arc<Mutex<FlagGraph>>,
    fail_next_battles: Arc<AtomicI64>,
    level_up_after_battle: bool,
    encounter_every_steps: Option<f64>,
    seed: f64,
}

#[async_trait]
impl GameIO for ChapterFakeIo {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let fields = fields.unwrap_or_default();
        let before_snapshot = self.state.snapshot();
        let before = before_snapshot.scene;
        let mut forced_loss = false;
        let names: Vec<String> = keys_of(&fields)
            .into_iter()
            .map(|key| key.split(':').next().unwrap_or(&key).to_owned())
            .collect();
        let directions: Vec<String> = names
            .iter()
            .filter(|name| matches!(name.as_str(), "Up" | "Down" | "Left" | "Right"))
            .cloned()
            .collect();
        if before == GameScene::Free && directions.len() == names.len() && !directions.is_empty() {
            for direction in &directions {
                if let Some(facing) = Facing::parse(direction) {
                    self.state.set_facing(facing);
                }
            }
            return Ok(reply_map([
                ("ok", json!(true)),
                ("sent", json!(names.len())),
                ("via", json!("game")),
                ("error", Value::Null),
            ]));
        }
        let confirm = op == "keys"
            && names
                .iter()
                .any(|name| name == "Enter" || name == "TextEnter");
        if before == GameScene::Free && confirm {
            let front = front_cell(
                before_snapshot.position.cell,
                before_snapshot.position.facing,
            );
            let objects = self.repository.objects_on(
                before_snapshot.position.map_id,
                front,
                Some(&self.state),
            );
            if !objects.chests.is_empty() {
                let graph = self
                    .graph
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                let _ = interact_at(
                    &self.state,
                    &self.repository,
                    &graph,
                    &ConfirmEventTrigger {
                        map_id: before_snapshot.position.map_id,
                        cell: before_snapshot.position.cell,
                        facing: before_snapshot.position.facing,
                    },
                    InteractionOptions::default(),
                );
                return Ok(reply_map([
                    ("ok", json!(true)),
                    ("sent", json!(1)),
                    ("via", json!("game")),
                    ("error", Value::Null),
                ]));
            }
        }
        if before == GameScene::Battle
            && confirm
            && self.fail_next_battles.load(Ordering::SeqCst) > 0
        {
            forced_loss = true;
            self.fail_next_battles.fetch_sub(1, Ordering::SeqCst);
            let party = self.state.snapshot().party;
            for member in party {
                let _ = self.state.update_party_member(
                    member.name.as_str(),
                    PartyMemberPatch {
                        hp: Some(0),
                        ..Default::default()
                    },
                );
            }
        }
        let reply = self
            .base
            .lock()
            .await
            .send(op, Some(fields), wait_ms, cancellation)
            .await?;
        if forced_loss && self.state.snapshot().scene == GameScene::Free {
            let graph_snapshot = {
                let mut graph = self.graph.lock().unwrap_or_else(PoisonError::into_inner);
                retry_boss(&mut graph);
                graph.clone()
            };
            let rebuilt = create_sim_game_io(
                self.state.clone(),
                self.repository.clone(),
                SimGameIOOptions {
                    milliseconds_per_cell: Some(5.0),
                    encounter_every_steps: self.encounter_every_steps,
                    seed: Some(self.seed),
                    graph: Some(graph_snapshot),
                    layers: None,
                    signal: None,
                },
            )
            .map_err(GameIoError::new)?;
            *self.base.lock().await = rebuilt;
        }
        if self.level_up_after_battle && battle_won(&self.state, before, &reply) {
            let party = self.state.snapshot().party;
            for member in party {
                let _ = self.state.update_party_member(
                    member.name.as_str(),
                    PartyMemberPatch {
                        level: Some(member.level + 1),
                        ..Default::default()
                    },
                );
            }
        }
        Ok(reply)
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if query != "scenarioflags" {
            return self
                .base
                .lock()
                .await
                .query(query, fields, cancellation)
                .await;
        }
        let entries = self.state.snapshot().flags;
        let mut flags = Map::new();
        for flag in &entries {
            flags.insert(format!("{}[{}]", flag.kind, flag.index), json!(flag.value));
        }
        let total = entries.len();
        Ok(reply_map([
            ("ok", json!(true)),
            (
                "scenarioflags",
                Value::Object(Map::from_iter([
                    ("ready".to_owned(), json!(true)),
                    ("flags".to_owned(), Value::Object(flags)),
                    ("total".to_owned(), json!(total)),
                ])),
            ),
        ]))
    }

    async fn run_ps(
        &self,
        script: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        self.base.lock().await.run_ps(script, cancellation).await
    }

    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        self.base.lock().await.sleep(ms, cancellation).await
    }

    fn now(&self) -> f64 {
        self.state.snapshot().clock_ms as f64
    }
}

pub fn create_chapter_game(options: ChapterGameOptions) -> Result<ChapterGame, String> {
    let data = Arc::new(with_test_character_data(&fixture_game_data()));
    let repository = GameRepository::new(Arc::clone(&data), Some(chapter_fixture_env()));
    let start = options.start.unwrap_or(ChapterStart {
        map_id: 10,
        cell: [1, 3],
        facing: Some(Facing::Right),
    });
    let mut init = GameStateInit::new(PositionState {
        map_id: start.map_id,
        cell: start.cell,
        layer: Some(1),
        facing: start.facing.unwrap_or(Facing::Right),
    });
    init.party = Some(vec![test_party_member()]);
    init.money = Some(100);
    let state = GameState::new(init).map_err(|error| error.to_string())?;
    let graph = Arc::new(Mutex::new(chapter_graph()));
    let graph_snapshot = graph.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let seed = options.seed.unwrap_or(1.0);
    let base = create_sim_game_io(
        state.clone(),
        repository.clone(),
        SimGameIOOptions {
            milliseconds_per_cell: Some(5.0),
            encounter_every_steps: options.encounter_every_steps,
            seed: Some(seed),
            graph: Some(graph_snapshot),
            layers: None,
            signal: None,
        },
    )?;
    let fail_next_battles = Arc::new(AtomicI64::new(options.fail_next_battles.unwrap_or(0)));
    let level_up_after_battle = options.level_up_after_battle.unwrap_or(true);
    let io = ChapterFakeIo {
        base: tokio::sync::Mutex::new(base),
        state: state.clone(),
        repository,
        graph: Arc::clone(&graph),
        fail_next_battles: Arc::clone(&fail_next_battles),
        level_up_after_battle,
        encounter_every_steps: options.encounter_every_steps,
        seed,
    };
    Ok(ChapterGame {
        io,
        state,
        data,
        graph,
        fail_next_battles,
        level_up_after_battle,
    })
}
