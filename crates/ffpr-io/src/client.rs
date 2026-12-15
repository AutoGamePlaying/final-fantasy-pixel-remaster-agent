//! The typed face of a `GameIO`: one method per bridge/pilot op, each calling `send`/`query`
//! exactly once and narrowing the reply with `replies`. It is only a thin wrapper — no retry, no
//! cache and no game logic; the caller still owns polling, fallbacks and interpretation.
//!
//! Corresponds to TypeScript `src/io/client.ts` (`docs/migration-plan.md` §3 L2 and §4).

use serde_json::{Map, Value, json};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::replies::{
    Achievements, ActionResult, BattleMenu, BattleResult, BestiaryEntry, BlueMagic, Cell, Cells,
    Collision, EncounterTable, Entities, GameConfig, GameStatus, Gameover, Items, KeysReply,
    LeaveResult, Menu, MonsterInfo, Position, ReplyError, RouteResult, Sample, SaveUi,
    ScenarioFlags, Shop, StoryResult, TextInput, Title, TreasureFlags, Vehicles, WalkResult,
    parse_achievements, parse_battle, parse_battle_menu, parse_bestiary, parse_blue_magic,
    parse_cells, parse_collision, parse_config, parse_encounters, parse_entities, parse_gameover,
    parse_hold, parse_items, parse_keys, parse_leave, parse_menu, parse_monsters, parse_pos,
    parse_route, parse_sample, parse_save_ui, parse_scenario_flags, parse_shop, parse_status,
    parse_stop, parse_story, parse_text_input, parse_title, parse_treasure_flags, parse_vehicles,
    parse_walk_result,
};
use crate::types::{Fields, GameIO, GameIoError};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct WalkpathOptions {
    /// Bridge-side deadline in milliseconds (default 60000, max 300000).
    pub timeout_ms: Option<u64>,
    /// How long a held direction may stop moving before `blocked` (default 800).
    pub blocked_ms: Option<u64>,
    /// Fraction of a cell before a corner, for fractional cell readings (default 0.6).
    pub turn_lead: Option<f64>,
    /// Display-only target cell; may differ from the last path cell.
    pub goal: Option<Cell>,
    /// Display-only label, at most 80 characters.
    pub label: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeysOptions {
    /// Gap between key presses in milliseconds (agent default 120).
    pub gap: Option<u64>,
    /// `game` presses the in-game virtual gamepad; omitted lets the bridge/agent decide.
    pub via: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoryOptions {
    /// Reading time per page in milliseconds (agent default 3000).
    pub page_ms: Option<u64>,
    /// Total time limit in milliseconds (agent default 600000).
    pub timeout: Option<u64>,
}

#[derive(Debug, Error)]
pub enum GameClientError {
    #[error(transparent)]
    Io(#[from] GameIoError),
    #[error(transparent)]
    Reply(#[from] ReplyError),
}

/// A typed client borrowing one game I/O implementation and one tool-call cancellation token.
///
/// Skills receive `io: &dyn GameIO` and `cancel: &CancellationToken` and build a client on the
/// spot, like TypeScript `createGameClient(io)`; the client never owns the I/O.
#[derive(Clone, Copy)]
pub struct GameClient<'a> {
    io: &'a dyn GameIO,
    cancellation: &'a CancellationToken,
}

/// Creates the typed client for one game I/O implementation.
pub fn create_game_client<'a>(
    io: &'a dyn GameIO,
    cancellation: &'a CancellationToken,
) -> GameClient<'a> {
    GameClient { io, cancellation }
}

impl GameClient<'_> {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        wait_ms: Option<u64>,
    ) -> Result<Value, GameClientError> {
        let reply = self.io.send(op, fields, wait_ms, self.cancellation).await?;
        Ok(Value::Object(reply))
    }

    async fn query(&self, query: &str) -> Result<Value, GameClientError> {
        let reply = self.io.query(query, None, self.cancellation).await?;
        Ok(Value::Object(reply))
    }

    pub async fn pos(&self) -> Result<Position, GameClientError> {
        Ok(parse_pos(&self.send("pos", None, None).await?)?)
    }

    pub async fn collision(&self) -> Result<Collision, GameClientError> {
        Ok(parse_collision(&self.send("collision", None, None).await?)?)
    }

    pub async fn entities(
        &self,
        kind: &str,
        max: Option<u64>,
    ) -> Result<Entities, GameClientError> {
        let fields = Map::from_iter([
            ("kind".to_owned(), json!(kind)),
            ("max".to_owned(), json!(max.unwrap_or(200))),
        ]);
        Ok(parse_entities(
            &self.send("entities", Some(fields), None).await?,
        )?)
    }

    pub async fn cells(
        &self,
        radius: Option<u64>,
        at: Option<Cell>,
    ) -> Result<Cells, GameClientError> {
        let mut fields = Map::new();
        fields.insert("r".to_owned(), json!(radius.unwrap_or(8)));
        if let Some(at) = at {
            fields.insert("at".to_owned(), json!(at));
        }
        Ok(parse_cells(&self.send("cells", Some(fields), None).await?)?)
    }

    pub async fn walkpath(
        &self,
        path: &[Cell],
        options: Option<WalkpathOptions>,
    ) -> Result<WalkResult, GameClientError> {
        let options = options.unwrap_or_default();
        let mut fields = Map::new();
        fields.insert("path".to_owned(), json!(path));
        if let Some(timeout_ms) = options.timeout_ms {
            fields.insert("timeoutMs".to_owned(), json!(timeout_ms));
        }
        if let Some(blocked_ms) = options.blocked_ms {
            fields.insert("blockedMs".to_owned(), json!(blocked_ms));
        }
        if let Some(turn_lead) = options.turn_lead {
            fields.insert("turnLead".to_owned(), json!(turn_lead));
        }
        if let Some(goal) = options.goal {
            fields.insert("goal".to_owned(), json!(goal));
        }
        if let Some(label) = options.label {
            fields.insert("label".to_owned(), json!(label));
        }
        Ok(parse_walk_result(
            &self.send("walkpath", Some(fields), None).await?,
        )?)
    }

    pub async fn walk(
        &self,
        to: Cell,
        timeout: Option<u64>,
    ) -> Result<WalkResult, GameClientError> {
        let fields = Map::from_iter([
            ("to".to_owned(), json!(to)),
            ("timeout".to_owned(), json!(timeout.unwrap_or(30_000))),
        ]);
        Ok(parse_walk_result(
            &self.send("walk", Some(fields), None).await?,
        )?)
    }

    /// `timeout` is the bridge/agent wait; `wait_ms` how long the transport may take.
    pub async fn wait(
        &self,
        timeout: Option<u64>,
        wait_ms: Option<u64>,
    ) -> Result<WalkResult, GameClientError> {
        let fields = Map::from_iter([("timeout".to_owned(), json!(timeout.unwrap_or(30_000)))]);
        Ok(parse_walk_result(
            &self.send("wait", Some(fields), wait_ms).await?,
        )?)
    }

    pub async fn keys(
        &self,
        keys: &[String],
        options: Option<KeysOptions>,
    ) -> Result<KeysReply, GameClientError> {
        let options = options.unwrap_or_default();
        let mut fields = Map::new();
        fields.insert("keys".to_owned(), json!(keys));
        fields.insert("gap".to_owned(), json!(options.gap.unwrap_or(120)));
        if let Some(via) = options.via {
            fields.insert("via".to_owned(), json!(via));
        }
        Ok(parse_keys(&self.send("keys", Some(fields), None).await?)?)
    }

    pub async fn hold(
        &self,
        key: &str,
        down: bool,
        ms: Option<u64>,
    ) -> Result<ActionResult, GameClientError> {
        let fields = Map::from_iter([
            ("key".to_owned(), json!(key)),
            ("down".to_owned(), json!(down)),
            ("ms".to_owned(), json!(ms.unwrap_or(2500))),
        ]);
        Ok(parse_hold(&self.send("hold", Some(fields), None).await?)?)
    }

    pub async fn stop(&self) -> Result<ActionResult, GameClientError> {
        Ok(parse_stop(
            &self.send("stop", Some(Map::new()), None).await?,
        )?)
    }

    /// Pilot composite: Backspace out of shops/menus (30 s; Invoke-Leave).
    pub async fn leave(&self) -> Result<LeaveResult, GameClientError> {
        Ok(parse_leave(
            &self.send("leave", Some(Map::new()), Some(30_000)).await?,
        )?)
    }

    /// Pilot composite: press Enter through a routine battle (180 s wait, 200 s timeout).
    pub async fn battle(&self, timeout_ms: Option<u64>) -> Result<BattleResult, GameClientError> {
        let fields = Map::from_iter([("timeout".to_owned(), json!(timeout_ms.unwrap_or(180_000)))]);
        Ok(parse_battle(
            &self.send("battle", Some(fields), Some(200_000)).await?,
        )?)
    }

    pub async fn story(
        &self,
        options: Option<StoryOptions>,
    ) -> Result<StoryResult, GameClientError> {
        let options = options.unwrap_or_default();
        let mut fields = Map::new();
        if let Some(page_ms) = options.page_ms {
            fields.insert("pageMs".to_owned(), json!(page_ms));
        }
        if let Some(timeout) = options.timeout {
            fields.insert("timeout".to_owned(), json!(timeout));
        }
        Ok(parse_story(&self.send("story", Some(fields), None).await?)?)
    }

    pub async fn route(
        &self,
        to: Cell,
        collision: Option<bool>,
    ) -> Result<RouteResult, GameClientError> {
        let fields = Map::from_iter([
            ("to".to_owned(), json!(to)),
            ("collision".to_owned(), json!(collision.unwrap_or(true))),
        ]);
        Ok(parse_route(&self.send("route", Some(fields), None).await?)?)
    }

    pub async fn status(&self) -> Result<GameStatus, GameClientError> {
        Ok(parse_status(&self.send("status", None, None).await?)?)
    }

    pub async fn sample(&self) -> Result<Sample, GameClientError> {
        Ok(parse_sample(&self.query("sample").await?)?)
    }

    pub async fn items(&self) -> Result<Items, GameClientError> {
        Ok(parse_items(&self.query("items").await?)?)
    }

    pub async fn battlemenu(&self) -> Result<BattleMenu, GameClientError> {
        Ok(parse_battle_menu(&self.query("battlemenu").await?)?)
    }

    pub async fn encounters(&self) -> Result<EncounterTable, GameClientError> {
        Ok(parse_encounters(&self.query("encounters").await?)?)
    }

    pub async fn bestiary(&self) -> Result<Vec<BestiaryEntry>, GameClientError> {
        Ok(parse_bestiary(&self.query("bestiary").await?)?)
    }

    pub async fn achievements(&self) -> Result<Achievements, GameClientError> {
        Ok(parse_achievements(&self.query("achievements").await?)?)
    }

    pub async fn treasureflags(&self) -> Result<TreasureFlags, GameClientError> {
        Ok(parse_treasure_flags(&self.query("treasureflags").await?)?)
    }

    pub async fn scenarioflags(&self) -> Result<ScenarioFlags, GameClientError> {
        Ok(parse_scenario_flags(&self.query("scenarioflags").await?)?)
    }

    pub async fn vehicles(&self) -> Result<Vehicles, GameClientError> {
        Ok(parse_vehicles(&self.query("vehicles").await?)?)
    }

    pub async fn bluemagic(&self) -> Result<BlueMagic, GameClientError> {
        Ok(parse_blue_magic(&self.query("bluemagic").await?)?)
    }

    pub async fn menu(&self) -> Result<Menu, GameClientError> {
        Ok(parse_menu(&self.query("menu").await?)?)
    }

    pub async fn saveui(&self) -> Result<SaveUi, GameClientError> {
        Ok(parse_save_ui(&self.query("saveui").await?)?)
    }

    pub async fn shop(&self) -> Result<Shop, GameClientError> {
        Ok(parse_shop(&self.query("shop").await?)?)
    }

    pub async fn textinput(&self) -> Result<TextInput, GameClientError> {
        Ok(parse_text_input(&self.query("textinput").await?)?)
    }

    pub async fn title(&self) -> Result<Title, GameClientError> {
        Ok(parse_title(&self.query("title").await?)?)
    }

    pub async fn gameover(&self) -> Result<Gameover, GameClientError> {
        Ok(parse_gameover(&self.query("gameover").await?)?)
    }

    pub async fn config(&self) -> Result<Option<GameConfig>, GameClientError> {
        Ok(parse_config(&self.query("config").await?)?)
    }

    pub async fn monsters(&self) -> Result<Vec<MonsterInfo>, GameClientError> {
        Ok(parse_monsters(&self.query("monsters").await?)?)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use super::{KeysOptions, StoryOptions, WalkpathOptions, create_game_client};
    use crate::replies::BattleMode;
    use crate::types::{Fields, GameIO, GameIoError, Reply};

    #[derive(Debug, Clone, PartialEq)]
    struct Call {
        method: &'static str,
        op: String,
        fields: Option<Fields>,
        wait_ms: Option<u64>,
    }

    struct RecordingIo {
        calls: Mutex<Vec<Call>>,
        send_fixture: Value,
        query_fixture: Value,
    }

    impl RecordingIo {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                send_fixture: serde_json::from_str(include_str!(
                    "../../../test/fixtures/io/replies/send.json"
                ))
                .expect("send fixture"),
                query_fixture: serde_json::from_str(include_str!(
                    "../../../test/fixtures/io/replies/query.json"
                ))
                .expect("query fixture"),
            }
        }

        fn reply(fixture: &Value, op: &str) -> Reply {
            fixture["full"][op].as_object().cloned().unwrap_or_default()
        }

        fn last_call(&self) -> Call {
            self.calls
                .lock()
                .expect("calls lock")
                .last()
                .cloned()
                .expect("last call")
        }
    }

    #[async_trait]
    impl GameIO for RecordingIo {
        async fn send(
            &self,
            op: &str,
            fields: Option<Fields>,
            wait_ms: Option<u64>,
            _cancellation: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            self.calls.lock().expect("calls lock").push(Call {
                method: "send",
                op: op.to_owned(),
                fields,
                wait_ms,
            });
            Ok(Self::reply(&self.send_fixture, op))
        }

        async fn query(
            &self,
            query: &str,
            fields: Option<Fields>,
            _cancellation: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            self.calls.lock().expect("calls lock").push(Call {
                method: "query",
                op: query.to_owned(),
                fields,
                wait_ms: None,
            });
            Ok(Self::reply(&self.query_fixture, query))
        }

        async fn run_ps(
            &self,
            _script: &str,
            _cancellation: &CancellationToken,
        ) -> Result<String, GameIoError> {
            Err(GameIoError::new("离线不可用"))
        }

        async fn sleep(
            &self,
            _ms: u64,
            _cancellation: &CancellationToken,
        ) -> Result<(), GameIoError> {
            Ok(())
        }

        fn now(&self) -> f64 {
            0.0
        }
    }

    fn call(method: &'static str, op: &str, fields: Value, wait_ms: Option<u64>) -> Call {
        Call {
            method,
            op: op.to_owned(),
            fields: fields.as_object().cloned(),
            wait_ms,
        }
    }

    #[tokio::test]
    async fn send_methods_forward_the_op_and_typed_fields_and_return_the_narrowed_reply() {
        let io = std::sync::Arc::new(RecordingIo::new());
        let cancel = CancellationToken::new();
        let client = create_game_client(io.as_ref(), &cancel);

        let pos = client.pos().await.expect("pos");
        assert_eq!(pos.map, Some(101));
        assert_eq!(io.last_call(), call("send", "pos", Value::Null, None));

        let collision = client.collision().await.expect("collision");
        assert_eq!(collision.layers.len(), 2);
        assert_eq!(io.last_call(), call("send", "collision", Value::Null, None));

        let entities = client.entities("Event", Some(50)).await.expect("entities");
        assert_eq!(entities.entities.len(), 4);
        assert_eq!(
            io.last_call(),
            call("send", "entities", json!({"kind":"Event","max":50}), None)
        );

        let cells = client.cells(Some(4), Some([12, 8])).await.expect("cells");
        assert_eq!(cells.center, Some([12, 8]));
        assert_eq!(
            io.last_call(),
            call("send", "cells", json!({"r":4,"at":[12,8]}), None)
        );

        let walked = client
            .walkpath(
                &[[12, 8], [12, 9]],
                Some(WalkpathOptions {
                    timeout_ms: Some(5000),
                    blocked_ms: Some(400),
                    turn_lead: Some(0.5),
                    goal: Some([12, 9]),
                    label: Some("去测试格".to_owned()),
                }),
            )
            .await
            .expect("walkpath");
        assert_eq!(walked.reason.as_deref(), Some("blocked"));
        assert_eq!(walked.next, Some([13, 8]));
        assert_eq!(
            io.last_call(),
            call(
                "send",
                "walkpath",
                json!({"path":[[12,8],[12,9]],"timeoutMs":5000,"blockedMs":400,"turnLead":0.5,"goal":[12,9],"label":"去测试格"}),
                None,
            )
        );

        let walk = client.walk([12, 8], Some(12_000)).await.expect("walk");
        assert!(walk.ok);
        assert_eq!(
            io.last_call(),
            call("send", "walk", json!({"to":[12,8],"timeout":12_000}), None,)
        );

        let wait = client.wait(None, None).await.expect("wait");
        assert_eq!(wait.pos.map(|pos| pos.dialog), Some(true));
        assert_eq!(
            io.last_call(),
            call("send", "wait", json!({"timeout":30_000}), None)
        );

        let patient_wait = client.wait(Some(30_000), Some(40_000)).await.expect("wait");
        assert_eq!(patient_wait.pos.map(|pos| pos.dialog), Some(true));
        assert_eq!(
            io.last_call(),
            call("send", "wait", json!({"timeout":30_000}), Some(40_000),)
        );

        let keys = client
            .keys(
                &["Enter".to_owned(), "Down".to_owned()],
                Some(KeysOptions {
                    gap: Some(50),
                    via: Some("game".to_owned()),
                }),
            )
            .await
            .expect("keys");
        assert_eq!(keys.sent, Some(3));
        assert_eq!(
            io.last_call(),
            call(
                "send",
                "keys",
                json!({"keys":["Enter","Down"],"gap":50,"via":"game"}),
                None,
            )
        );

        let hold = client.hold("PadL1", true, Some(2500)).await.expect("hold");
        assert!(hold.ok);
        assert_eq!(
            io.last_call(),
            call(
                "send",
                "hold",
                json!({"key":"PadL1","down":true,"ms":2500}),
                None,
            )
        );

        let stop = client.stop().await.expect("stop");
        assert!(stop.ok);
        assert_eq!(io.last_call(), call("send", "stop", json!({}), None));

        let story = client
            .story(Some(StoryOptions {
                page_ms: Some(2000),
                timeout: Some(60_000),
            }))
            .await
            .expect("story");
        assert_eq!(story.pages, 5);
        assert_eq!(
            io.last_call(),
            call(
                "send",
                "story",
                json!({"pageMs":2000,"timeout":60_000}),
                None,
            )
        );

        let route = client.route([13, 9], Some(false)).await.expect("route");
        assert_eq!(route.tries.used.as_deref(), Some("theirs"));
        assert_eq!(
            io.last_call(),
            call(
                "send",
                "route",
                json!({"to":[13,9],"collision":false}),
                None,
            )
        );

        let status = client.status().await.expect("status");
        assert!(status.game_buttons);
        assert_eq!(io.last_call(), call("send", "status", Value::Null, None));

        let leave = client.leave().await.expect("leave");
        assert_eq!(leave.presses, Some(2));
        assert_eq!(leave.pos.and_then(|pos| pos.map), Some(41));
        assert_eq!(
            io.last_call(),
            call("send", "leave", json!({}), Some(30_000))
        );

        let battle = client.battle(None).await.expect("battle");
        assert_eq!(battle.presses, Some(12));
        assert_eq!(battle.seconds, Some(8.5));
        assert_eq!(
            io.last_call(),
            call("send", "battle", json!({"timeout":180_000}), Some(200_000),)
        );
    }

    #[tokio::test]
    async fn query_methods_forward_the_query_and_return_the_narrowed_reply() {
        let io = std::sync::Arc::new(RecordingIo::new());
        let cancel = CancellationToken::new();
        let client = create_game_client(io.as_ref(), &cancel);

        let sample = client.sample().await.expect("sample");
        assert_eq!(sample.user.and_then(|user| user.map_id), Some(101));
        assert_eq!(io.last_call().op, "sample");

        let items = client.items().await.expect("items");
        assert_eq!(items.normal[0].name.as_deref(), Some("测试药"));
        assert_eq!(io.last_call().op, "items");

        let battlemenu = client.battlemenu().await.expect("battlemenu");
        assert_eq!(battlemenu.actor.as_deref(), Some("角色甲"));
        assert_eq!(io.last_call().op, "battlemenu");

        let encounters = client.encounters().await.expect("encounters");
        assert_eq!(encounters.monster_set, Some(3));
        assert_eq!(io.last_call().op, "encounters");

        let bestiary = client.bestiary().await.expect("bestiary");
        assert_eq!(bestiary[0].group, Some(12));
        assert_eq!(io.last_call().op, "bestiary");

        let achievements = client.achievements().await.expect("achievements");
        assert_eq!(achievements.save.and_then(|save| save.save_count), Some(4));
        assert_eq!(io.last_call().op, "achievements");

        let treasureflags = client.treasureflags().await.expect("treasureflags");
        assert_eq!(treasureflags.flags.get(&12), Some(&Some(true)));
        assert_eq!(io.last_call().op, "treasureflags");

        let scenarioflags = client.scenarioflags().await.expect("scenarioflags");
        assert_eq!(scenarioflags.flags.get("ScenarioFlag1[0]"), Some(&1));
        assert_eq!(scenarioflags.variables.get("ScenarioVariable[0]"), Some(&3));
        assert_eq!(io.last_call().op, "scenarioflags");

        let vehicles = client.vehicles().await.expect("vehicles");
        assert_eq!(vehicles.list[1].type_name.as_deref(), Some("YellowChocobo"));
        assert_eq!(io.last_call().op, "vehicles");

        let bluemagic = client.bluemagic().await.expect("bluemagic");
        assert_eq!(
            bluemagic.learned.expect("learned")[0].name.as_deref(),
            Some("测试青魔法")
        );
        assert_eq!(io.last_call().op, "bluemagic");

        let menu = client.menu().await.expect("menu");
        assert_eq!(menu.magic.and_then(|magic| magic.selected_id), Some(301));
        assert_eq!(io.last_call().op, "menu");

        let saveui = client.saveui().await.expect("saveui");
        assert_eq!(saveui.slots, vec![21, 22, 1, 2, 20]);
        assert_eq!(io.last_call().op, "saveui");

        let shop = client.shop().await.expect("shop");
        assert_eq!(shop.trade.and_then(|trade| trade.price), Some(1000));
        assert_eq!(io.last_call().op, "shop");

        let textinput = client.textinput().await.expect("textinput");
        assert!(textinput.fields[0].focused);
        assert_eq!(io.last_call().op, "textinput");

        let title = client.title().await.expect("title");
        assert_eq!(title.commands[1].name.as_deref(), Some("测试读取"));
        assert_eq!(io.last_call().op, "title");

        let gameover = client.gameover().await.expect("gameover");
        assert_eq!(
            gameover
                .autosave
                .and_then(|autosave| autosave.label)
                .as_deref(),
            Some("自动保存")
        );
        assert_eq!(io.last_call().op, "gameover");

        let config = client.config().await.expect("config").expect("config body");
        assert_eq!(config.battle_mode, Some(BattleMode::Wait));
        assert_eq!(io.last_call().op, "config");

        let monsters = client.monsters().await.expect("monsters");
        assert_eq!(monsters[0].number, Some(12));
        assert_eq!(io.last_call().op, "monsters");

        for call in io.calls.lock().expect("calls lock").iter() {
            assert_eq!(call.fields, None);
        }
    }

    #[tokio::test]
    async fn a_client_method_makes_exactly_one_call_and_never_retries() {
        let io = std::sync::Arc::new(RecordingIo::new());
        let cancel = CancellationToken::new();
        let client = create_game_client(io.as_ref(), &cancel);
        client.pos().await.expect("pos");
        assert_eq!(io.calls.lock().expect("calls lock").len(), 1);
    }
}
