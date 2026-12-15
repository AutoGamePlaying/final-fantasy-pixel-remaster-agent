//! Chapter test helpers that do not depend on the chapter executor
//! (`test/runner/chapter/helpers.ts`). `harness` waits for the chapter layer (task 157).

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;

use crate::log::{RunEvent, RunEventInput, RunEventType, RunLogSink, format_iso_millis};
use crate::plan::{ChapterProgress, PlanStoreError, read_chapter_progress};

const STARTED_SECONDS: i64 = 1_767_225_600;

/// In-memory run log with a fixed run id, enough for `buildChapterRunReport`.
pub struct TestLog {
    run: String,
    events: Mutex<Vec<RunEvent>>,
    sequence: AtomicU64,
}

impl TestLog {
    pub fn new() -> Self {
        Self {
            run: "test-run".to_owned(),
            events: Mutex::new(Vec::new()),
            sequence: AtomicU64::new(0),
        }
    }

    pub fn run(&self) -> &str {
        &self.run
    }

    pub fn events(&self) -> Vec<RunEvent> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn by_type(&self, event_type: RunEventType) -> Vec<RunEvent> {
        self.events()
            .into_iter()
            .filter(|event| event.event_type == event_type)
            .collect()
    }
}

impl Default for TestLog {
    fn default() -> Self {
        Self::new()
    }
}

impl RunLogSink for TestLog {
    fn record(&self, input: RunEventInput) {
        let sequence = self.sequence.fetch_add(1, Ordering::SeqCst);
        let at = format_iso_millis(
            OffsetDateTime::from_unix_timestamp(STARTED_SECONDS + sequence as i64)
                .unwrap_or(OffsetDateTime::UNIX_EPOCH),
        );
        let event = RunEvent::from_input(at, self.run.clone(), None, None, None, input);
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}

pub async fn read_progress(
    game: &str,
    path: &Path,
    cancel: &CancellationToken,
) -> Result<Option<ChapterProgress>, PlanStoreError> {
    read_chapter_progress(game, Some(path), cancel).await
}

pub fn station_status(progress: &ChapterProgress, segment: usize, station: usize) -> &'static str {
    progress
        .segments
        .get(segment)
        .and_then(|row| row.stations.get(station))
        .map_or("missing", |row| row.status.as_str())
}
