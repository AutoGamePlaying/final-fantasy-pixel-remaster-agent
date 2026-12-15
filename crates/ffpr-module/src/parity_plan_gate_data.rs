//! Parity dump implementation for the `plan-gate-data` layer (`docs/rust-plan.md` §3).
//!
//! Runs only the data-backed submit gate (`check_plan_against_data`) on a chapter plan file and
//! formats the resulting [`ffpr_planner::gate::GateResult`] as canonical parity JSON. The
//! chapter-start story flags mirror `chapterStartFlags(loadChapterFacts(...))` from
//! `src/host/dsh/planning.ts` by deriving the chapter's `ScenarioFlag1` window from the cached
//! guide and the event flag graph (`src/planner/facts/select.ts` `chapterFlagRange`).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::Context as _;
use ffpr_data::shared::{Env, deps_dir};
use ffpr_data::{FlagState, flag_key, load_flag_graph, load_game_data};
use ffpr_planner::facts::select::chapter_flag_range;
use ffpr_planner::gate::{GateOptions, check_plan_against_data};
use ffpr_planner::guide::load_guide;
use ffpr_runner::plan::ChapterPlan;

use crate::cli::GameKey;

const STORY_FLAG: &str = "ScenarioFlag1";

/// Dumps the data-check result for one chapter plan file as canonical parity JSON.
pub fn parity_dump_plan_gate_data(
    game: GameKey,
    plan_file: &Path,
    env: &Env,
) -> anyhow::Result<String> {
    let body = fs::read_to_string(plan_file)
        .with_context(|| format!("读不了章计划 {}", plan_file.display()))?;
    let plan: ChapterPlan = serde_json::from_str(&body)
        .with_context(|| format!("读不懂章计划 {}", plan_file.display()))?;
    let data = load_game_data(game.as_str(), env)?;
    let graph = load_flag_graph(game.as_str(), env)?;
    let deps = deps_dir(env);
    let loaded = load_guide(game.as_str(), Some(&deps))?;
    let guide = loaded.guide.as_ref();
    let empty_aliases = BTreeMap::new();
    let aliases = guide.map(|guide| &guide.aliases).unwrap_or(&empty_aliases);
    let flag_range = chapter_flag_range(plan.chapter, &data, guide, aliases, &graph.nodes);
    let mut initial_flags = FlagState::new();
    if let Some(range) = flag_range {
        for index in 1..range.start {
            initial_flags.insert(flag_key(STORY_FLAG, index), 1);
        }
    }
    let result = check_plan_against_data(
        &plan,
        &data,
        GateOptions {
            flag_graph: Some(&graph),
            initial_flags: Some(&initial_flags),
        },
    );
    Ok(ffpr_data::parity::to_canonical_json(&result)?)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ffpr_data::shared::Env;

    use crate::cli::GameKey;
    use crate::parity_plan_gate_data::parity_dump_plan_gate_data;

    #[test]
    fn dumps_fixture_data_gate_result_in_canonical_json() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("planner")
            .join("gate")
            .join("deps");
        let env = Env::from_pairs([
            ("FFPR_DEPS", root.to_string_lossy().into_owned()),
            ("FFPR_GAME_EXPORT", root.to_string_lossy().into_owned()),
        ]);
        let plan_file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("host")
            .join("cli")
            .join("parity-rejected-plan.json");
        let dump = parity_dump_plan_gate_data(GameKey::Ff5, &plan_file, &env)
            .expect("fixture plan-gate-data dump succeeds");
        assert!(dump.ends_with('\n'));
        let parsed: serde_json::Value = serde_json::from_str(&dump).expect("valid JSON");
        assert_eq!(parsed["ok"], false);
        assert!(parsed["blocking"].as_u64().unwrap_or(0) >= 1);
    }
}
