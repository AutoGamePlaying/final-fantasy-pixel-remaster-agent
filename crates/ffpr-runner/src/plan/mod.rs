//! Chapter plan v2 types, model-facing structure guide, data-independent structural validation,
//! and atomic per-game plan/draft/progress storage.
//!
//! Corresponds to `src/runner/plan/` (`docs/rust-plan.md` §2).

pub mod convert;
pub mod guide;
pub mod store;
#[cfg(test)]
pub(crate) mod testing;
pub mod types;
pub mod validate;

pub use convert::{
    CONVERSION_ISSUE_KINDS, ConversionError, ConversionIssue, ConversionIssueCounts,
    ConversionIssueKind, ConversionStats, PlanConversion, SegmentConversionStats,
    conversion_issue_label, convert_v1_plan,
};
pub use guide::{
    PLAN_EQUIP_MODES, PLAN_REFERENCE_KINDS, PLAN_ROW_MODES, PLAN_SKIPPED_KINDS,
    PLAN_STATION_ACTION_NAMES, PLAN_STATION_ACTIONS, PLAN_TURN_BACK_THENS, PlanStationActionGuide,
    chapter_plan_structure_guide, minimal_chapter_plan_example,
};
pub use store::{
    CHAPTER_PLAN_HISTORY_LIMIT, ChapterDraftAssembly, ChapterDraftMeta, ChapterDraftStore,
    ChapterPlanStore, DraftSegmentEntry, PlanStoreError, chapter_draft_path, chapter_plan_path,
    chapter_progress_path, read_chapter_plan, read_chapter_progress, write_chapter_progress,
};
pub use types::{
    BossReference, ChapterBossLostFallback, ChapterFallback, ChapterGrowthTarget, ChapterPlan,
    ChapterProgress, ChapterProgressException, ChapterProgressSegment, ChapterProgressStation,
    ChapterProgressStatus, ChapterSkipped, ChapterSkippedKind, ChapterStationStatus,
    ChestReference, EventReference, ExitReference, GrindUntil, HiddenItemReference, MapReference,
    NpcReference, PlanBattle, PlanBoss, PlanCell, PlanChoose, PlanDroppedStation, PlanEquipMode,
    PlanExceptionKind, PlanPrep, PlanPrepJob, PlanPrepPurchase, PlanPrepRow, PlanPurchase,
    PlanRowMode, PlanStation, PlanStationAction, PlanStationBook, PlanTurnBack, PlanTurnBackThen,
    ReferenceKind, RestorePointReference, SavePointReference, SegmentPlan, ShopReference,
    StationTarget,
};
pub use validate::{
    ChapterValidation, is_chapter_plan, is_segment_plan, is_station_target, validate_chapter_plan,
    validate_segment_plan,
};
