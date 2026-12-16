//! The offline fake game's `GameIO` (`docs/migration-plan.md` §2 principle 1, §4 and §6 M4;
//! `docs/rust-plan.md` §2 R2).
//!
//! Corresponds to TypeScript `src/io/sim/game-io.ts`. Field ops and vehicles come from
//! field.rs/vehicles.rs; this file only dispatches the new query, battle and field-menu ops to
//! queries.rs, battle.rs and menus.rs. An op or query this fake does not know throws a Chinese
//! error instead of returning an empty success, so a chapter run stops at the first unsupported
//! call. `sleep`/`now` use the state's fake clock; `runPs` is never available offline.

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use ffpr_data::shared::{format_js_number, js_round};
use ffpr_data::{CellTuple, FlagGraph};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::types::{Fields, GameIO, GameIoError, Reply};

use super::battle::{SimBattle, SimBattleOptions};
use super::effects::EventLayers;
use super::field::{
    FieldOptions, cells_reply, collision_reply, entities_reply, keys_reply as field_keys_reply,
    leave_reply, position_body, position_reply, wait_reply, walk_reply, walkpath_reply,
};
use super::menus::{SimMenus, text_input_reply};
use super::queries::{
    achievements_reply, bestiary_reply, blue_magic_reply, config_reply, encounters_reply,
    gameover_reply, items_reply, monsters_reply, sample_reply, scenario_flags_reply,
    treasure_flags_reply,
};
use super::repository::GameRepository;
use super::shop::SimShop;
use super::state::GameState;
use super::story::{SimStory, SimStoryOptions, StoryOpenShop};
use super::types::GameScene;
use super::vehicles::vehicles_reply;

/// Options accepted by [`create_sim_game_io`], mirroring `SimGameIOOptions` in `game-io.ts`.
#[derive(Default)]
pub struct SimGameIOOptions {
    /// Fake-clock milliseconds one walked cell takes; the old live walks averaged about 200.
    pub milliseconds_per_cell: Option<f64>,
    /// Walked cells between normal battles; 0 disables them (the default is the map's band).
    pub encounter_every_steps: Option<f64>,
    /// Seed for the encounter choice; the same seed and inputs always roll the same battle.
    pub seed: Option<f64>,
    /// The flag graph from data/script. Without it no story event fires and a scripted battle
    /// stops with a Chinese error, because guessing the story is worse than not playing it.
    pub graph: Option<FlagGraph>,
    /// Shared event-layer recorder; one story run should pass the same one to logs and events.
    pub layers: Option<EventLayers>,
    pub signal: Option<CancellationToken>,
}

const DEFAULT_MILLISECONDS_PER_CELL: f64 = 200.0;

/// The assembled offline fake game implementing [`GameIO`].
pub struct SimGameIO {
    state: GameState,
    repository: GameRepository,
    battle: SimBattle,
    menus: SimMenus,
    shop: SimShop,
    story: Option<SimStory>,
    walking_options: Arc<FieldOptions>,
    graph: Option<FlagGraph>,
    signal: Option<CancellationToken>,
    /// Strong owner of the story slot used by `shop.on_close`; the callback itself only holds a
    /// `Weak` so dropping `SimGameIO` releases the story, shop, and game data together.
    _story_slot: Arc<OnceLock<SimStory>>,
}

/// Builds the offline fake game's `GameIO`, mirroring `createSimGameIO`.
pub fn create_sim_game_io(
    state: GameState,
    repository: GameRepository,
    options: SimGameIOOptions,
) -> Result<SimGameIO, String> {
    // Master names and the script index are read once, before the first operation; a fixture
    // without game files simply cannot name conditions or run timer scripts.
    let milliseconds = match options.milliseconds_per_cell {
        None => DEFAULT_MILLISECONDS_PER_CELL,
        Some(value) => {
            if !value.is_finite() || value < 0.0 {
                return Err(format!(
                    "假游戏的每格毫秒数不对：{}",
                    format_js_number(value)
                ));
            }
            value.trunc()
        }
    };
    let milliseconds_per_cell = milliseconds as i64;
    let battle = SimBattle::new(
        state.clone(),
        repository.clone(),
        SimBattleOptions {
            encounter_every_steps: options.encounter_every_steps,
            seed: options.seed,
            graph: options.graph.clone(),
        },
    )
    .map_err(|error| error.to_string())?;
    let menus = SimMenus::new(state.clone(), repository.clone());
    // 12-16: each fake-game pre-run leaked roughly 850 MB. This closure used to hold a strong
    // `Arc<OnceLock<SimStory>>` while `SimStory::open_shop` held a strong `SimShop`, forming a
    // cycle that survived `SimGameIO` being dropped. Hold only a `Weak` here and let `SimGameIO`
    // own the strong slot; the shop still calls `story.after_shop()` while the IO is alive.
    let story_slot: Arc<OnceLock<SimStory>> = Arc::new(OnceLock::new());
    let slot_for_shop = Arc::downgrade(&story_slot);
    let shop = SimShop::with_fallible_on_close(state.clone(), repository.clone(), move || {
        let Some(slot) = slot_for_shop.upgrade() else {
            return Ok(());
        };
        let Some(story) = slot.get() else {
            return Ok(());
        };
        story.after_shop()
    });
    let story = if let Some(graph) = options.graph.clone() {
        let shop_for_story = shop.clone();
        let open_shop: StoryOpenShop = Arc::new(move |shop_id| {
            shop_for_story
                .open(shop_id)
                .map_err(|error| error.to_string())
        });
        let story = SimStory::new(
            state.clone(),
            repository.clone(),
            battle.clone(),
            SimStoryOptions {
                graph,
                layers: options.layers.clone(),
                signal: options.signal.clone(),
                seed: options.seed,
                open_shop: Some(open_shop),
            },
        )?;
        let _ = story_slot.set(story.clone());
        Some(story)
    } else {
        None
    };
    let battle_for_step = battle.clone();
    let story_for_step = story.clone();
    let story_for_event_exit = story.clone();
    let story_for_map_enter = story.clone();
    let story_for_confirm = story.clone();
    let story_for_choice = story.clone();
    let story_for_clock = story.clone();
    let walking_options = FieldOptions {
        milliseconds_per_cell,
        after_step: Some(Arc::new(move || {
            battle_for_step.step(1).map_err(|error| error.to_string())
        })),
        on_step: Some(Arc::new(
            move |_map_id: i64, _cell: CellTuple| match &story_for_step {
                Some(story) => story.step(),
                None => Ok(None),
            },
        )),
        on_event_exit: Some(Arc::new(
            move |map_id: i64, cell: CellTuple| match &story_for_event_exit {
                Some(story) => story.event_exit(map_id, cell),
                None => Ok(None),
            },
        )),
        on_map_enter: Some(Arc::new(
            move |_map_id: i64, _cell: CellTuple| match &story_for_map_enter {
                Some(story) => story.map_enter(),
                None => Ok(None),
            },
        )),
        on_confirm: Some(Arc::new(move || match &story_for_confirm {
            Some(story) => story.confirm(),
            None => Ok(false),
        })),
        on_choice_direction: Some(Arc::new(move |key: &str| match &story_for_choice {
            Some(story) => story.choice_key(key),
            None => Ok(()),
        })),
        on_clock_expired: Some(Arc::new(move |scripts: &[String]| match &story_for_clock {
            Some(story) => story.on_clock_expired(scripts),
            None => Ok(()),
        })),
        graph: options.graph.clone(),
    };
    Ok(SimGameIO {
        state,
        repository,
        battle,
        menus,
        shop,
        story,
        walking_options: Arc::new(walking_options),
        graph: options.graph,
        signal: options.signal,
        _story_slot: story_slot,
    })
}

