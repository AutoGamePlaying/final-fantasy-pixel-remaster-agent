//! Parity dump for the `plan-gate` layer (`docs/rust-plan.md` §3, R4): the full submit check in
//! the exact order used by `submit_chapter_plan` (`src/host/dsh/planning.ts`) — structural
//! validation (`validate_chapter_plan`) -> static data gate (`check_plan_against_data`) ->
//! fake-game pre-run (`SimChapterPreflight`) -> isolated save.
//!
//! Corresponds to TypeScript `src/host/cli/parity/plan-gate.ts` (task 145).
//!
//! Time normalization: `PreflightResult.duration_ms` is wall-clock time and is omitted; station
//! `ms` values come from the fake game's deterministic clock and stay.

use std::path::Path;
use std::sync::Arc;

use anyhow::{anyhow, bail};
use ffpr_data::parity::to_canonical_json;
use ffpr_data::shared::{Env, deps_dir};
use ffpr_data::{FlagGraph, GameData, load_flag_graph, load_game_data};
use ffpr_planner::chapters::chapter_by_number;
use ffpr_planner::facts::{ChapterFlagRange, chapter_flag_range};
use ffpr_planner::gate::{
    GateOptions, GateProblem, GateResult, GateSeverity, PreflightGoalResult, PreflightRequest,
    PreflightResult, PreflightStationResult, check_plan_against_data, clarify_preflight_text,
    format_gate_problem,
};
use ffpr_planner::guide::{load_guide, read_guide_aliases};
use ffpr_runner::{ChapterPlanStore, is_chapter_plan, validate_chapter_plan};
use serde::Serialize;
use serde_json::Value;
use tokio::fs;
use tokio_util::sync::CancellationToken;

use crate::cli::{ExecuteMode, GameKey};
use crate::parity_chapter_sim::isolate_run_dir;
use crate::planning::{
    chapter_start_flags_from_range, deserialize_chapter_plan, execute_label, problem_lines,
    warning_section,
};
use crate::preflight::{
    LoadPreflightStartOptions, SimChapterPreflight, SimChapterPreflightOptions,
    load_preflight_start,
};

/// `PreflightResult` without wall-clock `durationMs`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParityPreflightResult {
    pub ok: bool,
    pub stations: Vec<PreflightStationResult>,
    pub goal: PreflightGoalResult,
    pub problems: Vec<String>,
    pub warnings: Vec<String>,
    pub timeout: bool,
}

impl From<PreflightResult> for ParityPreflightResult {
    fn from(result: PreflightResult) -> Self {
        Self {
            ok: result.ok,
            stations: result.stations,
            goal: result.goal,
            problems: result.problems,
            warnings: result.warnings,
            timeout: result.timeout,
        }
    }
}

/// Structural validation step output in the `plan-gate` parity payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanGateFormatStep {
    pub ok: bool,
    pub problems: Vec<String>,
    /// Model-facing rejection text, or `None` (`null`) when this step passed.
    pub text: Option<String>,
}

/// Static data-gate step output in the `plan-gate` parity payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanGateDataStep {
    pub ok: Option<bool>,
    pub result: Option<GateResult>,
    /// Model-facing rejection or load-error text, or `None` (`null`) when passed/skipped.
    pub text: Option<String>,
}

/// Fake-game preflight step output in the `plan-gate` parity payload.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanGatePreflightStep {
    pub ok: Option<bool>,
    pub result: Option<ParityPreflightResult>,
    /// Model-facing rejection or error text, or `None` (`null`) when passed/skipped.
    pub text: Option<String>,
}

/// Complete `plan-gate` parity payload mirroring `PlanGateLayer` in `plan-gate.ts`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanGateLayer {
    pub game: String,
    pub accepted: bool,
    /// Final model-facing text, after the same `clarify_preflight_text` step as the tool wrapper.
    pub text: String,
    /// Static data-gate warnings plus pre-run warnings, in submit order.
    pub warnings: Vec<String>,
    pub format: PlanGateFormatStep,
    pub data: PlanGateDataStep,
    pub preflight: PlanGatePreflightStep,
}

fn skipped_data() -> PlanGateDataStep {
    PlanGateDataStep {
        ok: None,
        result: None,
        text: None,
    }
}

