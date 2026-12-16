//! FFPR game-specific panels (`agp_ui::panels::PanelSource`, tasks 177 and 181).
//!
//! Supplies three live cards rendered in the native `agp-host` window:
//! 1. `progress` — overall 23-chapter completion, current chapter title, current phase, and
//!    station progress (backed by `ffpr_module::panel_data::summarize_chapter_status`, which
//!    reuses `planning::status_text`, `gate::owner_of`, and `ChapterProgressSnapshot`).
//! 2. `plan` — current chapter plan grouped by segment into checklists, reusing
//!    `ffpr_runner::build_chapter_run_report` for station labels and progress pairing.
//! 3. `achievements` — live-only, strictly read-only Steam achievement progress fetched via
//!    `BridgeLink::load` + `LiveGameIO::new` + `read_achievements` / `progress_rows` /
//!    `achievement_view`, rate-limited to 60s on success and 20s on failure.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use agp_core::Timestamp;
use agp_ui::panels::{
    ChecklistItem, ChecklistStatus, Panel, PanelSection, PanelSource, ProgressItem, StatItem, Tone,
};
use async_trait::async_trait;
use ffpr_io::live::{BridgeLink, BridgeLoadOptions, LiveGameIO};
use ffpr_io::replies::Achievements;
use ffpr_module::cli::ExecuteMode;
use ffpr_module::panel_data::{
    ChapterPanelPhase, ChapterStatusSummary, Env, summarize_chapter_status,
};
use ffpr_module::planning::execute_label;
use ffpr_planner::chapters::{chapter_by_number, chapter_title};
use ffpr_planner::guide::{Guide, load_guide};
use ffpr_runner::{
    BuildChapterRunReportInput, ChapterPlan, ChapterProgress, RunReportStationResult,
    build_chapter_run_report, chapter_plan_path, chapter_progress_path, compare_progress_to_plan,
    read_chapter_plan, read_chapter_progress,
};
use ffpr_skills::progress::achievements::{
    AchievementProgress, achievement_view, format_number, progress_rows, read_achievements,
};
use ffpr_skills::progress::profiles::{GameProfile, read_profile};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

/// Maximum number of achievement rows included in the `achievements` panel table.
pub const ACHIEVEMENTS_MAX_ROWS: usize = 60;

/// Initial visible rows in the UI table before the user clicks "展开全部".
pub const ACHIEVEMENTS_TABLE_INITIAL_ROWS: usize = 12;

/// Cache TTL after a successful live achievements query.
pub const ACHIEVEMENTS_SUCCESS_TTL: Duration = Duration::from_secs(60);

/// Cache TTL after a failed or unavailable live achievements query.
pub const ACHIEVEMENTS_FAILURE_TTL: Duration = Duration::from_secs(20);

/// Internal timeout guarding one live bridge achievements query so it never trips `agp-ui`'s
/// 5-second `PANEL_FETCH_TIMEOUT` and blanks out the progress/plan panels.
pub const ACHIEVEMENTS_FETCH_TIMEOUT: Duration = Duration::from_secs(3);

/// Subtitle notice appended when reading plan or progress files fails and cached panels are shown.
pub const STALE_READ_NOTE: &str = "刚才读取失败，显示的是上一次的结果";

/// Non-live placeholder text shown in the `achievements` panel.
pub const NON_LIVE_ACHIEVEMENTS_TEXT: &str = "假游戏模式没有成就数据";

/// Whether a cached achievement snapshot came from a successful read or a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheOutcome {
    Success,
    Failure,
}

/// Pure TTL decision helper for the achievements cache: returns `true` when no entry exists or
/// the TTL matching `outcome` (60s success / 20s failure) has elapsed.
pub fn should_refresh_achievements(cached: Option<(Instant, CacheOutcome)>, now: Instant) -> bool {
    let Some((fetched_at, outcome)) = cached else {
        return true;
    };
    let ttl = match outcome {
        CacheOutcome::Success => ACHIEVEMENTS_SUCCESS_TTL,
        CacheOutcome::Failure => ACHIEVEMENTS_FAILURE_TTL,
    };
    now.saturating_duration_since(fetched_at) >= ttl
}

