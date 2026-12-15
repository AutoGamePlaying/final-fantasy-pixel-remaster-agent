//! Running strategy 2.0 in battle (battle strategy plan §6, task 41): which rule to try now,
//! in what order, which rules to leave out, and what to fall back to. Pure decisions only;
//! `battle/fight` presses the keys and reports what could not be done.
//!
//! ```text
//! let mut runtime = StrategyRuntime::new();
//! let choice = runtime.choices(&strategy, &snapshot, InstinctOptions::default());
//! // try choice.steps in order; on success runtime.done(step, &snapshot, now)
//! ```
//!
//! Rules are tried reactions first, then the first phase whose `when` holds, then the flat
//! rules; a rule whose condition holds but whose target is missing is skipped, never aimed at
//! the actor (task 41: a revive item was used on the living actor). `once`, `any` and effects
//! already queued in the ATB (heal, revive, cure on the same target) are left out with a why.
//!
//! Corresponds to `src/skills/battle/rules/execute.ts` (`docs/migration-plan.md` §6 M5).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use ffpr_data::shared::Json;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;

use super::catalog::{BattleCatalog, ItemEffect, MagicEffect, default_catalog};
use super::describe::{describe, describe_reaction, describe_rule};
use super::expr::{Target, evaluate, resolve_target};
use super::gambit;
use super::legacy::from_legacy;
use super::strategy::{ParsedAction, is_version_two, parse_action, parse_strategy};
use super::types::{
    BattleEvent, BattleSnapshot, Side, SnapshotUnit, Strategy, StrategyError, StrategyPhase,
    StrategyReaction, StrategyRule,
};

fn serialize_js_f64<S>(value: &f64, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    if *value == 0.0 {
        serializer.serialize_i64(0)
    } else if value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 {
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

fn is_js_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{FEFF}'
}

fn js_trim(input: &str) -> &str {
    input.trim_matches(is_js_whitespace)
}

/// The battle-record event fields the rules need. The battle loop maps its richer events onto
/// this shape with [`snapshot_events`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordedBattleEvent {
    /// Seconds since the battle started.
    #[serde(serialize_with = "serialize_js_f64")]
    pub at: f64,
    pub actor: String,
    pub action: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub magic: Option<bool>,
    pub counter: bool,
}

/// What an action does to its target; only these three are queued one at a time per target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EffectKind {
    Heal,
    Revive,
    Cure,
}

/// Task 104: the instinct layer's knobs, from config; the defaults are the task's numbers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstinctOptions {
    /// Use a healing item below this HP percentage when nobody can heal (default 30).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_heal_hp_percent: Option<i64>,
    /// Try to flee an ordinary battle while `sample.timer` is running (default true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flee_on_timer: Option<bool>,
}

pub const DEFAULT_FLEE_ON_TIMER: bool = true;

// The plugin sets these once per engine. Fights called directly (fight, the boss path) carry no
// per-call options, but the Config switch must still reach them (task 104).
static INSTINCT_ITEM_HEAL_HP_PERCENT: AtomicI64 = AtomicI64::new(gambit::DEFAULT_ITEM_HEAL_PERCENT);
static INSTINCT_FLEE_ON_TIMER: AtomicBool = AtomicBool::new(DEFAULT_FLEE_ON_TIMER);

pub fn configure_instinct(options: InstinctOptions) {
    if let Some(percent) = options.item_heal_hp_percent {
        INSTINCT_ITEM_HEAL_HP_PERCENT.store(percent, Ordering::Relaxed);
    }
    if let Some(flee) = options.flee_on_timer {
        INSTINCT_FLEE_ON_TIMER.store(flee, Ordering::Relaxed);
    }
}

fn default_item_heal_hp_percent() -> i64 {
    INSTINCT_ITEM_HEAL_HP_PERCENT.load(Ordering::Relaxed)
}

fn default_flee_on_timer() -> bool {
    INSTINCT_FLEE_ON_TIMER.load(Ordering::Relaxed)
}

/// Where a [`StrategyStep`] came from (`instinct` is the layer above the table: timer flee and
/// emergency potion, task 104).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepSource {
    Reaction,
    Phase,
    Rules,
    Fallback,
    Instinct,
}

impl StepSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reaction => "reaction",
            Self::Phase => "phase",
            Self::Rules => "rules",
            Self::Fallback => "fallback",
            Self::Instinct => "instinct",
        }
    }
}

/// One candidate action chosen for the current actor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StrategyStep {
    pub action: ParsedAction,
    pub target: Option<Target>,
    pub rule: Option<StrategyRule>,
    /// 1-based rule number inside its block; `0` for the fallback/instinct layers.
    pub rule_index: usize,
    /// Stable key for `once` / `any` bookkeeping.
    pub key: String,
    /// Rule origin label, e.g. `对策 1` / `阶段「合翅膀」第 2 条` / `规则 3` / `兜底`.
    pub basis: String,
    /// The rule in Chinese (`describe_rule` / `describe_reaction`).
    pub text: String,
    /// The condition in Chinese, or `""`.
    pub condition: String,
    /// `instinct` is the layer above the table: timer flee and emergency potion (task 104).
    pub source: StepSource,
    pub once: bool,
    /// What the action does, when it is one of the queued effects.
    pub effect: Option<EffectKind>,
}

/// One rule skipped during [`StrategyRuntime::choices`] and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StrategySkip {
    pub rule: usize,
    pub key: String,
    pub basis: String,
    pub text: String,
    pub why: String,
}

/// Ordered candidate steps and skipped rules for the current turn.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StrategyChoice {
    pub steps: Vec<StrategyStep>,
    pub skipped: Vec<StrategySkip>,
}

/// A rule skipped twice because its item is gone (task 41), or a condition that could not run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StrategyGap {
    pub item: String,
    /// How many the bag held when the gap was recorded (normally 0).
    pub held: i64,
    pub basis: String,
    pub skips: i64,
    /// The [`StrategyError`] message when this entry records a broken condition (task 53).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

struct PendingOrder {
    kind: EffectKind,
    target: String,
    at: f64,
    hp: i64,
    status: Vec<String>,
    /// The ailment a cure was meant for, when known.
    ailment: String,
}

struct GapEntry {
    gap: StrategyGap,
    seen: bool,
}

const PENDING_TIMEOUT_MS: f64 = 30_000.0;

const GENERIC_ACTIONS: [&str; 4] = ["攻击", "防御", "换列", "道具"];

fn holds(expression: Option<&str>, snapshot: &BattleSnapshot) -> Result<bool, StrategyError> {
    let Some(expr) = expression else {
        return Ok(true);
    };
    if js_trim(expr).is_empty() {
        return Ok(true);
    }
    Ok(evaluate(expr, snapshot)?.truthiness())
}

fn units_of(snapshot: &BattleSnapshot, side: Side) -> &[SnapshotUnit] {
    match side {
        Side::Ally => &snapshot.allies,
        Side::Enemy => &snapshot.enemies,
    }
}

fn living_allies(snapshot: &BattleSnapshot) -> impl Iterator<Item = &SnapshotUnit> {
    snapshot.allies.iter().filter(|unit| unit.hp > 0)
}

fn has_status(unit: &SnapshotUnit, wanted: &str) -> bool {
    let statuses = unit.status.as_deref().unwrap_or(&[]);
    let buffs = unit.buffs.as_deref().unwrap_or(&[]);
    statuses
        .iter()
        .chain(buffs.iter())
        .any(|status| status == wanted || status.contains(wanted))
}

fn actor_matches(who: &str, strategy: &Strategy, snapshot: &BattleSnapshot) -> bool {
    let actor = snapshot.actor.as_deref().unwrap_or("");
    if who == "all" || who == "any" {
        return true;
    }
    if who == actor {
        return true;
    }
    strategy.roles.get(actor).is_some_and(|role| role == who)
}

fn item_effect_kind(effects: &[ItemEffect]) -> Option<EffectKind> {
    if effects.contains(&ItemEffect::Revive) {
        Some(EffectKind::Revive)
    } else if effects.contains(&ItemEffect::Heal) {
        Some(EffectKind::Heal)
    } else if effects.contains(&ItemEffect::Cure) {
        Some(EffectKind::Cure)
    } else {
        None
    }
}