fn skipped_preflight() -> PlanGatePreflightStep {
    PlanGatePreflightStep {
        ok: None,
        result: None,
        text: None,
    }
}

fn rejected_format(game: &str, problems: Vec<String>, text: String) -> PlanGateLayer {
    PlanGateLayer {
        game: game.to_owned(),
        accepted: false,
        text: text.clone(),
        warnings: Vec::new(),
        format: PlanGateFormatStep {
            ok: false,
            problems,
            text: Some(text),
        },
        data: skipped_data(),
        preflight: skipped_preflight(),
    }
}

async fn read_parity_plan_value(path: &Path) -> anyhow::Result<Value> {
    let body = fs::read_to_string(path)
        .await
        .map_err(|error| anyhow!("读不了章计划 {}：{error}", path.display()))?;
    serde_json::from_str(&body).map_err(|error| anyhow!("读不懂章计划 {}：{error}", path.display()))
}

fn load_gate_inputs(
    game: &str,
    chapter: i64,
    env: &Env,
) -> anyhow::Result<(Arc<GameData>, FlagGraph, Option<ChapterFlagRange>)> {
    if chapter_by_number(chapter).is_none() {
        bail!("没有第 {chapter} 章，只有 1–23 章");
    }
    let data = load_game_data(game, env).map_err(|error| anyhow!("{error}"))?;
    let graph = load_flag_graph(game, env).map_err(|error| anyhow!("{error}"))?;
    let deps = deps_dir(env);
    let guide = load_guide(game, Some(&deps)).map_err(|error| anyhow!("{error}"))?;
    let aliases = read_guide_aliases(game, Some(&deps)).map_err(|error| anyhow!("{error}"))?;
    let flag_range = chapter_flag_range(
        chapter,
        &data,
        guide.guide.as_ref(),
        &aliases.aliases,
        &graph.nodes,
    );
    Ok((data, graph, flag_range))
}