/// Rate-limiting cache for the `achievements` panel with injectable timestamps for unit tests.
#[derive(Debug, Default)]
pub struct AchievementsCache {
    entry: Option<AchievementsCacheEntry>,
}

#[derive(Debug, Clone)]
struct AchievementsCacheEntry {
    fetched_at: Instant,
    outcome: CacheOutcome,
    panel: Panel,
}

impl AchievementsCache {
    /// Creates an empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the cached panel if still fresh at `now`, otherwise awaits `fetch` and caches the
    /// resulting panel with the appropriate TTL.
    pub async fn get_or_fetch<F, Fut>(&mut self, now: Instant, fetch: F) -> Panel
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = (Panel, CacheOutcome)>,
    {
        let meta = self.entry.as_ref().map(|e| (e.fetched_at, e.outcome));
        if !should_refresh_achievements(meta, now)
            && let Some(cached) = &self.entry
        {
            return cached.panel.clone();
        }
        let (panel, outcome) = fetch().await;
        self.entry = Some(AchievementsCacheEntry {
            fetched_at: now,
            outcome,
            panel: panel.clone(),
        });
        panel
    }
}

/// Appends [`STALE_READ_NOTE`] to a panel subtitle without duplicating it across repeated failures.
pub fn append_stale_note(subtitle: Option<String>) -> Option<String> {
    match subtitle {
        Some(existing) if !existing.trim().is_empty() => {
            if existing.contains(STALE_READ_NOTE) {
                Some(existing)
            } else {
                Some(format!("{existing} · {STALE_READ_NOTE}"))
            }
        }
        _ => Some(STALE_READ_NOTE.to_owned()),
    }
}

/// Formats `"第 N 章 标题"` using [`ffpr_planner::chapters::chapter_title`], avoiding a duplicated
/// `"第 N 章"` prefix when the guide cache is absent and `chapter_title` returns its fallback range.
pub fn format_chapter_heading(chapter: i64, guide: Option<&Guide>) -> String {
    let prefix = format!("第 {chapter} 章");
    let Some(range) = chapter_by_number(chapter) else {
        return prefix;
    };
    let title = chapter_title(range, guide);
    if title.starts_with(&prefix) {
        title
    } else {
        format!("{prefix} {title}")
    }
}

fn phase_tone(phase: ChapterPanelPhase) -> Tone {
    match phase {
        ChapterPanelPhase::Completed => Tone::Good,
        ChapterPanelPhase::Running | ChapterPanelPhase::Waiting => Tone::Info,
        ChapterPanelPhase::Blocked | ChapterPanelPhase::Exception => Tone::Bad,
        ChapterPanelPhase::Aborted => Tone::Warn,
        ChapterPanelPhase::Planning => Tone::Neutral,
    }
}

fn station_progress_tone(summary: &ChapterStatusSummary) -> Tone {
    match summary.phase {
        ChapterPanelPhase::Completed => Tone::Good,
        ChapterPanelPhase::Blocked | ChapterPanelPhase::Exception => Tone::Bad,
        ChapterPanelPhase::Aborted => Tone::Warn,
        ChapterPanelPhase::Running => {
            if summary.stations_total > 0
                && summary.stations_done_or_skipped >= summary.stations_total
            {
                Tone::Good
            } else {
                Tone::Info
            }
        }
        ChapterPanelPhase::Waiting | ChapterPanelPhase::Planning => Tone::Neutral,
    }
}