fn magic_effect_kind(effects: &[MagicEffect]) -> Option<EffectKind> {
    if effects.contains(&MagicEffect::Revive) {
        Some(EffectKind::Revive)
    } else if effects.contains(&MagicEffect::Heal) {
        Some(EffectKind::Heal)
    } else if effects.contains(&MagicEffect::Cure) {
        Some(EffectKind::Cure)
    } else {
        None
    }
}

/// The revive/cure/heal an action performs. A rule carrying `item_id` or `magic_id` is decided by
/// that id; otherwise the display name is looked up in the catalog. A name the catalog does not
/// know has no effect, so a stale plan is skipped instead of using a different item.
pub fn effect_of(
    action: &ParsedAction,
    rule: Option<&StrategyRule>,
    catalog: Option<&BattleCatalog>,
) -> Option<EffectKind> {
    let ability = action.ability.as_str();
    if ability.is_empty() {
        return None;
    }
    let catalog = catalog.unwrap_or_else(|| default_catalog());
    if let Some(item_id) = rule.and_then(|r| r.item_id) {
        return catalog
            .item(item_id)
            .and_then(|item| item_effect_kind(&item.effects));
    }
    if let Some(magic_id) = rule.and_then(|r| r.magic_id) {
        return catalog
            .magic(magic_id)
            .and_then(|spell| magic_effect_kind(&spell.effects));
    }
    if action.command == "道具" {
        catalog
            .item_by_name(ability)
            .and_then(|item| item_effect_kind(&item.effects))
    } else {
        let stripped = ability.strip_suffix('+').unwrap_or(ability);
        catalog
            .magic_by_name(stripped)
            .and_then(|spell| magic_effect_kind(&spell.effects))
    }
}

/// Returns the first curable ailment (in `gambit::default_cures()` order) removed by item/spell
/// `name`, or `None`.
pub fn cure_ailment_of(name: &str, catalog: Option<&BattleCatalog>) -> Option<String> {
    let catalog = catalog.unwrap_or_else(|| default_catalog());
    let cures: &[String] = if let Some(item) = catalog.item_by_name(name) {
        &item.cures
    } else {
        let spell = catalog.magic_by_name(name)?;
        &spell.cures
    };
    for ailment in gambit::default_cures().keys() {
        if cures.iter().any(|entry| entry == ailment) {
            return Some(ailment.to_owned());
        }
    }
    None
}

fn first_fallen(snapshot: &BattleSnapshot) -> Option<&SnapshotUnit> {
    units_of(snapshot, Side::Ally)
        .iter()
        .find(|unit| unit.hp <= 0)
}

fn first_ailing<'a>(snapshot: &'a BattleSnapshot, ailment: &str) -> Option<&'a SnapshotUnit> {
    let wanted = if ailment.is_empty() {
        None
    } else {
        Some(ailment)
    };
    living_allies(snapshot).find(|unit| match wanted {
        None => true,
        Some(status) => has_status(unit, status),
    })
}

fn pct_of(unit: &SnapshotUnit) -> f64 {
    let top = unit.max_hp.unwrap_or(0);
    if top > 0 {
        (100.0 * unit.hp as f64) / top as f64
    } else {
        100.0
    }
}

fn lowest_ally(snapshot: &BattleSnapshot) -> Option<&SnapshotUnit> {
    let mut best: Option<&SnapshotUnit> = None;
    let mut best_pct = f64::INFINITY;
    for unit in living_allies(snapshot) {
        let value = pct_of(unit);
        if best.is_none() || value < best_pct {
            best = Some(unit);
            best_pct = value;
        }
    }
    best
}

fn party_has_healer(snapshot: &BattleSnapshot) -> bool {
    let catalog = snapshot
        .catalog
        .as_ref()
        .unwrap_or_else(|| default_catalog());
    living_allies(snapshot).any(|unit| gambit::can_heal_snapshot_unit(unit, catalog))
}

/// The strongest healing item held, or `None`. The catalog decides by content id and restore
/// amount (task 104: `高级恢复药` (Hi-Potion) must not count as the weaker `恢复药` (Potion)).
fn healing_item(snapshot: &BattleSnapshot, catalog: Option<&BattleCatalog>) -> Option<String> {
    let catalog = catalog.unwrap_or_else(|| default_catalog());
    let items = snapshot.items.as_ref()?;
    let mut candidates: Vec<(&str, i64)> = Vec::new();
    for (name, &count) in items {
        if count <= 0 {
            continue;
        }
        if let Some(item) = catalog.item_by_name(name)
            && item.effects.contains(&ItemEffect::Heal)
        {
            candidates.push((name.as_str(), item.power));
        }
    }
    candidates.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(right.0)));
    candidates.first().map(|(name, _)| (*name).to_owned())
}

fn unit_target(side: Side, unit: &SnapshotUnit) -> Target {
    Target::Unit {
        side,
        unit: Box::new(unit.clone()),
    }
}

/// Task 104: with no affordable healer, a potion on the lowest-HP ally below the threshold.
fn emergency_item_step(
    snapshot: &BattleSnapshot,
    options: InstinctOptions,
) -> Option<StrategyStep> {
    let percent = options
        .item_heal_hp_percent
        .unwrap_or_else(default_item_heal_hp_percent);
    let weakest = lowest_ally(snapshot)?;
    if pct_of(weakest) >= percent as f64 {
        return None;
    }
    if party_has_healer(snapshot) {
        return None;
    }
    let item = healing_item(snapshot, snapshot.catalog.as_ref())?;
    Some(StrategyStep {
        action: ParsedAction {
            command: "道具".to_owned(),
            ability: item.clone(),
        },
        target: Some(unit_target(Side::Ally, weakest)),
        rule: None,
        rule_index: 0,
        key: format!("instinct:item:{item}"),
        basis: "本能".to_owned(),
        text: format!("本能:同伴 HP 低于 {percent}%,用{item}"),
        condition: String::new(),
        source: StepSource::Instinct,
        once: false,
        effect: Some(EffectKind::Heal),
    })
}

/// Task 104: a running countdown makes ordinary road battles run before the table fights.
fn timer_flee_step(snapshot: &BattleSnapshot, options: InstinctOptions) -> Option<StrategyStep> {
    let flee_on_timer = options.flee_on_timer.unwrap_or_else(default_flee_on_timer);
    if !flee_on_timer {
        return None;
    }
    if snapshot.timer_active != Some(true) {
        return None;
    }
    if snapshot.boss == Some(true) || snapshot.not_escape == Some(true) {
        return None;
    }
    Some(StrategyStep {
        action: ParsedAction {
            command: "逃跑".to_owned(),
            ability: String::new(),
        },
        target: None,
        rule: None,
        rule_index: 0,
        key: "instinct:flee".to_owned(),
        basis: "倒计时".to_owned(),
        text: "倒计时:普通战斗先逃跑".to_owned(),
        condition: String::new(),
        source: StepSource::Instinct,
        once: false,
        effect: None,
    })
}

fn instinct_steps(snapshot: &BattleSnapshot, options: InstinctOptions) -> Vec<StrategyStep> {
    let mut steps = Vec::new();
    if let Some(flee) = timer_flee_step(snapshot, options) {
        steps.push(flee);
    }
    if let Some(item) = emergency_item_step(snapshot, options) {
        steps.push(item);
    }
    steps
}

/// The target a step aims at. A revive never lands on a living unit (nor on the actor): the
/// rule's `to` is honoured only when it names a fallen ally, else the first fallen ally is used,
/// and with none the rule cannot be done at all. Heal and cure without `to` pick the lowest-HP
/// ally or the first one with the ailment.
fn resolve_step_target(
    to: Option<&str>,
    action: &ParsedAction,
    effect: Option<EffectKind>,
    snapshot: &BattleSnapshot,
) -> Result<Option<Target>, StrategyError> {
    let wanted = resolve_target(to, snapshot)?;
    if effect == Some(EffectKind::Revive) {
        if let Some(Target::Unit {
            side: Side::Ally,
            ref unit,
        }) = wanted
            && unit.hp <= 0
        {
            return Ok(wanted);
        }
        return Ok(first_fallen(snapshot).map(|fallen| unit_target(Side::Ally, fallen)));
    }
    if effect == Some(EffectKind::Cure) {
        let ailment =
            cure_ailment_of(&action.ability, snapshot.catalog.as_ref()).unwrap_or_default();
        if let Some(Target::Unit {
            side: Side::Ally,
            ref unit,
        }) = wanted
            && unit.hp > 0
            && (ailment.is_empty() || has_status(unit, &ailment))
        {
            return Ok(wanted);
        }
        return Ok(first_ailing(snapshot, &ailment).map(|ailing| unit_target(Side::Ally, ailing)));
    }
    if effect == Some(EffectKind::Heal) && wanted.is_none() {
        return Ok(lowest_ally(snapshot).map(|weakest| unit_target(Side::Ally, weakest)));
    }
    if matches!(wanted, Some(Target::All { side: Side::Ally })) {
        return Ok(None);
    }
    Ok(wanted)
}

