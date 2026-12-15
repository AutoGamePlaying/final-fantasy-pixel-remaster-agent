//! Chapter progress state and its one writer (`docs/game-split.md` §3.6 file writes, §4
//! `runner/progress`, §5 task K and §7 item 6; `docs/rust-plan.md` §2). Progress is scoped to one
//! chapter run: the v2 plan supplies every station row up front, and only this module changes a
//! row's status. The atomic file write itself stays in `crate::plan::write_chapter_progress`.
//!
//! Corresponds to `src/runner/progress.ts`. Every transition returns a new [`ChapterProgress`]
//! value and the caller persists it after the station event, so a later resume can trust each
//! done/skipped row (11-11 live: blanket done notes and empty notes are not trusted; see
//! [`trusted_station`]).

use std::path::Path;

use tokio_util::sync::CancellationToken;

use crate::plan::validate::js_trim;
use crate::plan::{
    ChapterPlan, ChapterProgress, ChapterProgressException, ChapterProgressSegment,
    ChapterProgressStation, ChapterProgressStatus, ChapterStationStatus, PlanExceptionKind,
    PlanStoreError, StationTarget, write_chapter_progress,
};
use crate::resume::ResumePosition;

/// The old run wrote this note when it marked every station done without running them.
pub const BLANKET_DONE_NOTE: &str = "之前的运行已完成";

/// Execution status of one station row inside [`ChapterProgress`].
pub type ProgressStationStatus = ChapterStationStatus;

/// Options passed to [`new_chapter_progress`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressStartOptions {
    pub game: String,
    pub now: String,
    pub revision: Option<i64>,
}

impl ProgressStartOptions {
    /// Creates options for a new chapter run with the default revision (`1`).
    pub fn new(game: impl Into<String>, now: impl Into<String>) -> Self {
        Self {
            game: game.into(),
            now: now.into(),
            revision: None,
        }
    }
}

/// Stable identity of a v2 target; display names may change without changing the station.
pub fn target_key(target: &StationTarget) -> String {
    match target {
        StationTarget::Map(reference) => format!("map:{}", reference.map_id),
        StationTarget::Event(reference) => {
            format!(
                "event:{}:{}#{}",
                reference.map_id, reference.file, reference.entity_id
            )
        }
        StationTarget::Npc(reference) => {
            format!(
                "npc:{}:{}#{}",
                reference.map_id, reference.file, reference.entity_id
            )
        }
        StationTarget::Chest(reference) => {
            format!("chest:{}:{}", reference.map_id, reference.flag_id)
        }
        StationTarget::HiddenItem(reference) => {
            let flag = reference
                .flag_id
                .map(|value| value.to_string())
                .unwrap_or_default();
            let cell = reference
                .cell
                .map(|[x, y]| format!("{x},{y}"))
                .unwrap_or_default();
            let content = reference
                .content_id
                .map(|value| value.to_string())
                .unwrap_or_default();
            format!("hiddenItem:{}:{flag}:{cell}:{content}", reference.map_id)
        }
        StationTarget::Shop(reference) => format!("shop:{}", reference.shop_id),
        StationTarget::Boss(reference) => format!("boss:{}", reference.group_id),
        StationTarget::Exit(reference) => {
            let to_map = reference
                .to_map
                .map(|value| value.to_string())
                .unwrap_or_default();
            let to_point = reference
                .to_point
                .map(|value| value.to_string())
                .unwrap_or_default();
            format!(
                "exit:{}:{},{}:{to_map}:{to_point}",
                reference.map_id, reference.cell[0], reference.cell[1]
            )
        }
        StationTarget::SavePoint(reference) => {
            format!(
                "savePoint:{}:{},{}",
                reference.map_id, reference.cell[0], reference.cell[1]
            )
        }
        StationTarget::RestorePoint(reference) => {
            format!(
                "restorePoint:{}:{},{}",
                reference.map_id, reference.cell[0], reference.cell[1]
            )
        }
    }
}

/// Stable identity of a station combining its action and target key.
pub fn station_key(target: &StationTarget, action: &str) -> String {
    format!("{action}:{}", target_key(target))
}

