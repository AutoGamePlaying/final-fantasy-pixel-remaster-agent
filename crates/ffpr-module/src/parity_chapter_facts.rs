//! Parity dump implementation for the `chapter-facts` layer (`docs/rust-plan.md` §3, R4).
//!
//! Mirrors `src/host/cli/parity/chapter-facts.ts`: loads one chapter's structured fact sheet via
//! [`ffpr_planner::facts::load_chapter_facts`] and renders the exact model-facing text with
//! [`ffpr_planner::facts::chapter_facts_text`], formatted as canonical parity JSON.

use ffpr_data::parity::to_canonical_json;
use ffpr_data::shared::Env;
use ffpr_planner::facts::{LoadChapterFactsOptions, chapter_facts_text, load_chapter_facts};
use serde_json::{Map, Value};

use crate::cli::GameKey;

/// Loads `(game, chapter)` fact sheet and text from `env` and returns canonical parity JSON.
pub async fn parity_dump_chapter_facts(
    game: GameKey,
    chapter: i64,
    env: &Env,
) -> anyhow::Result<String> {
    if chapter <= 0 {
        return Err(anyhow::anyhow!("章号要是正整数，收到「{chapter}」"));
    }
    let options = LoadChapterFactsOptions {
        game: game.as_str(),
        chapter,
        env: Some(env),
        cancel: None,
        opened_treasure_flags: None,
    };
    let facts = load_chapter_facts(&options).await?;
    let text = chapter_facts_text(&facts);
    let mut payload = Map::new();
    payload.insert("facts".to_owned(), serde_json::to_value(&facts)?);
    payload.insert("text".to_owned(), Value::String(text));
    Ok(to_canonical_json(&Value::Object(payload))?)
}