/// The name a target step points at, for pending orders and records; `""` for enemies/default.
pub fn target_name_of(step: &StrategyStep) -> &str {
    match &step.target {
        Some(Target::Unit {
            side: Side::Ally,
            unit,
        }) => unit.name.as_str(),
        _ => "",
    }
}

/// Per-battle strategy runtime tracking `once`, `any`, queued ATB effects, missing-item gaps,
/// and broken conditions.
#[derive(Default)]
pub struct StrategyRuntime {
    done_rules: HashSet<String>,
    /// `any` rule key -> the round it was done in; other actors skip it that round (task 41).
    any_round: HashMap<String, usize>,
    pending: Vec<PendingOrder>,
    gap_counts: Vec<(String, GapEntry)>,
    /// Broken conditions, keyed by where they are; each is recorded once per battle (task 53).
    problems: Vec<(String, StrategyGap)>,
    actions: usize,
}

impl StrategyRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forgets queued effects whose result is now visible, or that waited too long.
    pub fn observe(&mut self, snapshot: &BattleSnapshot, now: f64) {
        for index in (0..self.pending.len()).rev() {
            let remove = {
                let order = &self.pending[index];
                if now - order.at > PENDING_TIMEOUT_MS {
                    true
                } else if let Some(unit) = units_of(snapshot, Side::Ally)
                    .iter()
                    .find(|ally| ally.name == order.target)
                {
                    match order.kind {
                        EffectKind::Revive => unit.hp > 0,
                        EffectKind::Heal => unit.hp > order.hp,
                        EffectKind::Cure => {
                            if order.ailment.is_empty() {
                                order.status.iter().any(|status| !has_status(unit, status))
                            } else {
                                !has_status(unit, &order.ailment)
                            }
                        }
                    }
                } else {
                    false
                }
            };
            if remove {
                self.pending.remove(index);
            }
        }
    }

    /// Records a rule that was skipped because its item is gone; two make a gap.
    pub fn note_skip(&mut self, step: &StrategyStep, why: &str, snapshot: &BattleSnapshot) {
        if step.action.command != "道具" || step.action.ability.is_empty() {
            return;
        }
        if !why.contains("没有「") {
            return;
        }
        let item = step.action.ability.clone();
        let key = format!("{}\0{item}", step.key);
        let held = item_count(snapshot, &item);
        if let Some((_, entry)) = self.gap_counts.iter_mut().find(|(k, _)| k == &key) {
            entry.gap = StrategyGap {
                item,
                held,
                basis: step.basis.clone(),
                skips: entry.gap.skips + 1,
                error: None,
            };
            if entry.gap.skips >= 2 {
                entry.seen = true;
            }
        } else {
            self.gap_counts.push((
                key,
                GapEntry {
                    gap: StrategyGap {
                        item,
                        held,
                        basis: step.basis.clone(),
                        skips: 1,
                        error: None,
                    },
                    seen: false,
                },
            ));
        }
    }

    /// The rules whose item ran out at least twice, plus conditions that failed to evaluate.
    pub fn gaps(&self) -> Vec<StrategyGap> {
        let mut out: Vec<StrategyGap> = self
            .gap_counts
            .iter()
            .filter(|(_, entry)| entry.seen)
            .map(|(_, entry)| entry.gap.clone())
            .collect();
        out.extend(self.problems.iter().map(|(_, gap)| gap.clone()));
        out
    }

    /// Remembers a [`StrategyError`] by where it happened; later repeats add nothing (task 53).
    pub fn note_problem(&mut self, basis: &str, message: &str) {
        if self.problems.iter().any(|(key, _)| key == basis) {
            return;
        }
        self.problems.push((
            basis.to_owned(),
            StrategyGap {
                item: format!("{basis}出错:{message}"),
                held: 0,
                basis: basis.to_owned(),
                skips: 1,
                error: Some(message.to_owned()),
            },
        ));
    }

    /// A table that failed the static check is not used; say why once (task 53).
    pub fn note_table_problem(&mut self, errors: &[String]) {
        let message = errors.join(";");
        if !message.is_empty() {
            self.note_problem("策略表", &message);
        }
    }

    /// Evaluates a condition, treating a [`StrategyError`] as false and recording it once.
    fn holds_or_false(
        &mut self,
        expression: Option<&str>,
        snapshot: &BattleSnapshot,
        basis: &str,
    ) -> bool {
        match holds(expression, snapshot) {
            Ok(value) => value,
            Err(error) => {
                self.note_problem(basis, &error.message);
                false
            }
        }
    }

    /// The round the party is in, from the actions done and the party size; not the ATB tick.
    fn round(&self, snapshot: &BattleSnapshot) -> usize {
        self.actions / snapshot.allies.len().max(1)
    }

    /// Remembers a successful action: `once`, `any` and the queued effect.
    pub fn done(&mut self, step: &StrategyStep, snapshot: &BattleSnapshot, now: f64) {
        if step.once {
            self.done_rules.insert(step.key.clone());
        }
        if step.rule.as_ref().is_some_and(|rule| rule.who == "any") {
            let round = self.round(snapshot);
            self.any_round.insert(step.key.clone(), round);
        }
        self.actions += 1;
        if let Some(effect) = step.effect {
            let Some(Target::Unit {
                side: Side::Ally,
                unit,
            }) = &step.target
            else {
                return;
            };
            let mut status = unit.status.clone().unwrap_or_default();
            if let Some(buffs) = &unit.buffs {
                status.extend(buffs.iter().cloned());
            }
            let ailment = match effect {
                EffectKind::Cure => {
                    cure_ailment_of(&step.action.ability, snapshot.catalog.as_ref())
                        .unwrap_or_default()
                }
                EffectKind::Revive => "战斗不能".to_owned(),
                EffectKind::Heal => String::new(),
            };
            self.pending.push(PendingOrder {
                kind: effect,
                target: unit.name.clone(),
                at: now,
                hp: unit.hp,
                status,
                ailment,
            });
        }
    }

    fn blocked_reason(
        &self,
        step: &StrategyStep,
        snapshot: &BattleSnapshot,
    ) -> Option<&'static str> {
        if step.once && self.done_rules.contains(&step.key) {
            return Some("这一战已经做过");
        }
        if step.rule.as_ref().is_some_and(|rule| rule.who == "any")
            && self
                .any_round
                .get(&step.key)
                .is_some_and(|&round| round == self.round(snapshot))
        {
            return Some("别人这一轮已经做了同一条");
        }
        let effect = step.effect?;
        let target = target_name_of(step);
        if target.is_empty() {
            return None;
        }
        if self
            .pending
            .iter()
            .any(|order| order.kind == effect && order.target == target)
        {
            return Some("同一个目标已经有人下了指令");
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn add_rule(
        &mut self,
        strategy: &Strategy,
        snapshot: &BattleSnapshot,
        steps: &mut Vec<StrategyStep>,
        skipped: &mut Vec<StrategySkip>,
        rule: &StrategyRule,
        index: usize,
        source: StepSource,
        basis: String,
        text: String,
        condition: String,
        expression: Option<&str>,
    ) {
        if !actor_matches(&rule.who, strategy, snapshot) {
            return;
        }
        let key = format!("{}:{index}", source.as_str());
        let action = parse_action(&rule.do_action);
        let effect = action
            .as_ref()
            .and_then(|act| effect_of(act, Some(rule), snapshot.catalog.as_ref()));
        let target = match action.as_ref() {
            None => None,
            Some(act) => match resolve_step_target(rule.to.as_deref(), act, effect, snapshot) {
                Ok(target) => target,
                Err(error) => {
                    // Task 53: one broken rule is skipped; record its problem once.
                    self.note_problem(&basis, &error.message);
                    return;
                }
            },
        };
        if !self.holds_or_false(expression, snapshot, &basis) {
            return;
        }
        if self.done_rules.contains(&key) {
            skipped.push(StrategySkip {
                rule: index,
                key,
                basis,
                text,
                why: "这一战已经做过".to_owned(),
            });
            return;
        }
        let Some(action) = action else {
            skipped.push(StrategySkip {
                rule: index,
                key,
                basis,
                text,
                why: "看不懂这个动作".to_owned(),
            });
            return;
        };
        // 11-05: bosses and notEscape encounters cannot be fled; leave this rule out so the next
        // one fights instead, and record why.
        if action.command == "逃跑"
            && (snapshot.boss == Some(true) || snapshot.not_escape == Some(true))
        {
            skipped.push(StrategySkip {
                rule: index,
                key,
                basis,
                text,
                why: "这场逃不了".to_owned(),
            });
            return;
        }
        if target.is_none() && effect.is_some() {
            let why = if effect == Some(EffectKind::Revive) {
                "没有倒下的人"
            } else {
                "没有可下手的目标"
            };
            skipped.push(StrategySkip {
                rule: index,
                key,
                basis,
                text,
                why: why.to_owned(),
            });
            return;
        }
        let step = StrategyStep {
            action,
            target,
            rule: Some(rule.clone()),
            rule_index: index,
            key,
            basis,
            text,
            condition,
            source,
            once: rule.once == Some(true),
            effect,
        };
        if let Some(blocked) = self.blocked_reason(&step, snapshot) {
            skipped.push(StrategySkip {
                rule: index,
                key: step.key,
                basis: step.basis,
                text: step.text,
                why: blocked.to_owned(),
            });
            return;
        }
        steps.push(step);
    }

    /// The instinct layer first, then reactions/phases/rules, then the fallback (tasks 41, 104).
    pub fn choices(
        &mut self,
        strategy: &Strategy,
        snapshot: &BattleSnapshot,
        options: InstinctOptions,
    ) -> StrategyChoice {
        let mut steps = Vec::new();
        let mut skipped = Vec::new();
        // Task 104: while a countdown runs, flee an ordinary encounter; with no affordable
        // healer, drink before the table's attack spells.
        steps.extend(instinct_steps(snapshot, options));

        for (offset, reaction) in strategy.reactions.iter().enumerate() {
            let index = offset + 1;
            let basis = format!("对策 {index}");
            if !self.holds_or_false(Some(&reaction.on), snapshot, &basis) {
                continue;
            }
            let combined = match &reaction.rule.if_cond {
                None => reaction.on.clone(),
                Some(cond) => format!("({}) and ({cond})", reaction.on),
            };
            self.add_rule(
                strategy,
                snapshot,
                &mut steps,
                &mut skipped,
                &reaction.rule,
                index,
                StepSource::Reaction,
                basis,
                describe_reaction_safe(reaction),
                condition_text(Some(&reaction.on)),
                Some(&combined),
            );
        }

        let mut phase: Option<&StrategyPhase> = None;
        for item in &strategy.phases {
            let basis = format!("阶段「{}」的 when", item.name);
            if self.holds_or_false(item.when.as_deref(), snapshot, &basis) {
                phase = Some(item);
                break;
            }
        }
        if let Some(active_phase) = phase {
            for (offset, rule) in active_phase.rules.iter().enumerate() {
                let index = offset + 1;
                self.add_rule(
                    strategy,
                    snapshot,
                    &mut steps,
                    &mut skipped,
                    rule,
                    index,
                    StepSource::Phase,
                    format!("阶段「{}」第 {index} 条", active_phase.name),
                    describe_rule_safe(rule),
                    rule.if_cond
                        .as_deref()
                        .map_or_else(String::new, |cond| condition_text(Some(cond))),
                    rule.if_cond.as_deref(),
                );
            }
        } else {
            for (offset, rule) in strategy.rules.iter().enumerate() {
                let index = offset + 1;
                self.add_rule(
                    strategy,
                    snapshot,
                    &mut steps,
                    &mut skipped,
                    rule,
                    index,
                    StepSource::Rules,
                    format!("规则 {index}"),
                    describe_rule_safe(rule),
                    rule.if_cond
                        .as_deref()
                        .map_or_else(String::new, |cond| condition_text(Some(cond))),
                    rule.if_cond.as_deref(),
                );
            }
        }

        steps.extend(fallback_steps(strategy, snapshot, options));
        StrategyChoice { steps, skipped }
    }
}

