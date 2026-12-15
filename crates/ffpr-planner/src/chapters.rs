//! The FF5 chapter table: the walkthrough's 77 sections (0 is the prologue, 76 the ending)
//! grouped into the 23 chapters planned one at a time.
//!
//! Corresponds to `src/planner/chapters.ts` (`docs/migration-plan.md` §2 principle 3, §3 and M7;
//! `docs/rust-plan.md` §2).
//!
//! The section ranges are this project's design data, not guide text, so they may live in code.
//! 11-11: the user fixed one chapter as everything up to the next story milestone, so the model
//! plans a whole chapter once instead of patching one section at a time. A chapter's title is the
//! first section's title -> the last section's title, read at run time from the guide cache by
//! `planner::guide`; without the cache the fallback names the range instead of inventing a place
//! name.
//!
//! 11-11: old `facts.ts` `chooseDefaultSection` is deliberately not migrated. It picked the first
//! unfinished route-book section covering the party's map, because standing in a finished shrine
//! still needed the next plan and "no current section" must not make the facts sheet fail. The
//! stage layer's route book is not migrated (`docs/migration-plan.md` §5), so there is no route
//! order to pick from; `runner::plan`'s chapter progress records how far execution actually got.

use std::path::Path;

use ffpr_data::shared::{Env, deps_dir};
use ffpr_runner::plan::{
    ChapterProgress, ChapterProgressStatus, PlanStoreError, read_chapter_progress,
};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::guide::{Guide, GuideError, js_trim, load_guide};

/// One chapter's inclusive, 1-based walkthrough section indexes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChapterRange {
    /// 1-based chapter number.
    pub chapter: i64,
    pub from: i64,
    pub to: i64,
}

impl ChapterRange {
    /// Every section index of this chapter, in order.
    pub fn sections(self) -> Vec<i64> {
        chapter_range_sections(self)
    }
}

/// The 23 chapter ranges, in walkthrough order; both ends are inclusive section indexes.
pub const CHAPTER_RANGES: [ChapterRange; 23] = [
    ChapterRange {
        chapter: 1,
        from: 1,
        to: 3,
    },
    ChapterRange {
        chapter: 2,
        from: 4,
        to: 7,
    },
    ChapterRange {
        chapter: 3,
        from: 8,
        to: 10,
    },
    ChapterRange {
        chapter: 4,
        from: 11,
        to: 14,
    },
    ChapterRange {
        chapter: 5,
        from: 15,
        to: 16,
    },
    ChapterRange {
        chapter: 6,
        from: 17,
        to: 20,
    },
    ChapterRange {
        chapter: 7,
        from: 21,
        to: 23,
    },
    ChapterRange {
        chapter: 8,
        from: 24,
        to: 25,
    },
    ChapterRange {
        chapter: 9,
        from: 26,
        to: 27,
    },
    ChapterRange {
        chapter: 10,
        from: 28,
        to: 31,
    },
    ChapterRange {
        chapter: 11,
        from: 32,
        to: 33,
    },
    ChapterRange {
        chapter: 12,
        from: 34,
        to: 36,
    },
    ChapterRange {
        chapter: 13,
        from: 37,
        to: 40,
    },
    ChapterRange {
        chapter: 14,
        from: 41,
        to: 44,
    },
    ChapterRange {
        chapter: 15,
        from: 45,
        to: 47,
    },
    ChapterRange {
        chapter: 16,
        from: 48,
        to: 51,
    },
    ChapterRange {
        chapter: 17,
        from: 52,
        to: 53,
    },
    ChapterRange {
        chapter: 18,
        from: 54,
        to: 58,
    },
    ChapterRange {
        chapter: 19,
        from: 59,
        to: 61,
    },
    ChapterRange {
        chapter: 20,
        from: 62,
        to: 64,
    },
    ChapterRange {
        chapter: 21,
        from: 65,
        to: 67,
    },
    ChapterRange {
        chapter: 22,
        from: 68,
        to: 71,
    },
    ChapterRange {
        chapter: 23,
        from: 72,
        to: 75,
    },
];

