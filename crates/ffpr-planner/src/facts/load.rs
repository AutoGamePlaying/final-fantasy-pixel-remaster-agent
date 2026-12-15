//! Runtime loader for a chapter fact sheet: game data, the cached walkthrough, its local aliases,
//! the event flag graph and the title profile (missable bestiary and one-time chest places).
//!
//! Corresponds to `src/planner/facts/load.ts` (`docs/rust-plan.md` §2). All reads are offline;
//! the caller supplies any real-machine progress (opened treasure flags). A missing walkthrough
//! or profile is not an error, matching the rest of `planner`.

use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::Path;

use ffpr_data::shared::{Env, deps_dir};
use ffpr_data::{load_flag_graph, load_game_data, parse_message_table, verify_game_export};
use ffpr_skills::progress::read_profile;
use indexmap::IndexMap;
use tokio::fs;
use tokio_util::sync::CancellationToken;

use crate::chapters::chapter_by_number;
use crate::guide::{load_guide, read_guide_aliases};

use super::FactsError;
use super::build::{BuildChapterFactsInput, build_chapter_facts};
use super::types::ChapterFacts;

/// Options for [`load_chapter_facts`].
pub struct LoadChapterFactsOptions<'a> {
    pub game: &'a str,
    pub chapter: i64,
    pub env: Option<&'a Env>,
    pub cancel: Option<&'a CancellationToken>,
    pub opened_treasure_flags: Option<&'a HashSet<i64>>,
}

impl<'a> LoadChapterFactsOptions<'a> {
    /// Creates options for `(game, chapter)` with default process env and no cancellation token.
    pub fn new(game: &'a str, chapter: i64) -> Self {
        Self {
            game,
            chapter,
            env: None,
            cancel: None,
            opened_treasure_flags: None,
        }
    }
}

const FACT_MESSAGE_FILES: [&str; 6] = [
    "system_zhc.txt",
    "story_mes_zhc.txt",
    "system_ja.txt",
    "story_mes_ja.txt",
    "system_en.txt",
    "story_mes_en.txt",
];

fn check_cancelled(cancel: Option<&CancellationToken>) -> Result<(), FactsError> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(FactsError::Cancelled);
    }
    Ok(())
}

async fn load_story_messages(
    game: &str,
    env: &Env,
    cancel: Option<&CancellationToken>,
) -> Result<IndexMap<String, String>, FactsError> {
    check_cancelled(cancel)?;
    let verified = verify_game_export(game, env)?;
    let mut messages = IndexMap::new();
    let directory = Path::new(&verified.directory).join("Data").join("Message");
    for file in FACT_MESSAGE_FILES {
        check_cancelled(cancel)?;
        let path = directory.join(file);
        let read_result = match cancel {
            Some(token) => tokio::select! {
                biased;
                _ = token.cancelled() => return Err(FactsError::Cancelled),
                result = fs::read_to_string(&path) => result,
            },
            None => fs::read_to_string(&path).await,
        };
        let body = match read_result {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(source) => {
                check_cancelled(cancel)?;
                return Err(FactsError::ReadMessageTable { file, source });
            }
        };
        for (key, value) in parse_message_table(&body) {
            messages.entry(key).or_insert(value);
        }
    }
    Ok(messages)
}

/// Loads all offline sources and builds one chapter's [`ChapterFacts`].
pub async fn load_chapter_facts(
    options: &LoadChapterFactsOptions<'_>,
) -> Result<ChapterFacts, FactsError> {
    let Some(range) = chapter_by_number(options.chapter) else {
        return Err(FactsError::InvalidChapter {
            chapter: options.chapter,
        });
    };
    check_cancelled(options.cancel)?;

    let process_env;
    let env = match options.env {
        Some(explicit) => explicit,
        None => {
            process_env = Env::process();
            &process_env
        }
    };
    let resolved_deps = deps_dir(env);

    let data = load_game_data(options.game, env)?;
    check_cancelled(options.cancel)?;
    let loaded_guide = load_guide(options.game, Some(&resolved_deps))?;
    let alias_result = read_guide_aliases(options.game, Some(&resolved_deps))?;
    let graph = load_flag_graph(options.game, env)?;
    check_cancelled(options.cancel)?;
    let profile_read = read_profile(options.game, env).await?;
    let messages = load_story_messages(options.game, env, options.cancel).await?;
    check_cancelled(options.cancel)?;

    let profile = if profile_read.message.is_none() {
        Some(&profile_read.profile)
    } else {
        None
    };

    build_chapter_facts(&BuildChapterFactsInput {
        game: options.game,
        range,
        data: &data,
        guide: loaded_guide.guide.as_ref(),
        aliases: &alias_result.aliases,
        nodes: &graph.nodes,
        graph: Some(&graph),
        profile,
        profile_message: profile_read.message.as_deref(),
        flag_range: None,
        opened_treasure_flags: options.opened_treasure_flags,
        messages: Some(&messages),
    })
}
