//! Where a chapter resumes from (`docs/game-split.md` §3.6 `chapterResumeFrom`/
//! `describeChapterResume`/`matchSegmentStations`, §4 `runner/resume`, §5 task K;
//! `docs/rust-plan.md` §2). Old progress is paired with the v2 plan by stable target key plus
//! action, never by a free-text `to` or an array position alone. A changed plan is a hard error:
//! the model planned once, and a resume must execute that same plan (`docs/migration-plan.md` §2
//! principle 3). Starting over is an explicit `abandon` decision by the host.
//!
//! `from` is the one deliberate override: the caller says which segment/station to run first.
//! Earlier stations are marked skipped by the chapter, with the reason visible in progress.
//!
//! Corresponds to `src/runner/resume.ts`.

use thiserror::Error;

use crate::plan::validate::js_trim;
use crate::plan::{ChapterPlan, ChapterProgress, ChapterProgressStatus};
use crate::progress::{compare_progress_to_plan, first_unfinished_station, trusted_station};

/// Maximum JavaScript safe integer (`2^53 - 1`), matching `Number.isSafeInteger` in TS.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// Zero-based chapter resume position parsed from 1-based `"段:站"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ResumePosition {
    /// Zero-based segment index.
    pub segment: usize,
    /// Zero-based station index.
    pub station: usize,
}

/// Optional overrides accepted by [`resume_chapter`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResumeOptions {
    pub from: Option<ResumePosition>,
    pub abandon: bool,
}

/// Resolved starting cursor and skip metadata for a chapter run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChapterStart {
    pub segment: usize,
    pub station: usize,
    pub resumed: bool,
    /// True when `from` explicitly overruled the recorded cursor.
    pub forced: bool,
    /// Earlier stations in this run that the chapter should record as skipped.
    pub skipped_before: Vec<usize>,
    pub note: String,
}

/// Errors raised while parsing `--from` or resolving where a chapter run resumes.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ResumeError {
    #[error("--from 要写「段:站」两个从 1 开始的整数，收到「{text}」")]
    InvalidPositionFormat { text: String },
    #[error("--from 的段和站都要从 1 开始，收到「{text}」")]
    PositionOutOfRange { text: String },
    #[error("--from 的段 {segment} 超出计划（共 {total} 段）")]
    SegmentOutOfRange { segment: u128, total: usize },
    #[error("--from 的站 {station} 超出第 {segment} 段（共 {total} 站）")]
    StationOutOfRange {
        station: u128,
        segment: u128,
        total: usize,
    },
    #[error(
        "章进度和当前计划对不上，不能续跑（{summary}）；要用新计划重跑就加 --abandon 放弃旧进度"
    )]
    PlanMismatch { summary: String },
    #[error("第 {chapter} 章的进度已经完成；要重跑请加 --abandon")]
    AlreadyDone { chapter: i64 },
}

/// Parse `"段:站"` with 1-based numbers, as shown in CLI help and reports.
pub fn parse_resume_position(text: &str) -> Result<ResumePosition, ResumeError> {
    let trimmed = js_trim(text);
    let Some((left, right)) = trimmed.split_once(':') else {
        return Err(ResumeError::InvalidPositionFormat {
            text: text.to_owned(),
        });
    };
    let seg_str = js_trim(left);
    let sta_str = js_trim(right);
    if seg_str.is_empty()
        || sta_str.is_empty()
        || !seg_str.bytes().all(|byte| byte.is_ascii_digit())
        || !sta_str.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(ResumeError::InvalidPositionFormat {
            text: text.to_owned(),
        });
    }

    let (Ok(segment), Ok(station)) = (seg_str.parse::<u64>(), sta_str.parse::<u64>()) else {
        return Err(ResumeError::PositionOutOfRange {
            text: text.to_owned(),
        });
    };
    if segment < 1 || station < 1 || segment > MAX_SAFE_INTEGER || station > MAX_SAFE_INTEGER {
        return Err(ResumeError::PositionOutOfRange {
            text: text.to_owned(),
        });
    }
    let (Ok(segment), Ok(station)) = (usize::try_from(segment - 1), usize::try_from(station - 1))
    else {
        return Err(ResumeError::PositionOutOfRange {
            text: text.to_owned(),
        });
    };
    Ok(ResumePosition { segment, station })
}

