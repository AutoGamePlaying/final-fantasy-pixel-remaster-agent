//! Structured chapter progress and status summary for embedded web panels (task 177).
//!
//! Derives panel status fields directly from [`crate::gate::owner_of`],
//! [`crate::planning::status_text`], [`crate::planning::station_counts`],
//! [`crate::planning::plan_station_count`], and [`crate::serve::ChapterProgressSnapshot`] so the
//! web panel always agrees with `chapter_status` and the chapter ownership gate.

pub use ffpr_data::shared::Env;

use ffpr_planner::chapters::CHAPTER_RANGES;
use ffpr_runner::{ChapterPlan, ChapterProgress, ChapterProgressStatus};

use crate::cli::ExecuteMode;
use crate::gate::{ChapterOwnerPhase, owner_of};
use crate::planning::{plan_station_count, station_counts, status_text};
use crate::serve::ChapterProgressSnapshot;

/// Total number of FF5 chapters in the walkthrough table.
pub const TOTAL_CHAPTERS: u64 = CHAPTER_RANGES.len() as u64;

/// High-level chapter status displayed in the web panel, aligned with `planning::status_text` and
/// `gate::owner_of`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChapterPanelPhase {
    Planning,
    Waiting,
    Running,
    Blocked,
    Exception,
    Aborted,
    Completed,
}

impl ChapterPanelPhase {
    /// Chinese status label shown in the web panel.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Planning => "规划中",
            Self::Waiting => "等待执行",
            Self::Running => "执行中",
            Self::Blocked => "阻塞",
            Self::Exception => "异常停止",
            Self::Aborted => "已中止",
            Self::Completed => "已完成",
        }
    }
}

/// Structured chapter status computed from durable plan and progress records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChapterStatusSummary {
    /// Total main-story chapters (23).
    pub total_chapters: u64,
    /// Number of cleared chapters (`0..=23`).
    pub cleared_chapters: u64,
    /// Current chapter to plan or execute, or `None` once chapter 23 is done.
    pub next_chapter: Option<i64>,
    /// Chapter number displayed in headings (`1..=23`, stays `23` once completed).
    pub display_chapter: i64,
    /// Current phase aligned with `owner_of` and `planning::status_text`.
    pub phase: ChapterPanelPhase,
    /// Exact Chinese sentence from `planning::status_text` (same text `chapter_status` shows).
    pub status_sentence: String,
    /// Detailed explanation when `phase` is `Blocked`, `Exception`, or `Aborted`.
    pub detail_reason: Option<String>,
    /// Completed (`done` + `skipped`) stations in the displayed chapter.
    pub stations_done_or_skipped: u64,
    /// Total stations in the displayed chapter (`0` when no plan/progress exists for it yet).
    pub stations_total: u64,
}

/// Computes the structured status summary from `(plan, progress, execute)` using the same rules as
/// `chapter_status`, `owner_of`, and `read_chapter_progress_snapshot`.
pub fn summarize_chapter_status(
    plan: Option<&ChapterPlan>,
    progress: Option<&ChapterProgress>,
    execute: ExecuteMode,
) -> ChapterStatusSummary {
    let snapshot = ChapterProgressSnapshot::from_progress(progress);
    let status_sentence = status_text(plan, progress, None, None, execute);

    let cleared_chapters = match snapshot.next_chapter {
        None => TOTAL_CHAPTERS,
        Some(next) => u64::try_from(next.saturating_sub(1))
            .unwrap_or(0)
            .min(TOTAL_CHAPTERS),
    };
    let display_chapter = snapshot.next_chapter.unwrap_or(TOTAL_CHAPTERS as i64);

    let (phase, detail_reason) = derive_phase_and_reason(snapshot, plan, progress, execute);
    let (stations_done_or_skipped, stations_total) =
        derive_station_progress(snapshot, display_chapter, plan, progress);

    ChapterStatusSummary {
        total_chapters: TOTAL_CHAPTERS,
        cleared_chapters,
        next_chapter: snapshot.next_chapter,
        display_chapter,
        phase,
        status_sentence,
        detail_reason,
        stations_done_or_skipped,
        stations_total,
    }
}