/// The chapter containing a walkthrough section index; 0 and 76 are outside every chapter.
pub fn chapter_for_section(index: i64) -> Option<ChapterRange> {
    CHAPTER_RANGES
        .iter()
        .copied()
        .find(|range| index >= range.from && index <= range.to)
}

/// A chapter by its 1-based number (1-23).
pub fn chapter_by_number(chapter: i64) -> Option<ChapterRange> {
    CHAPTER_RANGES
        .iter()
        .copied()
        .find(|range| range.chapter == chapter)
}

/// Every section index of a chapter range, in order.
pub fn chapter_range_sections(range: ChapterRange) -> Vec<i64> {
    if range.to < range.from {
        return Vec::new();
    }
    (range.from..=range.to).collect()
}

/// Every section index of a chapter number, in order; an unknown chapter has none.
pub fn chapter_sections(chapter: i64) -> Vec<i64> {
    match chapter_by_number(chapter) {
        Some(range) => chapter_range_sections(range),
        None => Vec::new(),
    }
}

fn guide_title(guide: Option<&Guide>, index: i64) -> Option<&str> {
    let idx = usize::try_from(index).ok()?;
    let title = guide?.walkthrough.get(idx)?.title.as_str();
    let trimmed = js_trim(title);
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

/// The chapter title: the first section's title -> the last section's. Without the guide (tests,
/// a missing `.deps`) the fallback names the range instead of inventing a place name.
pub fn chapter_title(chapter: ChapterRange, guide: Option<&Guide>) -> String {
    let first = guide_title(guide, chapter.from);
    let last = guide_title(guide, chapter.to);
    match (first, last) {
        (Some(first), Some(last)) => {
            if first == last {
                first.to_owned()
            } else {
                format!("{first} → {last}")
            }
        }
        (Some(first), None) => first.to_owned(),
        (None, Some(last)) => last.to_owned(),
        (None, None) => format!(
            "第 {} 章(攻略第 {}–{} 节)",
            chapter.chapter, chapter.from, chapter.to
        ),
    }
}

/// Options for [`load_chapter_title`].
#[derive(Debug, Clone, Default)]
pub struct LoadChapterTitleOptions<'a> {
    pub game: Option<&'a str>,
    pub env: Option<&'a Env>,
}

/// The chapter title from the cached guide. A missing cache is normal before the download: the
/// fallback describes the range and no error is raised. A malformed cache still raises, like
/// every other guide read.
pub fn load_chapter_title(
    chapter: ChapterRange,
    options: &LoadChapterTitleOptions<'_>,
) -> Result<String, GuideError> {
    let game = options.game.unwrap_or("ff5");
    let deps_override = options.env.map(deps_dir);
    let loaded = load_guide(game, deps_override.as_deref())?;
    Ok(chapter_title(chapter, loaded.guide.as_ref()))
}

/// The chapter to plan now, from `runner::plan`'s chapter progress: a finished chapter means the
/// next one, any in-progress chapter (running, blocked, exception, aborted) means itself, and no
/// progress means chapter 1. After chapter 23 is done there is no next chapter, so `None`.
pub fn current_chapter(progress: Option<&ChapterProgress>) -> Option<ChapterRange> {
    let Some(progress) = progress else {
        return chapter_by_number(1);
    };
    if progress.status == ChapterProgressStatus::Done {
        chapter_by_number(progress.chapter + 1)
    } else {
        chapter_by_number(progress.chapter)
    }
}