/// Pure builder for Panel ① (`id: "progress"`): overall 23-chapter completion, current chapter
/// heading, phase status, progress bars, and blocked/exception reason callout.
pub fn build_progress_panel(
    plan: Option<&ChapterPlan>,
    progress: Option<&ChapterProgress>,
    execute: ExecuteMode,
    guide: Option<&Guide>,
    updated_at: Option<String>,
) -> Panel {
    let summary = summarize_chapter_status(plan, progress, execute);
    let completed = summary.phase == ChapterPanelPhase::Completed;

    let stats = vec![
        StatItem {
            label: "已通关章数".to_owned(),
            value: format!("{} / {}", summary.cleared_chapters, summary.total_chapters),
            hint: completed.then(|| "全部通关".to_owned()),
            tone: Some(if completed { Tone::Good } else { Tone::Info }),
        },
        StatItem {
            label: "当前章".to_owned(),
            value: format_chapter_heading(summary.display_chapter, guide),
            hint: completed.then(|| "全部 23 章已通关".to_owned()),
            tone: Some(if completed { Tone::Good } else { Tone::Neutral }),
        },
        StatItem {
            label: "当前状态".to_owned(),
            value: summary.phase.label().to_owned(),
            hint: Some(execute_label(execute).to_owned()),
            tone: Some(phase_tone(summary.phase)),
        },
    ];

    let mut progress_bars = vec![ProgressItem {
        label: format!("全部 {} 章", summary.total_chapters),
        done: summary.cleared_chapters,
        total: summary.total_chapters,
        tone: Some(if completed { Tone::Good } else { Tone::Info }),
    }];
    if summary.stations_total > 0 {
        progress_bars.push(ProgressItem {
            label: format!("第 {} 章站点", summary.display_chapter),
            done: summary.stations_done_or_skipped,
            total: summary.stations_total,
            tone: Some(station_progress_tone(&summary)),
        });
    }

    let mut sections = vec![
        PanelSection::Stats { items: stats },
        PanelSection::Progress {
            items: progress_bars,
        },
    ];

    if let Some(reason) = summary.detail_reason {
        let tone = match summary.phase {
            ChapterPanelPhase::Blocked | ChapterPanelPhase::Exception => Tone::Bad,
            _ => Tone::Warn,
        };
        sections.push(PanelSection::Text {
            text: reason,
            tone: Some(tone),
        });
    }

    Panel {
        id: "progress".to_owned(),
        title: "通关进度".to_owned(),
        subtitle: Some("FINAL FANTASY V".to_owned()),
        updated_at,
        sections,
    }
}

fn format_report_station_label(do_action: Option<&str>, to: Option<&str>) -> String {
    match (
        do_action.map(str::trim).filter(|s| !s.is_empty()),
        to.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(action), Some(target)) => format!("{action} {target}"),
        (Some(action), None) => action.to_owned(),
        (None, Some(target)) => target.to_owned(),
        (None, None) => "未知站点".to_owned(),
    }
}

fn map_report_status(status: RunReportStationResult) -> ChecklistStatus {
    match status {
        RunReportStationResult::Done => ChecklistStatus::Done,
        RunReportStationResult::Skipped => ChecklistStatus::Skipped,
        RunReportStationResult::Failed | RunReportStationResult::Blocked => ChecklistStatus::Failed,
        RunReportStationResult::Current => ChecklistStatus::Active,
        RunReportStationResult::Pending => ChecklistStatus::Pending,
    }
}

/// Pure builder for Panel ② (`id: "plan"`): current chapter plan grouped by segment into
/// checklists, using `ffpr_runner::build_chapter_run_report` for station display names and
/// progress status pairing.
pub fn build_plan_panel(
    game: &str,
    plan: Option<&ChapterPlan>,
    progress: Option<&ChapterProgress>,
    execute: ExecuteMode,
    updated_at: Option<String>,
) -> Panel {
    let summary = summarize_chapter_status(plan, progress, execute);
    let chapter = summary.display_chapter;
    let title = format!("第 {chapter} 章计划");
    let active_plan = plan.filter(|candidate| candidate.chapter == chapter);

    let Some(active_plan) = active_plan else {
        let (text, tone) = if summary.phase == ChapterPanelPhase::Completed {
            ("全部 23 章已完成".to_owned(), Tone::Good)
        } else {
            (
                format!("还没有计划，AI 正在规划第 {chapter} 章"),
                Tone::Info,
            )
        };
        return Panel {
            id: "plan".to_owned(),
            title,
            subtitle: None,
            updated_at,
            sections: vec![PanelSection::Text {
                text,
                tone: Some(tone),
            }],
        };
    };

    let matching_progress =
        progress.filter(|record| compare_progress_to_plan(record, active_plan).ok);
    let report = build_chapter_run_report(BuildChapterRunReportInput {
        game,
        run: "",
        events: &[],
        plan: Some(active_plan),
        progress: matching_progress,
        chapter: Some(active_plan.chapter),
        chapter_events: None,
    });

    let mut sections = Vec::with_capacity(report.segments.len());
    for (seg_idx, segment) in report.segments.iter().enumerate() {
        let planned_segment = active_plan.segments.get(seg_idx);
        let mut items = Vec::with_capacity(segment.stations.len());
        for (sta_idx, station) in segment.stations.iter().enumerate() {
            let label =
                format_report_station_label(station.do_action.as_deref(), station.to.as_deref());
            let note = station.note.trim();
            let detail = if !note.is_empty() {
                Some(note.to_owned())
            } else {
                planned_segment
                    .and_then(|seg| seg.stations.get(sta_idx))
                    .and_then(|planned| planned.why.as_deref())
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned)
            };
            items.push(ChecklistItem {
                label,
                detail,
                status: map_report_status(station.result),
            });
        }
        let section_title = {
            let trimmed = segment.section.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        };
        sections.push(PanelSection::Checklist {
            title: section_title,
            items,
        });
    }

    if sections.is_empty() {
        sections.push(PanelSection::Text {
            text: "当前计划没有站点".to_owned(),
            tone: Some(Tone::Warn),
        });
    }

    let subtitle = {
        let trimmed = active_plan.goal.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    };

    Panel {
        id: "plan".to_owned(),
        title,
        subtitle,
        updated_at,
        sections,
    }
}

