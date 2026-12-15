//! The live battle session and the per-game battle log: one JSON line per battle under
//! `<runDir>`, the record in progress, the last 30 records, and the views the sidebar and summary
//! report read. Turns come from typed battle-menu replies and events from the io stream; nothing
//! here queries a bridge.
//!
//! Corresponds to `src/skills/battle/record/session.ts` (`docs/migration-plan.md` §6 M5).

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use ffpr_data::shared::py_round;
use ffpr_io::{ReplyError, StreamEvent, parse_stream_event};
use serde_json::Value;
use thiserror::Error;
use tokio::fs::{self, OpenOptions};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use super::events::{BattleStreamEvent, parse_battle_event};
use super::summary::summarize;
use super::types::{
    BattleGap, BattleKind, BattleLiveView, BattleRecord, BattleRecordEvent, BattleRecordView,
    BattleResult, BattleRewrite, BattleStart, BattleSummaryView, BattleTable, BattleTurnInput,
    BattleTurnRecord, BattleUnit, UnitSide,
};
use super::units::changes_for;
use super::views::{BattleLiveViewInput, live_view, record_view, summary_view};

const RECENT_LIMIT: usize = 30;

/// Errors raised when reading or appending the per-game battle log.
#[derive(Debug, Error)]
pub enum BattleLogError {
    #[error("已取消战斗记录读取")]
    Cancelled,
    #[error("读不了战斗记录 {path}:{source}")]
    Read {
        path: String,
        #[source]
        source: io::Error,
    },
    #[error("写不了战斗记录 {path}:{source}")]
    Write {
        path: String,
        #[source]
        source: io::Error,
    },
}

#[derive(Debug)]
struct SessionMutable {
    party: Vec<BattleUnit>,
    enemies: Vec<BattleUnit>,
    turns: Vec<BattleTurnRecord>,
    events: Vec<BattleRecordEvent>,
    gap_notes: Vec<BattleGap>,
    rewrites: Vec<BattleRewrite>,
    finished: Option<BattleRecord>,
}

#[derive(Debug)]
struct SessionCore {
    id: i64,
    started_ms: i64,
    game: String,
    started_at: String,
    map_id: Option<i64>,
    map_name: String,
    kind: BattleKind,
    table: BattleTable,
    enemies_at_start: Vec<BattleUnit>,
    state: StdMutex<SessionMutable>,
}

impl SessionCore {
    fn view(&self) -> BattleLiveView {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        live_view(BattleLiveViewInput {
            id: self.id,
            kind: self.kind,
            map_id: self.map_id,
            map_name: &self.map_name,
            enemies: &state.enemies,
            party: &state.party,
            turns: &state.turns,
            events: &state.events,
        })
    }

    fn add_stream_event(
        &self,
        event: &StreamEvent,
        now_ms: Option<f64>,
    ) -> Option<BattleRecordEvent> {
        let now = now_ms.unwrap_or_else(|| now_epoch_ms() as f64);
        let at = elapsed_tenths(now, self.started_ms);
        let parsed = match event {
            StreamEvent::BattleAct(act) => parse_battle_event(BattleStreamEvent::Act(act), at),
            StreamEvent::BattleHit(hit) => parse_battle_event(BattleStreamEvent::Hit(hit), at),
            _ => None,
        }?;
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.events.push(parsed.clone());
        Some(parsed)
    }

    fn add_event(
        &self,
        value: &Value,
        now_ms: Option<f64>,
    ) -> Result<Option<BattleRecordEvent>, ReplyError> {
        let event = parse_stream_event(value)?;
        Ok(self.add_stream_event(&event, now_ms))
    }
}

/// One battle in progress: mutable, kept by the log and shown by the sidebar.
#[derive(Debug, Clone)]
pub struct BattleSession {
    log: BattleLog,
    core: Arc<SessionCore>,
}

impl BattleSession {
    pub fn id(&self) -> i64 {
        self.core.id
    }

    pub fn started_ms(&self) -> i64 {
        self.core.started_ms
    }

    /// Add one completed turn; `now_ms` is the pilot clock so tests can fake time.
    pub fn turn(&self, input: &BattleTurnInput, now_ms: f64) {
        let mut changes = changes_for(UnitSide::Party, &input.before_players, &input.after_players);
        changes.extend(changes_for(
            UnitSide::Enemy,
            &input.before_enemies,
            &input.after_enemies,
        ));
        let action = if input.ability.is_empty() {
            input.command.clone()
        } else {
            format!("{}:{}", input.command, input.ability)
        };
        let record = BattleTurnRecord {
            at: elapsed_tenths(now_ms, self.core.started_ms),
            actor: input.actor.clone(),
            rule: input.rule,
            condition: input.condition.clone(),
            basis: input.basis.clone(),
            text: input.text.clone(),
            action,
            target: input.target_name.clone(),
            item: input.item.clone(),
            done: input.done.clone(),
            skipped: input.skipped.clone(),
            changes,
        };
        let mut state = self
            .core
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.turns.push(record);
        if !input.after_players.is_empty() {
            state.party = input.after_players.clone();
        }
        if !input.after_enemies.is_empty() {
            state.enemies = input.after_enemies.clone();
        }
    }

