//! L5 chapter fact sheets: one chapter's maps, treasure, shops, monsters, bosses, story-flag
//! order, save/restore points and inns, with `runner::plan` v2 references the model copies
//! directly.
//!
//! Corresponds to `src/planner/facts/` (`docs/migration-plan.md` §1 root cause 2, §2 principles
//! 2-4, §4 chapter plan, and M7; `docs/rust-plan.md` §2).

use std::io;

use ffpr_data::shared::UnknownGame;
use ffpr_data::{LoadGameDataError, LoadScriptError, ManifestError};
use thiserror::Error;

use crate::guide::GuideError;

pub mod build;
pub mod conditions;
pub mod load;
pub mod select;
#[cfg(test)]
mod tests;
pub mod text;
pub mod types;

/// Errors returned while selecting maps, building, or loading chapter fact sheets.
#[derive(Debug, Error)]
pub enum FactsError {
    #[error("没有第 {chapter} 章，只有 1–23 章")]
    InvalidChapter { chapter: i64 },
    #[error(transparent)]
    GameData(#[from] LoadGameDataError),
    #[error(transparent)]
    Guide(#[from] GuideError),
    #[error(transparent)]
    FlagGraph(#[from] LoadScriptError),
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error(transparent)]
    UnknownGame(#[from] UnknownGame),
    #[error("读取消息表 {file} 失败：{source}")]
    ReadMessageTable {
        file: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("操作已取消")]
    Cancelled,
}

pub use build::{BuildChapterFactsInput, build_chapter_facts, choice_event_facts};
pub use conditions::{format_path_short, simplify_path};
pub use load::{LoadChapterFactsOptions, load_chapter_facts};
pub use select::{
    ChapterMapSelection, SelectChapterMapsInput, chapter_flag_range, section_area_ids,
    select_chapter_maps,
};
pub use text::{CHAPTER_FACTS_TEXT_LIMIT, chapter_facts_text, chapter_facts_text_with_limit};
pub use types::{
    BlueMagicSource, BossFact, ChapterFacts, ChapterFactsRange, ChapterFlagRange, ChapterMapFacts,
    ChestFact, ChoiceEventFact, ChoiceQuestionFact, ChoiceTrigger, DoorNpcOpenerFact,
    DoorSwitchFact, DoorTargetFact, EventOrNpcReference, HiddenItemFact, MonsterBlueMagicFact,
    MonsterFact, RestorePointFact, SavePointFact, ShopClerkFact, ShopFact, ShopProductFact,
    StoryEventFact, StoryFlagWriteFact, WorldEncounterSiteFact,
};