/// Read the chapter progress file and return the chapter to plan now.
pub async fn read_current_chapter(
    game: &str,
    path: Option<&Path>,
    cancel: &CancellationToken,
) -> Result<Option<ChapterRange>, PlanStoreError> {
    let progress = read_chapter_progress(game, path, cancel).await?;
    Ok(current_chapter(progress.as_ref()))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use ffpr_data::shared::Env;
    use ffpr_runner::plan::{ChapterProgress, ChapterProgressStatus, write_chapter_progress};
    use tokio_util::sync::CancellationToken;

    use super::{
        CHAPTER_RANGES, ChapterRange, LoadChapterTitleOptions, chapter_by_number,
        chapter_for_section, chapter_range_sections, chapter_sections, chapter_title,
        current_chapter, load_chapter_title, read_current_chapter,
    };

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("ffpr-chapters-{label}-{}-{id}", std::process::id()));
            fs::create_dir_all(&path).expect("create temp test dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn fixtures_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("planner")
            .join("chapters")
    }

    fn progress_of(chapter: i64, status: ChapterProgressStatus) -> ChapterProgress {
        let done = status == ChapterProgressStatus::Done;
        ChapterProgress {
            game: "ff5".to_owned(),
            chapter,
            goal: "编造的章目标".to_owned(),
            revision: 1,
            started_at: "2026-11-23T00:00:00.000Z".to_owned(),
            updated_at: "2026-11-23T00:10:00.000Z".to_owned(),
            finished_at: done.then(|| "2026-11-23T00:10:00.000Z".to_owned()),
            status,
            segment: 0,
            segments: Vec::new(),
            fallbacks: Vec::new(),
            previous_exception: None,
            blocked_text: None,
        }
    }

    #[test]
    fn twenty_three_chapter_ranges_match_legacy_table_and_cover_sections_1_to_75() {
        let actual: Vec<(i64, i64, i64)> = CHAPTER_RANGES
            .iter()
            .map(|range| (range.chapter, range.from, range.to))
            .collect();
        assert_eq!(
            actual,
            vec![
                (1, 1, 3),
                (2, 4, 7),
                (3, 8, 10),
                (4, 11, 14),
                (5, 15, 16),
                (6, 17, 20),
                (7, 21, 23),
                (8, 24, 25),
                (9, 26, 27),
                (10, 28, 31),
                (11, 32, 33),
                (12, 34, 36),
                (13, 37, 40),
                (14, 41, 44),
                (15, 45, 47),
                (16, 48, 51),
                (17, 52, 53),
                (18, 54, 58),
                (19, 59, 61),
                (20, 62, 64),
                (21, 65, 67),
                (22, 68, 71),
                (23, 72, 75),
            ]
        );
        let covered: Vec<i64> = CHAPTER_RANGES
            .iter()
            .copied()
            .flat_map(chapter_range_sections)
            .collect();
        assert_eq!(covered, (1..=75).collect::<Vec<i64>>());
        for range in CHAPTER_RANGES {
            assert!(range.from <= range.to);
            assert_eq!(chapter_for_section(range.from), Some(range));
            assert_eq!(chapter_for_section(range.to), Some(range));
        }
    }

    #[test]
    fn chapter_for_section_maps_sections_and_excludes_prologue_and_ending() {
        assert_eq!(
            chapter_for_section(4),
            Some(ChapterRange {
                chapter: 2,
                from: 4,
                to: 7
            })
        );
        assert_eq!(
            chapter_for_section(27),
            Some(ChapterRange {
                chapter: 9,
                from: 26,
                to: 27
            })
        );
        assert_eq!(
            chapter_for_section(75),
            Some(ChapterRange {
                chapter: 23,
                from: 72,
                to: 75
            })
        );
        assert_eq!(chapter_for_section(0), None);
        assert_eq!(chapter_for_section(76), None);
    }

    #[test]
    fn chapter_sections_lists_sections_for_chapter_and_empty_for_unknown() {
        assert_eq!(chapter_sections(1), vec![1, 2, 3]);
        assert_eq!(chapter_sections(5), vec![15, 16]);
        assert_eq!(chapter_sections(23), vec![72, 73, 74, 75]);
        assert_eq!(chapter_sections(24), Vec::<i64>::new());
        assert_eq!(chapter_by_number(24), None);
    }

    #[test]
    fn chapter_title_reads_first_and_last_section_titles_from_fixture_guide_cache() {
        let guide_env = Env::from_pairs([(
            "FFPR_DEPS",
            fixtures_dir().join("deps").to_string_lossy().into_owned(),
        )]);
        let chapter = chapter_by_number(9).expect("chapter 9 exists");
        assert_eq!(
            load_chapter_title(
                chapter,
                &LoadChapterTitleOptions {
                    game: None,
                    env: Some(&guide_env),
                },
            )
            .expect("load chapter 9 title"),
            "Test Shrine → Test Cave"
        );
        let first = chapter_by_number(1).expect("chapter 1 exists");
        assert_eq!(
            load_chapter_title(
                first,
                &LoadChapterTitleOptions {
                    game: None,
                    env: Some(&guide_env),
                },
            )
            .expect("load chapter 1 title"),
            "Test Place 1 → Test Place 3"
        );
    }

    #[test]
    fn chapter_title_falls_back_to_chinese_range_when_guide_cache_is_missing() {
        let missing_env = Env::from_pairs([(
            "FFPR_DEPS",
            fixtures_dir()
                .join("missing-deps")
                .to_string_lossy()
                .into_owned(),
        )]);
        let chapter = chapter_by_number(9).expect("chapter 9 exists");
        assert_eq!(
            load_chapter_title(
                chapter,
                &LoadChapterTitleOptions {
                    game: None,
                    env: Some(&missing_env),
                },
            )
            .expect("missing guide returns fallback title"),
            "第 9 章(攻略第 26–27 节)"
        );
        assert_eq!(chapter_title(chapter, None), "第 9 章(攻略第 26–27 节)");
    }

    #[test]
    fn current_chapter_defaults_to_chapter_1_and_keeps_in_progress_chapter() {
        assert_eq!(
            current_chapter(None),
            Some(ChapterRange {
                chapter: 1,
                from: 1,
                to: 3
            })
        );
        assert_eq!(
            current_chapter(Some(&progress_of(5, ChapterProgressStatus::Running))),
            Some(ChapterRange {
                chapter: 5,
                from: 15,
                to: 16
            })
        );
        assert_eq!(
            current_chapter(Some(&progress_of(9, ChapterProgressStatus::Blocked))),
            Some(ChapterRange {
                chapter: 9,
                from: 26,
                to: 27
            })
        );
    }

    #[test]
    fn current_chapter_advances_after_done_and_returns_none_after_chapter_23() {
        assert_eq!(
            current_chapter(Some(&progress_of(5, ChapterProgressStatus::Done))),
            Some(ChapterRange {
                chapter: 6,
                from: 17,
                to: 20
            })
        );
        assert_eq!(
            current_chapter(Some(&progress_of(23, ChapterProgressStatus::Done))),
            None
        );
    }

    #[tokio::test]
    async fn read_current_chapter_reads_progress_file_and_defaults_to_chapter_1() {
        let dir = TempDir::new("read-current");
        let path = dir.path().join("chapter-progress-ff5.json");
        let cancel = CancellationToken::new();
        assert_eq!(
            read_current_chapter("ff5", Some(&path), &cancel)
                .await
                .expect("missing progress file succeeds"),
            Some(ChapterRange {
                chapter: 1,
                from: 1,
                to: 3
            })
        );
        write_chapter_progress(
            "ff5",
            &progress_of(5, ChapterProgressStatus::Done),
            Some(&path),
            &cancel,
        )
        .await
        .expect("write progress succeeds");
        assert_eq!(
            read_current_chapter("ff5", Some(&path), &cancel)
                .await
                .expect("read progress succeeds"),
            Some(ChapterRange {
                chapter: 6,
                from: 17,
                to: 20
            })
        );
    }
}
