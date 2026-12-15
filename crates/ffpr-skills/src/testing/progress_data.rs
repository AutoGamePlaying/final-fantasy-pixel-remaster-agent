//! Invented progress data shared by the progress tests: a small profile JSON under
//! `test/fixtures/skills/progress/profiles` and matching achievement master rows, account entries
//! and a save. No real achievement, monster or place name is used.
//!
//! Corresponds to TypeScript `test/skills/progress/data.ts`.

use std::path::PathBuf;

use ffpr_data::shared::Env;
use serde_json::{Map, Value, json};

use crate::progress::profiles::{GameProfile, read_profile};

/// Root directory containing `profiles/<ffN>.json` fixtures for progress tests.
pub fn profile_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("test")
        .join("fixtures")
        .join("skills")
        .join("progress")
}

/// Loads the invented `ff5` fixture profile from [`profile_root`].
pub async fn load_profile() -> Result<GameProfile, String> {
    let env = Env::from_pairs([("FFPR_DEPS", profile_root().to_string_lossy().into_owned())]);
    let read = read_profile("ff5", &env)
        .await
        .map_err(|error| error.to_string())?;
    if let Some(message) = read.message {
        return Err(message);
    }
    Ok(read.profile)
}

/// Invented achievement master rows matching the `ff5` fixture profile.
pub fn defs() -> Value {
    json!([
        {
            "id": 1,
            "api": "scenario_1",
            "type": 1,
            "typeName": "Scenario",
            "value": 1,
            "condition": 6,
            "platform": 1,
        },
        {
            "id": 2,
            "api": "scenario_2",
            "type": 1,
            "typeName": "Scenario",
            "value": 1,
            "condition": 7,
            "platform": 1,
        },
        {
            "id": 3,
            "api": "chest_2",
            "type": 8,
            "typeName": "ChestComplete",
            "value": 2,
            "condition": 0,
            "platform": 1,
        },
        {
            "id": 4,
            "api": "chest_5",
            "type": 8,
            "typeName": "ChestComplete",
            "value": 5,
            "condition": 0,
            "platform": 1,
        },
        {
            "id": 5,
            "api": "picture_2",
            "type": 4,
            "typeName": "PictureBookComplete",
            "value": 2,
            "condition": 0,
            "platform": 1,
        },
        {
            "id": 6,
            "api": "kill_50",
            "type": 3,
            "typeName": "MonsterSubjugationCount",
            "value": 50,
            "condition": 0,
            "platform": 1,
        },
        {
            "id": 7,
            "api": "level_10",
            "type": 6,
            "typeName": "MemberLevel",
            "value": 10,
            "condition": 0,
            "platform": 1,
        },
        {
            "id": 8,
            "api": "job_1",
            "type": 19,
            "typeName": "JobMasters",
            "value": 1,
            "condition": 0,
            "platform": 1,
        },
        {
            "id": 9,
            "api": "all_achievement",
            "type": 9,
            "typeName": "AllComplete",
            "value": 11,
            "condition": 0,
            "platform": 1,
        },
        {
            "id": 10,
            "api": "total_gil",
            "type": 18,
            "typeName": "SlotTotalGil",
            "value": 100,
            "condition": 0,
            "platform": 1,
        },
        {
            "id": 11,
            "api": "hidden_2",
            "type": 15,
            "typeName": "HiddenItems",
            "value": 1,
            "condition": 0,
            "platform": 1,
        },
        {
            "id": 12,
            "api": "chest_2",
            "type": 8,
            "typeName": "ChestComplete",
            "value": 99,
            "condition": 0,
            "platform": 2,
        },
    ])
}