/// A new chapter run: every station pending, no fallback recorded yet.
pub fn new_chapter_progress(plan: &ChapterPlan, options: &ProgressStartOptions) -> ChapterProgress {
    ChapterProgress {
        game: options.game.clone(),
        chapter: plan.chapter,
        goal: plan.goal.clone(),
        revision: options.revision.unwrap_or(1),
        started_at: options.now.clone(),
        updated_at: options.now.clone(),
        finished_at: None,
        status: ChapterProgressStatus::Running,
        segment: 0,
        segments: plan
            .segments
            .iter()
            .map(|segment| ChapterProgressSegment {
                section: segment.section.clone(),
                stations: segment
                    .stations
                    .iter()
                    .map(|station| ChapterProgressStation {
                        index: station.index,
                        target: station.target.clone(),
                        do_action: station.do_action,
                        status: ChapterStationStatus::Pending,
                        note: String::new(),
                    })
                    .collect(),
            })
            .collect(),
        fallbacks: Vec::new(),
        previous_exception: None,
        blocked_text: None,
    }
}

/// A station is only trusted as finished when its status says so and it has a real note. Empty
/// notes and the old blanket note are deliberately not enough after a crash (11-11 live).
pub fn trusted_station(station: &ChapterProgressStation) -> bool {
    if !matches!(
        station.status,
        ChapterStationStatus::Done | ChapterStationStatus::Skipped
    ) {
        return false;
    }
    let note = js_trim(&station.note);
    !note.is_empty() && note != BLANKET_DONE_NOTE
}

/// Result of comparing a persisted [`ChapterProgress`] against a [`ChapterPlan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanMismatch {
    pub ok: bool,
    pub problems: Vec<String>,
}

/// A progress file belongs to exactly one plan. A changed goal, section, station target or action
/// is a different plan, so resuming it would pair completed rows with other work. The caller must
/// start over with `abandon` or submit a matching plan.
pub fn compare_progress_to_plan(progress: &ChapterProgress, plan: &ChapterPlan) -> PlanMismatch {
    let mut problems = Vec::new();
    if progress.chapter != plan.chapter {
        problems.push(format!(
            "章号 {} ≠ 计划第 {} 章",
            progress.chapter, plan.chapter
        ));
    }
    if progress.goal != plan.goal {
        problems.push("章目标文字变了".to_owned());
    }
    if progress.segments.len() != plan.segments.len() {
        problems.push(format!(
            "段数 {} ≠ 计划的 {}",
            progress.segments.len(),
            plan.segments.len()
        ));
    }
    let count = progress.segments.len().min(plan.segments.len());
    for segment in 0..count {
        let old = &progress.segments[segment];
        let next = &plan.segments[segment];
        if old.section != next.section {
            problems.push(format!(
                "第 {} 段节名「{}」≠「{}」",
                segment + 1,
                old.section,
                next.section
            ));
        }
        if old.stations.len() != next.stations.len() {
            problems.push(format!(
                "第 {} 段站数 {} ≠ {}",
                segment + 1,
                old.stations.len(),
                next.stations.len()
            ));
            continue;
        }
        for station in 0..old.stations.len() {
            let seen = &old.stations[station];
            let planned = &next.stations[station];
            if seen.do_action != planned.do_action {
                problems.push(format!(
                    "第 {} 段第 {} 站动作 {} ≠ {}",
                    segment + 1,
                    station + 1,
                    seen.do_action,
                    planned.do_action
                ));
            }
            if target_key(&seen.target) != target_key(&planned.target) {
                problems.push(format!(
                    "第 {} 段第 {} 站目标变了",
                    segment + 1,
                    station + 1
                ));
            }
        }
    }
    PlanMismatch {
        ok: problems.is_empty(),
        problems,
    }
}

/// The first station a normal resume must execute, or `None` when every station finished.
pub fn first_unfinished_station(progress: &ChapterProgress) -> Option<ResumePosition> {
    for (segment, row) in progress.segments.iter().enumerate() {
        for (station, entry) in row.stations.iter().enumerate() {
            if !trusted_station(entry) {
                return Some(ResumePosition { segment, station });
            }
        }
    }
    None
}

fn replace_station<F>(
    progress: &ChapterProgress,
    segment: usize,
    station: usize,
    update: F,
    now: impl Into<String>,
) -> ChapterProgress
where
    F: FnOnce(&mut ChapterProgressStation),
{
    let mut next = progress.clone();
    if let Some(row) = next.segments.get_mut(segment)
        && let Some(entry) = row.stations.get_mut(station)
    {
        update(entry);
    }
    next.updated_at = now.into();
    next
}