/// Pure builder for Panel ③ (`id: "achievements"`) in non-live modes (`sim` or `none`).
pub fn build_achievements_panel_non_live(updated_at: Option<String>) -> Panel {
    Panel {
        id: "achievements".to_owned(),
        title: "Steam 成就".to_owned(),
        subtitle: None,
        updated_at,
        sections: vec![PanelSection::Text {
            text: NON_LIVE_ACHIEVEMENTS_TEXT.to_owned(),
            tone: Some(Tone::Neutral),
        }],
    }
}

/// Pure builder for Panel ③ (`id: "achievements"`) when reading the bridge fails or data is
/// unavailable (never surfaces as a server error).
pub fn build_achievements_error_panel(reason: &str, updated_at: Option<String>) -> Panel {
    let trimmed = reason.trim();
    let text = if trimmed.is_empty() {
        "读不到成就：未知原因".to_owned()
    } else {
        format!("读不到成就：{trimmed}")
    };
    Panel {
        id: "achievements".to_owned(),
        title: "Steam 成就".to_owned(),
        subtitle: None,
        updated_at,
        sections: vec![PanelSection::Text {
            text,
            tone: Some(Tone::Warn),
        }],
    }
}

struct RankedAchievementRow {
    name: String,
    progress_text: String,
    status_text: &'static str,
    unlocked: bool,
    has_progress: bool,
}

fn format_progress_fallback(row: &AchievementProgress, has_save: bool) -> String {
    if !has_save {
        return "—".to_owned();
    }
    let Some(current) = row.current else {
        return "读不到".to_owned();
    };
    if row.type_name.as_deref() == Some("Scenario") {
        return if row.done {
            "✓".to_owned()
        } else {
            "未达成".to_owned()
        };
    }
    let target = match row.target {
        Some(value) => format_number(value),
        None => "?".to_owned(),
    };
    let mut text = format!("{} / {target}", format_number(current));
    if row.done {
        text.push_str(" ✓");
    }
    if row.account_wide {
        text.push_str("(全账号)");
    }
    text
}

fn account_fallback_rows(data: &Achievements) -> Vec<RankedAchievementRow> {
    let Some(account_rows) = data.account.as_deref() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in account_rows {
        let name = entry
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                entry
                    .api
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
        let Some(name) = name else {
            continue;
        };
        let unlocked = entry.achieved == Some(true);
        let has_progress = !unlocked && entry.current.is_some_and(|v| v > 0);
        let progress_text = match (entry.current, entry.max) {
            (Some(cur), Some(max)) if max > 0 => {
                format!("{} / {}", format_number(cur), format_number(max))
            }
            (Some(cur), _) => format_number(cur),
            _ => "—".to_owned(),
        };
        let status_text = if unlocked {
            "已解锁"
        } else if has_progress {
            "进行中"
        } else {
            "未解锁"
        };
        out.push(RankedAchievementRow {
            name: name.to_owned(),
            progress_text,
            status_text,
            unlocked,
            has_progress,
        });
    }
    out
}