/// Invented account-layer achievement rows matching the `ff5` fixture profile.
pub fn account() -> Value {
    json!([
        { "api": "all_achievement", "achieved": true, "current": 0, "max": 0 },
        { "api": "scenario_1", "achieved": true, "current": 1, "max": 1 },
        { "api": "scenario_2", "achieved": false, "current": 0, "max": 1 },
        { "api": "chest_2", "achieved": true, "current": 2, "max": 2 },
        { "api": "picture_2", "achieved": true, "current": 3, "max": 2 },
        { "api": "kill_50", "achieved": false, "current": 60, "max": 50 },
        { "api": "total_gil", "achieved": true, "current": 150, "max": 100 },
    ])
}

/// Invented save-layer achievement payload matching the `ff5` fixture profile.
pub fn save() -> Value {
    json!({
        "playTime": 2 * 3600 + 3 * 60 + 4,
        "saveCount": 7,
        "gil": 1234,
        "totalGil": 150,
        "kills": 60,
        "battles": 50,
        "chests": 2,
        "openChestCount": 2,
        "hiddenItems": 1,
        "treasure": [
            { "area": 1, "name": "测试神殿", "type": 1, "total": 4, "open": 2 },
            { "area": 12, "name": "测试城", "type": 1, "total": 3, "open": 1 },
            { "area": 12, "name": "测试城", "type": 2, "total": 2, "open": 1 },
            { "area": 55, "name": "测试封印之间", "type": 2, "total": 1, "open": 0 },
            { "area": 71, "name": "测试塔", "type": 1, "total": 4, "open": 2 },
            { "area": 24, "name": "测试城二", "type": 1, "total": 5, "open": 0 },
            { "area": 80, "name": "普通地点", "type": 1, "total": 4, "open": 3 },
        ],
        "members": [
            {
                "id": 1,
                "name": "测试甲",
                "level": 8,
                "jobs": [
                    { "id": 1, "level": 3, "mastered": true },
                    { "id": 2, "level": 1, "mastered": false },
                ],
            },
            {
                "id": 2,
                "name": "测试乙",
                "level": 12,
                "jobs": [
                    { "id": 1, "level": 2, "mastered": true },
                    { "id": 3, "level": 1, "mastered": null },
                ],
            },
        ],
        "releasedJobs": [1, 2, 3],
        "flags": { "6": [1, 0, 0, 0], "7": [0, 0, 0, 0] },
    })
}

/// Optional overrides for [`reply`]. `None` keeps the default fixture section (or omits `treasure`,
/// and defaults `bestiary` to `null`).
#[derive(Debug, Default, Clone)]
pub struct ReplyOverrides {
    pub defs: Option<Value>,
    pub account: Option<Value>,
    pub save: Option<Value>,
    pub treasure: Option<Value>,
    pub bestiary: Option<Value>,
}

/// Builds one raw `achievements` query reply as the bridge sends it.
pub fn reply(overrides: ReplyOverrides) -> Value {
    let mut achievements = Map::new();
    achievements.insert("defs".to_owned(), overrides.defs.unwrap_or_else(defs));
    achievements.insert(
        "account".to_owned(),
        overrides.account.unwrap_or_else(account),
    );
    achievements.insert("save".to_owned(), overrides.save.unwrap_or_else(save));
    if let Some(treasure) = overrides.treasure {
        achievements.insert("treasure".to_owned(), treasure);
    }
    achievements.insert(
        "bestiary".to_owned(),
        overrides.bestiary.unwrap_or(Value::Null),
    );
    let mut root = Map::new();
    root.insert("ok".to_owned(), Value::Bool(true));
    root.insert("achievements".to_owned(), Value::Object(achievements));
    Value::Object(root)
}

/// Builds the default raw `achievements` query reply with no overrides.
pub fn default_reply() -> Value {
    reply(ReplyOverrides::default())
}

#[cfg(test)]
pub(crate) mod fake_io {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use async_trait::async_trait;
    use ffpr_io::{Fields, GameIO, GameIoError, Reply};
    use serde_json::Value;
    use tokio_util::sync::CancellationToken;

    type QueryFn = Box<dyn Fn() -> Result<Reply, GameIoError> + Send + Sync>;