/// Returns a copy of `progress` with one station row's status/note updated and `updated_at` set.
pub fn mark_station(
    progress: &ChapterProgress,
    segment: usize,
    station: usize,
    status: ProgressStationStatus,
    note: impl Into<String>,
    now: impl Into<String>,
) -> ChapterProgress {
    let note = note.into();
    replace_station(
        progress,
        segment,
        station,
        |entry| {
            entry.status = status;
            entry.note = note;
        },
        now,
    )
}

/// Marks a previously stopped/blocked progress record as running again, carrying any prior
/// `blocked_text` into `previous_exception`.
pub fn mark_resumed(progress: &ChapterProgress, now: impl Into<String>) -> ChapterProgress {
    let mut next = progress.clone();
    next.previous_exception = match (progress.status, progress.blocked_text.as_ref()) {
        (ChapterProgressStatus::Blocked, Some(detail)) => Some(ChapterProgressException {
            kind: PlanExceptionKind::Other,
            detail: detail.clone(),
        }),
        _ => progress.previous_exception.clone(),
    };
    next.status = ChapterProgressStatus::Running;
    next.finished_at = None;
    next.updated_at = now.into();
    next.blocked_text = None;
    next
}

/// Marks a chapter progress record as blocked with the given explanation and finish timestamp.
pub fn block_chapter(
    progress: &ChapterProgress,
    blocked_text: impl Into<String>,
    now: impl Into<String>,
) -> ChapterProgress {
    let now = now.into();
    let mut next = progress.clone();
    next.status = ChapterProgressStatus::Blocked;
    next.blocked_text = Some(blocked_text.into());
    next.finished_at = Some(now.clone());
    next.updated_at = now;
    next
}

/// Marks a chapter progress record as finished (`done`).
pub fn finish_chapter(progress: &ChapterProgress, now: impl Into<String>) -> ChapterProgress {
    let now = now.into();
    let mut next = progress.clone();
    next.status = ChapterProgressStatus::Done;
    next.finished_at = Some(now.clone());
    next.updated_at = now;
    next
}

/// Marks a chapter progress record as aborted with the given detail and finish timestamp.
pub fn abort_chapter(
    progress: &ChapterProgress,
    detail: impl Into<String>,
    now: impl Into<String>,
) -> ChapterProgress {
    let now = now.into();
    let mut next = progress.clone();
    next.status = ChapterProgressStatus::Aborted;
    next.blocked_text = Some(detail.into());
    next.finished_at = Some(now.clone());
    next.updated_at = now;
    next
}

/// Appends one trimmed, deduplicated fallback line to `progress.fallbacks`.
pub fn add_fallback(progress: &ChapterProgress, line: &str) -> ChapterProgress {
    let value = js_trim(line);
    if value.is_empty() || progress.fallbacks.iter().any(|entry| entry == value) {
        return progress.clone();
    }
    let mut next = progress.clone();
    next.fallbacks.push(value.to_owned());
    next
}