/// Evaluates [`Achievements`] + [`GameProfile`] into Panel ③ and reports whether the result should
/// be cached with the success (60s) or failure (20s) TTL.
pub fn evaluate_achievements_data(
    data: &Achievements,
    profile: &GameProfile,
    updated_at: Option<String>,
) -> (Panel, CacheOutcome) {
    if data.save.is_none() && data.account.is_none() {
        return (
            build_achievements_error_panel("游戏还在标题画面或尚未载入成就数据", updated_at),
            CacheOutcome::Failure,
        );
    }

    let mut subtitle_base: Option<String> = None;
    let mut ranked: Vec<RankedAchievementRow> = if !profile.achievements.is_empty() {
        let rows = progress_rows(data, profile);
        let view = achievement_view(data, profile, None, None, None).ok();
        if let Some(view_ref) = &view {
            subtitle_base = view_ref.summary.last().cloned();
        }
        let has_save = data.save.is_some();
        rows.into_iter()
            .enumerate()
            .map(|(idx, row)| {
                let view_row = view.as_ref().and_then(|v| v.rows.get(idx));
                let name = view_row
                    .map(|r| r.name.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| {
                        if row.name.trim().is_empty() {
                            row.api.as_str()
                        } else {
                            row.name.as_str()
                        }
                    })
                    .to_owned();
                let progress_text = view_row
                    .map(|r| r.save.clone())
                    .unwrap_or_else(|| format_progress_fallback(&row, has_save));
                let unlocked = row.steam == Some(true) || row.done;
                let has_progress = !unlocked && row.current.is_some_and(|value| value > 0);
                let status_text = if row.steam == Some(true) {
                    "已解锁"
                } else if row.done {
                    if row.steam.is_none() {
                        "已解锁"
                    } else {
                        "本档已达成"
                    }
                } else if has_progress {
                    "进行中"
                } else {
                    "未解锁"
                };
                RankedAchievementRow {
                    name,
                    progress_text,
                    status_text,
                    unlocked,
                    has_progress,
                }
            })
            .collect()
    } else {
        account_fallback_rows(data)
    };

    if ranked.is_empty() {
        return (
            build_achievements_error_panel("缺少成就列表档案且未读到成就条目", updated_at),
            CacheOutcome::Failure,
        );
    }

    let total = ranked.len() as u64;
    let unlocked_count = ranked.iter().filter(|row| row.unlocked).count() as u64;

    // Sort priority: incomplete with positive progress first, then untouched incomplete, then
    // already unlocked. Stable sort preserves Steam profile order within each bucket.
    ranked.sort_by_key(|row| {
        if !row.unlocked && row.has_progress {
            0_u8
        } else if !row.unlocked {
            1_u8
        } else {
            2_u8
        }
    });

    let truncated = ranked.len() > ACHIEVEMENTS_MAX_ROWS;
    ranked.truncate(ACHIEVEMENTS_MAX_ROWS);

    let table_rows: Vec<Vec<String>> = ranked
        .into_iter()
        .map(|row| vec![row.name, row.progress_text, row.status_text.to_owned()])
        .collect();

    let mut subtitle = subtitle_base.unwrap_or_else(|| {
        format!(
            "已解锁 {} / {}",
            format_number(unlocked_count as i64),
            format_number(total as i64)
        )
    });
    if truncated {
        subtitle.push_str(&format!(" · 仅显示前 {ACHIEVEMENTS_MAX_ROWS} 项"));
    }

    let panel = Panel {
        id: "achievements".to_owned(),
        title: "Steam 成就".to_owned(),
        subtitle: Some(subtitle),
        updated_at,
        sections: vec![
            PanelSection::Progress {
                items: vec![ProgressItem {
                    label: "已解锁成就".to_owned(),
                    done: unlocked_count,
                    total,
                    tone: Some(if total > 0 && unlocked_count == total {
                        Tone::Good
                    } else {
                        Tone::Info
                    }),
                }],
            },
            PanelSection::Table {
                columns: vec!["成就名".to_owned(), "进度".to_owned(), "状态".to_owned()],
                rows: table_rows,
                max_rows: Some(ACHIEVEMENTS_TABLE_INITIAL_ROWS),
            },
        ],
    };
    (panel, CacheOutcome::Success)
}

