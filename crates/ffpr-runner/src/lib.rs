//! Chapter execution layer for FFPR: chapter plans, station/segment/chapter scheduling,
//! fallbacks, final goal verification, structured run logs, progress storage, resume handling,
//! and execution reports.
//!
//! Corresponds to TypeScript directory `src/runner/` and its `index.ts` (`docs/rust-plan.md` §2).
//! Higher layers should import public runner items from this crate root.

pub mod chapter;
pub mod fallback;
pub mod goal;
pub mod log;
pub mod plan;
pub mod progress;
pub mod report;
pub mod resume;
pub mod station;
#[cfg(test)]
mod testing;

// --- log (`src/runner/log.ts`) ---
pub use log::{
    FailureBattleEnemy, FailureBattleState, FailureDialogState, FailureGameState, FailureItem,
    FailureMapState, FailurePartyMember, NowFn, RUN_EVENT_TYPES, RecentInputRecord, RunEvent,
    RunEventInput, RunEventType, RunLogError, RunLogSink, RunLogger, RunLoggerOptions,
    RunStationResult, WarnFn, format_iso_millis, is_run_event, read_run_events, run_file,
};

// --- chapter (`src/runner/chapter.ts`) ---
pub use chapter::{
    ChapterBeforeStationFuture, ChapterBeforeStationHook, ChapterBlocked, ChapterError,
    ChapterNowFn, ChapterOptions, ChapterRunResult, ChapterRunStatus, StationGateAt,
    execute_chapter,
};

// --- fallback (`src/runner/fallback.ts`) ---
pub use fallback::{
    BossGrindResult, ChapterLimits, ChapterLimitsOverrides, CheckpointResult,
    DEFAULT_CHAPTER_LIMITS, FallbackError, GameoverRecover, GameoverRecoverFuture,
    GameoverRecovery, StopPosition, chapter_limits, checkpoint, grind_for_boss, recover_gameover,
    return_to_stop,
};

// --- goal (`src/runner/goal.ts`) ---
pub use goal::{ChapterGoalCheck, ChapterGoalStatus, verify_chapter_goal};

// --- progress (`src/runner/progress.ts`) ---
pub use progress::{
    BLANKET_DONE_NOTE, PlanMismatch, ProgressStartOptions, ProgressStationStatus, abort_chapter,
    add_fallback, block_chapter, compare_progress_to_plan, finish_chapter,
    first_unfinished_station, mark_resumed, mark_station, new_chapter_progress,
    save_chapter_progress, station_key, target_key, trusted_station,
};

// --- resume (`src/runner/resume.ts`) ---
pub use resume::{
    ChapterStart, ResumeError, ResumeOptions, ResumePosition, parse_resume_position, resume_chapter,
};

// --- plan (`src/runner/plan/index.ts`) ---
pub use plan::{
    BossReference, CHAPTER_PLAN_HISTORY_LIMIT, CONVERSION_ISSUE_KINDS, ChapterBossLostFallback,
    ChapterDraftAssembly, ChapterDraftMeta, ChapterDraftStore, ChapterFallback,
    ChapterGrowthTarget, ChapterPlan, ChapterPlanStore, ChapterProgress, ChapterProgressException,
    ChapterProgressSegment, ChapterProgressStation, ChapterProgressStatus, ChapterSkipped,
    ChapterSkippedKind, ChapterStationStatus, ChapterValidation, ChestReference, ConversionError,
    ConversionIssue, ConversionIssueCounts, ConversionIssueKind, ConversionStats,
    DraftSegmentEntry, EventReference, ExitReference, GrindUntil, HiddenItemReference,
    MapReference, NpcReference, PLAN_EQUIP_MODES, PLAN_REFERENCE_KINDS, PLAN_ROW_MODES,
    PLAN_SKIPPED_KINDS, PLAN_STATION_ACTION_NAMES, PLAN_STATION_ACTIONS, PLAN_TURN_BACK_THENS,
    PlanBattle, PlanBoss, PlanCell, PlanChoose, PlanConversion, PlanDroppedStation, PlanEquipMode,
    PlanExceptionKind, PlanPrep, PlanPrepJob, PlanPrepPurchase, PlanPrepRow, PlanPurchase,
    PlanRowMode, PlanStation, PlanStationAction, PlanStationActionGuide, PlanStationBook,
    PlanStoreError, PlanTurnBack, PlanTurnBackThen, ReferenceKind, RestorePointReference,
    SavePointReference, SegmentConversionStats, SegmentPlan, ShopReference, StationTarget,
    chapter_draft_path, chapter_plan_path, chapter_plan_structure_guide, chapter_progress_path,
    conversion_issue_label, convert_v1_plan, is_chapter_plan, is_segment_plan, is_station_target,
    minimal_chapter_plan_example, read_chapter_plan, read_chapter_progress, validate_chapter_plan,
    validate_segment_plan, write_chapter_progress,
};

