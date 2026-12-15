//! Strategy rule tables (task 07): v2 types, item/spell catalog, element knowledge, expression
//! language, and legacy gambit tables.
//!
//! Corresponds to `src/skills/battle/rules/` (`docs/migration-plan.md` §6 M5).

pub mod catalog;
pub mod describe;
pub mod elements;
pub mod execute;
pub mod expr;
pub mod gambit;
pub mod legacy;
pub mod snapshot;
pub mod strategy;
pub mod types;

pub use catalog::{
    BattleCatalog, CatalogItem, CatalogMagic, ItemEffect, MagicEffect, NO_NAMES, catalog_from_data,
    default_catalog, display_name,
};
pub use describe::*;
pub use elements::{
    ELEMENT_NAMES, ELEMENTS, Element, ElementKnowledge, EnemyResistances, describe_elements,
    is_element, to_element,
};
pub use execute::*;
pub use expr::{
    CompareOp, Evaluation, Expression, ExpressionError, NumericAttribute, PathExpression, PathHead,
    PathMember, PredicateKind, RankKind, Target, UnitMethodKind, UnitSelector, ValueKind, evaluate,
    evaluate_expression, expression_type, parse_expression, resolve_target,
    resolve_target_expression,
};
pub use gambit::{
    AILING, ATTACKS, Action, BEST, Clause, DEFAULT_ITEM_HEAL_PERCENT, ENEMY, ENEMY_LOWEST,
    ENEMY_NAMED_PREFIX, ENEMY_WEAK_PREFIX, FALLEN, FAMILIES, FAMILY_ELEMENTS, OPEN_ENDED, OPS,
    RuleError, SELF, SIMPLE_ACTIONS, STATUS_ZH, SUMMON_ELEMENTS, Situation, TARGETS, VOCABULARY,
    WEAKEST, ability_candidates, action_of, ailment_of, apply_op, can_heal_member,
    can_heal_snapshot_unit, check, choose, cure_rules, cures_for, default_cures,
    default_rules_table, default_table, element_of, explain, heal_items, holds, is_revive_action,
    is_revive_rule, item_heal_rules, normalize, others_rules, parse, party_has_healer, revive_item,
    status_zh, statuses, target_of,
};
pub use legacy::*;
pub use snapshot::{
    AsRecordedBattleEvent, BattleSnapshotInput, RecordedBattleEvent, battle_snapshot,
    snapshot_events,
};
pub use strategy::*;
pub use types::{
    BattleEvent, BattleSnapshot, OrderedMap, Side, SnapshotAbility, SnapshotUnit, Strategy,
    StrategyError, StrategyPhase, StrategyReaction, StrategyRoles, StrategyRule,
};