fn validate_from(plan: &ChapterPlan, from: ResumePosition) -> Result<ResumePosition, ResumeError> {
    let Some(segment) = plan.segments.get(from.segment) else {
        return Err(ResumeError::SegmentOutOfRange {
            segment: (from.segment as u128) + 1,
            total: plan.segments.len(),
        });
    };
    if from.station >= segment.stations.len() {
        return Err(ResumeError::StationOutOfRange {
            station: (from.station as u128) + 1,
            segment: (from.segment as u128) + 1,
            total: segment.stations.len(),
        });
    }
    Ok(from)
}

fn describe(plan: &ChapterPlan, start: &ChapterStart) -> String {
    if start.segment >= plan.segments.len() {
        return "续跑:所有段都已完成".to_owned();
    }
    let section = plan
        .segments
        .get(start.segment)
        .map(|segment| segment.section.as_str())
        .unwrap_or("?");
    let tail = if start.skipped_before.is_empty() {
        String::new()
    } else {
        let skipped = start
            .skipped_before
            .iter()
            .map(|index| (index + 1).to_string())
            .collect::<Vec<_>>()
            .join("、");
        format!(";先跳过本段第 {skipped} 站")
    };
    format!(
        "续跑从第 {} 段「{section}」第 {} 站开始{tail}",
        start.segment + 1,
        start.station + 1
    )
}

/// Decide the first station of this run. With no progress (or `abandon`) a fresh run starts at
/// `from` or the first station; otherwise the recorded plan must match exactly and the first
/// unfinished station is the cursor. All stations before `from` in that segment become skips, so a
/// forced start cannot later look like work this plan completed.
pub fn resume_chapter(
    plan: &ChapterPlan,
    progress: Option<&ChapterProgress>,
    options: ResumeOptions,
) -> Result<ChapterStart, ResumeError> {
    let from = options.from;
    if let Some(existing) = progress
        && !options.abandon
    {
        let matched = compare_progress_to_plan(existing, plan);
        if !matched.ok {
            let summary = matched
                .problems
                .iter()
                .take(3)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("；");
            return Err(ResumeError::PlanMismatch { summary });
        }
    }
    let resumed = (progress.is_some() && !options.abandon) || from.is_some();
    if let Some(from_position) = from {
        let start = validate_from(plan, from_position)?;
        let skipped_before: Vec<usize> = (0..start.station).collect();
        let mut base = ChapterStart {
            segment: start.segment,
            station: start.station,
            resumed,
            forced: true,
            skipped_before,
            note: String::new(),
        };
        base.note = describe(plan, &base);
        return Ok(base);
    }
    let Some(existing) = progress.filter(|_| !options.abandon) else {
        return Ok(ChapterStart {
            segment: 0,
            station: 0,
            resumed: false,
            forced: false,
            skipped_before: Vec::new(),
            note: "从头开始执行整章".to_owned(),
        });
    };
    if existing.status == ChapterProgressStatus::Done {
        return Err(ResumeError::AlreadyDone {
            chapter: plan.chapter,
        });
    }
    let Some(next) = first_unfinished_station(existing) else {
        return Ok(ChapterStart {
            segment: plan.segments.len(),
            station: 0,
            resumed: true,
            forced: false,
            skipped_before: Vec::new(),
            note: "续跑:所有段都已完成".to_owned(),
        });
    };
    let mut skipped_before = Vec::new();
    for station in 0..next.station {
        if let Some(entry) = existing
            .segments
            .get(next.segment)
            .and_then(|segment| segment.stations.get(station))
            && !trusted_station(entry)
        {
            skipped_before.push(station);
        }
    }
    let mut base = ChapterStart {
        segment: next.segment,
        station: next.station,
        resumed: true,
        forced: false,
        skipped_before,
        note: String::new(),
    };
    base.note = describe(plan, &base);
    Ok(base)
}

#[cfg(test)]
mod tests {
    use super::{ResumeOptions, ResumePosition, parse_resume_position, resume_chapter};
    use crate::plan::ChapterStationStatus;
    use crate::progress::test_helpers::{NOW, chapter_one};
    use crate::progress::{
        ProgressStartOptions, finish_chapter, mark_station, new_chapter_progress,
    };