    /// Write the record once and keep it in the recent list; repeated calls return the same one.
    pub async fn finish(
        &self,
        now_ms: f64,
        result: BattleResult,
        detail: impl Into<String>,
        rewrites: &[BattleRewrite],
    ) -> Result<BattleRecord, BattleLogError> {
        let detail = detail.into();
        let record = {
            let mut state = self
                .core
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(existing) = &state.finished {
                return Ok(existing.clone());
            }
            state.rewrites = rewrites.to_vec();
            let mut summary = summarize(&state.turns);
            if !state.gap_notes.is_empty() {
                summary.gaps = Some(state.gap_notes.clone());
            }
            let record = BattleRecord {
                id: self.core.id,
                game: self.core.game.clone(),
                started_at: self.core.started_at.clone(),
                ended_at: format_iso_utc(now_epoch_ms()),
                map_id: self.core.map_id,
                map_name: self.core.map_name.clone(),
                kind: self.core.kind,
                enemies: self.core.enemies_at_start.clone(),
                table: self.core.table.clone(),
                rewrites: state.rewrites.clone(),
                result,
                detail,
                seconds: elapsed_seconds(now_ms, self.core.started_ms),
                turns: state.turns.clone(),
                summary,
                events: state.events.clone(),
            };
            state.finished = Some(record.clone());
            record
        };
        self.log.complete_core(&self.core, &record).await?;
        Ok(record)
    }

    pub fn view(&self) -> BattleLiveView {
        self.core.view()
    }

    /// The pushes so far, oldest first, for the strategy snapshot (task 41).
    pub fn recent_events(&self) -> Vec<BattleRecordEvent> {
        let state = self
            .core
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.events.clone()
    }

    /// Remember the gaps the executor found; the record's summary carries them.
    pub fn note_gaps(&self, gaps: &[BattleGap]) {
        let mut state = self
            .core
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.gap_notes = gaps.to_vec();
    }

    /// The gaps found so far, for the boss rewrite's fact sheet.
    pub fn gaps(&self) -> Vec<BattleGap> {
        let state = self
            .core
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.gap_notes.clone()
    }

    /// Fold one raw io layer stream event into this battle; only `battle.act` / `battle.hit` are
    /// kept, every other type is ignored.
    pub fn add_event(
        &self,
        value: &Value,
        now_ms: Option<f64>,
    ) -> Result<Option<BattleRecordEvent>, ReplyError> {
        self.core.add_event(value, now_ms)
    }

    /// Fold one already-parsed io stream event into this battle.
    pub fn add_stream_event(
        &self,
        event: &StreamEvent,
        now_ms: Option<f64>,
    ) -> Option<BattleRecordEvent> {
        self.core.add_stream_event(event, now_ms)
    }
}

#[derive(Debug)]
struct LogState {
    next_id: i64,
    session: Option<Arc<SessionCore>>,
    records: Vec<BattleRecord>,
}

#[derive(Debug)]
struct LogInner {
    game: String,
    path: Option<PathBuf>,
    state: StdMutex<LogState>,
    write_lock: AsyncMutex<()>,
}

/// The battle log of one game: the record in progress, the last 30, and the file they append to.
#[derive(Debug, Clone)]
pub struct BattleLog {
    inner: Arc<LogInner>,
}

impl BattleLog {
    fn new(game: &str, path: Option<&Path>) -> Self {
        Self {
            inner: Arc::new(LogInner {
                game: game.to_owned(),
                path: path.map(Path::to_path_buf),
                state: StdMutex::new(LogState {
                    next_id: 1,
                    session: None,
                    records: Vec::new(),
                }),
                write_lock: AsyncMutex::new(()),
            }),
        }
    }

    /// Read the existing file, if any, so ids keep counting and recent battles survive a restart.
    pub async fn load(
        game: &str,
        path: Option<&Path>,
        cancel: &CancellationToken,
    ) -> Result<Self, BattleLogError> {
        let log = Self::new(game, path);
        let mut loaded = log.read(cancel).await?;
        if loaded.len() > RECENT_LIMIT {
            let drop_count = loaded.len() - RECENT_LIMIT;
            loaded.drain(..drop_count);
        }
        let next_id = loaded.iter().map(|record| record.id).max().unwrap_or(0) + 1;
        {
            let mut state = log
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.records = loaded;
            state.next_id = next_id;
        }
        Ok(log)
    }

    pub fn game(&self) -> &str {
        &self.inner.game
    }

    pub fn path(&self) -> Option<&Path> {
        self.inner.path.as_deref()
    }

