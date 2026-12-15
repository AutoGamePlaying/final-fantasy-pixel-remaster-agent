//! Chapter execution test harness and extra helpers mirroring `test/runner/chapter/helpers.ts`,
//! `fake-game.ts` (`BOSS_START`), and `plan.ts` (`chapterOne`). Kept separate so existing files
//! under `testing/` stay untouched.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once, PoisonError};

use ffpr_data::{FlagGraph, GameData};
use ffpr_io::GameIO;
use ffpr_io::sim::Facing;
use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;

use crate::chapter::{
    ChapterError, ChapterNowFn, ChapterOptions, ChapterRunResult, execute_chapter,
};
use crate::log::{RunEvent, RunEventInput, RunEventType, RunLogSink};
use crate::plan::{ChapterPlan, ChapterProgress, PlanStationAction};
use crate::station::{RunnerContextInput, create_runner_context};
use crate::testing::chapter_fake_game::ChapterStart;
use crate::testing::chapter_helpers::TestLog;
use crate::testing::plan::{
    boss_target, chapter, chest_target, restore_target, road_target, save_target, segment, station,
};
use crate::testing::station_fake_game::station_fixture_deps;

const FIXED_NOW_SECONDS: i64 = 1_767_225_600;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Mirrors `BOSS_START` in `test/runner/chapter/fake-game.ts`.
pub fn boss_start() -> ChapterStart {
    ChapterStart {
        map_id: 10,
        cell: [2, 2],
        facing: Some(Facing::Up),
    }
}

/// Mirrors `chapterOne()` in `test/runner/chapter/plan.ts`.
pub fn chapter_one() -> ChapterPlan {
    let mut optional_save = station(0, PlanStationAction::Save, save_target());
    optional_save.optional = Some(true);
    chapter(vec![
        segment(
            0,
            "营地",
            vec![
                station(0, PlanStationAction::Open, chest_target()),
                station(1, PlanStationAction::Boss, boss_target()),
                station(2, PlanStationAction::Heal, restore_target()),
            ],
        ),
        segment(
            1,
            "上路",
            vec![
                optional_save,
                station(1, PlanStationAction::Move, road_target()),
            ],
        ),
    ])
}

/// Mirrors `ensure_station_process_env` in `station.rs`, sharing `station_fixture_deps()` so
/// parallel `station.rs` cross-map tests and `chapter.rs` tests never race on `FFPR_DEPS` /
/// `FFPR_GAME_EXPORT`. `create_chapter_game` passes `chapter_fixture_env()` directly for its
/// own game data and repository; the process env is only read by `reach`'s script-edge loader
/// (maps 15–16 in the station fixture, leaving chapter maps 10–13 unaffected).
pub fn ensure_chapter_process_env() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let root = station_fixture_deps();
        // SAFETY: like the TS fixture (`process.env.FFPR_DEPS = ...`), `reach` reads the
        // process environment. Other test threads only touch the environment through `std::env`,
        // which serializes reads and writes with its own lock; nothing in this test binary reads
        // it through libc directly.
        unsafe {
            std::env::set_var("FFPR_DEPS", &root);
            std::env::set_var("FFPR_GAME_EXPORT", &root);
        }
    });
}

/// Event coordinates at which [`HarnessLog`] simulates a mid-chapter crash by cancelling the
/// active run's cancellation token (matching `TestLog.failAt` in `test/runner/chapter/helpers.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailAt {
    pub event_type: RunEventType,
    pub segment: i64,
    pub station: i64,
}

/// Wraps [`TestLog`] with `fail_at` crash injection via the active run's [`CancellationToken`].
pub struct HarnessLog {
    inner: TestLog,
    fail_at: Mutex<Option<FailAt>>,
    active_cancel: Mutex<Option<CancellationToken>>,
}

impl HarnessLog {
    pub fn new() -> Self {
        Self {
            inner: TestLog::new(),
            fail_at: Mutex::new(None),
            active_cancel: Mutex::new(None),
        }
    }

    pub fn run(&self) -> &str {
        self.inner.run()
    }

    pub fn events(&self) -> Vec<RunEvent> {
        self.inner.events()
    }

    pub fn by_type(&self, event_type: RunEventType) -> Vec<RunEvent> {
        self.inner.by_type(event_type)
    }

    pub fn set_fail_at(&self, fail_at: Option<FailAt>) {
        *self.fail_at.lock().unwrap_or_else(PoisonError::into_inner) = fail_at;
    }

    fn set_active_cancel(&self, cancel: Option<CancellationToken>) {
        *self
            .active_cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = cancel;
    }
}

impl Default for HarnessLog {
    fn default() -> Self {
        Self::new()
    }
}

impl RunLogSink for HarnessLog {
    fn record(&self, event: RunEventInput) {
        let matched = {
            let mut guard = self.fail_at.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(target) = *guard
                && event.event_type == target.event_type
                && event.segment == Some(target.segment)
                && event.station == Some(target.station)
            {
                *guard = None;
                true
            } else {
                false
            }
        };
        if matched {
            if let Some(cancel) = self
                .active_cancel
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
            {
                cancel.cancel();
            }
            return;
        }
        self.inner.record(event);
    }
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("ffpr-chapter-{label}-{}-{id}", std::process::id()));
        fs::create_dir_all(&path).expect("create temp chapter test directory");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn fixed_now() -> ChapterNowFn {
    Arc::new(|| {
        OffsetDateTime::from_unix_timestamp(FIXED_NOW_SECONDS).unwrap_or(OffsetDateTime::UNIX_EPOCH)
    })
}

/// Test harness matching `ChapterHarness` in `test/runner/chapter/helpers.ts`.
pub struct ChapterHarness<'a> {
    pub log: HarnessLog,
    _dir: TempDir,
    progress_path: PathBuf,
    io: &'a dyn GameIO,
    data: &'a GameData,
    graph: &'a Mutex<FlagGraph>,
}

impl<'a> ChapterHarness<'a> {
    pub fn progress_path(&self) -> &Path {
        &self.progress_path
    }

    pub async fn run(
        &self,
        plan: &ChapterPlan,
        progress: Option<&ChapterProgress>,
        mut options: ChapterOptions,
        cancel: Option<CancellationToken>,
    ) -> Result<ChapterRunResult, ChapterError> {
        let run_cancel = cancel.unwrap_or_default();
        self.log.set_active_cancel(Some(run_cancel.clone()));
        if options.progress_path.is_none() {
            options.progress_path = Some(self.progress_path.clone());
        }
        if options.now.is_none() {
            options.now = Some(fixed_now());
        }
        let graph = self
            .graph
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut input = RunnerContextInput::new(self.io, self.data, &self.log);
        input.chapter = Some(1);
        input.graph = Some(&graph);
        let context = create_runner_context(input);
        let result = execute_chapter(&context, plan, progress, options, &run_cancel).await;
        self.log.set_active_cancel(None);
        result
    }
}

pub fn harness<'a>(
    io: &'a dyn GameIO,
    data: &'a GameData,
    graph: &'a Mutex<FlagGraph>,
) -> ChapterHarness<'a> {
    let dir = TempDir::new("harness");
    let progress_path = dir.path.join("chapter-progress.json");
    ChapterHarness {
        log: HarnessLog::new(),
        _dir: dir,
        progress_path,
        io,
        data,
        graph,
    }
}