/// Fallback actions appended after all rules: heal for healer roles, emergency potion when nobody
/// can heal, and basic attack.
pub fn fallback_steps(
    strategy: &Strategy,
    snapshot: &BattleSnapshot,
    options: InstinctOptions,
) -> Vec<StrategyStep> {
    let actor = snapshot.actor.as_deref().unwrap_or("");
    let role = strategy.roles.get(actor).map(String::as_str).unwrap_or("");
    let weakest = lowest_ally(snapshot);
    let heal = StrategyStep {
        action: ParsedAction {
            command: "白魔法".to_owned(),
            ability: "治疗".to_owned(),
        },
        target: weakest.map(|unit| unit_target(Side::Ally, unit)),
        rule: None,
        rule_index: 0,
        key: "fallback:heal".to_owned(),
        basis: "兜底".to_owned(),
        text: "兜底:治疗 HP 最低的同伴".to_owned(),
        condition: String::new(),
        source: StepSource::Fallback,
        once: false,
        effect: Some(EffectKind::Heal),
    };
    let attack = StrategyStep {
        action: ParsedAction {
            command: "攻击".to_owned(),
            ability: String::new(),
        },
        target: None,
        rule: None,
        rule_index: 0,
        key: "fallback:attack".to_owned(),
        basis: "兜底".to_owned(),
        text: "兜底:攻击".to_owned(),
        condition: String::new(),
        source: StepSource::Fallback,
        once: false,
        effect: None,
    };
    let mut steps = Vec::new();
    if role.contains("治疗") {
        steps.push(heal);
    }
    // Task 104: whether or not the role says healer, a party with no affordable healer drinks.
    if let Some(item) = emergency_item_step(snapshot, options) {
        steps.push(item);
    }
    steps.push(attack);
    steps
}

fn item_count(snapshot: &BattleSnapshot, wanted: &str) -> i64 {
    let Some(items) = &snapshot.items else {
        return 0;
    };
    let mut total = 0;
    for (name, &count) in items {
        if name == wanted || name.contains(wanted) || wanted.contains(name.as_str()) {
            total += count;
        }
    }
    total
}

/// A broken expression still has to be described for the record; fall back to `who:do`.
fn describe_rule_safe(rule: &StrategyRule) -> String {
    describe_rule(rule).unwrap_or_else(|_| format!("{}:{}", rule.who, rule.do_action))
}

fn describe_reaction_safe(reaction: &StrategyReaction) -> String {
    describe_reaction(reaction)
        .unwrap_or_else(|_| format!("{}:{}", reaction.rule.who, reaction.rule.do_action))
}

fn condition_text(expression: Option<&str>) -> String {
    let Some(expr) = expression else {
        return String::new();
    };
    if js_trim(expr).is_empty() {
        return String::new();
    }
    describe(expr).unwrap_or_else(|_| expr.to_owned())
}

/// Reads a table as strategy 2.0: a 2.0 object is parsed as is; an old `{角色: [规则...]}` table
/// is converted with [`from_legacy`]. With an actor, only that actor's old rules are kept, so a
/// character without rules falls back to attacking instead of following someone else's.
pub fn strategy_for(table: &Value, actor: Option<&str>) -> Result<Strategy, Vec<String>> {
    if let Some(obj) = table.as_object()
        && is_version_two(obj.get("version"))
    {
        return parse_strategy(table);
    }
    let Some(actor) = actor else {
        return from_legacy(table).map_err(|err| vec![err.message]);
    };
    let normalized = gambit::normalize(table);
    let Some(rules) = normalized.get(actor).filter(|list| !list.is_empty()) else {
        return Ok(Strategy::default());
    };
    let mut wrapped = Json::new();
    wrapped.insert(actor.to_owned(), Value::Array(rules.clone()));
    from_legacy(&Value::Object(wrapped)).map_err(|err| vec![err.message])
}

fn scan_used_calls(expression: &str, out: &mut BTreeSet<String>) {
    let mut pos = 0;
    while let Some(rel) = expression[pos..].find("used(") {
        let content_start = pos + rel + "used(".len();
        let Some(close_rel) = expression[content_start..].find(')') else {
            break;
        };
        if close_rel > 0 {
            let name = js_trim(&expression[content_start..content_start + close_rel]);
            if !name.is_empty() && name != "any_magic" {
                out.insert(name.to_owned());
            }
        }
        pos = content_start + close_rel + 1;
    }
}