    pub fn start(&self, start: BattleStart) -> BattleSession {
        let now_ms = now_epoch_ms();
        let started_ms = start.started_ms.unwrap_or(now_ms);
        let started_at = start.started_at.unwrap_or_else(|| format_iso_utc(now_ms));
        let kind = if start.boss {
            BattleKind::Boss
        } else {
            BattleKind::Regular
        };
        let core = {
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let id = state.next_id;
            state.next_id += 1;
            let core = Arc::new(SessionCore {
                id,
                started_ms,
                game: self.inner.game.clone(),
                started_at,
                map_id: start.map_id,
                map_name: start.map_name,
                kind,
                table: start.table,
                enemies_at_start: start.enemies.clone(),
                state: StdMutex::new(SessionMutable {
                    party: start.party,
                    enemies: start.enemies,
                    turns: Vec::new(),
                    events: Vec::new(),
                    gap_notes: Vec::new(),
                    rewrites: Vec::new(),
                    finished: None,
                }),
            });
            state.session = Some(Arc::clone(&core));
            core
        };
        BattleSession {
            log: self.clone(),
            core,
        }
    }

    pub fn current_view(&self) -> Option<BattleLiveView> {
        let session = {
            let state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.session.clone()
        };
        session.map(|core| core.view())
    }

    /// Fold one raw bridge push into the battle in progress; no current battle means no-op.
    pub fn note_event(
        &self,
        value: &Value,
        now_ms: Option<f64>,
    ) -> Result<Option<BattleRecordEvent>, ReplyError> {
        let session = {
            let state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.session.clone()
        };
        let Some(core) = session else {
            return Ok(None);
        };
        core.add_event(value, now_ms)
    }

    /// Fold one already-parsed io stream event into the battle in progress; no current battle
    /// means no-op.
    pub fn note_stream_event(
        &self,
        event: &StreamEvent,
        now_ms: Option<f64>,
    ) -> Option<BattleRecordEvent> {
        let session = {
            let state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.session.clone()
        };
        session.and_then(|core| core.add_stream_event(event, now_ms))
    }

    /// The newest records, oldest first; the panel uses them for per-rule hit counts.
    pub fn recent_records(&self) -> Vec<BattleRecord> {
        let state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.records.clone()
    }

    /// Every record on disk, for the save-local bestiary's backfill; memory-only in tests.
    pub async fn all_records(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<BattleRecord>, BattleLogError> {
        if self.inner.path.is_none() {
            return Ok(self.recent_records());
        }
        self.read(cancel).await
    }

    pub fn recent_views(&self) -> Vec<BattleSummaryView> {
        let state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.records.iter().rev().map(summary_view).collect()
    }

    pub async fn record_view(
        &self,
        id: i64,
        cancel: &CancellationToken,
    ) -> Result<Option<BattleRecordView>, BattleLogError> {
        let in_memory = {
            let state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state
                .records
                .iter()
                .find(|record| record.id == id)
                .map(record_view)
        };
        if in_memory.is_some() {
            return Ok(in_memory);
        }
        let disk = self.read(cancel).await?;
        Ok(disk.iter().find(|record| record.id == id).map(record_view))
    }

    /// Called by a session once; appends one JSON line and keeps the last 30 in memory.
    pub async fn complete(
        &self,
        session: &BattleSession,
        record: BattleRecord,
    ) -> Result<(), BattleLogError> {
        self.complete_core(&session.core, &record).await
    }

    async fn complete_core(
        &self,
        session: &Arc<SessionCore>,
        record: &BattleRecord,
    ) -> Result<(), BattleLogError> {
        {
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.records.push(record.clone());
            if state.records.len() > RECENT_LIMIT {
                let drop_count = state.records.len() - RECENT_LIMIT;
                state.records.drain(..drop_count);
            }
            if state
                .session
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, session))
            {
                state.session = None;
            }
        }
        let Some(path) = self.inner.path.as_deref() else {
            return Ok(());
        };
        let mut line = serde_json::to_string(record).map_err(|error| BattleLogError::Write {
            path: path.display().to_string(),
            source: io::Error::other(error),
        })?;
        line.push('\n');

        let _guard = self.inner.write_lock.lock().await;
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)
                .await
                .map_err(|source| BattleLogError::Write {
                    path: path.display().to_string(),
                    source,
                })?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .await
            .map_err(|source| BattleLogError::Write {
                path: path.display().to_string(),
                source,
            })?;
        file.write_all(line.as_bytes())
            .await
            .map_err(|source| BattleLogError::Write {
                path: path.display().to_string(),
                source,
            })?;
        // A tokio file hands writes to a blocking thread; without `flush` the line may not be on
        // disk yet when `finish` returns, and an immediate read sees a missing record.
        file.flush().await.map_err(|source| BattleLogError::Write {
            path: path.display().to_string(),
            source,
        })
    }

    async fn read(&self, cancel: &CancellationToken) -> Result<Vec<BattleRecord>, BattleLogError> {
        let Some(path) = self.inner.path.as_deref() else {
            return Ok(Vec::new());
        };
        if cancel.is_cancelled() {
            return Err(BattleLogError::Cancelled);
        }
        let body = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(BattleLogError::Cancelled),
            res = fs::read_to_string(path) => match res {
                Ok(text) => text,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
                Err(source) => {
                    if cancel.is_cancelled() {
                        return Err(BattleLogError::Cancelled);
                    }
                    return Err(BattleLogError::Read {
                        path: path.display().to_string(),
                        source,
                    });
                }
            }
        };
        let mut out = Vec::new();
        for line in body.split('\n') {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(record) = serde_json::from_str::<BattleRecord>(line) else {
                // A crash can leave the last line half written; the rest of the file is still usable.
                continue;
            };
            out.push(record);
        }
        Ok(out)
    }
}

