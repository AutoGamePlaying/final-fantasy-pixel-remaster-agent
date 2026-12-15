//! Final chapter-goal verification against the ending event's writes and live scenario flags.
//!
//! Corresponds to TypeScript `src/runner/goal.ts` (`docs/rust-plan.md` §2).

use ffpr_data::{EventFlagWrite, StoryEventSelector, flag_graph_nodes, flag_key};
use ffpr_io::{GameIO, ScenarioFlags, parse_scenario_flags};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::plan::ChapterPlan;
use crate::station::RunnerContext;

/// Outcome status of [`verify_chapter_goal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChapterGoalStatus {
    Met,
    Unmet,
    Unavailable,
}

impl ChapterGoalStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Met => "met",
            Self::Unmet => "unmet",
            Self::Unavailable => "unavailable",
        }
    }
}

impl std::fmt::Display for ChapterGoalStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured result of checking the chapter's ending event flags against live `scenarioflags`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterGoalCheck {
    pub status: ChapterGoalStatus,
    pub detail: String,
}

async fn read_scenario_flags(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<ScenarioFlags, String> {
    let reply = io
        .query("scenarioflags", None, cancel)
        .await
        .map_err(|error| error.to_string())?;
    parse_scenario_flags(&Value::Object(reply)).map_err(|error| error.to_string())
}

fn expected_writes<'a>(
    plan: &ChapterPlan,
    context: &'a RunnerContext<'_>,
) -> Vec<&'a EventFlagWrite> {
    let Some(end) = plan.end_event.as_ref() else {
        return Vec::new();
    };
    let Some(graph) = context.graph else {
        return Vec::new();
    };
    let selector = StoryEventSelector {
        map_id: end.map_id,
        file: end.file.clone(),
        entity_id: end.entity_id,
    };
    let nodes = flag_graph_nodes(graph, &selector);
    if nodes.len() != 1 {
        return Vec::new();
    }
    let mut writes: Vec<(String, &'a EventFlagWrite)> = Vec::new();
    for write in &nodes[0].writes {
        if !write.value {
            continue;
        }
        let key = flag_key(&write.flag, write.index);
        if let Some((_, existing)) = writes
            .iter_mut()
            .find(|(existing_key, _)| existing_key == &key)
        {
            *existing = write;
        } else {
            writes.push((key, write));
        }
    }
    writes.into_iter().map(|(_, write)| write).collect()
}