/// Runs the complete `plan-gate` parity layer on one plan file without touching `<deps>/run/`.
pub async fn run_plan_gate_layer(
    game: &str,
    plan_file: &Path,
    env: &Env,
) -> anyhow::Result<PlanGateLayer> {
    let value = read_parity_plan_value(plan_file).await?;
    let validation = validate_chapter_plan(&value);
    if !validation.ok {
        let problems_text = validation
            .problems
            .iter()
            .map(|problem| format!("- {problem}"))
            .collect::<Vec<_>>()
            .join("\n");
        return Ok(rejected_format(
            game,
            validation.problems,
            format!("章计划没有通过结构校验，请改好再交：\n{problems_text}"),
        ));
    }
    if !is_chapter_plan(&value) {
        return Ok(rejected_format(
            game,
            Vec::new(),
            "章计划没有通过结构校验，请改好再交。".to_owned(),
        ));
    }
    let Some(plan) = deserialize_chapter_plan(&value) else {
        return Ok(rejected_format(
            game,
            Vec::new(),
            "章计划没有通过结构校验，请改好再交。".to_owned(),
        ));
    };

    let (data, graph, flag_range) = match load_gate_inputs(game, plan.chapter, env) {
        Ok(parts) => parts,
        Err(error) => {
            let text = format!("取游戏数据做关口失败，计划没有保存：{error}");
            return Ok(PlanGateLayer {
                game: game.to_owned(),
                accepted: false,
                text: text.clone(),
                warnings: Vec::new(),
                format: PlanGateFormatStep {
                    ok: true,
                    problems: Vec::new(),
                    text: None,
                },
                data: PlanGateDataStep {
                    ok: Some(false),
                    result: None,
                    text: Some(text),
                },
                preflight: skipped_preflight(),
            });
        }
    };

    let initial_flags = chapter_start_flags_from_range(flag_range);
    let result = check_plan_against_data(
        &plan,
        &data,
        GateOptions {
            flag_graph: Some(&graph),
            initial_flags: Some(&initial_flags),
        },
    );
    let blocking: Vec<&GateProblem> = result
        .problems
        .iter()
        .filter(|problem| problem.severity == GateSeverity::Reject)
        .collect();
    let static_warnings: Vec<String> = result
        .problems
        .iter()
        .filter(|problem| problem.severity == GateSeverity::Warning)
        .map(format_gate_problem)
        .collect();
    if !result.ok {
        let text = format!(
            "章计划被退回，按下面的问题改好再交：\n{}{}",
            problem_lines(&blocking),
            warning_section(&static_warnings)
        );
        return Ok(PlanGateLayer {
            game: game.to_owned(),
            accepted: false,
            text: text.clone(),
            warnings: static_warnings,
            format: PlanGateFormatStep {
                ok: true,
                problems: Vec::new(),
                text: None,
            },
            data: PlanGateDataStep {
                ok: Some(false),
                result: Some(result),
                text: Some(text),
            },
            preflight: skipped_preflight(),
        });
    }

    let isolated = isolate_run_dir(env).await?;
    let preflight_env = isolated.env.clone();
    let start = match load_preflight_start(LoadPreflightStartOptions {
        game: game.to_owned(),
        chapter: plan.chapter,
        data: Arc::clone(&data),
        env: Some(preflight_env.clone()),
        signal: None,
    })
    .await
    {
        Ok(start) => start,
        Err(error) => {
            let text = format!("章计划没有通过假游戏预跑，计划没有保存：{error}");
            return Ok(PlanGateLayer {
                game: game.to_owned(),
                accepted: false,
                text: text.clone(),
                warnings: static_warnings,
                format: PlanGateFormatStep {
                    ok: true,
                    problems: Vec::new(),
                    text: None,
                },
                data: PlanGateDataStep {
                    ok: Some(true),
                    result: Some(result),
                    text: None,
                },
                preflight: PlanGatePreflightStep {
                    ok: Some(false),
                    result: None,
                    text: Some(text),
                },
            });
        }
    };

    let runner = SimChapterPreflight::new(SimChapterPreflightOptions {
        game: game.to_owned(),
        data: Arc::clone(&data),
        graph: Some(graph),
        env: Some(preflight_env),
        now: None,
    });
    let request = PreflightRequest {
        plan: plan.clone(),
        start,
        timeout_ms: None,
    };
    let preflight = match runner.run_with_token(&request, None).await {
        Ok(preflight) => preflight,
        Err(error) => {
            let text = format!("章计划没有通过假游戏预跑，计划没有保存：{error}");
            return Ok(PlanGateLayer {
                game: game.to_owned(),
                accepted: false,
                text: text.clone(),
                warnings: static_warnings,
                format: PlanGateFormatStep {
                    ok: true,
                    problems: Vec::new(),
                    text: None,
                },
                data: PlanGateDataStep {
                    ok: Some(true),
                    result: Some(result),
                    text: None,
                },
                preflight: PlanGatePreflightStep {
                    ok: Some(false),
                    result: None,
                    text: Some(text),
                },
            });
        }
    };

    let mut warnings = static_warnings;
    warnings.extend(preflight.warnings.iter().cloned());
    let warning_text = warning_section(&warnings);
    let normalized = ParityPreflightResult::from(preflight);
    if !normalized.ok {
        let lines = normalized
            .problems
            .iter()
            .map(|problem| format!("- {problem}"))
            .collect::<Vec<_>>()
            .join("\n");
        let raw = format!(
            "章计划被退回：假游戏预跑没通过，按下面的问题改好再交：\n{lines}{warning_text}"
        );
        let text = if raw.starts_with("章计划被退回：假游戏预跑没通过") {
            clarify_preflight_text(&raw)
        } else {
            raw
        };
        return Ok(PlanGateLayer {
            game: game.to_owned(),
            accepted: false,
            text: text.clone(),
            warnings,
            format: PlanGateFormatStep {
                ok: true,
                problems: Vec::new(),
                text: None,
            },
            data: PlanGateDataStep {
                ok: Some(true),
                result: Some(result),
                text: None,
            },
            preflight: PlanGatePreflightStep {
                ok: Some(false),
                result: Some(normalized),
                text: Some(text),
            },
        });
    }

    let cancel = CancellationToken::new();
    let plan_store_path = isolated.root_dir.join("plan.json");
    let save_result: Result<(), String> = async {
        let mut store = ChapterPlanStore::load(game, Some(&plan_store_path), &cancel)
            .await
            .map_err(|error| error.to_string())?;
        store
            .save(&plan, &cancel)
            .await
            .map_err(|error| error.to_string())
    }
    .await;
    if let Err(error) = save_result {
        let text = format!("章计划通过了检查，但保存失败：{error}");
        return Ok(PlanGateLayer {
            game: game.to_owned(),
            accepted: false,
            text,
            warnings,
            format: PlanGateFormatStep {
                ok: true,
                problems: Vec::new(),
                text: None,
            },
            data: PlanGateDataStep {
                ok: Some(true),
                result: Some(result),
                text: None,
            },
            preflight: PlanGatePreflightStep {
                ok: Some(true),
                result: Some(normalized),
                text: None,
            },
        });
    }

    let text = format!(
        "第 {} 章计划已通过并保存：未执行（{}）。没有执行器会接手；可以接着读下一章的事实单，继续规划。{warning_text}",
        plan.chapter,
        execute_label(ExecuteMode::None)
    );
    Ok(PlanGateLayer {
        game: game.to_owned(),
        accepted: true,
        text,
        warnings,
        format: PlanGateFormatStep {
            ok: true,
            problems: Vec::new(),
            text: None,
        },
        data: PlanGateDataStep {
            ok: Some(true),
            result: Some(result),
            text: None,
        },
        preflight: PlanGatePreflightStep {
            ok: Some(true),
            result: Some(normalized),
            text: None,
        },
    })
}