impl SimGameIO {
    async fn prepare(&self, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        if cancellation.is_cancelled()
            || self
                .signal
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
        {
            return Err(GameIoError::new("操作已取消"));
        }
        self.repository
            .prepare(Some(cancellation))
            .await
            .map_err(|error| GameIoError::new(error.to_string()))?;
        if self
            .signal
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return Err(GameIoError::new("操作已取消"));
        }
        Ok(())
    }

    fn send_op(&self, op: &str, fields: Fields) -> Result<Reply, String> {
        match op {
            "pos" => Ok(position_reply(&self.state, &self.repository)),
            "collision" => Ok(collision_reply(&self.state, &self.repository)),
            "entities" => Ok(entities_reply(&self.state, &self.repository)),
            "cells" => cells_reply(&self.state, &self.repository, &fields)
                .map_err(|error| error.to_string()),
            "walkpath" => self.walk_op(|| {
                walkpath_reply(
                    &self.state,
                    &self.repository,
                    &fields,
                    &self.walking_options,
                )
            }),
            "walk" => self.walk_op(|| {
                walk_reply(
                    &self.state,
                    &self.repository,
                    &fields,
                    &self.walking_options,
                )
            }),
            "wait" => Ok(wait_reply(&self.state, &self.repository)),
            "keys" => self.keys_op(&fields),
            "battle" => self.battle_op(&fields),
            "hold" | "stop" => Ok(make_object([("ok", json!(true)), ("error", Value::Null)])),
            "status" => Ok(make_object([
                ("ok", json!(true)),
                ("focused", json!(true)),
                ("locked", json!(false)),
                ("foreground", json!("假游戏")),
                ("gameButtons", json!(true)),
                ("error", Value::Null),
            ])),
            "leave" => {
                let closed = match self.shop.leave_reply().map_err(|error| error.to_string())? {
                    Some(reply) => Some(reply),
                    None => self.menus.leave_reply(),
                };
                match closed {
                    None => Ok(leave_reply(&self.state, &self.repository)),
                    Some(mut reply) => {
                        reply.insert(
                            "pos".to_owned(),
                            Value::Object(position_body(&self.state.snapshot(), &self.repository)),
                        );
                        Ok(reply)
                    }
                }
            }
            "story" => self.story_op(),
            _ => Err(format!("假游戏还不支持 op {op}")),
        }
    }

    fn query_op(&self, query: &str) -> Result<Reply, String> {
        match query {
            "vehicles" => {
                let list = vehicles_reply(&self.state, &self.repository);
                let list = serde_json::to_value(&list).map_err(|error| error.to_string())?;
                Ok(make_object([
                    ("ok", json!(true)),
                    (
                        "vehicles",
                        Value::Object(make_object([("ready", json!(true)), ("list", list)])),
                    ),
                ]))
            }
            "sample" => sample_reply(
                &self.state,
                &self.repository,
                Some(&self.battle),
                self.story.as_ref(),
            ),
            "items" => Ok(items_reply(&self.state, &self.repository)),
            "encounters" => Ok(encounters_reply(&self.state, &self.repository)),
            "bestiary" => Ok(bestiary_reply(&self.repository)),
            "achievements" => Ok(achievements_reply(
                &self.state,
                &self.repository,
                Some(&self.battle),
            )),
            "treasureflags" => Ok(treasure_flags_reply(&self.state, &self.repository)),
            "scenarioflags" => Ok(scenario_flags_reply(&self.state, self.graph.as_ref())),
            "bluemagic" => Ok(blue_magic_reply(&self.state, &self.repository)),
            "monsters" => Ok(monsters_reply(&self.repository)),
            "config" => Ok(config_reply(&self.state)),
            "gameover" => Ok(gameover_reply(&self.state)),
            "battlemenu" => Ok(self.battle.menu_reply()),
            "menu" => self.menus.menu_reply().map_err(|error| error.to_string()),
            "shop" => self.shop.reply().map_err(|error| error.to_string()),
            "saveui" => Ok(self.menus.save_ui_reply()),
            "textinput" => Ok(text_input_reply(&self.state.snapshot())),
            _ => Err(format!("假游戏还不支持查询 {query}")),
        }
    }

    fn story_op(&self) -> Result<Reply, String> {
        let snapshot = self.state.snapshot();
        if snapshot.dialog.is_none() {
            return Ok(make_object([
                ("ok", json!(true)),
                ("pages", json!(0)),
                ("stop", json!("free")),
                ("error", Value::Null),
            ]));
        }
        let Some(story) = &self.story else {
            self.state.close_dialog_page();
            let stop = if self.state.snapshot().scene == GameScene::Free {
                "free"
            } else {
                "dialog"
            };
            return Ok(make_object([
                ("ok", json!(true)),
                ("pages", json!(1)),
                ("stop", json!(stop)),
                ("error", Value::Null),
            ]));
        };
        let stop = story.page_story()?;
        Ok(make_object([
            ("ok", json!(true)),
            ("pages", json!(1)),
            ("stop", json!(stop)),
            ("error", Value::Null),
        ]))
    }

    fn walk_op(
        &self,
        walk: impl FnOnce() -> Result<Reply, super::field::SimFieldError>,
    ) -> Result<Reply, String> {
        if self.state.snapshot().scene == GameScene::Battle {
            return Err("假游戏在战斗中不能走路".to_owned());
        }
        walk().map_err(|error| error.to_string())
    }

    fn keys_op(&self, fields: &Fields) -> Result<Reply, String> {
        let active = self.battle.active();
        if let Some(active) = active {
            let reply = self
                .battle
                .keys_reply(fields)
                .map_err(|error| error.to_string())?;
            if let Some(event_id) = active.event_id.as_deref()
                && self.battle.active().is_none()
            {
                let Some(story) = &self.story else {
                    return Err("假游戏缺少旗标图，不能跑战后接续".to_owned());
                };
                story.after_battle(event_id)?;
            }
            return Ok(reply);
        }
        let keys = key_specs(fields.get("keys"))?;
        if let Some(shop_reply) = self
            .shop
            .keys_reply(&keys)
            .map_err(|error| error.to_string())?
        {
            return Ok(shop_reply);
        }
        if let Some(menu_reply) = self
            .menus
            .keys_reply(&keys)
            .map_err(|error| error.to_string())?
        {
            return Ok(menu_reply);
        }
        let mut reply =
            field_keys_reply(&self.state, &self.repository, fields, &self.walking_options)
                .map_err(|error| error.to_string())?;
        reply.insert("sent".to_owned(), json!(keys.len()));
        Ok(reply)
    }

    fn battle_op(&self, fields: &Fields) -> Result<Reply, String> {
        let event_id = self.battle.active().and_then(|active| active.event_id);
        let mut reply = self
            .battle
            .battle_reply(fields)
            .map_err(|error| error.to_string())?;
        if let Some(event_id) = event_id
            && self.battle.active().is_none()
        {
            let Some(story) = &self.story else {
                return Err("假游戏缺少旗标图，不能跑战后接续".to_owned());
            };
            story.after_battle(&event_id)?;
            reply.insert(
                "pos".to_owned(),
                Value::Object(position_body(&self.state.snapshot(), &self.repository)),
            );
        }
        Ok(reply)
    }
}

#[async_trait]
impl GameIO for SimGameIO {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        _wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        self.prepare(cancellation).await?;
        let fields = fields.unwrap_or_default();
        self.send_op(op, fields).map_err(GameIoError::new)
    }

    async fn query(
        &self,
        query: &str,
        _fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        self.prepare(cancellation).await?;
        self.query_op(query).map_err(GameIoError::new)
    }

    async fn run_ps(
        &self,
        _script: &str,
        _cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        Err(GameIoError::new("假游戏离线不可用：runPs 不能执行"))
    }

    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        self.prepare(cancellation).await?;
        if cancellation.is_cancelled()
            || self
                .signal
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
        {
            return Err(GameIoError::new("操作已取消"));
        }
        let rounded = js_round(ms as f64);
        if rounded < 0.0 || rounded.fract() != 0.0 {
            return Err(GameIoError::new(format!(
                "假游戏的 sleep 毫秒数不对：{}",
                format_js_number(ms as f64)
            )));
        }
        let expired = self
            .state
            .advance_clock(rounded as i64)
            .map_err(|error| GameIoError::new(error.to_string()))?;
        if let Some(story) = &self.story {
            story.on_clock_expired(&expired).map_err(GameIoError::new)?;
        }
        Ok(())
    }

    fn now(&self) -> f64 {
        self.state.snapshot().clock_ms as f64
    }
}

fn key_specs(value: Option<&Value>) -> Result<Vec<String>, String> {
    let Some(Value::Array(items)) = value else {
        return Err("假游戏的 keys.keys 不是按键名数组".to_owned());
    };
    let mut keys = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let Some(text) = item.as_str() else {
            return Err(format!("假游戏的 keys.keys[{index}] 不是按键名"));
        };
        keys.push(text.to_owned());
    }
    Ok(keys)
}

fn make_object<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    let mut map = Map::with_capacity(N);
    for (key, value) in entries {
        map.insert(key.to_owned(), value);
    }
    map
}