/// Pure builder for Panel ③ (`id: "achievements"`) from [`Achievements`] + [`GameProfile`].
pub fn build_achievements_panel_from_data(
    data: &Achievements,
    profile: &GameProfile,
    updated_at: Option<String>,
) -> Panel {
    evaluate_achievements_data(data, profile, updated_at).0
}

#[derive(Default)]
struct GuideCache {
    loaded: bool,
    guide: Option<Arc<Guide>>,
}

/// Live [`PanelSource`] exposed by [`crate::entry::FfprEntry`].
pub struct FfprPanelSource {
    game: String,
    deps_dir: PathBuf,
    execute: ExecuteMode,
    guide_cache: Mutex<GuideCache>,
    last_chapter_panels: Mutex<Option<(Panel, Panel)>>,
    achievements_cache: Mutex<AchievementsCache>,
    now: Arc<dyn Fn() -> Instant + Send + Sync>,
}

impl FfprPanelSource {
    /// Creates a panel source reading durable files under `deps_dir` and (in `ExecuteMode::Live`)
    /// querying Steam achievements read-only from the local bridge.
    pub fn new(game: impl Into<String>, deps_dir: PathBuf, execute: ExecuteMode) -> Self {
        Self {
            game: game.into(),
            deps_dir,
            execute,
            guide_cache: Mutex::new(GuideCache::default()),
            last_chapter_panels: Mutex::new(None),
            achievements_cache: Mutex::new(AchievementsCache::new()),
            now: Arc::new(Instant::now),
        }
    }

    async fn cached_guide(&self) -> Option<Arc<Guide>> {
        let mut guard = self.guide_cache.lock().await;
        if guard.loaded {
            return guard.guide.clone();
        }
        let game = self.game.clone();
        let deps = self.deps_dir.clone();
        let loaded = tokio::task::spawn_blocking(move || load_guide(&game, Some(&deps)))
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|res| res.guide)
            .map(Arc::new);
        guard.loaded = true;
        guard.guide = loaded.clone();
        loaded
    }

    async fn read_chapter_panels(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(Panel, Panel), String> {
        let env = Env::from_pairs([("FFPR_DEPS", self.deps_dir.to_string_lossy().into_owned())]);
        let plan_path = chapter_plan_path(&self.game, &env);
        let progress_path = chapter_progress_path(&self.game, &env);

        let plan_res = read_chapter_plan(&self.game, Some(&plan_path), cancel).await;
        let progress_res = read_chapter_progress(&self.game, Some(&progress_path), cancel).await;
        let updated_at = Some(Timestamp::now().to_string());

        match (plan_res, progress_res) {
            (Ok(plan), Ok(progress)) => {
                let guide = self.cached_guide().await;
                let progress_panel = build_progress_panel(
                    plan.as_ref(),
                    progress.as_ref(),
                    self.execute,
                    guide.as_deref(),
                    updated_at.clone(),
                );
                let plan_panel = build_plan_panel(
                    &self.game,
                    plan.as_ref(),
                    progress.as_ref(),
                    self.execute,
                    updated_at,
                );
                *self.last_chapter_panels.lock().await =
                    Some((progress_panel.clone(), plan_panel.clone()));
                Ok((progress_panel, plan_panel))
            }
            (plan_res, progress_res) => {
                if cancel.is_cancelled() {
                    return Err("读取游戏面板已取消".to_owned());
                }
                if let Some((mut prev_progress, mut prev_plan)) =
                    self.last_chapter_panels.lock().await.clone()
                {
                    prev_progress.subtitle = append_stale_note(prev_progress.subtitle);
                    prev_plan.subtitle = append_stale_note(prev_plan.subtitle);
                    return Ok((prev_progress, prev_plan));
                }

                // First read failed before any good snapshot existed: degrade gracefully without
                // returning an HTTP error that hides all panels.
                let mut problems = Vec::new();
                let plan = match plan_res {
                    Ok(value) => value,
                    Err(err) => {
                        problems.push(err.to_string());
                        None
                    }
                };
                let progress = match progress_res {
                    Ok(value) => value,
                    Err(err) => {
                        problems.push(err.to_string());
                        None
                    }
                };
                let guide = self.cached_guide().await;
                let mut progress_panel = build_progress_panel(
                    plan.as_ref(),
                    progress.as_ref(),
                    self.execute,
                    guide.as_deref(),
                    updated_at.clone(),
                );
                let mut plan_panel = build_plan_panel(
                    &self.game,
                    plan.as_ref(),
                    progress.as_ref(),
                    self.execute,
                    updated_at,
                );
                let notice = format!("刚才读取失败：{}", problems.join("；"));
                progress_panel.sections.push(PanelSection::Text {
                    text: notice.clone(),
                    tone: Some(Tone::Warn),
                });
                plan_panel.subtitle = Some("刚才读取失败，稍后重试".to_owned());
                Ok((progress_panel, plan_panel))
            }
        }
    }

    async fn read_achievements_panel(&self, cancel: &CancellationToken) -> Panel {
        if self.execute != ExecuteMode::Live {
            return build_achievements_panel_non_live(Some(Timestamp::now().to_string()));
        }
        let now = (self.now)();
        let mut cache = self.achievements_cache.lock().await;
        cache
            .get_or_fetch(now, || {
                fetch_live_achievements(&self.game, &self.deps_dir, cancel)
            })
            .await
    }
}