/// Save one chapter progress file through the plan store's atomic writer.
pub async fn save_chapter_progress(
    game: &str,
    progress: &ChapterProgress,
    path: Option<&Path>,
    cancel: &CancellationToken,
) -> Result<(), PlanStoreError> {
    write_chapter_progress(game, progress, path, cancel).await
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use ffpr_skills::battle::rules::Strategy;

    use crate::plan::{
        BossReference, ChapterBossLostFallback, ChapterFallback, ChapterPlan, ChestReference,
        EventReference, MapReference, PlanBoss, PlanEquipMode, PlanPrep, PlanStation,
        PlanStationAction, RestorePointReference, SavePointReference, SegmentPlan, StationTarget,
    };

    pub const NOW: &str = "2026-01-01T00:00:00.000Z";

    pub fn boss_target() -> StationTarget {
        StationTarget::Boss(BossReference {
            group_id: 900,
            name: None,
        })
    }

    pub fn chest_target() -> StationTarget {
        StationTarget::Chest(ChestReference {
            map_id: 10,
            flag_id: 11,
            name: None,
        })
    }

    pub fn restore_target() -> StationTarget {
        StationTarget::RestorePoint(RestorePointReference {
            map_id: 10,
            cell: [3, 3],
            name: None,
        })
    }

    pub fn save_target() -> StationTarget {
        StationTarget::SavePoint(SavePointReference {
            map_id: 10,
            cell: [1, 3],
            name: None,
        })
    }

    pub fn road_target() -> StationTarget {
        StationTarget::Map(MapReference {
            map_id: 12,
            name: None,
        })
    }

    fn station(
        index: i64,
        action: PlanStationAction,
        target: StationTarget,
        optional: Option<bool>,
    ) -> PlanStation {
        PlanStation {
            index,
            target,
            do_action: action,
            why: None,
            choose: None,
            until: None,
            items: None,
            optional,
            book: None,
        }
    }

    fn segment(index: i64, section: &str, stations: Vec<PlanStation>) -> SegmentPlan {
        SegmentPlan {
            version: 2,
            index,
            section: section.to_owned(),
            goal: format!("跑完{section}"),
            prep: PlanPrep {
                jobs: Vec::new(),
                equip: PlanEquipMode::Keep,
                buy: Vec::new(),
                rows: Vec::new(),
            },
            stations,
            battle: Vec::new(),
            bosses: vec![PlanBoss {
                target: BossReference {
                    group_id: 900,
                    name: None,
                },
                heal_first: false,
                save_first: None,
                tables: vec![Strategy::default()],
                notes: None,
            }],
            turn_back: Vec::new(),
            notes: None,
            dropped: None,
        }
    }

    /// Mirrors `chapterOne()` in `test/runner/chapter/plan.ts`.
    pub fn chapter_one() -> ChapterPlan {
        ChapterPlan {
            version: 2,
            chapter: 1,
            goal: "在假游戏里跑完测试章".to_owned(),
            end_event: Some(EventReference {
                map_id: 10,
                file: "ev_boss.json".to_owned(),
                entity_id: 6,
                name: None,
            }),
            segments: vec![
                segment(
                    0,
                    "营地",
                    vec![
                        station(0, PlanStationAction::Open, chest_target(), None),
                        station(1, PlanStationAction::Boss, boss_target(), None),
                        station(2, PlanStationAction::Heal, restore_target(), None),
                    ],
                ),
                segment(
                    1,
                    "上路",
                    vec![
                        station(0, PlanStationAction::Save, save_target(), Some(true)),
                        station(1, PlanStationAction::Move, road_target(), None),
                    ],
                ),
            ],
            growth: Vec::new(),
            fallback: ChapterFallback {
                retries: 1,
                boss_lost: ChapterBossLostFallback {
                    levels: 1,
                    where_map: Some(MapReference {
                        map_id: 12,
                        name: None,
                    }),
                    tries: 1,
                },
                skip_optional: true,
                heal_below_pct: 30.0,
            },
            skipped: None,
            notes: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use ffpr_data::parity::canonical_json;
    use serde_json::Value;
    use tokio_util::sync::CancellationToken;

    use super::test_helpers::{NOW, chapter_one};
    use super::{
        BLANKET_DONE_NOTE, ProgressStartOptions, abort_chapter, add_fallback, block_chapter,
        compare_progress_to_plan, finish_chapter, first_unfinished_station, mark_resumed,
        mark_station, new_chapter_progress, save_chapter_progress, station_key, target_key,
        trusted_station,
    };
    use crate::plan::{
        BossReference, ChapterProgressException, ChapterProgressStatus, ChapterStationStatus,
        ChestReference, EventReference, ExitReference, HiddenItemReference, MapReference,
        NpcReference, PlanExceptionKind, PlanStationAction, RestorePointReference,
        SavePointReference, ShopReference, StationTarget, read_chapter_progress,
    };
    use crate::resume::ResumePosition;

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("ffpr-progress-{label}-{}-{id}", std::process::id()));
            fs::create_dir_all(&path).expect("create temp test directory");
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

    #[test]
    fn new_progress_starts_pending_with_stable_station_and_target_keys() {
        let plan = chapter_one();
        let progress = new_chapter_progress(&plan, &ProgressStartOptions::new("ff1", NOW));
        assert_eq!(progress.status, ChapterProgressStatus::Running);
        assert_eq!(progress.segments.len(), 2);
        assert_eq!(
            progress.segments[0].stations[1].status,
            ChapterStationStatus::Pending
        );
        assert_eq!(
            target_key(&StationTarget::Chest(ChestReference {
                map_id: 10,
                flag_id: 11,
                name: None,
            })),
            "chest:10:11"
        );
        assert_eq!(
            station_key(
                &StationTarget::Map(MapReference {
                    map_id: 12,
                    name: None,
                }),
                "move"
            ),
            "move:map:12"
        );
        assert_eq!(progress.game, "ff1");
    }

    #[test]
    fn target_key_covers_every_station_target_kind() {
        assert_eq!(
            target_key(&StationTarget::Event(EventReference {
                map_id: 189,
                file: "ev_e_0003.json".to_owned(),
                entity_id: 8,
                name: Some("ignored".to_owned()),
            })),
            "event:189:ev_e_0003.json#8"
        );
        assert_eq!(
            target_key(&StationTarget::Npc(NpcReference {
                map_id: 189,
                file: "ev_e_0004.json".to_owned(),
                entity_id: 15,
                name: None,
            })),
            "npc:189:ev_e_0004.json#15"
        );
        assert_eq!(
            target_key(&StationTarget::HiddenItem(HiddenItemReference {
                map_id: 11,
                flag_id: Some(8),
                cell: None,
                content_id: None,
                name: None,
            })),
            "hiddenItem:11:8::"
        );
        assert_eq!(
            target_key(&StationTarget::HiddenItem(HiddenItemReference {
                map_id: 11,
                flag_id: None,
                cell: Some([4, 5]),
                content_id: Some(99),
                name: None,
            })),
            "hiddenItem:11::4,5:99"
        );
        assert_eq!(
            target_key(&StationTarget::Shop(ShopReference {
                shop_id: 3,
                name: None,
            })),
            "shop:3"
        );
        assert_eq!(
            target_key(&StationTarget::Boss(BossReference {
                group_id: 900,
                name: None,
            })),
            "boss:900"
        );
        assert_eq!(
            target_key(&StationTarget::Exit(ExitReference {
                map_id: 1,
                cell: [2, 3],
                to_map: Some(4),
                to_point: None,
                name: None,
            })),
            "exit:1:2,3:4:"
        );
        assert_eq!(
            target_key(&StationTarget::SavePoint(SavePointReference {
                map_id: 10,
                cell: [1, 3],
                name: None,
            })),
            "savePoint:10:1,3"
        );
        assert_eq!(
            target_key(&StationTarget::RestorePoint(RestorePointReference {
                map_id: 10,
                cell: [3, 3],
                name: None,
            })),
            "restorePoint:10:3,3"
        );
    }

    #[test]
    fn done_without_trusted_note_is_not_finished_and_resume_reruns_it() {
        let plan = chapter_one();
        let mut progress = new_chapter_progress(&plan, &ProgressStartOptions::new("ff1", NOW));
        progress = mark_station(&progress, 0, 0, ChapterStationStatus::Done, "", NOW);
        assert!(!trusted_station(&progress.segments[0].stations[0]));
        assert_eq!(
            first_unfinished_station(&progress),
            Some(ResumePosition {
                segment: 0,
                station: 0,
            })
        );

        let blanket = mark_station(
            &progress,
            0,
            0,
            ChapterStationStatus::Done,
            BLANKET_DONE_NOTE,
            NOW,
        );
        assert!(!trusted_station(&blanket.segments[0].stations[0]));

        progress = mark_station(
            &progress,
            0,
            0,
            ChapterStationStatus::Done,
            "宝箱旗标 11 已开",
            NOW,
        );
        assert!(trusted_station(&progress.segments[0].stations[0]));
        assert_eq!(
            first_unfinished_station(&progress),
            Some(ResumePosition {
                segment: 0,
                station: 1,
            })
        );
    }

    #[tokio::test]
    async fn progress_round_trips_through_disk_and_preserves_blocked_and_done_reasons() {
        let dir = TempDir::new("roundtrip");
        let path = dir.path().join("progress.json");
        let cancel = CancellationToken::new();
        let plan = chapter_one();
        let mut progress = new_chapter_progress(&plan, &ProgressStartOptions::new("ff1", NOW));
        progress = add_fallback(&progress, "测试兜底");
        progress = add_fallback(&progress, "  测试兜底  ");
        progress = add_fallback(&progress, "   ");
        progress = block_chapter(&progress, "第 1 段第 2 站阻塞：测试原因", NOW);
        save_chapter_progress("ff1", &progress, Some(&path), &cancel)
            .await
            .expect("save_chapter_progress");

        let read = read_chapter_progress("ff1", Some(&path), &cancel)
            .await
            .expect("read_chapter_progress")
            .expect("progress present");
        assert_eq!(read.status, ChapterProgressStatus::Blocked);
        assert!(
            read.blocked_text
                .as_deref()
                .unwrap_or("")
                .contains("测试原因")
        );
        assert_eq!(read.fallbacks, vec!["测试兜底"]);

        let resumed = mark_resumed(&read, "2026-01-01T00:05:00.000Z");
        assert_eq!(resumed.status, ChapterProgressStatus::Running);
        assert_eq!(resumed.finished_at, None);
        assert_eq!(resumed.blocked_text, None);
        assert_eq!(
            resumed.previous_exception,
            Some(ChapterProgressException {
                kind: PlanExceptionKind::Other,
                detail: "第 1 段第 2 站阻塞：测试原因".to_owned(),
            })
        );

        let aborted = abort_chapter(&resumed, "用户中断", "2026-01-01T00:06:00.000Z");
        assert_eq!(aborted.status, ChapterProgressStatus::Aborted);
        assert_eq!(aborted.blocked_text.as_deref(), Some("用户中断"));

        let done = finish_chapter(&read, NOW);
        assert_eq!(done.status, ChapterProgressStatus::Done);
        assert_eq!(done.finished_at.as_deref(), Some(NOW));
    }

    #[test]
    fn changed_goal_or_station_prevents_resume() {
        let plan = chapter_one();
        let progress = new_chapter_progress(&plan, &ProgressStartOptions::new("ff1", NOW));
        assert!(compare_progress_to_plan(&progress, &plan).ok);

        let mut changed_goal_plan = plan.clone();
        changed_goal_plan.goal = "另一个目标".to_owned();
        let changed_goal = compare_progress_to_plan(&progress, &changed_goal_plan);
        assert!(!changed_goal.ok);
        assert!(changed_goal.problems.join("；").contains("章目标"));

        let mut changed_station_plan = plan.clone();
        changed_station_plan.segments[0].stations[0].do_action = PlanStationAction::Move;
        assert!(!compare_progress_to_plan(&progress, &changed_station_plan).ok);
    }

    #[tokio::test]
    async fn real_progress_files_round_trip_with_unchanged_format() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let cancel = CancellationToken::new();

        for relative in [
            ".deps/run/chapter-progress-ff5.json",
            ".deps/run/task86-accept-progress.json",
            ".deps/run/task86-deepseek-progress.json",
            ".deps/run/task86-scholar-progress.json",
        ] {
            let path = root.join(relative);
            if !path.is_file() {
                eprintln!("skipping {}: not present", path.display());
                continue;
            }
            let original = fs::read_to_string(&path).expect("read real progress file");
            let loaded = read_chapter_progress("ff5", Some(&path), &cancel)
                .await
                .expect("read_chapter_progress")
                .expect("progress present");
            let dir = TempDir::new("real-deps-rt");
            let out = dir.path().join("progress.json");
            save_chapter_progress("ff5", &loaded, Some(&out), &cancel)
                .await
                .expect("save_chapter_progress");
            let written = fs::read_to_string(&out).expect("read written progress");
            assert_eq!(
                written,
                original,
                "{} differed after read + save",
                path.display()
            );
        }

        // `../ffpr-live-ch1tail/run/chapter-progress-ff5.json` contains model-emitted target
        // objects with alphabetical keys; per task 153/154 contract, Rust normalizes target key
        // order to the TS interface declaration order while preserving every field and value.
        let ch1tail = root.join("../ffpr-live-ch1tail/run/chapter-progress-ff5.json");
        if ch1tail.is_file() {
            let original = fs::read_to_string(&ch1tail).expect("read ch1tail progress");
            let loaded = read_chapter_progress("ff5", Some(&ch1tail), &cancel)
                .await
                .expect("read ch1tail progress")
                .expect("ch1tail progress present");
            let dir = TempDir::new("real-ch1tail-rt");
            let out_first = dir.path().join("first.json");
            let out_second = dir.path().join("second.json");
            save_chapter_progress("ff5", &loaded, Some(&out_first), &cancel)
                .await
                .expect("save first ch1tail progress");
            let first_text = fs::read_to_string(&out_first).expect("read first written");
            let original_val: Value = serde_json::from_str(&original).expect("parse original json");
            let written_val: Value = serde_json::from_str(&first_text).expect("parse written json");
            assert_eq!(
                canonical_json(&written_val),
                canonical_json(&original_val),
                "ch1tail progress semantic content differed"
            );

            let reloaded = read_chapter_progress("ff5", Some(&out_first), &cancel)
                .await
                .expect("reload ch1tail progress")
                .expect("reloaded ch1tail present");
            save_chapter_progress("ff5", &reloaded, Some(&out_second), &cancel)
                .await
                .expect("save second ch1tail progress");
            let second_text = fs::read_to_string(&out_second).expect("read second written");
            assert_eq!(
                second_text, first_text,
                "ch1tail progress second round-trip differed"
            );
        } else {
            eprintln!("skipping {}: not present", ch1tail.display());
        }
    }
}