fn scan_quoted_names(expression: &str, out: &mut BTreeSet<String>) {
    let mut pos = 0;
    while let Some(rel) = expression[pos..].find('"') {
        let content_start = pos + rel + 1;
        let Some(close_rel) = expression[content_start..].find('"') else {
            break;
        };
        if close_rel == 0 {
            // An empty `""` does not match `/"([^"]+)"/`; the second quote may start the next match.
            pos = content_start;
        } else {
            out.insert(expression[content_start..content_start + close_rel].to_owned());
            pos = content_start + close_rel + 1;
        }
    }
}

fn default_mentioned_skills() -> BTreeSet<String> {
    ["攻击", "防御", "换列", "道具", "普通攻击"]
        .into_iter()
        .map(str::to_owned)
        .collect()
}

/// Every ability name the strategy already mentions, for the unseen-enemy-skill trigger.
pub fn mentioned_skills(table: &Value) -> BTreeSet<String> {
    match strategy_for(table, None) {
        Ok(strategy) => mentioned_skills_of(&strategy),
        Err(_) => default_mentioned_skills(),
    }
}

/// Collects mentioned skills directly from an already-parsed [`Strategy`].
pub fn mentioned_skills_of(strategy: &Strategy) -> BTreeSet<String> {
    let mut out = default_mentioned_skills();
    let mut items: Vec<(&StrategyRule, Option<&str>)> = Vec::new();
    for reaction in &strategy.reactions {
        items.push((&reaction.rule, Some(reaction.on.as_str())));
    }
    for rule in &strategy.rules {
        items.push((rule, None));
    }
    for phase in &strategy.phases {
        for rule in &phase.rules {
            items.push((rule, None));
        }
    }
    for (rule, reaction_on) in items {
        if let Some(action) = parse_action(&rule.do_action)
            && !action.ability.is_empty()
            && !GENERIC_ACTIONS.contains(&action.ability.as_str())
        {
            out.insert(action.ability);
        }
        for expression in [rule.if_cond.as_deref(), rule.to.as_deref(), reaction_on]
            .into_iter()
            .flatten()
        {
            scan_used_calls(expression, &mut out);
            scan_quoted_names(expression, &mut out);
        }
    }
    out
}

/// Maps the battle record's bridge pushes to the strategy snapshot's events.
pub fn snapshot_events(events: &[RecordedBattleEvent]) -> Vec<BattleEvent> {
    events
        .iter()
        .map(|event| BattleEvent {
            at: Some(event.at),
            actor: event.actor.clone(),
            target: Some(event.target.clone()),
            ability: event.action.clone(),
            magic: Some(event.magic == Some(true)),
            countered: Some(event.counter),
        })
        .collect()
}