// --- report (`src/runner/report.ts`) ---
pub use report::{
    BuildChapterRunReportInput, ChapterReportContext, ChapterRunReport, FallbackKindCounts,
    RunReportBattle, RunReportBattleCounts, RunReportBattleKind, RunReportBattles,
    RunReportBlocked, RunReportBuy, RunReportChest, RunReportChests, RunReportFallback,
    RunReportFallbacks, RunReportHeal, RunReportLevel, RunReportMetrics, RunReportRepeatedBlock,
    RunReportResume, RunReportSegment, RunReportStation, RunReportStationResult,
    build_chapter_run_report, format_chapter_run_report, load_chapter_report_context,
};

// --- station (`src/runner/station/index.ts`) ---
pub use station::{
    ApproachKind, ApproachOptions, BattleRules, BattleRun, BattleRunKind, BattleTableChoice,
    BattleTableRow, BattleTableSource, BattleTableUse, BattleVerdict, BeforeStationFuture,
    BeforeStationHook, BossTableRow, DEFAULT_FAILURE_STATE_TIMEOUT, DEFAULT_STATION_POLICY,
    FailureStateCapture, FightCurrentOptions, Observation, OpenShopOutcome, PartyHealth,
    PartyHealthMember, PartyLevel, PlanWalkOptions, PrepareAction, PrepareActionKind,
    PrepareOutcome, PrepareOutcomeKind, PurchaseBought, PurchaseOutcome, ReachCellOptions,
    ReachOutcome, RecentInputsFn, ResolveOutcome, ResolvedBoss, ResolvedExit, ResolvedInteract,
    ResolvedLocation, ResolvedMap, ResolvedRestorePoint, ResolvedSavePoint, ResolvedShop,
    ResolvedTarget, RunnerContext, RunnerContextInput, SayFn, SegmentOutcome, SegmentRunOptions,
    SettleAction, SettleActionKind, SettleFailureReason, SettleOptions, SettleOutcome,
    StationAlreadyDone, StationContext, StationDone, StationError, StationEvidence,
    StationEvidenceKind, StationFailed, StationFailureReason, StationHandlingNeed,
    StationNeedsHandling, StationOutcome, StationPolicy, StationRun, StationRunOptions,
    StationSkipped, StopBattleSettlement, already_done, battle_hooks_for, battle_is_boss,
    battle_rules_of, battle_step, battle_table_for, battle_table_for_map,
    battle_table_index_for_map, boss_tables_for_group, buy_at_shop, capture_failure_state,
    create_runner_context, default_battle_table, default_table_for, describe_reference, done,
    evidence, failure, fight_current, grind_targets, low_hp_line, needs_handling, observe,
    open_shop, plan_walk, policy_from_fallback, prepare_segment, reach_cell, reach_map,
    read_party_health, read_party_levels, recovery_warning, resolve_shop_reference, resolve_target,
    run_growth, run_segment, run_station, settle_battle_before_stop, settle_scene, should_retry,
    skipped, station_label, wait_for_step_event, walk_with_battles, with_segment,
};