#[cfg(test)]
mod tests {
    #![allow(clippy::bool_assert_comparison)]
    use ffpr_data::FlagGraph;
    use indexmap::IndexMap;
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use crate::replies::{
        parse_cells, parse_collision, parse_entities, parse_hold, parse_keys, parse_leave,
        parse_pos, parse_sample, parse_status, parse_stop, parse_vehicles, parse_walk_result,
    };
    use crate::types::{Fields, GameIO};

    use super::super::battle::{SimBattle, SimBattleOptions};
    use super::super::repository::GameRepository;
    use super::super::state::{GameState, PartyMemberPatch};
    use super::super::story::{SimStory, SimStoryOptions};
    use super::super::testing::{
        FieldStateOptions, events_fixture_repository, fixture_env, jumps_fixture_repository,
        repository_and_data, state_at, test_party, with_layer_change, with_wall, without_landing,
    };
    use super::super::types::{
        Facing, FlagEntry, GameScene, GameStateInit, ItemStack, PartyMemberState, PositionState,
        VehicleKind, VehicleState,
    };
    use super::{SimGameIO, SimGameIOOptions, create_sim_game_io};

    fn fields(value: Value) -> Option<Fields> {
        Some(value.as_object().cloned().unwrap_or_default())
    }

    async fn send(io: &SimGameIO, op: &str, value: Value) -> Result<Value, String> {
        io.send(op, fields(value), None, &CancellationToken::new())
            .await
            .map(Value::Object)
            .map_err(|error| error.to_string())
    }

    async fn send_ok(io: &SimGameIO, op: &str, value: Value) -> Value {
        send(io, op, value).await.expect("send should succeed")
    }

    async fn query_ok(io: &SimGameIO, query: &str) -> Value {
        Value::Object(
            io.query(query, None, &CancellationToken::new())
                .await
                .expect("query should succeed"),
        )
    }