/// The living enemy index among the game's target cursor list, for `aim`.
pub fn enemy_index(snapshot: &BattleSnapshot, unit: &SnapshotUnit) -> Option<usize> {
    units_of(snapshot, Side::Enemy)
        .iter()
        .filter(|enemy| enemy.hp > 0)
        .position(|enemy| std::ptr::eq(enemy, unit) || enemy.name == unit.name)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::{
        EffectKind, InstinctOptions, RecordedBattleEvent, StepSource, StrategyGap, StrategyRuntime,
        cure_ailment_of, effect_of, enemy_index, fallback_steps, mentioned_skills,
        mentioned_skills_of, snapshot_events, strategy_for, target_name_of,
    };
    use crate::battle::rules::expr::Target;
    use crate::battle::rules::strategy::ParsedAction;
    use crate::battle::rules::types::{
        BattleEvent, BattleSnapshot, SnapshotUnit, Strategy, StrategyPhase, StrategyReaction,
        StrategyRoles, StrategyRule,
    };

    fn unit(name: &str, hp: i64, max_hp: i64) -> SnapshotUnit {
        SnapshotUnit {
            name: name.to_owned(),
            hp,
            max_hp: Some(max_hp),
            ..SnapshotUnit::default()
        }
    }

    fn base_snapshot() -> BattleSnapshot {
        BattleSnapshot {
            allies: vec![
                SnapshotUnit {
                    name: "角色甲".to_owned(),
                    hp: 40,
                    max_hp: Some(100),
                    mp: Some(10),
                    status: Some(vec![]),
                    ..SnapshotUnit::default()
                },
                SnapshotUnit {
                    name: "角色乙".to_owned(),
                    hp: 0,
                    max_hp: Some(80),
                    mp: Some(0),
                    status: Some(vec!["战斗不能".to_owned()]),
                    ..SnapshotUnit::default()
                },
                SnapshotUnit {
                    name: "角色丙".to_owned(),
                    hp: 80,
                    max_hp: Some(80),
                    mp: Some(5),
                    status: Some(vec!["毒".to_owned()]),
                    ..SnapshotUnit::default()
                },
            ],
            enemies: vec![
                SnapshotUnit {
                    name: "测试首领".to_owned(),
                    id: Some(9001),
                    hp: 200,
                    max_hp: Some(200),
                    boss: Some(true),
                    ..SnapshotUnit::default()
                },
                SnapshotUnit {
                    name: "测试小怪".to_owned(),
                    id: Some(9002),
                    hp: 50,
                    max_hp: Some(100),
                    ..SnapshotUnit::default()
                },
            ],
            actor: Some("角色甲".to_owned()),
            turn: Some(1),
            items: Some(BTreeMap::from([("不死鸟之尾".to_owned(), 2)])),
            ..BattleSnapshot::default()
        }
    }

    fn rule(who: &str, do_action: &str) -> StrategyRule {
        StrategyRule {
            who: who.to_owned(),
            do_action: do_action.to_owned(),
            ..StrategyRule::default()
        }
    }

    fn target_unit_name(target: Option<&Target>) -> &str {
        match target {
            Some(Target::Unit { unit, .. }) => unit.name.as_str(),
            _ => "",
        }
    }

    #[test]
    fn reactions_run_first_then_the_first_matching_phase_then_the_fallback() {
        let strategy = Strategy {
            version: 2,
            summary: None,
            roles: StrategyRoles::new(),
            reactions: vec![StrategyReaction {
                rule: StrategyRule {
                    who: "all".to_owned(),
                    do_action: "道具:不死鸟之尾".to_owned(),
                    to: Some("ally.first(not alive)".to_owned()),
                    ..StrategyRule::default()
                },
                on: "ally.count(not alive) > 0 and item(不死鸟之尾) > 0".to_owned(),
            }],
            phases: vec![StrategyPhase {
                name: "第一阶段".to_owned(),
                when: Some("true".to_owned()),
                note: None,
                rules: vec![rule("角色甲", "防御"), rule("all", "攻击")],
            }],
            rules: vec![],
        };
        let choice =
            StrategyRuntime::new().choices(&strategy, &base_snapshot(), InstinctOptions::default());
        let sources: Vec<StepSource> = choice.steps.iter().map(|step| step.source).collect();
        assert_eq!(
            sources,
            vec![
                StepSource::Reaction,
                StepSource::Phase,
                StepSource::Phase,
                StepSource::Fallback
            ]
        );
        assert_eq!(choice.steps[0].basis, "对策 1");
        assert_eq!(target_unit_name(choice.steps[0].target.as_ref()), "角色乙");
        assert_eq!(choice.steps[1].basis, "阶段「第一阶段」第 1 条");
        assert_eq!(choice.steps[1].action.command, "防御");
        assert!(choice.skipped.is_empty());
    }

    #[test]
    fn phases_are_tried_top_down_and_a_role_name_matches_the_current_actor() {
        let mut roles = StrategyRoles::new();
        roles.insert("角色甲", "治疗".to_owned());
        let strategy = Strategy {
            version: 2,
            summary: None,
            roles,
            reactions: vec![],
            phases: vec![
                StrategyPhase {
                    name: "首领还在".to_owned(),
                    when: Some("enemy(9001).alive".to_owned()),
                    note: None,
                    rules: vec![rule("治疗", "防御")],
                },
                StrategyPhase {
                    name: "收尾".to_owned(),
                    when: Some("true".to_owned()),
                    note: None,
                    rules: vec![rule("all", "攻击")],
                },
            ],
            rules: vec![],
        };
        let first =
            StrategyRuntime::new().choices(&strategy, &base_snapshot(), InstinctOptions::default());
        assert_eq!(first.steps[0].basis, "阶段「首领还在」第 1 条");
        assert_eq!(first.steps[0].action.command, "防御");

        let mut no_boss = base_snapshot();
        no_boss.enemies = vec![SnapshotUnit {
            name: "测试小怪".to_owned(),
            id: Some(9002),
            hp: 50,
            max_hp: Some(100),
            ..SnapshotUnit::default()
        }];
        let second =
            StrategyRuntime::new().choices(&strategy, &no_boss, InstinctOptions::default());
        assert_eq!(second.steps[0].basis, "阶段「收尾」第 1 条");
        assert_eq!(second.steps[0].action.command, "攻击");
    }

    #[test]
    fn a_revive_rule_never_lands_on_a_living_actor() {
        let strategy = Strategy {
            rules: vec![
                StrategyRule {
                    who: "all".to_owned(),
                    do_action: "道具:不死鸟之尾".to_owned(),
                    to: Some("self".to_owned()),
                    ..StrategyRule::default()
                },
                rule("all", "攻击"),
            ],
            ..Strategy::default()
        };
        let choice =
            StrategyRuntime::new().choices(&strategy, &base_snapshot(), InstinctOptions::default());
        assert_eq!(choice.steps[0].action.command, "道具");
        assert_eq!(choice.steps[0].effect, Some(EffectKind::Revive));
        assert_eq!(target_unit_name(choice.steps[0].target.as_ref()), "角色乙");
    }

    #[test]
    fn a_revive_with_nobody_fallen_is_skipped_and_the_next_rule_fights() {
        let strategy = Strategy {
            rules: vec![
                StrategyRule {
                    who: "all".to_owned(),
                    do_action: "道具:不死鸟之尾".to_owned(),
                    to: Some("ally.first(not alive)".to_owned()),
                    ..StrategyRule::default()
                },
                rule("all", "攻击"),
            ],
            ..Strategy::default()
        };
        let mut all_alive = base_snapshot();
        all_alive.allies = vec![SnapshotUnit {
            name: "角色甲".to_owned(),
            hp: 40,
            max_hp: Some(100),
            mp: Some(10),
            status: Some(vec![]),
            ..SnapshotUnit::default()
        }];
        let choice =
            StrategyRuntime::new().choices(&strategy, &all_alive, InstinctOptions::default());
        assert_eq!(choice.steps[0].action.command, "攻击");
        assert_eq!(choice.skipped[0].why, "没有倒下的人");
    }

    #[test]
    fn heal_and_cure_pick_the_lowest_hp_or_the_first_ailing_ally() {
        let heal = Strategy {
            rules: vec![rule("all", "白魔法:治疗")],
            ..Strategy::default()
        };
        let heal_choice =
            StrategyRuntime::new().choices(&heal, &base_snapshot(), InstinctOptions::default());
        assert_eq!(heal_choice.steps[0].effect, Some(EffectKind::Heal));
        assert_eq!(
            target_unit_name(heal_choice.steps[0].target.as_ref()),
            "角色甲"
        );

        let cure = Strategy {
            rules: vec![StrategyRule {
                who: "all".to_owned(),
                do_action: "道具:解毒药".to_owned(),
                to: Some("self".to_owned()),
                ..StrategyRule::default()
            }],
            ..Strategy::default()
        };
        let cure_choice =
            StrategyRuntime::new().choices(&cure, &base_snapshot(), InstinctOptions::default());
        assert_eq!(cure_choice.steps[0].effect, Some(EffectKind::Cure));
        assert_eq!(
            target_unit_name(cure_choice.steps[0].target.as_ref()),
            "角色丙"
        );
    }

    #[test]
    fn once_rules_are_done_for_the_battle_and_any_rules_once_per_round() {
        let once = Strategy {
            rules: vec![
                StrategyRule {
                    who: "all".to_owned(),
                    once: Some(true),
                    do_action: "防御".to_owned(),
                    ..StrategyRule::default()
                },
                rule("all", "攻击"),
            ],
            ..Strategy::default()
        };
        let snap = base_snapshot();
        let mut runtime = StrategyRuntime::new();
        let first = runtime.choices(&once, &snap, InstinctOptions::default());
        runtime.done(&first.steps[0], &snap, 0.0);
        let again = runtime.choices(&once, &snap, InstinctOptions::default());
        assert_eq!(again.steps[0].action.command, "攻击");
        assert_eq!(again.skipped[0].why, "这一战已经做过");

        let any = Strategy {
            rules: vec![rule("any", "防御"), rule("all", "攻击")],
            ..Strategy::default()
        };
        let mut any_runtime = StrategyRuntime::new();
        let any_first = any_runtime.choices(&any, &snap, InstinctOptions::default());
        any_runtime.done(&any_first.steps[0], &snap, 0.0);
        let mut other_actor = base_snapshot();
        other_actor.actor = Some("角色丙".to_owned());
        let any_again = any_runtime.choices(&any, &other_actor, InstinctOptions::default());
        assert_eq!(any_again.steps[0].action.command, "攻击");
        assert_eq!(any_again.skipped[0].why, "别人这一轮已经做了同一条");
    }

    #[test]
    fn a_queued_effect_blocks_the_same_effect_on_the_same_target_until_it_lands() {
        let strategy = Strategy {
            rules: vec![rule("all", "白魔法:治疗")],
            ..Strategy::default()
        };
        let snap = base_snapshot();
        let mut runtime = StrategyRuntime::new();
        let first = runtime.choices(&strategy, &snap, InstinctOptions::default());
        runtime.done(&first.steps[0], &snap, 1000.0);
        let blocked = runtime.choices(&strategy, &snap, InstinctOptions::default());
        assert_eq!(blocked.steps[0].source, StepSource::Fallback);
        assert_eq!(blocked.skipped[0].why, "同一个目标已经有人下了指令");

        let mut healed = base_snapshot();
        healed.allies[0].hp = 60;
        runtime.observe(&healed, 2000.0);
        let again = runtime.choices(&strategy, &healed, InstinctOptions::default());
        assert_eq!(again.steps[0].action.command, "白魔法");
    }

    #[test]
    fn the_same_fallen_ally_is_not_revived_twice_while_the_first_command_is_queued() {
        let strategy = Strategy {
            reactions: vec![StrategyReaction {
                rule: StrategyRule {
                    who: "all".to_owned(),
                    do_action: "道具:不死鸟之尾".to_owned(),
                    to: Some("ally.first(not alive)".to_owned()),
                    ..StrategyRule::default()
                },
                on: "ally.count(not alive) > 0 and item(不死鸟之尾) > 0".to_owned(),
            }],
            ..Strategy::default()
        };
        let snap = base_snapshot();
        let mut runtime = StrategyRuntime::new();
        let first = runtime.choices(&strategy, &snap, InstinctOptions::default());
        assert_eq!(first.steps[0].effect, Some(EffectKind::Revive));
        runtime.done(&first.steps[0], &snap, 1000.0);
        let again = runtime.choices(&strategy, &snap, InstinctOptions::default());
        assert_eq!(again.steps[0].source, StepSource::Fallback);
        assert_eq!(again.skipped[0].why, "同一个目标已经有人下了指令");
    }

    #[test]
    fn a_queued_effect_that_waits_too_long_is_forgotten() {
        let strategy = Strategy {
            rules: vec![rule("all", "白魔法:治疗")],
            ..Strategy::default()
        };
        let snap = base_snapshot();
        let mut runtime = StrategyRuntime::new();
        let first = runtime.choices(&strategy, &snap, InstinctOptions::default());
        runtime.done(&first.steps[0], &snap, 1000.0);
        runtime.observe(&snap, 40_000.0);
        let again = runtime.choices(&strategy, &snap, InstinctOptions::default());
        assert_eq!(again.steps[0].action.command, "白魔法");
    }

    #[test]
    fn two_missing_item_skips_become_a_gap_broken_conditions_are_recorded_once() {
        let mut runtime = StrategyRuntime::new();
        let strategy = Strategy {
            reactions: vec![StrategyReaction {
                rule: StrategyRule {
                    who: "all".to_owned(),
                    do_action: "道具:不死鸟之尾".to_owned(),
                    to: Some("ally.first(not alive)".to_owned()),
                    ..StrategyRule::default()
                },
                on: "true".to_owned(),
            }],
            ..Strategy::default()
        };
        let mut empty_bag = base_snapshot();
        empty_bag.items = Some(BTreeMap::new());
        let step = runtime
            .choices(&strategy, &empty_bag, InstinctOptions::default())
            .steps
            .remove(0);
        runtime.note_skip(&step, "背包里没有「不死鸟之尾」", &empty_bag);
        runtime.note_skip(&step, "背包里没有「不死鸟之尾」", &empty_bag);
        assert_eq!(
            runtime.gaps(),
            vec![StrategyGap {
                item: "不死鸟之尾".to_owned(),
                held: 0,
                basis: "对策 1".to_owned(),
                skips: 2,
                error: None,
            }]
        );

        let broken = Strategy {
            rules: vec![
                StrategyRule {
                    who: "all".to_owned(),
                    if_cond: Some("ally.lowest(hp_pct) < 30".to_owned()),
                    do_action: "防御".to_owned(),
                    ..StrategyRule::default()
                },
                rule("all", "攻击"),
            ],
            ..Strategy::default()
        };
        let mut bad = StrategyRuntime::new();
        let snap = base_snapshot();
        let choice = bad.choices(&broken, &snap, InstinctOptions::default());
        assert_eq!(choice.steps[0].action.command, "攻击");
        assert!(bad.gaps()[0].item.starts_with("规则 1出错:"));
        assert!(bad.gaps()[0].item.contains("不是数"));
        bad.choices(&broken, &snap, InstinctOptions::default());
        assert_eq!(bad.gaps().len(), 1);
    }

    #[test]
    fn a_broken_phase_condition_is_passed_over_and_recorded() {
        let mut runtime = StrategyRuntime::new();
        let strategy = Strategy {
            phases: vec![
                StrategyPhase {
                    name: "坏阶段".to_owned(),
                    when: Some("ally.lowest(hp_pct) < 30".to_owned()),
                    note: None,
                    rules: vec![rule("all", "防御")],
                },
                StrategyPhase {
                    name: "好阶段".to_owned(),
                    when: Some("true".to_owned()),
                    note: None,
                    rules: vec![rule("all", "攻击")],
                },
            ],
            ..Strategy::default()
        };
        let choice = runtime.choices(&strategy, &base_snapshot(), InstinctOptions::default());
        assert_eq!(choice.steps[0].basis, "阶段「好阶段」第 1 条");
        assert!(
            runtime.gaps()[0]
                .item
                .starts_with("阶段「坏阶段」的 when出错:")
        );
        assert!(runtime.gaps()[0].item.contains("不是数"));
    }

    #[test]
    fn a_broken_reaction_condition_does_not_block_the_next_rule() {
        let mut runtime = StrategyRuntime::new();
        let strategy = Strategy {
            reactions: vec![StrategyReaction {
                rule: rule("all", "防御"),
                on: "enemy.lowest(hp) < 30".to_owned(),
            }],
            rules: vec![rule("all", "攻击")],
            ..Strategy::default()
        };
        let choice = runtime.choices(&strategy, &base_snapshot(), InstinctOptions::default());
        assert_eq!(choice.steps[0].action.command, "攻击");
        assert!(runtime.gaps()[0].item.starts_with("对策 1出错:"));
        assert!(runtime.gaps()[0].item.contains("不是数"));
    }

    #[test]
    fn a_table_that_failed_the_static_check_says_why_once() {
        let mut runtime = StrategyRuntime::new();
        runtime.note_table_problem(&["策略里没有规则".to_owned()]);
        assert_eq!(
            runtime.gaps(),
            vec![StrategyGap {
                item: "策略表出错:策略里没有规则".to_owned(),
                held: 0,
                basis: "策略表".to_owned(),
                skips: 1,
                error: Some("策略里没有规则".to_owned()),
            }]
        );
    }

    #[test]
    fn a_running_countdown_flees_an_ordinary_fight_but_not_a_boss_or_not_escape() {
        let mut runtime = StrategyRuntime::new();
        let empty = Strategy::default();

        let mut ordinary = base_snapshot();
        ordinary.timer_active = Some(true);
        ordinary.boss = Some(false);
        let timer = runtime.choices(&empty, &ordinary, InstinctOptions::default());
        assert_eq!(timer.steps[0].source, StepSource::Instinct);
        assert_eq!(timer.steps[0].action.command, "逃跑");

        let mut boss_snap = base_snapshot();
        boss_snap.timer_active = Some(true);
        boss_snap.boss = Some(true);
        boss_snap.not_escape = Some(false);
        let boss = runtime.choices(&empty, &boss_snap, InstinctOptions::default());
        assert_ne!(boss.steps[0].source, StepSource::Instinct);

        let no_flee = runtime.choices(
            &empty,
            &ordinary,
            InstinctOptions {
                flee_on_timer: Some(false),
                ..InstinctOptions::default()
            },
        );
        assert_ne!(no_flee.steps[0].source, StepSource::Instinct);

        // 38: an unknown notEscape must not read as "can flee".
        let mut not_escape_snap = base_snapshot();
        not_escape_snap.timer_active = Some(true);
        not_escape_snap.boss = Some(false);
        not_escape_snap.not_escape = Some(true);
        let unknown = runtime.choices(&empty, &not_escape_snap, InstinctOptions::default());
        assert_ne!(unknown.steps[0].source, StepSource::Instinct);
    }

    #[test]
    fn with_no_affordable_healer_a_low_party_drinks_before_the_table_attacks() {
        let mut weak = base_snapshot();
        weak.allies = vec![
            SnapshotUnit {
                name: "角色甲".to_owned(),
                hp: 20,
                max_hp: Some(100),
                mp: Some(0),
                status: Some(vec![]),
                ..SnapshotUnit::default()
            },
            SnapshotUnit {
                name: "角色乙".to_owned(),
                hp: 0,
                max_hp: Some(80),
                mp: Some(0),
                status: Some(vec!["战斗不能".to_owned()]),
                ..SnapshotUnit::default()
            },
        ];
        weak.items = Some(BTreeMap::from([("高级恢复药".to_owned(), 2)]));
        let choice = StrategyRuntime::new().choices(
            &Strategy::default(),
            &weak,
            InstinctOptions {
                item_heal_hp_percent: Some(30),
                ..InstinctOptions::default()
            },
        );
        assert_eq!(choice.steps[0].source, StepSource::Instinct);
        assert_eq!(choice.steps[0].action.command, "道具");
        assert_eq!(target_unit_name(choice.steps[0].target.as_ref()), "角色甲");
    }

    #[test]
    fn strategy_for_reads_v2_converts_an_old_table_and_filters_by_actor()
    -> Result<(), Box<dyn std::error::Error>> {
        let v2 = json!({
            "version": 2,
            "roles": {},
            "reactions": [],
            "phases": [],
            "rules": [{ "who": "角色甲", "do": "攻击" }],
        });
        let read = strategy_for(&v2, None).map_err(|e| e.join("\n"))?;
        assert_eq!(read.rules[0].do_action, "攻击");

        let all = strategy_for(&json!({ "角色甲": [{ "do": "攻击" }] }), None)
            .map_err(|e| e.join("\n"))?;
        assert_eq!(all.rules.len(), 1);

        let only = strategy_for(
            &json!({ "角色甲": [{ "do": "攻击" }], "角色乙": [{ "do": "防御" }] }),
            Some("角色甲"),
        )
        .map_err(|e| e.join("\n"))?;
        assert_eq!(only.rules.len(), 1);
        assert_eq!(only.rules[0].who, "角色甲");

        let none = strategy_for(&json!({ "角色甲": [{ "do": "攻击" }] }), Some("角色乙"))
            .map_err(|e| e.join("\n"))?;
        assert!(none.rules.is_empty());

        let broken = strategy_for(&json!({}), None);
        assert!(broken.is_err());
        if let Err(errors) = broken {
            assert!(errors[0].contains("旧规则表是空的"));
        }
        Ok(())
    }

    #[test]
    fn mentioned_skills_collects_actions_and_names_quoted_inside_conditions()
    -> Result<(), Box<dyn std::error::Error>> {
        let strategy = Strategy {
            rules: vec![
                StrategyRule {
                    who: "all".to_owned(),
                    if_cond: Some(r#"enemy.count(name == "测试小怪") > 0"#.to_owned()),
                    do_action: "黑魔法:测试火球".to_owned(),
                    ..StrategyRule::default()
                },
                StrategyRule {
                    who: "all".to_owned(),
                    if_cond: Some("enemy(测试首领).used(测试冰结术)".to_owned()),
                    do_action: "攻击".to_owned(),
                    ..StrategyRule::default()
                },
            ],
            ..Strategy::default()
        };
        let skills = mentioned_skills_of(&strategy);
        assert!(skills.contains("测试火球"));
        assert!(skills.contains("测试小怪"));
        assert!(skills.contains("测试冰结术"));
        assert!(skills.contains("攻击"));

        let value = serde_json::to_value(&strategy)?;
        assert_eq!(mentioned_skills(&value), skills);
        Ok(())
    }

    #[test]
    fn snapshot_events_maps_recorded_events_to_the_expression_shape() {
        assert_eq!(
            snapshot_events(&[RecordedBattleEvent {
                at: 1.0,
                actor: "测试首领".to_owned(),
                target: "角色甲".to_owned(),
                action: "测试火球".to_owned(),
                magic: Some(true),
                counter: false,
            }]),
            vec![BattleEvent {
                at: Some(1.0),
                actor: "测试首领".to_owned(),
                target: Some("角色甲".to_owned()),
                ability: "测试火球".to_owned(),
                magic: Some(true),
                countered: Some(false),
            }]
        );
    }

    #[test]
    fn enemy_index_counts_living_enemies_only() {
        let snap = base_snapshot();
        let boss = &snap.enemies[0];
        let small = &snap.enemies[1];
        assert_eq!(enemy_index(&snap, small), Some(1));
        assert_eq!(enemy_index(&snap, boss), Some(0));
        let dead = SnapshotUnit {
            id: Some(9999),
            ..unit("已死小怪", 0, 100)
        };
        assert_eq!(enemy_index(&snap, &dead), None);
    }

    #[test]
    fn effect_of_and_cure_ailment_of_recognise_revives_cures_and_healing() {
        let act = |command: &str, ability: &str| ParsedAction {
            command: command.to_owned(),
            ability: ability.to_owned(),
        };
        assert_eq!(
            effect_of(&act("道具", "不死鸟之尾"), None, None),
            Some(EffectKind::Revive)
        );
        assert_eq!(
            effect_of(&act("白魔法", "复活"), None, None),
            Some(EffectKind::Revive)
        );
        assert_eq!(
            effect_of(&act("道具", "解毒药"), None, None),
            Some(EffectKind::Cure)
        );
        assert_eq!(
            effect_of(&act("道具", "恢复药"), None, None),
            Some(EffectKind::Heal)
        );
        assert_eq!(
            effect_of(&act("白魔法", "治疗"), None, None),
            Some(EffectKind::Heal)
        );
        assert_eq!(
            effect_of(&act("白魔法", "解毒"), None, None),
            Some(EffectKind::Cure)
        );
        assert_eq!(effect_of(&act("攻击", ""), None, None), None);
        assert_eq!(cure_ailment_of("解毒", None).as_deref(), Some("毒"));
        assert_eq!(cure_ailment_of("解毒药", None).as_deref(), Some("毒"));
        assert_eq!(cure_ailment_of("攻击", None), None);
    }

    #[test]
    fn fallback_steps_heals_first_only_for_a_healer_role() {
        let mut roles = StrategyRoles::new();
        roles.insert("角色甲", "治疗".to_owned());
        let healer = Strategy {
            roles,
            ..Strategy::default()
        };
        let snap = base_snapshot();
        let steps = fallback_steps(&healer, &snap, InstinctOptions::default());
        assert_eq!(steps[0].action.command, "白魔法");
        assert_eq!(
            steps.last().map(|s| s.action.command.as_str()),
            Some("攻击")
        );
        assert_eq!(target_name_of(&steps[0]), "角色甲");

        let plain = Strategy::default();
        assert_eq!(
            fallback_steps(&plain, &snap, InstinctOptions::default())[0]
                .action
                .command,
            "攻击"
        );
    }

    #[test]
    fn a_flee_rule_is_skipped_when_the_battle_cannot_be_fled() {
        let strategy = Strategy {
            rules: vec![rule("all", "逃跑"), rule("all", "攻击")],
            ..Strategy::default()
        };
        let mut boss_snap = base_snapshot();
        boss_snap.boss = Some(true);
        let choice =
            StrategyRuntime::new().choices(&strategy, &boss_snap, InstinctOptions::default());
        assert_eq!(choice.steps[0].action.command, "攻击");
        assert_eq!(choice.skipped[0].why, "这场逃不了");
    }

    #[test]
    fn edge_cases_match_ts_effect_lookup_mentions_and_pending_observation()
    -> Result<(), Box<dyn std::error::Error>> {
        // Unknown explicit itemId does not fall back to display name.
        let phoenix = ParsedAction {
            command: "道具".to_owned(),
            ability: "不死鸟之尾".to_owned(),
        };
        let bad_id_rule = StrategyRule {
            who: "all".to_owned(),
            do_action: "道具:不死鸟之尾".to_owned(),
            item_id: Some(99_999),
            ..StrategyRule::default()
        };
        assert_eq!(effect_of(&phoenix, Some(&bad_id_rule), None), None);

        // Plus-suffixed healing spell still resolves its effect.
        let cure_plus = ParsedAction {
            command: "白魔法".to_owned(),
            ability: "治疗+".to_owned(),
        };
        assert_eq!(effect_of(&cure_plus, None, None), Some(EffectKind::Heal));

        // Mentioned skills matches TS regex capture for used(skill, window) and quoted strings.
        let skills = mentioned_skills(&json!({
            "version": 2,
            "roles": {},
            "reactions": [
                {
                    "who": "all",
                    "on": r#"enemy(A).used(技能一, 10) and enemy.count(name == "测试") > 0"#,
                    "do": "黑魔法:火炎",
                }
            ],
            "phases": [],
            "rules": [],
        }));
        assert!(skills.contains("火炎"));
        assert!(skills.contains("技能一, 10"));
        assert!(skills.contains("测试"));

        // Direct scan of adjacent empty quotes matches TS /"([^"]+)"/gu.
        let adj_skills = mentioned_skills_of(&Strategy {
            rules: vec![StrategyRule {
                who: "all".to_owned(),
                if_cond: Some(r#"""相邻"""#.to_owned()),
                do_action: "攻击".to_owned(),
                ..StrategyRule::default()
            }],
            ..Strategy::default()
        });
        assert!(adj_skills.contains("相邻"));

        // Revive and cure pending orders clear once observed landed.
        let strategy = Strategy {
            rules: vec![rule("all", "道具:解毒药")],
            ..Strategy::default()
        };
        let snap = base_snapshot();
        let mut runtime = StrategyRuntime::new();
        let first = runtime.choices(&strategy, &snap, InstinctOptions::default());
        runtime.done(&first.steps[0], &snap, 500.0);
        let blocked = runtime.choices(&strategy, &snap, InstinctOptions::default());
        assert_eq!(blocked.skipped[0].why, "同一个目标已经有人下了指令");
        let mut cured = base_snapshot();
        cured.allies[2].status = Some(vec![]);
        runtime.observe(&cured, 600.0);
        let after = runtime.choices(&strategy, &cured, InstinctOptions::default());
        assert_eq!(after.skipped[0].why, "没有可下手的目标");

        // Broken `to` expression records a problem once instead of panicking.
        let broken_to = Strategy {
            rules: vec![
                StrategyRule {
                    who: "all".to_owned(),
                    do_action: "攻击".to_owned(),
                    to: Some("bad.target".to_owned()),
                    ..StrategyRule::default()
                },
                rule("all", "防御"),
            ],
            ..Strategy::default()
        };
        let mut rt = StrategyRuntime::new();
        let choice = rt.choices(&broken_to, &snap, InstinctOptions::default());
        assert_eq!(choice.steps[0].action.command, "防御");
        assert_eq!(rt.gaps().len(), 1);
        assert!(rt.gaps()[0].item.starts_with("规则 1出错:"));

        // StrategyGap JSON omits error when absent and preserves key order.
        let gap_json = serde_json::to_string(&StrategyGap {
            item: "不死鸟之尾".to_owned(),
            held: 0,
            basis: "对策 1".to_owned(),
            skips: 2,
            error: None,
        })?;
        assert_eq!(
            gap_json,
            r#"{"item":"不死鸟之尾","held":0,"basis":"对策 1","skips":2}"#
        );
        Ok(())
    }
}
