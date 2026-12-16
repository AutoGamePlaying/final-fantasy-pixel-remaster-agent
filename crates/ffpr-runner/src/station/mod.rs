//! Station execution layer: station types, policy, observation, reference resolution, battle
//! entry, scene stabilization, and pre-stop battle settlement.
//!
//! Corresponds to TypeScript `src/runner/station/` (`docs/rust-plan.md` §2, task 155).

pub mod battle;
pub mod context;
pub mod observe;
pub mod policy;
pub mod prepare;
pub mod purchases;
pub mod reach;
pub mod resolve;
pub mod scene;
pub mod segment;
#[allow(clippy::module_inception)]
pub mod station;
pub mod stop;
pub mod types;

pub use battle::{
    BattleRun, BattleRunKind, BattleTableUse, BattleVerdict, FightCurrentOptions, battle_hooks_for,
    battle_is_boss, battle_step, default_table_for, fight_current, walk_with_battles,
};
pub use context::{RunnerContextInput, create_runner_context, with_segment};
pub use observe::{
    DEFAULT_FAILURE_STATE_TIMEOUT, FailureStateCapture, Observation, PartyHealth,
    PartyHealthMember, PartyLevel, RecentInputsFn, capture_failure_state, observe,
    read_party_health, read_party_levels,
};
pub use policy::{
    BattleTableChoice, BattleTableSource, DEFAULT_STATION_POLICY, battle_table_for,
    battle_table_for_map, battle_table_index_for_map, boss_tables_for_group, default_battle_table,
    recovery_warning, should_retry, station_label,
};
pub use prepare::prepare_segment;
pub use purchases::{OpenShopOutcome, PurchaseBought, PurchaseOutcome, buy_at_shop, open_shop};
pub use reach::{ReachCellOptions, ReachOutcome, reach_cell, reach_map};
pub use resolve::{
    ResolveOutcome, ResolvedBoss, ResolvedExit, ResolvedInteract, ResolvedMap,
    ResolvedRestorePoint, ResolvedSavePoint, ResolvedShop, ResolvedTarget, describe_reference,
    resolve_shop_reference, resolve_target,
};
pub use scene::{
    PlanWalkOptions, SettleAction, SettleActionKind, SettleFailureReason, SettleOptions,
    SettleOutcome, low_hp_line, plan_walk, settle_scene, wait_for_step_event,
};
pub use segment::{BeforeStationFuture, BeforeStationHook, SegmentRunOptions, run_segment};
pub use station::{StationRunOptions, grind_targets, run_growth, run_station};
pub use stop::{StopBattleSettlement, settle_battle_before_stop};
pub use types::{
    ApproachKind, ApproachOptions, BattleRules, BattleTableRow, BossTableRow, PrepareAction,
    PrepareActionKind, PrepareOutcome, PrepareOutcomeKind, ResolvedLocation, RunnerContext, SayFn,
    SegmentOutcome, StationAlreadyDone, StationContext, StationDone, StationError, StationEvidence,
    StationEvidenceKind, StationFailed, StationFailureReason, StationHandlingNeed,
    StationNeedsHandling, StationOutcome, StationPolicy, StationRun, StationSkipped, already_done,
    battle_rules_of, done, evidence, failure, needs_handling, policy_from_fallback, skipped,
};