    #[test]
    fn from_parses_one_based_segment_station_and_rejects_malformed_or_out_of_bounds() {
        assert_eq!(
            parse_resume_position("2:3"),
            Ok(ResumePosition {
                segment: 1,
                station: 2,
            })
        );
        assert_eq!(
            parse_resume_position(" 2 : 3 "),
            Ok(ResumePosition {
                segment: 1,
                station: 2,
            })
        );
        let zero_err = parse_resume_position("0:1").expect_err("0:1 must fail");
        assert!(zero_err.to_string().contains("从 1 开始"));
        let bad_err = parse_resume_position("x").expect_err("x must fail");
        assert!(bad_err.to_string().contains("段:站"));

        let plan = chapter_one();
        let progress = new_chapter_progress(&plan, &ProgressStartOptions::new("ff1", NOW));
        let seg_err = resume_chapter(
            &plan,
            Some(&progress),
            ResumeOptions {
                from: Some(ResumePosition {
                    segment: 2,
                    station: 0,
                }),
                abandon: false,
            },
        )
        .expect_err("segment out of bounds must fail");
        assert!(seg_err.to_string().contains("超出计划"));

        let sta_err = resume_chapter(
            &plan,
            Some(&progress),
            ResumeOptions {
                from: Some(ResumePosition {
                    segment: 0,
                    station: 9,
                }),
                abandon: false,
            },
        )
        .expect_err("station out of bounds must fail");
        assert!(sta_err.to_string().contains("超出"));
    }

    #[test]
    fn resume_picks_first_unfinished_station_and_from_returns_stations_to_skip() {
        let plan = chapter_one();
        let mut progress = new_chapter_progress(&plan, &ProgressStartOptions::new("ff1", NOW));
        progress = mark_station(&progress, 0, 0, ChapterStationStatus::Done, "已开", NOW);
        progress = mark_station(&progress, 0, 1, ChapterStationStatus::Done, "已打赢", NOW);

        let start = resume_chapter(&plan, Some(&progress), ResumeOptions::default())
            .expect("resume_chapter succeeds");
        assert_eq!(start.segment, 0);
        assert_eq!(start.station, 2);
        assert!(start.resumed);
        assert!(!start.forced);

        let forced = resume_chapter(
            &plan,
            Some(&progress),
            ResumeOptions {
                from: Some(ResumePosition {
                    segment: 1,
                    station: 1,
                }),
                abandon: false,
            },
        )
        .expect("forced resume succeeds");
        assert_eq!(forced.skipped_before, vec![0]);
        assert!(forced.forced);
        assert!(forced.note.contains("续跑从第 2 段"));
        assert!(forced.note.contains(";先跳过本段第 1 站"));
    }

    #[test]
    fn resume_handles_fresh_abandon_done_and_all_stations_finished() {
        let plan = chapter_one();
        let fresh = resume_chapter(&plan, None, ResumeOptions::default()).expect("fresh run");
        assert_eq!(fresh.segment, 0);
        assert_eq!(fresh.station, 0);
        assert!(!fresh.resumed);
        assert!(!fresh.forced);
        assert_eq!(fresh.note, "从头开始执行整章");

        let mut progress = new_chapter_progress(&plan, &ProgressStartOptions::new("ff1", NOW));
        let done = finish_chapter(&progress, NOW);
        let done_err = resume_chapter(&plan, Some(&done), ResumeOptions::default())
            .expect_err("done progress without abandon must fail");
        assert_eq!(
            done_err.to_string(),
            "第 1 章的进度已经完成；要重跑请加 --abandon"
        );

        let abandoned = resume_chapter(
            &plan,
            Some(&done),
            ResumeOptions {
                from: None,
                abandon: true,
            },
        )
        .expect("abandoning done progress starts fresh");
        assert!(!abandoned.resumed);
        assert_eq!(abandoned.note, "从头开始执行整章");

        // All stations trusted while progress.status is still running -> all segments completed.
        for (seg_idx, segment) in plan.segments.iter().enumerate() {
            for sta_idx in 0..segment.stations.len() {
                progress = mark_station(
                    &progress,
                    seg_idx,
                    sta_idx,
                    ChapterStationStatus::Done,
                    "完成了",
                    NOW,
                );
            }
        }
        let all_done = resume_chapter(&plan, Some(&progress), ResumeOptions::default())
            .expect("all stations finished");
        assert_eq!(all_done.segment, plan.segments.len());
        assert_eq!(all_done.station, 0);
        assert!(all_done.resumed);
        assert_eq!(all_done.note, "续跑:所有段都已完成");
    }
}