fn elapsed_tenths(now_ms: f64, started_ms: i64) -> f64 {
    let rounded = py_round((now_ms - started_ms as f64) / 1000.0, 1);
    if rounded <= 0.0 || !rounded.is_finite() {
        0.0
    } else {
        rounded
    }
}

fn elapsed_seconds(now_ms: f64, started_ms: i64) -> i64 {
    let rounded = py_round((now_ms - started_ms as f64) / 1000.0, 0);
    if rounded.is_finite() && rounded > 0.0 {
        rounded as i64
    } else {
        0
    }
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
        })
}

fn format_iso_utc(epoch_ms: i64) -> String {
    let total_secs = epoch_ms.div_euclid(1_000);
    let millis = epoch_ms.rem_euclid(1_000);
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Howard Hinnant's algorithm: days since 1970-01-01 -> `(year, month 1..=12, day 1..=31)`.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m, d)
}

#[cfg(test)]
mod tests {
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::PathBuf;

    use ffpr_data::shared::Env;
    use ffpr_io::{
        BattleAbilityRef, BattleActBrief, BattleActEvent, BattleAiEvent, BattleCommandRef,
        BattleConditionRef, BattleHitEvent, BattleUnitRef, StreamEvent, StreamHeader,
        parse_battle_menu,
    };
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use super::{BattleLog, format_iso_utc};
    use crate::battle::record::paths::battle_log_path;
    use crate::battle::record::summary::rule_stats;
    use crate::battle::record::tests::TempDir;
    use crate::battle::record::types::{
        BattleKind, BattleRecord, BattleRecordEventKind, BattleResult, BattleRuleHit,
        BattleSkipped, BattleStart, BattleTable, BattleTurnInput, BattleUnit, ItemCounts,
        NumberChange, RESULT_TEXT, RuleSkip, UnitChange, UnitSide,
    };
    use crate::battle::record::units::battle_units;