fn derive_phase_and_reason(
    snapshot: ChapterProgressSnapshot,
    plan: Option<&ChapterPlan>,
    progress: Option<&ChapterProgress>,
    execute: ExecuteMode,
) -> (ChapterPanelPhase, Option<String>) {
    if snapshot.is_game_completed() {
        return (ChapterPanelPhase::Completed, None);
    }

    if let Some(owner) = owner_of(plan, progress) {
        match owner.phase {
            ChapterOwnerPhase::Running => return (ChapterPanelPhase::Running, None),
            ChapterOwnerPhase::Blocked => {
                let reason = progress
                    .and_then(|record| {
                        record.blocked_text.as_deref().or_else(|| {
                            record
                                .previous_exception
                                .as_ref()
                                .map(|ex| ex.detail.as_str())
                        })
                    })
                    .unwrap_or("执行器停下来等修复")
                    .to_owned();
                return (ChapterPanelPhase::Blocked, Some(reason));
            }
            ChapterOwnerPhase::Waiting => {
                if execute == ExecuteMode::None {
                    return (ChapterPanelPhase::Planning, None);
                }
                return (ChapterPanelPhase::Waiting, None);
            }
        }
    }

    if let Some(record) = progress {
        match record.status {
            ChapterProgressStatus::Exception => {
                let reason = record
                    .blocked_text
                    .as_deref()
                    .or_else(|| {
                        record
                            .previous_exception
                            .as_ref()
                            .map(|ex| ex.detail.as_str())
                    })
                    .unwrap_or("执行器异常停止")
                    .to_owned();
                return (ChapterPanelPhase::Exception, Some(reason));
            }
            ChapterProgressStatus::Aborted => {
                let reason = record
                    .blocked_text
                    .as_deref()
                    .unwrap_or("执行被主动中止")
                    .to_owned();
                return (ChapterPanelPhase::Aborted, Some(reason));
            }
            ChapterProgressStatus::Done
            | ChapterProgressStatus::Running
            | ChapterProgressStatus::Blocked => {}
        }
    }

    (ChapterPanelPhase::Planning, None)
}

fn derive_station_progress(
    snapshot: ChapterProgressSnapshot,
    display_chapter: i64,
    plan: Option<&ChapterPlan>,
    progress: Option<&ChapterProgress>,
) -> (u64, u64) {
    if snapshot.is_game_completed() {
        if let Some(record) = progress {
            let counts = station_counts(record);
            return ((counts.done + counts.skipped) as u64, counts.total as u64);
        }
        return (0, 0);
    }

    if let Some(record) = progress
        && record.chapter == display_chapter
        && record.status != ChapterProgressStatus::Done
    {
        let counts = station_counts(record);
        return ((counts.done + counts.skipped) as u64, counts.total as u64);
    }

    if let Some(plan) = plan
        && plan.chapter == display_chapter
    {
        return (0, plan_station_count(plan) as u64);
    }

    (0, 0)
}

#[cfg(test)]
mod tests {
    use ffpr_runner::{
        ChapterBossLostFallback, ChapterFallback, ChapterPlan, ChapterProgress,
        ChapterProgressException, ChapterProgressStatus, ChapterStationStatus, MapReference,
        PlanEquipMode, PlanExceptionKind, PlanPrep, PlanStation, PlanStationAction,
        ProgressStartOptions, SegmentPlan, StationTarget, abort_chapter, block_chapter,
        finish_chapter, mark_station, new_chapter_progress,
    };

    use super::{ChapterPanelPhase, TOTAL_CHAPTERS, summarize_chapter_status};
    use crate::cli::ExecuteMode;

    const NOW: &str = "2026-12-16T00:00:00.000Z";

    fn sample_plan(chapter: i64) -> ChapterPlan {
        ChapterPlan {
            version: 2,
            chapter,
            goal: format!("测试第 {chapter} 章目标"),
            end_event: None,
            segments: vec![SegmentPlan {
                version: 2,
                index: 0,
                section: "测试段".to_owned(),
                goal: "段目标".to_owned(),
                prep: PlanPrep {
                    jobs: Vec::new(),
                    equip: PlanEquipMode::Keep,
                    buy: Vec::new(),
                    rows: Vec::new(),
                },
                stations: vec![
                    PlanStation {
                        index: 0,
                        target: StationTarget::Map(MapReference {
                            map_id: 10,
                            name: Some("测试起点".to_owned()),
                        }),
                        do_action: PlanStationAction::Move,
                        why: None,
                        choose: None,
                        until: None,
                        items: None,
                        optional: None,
                        book: None,
                    },
                    PlanStation {
                        index: 1,
                        target: StationTarget::Map(MapReference {
                            map_id: 11,
                            name: Some("测试终点".to_owned()),
                        }),
                        do_action: PlanStationAction::Move,
                        why: None,
                        choose: None,
                        until: None,
                        items: None,
                        optional: None,
                        book: None,
                    },
                ],
                battle: Vec::new(),
                bosses: Vec::new(),
                turn_back: Vec::new(),
                notes: None,
                dropped: None,
            }],
            growth: Vec::new(),
            fallback: ChapterFallback {
                retries: 1,
                boss_lost: ChapterBossLostFallback {
                    levels: 1,
                    where_map: None,
                    tries: 1,
                },
                skip_optional: true,
                heal_below_pct: 30.0,
            },
            skipped: None,
            notes: None,
        }
    }