    pub(crate) enum QueryStep {
        Reply(Reply),
        Error(String),
        Fn(QueryFn),
    }

    impl QueryStep {
        pub(crate) fn value(value: Value) -> Self {
            Self::Reply(value.as_object().cloned().unwrap_or_default())
        }

        pub(crate) fn error(message: impl Into<String>) -> Self {
            Self::Error(message.into())
        }

        pub(crate) fn func(
            f: impl Fn() -> Result<Reply, GameIoError> + Send + Sync + 'static,
        ) -> Self {
            Self::Fn(Box::new(f))
        }

        fn eval(&self) -> Result<Reply, GameIoError> {
            match self {
                Self::Reply(reply) => Ok(reply.clone()),
                Self::Error(message) => Err(GameIoError::new(message.clone())),
                Self::Fn(func) => func(),
            }
        }
    }

    struct Slot {
        steps: Vec<QueryStep>,
        repeat: bool,
        index: usize,
    }

    #[derive(Debug, Clone, PartialEq)]
    pub(crate) struct QueryCall {
        pub(crate) q: String,
        pub(crate) fields: Option<Fields>,
    }

    /// Minimal scripted `GameIO` for progress unit tests, mirroring `test/fixtures/io/fake-pilot.ts`.
    pub(crate) struct FakeQueryIo {
        calls: Mutex<Vec<QueryCall>>,
        queries: Mutex<HashMap<String, Slot>>,
        clock: Mutex<u64>,
    }

    impl FakeQueryIo {
        pub(crate) fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                queries: Mutex::new(HashMap::new()),
                clock: Mutex::new(0),
            }
        }

        pub(crate) fn on_query(self, q: &str, step: QueryStep) -> Self {
            self.queries.lock().expect("queries lock").insert(
                q.to_owned(),
                Slot {
                    steps: vec![step],
                    repeat: true,
                    index: 0,
                },
            );
            self
        }

        pub(crate) fn on_query_seq(self, q: &str, steps: Vec<QueryStep>) -> Self {
            self.queries.lock().expect("queries lock").insert(
                q.to_owned(),
                Slot {
                    steps,
                    repeat: false,
                    index: 0,
                },
            );
            self
        }

        pub(crate) fn calls(&self) -> Vec<QueryCall> {
            self.calls.lock().expect("calls lock").clone()
        }
    }

    #[async_trait]
    impl GameIO for FakeQueryIo {
        async fn send(
            &self,
            op: &str,
            _fields: Option<Fields>,
            _wait_ms: Option<u64>,
            _cancellation: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            Err(GameIoError::new(format!(
                "假 pilot 没有注册 op「{op}」的回答"
            )))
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
            self.calls.lock().expect("calls lock").push(QueryCall {
                q: query.to_owned(),
                fields,
            });
            let mut queries = self.queries.lock().expect("queries lock");
            let Some(slot) = queries.get_mut(query) else {
                return Err(GameIoError::new(format!(
                    "假 pilot 没有注册 query「{query}」的回答"
                )));
            };
            let Some(step) = slot.steps.get(slot.index) else {
                return Err(GameIoError::new(format!(
                    "假 pilot 的query「{query}」没有更多回答"
                )));
            };
            let result = step.eval();
            if !slot.repeat {
                slot.index += 1;
            }
            result
        }

        async fn run_ps(
            &self,
            _script: &str,
            _cancellation: &CancellationToken,
        ) -> Result<String, GameIoError> {
            Err(GameIoError::new("假 pilot 没有注册 runPs 的回答"))
        }

        async fn sleep(
            &self,
            ms: u64,
            cancellation: &CancellationToken,
        ) -> Result<(), GameIoError> {
            if cancellation.is_cancelled() {
                return Err(GameIoError::new("操作已取消"));
            }
            *self.clock.lock().expect("clock lock") += ms;
            Ok(())
        }

        fn now(&self) -> f64 {
            *self.clock.lock().expect("clock lock") as f64
        }
    }
}