    fn fixture_sides() -> Result<(Vec<BattleUnit>, Vec<BattleUnit>), Box<dyn std::error::Error>> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../test/fixtures/skills/battle/record/battle-menu.json");
        let raw: Value = serde_json::from_str(&fs::read_to_string(path)?)?;
        let menu = parse_battle_menu(&json!({ "battlemenu": raw["battlemenu"] }))?;
        let party = battle_units(menu.players.as_deref().unwrap_or(&[]));
        let enemies = battle_units(menu.enemies.as_deref().unwrap_or(&[]));
        Ok((party, enemies))
    }

    fn with_hp(unit: &BattleUnit, hp: i64) -> BattleUnit {
        let mut copy = unit.clone();
        copy.hp = hp;
        copy
    }

    fn regular_start(party: &[BattleUnit], enemies: &[BattleUnit]) -> BattleStart {
        BattleStart {
            map_id: Some(9001),
            map_name: "测试山道".to_owned(),
            boss: false,
            enemies: enemies.to_vec(),
            party: party.to_vec(),
            table: BattleTable::Map {
                map_id: Some(9001),
                table: Some(2),
            },
            started_at: Some("2026-11-03T10:00:00.000Z".to_owned()),
            started_ms: Some(0),
        }
    }

    fn boss_start() -> BattleStart {
        BattleStart {
            map_id: Some(9002),
            map_name: "测试神殿".to_owned(),
            boss: true,
            enemies: vec![BattleUnit {
                name: "测试首领".to_owned(),
                id: Some(9201),
                book: Some(Some(9201)),
                max_hp: 500,
                hp: 480,
                mp: None,
                status: Vec::new(),
                boss: true,
            }],
            party: vec![BattleUnit {
                name: "角色甲".to_owned(),
                id: Some(9001),
                book: Some(None),
                max_hp: 100,
                hp: 97,
                mp: Some(10),
                status: Vec::new(),
                boss: false,
            }],
            table: BattleTable::Boss { map_id: Some(9002) },
            started_at: Some("2026-11-03T10:00:00.000Z".to_owned()),
            started_ms: Some(0),
        }
    }

    fn header() -> StreamHeader {
        StreamHeader {
            seq: None,
            t: None,
            frame: None,
            error: None,
        }
    }

    fn unit_ref(side: Option<&str>, name: Option<&str>, id: Option<f64>) -> BattleUnitRef {
        BattleUnitRef {
            side: side.map(str::to_owned),
            name: name.map(str::to_owned),
            id,
            book: None,
            hp: None,
            max_hp: None,
        }
    }

    fn act_event(
        actor: Option<BattleUnitRef>,
        command: Option<BattleCommandRef>,
        abilities: Option<Vec<BattleAbilityRef>>,
        targets: Option<Vec<BattleUnitRef>>,
        counter: Option<bool>,
    ) -> StreamEvent {
        StreamEvent::BattleAct(BattleActEvent {
            header: header(),
            actor,
            command,
            abilities,
            items: None,
            targets,
            act: None,
            r#use: None,
            target_type: None,
            auto: None,
            counter,
            counter_count: None,
        })
    }

    #[test]
    fn format_iso_utc_matches_js_to_iso_string_across_epoch_and_leap_years() {
        assert_eq!(format_iso_utc(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(format_iso_utc(951_782_400_123), "2000-02-29T00:00:00.123Z");
        assert_eq!(
            format_iso_utc(1_793_700_000_000),
            "2026-11-03T10:00:00.000Z"
        );
    }

    #[tokio::test]
    async fn battle_act_and_battle_hit_are_kept_in_record_and_shown_in_live_timeline()
    -> Result<(), Box<dyn std::error::Error>> {
        let cancel = CancellationToken::new();
        let battle = BattleLog::load("ff5", None, &cancel).await?;
        let session = battle.start(boss_start());
        battle.note_stream_event(
            &act_event(
                Some(unit_ref(Some("enemy"), Some("测试首领"), Some(9201.0))),
                Some(BattleCommandRef {
                    id: Some(1.0),
                    name: Some("攻击".to_owned()),
                }),
                None,
                Some(vec![unit_ref(Some("player"), Some("角色甲"), Some(9001.0))]),
                Some(false),
            ),
            Some(12_000.0),
        );
        battle.note_stream_event(
            &StreamEvent::BattleHit(BattleHitEvent {
                header: header(),
                act: Some(BattleActBrief {
                    actor: Some(unit_ref(Some("enemy"), Some("测试首领"), Some(9201.0))),
                    command: Some(BattleCommandRef {
                        id: Some(1.0),
                        name: Some("攻击".to_owned()),
                    }),
                    abilities: None,
                    counter: Some(true),
                }),
                target: Some(unit_ref(Some("player"), Some("角色甲"), Some(9001.0))),
                value: Some(3.0),
                hit: Some("Hit".to_owned()),
                hit_count: Some(1.0),
                miss: false,
                heal: false,
                conditions: vec![BattleConditionRef {
                    name: Some("毒".to_owned()),
                    change: Some("add".to_owned()),
                }],
            }),
            Some(12_500.0),
        );

        let live = battle.current_view().expect("live view active");
        assert_eq!(live.events.len(), 2);
        assert!(
            live.events[0]
                .line
                .contains("00:12 测试首领 → 攻击 → 角色甲"),
            "got: {}",
            live.events[0].line
        );
        let hit = &live.events[1];
        assert!(
            hit.line
                .contains("00:12 测试首领 → 攻击 → 角色甲 -3 (Hit·毒)（反击）"),
            "got: {}",
            hit.line
        );
        assert!(hit.counter);

        let record = session
            .finish(20_000.0, BattleResult::Hard, "角色甲倒下", &[])
            .await?;
        assert_eq!(record.events.len(), 2);
        assert_eq!(record.events[0].kind, BattleRecordEventKind::Act);
        assert_eq!(record.events[1].kind, BattleRecordEventKind::Hit);
        assert_eq!(
            RESULT_TEXT
                .iter()
                .find(|&&(k, _)| k == "ok")
                .map(|&(_, v)| v),
            Some("赢")
        );
        assert_eq!(
            RESULT_TEXT
                .iter()
                .find(|&&(k, _)| k == "wipe")
                .map(|&(_, v)| v),
            Some("全灭")
        );
        Ok(())
    }

    #[tokio::test]
    async fn unknown_bridge_records_are_ignored_instead_of_breaking_the_battle()
    -> Result<(), Box<dyn std::error::Error>> {
        let cancel = CancellationToken::new();
        let battle = BattleLog::load("ff5", None, &cancel).await?;
        let _ = battle.start(boss_start());
        let ai = StreamEvent::BattleAi(BattleAiEvent {
            header: header(),
            monster: None,
            script_id: None,
            script_name: None,
            length: None,
        });
        assert_eq!(battle.note_stream_event(&ai, Some(1000.0)), None);
        assert_eq!(
            battle.note_event(&json!({ "type": "future.event" }), Some(1000.0))?,
            None
        );
        assert_eq!(battle.current_view().map(|view| view.events.len()), Some(0));
        Ok(())
    }

    #[tokio::test]
    async fn event_without_time_uses_pilot_clock_and_magic_is_recognised()
    -> Result<(), Box<dyn std::error::Error>> {
        let cancel = CancellationToken::new();
        let battle = BattleLog::load("ff5", None, &cancel).await?;
        let session = battle.start(boss_start());
        let act = battle
            .note_stream_event(
                &act_event(
                    Some(unit_ref(Some("enemy"), Some("测试首领"), Some(9201.0))),
                    Some(BattleCommandRef {
                        id: Some(9.0),
                        name: Some("白魔法".to_owned()),
                    }),
                    Some(vec![BattleAbilityRef {
                        id: Some(1.0),
                        name: Some("测试治疗术".to_owned()),
                        name_key: None,
                    }]),
                    Some(vec![unit_ref(Some("enemy"), Some("测试首领"), None)]),
                    Some(false),
                ),
                Some(65_000.0),
            )
            .expect("act event kept");
        assert_eq!(act.at, 65.0);
        assert_eq!(act.action, "测试治疗术");
        assert_eq!(act.magic, Some(true));
        let view = battle.current_view().expect("live view active");
        assert!(
            view.events[0]
                .line
                .starts_with("01:05 测试首领 → 测试治疗术 → 测试首领"),
            "got: {}",
            view.events[0].line
        );
        assert_eq!(session.recent_events().len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn battle_hit_with_no_act_falls_back_to_no_actor_and_is_ignored()
    -> Result<(), Box<dyn std::error::Error>> {
        let cancel = CancellationToken::new();
        let battle = BattleLog::load("ff5", None, &cancel).await?;
        let _ = battle.start(boss_start());
        let hit = StreamEvent::BattleHit(BattleHitEvent {
            header: header(),
            act: None,
            target: Some(unit_ref(Some("player"), Some("角色甲"), None)),
            value: Some(1.0),
            hit: None,
            hit_count: None,
            miss: false,
            heal: false,
            conditions: Vec::new(),
        });
        assert_eq!(battle.note_stream_event(&hit, Some(1000.0)), None);
        Ok(())
    }

    #[tokio::test]
    async fn fight_records_every_turn_skipped_rule_and_hp_changes_into_one_json_line()
    -> Result<(), Box<dyn std::error::Error>> {
        let (party, enemies) = fixture_sides()?;
        let directory = TempDir::new("battles-turn")?;
        let env = Env::from_pairs([("FFPR_DEPS", directory.path().to_string_lossy())]);
        let path = battle_log_path("ff5", &env);
        assert_eq!(path, directory.path().join("run/battles-ff5.jsonl"));

        let cancel = CancellationToken::new();
        let log = BattleLog::load("ff5", Some(&path), &cancel).await?;
        let session = log.start(regular_start(&party, &enemies));
        let enemy = &enemies[0];
        let actor = &party[0];
        let ally = &party[1];

        session.turn(
            &BattleTurnInput {
                actor: actor.name.clone(),
                rule: 2,
                condition: String::new(),
                basis: None,
                text: None,
                skipped: vec![BattleSkipped {
                    rule: 1,
                    condition: "ally.hp_pct(50) < 90".to_owned(),
                    why: "没有这个指令".to_owned(),
                    basis: None,
                    text: None,
                }],
                command: "攻击".to_owned(),
                ability: String::new(),
                target_name: enemy.name.clone(),
                done: "攻击→测试小怪".to_owned(),
                item: None,
                before_enemies: vec![with_hp(enemy, 200)],
                after_enemies: vec![with_hp(enemy, 190)],
                before_players: vec![with_hp(actor, 50), with_hp(ally, 80)],
                after_players: vec![with_hp(actor, 48), with_hp(ally, 80)],
            },
            1000.0,
        );
        session.turn(
            &BattleTurnInput {
                actor: ally.name.clone(),
                rule: 1,
                condition: "enemy.hp_pct(95) < 100".to_owned(),
                basis: None,
                text: None,
                skipped: Vec::new(),
                command: "攻击".to_owned(),
                ability: String::new(),
                target_name: enemy.name.clone(),
                done: "攻击→测试小怪".to_owned(),
                item: None,
                before_enemies: vec![with_hp(enemy, 190)],
                after_enemies: vec![with_hp(enemy, 180)],
                before_players: vec![with_hp(actor, 48), with_hp(ally, 80)],
                after_players: vec![with_hp(actor, 48), with_hp(ally, 80)],
            },
            2000.0,
        );

        let live = log.current_view().expect("live view active");
        assert_eq!(live.turns.len(), 2);
        assert_eq!(live.enemies[0].hp, 180);
        assert_eq!(live.party[0].hp, 48);
        assert!(
            live.turns[0]
                .line
                .contains("角色甲 → 攻击 → 测试小怪(HP -10; 角色甲 HP -2)"),
            "got: {}",
            live.turns[0].line
        );

        let record = session
            .finish(3000.0, BattleResult::Ok, "全队 HP 64%", &[])
            .await?;
        let again = session
            .finish(9000.0, BattleResult::Wipe, "不该再写一条", &[])
            .await?;
        assert_eq!(again, record);
        assert_eq!(record.id, 1);
        assert_eq!(record.game, "ff5");
        assert_eq!(record.map_id, Some(9001));
        assert_eq!(record.map_name, "测试山道");
        assert_eq!(record.kind, BattleKind::Regular);
        assert_eq!(
            record.table,
            BattleTable::Map {
                map_id: Some(9001),
                table: Some(2),
            }
        );
        assert_eq!(record.result, BattleResult::Ok);
        assert_eq!(record.seconds, 3);
        assert_eq!(record.turns.len(), 2);

        let first = &record.turns[0];
        assert_eq!(first.actor, "角色甲");
        assert_eq!(first.rule, 2);
        assert_eq!(first.condition, "");
        let first_skip = &first.skipped[0];
        assert_eq!(first_skip.rule, 1);
        assert!(first_skip.condition.contains("ally.hp_pct(50) < 90"));
        assert_eq!(
            first.changes,
            vec![
                UnitChange {
                    side: UnitSide::Party,
                    name: "角色甲".to_owned(),
                    id: Some(9001),
                    hp: Some(NumberChange { from: 50, to: 48 }),
                    mp: None,
                    status: None,
                },
                UnitChange {
                    side: UnitSide::Enemy,
                    name: "测试小怪".to_owned(),
                    id: Some(9101),
                    hp: Some(NumberChange { from: 200, to: 190 }),
                    mp: None,
                    status: None,
                },
            ]
        );
        assert_eq!(
            record.summary.rules,
            vec![
                BattleRuleHit {
                    actor: "角色甲".to_owned(),
                    rule: 2,
                    count: 1,
                },
                BattleRuleHit {
                    actor: "角色乙".to_owned(),
                    rule: 1,
                    count: 1,
                },
            ]
        );
        assert_eq!(record.summary.damage_dealt, 20);
        assert_eq!(record.summary.damage_taken, 2);
        assert_eq!(record.summary.items, ItemCounts::default());
        assert!(record.events.is_empty());

        let body = fs::read_to_string(&path)?;
        let lines: Vec<&str> = body.trim().split('\n').collect();
        assert_eq!(lines.len(), 1);
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("battles-ff5.jsonl")
        );
        let saved: BattleRecord = serde_json::from_str(lines[0])?;
        assert_eq!(saved.id, 1);

        let view = log
            .record_view(1, &cancel)
            .await?
            .expect("record 1 view found");
        assert!(view.title.contains("第 1 场"));
        assert!(view.summary_text.contains("造成伤害 20,受到伤害 2"));
        assert_eq!(view.hits, ["角色甲 规则 2:1 次", "角色乙 规则 1:1 次"]);
        assert!(log.recent_views()[0].line.contains("测试小怪 赢 3 秒"));

        let stats = rule_stats(&[record], 9001, 2);
        assert_eq!(
            stats.get(concat!("角色甲", "\0", "2")).map(|s| s.hits),
            Some(1)
        );
        assert_eq!(
            stats
                .get(concat!("角色甲", "\0", "1"))
                .map(|s| s.skips.as_slice()),
            Some(
                &[RuleSkip {
                    why: "没有这个指令".to_owned(),
                    count: 1,
                }][..]
            )
        );
        Ok(())
    }

    #[tokio::test]
    async fn summary_counts_items_separately_from_damage_through_session()
    -> Result<(), Box<dyn std::error::Error>> {
        let (party, enemies) = fixture_sides()?;
        let cancel = CancellationToken::new();
        let log = BattleLog::load("ff5", None, &cancel).await?;
        let enemy = &enemies[0];
        let actor = &party[0];
        let ally = &party[1];

        let session = log.start(regular_start(&party, &enemies));
        session.turn(
            &BattleTurnInput {
                actor: ally.name.clone(),
                rule: 1,
                condition: "ally.hp_pct(30) < 50".to_owned(),
                basis: None,
                text: None,
                skipped: Vec::new(),
                command: "道具".to_owned(),
                ability: "测试药".to_owned(),
                target_name: actor.name.clone(),
                done: "道具:测试药→角色甲".to_owned(),
                item: Some("测试药".to_owned()),
                before_enemies: vec![with_hp(enemy, 200)],
                after_enemies: vec![with_hp(enemy, 180)],
                before_players: vec![with_hp(actor, 30), with_hp(ally, 50)],
                after_players: vec![with_hp(actor, 60), with_hp(ally, 50)],
            },
            1000.0,
        );
        let record = session
            .finish(2000.0, BattleResult::Ok, "全队 HP 55%", &[])
            .await?;
        assert_eq!(record.summary.items.entries(), vec![("测试药", 1)]);
        assert_eq!(record.summary.damage_dealt, 20);
        assert_eq!(record.summary.damage_taken, 0);
        assert_eq!(record.seconds, 2);
        Ok(())
    }

    #[tokio::test]
    async fn loading_skips_half_written_line_keeps_counting_ids_and_only_keeps_30_records()
    -> Result<(), Box<dyn std::error::Error>> {
        let (party, enemies) = fixture_sides()?;
        let directory = TempDir::new("battles-reload")?;
        let env = Env::from_pairs([("FFPR_DEPS", directory.path().to_string_lossy())]);
        let path = battle_log_path("ff5", &env);
        let cancel = CancellationToken::new();

        let log = BattleLog::load("ff5", Some(&path), &cancel).await?;
        for index in 1..=35 {
            let session = log.start(regular_start(&party, &enemies));
            session
                .finish(
                    f64::from(index) * 1000.0,
                    BattleResult::Ok,
                    format!("第 {index} 场"),
                    &[],
                )
                .await?;
        }
        {
            let mut file = OpenOptions::new().append(true).open(&path)?;
            file.write_all(b"{\"id\": 99, \"half\":\n")?;
        }

        let reloaded = BattleLog::load("ff5", Some(&path), &cancel).await?;
        assert_eq!(reloaded.recent_records().len(), 30);
        assert_eq!(reloaded.recent_records()[0].id, 6);
        assert_eq!(reloaded.all_records(&cancel).await?.len(), 35);
        let next = reloaded.start(regular_start(&party, &enemies));
        assert_eq!(next.id(), 36);
        next.finish(36_000.0, BattleResult::Ok, "续跑", &[]).await?;
        assert_eq!(reloaded.all_records(&cancel).await?.len(), 36);
        let view36 = reloaded
            .record_view(36, &cancel)
            .await?
            .expect("record 36 view found");
        assert!(view36.title.contains("第 36 场"));
        Ok(())
    }

    #[tokio::test]
    async fn missing_battle_file_is_an_empty_log() -> Result<(), Box<dyn std::error::Error>> {
        let directory = TempDir::new("battles-missing")?;
        let path = directory.path().join("run/battles-ff5.jsonl");
        let cancel = CancellationToken::new();
        let log = BattleLog::load("ff5", Some(&path), &cancel).await?;
        assert!(log.recent_records().is_empty());
        assert_eq!(log.record_view(1, &cancel).await?, None);
        assert!(log.all_records(&cancel).await?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn existing_development_battle_log_loads_and_preserves_counts()
    -> Result<(), Box<dyn std::error::Error>> {
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.deps/run/battles-ff5.jsonl");
        if !path.exists() {
            eprintln!("no development battles-ff5.jsonl; skipping real BattleLog load test");
            return Ok(());
        }
        let expected_lines = fs::read_to_string(&path)?
            .lines()
            .filter(|line| !line.trim().is_empty())
            .count();
        let cancel = CancellationToken::new();
        let log = BattleLog::load("ff5", Some(&path), &cancel).await?;
        let all = log.all_records(&cancel).await?;
        assert_eq!(all.len(), expected_lines);
        assert_eq!(log.recent_records().len(), all.len().min(30));
        let first_id = all[0].id;
        // Record 1 is outside the 30-record in-memory tail, so this exercises disk fallback too.
        assert!(log.record_view(first_id, &cancel).await?.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn gaps_rewrites_and_cancellation_behave_as_in_ts()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::BattleLogError;
        use crate::battle::record::types::{BattleGap, BattleRewrite};

        let cancel = CancellationToken::new();
        let log = BattleLog::load("ff5", None, &cancel).await?;
        // No active session: note_event is a no-op even on arbitrary input.
        assert_eq!(log.note_event(&json!(null), Some(0.0))?, None);

        let session = log.start(boss_start());
        let gaps = vec![BattleGap {
            item: "解毒药".to_owned(),
            held: 0,
            basis: "规则 3".to_owned(),
            skips: 2,
            error: None,
        }];
        session.note_gaps(&gaps);
        assert_eq!(session.gaps(), gaps);

        let rewrites = vec![BattleRewrite {
            reason: "重排".to_owned(),
            ok: true,
            summary: "换表".to_owned(),
        }];
        let record = session
            .finish(5000.0, BattleResult::Ok, "胜利", &rewrites)
            .await?;
        assert_eq!(record.summary.gaps, Some(gaps));
        assert_eq!(record.rewrites, rewrites);
        assert!(log.current_view().is_none());

        let directory = TempDir::new("battles-cancel")?;
        let path = directory.path().join("battles-ff5.jsonl");
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let err = BattleLog::load("ff5", Some(&path), &cancelled)
            .await
            .expect_err("cancelled load should fail");
        assert!(matches!(err, BattleLogError::Cancelled));
        Ok(())
    }
}