#[async_trait]
impl PanelSource for FfprPanelSource {
    async fn panels(&self, cancel: &CancellationToken) -> Result<Vec<Panel>, String> {
        let (progress_panel, plan_panel) = self.read_chapter_panels(cancel).await?;
        let achievements_panel = self.read_achievements_panel(cancel).await;
        Ok(vec![progress_panel, plan_panel, achievements_panel])
    }
}

async fn fetch_live_achievements(
    game: &str,
    deps_dir: &Path,
    cancel: &CancellationToken,
) -> (Panel, CacheOutcome) {
    let updated_at = Some(Timestamp::now().to_string());
    let fetch_cancel = cancel.child_token();
    let timed = tokio::time::timeout(
        ACHIEVEMENTS_FETCH_TIMEOUT,
        fetch_live_achievements_inner(game, deps_dir, &fetch_cancel),
    )
    .await;
    match timed {
        Ok(Ok((data, profile))) => evaluate_achievements_data(&data, &profile, updated_at),
        Ok(Err(reason)) => (
            build_achievements_error_panel(&reason, updated_at),
            CacheOutcome::Failure,
        ),
        Err(_) => {
            fetch_cancel.cancel();
            (
                build_achievements_error_panel("连接桥插件超时（游戏可能未启动）", updated_at),
                CacheOutcome::Failure,
            )
        }
    }
}

async fn fetch_live_achievements_inner(
    game: &str,
    deps_dir: &Path,
    cancel: &CancellationToken,
) -> Result<(Achievements, GameProfile), String> {
    // Keep process environment (BRIDGE_TOKEN / GAME_HOST_ROOT) while pointing FFPR_DEPS at deps_dir.
    let env = Env::process().with_var("FFPR_DEPS", deps_dir.to_string_lossy().into_owned());
    let profile = read_profile(game, &env)
        .await
        .map_err(|err| err.to_string())?
        .profile;
    let link = BridgeLink::load(
        BridgeLoadOptions {
            game: Some(game.to_owned()),
            env: Some(env),
            ..BridgeLoadOptions::default()
        },
        cancel,
    )
    .await
    .map_err(|err| err.to_string())?;
    let link = Arc::new(link);
    let io = LiveGameIO::new(Arc::clone(&link), game).map_err(|err| {
        link.close();
        err.to_string()
    })?;
    // Strictly read-only path: `LiveGameIO::new` sends nothing over the bridge, and
    // `read_achievements` only issues `/v1/query` op `"achievements"` (never `/v1/command` or keys).
    let result = read_achievements(&io, cancel)
        .await
        .map_err(|err| err.to_string());
    link.close();
    let data = result?;
    Ok((data, profile))
}

#[cfg(test)]
#[path = "panels_tests.rs"]
mod tests;