/// Completion is never inferred from station statuses alone. Missing graph data, an unsupported
/// bridge query and an unreadable flag are all "unavailable", not a successful verification.
pub async fn verify_chapter_goal(
    context: &RunnerContext<'_>,
    plan: &ChapterPlan,
    cancel: &CancellationToken,
) -> ChapterGoalCheck {
    let Some(end) = plan.end_event.as_ref() else {
        return ChapterGoalCheck {
            status: ChapterGoalStatus::Unavailable,
            detail: "计划没有写 endEvent".to_owned(),
        };
    };
    let Some(graph) = context.graph else {
        return ChapterGoalCheck {
            status: ChapterGoalStatus::Unavailable,
            detail: "没有旗标图".to_owned(),
        };
    };
    let selector = StoryEventSelector {
        map_id: end.map_id,
        file: end.file.clone(),
        entity_id: end.entity_id,
    };
    let end_nodes = flag_graph_nodes(graph, &selector);
    if end_nodes.len() != 1 {
        return ChapterGoalCheck {
            status: ChapterGoalStatus::Unavailable,
            detail: format!("收尾事件在旗标图里对应 {} 个节点", end_nodes.len()),
        };
    }
    let expected = expected_writes(plan, context);
    if expected.is_empty() {
        return ChapterGoalCheck {
            status: ChapterGoalStatus::Unavailable,
            detail: "收尾事件没有可核对的置位旗标".to_owned(),
        };
    }
    let current = match read_scenario_flags(context.io, cancel).await {
        Ok(flags) => flags,
        Err(error) => {
            return ChapterGoalCheck {
                status: ChapterGoalStatus::Unavailable,
                detail: format!("读 scenarioflags 失败：{error}"),
            };
        }
    };
    if !current.ready {
        return ChapterGoalCheck {
            status: ChapterGoalStatus::Unavailable,
            detail: "scenarioflags 尚未就绪或旧版桥插件不支持".to_owned(),
        };
    }
    let mut missing = Vec::new();
    let mut unreadable = Vec::new();
    for write in &expected {
        let key = flag_key(&write.flag, write.index);
        match current.flags.get(&key) {
            None => unreadable.push(key),
            Some(&value) if value != 1 => missing.push(format!("{key}（当前 {value}）")),
            Some(_) => {}
        }
    }
    let name = end_nodes
        .first()
        .map(|node| node.object_name.as_str())
        .unwrap_or("收尾事件");
    if !unreadable.is_empty() {
        return ChapterGoalCheck {
            status: ChapterGoalStatus::Unavailable,
            detail: format!("scenarioflags 没有返回 {}", unreadable.join("、")),
        };
    }
    if !missing.is_empty() {
        return ChapterGoalCheck {
            status: ChapterGoalStatus::Unmet,
            detail: format!("「{name}」应置位的 {} 未置位", missing.join("、")),
        };
    }
    let keys: Vec<String> = expected
        .iter()
        .map(|write| flag_key(&write.flag, write.index))
        .collect();
    ChapterGoalCheck {
        status: ChapterGoalStatus::Met,
        detail: format!("「{name}」的 {} 已置位", keys.join("、")),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::PoisonError;

    use async_trait::async_trait;
    use ffpr_data::FlagGraph;
    use ffpr_io::{Fields, GameIO, GameIoError, Reply};
    use serde_json::{Map, json};
    use tokio_util::sync::CancellationToken;

    use crate::progress::test_helpers::chapter_one;
    use crate::station::{RunnerContextInput, create_runner_context};
    use crate::testing::chapter_fake_game::{
        ChapterFakeIo, ChapterGameOptions, create_chapter_game,
    };
    use crate::testing::chapter_helpers::TestLog;

    use super::{ChapterGoalStatus, verify_chapter_goal};

    struct ScenarioFlagsOverrideIo<'a> {
        inner: &'a ChapterFakeIo,
        reply: Result<Reply, String>,
    }

    #[async_trait]
    impl GameIO for ScenarioFlagsOverrideIo<'_> {
        async fn send(
            &self,
            op: &str,
            fields: Option<Fields>,
            wait_ms: Option<u64>,
            cancellation: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            self.inner.send(op, fields, wait_ms, cancellation).await
        }

        async fn query(
            &self,
            query: &str,
            fields: Option<Fields>,
            cancellation: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            if query == "scenarioflags" {
                return self.reply.clone().map_err(GameIoError::new);
            }
            self.inner.query(query, fields, cancellation).await
        }

        async fn run_ps(
            &self,
            script: &str,
            cancellation: &CancellationToken,
        ) -> Result<String, GameIoError> {
            self.inner.run_ps(script, cancellation).await
        }

        async fn sleep(
            &self,
            ms: u64,
            cancellation: &CancellationToken,
        ) -> Result<(), GameIoError> {
            self.inner.sleep(ms, cancellation).await
        }

        fn now(&self) -> f64 {
            self.inner.now()
        }
    }

    #[tokio::test]
    async fn verify_chapter_goal_handles_missing_metadata_and_live_flag_states() {
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            encounter_every_steps: Some(0.0),
            ..Default::default()
        })
        .expect("chapter game");
        let graph = game
            .graph
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let log = TestLog::new();

        // Missing endEvent
        let mut no_end = chapter_one();
        no_end.end_event = None;
        let mut input = RunnerContextInput::new(&game.io, game.data.as_ref(), &log);
        input.graph = Some(&graph);
        let context = create_runner_context(input);
        let check = verify_chapter_goal(&context, &no_end, &cancel).await;
        assert_eq!(check.status, ChapterGoalStatus::Unavailable);
        assert_eq!(check.detail, "计划没有写 endEvent");

        // Missing graph
        let no_graph_ctx =
            create_runner_context(RunnerContextInput::new(&game.io, game.data.as_ref(), &log));
        let check = verify_chapter_goal(&no_graph_ctx, &chapter_one(), &cancel).await;
        assert_eq!(check.status, ChapterGoalStatus::Unavailable);
        assert_eq!(check.detail, "没有旗标图");

        // Empty graph -> 0 matching nodes
        let empty_graph = FlagGraph {
            nodes: Vec::new(),
            edges: Vec::new(),
            bindings: Vec::new(),
            issues: Vec::new(),
            layer_stats: Vec::new(),
        };
        let mut empty_input = RunnerContextInput::new(&game.io, game.data.as_ref(), &log);
        empty_input.graph = Some(&empty_graph);
        let empty_ctx = create_runner_context(empty_input);
        let check = verify_chapter_goal(&empty_ctx, &chapter_one(), &cancel).await;
        assert_eq!(check.status, ChapterGoalStatus::Unavailable);
        assert!(check.detail.contains("对应 0 个节点"));

        // Query error
        let err_io = ScenarioFlagsOverrideIo {
            inner: &game.io,
            reply: Err("桥断开".to_owned()),
        };
        let mut err_input = RunnerContextInput::new(&err_io, game.data.as_ref(), &log);
        err_input.graph = Some(&graph);
        let err_ctx = create_runner_context(err_input);
        let check = verify_chapter_goal(&err_ctx, &chapter_one(), &cancel).await;
        assert_eq!(check.status, ChapterGoalStatus::Unavailable);
        assert!(check.detail.contains("读 scenarioflags 失败：桥断开"));

        // Unreadable flag (missing key)
        let missing_key_io = ScenarioFlagsOverrideIo {
            inner: &game.io,
            reply: Ok(Map::from_iter([
                ("ok".to_owned(), json!(true)),
                (
                    "scenarioflags".to_owned(),
                    json!({ "ready": true, "flags": {}, "total": 0 }),
                ),
            ])),
        };
        let mut missing_input = RunnerContextInput::new(&missing_key_io, game.data.as_ref(), &log);
        missing_input.graph = Some(&graph);
        let missing_ctx = create_runner_context(missing_input);
        let check = verify_chapter_goal(&missing_ctx, &chapter_one(), &cancel).await;
        assert_eq!(check.status, ChapterGoalStatus::Unavailable);
        assert!(check.detail.contains("ScenarioFlag1[1]"));

        // Unmet (flag == 0)
        let unmet_io = ScenarioFlagsOverrideIo {
            inner: &game.io,
            reply: Ok(Map::from_iter([
                ("ok".to_owned(), json!(true)),
                (
                    "scenarioflags".to_owned(),
                    json!({ "ready": true, "flags": { "ScenarioFlag1[1]": 0 }, "total": 1 }),
                ),
            ])),
        };
        let mut unmet_input = RunnerContextInput::new(&unmet_io, game.data.as_ref(), &log);
        unmet_input.graph = Some(&graph);
        let unmet_ctx = create_runner_context(unmet_input);
        let check = verify_chapter_goal(&unmet_ctx, &chapter_one(), &cancel).await;
        assert_eq!(check.status, ChapterGoalStatus::Unmet);
        assert!(check.detail.contains("ScenarioFlag1[1]（当前 0）"));

        // Met (flag == 1)
        let met_io = ScenarioFlagsOverrideIo {
            inner: &game.io,
            reply: Ok(Map::from_iter([
                ("ok".to_owned(), json!(true)),
                (
                    "scenarioflags".to_owned(),
                    json!({ "ready": true, "flags": { "ScenarioFlag1[1]": 1 }, "total": 1 }),
                ),
            ])),
        };
        let mut met_input = RunnerContextInput::new(&met_io, game.data.as_ref(), &log);
        met_input.graph = Some(&graph);
        let met_ctx = create_runner_context(met_input);
        let check = verify_chapter_goal(&met_ctx, &chapter_one(), &cancel).await;
        assert_eq!(check.status, ChapterGoalStatus::Met);
        assert_eq!(check.detail, "「测试营地首领」的 ScenarioFlag1[1] 已置位");
    }
}