    #[test]
    fn summarize_covers_planning_waiting_running_blocked_exception_and_completed() {
        let none = summarize_chapter_status(None, None, ExecuteMode::Live);
        assert_eq!(none.cleared_chapters, 0);
        assert_eq!(none.total_chapters, TOTAL_CHAPTERS);
        assert_eq!(none.display_chapter, 1);
        assert_eq!(none.phase, ChapterPanelPhase::Planning);
        assert_eq!(none.stations_done_or_skipped, 0);
        assert_eq!(none.stations_total, 0);
        assert!(none.status_sentence.contains("还没有提交任何章计划"));

        let plan1 = sample_plan(1);
        let waiting = summarize_chapter_status(Some(&plan1), None, ExecuteMode::Live);
        assert_eq!(waiting.phase, ChapterPanelPhase::Waiting);
        assert_eq!(waiting.stations_done_or_skipped, 0);
        assert_eq!(waiting.stations_total, 2);
        assert!(waiting.status_sentence.contains("等待执行"));

        let mut progress1 = new_chapter_progress(&plan1, &ProgressStartOptions::new("ff5", NOW));
        progress1 = mark_station(&progress1, 0, 0, ChapterStationStatus::Done, "已到达", NOW);
        progress1 = mark_station(&progress1, 0, 1, ChapterStationStatus::Current, "", NOW);
        let running = summarize_chapter_status(Some(&plan1), Some(&progress1), ExecuteMode::Live);
        assert_eq!(running.phase, ChapterPanelPhase::Running);
        assert_eq!(running.stations_done_or_skipped, 1);
        assert_eq!(running.stations_total, 2);
        assert!(running.status_sentence.contains("执行中"));

        let blocked_prog = block_chapter(&progress1, "桥连接中断", NOW);
        let blocked =
            summarize_chapter_status(Some(&plan1), Some(&blocked_prog), ExecuteMode::Live);
        assert_eq!(blocked.phase, ChapterPanelPhase::Blocked);
        assert_eq!(blocked.detail_reason.as_deref(), Some("桥连接中断"));
        assert!(blocked.status_sentence.contains("阻塞"));

        let mut exc_prog: ChapterProgress = progress1.clone();
        exc_prog.status = ChapterProgressStatus::Exception;
        exc_prog.previous_exception = Some(ChapterProgressException {
            kind: PlanExceptionKind::Other,
            detail: "未预料的异常".to_owned(),
        });
        let exception = summarize_chapter_status(Some(&plan1), Some(&exc_prog), ExecuteMode::Live);
        assert_eq!(exception.phase, ChapterPanelPhase::Exception);
        assert_eq!(exception.detail_reason.as_deref(), Some("未预料的异常"));
        assert!(exception.status_sentence.contains("异常停止"));

        let aborted_prog = abort_chapter(&progress1, "用户中止", NOW);
        let aborted =
            summarize_chapter_status(Some(&plan1), Some(&aborted_prog), ExecuteMode::Live);
        assert_eq!(aborted.phase, ChapterPanelPhase::Aborted);
        assert_eq!(aborted.detail_reason.as_deref(), Some("用户中止"));

        let done1 = finish_chapter(&progress1, NOW);
        let planning_ch2 = summarize_chapter_status(Some(&plan1), Some(&done1), ExecuteMode::Live);
        assert_eq!(planning_ch2.cleared_chapters, 1);
        assert_eq!(planning_ch2.display_chapter, 2);
        assert_eq!(planning_ch2.phase, ChapterPanelPhase::Planning);
        assert_eq!(planning_ch2.stations_total, 0);

        let plan23 = sample_plan(23);
        let mut prog23 = new_chapter_progress(&plan23, &ProgressStartOptions::new("ff5", NOW));
        prog23 = mark_station(&prog23, 0, 0, ChapterStationStatus::Done, "ok", NOW);
        prog23 = mark_station(&prog23, 0, 1, ChapterStationStatus::Skipped, "skip", NOW);
        let done23 = finish_chapter(&prog23, NOW);
        let completed = summarize_chapter_status(Some(&plan23), Some(&done23), ExecuteMode::Live);
        assert_eq!(completed.cleared_chapters, 23);
        assert_eq!(completed.next_chapter, None);
        assert_eq!(completed.display_chapter, 23);
        assert_eq!(completed.phase, ChapterPanelPhase::Completed);
        assert_eq!(completed.stations_done_or_skipped, 2);
        assert_eq!(completed.stations_total, 2);
    }
}
