//! Execution primitives for FFPR: pathfinding, travel, interaction, menus, story advancement,
//! battle, grinding, recovery, and progress inspection.
//!
//! Corresponds to TypeScript directory `src/skills/` and its `index.ts` (`docs/rust-plan.md` §2).

pub mod battle;
pub mod grind;
pub mod interact;
pub mod menu;
pub mod move_;
pub mod progress;
pub mod recovery;
pub mod story;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod travel;

pub use battle::fight::act::*;
pub use battle::fight::after::*;
pub use battle::fight::fight::*;
pub use battle::fight::flee::*;
pub use battle::fight::items::*;
pub use battle::fight::poll::*;
pub use battle::fight::regular::*;
pub use battle::fight::state::*;
pub use battle::fight::target::*;
pub use battle::fight::types::*;
pub use battle::record::bestiary::*;
pub use battle::record::elements::*;
pub use battle::record::events::*;
pub use battle::record::paths::*;
pub use battle::record::session::*;
pub use battle::record::summary::*;
pub use battle::record::types::*;
pub use battle::record::units::*;
pub use battle::record::views::*;
pub use battle::rules::catalog::{
    BattleCatalog, CatalogItem, CatalogMagic, ItemEffect, MagicEffect, NO_NAMES, catalog_from_data,
    default_catalog, display_name,
};
pub use battle::rules::describe::*;
pub use battle::rules::elements::{
    ELEMENT_NAMES, ELEMENTS, Element, ElementKnowledge, EnemyResistances, describe_elements,
    is_element, to_element,
};
pub use battle::rules::execute::*;
pub use battle::rules::expr::{
    CompareOp, Evaluation, Expression, ExpressionError, NumericAttribute, PathExpression, PathHead,
    PathMember, PredicateKind, RankKind, Target, UnitMethodKind, UnitSelector, ValueKind, evaluate,
    evaluate_expression, expression_type, parse_expression, resolve_target,
    resolve_target_expression,
};
pub use battle::rules::gambit::{
    AILING, ATTACKS, Action, BEST, Clause, DEFAULT_ITEM_HEAL_PERCENT, ENEMY, ENEMY_LOWEST,
    ENEMY_NAMED_PREFIX, ENEMY_WEAK_PREFIX, FALLEN, FAMILIES, FAMILY_ELEMENTS, OPEN_ENDED, OPS,
    RuleError, SELF, SIMPLE_ACTIONS, STATUS_ZH, SUMMON_ELEMENTS, Situation, TARGETS, VOCABULARY,
    WEAKEST, ability_candidates, action_of, ailment_of, apply_op, can_heal_member,
    can_heal_snapshot_unit, check, choose, cure_rules, cures_for, default_cures,
    default_rules_table, default_table, element_of, explain, heal_items, holds, is_revive_action,
    is_revive_rule, item_heal_rules, normalize, others_rules, parse, party_has_healer, revive_item,
    status_zh, statuses, target_of,
};
pub use battle::rules::legacy::*;
pub use battle::rules::snapshot::{
    AsRecordedBattleEvent, BattleSnapshotInput, RecordedBattleEvent, battle_snapshot,
    snapshot_events,
};
pub use battle::rules::strategy::*;
pub use battle::rules::types::{
    BattleEvent, BattleSnapshot, Side, SnapshotAbility, SnapshotUnit, Strategy, StrategyError,
    StrategyPhase, StrategyReaction, StrategyRoles, StrategyRule,
};
pub use grind::loop_::*;
pub use grind::state::*;
pub use grind::targets::*;
pub use grind::walk::*;
pub use progress::achievements::*;
pub use progress::bestiary::*;
pub use progress::profiles::*;
pub use progress::treasure_flags::*;
pub use recovery::field::*;
// `ChooseHook` is a Rust-only seam type defined in both `recovery::inn` and `move_::gimmicks`;
// it has no TypeScript top-level export, so callers use the module path.
pub use interact::evidence::*;
pub use interact::interact::*;
pub use interact::stands::*;
pub use interact::types::*;
pub use menu::cursor::*;
pub use menu::equipment::*;
pub use menu::gameover::*;
pub use menu::job::*;
pub use menu::load::*;
pub use menu::menu::*;
pub use menu::save::*;
pub use menu::screens::*;
pub use menu::shop::*;
pub use menu::slots::*;
#[allow(ambiguous_glob_reexports)]
pub use move_::gimmicks::*;
pub use move_::navigate::*;
pub use move_::path::*;
pub use move_::plan::*;
pub use move_::read::*;
pub use move_::session::*;
pub use move_::types::*;
pub use move_::walk::*;
#[allow(ambiguous_glob_reexports)]
pub use recovery::inn::*;
pub use recovery::points::*;
pub use story::advance::*;
pub use story::choice::*;
pub use story::scene::*;
pub use story::screens::*;
pub use travel::detour::*;
pub use travel::diagnostics::*;
pub use travel::gimmicks::*;
pub use travel::graph::*;
pub use travel::travel::*;
pub use travel::types::*;
pub use travel::vehicles::*;