/// Dumps one `plan-gate` layer result as canonical parity JSON.
pub async fn parity_dump_plan_gate(
    game: GameKey,
    plan_file: &Path,
    env: &Env,
) -> anyhow::Result<String> {
    let layer = run_plan_gate_layer(game.as_str(), plan_file, env).await?;
    Ok(to_canonical_json(&layer)?)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ffpr_data::shared::Env;
    use serde_json::Value;

    use crate::cli::GameKey;

    use super::parity_dump_plan_gate;

    fn repo_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn fixture_env() -> Env {
        let deps = repo_root().join("test/fixtures/planner/gate/deps");
        let text = deps.to_string_lossy().into_owned();
        Env::from_pairs([
            ("FFPR_DEPS", text.as_str()),
            ("FFPR_GAME_EXPORT", text.as_str()),
        ])
    }

    #[tokio::test]
    async fn dumps_rejected_and_accepted_fixture_plans_in_canonical_json() {
        let env = fixture_env();
        let rejected_file = repo_root().join("test/fixtures/host/cli/parity-rejected-plan.json");
        let rejected = parity_dump_plan_gate(GameKey::Ff5, &rejected_file, &env)
            .await
            .expect("rejected plan-gate dump");
        assert!(rejected.ends_with('\n'));
        let rejected_json: Value = serde_json::from_str(&rejected).expect("valid JSON");
        assert_eq!(rejected_json["accepted"], false);
        assert_eq!(rejected_json["format"]["ok"], true);
        assert_eq!(rejected_json["data"]["ok"], false);
        assert_eq!(rejected_json["preflight"]["ok"], Value::Null);
        assert!(
            rejected_json["text"]
                .as_str()
                .unwrap_or("")
                .contains("章计划被退回")
        );

        let accepted_file = repo_root().join("test/fixtures/host/cli/parity-chapter-plan.json");
        let accepted = parity_dump_plan_gate(GameKey::Ff5, &accepted_file, &env)
            .await
            .expect("accepted plan-gate dump");
        let accepted_json: Value = serde_json::from_str(&accepted).expect("valid JSON");
        assert_eq!(accepted_json["accepted"], true);
        assert_eq!(accepted_json["format"]["ok"], true);
        assert_eq!(accepted_json["data"]["ok"], true);
        assert_eq!(accepted_json["preflight"]["ok"], true);
        assert!(
            accepted_json["preflight"]["result"]
                .get("durationMs")
                .is_none()
        );
        assert!(
            accepted_json["text"]
                .as_str()
                .unwrap_or("")
                .contains("第 1 章计划已通过并保存：未执行")
        );
    }
}