    fn io_for(
        state: GameState,
        repository: GameRepository,
        options: SimGameIOOptions,
    ) -> SimGameIO {
        create_sim_game_io(state, repository, options).expect("sim io")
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

    fn party_hp(hp: i64, mp: i64) -> Vec<PartyMemberState> {
        let mut member = test_party().into_iter().next().expect("test hero");
        member.hp = hp;
        member.mp = mp;
        vec![member]
    }

    #[tokio::test]
    async fn every_field_reply_narrows_through_io_replies() {
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let io = io_for(
            state,
            repository,
            SimGameIOOptions {
                milliseconds_per_cell: Some(250.0),
                ..SimGameIOOptions::default()
            },
        );
        parse_pos(&send_ok(&io, "pos", json!({})).await).expect("pos");
        parse_collision(&send_ok(&io, "collision", json!({})).await).expect("collision");
        parse_entities(&send_ok(&io, "entities", json!({ "kind": "All", "max": 400 })).await)
            .expect("entities");
        parse_cells(&send_ok(&io, "cells", json!({ "r": 2 })).await).expect("cells");
        parse_walk_result(&send_ok(&io, "walkpath", json!({ "path": [[1, 1]] })).await)
            .expect("walkpath");
        parse_walk_result(&send_ok(&io, "walk", json!({ "to": [1, 1], "timeout": 1000 })).await)
            .expect("walk");
        parse_walk_result(&send_ok(&io, "wait", json!({ "timeout": 1000 })).await).expect("wait");
        parse_keys(&send_ok(&io, "keys", json!({ "keys": ["Enter"], "gap": 120 })).await)
            .expect("keys");
        parse_hold(
            &send_ok(
                &io,
                "hold",
                json!({ "key": "Right", "down": true, "ms": 100 }),
            )
            .await,
        )
        .expect("hold");
        parse_stop(&send_ok(&io, "stop", json!({})).await).expect("stop");
        parse_status(&send_ok(&io, "status", json!({})).await).expect("status");
        parse_leave(&send_ok(&io, "leave", json!({})).await).expect("leave");
        parse_sample(&query_ok(&io, "sample").await).expect("sample");
        parse_vehicles(&query_ok(&io, "vehicles").await).expect("vehicles");
    }

    #[tokio::test]
    async fn world_cells_report_the_maps_raw_attribute_codes_not_per_ride_codes() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            1,
            [2, 2],
            FieldStateOptions {
                layer: None,
                ..FieldStateOptions::default()
            },
        );
        let io = io_for(state, repository, SimGameIOOptions::default());
        let cells = parse_cells(&send_ok(&io, "cells", json!({ "r": 1, "at": [1, 1] })).await)
            .expect("cells");
        assert_eq!(
            cells.attr,
            vec![
                vec![Some(16), Some(19), Some(3)],
                vec![Some(19), Some(3), Some(3)],
                vec![Some(3), Some(3), Some(3)],
            ]
        );
    }

    #[tokio::test]
    async fn sample_reports_position_scene_and_party_while_other_sections_stay_unread() {
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let io = io_for(state, repository, SimGameIOOptions::default());
        let sample = parse_sample(&query_ok(&io, "sample").await).expect("sample");
        assert_eq!(sample.user.and_then(|user| user.map_id), Some(5));
        assert_eq!(
            sample.scene.and_then(|scene| scene.state).as_deref(),
            Some("Player")
        );
        let field = sample.field.expect("field");
        assert_eq!(field.cell, Some([1, 1]));
        assert_eq!(field.move_state.as_deref(), Some("Walk"));
        assert_eq!(sample.party[0].name.as_deref(), Some("测试勇者"));
        assert!(sample.dialog.is_none());
        assert!(sample.choice.is_none());
        assert!(sample.battle.is_none());
        assert!(sample.timer.is_none());
        assert!(sample.gameover.is_none());
    }

    #[tokio::test]
    async fn walkpath_walks_cell_by_cell_and_advances_the_fake_clock() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            5,
            [1, 1],
            FieldStateOptions {
                clock_ms: 100,
                ..FieldStateOptions::default()
            },
        );
        let io = io_for(
            state.clone(),
            repository,
            SimGameIOOptions {
                milliseconds_per_cell: Some(200.0),
                ..SimGameIOOptions::default()
            },
        );
        let walked = parse_walk_result(
            &send_ok(&io, "walkpath", json!({ "path": [[1, 1], [2, 1], [3, 1]] })).await,
        )
        .expect("walkpath");
        assert_eq!(walked.ok, true);
        assert_eq!(walked.reason.as_deref(), Some("arrived"));
        assert_eq!(walked.index, Some(2));
        assert_eq!(walked.steps, Some(2));
        assert_eq!(walked.pos.as_ref().and_then(|pos| pos.cell), Some([3, 1]));
        assert_eq!(state.snapshot().clock_ms, 500);
        assert_eq!(state.snapshot().position.cell, [3, 1]);
        assert_eq!(
            parse_walk_result(&send_ok(&io, "wait", json!({ "timeout": 0 })).await)
                .expect("wait")
                .ok,
            true
        );
    }

    #[tokio::test]
    async fn walk_plans_a_short_route_through_the_repository_and_moves_there() {
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let io = io_for(state.clone(), repository, SimGameIOOptions::default());
        let walked = parse_walk_result(
            &send_ok(&io, "walk", json!({ "to": [3, 1], "timeout": 1000 })).await,
        )
        .expect("walk");
        assert_eq!(walked.ok, true);
        assert_eq!(walked.reason.as_deref(), Some("arrived"));
        assert_eq!(state.snapshot().position.cell, [3, 1]);
    }

    #[tokio::test]
    async fn a_wall_stops_the_walk_before_the_cell_and_reports_blocked() {
        let (_, data) = repository_and_data();
        let repository = GameRepository::new(with_wall(&data, 5, [3, 1]), Some(fixture_env()));
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let io = io_for(state.clone(), repository, SimGameIOOptions::default());
        let walked = parse_walk_result(
            &send_ok(
                &io,
                "walkpath",
                json!({ "path": [[1, 1], [2, 1], [3, 1], [4, 1]] }),
            )
            .await,
        )
        .expect("walkpath");
        assert_eq!(walked.ok, false);
        assert_eq!(walked.reason.as_deref(), Some("blocked"));
        assert_eq!(walked.index, Some(1));
        assert_eq!(walked.steps, Some(1));
        assert_eq!(walked.next, Some([3, 1]));
        assert_eq!(walked.pos.as_ref().and_then(|pos| pos.cell), Some([2, 1]));
        assert_eq!(state.snapshot().position.cell, [2, 1]);
        assert_eq!(state.snapshot().clock_ms, 200);
    }

    #[tokio::test]
    async fn stepping_on_a_to_layer_cell_changes_the_partys_floor() {
        let (_, data) = repository_and_data();
        let repository =
            GameRepository::new(with_layer_change(&data, 5, [3, 1], 0), Some(fixture_env()));
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let io = io_for(state.clone(), repository, SimGameIOOptions::default());
        let walked = parse_walk_result(
            &send_ok(&io, "walkpath", json!({ "path": [[1, 1], [2, 1], [3, 1]] })).await,
        )
        .expect("walkpath");
        assert_eq!(walked.ok, true);
        assert_eq!(walked.reason.as_deref(), Some("arrived"));
        assert_eq!(
            state.snapshot().position,
            PositionState {
                map_id: 5,
                cell: [3, 1],
                layer: Some(0),
                facing: Facing::Right,
            }
        );
        let collision =
            parse_collision(&send_ok(&io, "collision", json!({})).await).expect("collision");
        assert_eq!(collision.search_layer, Some(0));
    }

    #[tokio::test]
    async fn a_single_ground_collision_map_reports_search_layer_one_like_the_real_bridge() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            5,
            [1, 1],
            FieldStateOptions {
                layer: Some(0),
                ..FieldStateOptions::default()
            },
        );
        let io = io_for(state, repository, SimGameIOOptions::default());
        let collision =
            parse_collision(&send_ok(&io, "collision", json!({})).await).expect("collision");
        assert_eq!(collision.search_layer, Some(1));
    }

    #[tokio::test]
    async fn stepping_on_an_exit_changes_the_map_through_the_repository_landing() {
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let io = io_for(state.clone(), repository, SimGameIOOptions::default());
        let walked = parse_walk_result(
            &send_ok(
                &io,
                "walkpath",
                json!({ "path": [[1, 1], [2, 1], [3, 1], [4, 1], [5, 1]] }),
            )
            .await,
        )
        .expect("walkpath");
        assert_eq!(walked.ok, false);
        assert_eq!(walked.reason.as_deref(), Some("map_changed"));
        assert_eq!(walked.steps, Some(4));
        let pos = walked.pos.expect("pos");
        assert_eq!(pos.cell, Some([2, 2]));
        assert_eq!(pos.map, Some(3));
        assert_eq!(
            state.snapshot().position,
            PositionState {
                map_id: 3,
                cell: [2, 2],
                layer: Some(1),
                facing: Facing::Right,
            }
        );
    }

    #[tokio::test]
    async fn an_unknown_exit_landing_stops_at_the_exit_instead_of_guessing() {
        let (_, data) = repository_and_data();
        let repository = GameRepository::new(without_landing(&data, 3), Some(fixture_env()));
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let io = io_for(state.clone(), repository, SimGameIOOptions::default());
        let walked = parse_walk_result(
            &send_ok(
                &io,
                "walkpath",
                json!({ "path": [[1, 1], [2, 1], [3, 1], [4, 1], [5, 1]] }),
            )
            .await,
        )
        .expect("walkpath");
        assert_eq!(walked.ok, false);
        assert_eq!(walked.reason.as_deref(), Some("exit_landing_unknown"));
        assert!(walked.error.as_deref().unwrap_or("").contains("落点未知"));
        let pos = walked.pos.expect("pos");
        assert_eq!(pos.map, Some(5));
        assert_eq!(pos.cell, Some([5, 1]));
        assert_eq!(state.snapshot().position.map_id, 5);
    }

    #[tokio::test]
    async fn boarding_and_sailing_a_ship_keep_it_under_the_party_but_enter_on_deck_is_unknown() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            6,
            [1, 1],
            FieldStateOptions {
                layer: Some(0),
                vehicle: Some(VehicleState {
                    kind: VehicleKind::Ship,
                    map_id: 6,
                    cell: [1, 1],
                    riding: false,
                    enabled: None,
                    transportation_id: None,
                }),
                ..FieldStateOptions::default()
            },
        );
        let io = io_for(state.clone(), repository, SimGameIOOptions::default());
        assert_eq!(
            parse_keys(&send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await)
                .expect("keys")
                .ok,
            true
        );
        assert_eq!(
            state.snapshot().vehicle.as_ref().map(|v| v.riding),
            Some(true)
        );
        assert_eq!(
            parse_keys(&send_ok(&io, "keys", json!({ "keys": ["Right:90"] })).await)
                .expect("keys")
                .ok,
            true
        );
        assert_eq!(state.snapshot().position.cell, [2, 1]);
        assert_eq!(
            state.snapshot().vehicle.as_ref().map(|v| v.cell),
            Some([2, 1])
        );
        assert_eq!(
            parse_keys(&send_ok(&io, "keys", json!({ "keys": ["Right:90"] })).await)
                .expect("keys")
                .ok,
            true
        );
        assert_eq!(state.snapshot().position.cell, [3, 1]);
        let error = send(&io, "keys", json!({ "keys": ["Enter"] }))
            .await
            .expect_err("enter on deck unsupported");
        assert!(error.contains("不知道真游戏在船上按确认"), "{error}");
        let snapshot = state.snapshot();
        assert_eq!(snapshot.position.cell, [3, 1]);
        assert_eq!(snapshot.vehicle.as_ref().map(|v| v.riding), Some(true));
        assert_eq!(snapshot.vehicle.as_ref().map(|v| v.cell), Some([3, 1]));
        let vehicles = parse_vehicles(&query_ok(&io, "vehicles").await).expect("vehicles");
        assert_eq!(vehicles.ready, true);
        let vehicle = &vehicles.list[0];
        assert_eq!(vehicle.type_name.as_deref(), Some("Ship"));
        assert_eq!(vehicle.cell, Some([3, 1]));
        assert_eq!(vehicle.riding, Some(true));
    }

    #[tokio::test]
    async fn stepping_from_a_ship_onto_land_leaves_the_ship_and_walks_ashore() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            6,
            [3, 1],
            FieldStateOptions {
                layer: Some(0),
                vehicle: Some(VehicleState {
                    kind: VehicleKind::Ship,
                    map_id: 6,
                    cell: [3, 1],
                    riding: true,
                    enabled: None,
                    transportation_id: None,
                }),
                ..FieldStateOptions::default()
            },
        );
        let io = io_for(state.clone(), repository, SimGameIOOptions::default());
        assert_eq!(
            parse_keys(&send_ok(&io, "keys", json!({ "keys": ["Right:90"] })).await)
                .expect("keys")
                .ok,
            true
        );
        let snapshot = state.snapshot();
        assert_eq!(snapshot.position.cell, [4, 1]);
        assert_eq!(snapshot.vehicle.as_ref().map(|v| v.riding), Some(false));
        assert_eq!(snapshot.vehicle.as_ref().map(|v| v.cell), Some([3, 1]));
    }

    #[tokio::test]
    async fn a_kind_event_exit_is_not_listed_as_a_gotomap_entrance() {
        let (repository, _) = repository_and_data();
        let state = state_at(12, [2, 2], FieldStateOptions::default());
        let io = io_for(state, repository, SimGameIOOptions::default());
        let entities = parse_entities(
            &send_ok(&io, "entities", json!({ "kind": "GotoMap", "max": 400 })).await,
        )
        .expect("entities");
        for entity in entities
            .entities
            .iter()
            .filter(|entity| entity.kind.as_deref() == Some("GotoMap"))
        {
            assert_ne!(
                entity
                    .cell
                    .map(|cell| format!("{},{}", cell[0], cell[1]))
                    .as_deref(),
                Some("4,1")
            );
        }
    }

    #[tokio::test]
    async fn a_field_confirm_does_not_dismount_a_riding_chocobo_while_a_battle_is_open() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            5,
            [1, 1],
            FieldStateOptions {
                vehicle: Some(VehicleState {
                    kind: VehicleKind::Chocobo,
                    map_id: 5,
                    cell: [1, 1],
                    riding: true,
                    enabled: None,
                    transportation_id: None,
                }),
                ..FieldStateOptions::default()
            },
        );
        state.set_scene(GameScene::Battle);
        let io = io_for(state.clone(), repository, SimGameIOOptions::default());
        assert_eq!(
            parse_keys(&send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await)
                .expect("keys")
                .ok,
            true
        );
        let snapshot = state.snapshot();
        assert_eq!(snapshot.vehicle.as_ref().map(|v| v.riding), Some(true));
        assert_eq!(snapshot.position.cell, [1, 1]);
    }

    #[tokio::test]
    async fn a_direction_tap_turns_first_and_only_the_next_tap_walks() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            5,
            [1, 1],
            FieldStateOptions {
                facing: Facing::Up,
                ..FieldStateOptions::default()
            },
        );
        let io = io_for(state.clone(), repository, SimGameIOOptions::default());
        assert_eq!(
            parse_keys(&send_ok(&io, "keys", json!({ "keys": ["Right:60"] })).await)
                .expect("keys")
                .ok,
            true
        );
        let snapshot = state.snapshot();
        assert_eq!(snapshot.position.cell, [1, 1]);
        assert_eq!(snapshot.position.facing, Facing::Right);
        assert_eq!(
            parse_keys(&send_ok(&io, "keys", json!({ "keys": ["Right:90"] })).await)
                .expect("keys")
                .ok,
            true
        );
        assert_eq!(state.snapshot().position.cell, [2, 1]);
    }

    #[tokio::test]
    async fn a_chest_cell_is_solid_and_cannot_be_walked_onto() {
        let (repository, _) = repository_and_data();
        let state = state_at(2, [2, 1], FieldStateOptions::default());
        let io = io_for(state, repository, SimGameIOOptions::default());
        let walked =
            parse_walk_result(&send_ok(&io, "walk", json!({ "to": [1, 1] })).await).expect("walk");
        assert_eq!(walked.reason.as_deref(), Some("no_path"));
    }

    #[tokio::test]
    async fn a_61_to_89_ms_direction_press_is_rejected_until_the_caller_picks_60_or_90() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            5,
            [1, 1],
            FieldStateOptions {
                facing: Facing::Up,
                ..FieldStateOptions::default()
            },
        );
        let io = io_for(state, repository, SimGameIOOptions::default());
        let plain = send(&io, "keys", json!({ "keys": ["Right"] }))
            .await
            .expect_err("default 70ms rejected");
        assert!(
            plain.contains("按键时长 70 ms") && plain.contains(":60 或 :90"),
            "{plain}"
        );
        let held = send(&io, "keys", json!({ "keys": ["Right:75"] }))
            .await
            .expect_err("75ms rejected");
        assert!(
            held.contains("按键时长 75 ms") && held.contains(":60 或 :90"),
            "{held}"
        );
    }

    #[tokio::test]
    async fn stepping_onto_a_waiting_chocobo_mounts_it_without_pressing_confirm() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            5,
            [1, 1],
            FieldStateOptions {
                vehicle: Some(VehicleState {
                    kind: VehicleKind::Chocobo,
                    map_id: 5,
                    cell: [2, 1],
                    riding: false,
                    enabled: None,
                    transportation_id: None,
                }),
                ..FieldStateOptions::default()
            },
        );
        let io = io_for(state.clone(), repository, SimGameIOOptions::default());
        assert_eq!(
            parse_keys(&send_ok(&io, "keys", json!({ "keys": ["Right:90"] })).await)
                .expect("keys")
                .ok,
            true
        );
        let snapshot = state.snapshot();
        assert_eq!(snapshot.position.cell, [2, 1]);
        assert_eq!(snapshot.vehicle.as_ref().map(|v| v.riding), Some(true));
    }

    #[tokio::test]
    async fn a_ship_steps_ashore_and_a_walker_cannot_enter_the_sea() {
        let (repository, _) = repository_and_data();

        let sailing = state_at(
            6,
            [3, 1],
            FieldStateOptions {
                layer: Some(0),
                vehicle: Some(VehicleState {
                    kind: VehicleKind::Ship,
                    map_id: 6,
                    cell: [3, 1],
                    riding: true,
                    enabled: None,
                    transportation_id: None,
                }),
                ..FieldStateOptions::default()
            },
        );
        let sail_io = io_for(
            sailing.clone(),
            repository.clone(),
            SimGameIOOptions::default(),
        );
        assert_eq!(
            parse_keys(&send_ok(&sail_io, "keys", json!({ "keys": ["Right:90"] })).await)
                .expect("keys")
                .ok,
            true
        );
        let snapshot = sailing.snapshot();
        assert_eq!(snapshot.position.cell, [4, 1]);
        assert_eq!(snapshot.vehicle.as_ref().map(|v| v.riding), Some(false));
        assert_eq!(snapshot.vehicle.as_ref().map(|v| v.cell), Some([3, 1]));

        let walking = state_at(
            6,
            [4, 1],
            FieldStateOptions {
                layer: Some(0),
                vehicle: Some(VehicleState {
                    kind: VehicleKind::Ship,
                    map_id: 6,
                    cell: [3, 1],
                    riding: false,
                    enabled: None,
                    transportation_id: None,
                }),
                ..FieldStateOptions::default()
            },
        );
        let walk_io = io_for(walking.clone(), repository, SimGameIOOptions::default());
        let walked = parse_walk_result(
            &send_ok(&walk_io, "walkpath", json!({ "path": [[4, 1], [3, 1]] })).await,
        )
        .expect("walkpath");
        assert_eq!(walked.ok, true);
        assert_eq!(walked.pos.as_ref().and_then(|pos| pos.cell), Some([3, 1]));
        assert_eq!(
            walking.snapshot().vehicle.as_ref().map(|v| v.riding),
            Some(true)
        );
    }

    #[tokio::test]
    async fn unsupported_ops_and_queries_throw_instead_of_pretending_success() {
        let (repository, _) = repository_and_data();
        let io = io_for(
            state_at(5, [1, 1], FieldStateOptions::default()),
            repository,
            SimGameIOOptions::default(),
        );
        assert!(
            send(&io, "route", json!({}))
                .await
                .expect_err("route unsupported")
                .contains("假游戏还不支持")
        );
        assert!(
            io.query("title", None, &CancellationToken::new())
                .await
                .expect_err("title unsupported")
                .0
                .contains("假游戏还不支持")
        );
        assert!(
            send(&io, "keys", json!({ "keys": ["Jump"] }))
                .await
                .expect_err("Jump key unsupported")
                .contains("假游戏还不支持按键")
        );
        assert!(
            io.run_ps("Get-Date", &CancellationToken::new())
                .await
                .expect_err("runPs offline")
                .0
                .contains("离线不可用")
        );
    }

    #[tokio::test]
    async fn sleep_advances_the_fake_clock_and_now_reads_it_back() {
        let (repository, _) = repository_and_data();
        let io = io_for(
            state_at(
                5,
                [1, 1],
                FieldStateOptions {
                    clock_ms: 50,
                    ..FieldStateOptions::default()
                },
            ),
            repository,
            SimGameIOOptions::default(),
        );
        assert_eq!(io.now(), 50.0);
        io.sleep(150, &CancellationToken::new())
            .await
            .expect("sleep");
        assert_eq!(io.now(), 200.0);
    }

    // --- Ported from test/io/sim/menus.test.ts (cases without skills/runner) ---

    #[tokio::test]
    async fn menu_shop_saveui_and_textinput_all_report_their_real_closed_shapes() {
        let (repository, _) = repository_and_data();
        let io = io_for(
            state_at(5, [1, 1], FieldStateOptions::default()),
            repository,
            SimGameIOOptions::default(),
        );
        assert_eq!(
            crate::replies::parse_menu(&query_ok(&io, "menu").await)
                .expect("menu")
                .open,
            false
        );
        assert_eq!(
            crate::replies::parse_shop(&query_ok(&io, "shop").await)
                .expect("shop")
                .open,
            false
        );
        assert_eq!(
            crate::replies::parse_save_ui(&query_ok(&io, "saveui").await)
                .expect("saveui")
                .open,
            false
        );
        assert_eq!(
            crate::replies::parse_text_input(&query_ok(&io, "textinput").await)
                .expect("textinput")
                .open,
            false
        );
    }

    #[tokio::test]
    async fn a_clerk_opens_the_data_shop_from_the_field() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            2,
            [3, 2],
            FieldStateOptions {
                facing: Facing::Up,
                ..FieldStateOptions::default()
            },
        );
        let io = io_for(
            state,
            repository,
            SimGameIOOptions {
                graph: Some(empty_graph()),
                ..SimGameIOOptions::default()
            },
        );
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        let shop = crate::replies::parse_shop(&query_ok(&io, "shop").await).expect("shop");
        assert_eq!(shop.open, true);
        assert_eq!(shop.state.as_deref(), Some("SelectCommand"));
        assert_eq!(shop.commands, vec!["Buy", "Sell", "Equipment", "Back"]);
        let sample = parse_sample(&query_ok(&io, "sample").await).expect("sample");
        assert_eq!(
            sample.scene.and_then(|scene| scene.state).as_deref(),
            Some("Shop")
        );
    }

    #[tokio::test]
    async fn dropping_sim_game_io_after_opening_and_closing_shop_releases_story_and_shop() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            2,
            [3, 2],
            FieldStateOptions {
                facing: Facing::Up,
                ..FieldStateOptions::default()
            },
        );
        let io = io_for(
            state,
            repository,
            SimGameIOOptions {
                graph: Some(empty_graph()),
                ..SimGameIOOptions::default()
            },
        );
        let story_released = io
            .story
            .as_ref()
            .expect("graph builds a story")
            .release_probe();
        let shop_released = io.shop.release_probe();
        assert!(!story_released());
        assert!(!shop_released());

        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(
            crate::replies::parse_shop(&query_ok(&io, "shop").await)
                .expect("shop")
                .open,
            true
        );
        send_ok(&io, "leave", json!({})).await;
        assert_eq!(
            crate::replies::parse_shop(&query_ok(&io, "shop").await)
                .expect("shop")
                .open,
            false
        );

        drop(io);
        assert!(story_released(), "story kept alive after SimGameIO drop");
        assert!(shop_released(), "shop kept alive after SimGameIO drop");
    }

    #[tokio::test]
    async fn a_syscall_shop_pauses_its_script_and_leaving_the_shop_resumes_to_the_field() {
        use ffpr_data::{ScriptFile, ScriptFileIndex, ScriptSource, build_flag_graph};

        let (repository, data) = repository_and_data();
        let state = state_at(
            2,
            [3, 2],
            FieldStateOptions {
                facing: Facing::Up,
                ..FieldStateOptions::default()
            },
        );
        let name = "sc_e_shop".to_owned();
        let script = ScriptFile {
            name: name.clone(),
            aliases: vec![name.clone()],
            source: ScriptSource::Disk,
            location: "test/sc_e_shop.json".to_owned(),
            value: json!({
                "Name": name,
                "Segments": [{ "Label": "Main", "EntryPoint": 0, "Count": 2 }],
                "Mnemonics": [
                    {
                        "label": "Main",
                        "mnemonic": "SysCall",
                        "type": 1,
                        "operands": { "iValues": [], "rValues": [], "sValues": ["テスト：武器屋"] }
                    },
                    {
                        "label": "",
                        "mnemonic": "Exit",
                        "type": 1,
                        "operands": { "iValues": [], "rValues": [], "sValues": [] }
                    }
                ]
            })
            .into(),
        };
        let files = vec![script.clone()];
        let by_name = IndexMap::from([(name.to_lowercase(), vec![script])]);
        let script_index = ScriptFileIndex { files, by_name };
        let script_names = IndexMap::from([(77_i64, name)]);
        let maps: Vec<_> = data.maps.iter().map(|map| map.file.clone()).collect();
        let graph = build_flag_graph(&maps, &script_index, &script_names).expect("graph");
        let io = io_for(
            state.clone(),
            repository,
            SimGameIOOptions {
                graph: Some(graph),
                ..SimGameIOOptions::default()
            },
        );
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(
            crate::replies::parse_shop(&query_ok(&io, "shop").await)
                .expect("shop")
                .open,
            true
        );
        assert_eq!(state.snapshot().scene, GameScene::Shop);
        send_ok(&io, "leave", json!({})).await;
        assert_eq!(
            crate::replies::parse_shop(&query_ok(&io, "shop").await)
                .expect("shop")
                .open,
            false
        );
        assert_eq!(state.snapshot().scene, GameScene::Free);
    }

    #[tokio::test]
    async fn sample_follows_the_bridge_from_player_to_menu_and_back() {
        let (repository, _) = repository_and_data();
        let state = state_at(2, [3, 3], FieldStateOptions::default());
        let io = io_for(state, repository, SimGameIOOptions::default());
        assert_eq!(
            parse_sample(&query_ok(&io, "sample").await)
                .expect("sample")
                .scene
                .and_then(|scene| scene.state)
                .as_deref(),
            Some("Player")
        );
        send_ok(&io, "keys", json!({ "keys": ["Tab"] })).await;
        assert_eq!(
            parse_sample(&query_ok(&io, "sample").await)
                .expect("sample")
                .scene
                .and_then(|scene| scene.state)
                .as_deref(),
            Some("Menu")
        );
        assert_eq!(
            crate::replies::parse_menu(&query_ok(&io, "menu").await)
                .expect("menu")
                .open,
            true
        );
        send_ok(&io, "leave", json!({})).await;
        assert_eq!(
            parse_sample(&query_ok(&io, "sample").await)
                .expect("sample")
                .scene
                .and_then(|scene| scene.state)
                .as_deref(),
            Some("Player")
        );
        assert_eq!(
            crate::replies::parse_menu(&query_ok(&io, "menu").await)
                .expect("menu")
                .open,
            false
        );
    }

    #[tokio::test]
    async fn confirming_another_save_slot_throws_instead_of_writing_it() {
        let (repository, _) = repository_and_data();
        let state = state_at(2, [3, 3], FieldStateOptions::default());
        let io = io_for(state.clone(), repository, SimGameIOOptions::default());
        send_ok(&io, "keys", json!({ "keys": ["Tab", "Down*9", "Enter"] })).await;
        assert_eq!(
            crate::replies::parse_save_ui(&query_ok(&io, "saveui").await)
                .expect("saveui")
                .current,
            Some(21)
        );
        let error = send(&io, "keys", json!({ "keys": ["Enter"] }))
            .await
            .expect_err("other slot rejected");
        assert!(error.contains("拒绝确认"), "{error}");
        let snapshot = state.snapshot();
        assert_eq!(snapshot.saves, 0);
        assert!(snapshot.saved_game.is_none());
    }

    // --- Leftover cases from tasks 138–142 that need the full fake game ---

    #[tokio::test]
    async fn a_walk_path_that_steps_on_a_jump_stone_reports_the_landing_as_off_path() {
        let repository = jumps_fixture_repository();
        let state = state_at(
            10,
            [3, 3],
            FieldStateOptions {
                facing: Facing::Up,
                ..FieldStateOptions::default()
            },
        );
        let io = io_for(
            state.clone(),
            repository,
            SimGameIOOptions {
                encounter_every_steps: Some(0.0),
                ..SimGameIOOptions::default()
            },
        );
        let walked = send_ok(&io, "walkpath", json!({ "path": [[3, 3], [3, 2]] })).await;
        assert_eq!(walked["reason"], json!("off_path"));
        assert_eq!(
            parse_pos(&send_ok(&io, "pos", json!({})).await)
                .expect("pos")
                .cell,
            Some([6, 6])
        );
        let after = send_ok(&io, "walkpath", json!({ "path": [[6, 6], [6, 7]] })).await;
        assert_eq!(after["reason"], json!("arrived"));
        assert_eq!(
            parse_pos(&send_ok(&io, "pos", json!({})).await)
                .expect("pos")
                .cell,
            Some([6, 7])
        );
    }

    #[tokio::test]
    async fn script_moving_party_past_a_trigger_cell_or_exit_does_not_fire_the_step_event() {
        let (repository, graph) = events_fixture_repository().await;
        let mut init = GameStateInit::new(PositionState {
            map_id: 10,
            cell: [2, 2],
            layer: Some(1),
            facing: Facing::Down,
        });
        init.party = Some(party_hp(30, 5));
        init.flags = Some(vec![FlagEntry {
            kind: "ScenarioFlag1".to_owned(),
            index: 1,
            value: 1,
        }]);
        let state = GameState::new(init).expect("state");
        let battle = SimBattle::new(
            state.clone(),
            repository.clone(),
            SimBattleOptions::default(),
        )
        .expect("battle");
        let story = SimStory::new(
            state.clone(),
            repository.clone(),
            battle,
            SimStoryOptions {
                graph: graph.clone(),
                layers: None,
                signal: None,
                seed: None,
                open_shop: None,
            },
        )
        .expect("story");
        state.change_map(12, [2, 2], Some(1)).expect("change map");
        assert_eq!(story.map_enter().expect("map enter"), None);
        let snapshot = state.snapshot();
        assert_eq!(snapshot.position.map_id, 12);
        assert_eq!(snapshot.position.cell, [4, 1]);
        assert_eq!(state.flag_value("ScenarioFlag1", 90), None);
        assert!(snapshot.items.iter().all(|item| item.item_id != 50));
    }

    #[tokio::test]
    async fn a_map_main_script_whose_condition_is_false_does_not_move_the_party() {
        let (repository, graph) = events_fixture_repository().await;
        let mut init = GameStateInit::new(PositionState {
            map_id: 10,
            cell: [2, 2],
            layer: Some(1),
            facing: Facing::Down,
        });
        init.party = Some(party_hp(30, 5));
        init.flags = Some(vec![FlagEntry {
            kind: "ScenarioFlag1".to_owned(),
            index: 1,
            value: 0,
        }]);
        let state = GameState::new(init).expect("state");
        let battle = SimBattle::new(
            state.clone(),
            repository.clone(),
            SimBattleOptions::default(),
        )
        .expect("battle");
        let story = SimStory::new(
            state.clone(),
            repository.clone(),
            battle,
            SimStoryOptions {
                graph,
                layers: None,
                signal: None,
                seed: None,
                open_shop: None,
            },
        )
        .expect("story");
        state.change_map(12, [2, 3], Some(1)).expect("change map");
        assert_eq!(story.map_enter().expect("map enter"), None);
        assert_eq!(state.snapshot().position.cell, [2, 3]);
        assert_eq!(state.flag_value("ScenarioFlag1", 90), None);
    }

    #[tokio::test]
    async fn an_expired_timer_runs_the_script_bound_to_it() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at(
            10,
            [0, 1],
            FieldStateOptions {
                facing: Facing::Up,
                ..FieldStateOptions::default()
            },
        );
        let io = io_for(
            state.clone(),
            repository,
            SimGameIOOptions {
                graph: Some(graph),
                ..SimGameIOOptions::default()
            },
        );
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(state.snapshot().timers.len(), 1);
        io.sleep(2600, &CancellationToken::new())
            .await
            .expect("sleep");
        assert_eq!(state.flag_value("ScenarioFlag1", 77), Some(1));
        assert!(state.snapshot().timers.is_empty());
    }

    #[tokio::test]
    async fn a_timer_that_expires_while_walking_also_runs_its_script() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at(
            10,
            [1, 2],
            FieldStateOptions {
                facing: Facing::Right,
                ..FieldStateOptions::default()
            },
        );
        state
            .start_timer("sc_timer_timeout", 1000, false)
            .expect("start timer");
        let io = io_for(
            state.clone(),
            repository,
            SimGameIOOptions {
                graph: Some(graph),
                milliseconds_per_cell: Some(2000.0),
                ..SimGameIOOptions::default()
            },
        );
        send_ok(&io, "walkpath", json!({ "path": [[1, 2], [2, 2]] })).await;
        assert_eq!(state.flag_value("ScenarioFlag1", 77), Some(1));
    }

    #[tokio::test]
    async fn a_timer_whose_script_is_missing_from_the_data_stops_the_run() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at(
            10,
            [0, 1],
            FieldStateOptions {
                facing: Facing::Up,
                ..FieldStateOptions::default()
            },
        );
        state
            .start_timer("sc_missing_timeout", 100, false)
            .expect("start timer");
        let io = io_for(
            state,
            repository,
            SimGameIOOptions {
                graph: Some(graph),
                ..SimGameIOOptions::default()
            },
        );
        let error = io
            .sleep(200, &CancellationToken::new())
            .await
            .expect_err("missing timer script");
        assert!(error.to_string().contains("找不到到期脚本"), "{error}");
    }

    async fn interaction_io(
        cell: [i64; 2],
        facing: Facing,
        map_id: Option<i64>,
    ) -> (SimGameIO, GameState, GameRepository) {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at(
            map_id.unwrap_or(10),
            cell,
            FieldStateOptions {
                layer: Some(1),
                facing,
                ..FieldStateOptions::default()
            },
        );
        let io = io_for(
            state.clone(),
            repository.clone(),
            SimGameIOOptions {
                graph: Some(graph),
                ..SimGameIOOptions::default()
            },
        );
        (io, state, repository)
    }

    #[tokio::test]
    async fn a_stationary_npc_finishes_two_dialog_pages_and_gives_the_scripted_items() {
        let (io, state, _) = interaction_io([0, 4], Facing::Down, None).await;
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(
            state
                .snapshot()
                .dialog
                .as_ref()
                .map(|dialog| dialog.lines.clone()),
            Some(vec!["TEST_GIFT_1".to_owned()])
        );
        assert!(state.snapshot().items.is_empty());
        send_ok(&io, "story", json!({})).await;
        assert_eq!(
            state
                .snapshot()
                .dialog
                .as_ref()
                .map(|dialog| dialog.lines.clone()),
            Some(vec!["TEST_GIFT_2".to_owned()])
        );
        send_ok(&io, "story", json!({})).await;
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
    async fn a_confirm_triggered_restore_point_runs_its_script_dialog_before_refilling() {
        let (io, state, _) = interaction_io([0, 0], Facing::Right, None).await;
        state
            .update_party_member(
                "测试勇者",
                PartyMemberPatch {
                    hp: Some(10),
                    mp: Some(1),
                    ..PartyMemberPatch::default()
                },
            )
            .expect("weaken");
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(state.snapshot().scene, GameScene::Dialog);
        assert_eq!(
            state
                .snapshot()
                .dialog
                .as_ref()
                .map(|dialog| dialog.lines.clone()),
            Some(vec!["TEST_RESTORE_1".to_owned()])
        );
        assert_eq!(
            state.snapshot().party[0].hp,
            10,
            "the message pauses before RecoveryHP"
        );
        send_ok(&io, "story", json!({})).await;
        let snapshot = state.snapshot();
        assert_eq!(snapshot.scene, GameScene::Free);
        assert_eq!(snapshot.party[0].hp, 30);
        assert_eq!(snapshot.party[0].mp, 5);
    }

    #[tokio::test]
    async fn an_unscripted_object_type_10_bed_sprite_does_not_heal_on_confirm_or_step() {
        let (repository, graph) = events_fixture_repository().await;
        let mut init = GameStateInit::new(PositionState {
            map_id: 11,
            cell: [3, 2],
            layer: Some(1),
            facing: Facing::Up,
        });
        init.party = Some(party_hp(10, 2));
        let state = GameState::new(init).expect("state");
        state
            .update_party_member(
                "测试勇者",
                PartyMemberPatch {
                    hp: Some(8),
                    mp: Some(1),
                    statuses: Some(vec!["无法战斗".to_owned()]),
                    ..PartyMemberPatch::default()
                },
            )
            .expect("weaken");
        let io = io_for(
            state.clone(),
            repository,
            SimGameIOOptions {
                graph: Some(graph),
                ..SimGameIOOptions::default()
            },
        );
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        let snapshot = state.snapshot();
        assert_eq!(snapshot.scene, GameScene::Free);
        assert_eq!(snapshot.party[0].hp, 8);
        assert_eq!(snapshot.party[0].mp, 1);
        send_ok(&io, "walkpath", json!({ "path": [[3, 2], [3, 1]] })).await;
        let snapshot = state.snapshot();
        assert_eq!(snapshot.position.cell, [3, 1]);
        assert_eq!(snapshot.scene, GameScene::Free);
        assert_eq!(snapshot.party[0].hp, 8);
        assert_eq!(snapshot.party[0].mp, 1);
    }

    #[tokio::test]
    async fn a_scripted_bed_requires_an_allowed_side_and_yes_choice_deducts_gil_and_is_repeatable()
    {
        let (repository, graph) = events_fixture_repository().await;
        let mut init = GameStateInit::new(PositionState {
            map_id: 11,
            cell: [0, 1],
            layer: Some(1),
            facing: Facing::Right,
        });
        init.party = Some(party_hp(10, 2));
        init.money = Some(50);
        let state = GameState::new(init).expect("state");
        state
            .update_party_member(
                "测试勇者",
                PartyMemberPatch {
                    hp: Some(8),
                    mp: Some(1),
                    statuses: Some(vec!["无法战斗".to_owned()]),
                    ..PartyMemberPatch::default()
                },
            )
            .expect("weaken");
        let io = io_for(
            state.clone(),
            repository,
            SimGameIOOptions {
                graph: Some(graph),
                ..SimGameIOOptions::default()
            },
        );
        // Wrong side (West, bit 8; bed only allows Down/South, bit 4): no reaction and no heal.
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        let snapshot = state.snapshot();
        assert_eq!(snapshot.scene, GameScene::Free);
        assert_eq!(snapshot.party[0].hp, 8);
        assert_eq!(snapshot.money, 50);

        // Move to the allowed South cell [1, 2] facing Up and confirm: dialog then choice.
        state.move_to([1, 2]);
        state.set_facing(Facing::Up);
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(state.snapshot().scene, GameScene::Dialog);
        assert_eq!(state.snapshot().party[0].hp, 8);
        send_ok(&io, "story", json!({})).await;
        assert_eq!(state.snapshot().scene, GameScene::Choice);
        assert_eq!(state.snapshot().party[0].hp, 8);

        // Default cursor is 1 ("否"): confirming declines without healing or charging gil.
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        let snapshot = state.snapshot();
        assert_eq!(snapshot.scene, GameScene::Free);
        assert_eq!(snapshot.party[0].hp, 8);
        assert_eq!(snapshot.money, 50);

        // Repeat interaction (bed is repeatable) and move cursor Up to 0 ("是").
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        send_ok(&io, "story", json!({})).await;
        assert_eq!(state.snapshot().scene, GameScene::Choice);
        send_ok(&io, "keys", json!({ "keys": ["Up", "Enter"] })).await;
        let snapshot = state.snapshot();
        assert_eq!(snapshot.scene, GameScene::Free);
        assert_eq!(snapshot.party[0].hp, 30);
        assert_eq!(snapshot.party[0].mp, 5);
        assert!(snapshot.party[0].statuses.is_empty());
        assert_eq!(snapshot.money, 40);
    }

    #[tokio::test]
    async fn a_restore_point_can_be_triggered_a_second_time_in_the_fake_game() {
        let (io, state, _) = interaction_io([0, 0], Facing::Right, None).await;
        state
            .update_party_member(
                "测试勇者",
                PartyMemberPatch {
                    hp: Some(10),
                    mp: Some(1),
                    ..PartyMemberPatch::default()
                },
            )
            .expect("weaken");
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        send_ok(&io, "story", json!({})).await;
        assert_eq!(state.snapshot().party[0].hp, 30);

        state
            .update_party_member(
                "测试勇者",
                PartyMemberPatch {
                    hp: Some(12),
                    mp: Some(2),
                    ..PartyMemberPatch::default()
                },
            )
            .expect("weaken");
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(state.snapshot().scene, GameScene::Dialog);
        send_ok(&io, "story", json!({})).await;
        let snapshot = state.snapshot();
        assert_eq!(snapshot.party[0].hp, 30);
        assert_eq!(snapshot.party[0].mp, 5);
    }

    #[tokio::test]
    async fn npc_script_door_across_counter_opens_after_yes_choice_and_blocks_until_then() {
        let (_temp, repository, graph) = super::super::testing::npc_door_fixture();
        repository.prepare(None).await.expect("prepare fixture");
        let state = state_at(
            50,
            [3, 3],
            FieldStateOptions {
                layer: Some(1),
                facing: Facing::Right,
                ..FieldStateOptions::default()
            },
        );
        let io = io_for(
            state.clone(),
            repository.clone(),
            SimGameIOOptions {
                graph: Some(graph),
                encounter_every_steps: Some(0.0),
                ..SimGameIOOptions::default()
            },
        );
        let listed = send_ok(&io, "entities", json!({ "kind": "All", "max": 100 })).await;
        assert!(
            listed["entities"]["entities"]
                .as_array()
                .expect("entities")
                .iter()
                .any(|entity| {
                    entity["kind"] == json!("RelayInteraction") && entity["cell"] == json!([2, 2])
                }),
            "柜台格应作为 RelayInteraction 暴露，方便交互技能直接选隔柜台站位"
        );
        let blocked = send_ok(&io, "walkpath", json!({ "path": [[3, 3], [4, 3]] })).await;
        assert_eq!(blocked["ok"], json!(false));
        assert_eq!(blocked["reason"], json!("blocked"));

        state.move_to([2, 3]);
        state.set_facing(Facing::Up);
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(state.snapshot().scene, GameScene::Dialog);
        assert_eq!(
            state
                .snapshot()
                .dialog
                .as_ref()
                .map(|dialog| dialog.lines.clone()),
            Some(vec!["TEST_HALL_ASK".to_owned()])
        );
        let to_choice = send_ok(&io, "story", json!({})).await;
        assert_eq!(to_choice["stop"], json!("choice"));
        assert_eq!(state.snapshot().scene, GameScene::Choice);
        let sample = query_ok(&io, "sample").await;
        assert_eq!(
            sample["sample"]["choice"]["select"]["options"],
            json!(["是", "否"])
        );
        assert_eq!(sample["sample"]["choice"]["select"]["cursor"], json!(0));

        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(state.snapshot().scene, GameScene::Dialog);
        assert_eq!(
            state
                .snapshot()
                .dialog
                .as_ref()
                .map(|dialog| dialog.lines.clone()),
            Some(vec!["TEST_HALL_WELCOME".to_owned()])
        );
        let finished = send_ok(&io, "story", json!({})).await;
        assert_eq!(finished["stop"], json!("free"));
        assert_eq!(state.flag_value("ScenarioFlag3", 1), Some(1));
        assert_eq!(
            state.entity_state(50, 40).map(|entity| entity.active),
            Some(false)
        );
        assert_eq!(
            state.entity_state(50, 41).map(|entity| entity.active),
            Some(false)
        );
        assert!(
            repository
                .can_walk(50, [4, 3], Some(1), Some(&state))
                .walkable
        );
        assert!(
            repository
                .can_walk(50, [4, 4], Some(1), Some(&state))
                .walkable
        );
        let walked = send_ok(
            &io,
            "walkpath",
            json!({ "path": [[2, 3], [3, 3], [4, 3], [5, 3]] }),
        )
        .await;
        assert_eq!(walked["ok"], json!(false));
        assert_eq!(walked["reason"], json!("blocked"));
        assert_eq!(state.snapshot().position.cell, [4, 3]);
    }

    #[tokio::test]
    async fn npc_script_door_choosing_no_maps_out_and_keeps_the_door_closed() {
        let (_temp, repository, graph) = super::super::testing::npc_door_fixture();
        repository.prepare(None).await.expect("prepare fixture");
        let state = state_at(
            50,
            [2, 3],
            FieldStateOptions {
                layer: Some(1),
                facing: Facing::Up,
                ..FieldStateOptions::default()
            },
        );
        let io = io_for(
            state.clone(),
            repository.clone(),
            SimGameIOOptions {
                graph: Some(graph),
                encounter_every_steps: Some(0.0),
                ..SimGameIOOptions::default()
            },
        );
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        send_ok(&io, "story", json!({})).await;
        assert_eq!(state.snapshot().scene, GameScene::Choice);
        send_ok(&io, "keys", json!({ "keys": ["Down", "Enter"] })).await;
        assert_eq!(state.snapshot().scene, GameScene::Dialog);
        assert_eq!(
            state
                .snapshot()
                .dialog
                .as_ref()
                .map(|dialog| dialog.lines.clone()),
            Some(vec!["TEST_HALL_KICK".to_owned()])
        );
        let finished = send_ok(&io, "story", json!({})).await;
        assert_eq!(finished["stop"], json!("free"));
        let snapshot = state.snapshot();
        assert_eq!(snapshot.position.map_id, 51);
        assert_eq!(snapshot.position.cell, [1, 1]);
        assert_eq!(state.flag_value("ScenarioFlag3", 1), None);
        assert!(
            !repository
                .can_walk(50, [4, 3], Some(1), Some(&state))
                .walkable
        );
        assert!(
            !repository
                .can_walk(50, [4, 4], Some(1), Some(&state))
                .walkable
        );
    }

    #[tokio::test]
    async fn npc_door_script_without_a_choice_opens_after_its_dialog() {
        let (_temp, repository, graph) = super::super::testing::npc_door_fixture();
        repository.prepare(None).await.expect("prepare fixture");
        let state = state_at(
            50,
            [5, 2],
            FieldStateOptions {
                layer: Some(1),
                facing: Facing::Up,
                ..FieldStateOptions::default()
            },
        );
        let io = io_for(
            state.clone(),
            repository.clone(),
            SimGameIOOptions {
                graph: Some(graph),
                encounter_every_steps: Some(0.0),
                ..SimGameIOOptions::default()
            },
        );
        assert!(
            !repository
                .can_walk(50, [5, 3], Some(1), Some(&state))
                .walkable
        );
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(state.snapshot().scene, GameScene::Dialog);
        let finished = send_ok(&io, "story", json!({})).await;
        assert_eq!(finished["stop"], json!("free"));
        assert_eq!(state.flag_value("ScenarioFlag3", 2), Some(1));
        assert_eq!(
            state.entity_state(50, 45).map(|entity| entity.active),
            Some(false)
        );
        assert!(
            repository
                .can_walk(50, [5, 3], Some(1), Some(&state))
                .walkable
        );
    }
}
