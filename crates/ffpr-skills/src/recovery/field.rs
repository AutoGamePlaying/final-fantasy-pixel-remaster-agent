//! Field recovery for the chapter executor (task 17): revive the fallen, heal HP with magic or
//! items, refill a healer's MP with Ether, spend an Elixir only as the emergency layer, use a
//! tent/cottage on a save circle, and cure ailments. This is the field part of the old
//! `Game.planHeal`; inns and restore points stay in `skills/recovery/points` and `inn`
//! (`docs/game-split.md` §2.2 `planHeal`, §4 `skills/recovery`, §5 task D).
//!
//! The result is a discriminated union. Each action carries the menu's display line as text and
//! the HP/MP/status/bag changes read back after it, so a caller can log evidence without parsing
//! Chinese. An unreadable party or bag is a different result from "nothing usable", and an
//! action whose effect cannot be seen is reported as unverified rather than as success
//! (`docs/migration-plan.md` §6 M5, `docs/game-split.md` §7 items 4 and 8).
//!
//! Dated field experience kept from the old `skills/battle.ts` `patchUp`:
//! - 10-27: Eye Drops sat unused while the party was blind; cures are not optional.
//! - 11-11: after the Siren fight two members were down and the bag had no healing item, and the
//!   old fallback did nothing. Missing means must be reported, not mistaken for success.
//! - 11-12: Ether refills a healer below 30% MP before the next healing pass; Elixir is used only
//!   while someone is under 35%, never on a healthy party.
//! - 11-12: a boss preparation heal uses the 95% line, not the chapter's 40% walking line (Bartz
//!   entered a boss at 49%); the caller passes that through `minimum_hp_percent`.
//!
//! Corresponds to TypeScript `src/skills/recovery/field.ts`.

use std::fmt;

use ffpr_io::replies::{PartyAbility, PartyMember};
use ffpr_io::types::GameIO;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::battle::rules::{
    FAMILIES, ItemEffect, OrderedMap, can_heal_member, default_catalog, default_cures,
    is_revive_action, statuses,
};
use crate::menu::{MenuContext, MenuError, cast, menu_context, use_item};

const DEFAULT_FULL_HP_PERCENT: i64 = 95;
const DEFAULT_MINIMUM_HP_PERCENT: i64 = 30;
const DEFAULT_MP_RESERVE_PERCENT: i64 = 0;
const DEFAULT_EMERGENCY_HP_PERCENT: i64 = 35;
const DEFAULT_ETHER_MP_PERCENT: i64 = 30;
const DEFAULT_TENT_MP_PERCENT: i64 = 30;
const DEFAULT_ATTEMPTS: usize = 4;
const DEFAULT_ELIXIR_USES: usize = 10;

/// Task 91: how much HP a healing spell is expected to restore per MP.
const HEAL_PER_MP: i64 = 12;

// The old `planHeal` used battle.ts's narrower list, not the rule engine's ["…", "药"]:
// the bare "药" also matches `圣灵药` (Elixir) and `解毒药` (Antidote), which are not ordinary
// healing items.
const HEAL_ITEMS: &[&str] = &["恢复药", "高级恢复药", "Potion", "Hi-Potion"];
const ETHER_ITEMS: &[&str] = &["以太药", "エーテル", "Ether"];
const ELIXIR_ITEMS: &[&str] = &["圣灵药", "エリクサー", "Elixir"];
const TENT_ITEMS: &[&str] = &["帐篷", "小屋", "Tent", "Cottage"];
const WHITE_MAGE: &str = "白魔法师";
const HEALER_JOBS: &[&str] = &["白魔法师", "红魔法师", "赤魔法师"];

/// Callback receiving one line of recovery progress or item-menu diagnostics.
pub type LogCallback<'a> = &'a mut (dyn FnMut(String) + Send);

/// Options controlling [`heal_party`].
#[derive(Default)]
pub struct HealPartyOptions<'a> {
    /// Every living member should reach this HP percentage (default 95, old `healFullPercent`).
    pub full_hp_percent: Option<i64>,
    /// The chapter's walking floor: below this the party still needs a point (default 30, old
    /// `planHeal` `belowPct`). A boss preparation passes 95 so items are spent up to that line.
    pub minimum_hp_percent: Option<i64>,
    /// Keep this share of a caster's max MP after a healing cast (default 0, as `planHeal`).
    pub mp_reserve_percent: Option<i64>,
    /// A healing item is spent only below this HP percentage (default `minimum_hp_percent`).
    pub item_hp_percent: Option<i64>,
    /// The emergency layer (Ether/Elixir) starts below this HP percentage (default 35).
    pub emergency_hp_percent: Option<i64>,
    /// Ether goes to a healer below this share of max MP (default 30).
    pub ether_mp_percent: Option<i64>,
    /// A tent is also used when someone's MP is below this share (default 30).
    pub tent_mp_percent: Option<i64>,
    /// Allow a tent/cottage. The caller passes true only while standing on a save point or rest
    /// circle; a tent cannot be used in the open (default false).
    pub allow_tent: Option<bool>,
    /// Casts/items per healing pass (default 4, the old `patchUp` argument).
    pub attempts: Option<i64>,
    /// Wait for the battle scene to end before reading the party (default true, old `healParty`).
    /// `patchUp` waits with its own transport timeout instead, so it passes false.
    pub wait_for_battle_end: Option<bool>,
    /// Receives each action's display line as it happens (default no-op).
    pub say: Option<LogCallback<'a>>,
    /// Passed to the item menu for its activity log (old `patchUp`'s `report`).
    pub report: Option<LogCallback<'a>>,
}

impl fmt::Debug for HealPartyOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HealPartyOptions")
            .field("full_hp_percent", &self.full_hp_percent)
            .field("minimum_hp_percent", &self.minimum_hp_percent)
            .field("mp_reserve_percent", &self.mp_reserve_percent)
            .field("item_hp_percent", &self.item_hp_percent)
            .field("emergency_hp_percent", &self.emergency_hp_percent)
            .field("ether_mp_percent", &self.ether_mp_percent)
            .field("tent_mp_percent", &self.tent_mp_percent)
            .field("allow_tent", &self.allow_tent)
            .field("attempts", &self.attempts)
            .field("wait_for_battle_end", &self.wait_for_battle_end)
            .field("say", &self.say.as_ref().map(|_| "<fn>"))
            .field("report", &self.report.as_ref().map(|_| "<fn>"))
            .finish()
    }
}

/// One learned ability on a [`MemberSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberAbility {
    pub name: Option<String>,
    pub mp: Option<i64>,
}

/// A member as read before or after recovery; HP is never null here, unreadable is a result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberSnapshot {
    pub name: String,
    pub hp: i64,
    pub max_hp: i64,
    pub mp: Option<i64>,
    pub max_mp: Option<i64>,
    pub job_name: Option<String>,
    pub statuses: Vec<String>,
    /// `None` when an older bridge did not send the list at all; `Some(vec![])` means nothing learned.
    pub abilities: Option<Vec<MemberAbility>>,
}

/// Party snapshot taken before or after recovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartySnapshot {
    pub members: Vec<MemberSnapshot>,
}

/// Observed state change recorded after one recovery action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum RecoveryEvidence {
    Hp {
        member: String,
        before: i64,
        after: i64,
    },
    Mp {
        member: String,
        before: Option<i64>,
        after: Option<i64>,
    },
    Status {
        member: String,
        before: Vec<String>,
        after: Vec<String>,
    },
    Bag {
        item: String,
        before: i64,
        after: i64,
    },
}

/// Why a field recovery action was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecoveryActionKind {
    Revive,
    Heal,
    Cure,
    Ether,
    Elixir,
    Tent,
}

/// Whether a field recovery action used an item or cast a spell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecoveryActionWay {
    Item,
    Spell,
}

/// One menu action attempted during [`heal_party`] together with its read-back evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryAction {
    pub purpose: RecoveryActionKind,
    pub way: RecoveryActionWay,
    /// The item or spell name the game's menu used.
    pub name: String,
    pub caster: Option<String>,
    pub target: String,
    /// The menu primitive's Chinese line, or its error; display only.
    pub detail: String,
    /// Changes observed by reading the party and bag again after the action.
    pub evidence: Vec<RecoveryEvidence>,
    /// False when the menu refused, or when the read-back showed none of the expected effect.
    pub verified: bool,
}

/// What the party still lacks when no action could be taken at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecoveryNeed {
    Revive,
    Heal,
    Cure,
    Tent,
}

/// Why field recovery ended as [`HealPartyResult::Incomplete`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum RecoveryBlocker {
    Unverified {
        actions: Vec<usize>,
    },
    Fallen {
        names: Vec<String>,
    },
    BelowFloor {
        names: Vec<String>,
        lowest_percent: i64,
        floor_percent: i64,
    },
    Ailment {
        names: Vec<String>,
        ailments: Vec<String>,
    },
}

/// Which read failed when [`heal_party`] returns [`HealPartyResult::Unreadable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReadStage {
    Party,
    Bag,
    After,
}

/// Why no recovery action was needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NotNeededReason {
    Full,
    AboveThreshold,
}

/// Discriminated result of [`heal_party`]. Field ordering matches the object literals in
/// `src/skills/recovery/field.ts` so serialized JSON preserves key order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum HealPartyResult {
    Healed {
        before: PartySnapshot,
        after: PartySnapshot,
        actions: Vec<RecoveryAction>,
        evidence: Vec<RecoveryEvidence>,
        /// True when every living member also reached `full_hp_percent`.
        fully_healed: bool,
        detail: String,
    },
    NotNeeded {
        before: PartySnapshot,
        after: PartySnapshot,
        actions: Vec<RecoveryAction>,
        evidence: Vec<RecoveryEvidence>,
        reason: NotNeededReason,
        fully_healed: bool,
        detail: String,
    },
    NoMeans {
        before: PartySnapshot,
        after: PartySnapshot,
        actions: Vec<RecoveryAction>,
        evidence: Vec<RecoveryEvidence>,
        missing: Vec<RecoveryNeed>,
        detail: String,
    },
    Incomplete {
        before: PartySnapshot,
        after: PartySnapshot,
        actions: Vec<RecoveryAction>,
        evidence: Vec<RecoveryEvidence>,
        blockers: Vec<RecoveryBlocker>,
        detail: String,
    },
    Unreadable {
        stage: ReadStage,
        before: Option<PartySnapshot>,
        after: Option<PartySnapshot>,
        actions: Vec<RecoveryAction>,
        evidence: Vec<RecoveryEvidence>,
        error: String,
        detail: String,
    },
}

impl HealPartyResult {
    /// Discriminant string matching TypeScript `result.kind`.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Healed { .. } => "healed",
            Self::NotNeeded { .. } => "not-needed",
            Self::NoMeans { .. } => "no-means",
            Self::Incomplete { .. } => "incomplete",
            Self::Unreadable { .. } => "unreadable",
        }
    }

    pub fn before(&self) -> Option<&PartySnapshot> {
        match self {
            Self::Healed { before, .. }
            | Self::NotNeeded { before, .. }
            | Self::NoMeans { before, .. }
            | Self::Incomplete { before, .. } => Some(before),
            Self::Unreadable { before, .. } => before.as_ref(),
        }
    }

    pub fn after(&self) -> Option<&PartySnapshot> {
        match self {
            Self::Healed { after, .. }
            | Self::NotNeeded { after, .. }
            | Self::NoMeans { after, .. }
            | Self::Incomplete { after, .. } => Some(after),
            Self::Unreadable { after, .. } => after.as_ref(),
        }
    }

    pub fn actions(&self) -> &[RecoveryAction] {
        match self {
            Self::Healed { actions, .. }
            | Self::NotNeeded { actions, .. }
            | Self::NoMeans { actions, .. }
            | Self::Incomplete { actions, .. }
            | Self::Unreadable { actions, .. } => actions,
        }
    }

    pub fn evidence(&self) -> &[RecoveryEvidence] {
        match self {
            Self::Healed { evidence, .. }
            | Self::NotNeeded { evidence, .. }
            | Self::NoMeans { evidence, .. }
            | Self::Incomplete { evidence, .. }
            | Self::Unreadable { evidence, .. } => evidence,
        }
    }

    pub fn detail(&self) -> &str {
        match self {
            Self::Healed { detail, .. }
            | Self::NotNeeded { detail, .. }
            | Self::NoMeans { detail, .. }
            | Self::Incomplete { detail, .. }
            | Self::Unreadable { detail, .. } => detail,
        }
    }
}

/// One healing spell learned by a party member, returned by [`heal_spells_of`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealSpell {
    pub spell: String,
    pub cost: i64,
}

/// One learned ability entry with an optional name and MP cost, shared by [`MemberAbility`] and
/// [`PartyAbility`].
pub trait AbilityEntry {
    fn ability_name(&self) -> Option<&str>;
    fn ability_mp(&self) -> Option<i64>;
}

impl AbilityEntry for MemberAbility {
    fn ability_name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    fn ability_mp(&self) -> Option<i64> {
        self.mp
    }
}

impl AbilityEntry for PartyAbility {
    fn ability_name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    fn ability_mp(&self) -> Option<i64> {
        self.mp
    }
}

/// Any member shape carrying an optional learned-ability list (`None` means unreadable).
pub trait HasAbilities {
    type Entry: AbilityEntry;
    fn abilities_slice(&self) -> Option<&[Self::Entry]>;
}

impl HasAbilities for MemberSnapshot {
    type Entry = MemberAbility;

    fn abilities_slice(&self) -> Option<&[MemberAbility]> {
        self.abilities.as_deref()
    }
}

impl HasAbilities for PartyMember {
    type Entry = PartyAbility;

    fn abilities_slice(&self) -> Option<&[PartyAbility]> {
        self.abilities.as_deref()
    }
}

impl<A: AbilityEntry> HasAbilities for Option<&[A]> {
    type Entry = A;

    fn abilities_slice(&self) -> Option<&[A]> {
        *self
    }
}

impl<A: AbilityEntry> HasAbilities for Option<Vec<A>> {
    type Entry = A;

    fn abilities_slice(&self) -> Option<&[A]> {
        self.as_deref()
    }
}

type Bag = OrderedMap<i64>;

struct Settings<'a> {
    full_hp_percent: i64,
    minimum_hp_percent: i64,
    mp_reserve_percent: i64,
    item_hp_percent: i64,
    emergency_hp_percent: i64,
    ether_mp_percent: i64,
    tent_mp_percent: i64,
    allow_tent: bool,
    attempts: usize,
    wait_for_battle_end: bool,
    say: Option<LogCallback<'a>>,
    report: Option<LogCallback<'a>>,
}

struct HealChoice {
    caster: String,
    spell: String,
}

struct NamedSpell {
    name: String,
    spell: String,
}

struct ActionRequest {
    purpose: RecoveryActionKind,
    way: RecoveryActionWay,
    name: String,
    caster: Option<String>,
    target: String,
    ailment: Option<String>,
}

struct ActionResult {
    action: RecoveryAction,
    party: PartySnapshot,
    bag: Bag,
}

struct ReadFailure {
    stage: ReadStage,
    message: String,
}

impl ReadFailure {
    fn new(stage: ReadStage, message: impl Into<String>) -> Self {
        Self {
            stage,
            message: message.into(),
        }
    }
}

enum ReadOrCancel {
    Read(ReadFailure),
    Cancel(MenuError),
}

struct RecoveryRun<'a, 'b> {
    context: MenuContext<'a>,
    settings: Settings<'b>,
    before: PartySnapshot,
    party: PartySnapshot,
    bag: Bag,
    actions: Vec<RecoveryAction>,
    evidence: Vec<RecoveryEvidence>,
    missing: Vec<RecoveryNeed>,
}

impl<'a, 'b> RecoveryRun<'a, 'b> {
    async fn apply(&mut self, request: ActionRequest) -> Result<bool, ReadOrCancel> {
        let result = perform_action(
            &self.context,
            &request,
            &self.party,
            &self.bag,
            self.settings.report.as_deref_mut(),
        )
        .await?;
        self.evidence.extend(result.action.evidence.iter().cloned());
        let detail = result.action.detail.clone();
        let verified = result.action.verified;
        self.actions.push(result.action);
        self.party = result.party;
        self.bag = result.bag;
        if let Some(say) = self.settings.say.as_deref_mut() {
            say(detail);
        }
        Ok(verified)
    }

    async fn execute_passes(&mut self) -> Result<(), ReadOrCancel> {
        let fallen_names: Vec<String> = fallen_members(&self.party)
            .into_iter()
            .map(|member| member.name.clone())
            .collect();
        for fallen_name in fallen_names {
            let mut revived = false;
            if let Some(item) = find_revive_item(&self.bag) {
                revived = self
                    .apply(ActionRequest {
                        purpose: RecoveryActionKind::Revive,
                        way: RecoveryActionWay::Item,
                        name: item,
                        caster: None,
                        target: fallen_name.clone(),
                        ailment: None,
                    })
                    .await?;
            }
            if !revived && let Some(caster) = find_revive_caster(&self.party) {
                revived = self
                    .apply(ActionRequest {
                        purpose: RecoveryActionKind::Revive,
                        way: RecoveryActionWay::Spell,
                        name: caster.spell,
                        caster: Some(caster.name),
                        target: fallen_name,
                        ailment: None,
                    })
                    .await?;
            }
            if !revived {
                push_unique(&mut self.missing, RecoveryNeed::Revive);
            }
        }

        for _ in 0..self.settings.attempts {
            let Some(patient) = lowest_living_below(&self.party, self.settings.full_hp_percent)
            else {
                break;
            };
            let target = patient.name.clone();
            let Some(choice) = choose_heal(&self.party, patient, &self.settings) else {
                break;
            };
            self.apply(ActionRequest {
                purpose: RecoveryActionKind::Heal,
                way: RecoveryActionWay::Spell,
                name: choice.spell,
                caster: Some(choice.caster),
                target,
                ailment: None,
            })
            .await?;
        }

        if self.settings.allow_tent && tent_needed(&self.party, &self.settings) {
            let tent = find_held(&self.bag, TENT_ITEMS);
            let patient = self.party.members.first().map(|member| member.name.clone());
            match (tent, patient) {
                (None, _) => push_unique(&mut self.missing, RecoveryNeed::Tent),
                (Some(tent_name), Some(target)) => {
                    self.apply(ActionRequest {
                        purpose: RecoveryActionKind::Tent,
                        way: RecoveryActionWay::Item,
                        name: tent_name,
                        caster: None,
                        target,
                        ailment: None,
                    })
                    .await?;
                }
                (Some(_), None) => {}
            }
        }

        for _ in 0..self.settings.attempts {
            let Some(patient) = lowest_living_below(&self.party, self.settings.item_hp_percent)
            else {
                break;
            };
            let target = patient.name.clone();
            let Some(item) = find_held(&self.bag, HEAL_ITEMS) else {
                push_unique(&mut self.missing, RecoveryNeed::Heal);
                break;
            };
            self.apply(ActionRequest {
                purpose: RecoveryActionKind::Heal,
                way: RecoveryActionWay::Item,
                name: item,
                caster: None,
                target,
                ailment: None,
            })
            .await?;
        }

        // 11-12: Ether refills a healer who cannot cast, then the normal healing pass runs again.
        // Only then Elixir is tried, and only while someone is still below the emergency line.
        if lowest_living_below(&self.party, self.settings.emergency_hp_percent).is_some() {
            let ether = find_held(&self.bag, ETHER_ITEMS);
            let healer =
                emergency_healer(&self.party, &self.settings).map(|member| member.name.clone());
            if let (Some(ether_name), Some(healer_name)) = (ether, healer) {
                self.apply(ActionRequest {
                    purpose: RecoveryActionKind::Ether,
                    way: RecoveryActionWay::Item,
                    name: ether_name,
                    caster: None,
                    target: healer_name,
                    ailment: None,
                })
                .await?;
                for _ in 0..self.settings.attempts {
                    let Some(patient) =
                        lowest_living_below(&self.party, self.settings.emergency_hp_percent)
                    else {
                        break;
                    };
                    let target = patient.name.clone();
                    let Some(choice) = choose_heal(&self.party, patient, &self.settings) else {
                        break;
                    };
                    self.apply(ActionRequest {
                        purpose: RecoveryActionKind::Heal,
                        way: RecoveryActionWay::Spell,
                        name: choice.spell,
                        caster: Some(choice.caster),
                        target,
                        ailment: None,
                    })
                    .await?;
                }
            }
            for _ in 0..DEFAULT_ELIXIR_USES {
                let Some(patient) =
                    lowest_living_below(&self.party, self.settings.emergency_hp_percent)
                else {
                    break;
                };
                let target = patient.name.clone();
                let Some(elixir) = find_held(&self.bag, ELIXIR_ITEMS) else {
                    break;
                };
                let verified = self
                    .apply(ActionRequest {
                        purpose: RecoveryActionKind::Elixir,
                        way: RecoveryActionWay::Item,
                        name: elixir,
                        caster: None,
                        target,
                        ailment: None,
                    })
                    .await?;
                if !verified {
                    break;
                }
            }
        }

        // 10-27: Eye Drops sat in the bag while the party was blind. White magic first, then the
        // item; a cure the party does not hold is reported, never silently skipped.
        for (ailment, (spell, item)) in default_cures().iter() {
            for _ in 0..self.settings.attempts {
                let Some(target) = self
                    .party
                    .members
                    .iter()
                    .find(|member| member.hp > 0 && has_ailment(member, ailment))
                    .map(|member| member.name.clone())
                else {
                    break;
                };
                let mut cured = false;
                if let Some(spell_name) = spell.as_deref()
                    && let Some(caster) = find_cure_caster(&self.party, spell_name)
                {
                    cured = self
                        .apply(ActionRequest {
                            purpose: RecoveryActionKind::Cure,
                            way: RecoveryActionWay::Spell,
                            name: caster.spell,
                            caster: Some(caster.name),
                            target: target.clone(),
                            ailment: Some(ailment.to_owned()),
                        })
                        .await?;
                }
                if !cured
                    && !item.is_empty()
                    && let Some(held) = find_held(&self.bag, &[item.as_str()])
                {
                    cured = self
                        .apply(ActionRequest {
                            purpose: RecoveryActionKind::Cure,
                            way: RecoveryActionWay::Item,
                            name: held,
                            caster: None,
                            target,
                            ailment: Some(ailment.to_owned()),
                        })
                        .await?;
                }
                if !cured {
                    push_unique(&mut self.missing, RecoveryNeed::Cure);
                    break;
                }
            }
        }

        Ok(())
    }
}

/// Bring the field party back to the configured line. The caller decides whether the result is
/// acceptable: `healed` means no one is down, no curable ailment remains, and the lowest living
/// member is at or above `minimum_hp_percent`; `no-means` means nothing usable was held; an
/// unreadable party/bag is `unreadable` and must not be treated as either.
pub async fn heal_party(
    io: &dyn GameIO,
    options: HealPartyOptions<'_>,
    cancel: &CancellationToken,
) -> Result<HealPartyResult, MenuError> {
    let settings = normalize_options(options);
    let context = menu_context(io, cancel);
    // Old patchUp waited for the battle scene to end before reading the party (task 91). patchUp
    // now does that wait with its own transport timeout and passes wait_for_battle_end: Some(false).
    if settings.wait_for_battle_end {
        context.wait(Some(30_000), None).await?;
    }
    let before = match read_party(&context).await {
        Ok(party) => party,
        Err(ReadOrCancel::Cancel(error)) => return Err(error),
        Err(ReadOrCancel::Read(failure)) => {
            return Ok(unreadable_result(
                ReadStage::Party,
                None,
                None,
                Vec::new(),
                Vec::new(),
                failure.message,
            ));
        }
    };
    if !needs_anything(&before, &settings) {
        let reason = reasons_for_no_need(&before);
        return Ok(not_needed_result(before.clone(), before, reason));
    }
    let bag = match read_bag(&context).await {
        Ok(bag) => bag,
        Err(ReadOrCancel::Cancel(error)) => return Err(error),
        Err(ReadOrCancel::Read(failure)) => {
            return Ok(unreadable_result(
                ReadStage::Bag,
                Some(before),
                None,
                Vec::new(),
                Vec::new(),
                failure.message,
            ));
        }
    };

    let mut run = RecoveryRun {
        context,
        settings,
        party: before.clone(),
        before,
        bag,
        actions: Vec::new(),
        evidence: Vec::new(),
        missing: Vec::new(),
    };

    if let Err(error) = run.execute_passes().await {
        return match error {
            ReadOrCancel::Cancel(cancel_error) => Err(cancel_error),
            ReadOrCancel::Read(failure) => Ok(unreadable_result(
                failure.stage,
                Some(run.before),
                None,
                run.actions,
                run.evidence,
                failure.message,
            )),
        };
    }

    Ok(finish_recovery(run))
}

fn finish_recovery(run: RecoveryRun<'_, '_>) -> HealPartyResult {
    let RecoveryRun {
        settings,
        before,
        party,
        actions,
        evidence,
        missing,
        ..
    } = run;

    let unverified: Vec<usize> = actions
        .iter()
        .enumerate()
        .filter_map(|(index, action)| (!action.verified).then_some(index + 1))
        .collect();
    let fallen = fallen_members(&party);
    let below_floor: Vec<&MemberSnapshot> = party
        .members
        .iter()
        .filter(|member| member.hp > 0 && hp_percent(member) < settings.minimum_hp_percent as f64)
        .collect();
    let ailing: Vec<&MemberSnapshot> = party
        .members
        .iter()
        .filter(|member| member.hp > 0 && !curable_ailments(member).is_empty())
        .collect();

    let mut blockers = Vec::new();
    if !unverified.is_empty() {
        blockers.push(RecoveryBlocker::Unverified {
            actions: unverified,
        });
    }
    if !fallen.is_empty() {
        blockers.push(RecoveryBlocker::Fallen {
            names: fallen.iter().map(|member| member.name.clone()).collect(),
        });
    }
    if !below_floor.is_empty() {
        let lowest = lowest_living(&party);
        blockers.push(RecoveryBlocker::BelowFloor {
            names: below_floor
                .iter()
                .map(|member| member.name.clone())
                .collect(),
            lowest_percent: lowest.map_or(0, |member| hp_percent(member).floor() as i64),
            floor_percent: settings.minimum_hp_percent,
        });
    }
    if !ailing.is_empty() {
        let mut ailments = Vec::new();
        for member in &ailing {
            for ailment in curable_ailments(member) {
                push_unique(&mut ailments, ailment);
            }
        }
        blockers.push(RecoveryBlocker::Ailment {
            names: ailing.iter().map(|member| member.name.clone()).collect(),
            ailments,
        });
    }

    if actions.is_empty() {
        let needs = current_needs(&party, &settings);
        if needs.is_empty() {
            let reason = reasons_for_no_need(&party);
            return not_needed_result(before, party, reason);
        }
        let mut all_missing = missing;
        for need in needs {
            push_unique(&mut all_missing, need);
        }
        let detail = format!(
            "{}；{}",
            missing_text(&all_missing),
            state_text(&party, &settings)
        );
        return HealPartyResult::NoMeans {
            before,
            after: party,
            actions,
            evidence,
            missing: all_missing,
            detail,
        };
    }
    if !blockers.is_empty() {
        let detail = format!("{}；{}", blocker_text(&blockers), action_text(&actions));
        return HealPartyResult::Incomplete {
            before,
            after: party,
            actions,
            evidence,
            blockers,
            detail,
        };
    }

    let fully_healed = party
        .members
        .iter()
        .all(|member| member.hp <= 0 || hp_percent(member) >= settings.full_hp_percent as f64);
    let detail = if fully_healed {
        format!("野外回复完成：{}", action_text(&actions))
    } else {
        format!(
            "野外手段用完，最低 {}，仍低于 {}%，但高于 {}% 底线",
            lowest_text(&party),
            settings.full_hp_percent,
            settings.minimum_hp_percent
        )
    };
    HealPartyResult::Healed {
        before,
        after: party,
        actions,
        evidence,
        fully_healed,
        detail,
    }
}

fn normalize_options(options: HealPartyOptions<'_>) -> Settings<'_> {
    let minimum_hp_percent = clamp_percent(options.minimum_hp_percent, DEFAULT_MINIMUM_HP_PERCENT);
    Settings {
        full_hp_percent: clamp_percent(options.full_hp_percent, DEFAULT_FULL_HP_PERCENT),
        minimum_hp_percent,
        mp_reserve_percent: clamp_reserve_percent(options.mp_reserve_percent),
        item_hp_percent: clamp_percent(options.item_hp_percent, minimum_hp_percent),
        emergency_hp_percent: clamp_percent(
            options.emergency_hp_percent,
            DEFAULT_EMERGENCY_HP_PERCENT,
        ),
        ether_mp_percent: clamp_percent(options.ether_mp_percent, DEFAULT_ETHER_MP_PERCENT),
        tent_mp_percent: clamp_percent(options.tent_mp_percent, DEFAULT_TENT_MP_PERCENT),
        allow_tent: options.allow_tent == Some(true),
        attempts: options
            .attempts
            .map_or(DEFAULT_ATTEMPTS, |value| value.max(1) as usize),
        wait_for_battle_end: options.wait_for_battle_end != Some(false),
        say: options.say,
        report: options.report,
    }
}

fn clamp_percent(value: Option<i64>, fallback: i64) -> i64 {
    match value {
        Some(percent) => percent.clamp(1, 100),
        None => fallback,
    }
}

fn clamp_reserve_percent(value: Option<i64>) -> i64 {
    match value {
        Some(percent) => percent.clamp(0, 100),
        None => DEFAULT_MP_RESERVE_PERCENT,
    }
}

async fn read_party(context: &MenuContext<'_>) -> Result<PartySnapshot, ReadOrCancel> {
    let sample = match context.sample().await {
        Ok(sample) => sample,
        Err(error) => {
            if context.cancel.is_cancelled() {
                return Err(ReadOrCancel::Cancel(error));
            }
            return Err(ReadOrCancel::Read(ReadFailure::new(
                ReadStage::Party,
                error.to_string(),
            )));
        }
    };
    party_from_sample(&sample.party).map_err(ReadOrCancel::Read)
}

fn party_from_sample(party: &[PartyMember]) -> Result<PartySnapshot, ReadFailure> {
    if party.is_empty() {
        return Err(ReadFailure::new(
            ReadStage::Party,
            "队伍是空的，读不到任何队员",
        ));
    }
    let mut members = Vec::with_capacity(party.len());
    for member in party {
        let trimmed = member.name.as_deref().map(str::trim).unwrap_or("");
        let name = if trimmed.is_empty() {
            "?".to_owned()
        } else {
            trimmed.to_owned()
        };
        let (Some(hp), Some(max_hp)) = (member.hp, member.max_hp) else {
            return Err(ReadFailure::new(
                ReadStage::Party,
                format!("读不到 {name} 的 HP"),
            ));
        };
        let abilities = member.abilities.as_ref().map(|list| {
            list.iter()
                .map(|ability| MemberAbility {
                    name: ability.name.clone(),
                    mp: ability.mp,
                })
                .collect()
        });
        members.push(MemberSnapshot {
            name,
            hp,
            max_hp,
            mp: member.mp,
            max_mp: member.max_mp,
            job_name: member.job_name.clone(),
            statuses: statuses(&json!({ "status": &member.status })),
            abilities,
        });
    }
    Ok(PartySnapshot { members })
}

async fn read_bag(context: &MenuContext<'_>) -> Result<Bag, ReadOrCancel> {
    let items = match context.items().await {
        Ok(items) => items,
        Err(error) => {
            if context.cancel.is_cancelled() {
                return Err(ReadOrCancel::Cancel(error));
            }
            return Err(ReadOrCancel::Read(ReadFailure::new(
                ReadStage::Bag,
                error.to_string(),
            )));
        }
    };
    let mut held = OrderedMap::new();
    for row in items.normal {
        let name = row.name.as_deref().map(str::trim).unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let next = held.get(name).copied().unwrap_or(0) + row.count.unwrap_or(0);
        held.insert(name.to_owned(), next);
    }
    Ok(held)
}

async fn perform_action<'r, 'f>(
    context: &MenuContext<'_>,
    request: &ActionRequest,
    before: &PartySnapshot,
    before_bag: &Bag,
    report: Option<&'r mut (dyn FnMut(String) + Send + 'f)>,
) -> Result<ActionResult, ReadOrCancel> {
    let menu_result = match request.way {
        RecoveryActionWay::Item => match report {
            Some(callback) => {
                let mut forward = |message: String| callback(message);
                use_item(
                    context.io,
                    &request.name,
                    &request.target,
                    Some(&mut forward),
                    context.cancel,
                )
                .await
            }
            None => {
                use_item(
                    context.io,
                    &request.name,
                    &request.target,
                    None,
                    context.cancel,
                )
                .await
            }
        },
        RecoveryActionWay::Spell => {
            cast(
                context.io,
                request.caster.as_deref().unwrap_or(""),
                &request.name,
                Some(request.target.as_str()),
                context.cancel,
            )
            .await
        }
    };
    let (detail, menu_error) = match menu_result {
        Ok(line) => (line, false),
        Err(error) => {
            if context.cancel.is_cancelled() {
                return Err(ReadOrCancel::Cancel(error));
            }
            (error.to_string(), true)
        }
    };

    let party = match read_party(context).await {
        Ok(party) => party,
        Err(ReadOrCancel::Cancel(error)) => return Err(ReadOrCancel::Cancel(error)),
        Err(ReadOrCancel::Read(failure)) => {
            return Err(ReadOrCancel::Read(ReadFailure::new(
                ReadStage::After,
                format!("操作后{}", failure.message),
            )));
        }
    };
    let bag = match read_bag(context).await {
        Ok(bag) => bag,
        Err(ReadOrCancel::Cancel(error)) => return Err(ReadOrCancel::Cancel(error)),
        Err(ReadOrCancel::Read(failure)) => {
            return Err(ReadOrCancel::Read(ReadFailure::new(
                ReadStage::After,
                format!("操作后{}", failure.message),
            )));
        }
    };

    let evidence = diff_evidence(before, &party, before_bag, &bag);
    let target = party
        .members
        .iter()
        .find(|member| member.name == request.target);
    let target_before = before
        .members
        .iter()
        .find(|member| member.name == request.target);
    let verified =
        !menu_error && verify_action(request, before, target_before, &party, target, &evidence);
    Ok(ActionResult {
        action: RecoveryAction {
            purpose: request.purpose,
            way: request.way,
            name: request.name.clone(),
            caster: request.caster.clone(),
            target: request.target.clone(),
            detail,
            evidence,
            verified,
        },
        party,
        bag,
    })
}

fn verify_action(
    request: &ActionRequest,
    before: &PartySnapshot,
    target_before: Option<&MemberSnapshot>,
    after: &PartySnapshot,
    target: Option<&MemberSnapshot>,
    evidence: &[RecoveryEvidence],
) -> bool {
    if evidence.is_empty() {
        return false;
    }
    if request.purpose == RecoveryActionKind::Tent {
        return after.members.iter().enumerate().any(|(index, member)| {
            before.members.get(index).is_some_and(|old| {
                member.hp > old.hp || member.mp.unwrap_or(0) > old.mp.unwrap_or(0)
            })
        });
    }
    let (Some(target), Some(target_before)) = (target, target_before) else {
        return false;
    };
    match request.purpose {
        RecoveryActionKind::Revive => target.hp > 0,
        RecoveryActionKind::Heal => target.hp > target_before.hp,
        RecoveryActionKind::Elixir => {
            target.hp > target_before.hp || target.mp.unwrap_or(0) > target_before.mp.unwrap_or(0)
        }
        RecoveryActionKind::Ether => target.mp.unwrap_or(0) > target_before.mp.unwrap_or(0),
        RecoveryActionKind::Cure => request
            .ailment
            .as_deref()
            .is_some_and(|ailment| !has_ailment(target, ailment)),
        RecoveryActionKind::Tent => false,
    }
}

fn diff_evidence(
    before: &PartySnapshot,
    after: &PartySnapshot,
    before_bag: &Bag,
    after_bag: &Bag,
) -> Vec<RecoveryEvidence> {
    let mut evidence = Vec::new();
    let count = before.members.len().min(after.members.len());
    for i in 0..count {
        let old = &before.members[i];
        let now = &after.members[i];
        if old.hp != now.hp {
            evidence.push(RecoveryEvidence::Hp {
                member: now.name.clone(),
                before: old.hp,
                after: now.hp,
            });
        }
        if old.mp != now.mp {
            evidence.push(RecoveryEvidence::Mp {
                member: now.name.clone(),
                before: old.mp,
                after: now.mp,
            });
        }
        if old.statuses != now.statuses {
            evidence.push(RecoveryEvidence::Status {
                member: now.name.clone(),
                before: old.statuses.clone(),
                after: now.statuses.clone(),
            });
        }
    }
    let mut bag_names: Vec<&str> = Vec::new();
    for name in before_bag.keys().chain(after_bag.keys()) {
        if !bag_names.contains(&name) {
            bag_names.push(name);
        }
    }
    for name in bag_names {
        let old = before_bag.get(name).copied().unwrap_or(0);
        let now = after_bag.get(name).copied().unwrap_or(0);
        if old != now {
            evidence.push(RecoveryEvidence::Bag {
                item: name.to_owned(),
                before: old,
                after: now,
            });
        }
    }
    evidence
}

fn fallen_members(party: &PartySnapshot) -> Vec<&MemberSnapshot> {
    party
        .members
        .iter()
        .filter(|member| member.hp <= 0)
        .collect()
}

fn lowest_living(party: &PartySnapshot) -> Option<&MemberSnapshot> {
    lowest_of(party.members.iter().filter(|member| member.hp > 0))
}

fn lowest_living_below(party: &PartySnapshot, percent: i64) -> Option<&MemberSnapshot> {
    lowest_of(
        party
            .members
            .iter()
            .filter(|member| member.hp > 0 && hp_percent(member) < percent as f64),
    )
}

fn lowest_of<'a>(
    mut members: impl Iterator<Item = &'a MemberSnapshot>,
) -> Option<&'a MemberSnapshot> {
    let mut weakest = members.next()?;
    for member in members {
        if hp_percent(member) < hp_percent(weakest) {
            weakest = member;
        }
    }
    Some(weakest)
}

fn hp_percent(member: &MemberSnapshot) -> f64 {
    if member.max_hp > 0 {
        (100.0 * member.hp as f64) / member.max_hp as f64
    } else {
        100.0
    }
}

fn has_ailment(member: &MemberSnapshot, ailment: &str) -> bool {
    member
        .statuses
        .iter()
        .any(|status| status.contains(ailment))
}

fn curable_ailments(member: &MemberSnapshot) -> Vec<String> {
    default_cures()
        .keys()
        .filter(|ailment| has_ailment(member, ailment))
        .map(str::to_owned)
        .collect()
}

fn needs_anything(party: &PartySnapshot, settings: &Settings<'_>) -> bool {
    !current_needs(party, settings).is_empty()
}

fn current_needs(party: &PartySnapshot, settings: &Settings<'_>) -> Vec<RecoveryNeed> {
    let mut needs = Vec::new();
    if !fallen_members(party).is_empty() {
        push_unique(&mut needs, RecoveryNeed::Revive);
    }
    if party
        .members
        .iter()
        .any(|member| member.hp > 0 && hp_percent(member) < settings.full_hp_percent as f64)
    {
        push_unique(&mut needs, RecoveryNeed::Heal);
    }
    if party
        .members
        .iter()
        .any(|member| member.hp > 0 && !curable_ailments(member).is_empty())
    {
        push_unique(&mut needs, RecoveryNeed::Cure);
    }
    if settings.allow_tent && tent_needed(party, settings) {
        push_unique(&mut needs, RecoveryNeed::Tent);
    }
    needs
}

fn tent_needed(party: &PartySnapshot, settings: &Settings<'_>) -> bool {
    let low_hp = party
        .members
        .iter()
        .any(|member| member.hp > 0 && hp_percent(member) < settings.full_hp_percent as f64);
    let low_mp = party.members.iter().any(|member| {
        member.max_mp.is_some_and(|max_mp| {
            max_mp > 0
                && (member.mp.unwrap_or(0) as f64)
                    < (max_mp as f64 * settings.tent_mp_percent as f64) / 100.0
        })
    });
    low_hp || low_mp
}

fn reasons_for_no_need(party: &PartySnapshot) -> NotNeededReason {
    if party
        .members
        .iter()
        .all(|member| member.hp >= member.max_hp)
    {
        NotNeededReason::Full
    } else {
        NotNeededReason::AboveThreshold
    }
}

fn member_can_heal(member: &MemberSnapshot) -> bool {
    serde_json::to_value(member).is_ok_and(|value| can_heal_member(&value, default_catalog()))
}

fn choose_heal(
    party: &PartySnapshot,
    patient: &MemberSnapshot,
    settings: &Settings<'_>,
) -> Option<HealChoice> {
    struct Candidate {
        caster: String,
        spell: String,
        cost: i64,
        heal: i64,
        mp: i64,
    }

    let gap = (patient.max_hp - patient.hp).max(0);
    let mut options = Vec::new();
    for member in &party.members {
        if member.hp <= 0 || !member_can_heal(member) {
            continue;
        }
        let mp = member.mp.unwrap_or(0);
        let max_mp = member.max_mp.unwrap_or(0);
        let reserve = (max_mp as f64 * settings.mp_reserve_percent as f64) / 100.0;
        for spell in heal_spells_of(member) {
            if ((mp - spell.cost) as f64) < reserve {
                continue;
            }
            options.push(Candidate {
                caster: member.name.clone(),
                spell: spell.spell,
                cost: spell.cost,
                heal: spell.cost * HEAL_PER_MP,
                mp,
            });
        }
    }
    if options.is_empty() {
        return None;
    }
    let covering: Vec<Candidate> = options
        .iter()
        .filter(|option| option.heal >= gap)
        .map(|option| Candidate {
            caster: option.caster.clone(),
            spell: option.spell.clone(),
            cost: option.cost,
            heal: option.heal,
            mp: option.mp,
        })
        .collect();
    let mut pool = if covering.is_empty() {
        options
    } else {
        covering
    };
    pool.sort_by(|left, right| {
        left.cost
            .cmp(&right.cost)
            .then_with(|| right.mp.cmp(&left.mp))
            .then_with(|| left.spell.cmp(&right.spell))
    });
    pool.into_iter().next().map(|best| HealChoice {
        caster: best.caster,
        spell: best.spell,
    })
}

fn find_revive_caster(party: &PartySnapshot) -> Option<NamedSpell> {
    let catalog = default_catalog();
    for member in &party.members {
        if member.hp <= 0 {
            continue;
        }
        let mp = member.mp.unwrap_or(0);
        for ability in member.abilities.as_deref().unwrap_or(&[]) {
            let spell = ability.name.as_deref().map(str::trim).unwrap_or("");
            if !is_revive_action(&format!("白魔法:{spell}"), None, catalog) {
                continue;
            }
            let cost = ability.mp.unwrap_or(8);
            if mp < cost {
                continue;
            }
            return Some(NamedSpell {
                name: member.name.clone(),
                spell: spell.to_owned(),
            });
        }
    }
    None
}

fn find_cure_caster(party: &PartySnapshot, spell: &str) -> Option<NamedSpell> {
    for member in &party.members {
        if member.hp <= 0 || member.job_name.as_deref() != Some(WHITE_MAGE) {
            continue;
        }
        let mp = member.mp.unwrap_or(0);
        // An unreadable list is not evidence that the spell was learned; use an item instead.
        let Some(abilities) = member.abilities.as_deref() else {
            continue;
        };
        let Some(ability) = abilities
            .iter()
            .find(|entry| entry.name.as_deref().map(str::trim) == Some(spell))
        else {
            continue;
        };
        let cost = ability.mp.unwrap_or(2);
        if mp < cost {
            continue;
        }
        return Some(NamedSpell {
            name: member.name.clone(),
            spell: spell.to_owned(),
        });
    }
    None
}

/// The healing spells a member can cast from the learned list. Exported (task 19) so callers
/// share this one implementation instead of keeping a second copy in the battle layer.
pub fn heal_spells_of<M: HasAbilities>(member: &M) -> Vec<HealSpell> {
    let family = FAMILIES
        .iter()
        .find_map(|&(key, spells)| (key == "治疗").then_some(spells))
        .unwrap_or(&["治疗"]);
    // A None list means the bridge could not read what the member knows. Guessing `治疗` (Cure)
    // from the job would cast at a menu that may not have it (the 0.7.4 fallback was removed in
    // task 38); the caller falls back to a healing item when this returns [].
    let Some(abilities) = member.abilities_slice() else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for ability in abilities {
        let name = ability.ability_name().map(str::trim).unwrap_or("");
        if !family.contains(&name) {
            continue;
        }
        found.push(HealSpell {
            spell: name.to_owned(),
            cost: ability
                .ability_mp()
                .unwrap_or_else(|| default_heal_cost(name)),
        });
    }
    found
}

fn emergency_healer<'a>(
    party: &'a PartySnapshot,
    settings: &Settings<'_>,
) -> Option<&'a MemberSnapshot> {
    let mut healers: Vec<&MemberSnapshot> = party
        .members
        .iter()
        .filter(|member| {
            member.hp > 0
                && HEALER_JOBS.contains(&member.job_name.as_deref().unwrap_or(""))
                && !heal_spells_of(*member).is_empty()
                && member.max_mp.is_some_and(|max_mp| {
                    max_mp > 0
                        && (member.mp.unwrap_or(0) as f64)
                            < (max_mp as f64 * settings.ether_mp_percent as f64) / 100.0
                })
        })
        .collect();
    healers.sort_by_key(|member| member.mp.unwrap_or(0));
    healers.into_iter().next()
}

fn default_heal_cost(name: &str) -> i64 {
    if name == "救疗" { 8 } else { 4 }
}

fn find_held(bag: &Bag, names: &[&str]) -> Option<String> {
    for &name in names {
        if let Some((item, _)) = bag
            .iter()
            .find(|&(item, &count)| count > 0 && holds(item, name))
        {
            return Some(item.to_owned());
        }
    }
    None
}

fn find_revive_item(bag: &Bag) -> Option<String> {
    let catalog = default_catalog();
    bag.iter()
        .find(|&(name, &count)| {
            count > 0
                && catalog
                    .item_by_name(name)
                    .is_some_and(|item| item.effects.contains(&ItemEffect::Revive))
        })
        .map(|(name, _)| name.to_owned())
}

fn holds(name: &str, item: &str) -> bool {
    name.contains(item) || item.contains(name)
}

fn push_unique<T: PartialEq>(list: &mut Vec<T>, item: T) {
    if !list.contains(&item) {
        list.push(item);
    }
}

fn missing_text(missing: &[RecoveryNeed]) -> String {
    let words: Vec<&str> = missing
        .iter()
        .map(|need| match need {
            RecoveryNeed::Revive => "复活",
            RecoveryNeed::Heal => "回复",
            RecoveryNeed::Cure => "解异常",
            RecoveryNeed::Tent => "帐篷",
        })
        .collect();
    format!("没有可用手段({})", words.join("、"))
}

fn state_text(party: &PartySnapshot, settings: &Settings<'_>) -> String {
    let lowest = lowest_living(party);
    let dead: Vec<&str> = fallen_members(party)
        .into_iter()
        .map(|member| member.name.as_str())
        .collect();
    let mut parts = Vec::new();
    if !dead.is_empty() {
        parts.push(format!("{} 人倒下({})", dead.len(), dead.join("、")));
    }
    match lowest {
        Some(member) => {
            parts.push(format!(
                "最低 {} {}/{}({}%)",
                member.name,
                member.hp,
                member.max_hp,
                hp_percent(member).floor() as i64
            ));
        }
        None => parts.push("队伍全员倒下".to_owned()),
    }
    parts.push(format!(
        "目标 {}%，底线 {}%",
        settings.full_hp_percent, settings.minimum_hp_percent
    ));
    parts.join("，")
}

fn lowest_text(party: &PartySnapshot) -> String {
    match lowest_living(party) {
        None => "没人站着".to_owned(),
        Some(lowest) => format!(
            "{} HP {}%({}/{})",
            lowest.name,
            hp_percent(lowest).floor() as i64,
            lowest.hp,
            lowest.max_hp
        ),
    }
}

fn blocker_text(blockers: &[RecoveryBlocker]) -> String {
    blockers
        .iter()
        .map(|blocker| match blocker {
            RecoveryBlocker::Unverified { actions } => {
                let indices: Vec<String> = actions.iter().map(ToString::to_string).collect();
                format!("第 {} 次操作看不到效果", indices.join("、"))
            }
            RecoveryBlocker::Fallen { names } => format!("{} 还倒着", names.join("、")),
            RecoveryBlocker::BelowFloor {
                names,
                lowest_percent,
                floor_percent,
            } => format!(
                "最低 {lowest_percent}%，低于 {floor_percent}% 底线({})",
                names.join("、")
            ),
            RecoveryBlocker::Ailment { names, ailments } => {
                format!("{} 还有异常({})", names.join("、"), ailments.join("、"))
            }
        })
        .collect::<Vec<_>>()
        .join("；")
}

fn action_text(actions: &[RecoveryAction]) -> String {
    actions
        .iter()
        .map(|action| action.detail.as_str())
        .collect::<Vec<_>>()
        .join("；")
}

fn not_needed_result(
    before: PartySnapshot,
    after: PartySnapshot,
    reason: NotNeededReason,
) -> HealPartyResult {
    let detail = match reason {
        NotNeededReason::Full => "队伍 HP 已经是满的".to_owned(),
        NotNeededReason::AboveThreshold => "队伍 HP 都在目标线以上，没有需要回复的".to_owned(),
    };
    HealPartyResult::NotNeeded {
        before,
        after,
        actions: Vec::new(),
        evidence: Vec::new(),
        reason,
        fully_healed: true,
        detail,
    }
}

fn unreadable_result(
    stage: ReadStage,
    before: Option<PartySnapshot>,
    after: Option<PartySnapshot>,
    actions: Vec<RecoveryAction>,
    evidence: Vec<RecoveryEvidence>,
    error: String,
) -> HealPartyResult {
    let where_text = match stage {
        ReadStage::Party => "队伍状态",
        ReadStage::Bag => "背包",
        ReadStage::After => "回复后的队伍",
    };
    let detail = format!("读不到{where_text}:{error}");
    HealPartyResult::Unreadable {
        stage,
        before,
        after,
        actions,
        evidence,
        error,
        detail,
    }
}

#[cfg(test)]
mod tests {
    use ffpr_io::replies::{PartyAbility, PartyMember};
    use tokio_util::sync::CancellationToken;

    use super::{
        HealPartyOptions, HealPartyResult, HealSpell, MemberAbility, MemberSnapshot,
        NotNeededReason, PartySnapshot, ReadStage, RecoveryAction, RecoveryActionKind,
        RecoveryActionWay, RecoveryBlocker, RecoveryEvidence, RecoveryNeed, heal_party,
        heal_spells_of,
    };
    use crate::testing::recovery::{
        FakeRecoveryAbility, FakeRecoveryEffect, FakeRecoveryItem, FakeRecoveryMember,
        FakeRecoveryOptions, FakeRecoveryTargetMode, FakeRecoveryWorld,
    };

    fn member(name: &str) -> FakeRecoveryMember {
        FakeRecoveryMember::new(name)
    }

    fn action_at(result: &HealPartyResult, index: usize) -> &RecoveryAction {
        result
            .actions()
            .get(index)
            .unwrap_or_else(|| panic!("没有第 {} 次操作", index + 1))
    }

    fn member_at(result: &HealPartyResult, index: usize) -> &MemberSnapshot {
        result
            .after()
            .and_then(|party| party.members.get(index))
            .unwrap_or_else(|| panic!("没有第 {} 名队员", index + 1))
    }

    #[tokio::test]
    async fn heal_party_revives_a_fallen_member_with_a_phoenix_down_and_records_the_hp_change() {
        let cancel = CancellationToken::new();
        let mut first = member("角色甲");
        first.hp = 0;
        let world = FakeRecoveryWorld::new(FakeRecoveryOptions {
            members: vec![first, member("角色乙")],
            items: vec![FakeRecoveryItem::new(
                "不死鸟之尾",
                1,
                FakeRecoveryEffect::Revive { amount: 100 },
            )],
            ..FakeRecoveryOptions::default()
        });

        let result = heal_party(&world, HealPartyOptions::default(), &cancel)
            .await
            .expect("heal_party");
        assert!(
            matches!(result, HealPartyResult::Healed { .. }),
            "期望 healed，实际 {}:{}",
            result.kind(),
            result.detail()
        );
        let purposes: Vec<RecoveryActionKind> = result
            .actions()
            .iter()
            .map(|action| action.purpose)
            .collect();
        assert_eq!(purposes, vec![RecoveryActionKind::Revive]);
        assert!(action_at(&result, 0).verified);
        assert_eq!(result.before().map(|p| p.members[0].hp), Some(0));
        assert_eq!(member_at(&result, 0).hp, 100);
        assert!(result.evidence().iter().any(|evidence| matches!(
            evidence,
            RecoveryEvidence::Hp {
                member,
                before: 0,
                after: 100
            } if member == "角色甲"
        )));
    }

    #[tokio::test]
    async fn heal_party_heals_with_white_magic_and_reports_the_casters_mp_drop() {
        let cancel = CancellationToken::new();
        let mut hurt = member("角色甲");
        hurt.hp = 40;
        let mut healer = member("角色乙");
        healer.mp = Some(20);
        healer.max_mp = Some(20);
        healer.job_name = Some("白魔法师".to_owned());
        healer.abilities = Some(vec![FakeRecoveryAbility {
            name: "治疗".to_owned(),
            mp: 4,
        }]);
        let world = FakeRecoveryWorld::new(FakeRecoveryOptions {
            members: vec![hurt, healer],
            items: vec![],
            ..FakeRecoveryOptions::default()
        });

        let result = heal_party(&world, HealPartyOptions::default(), &cancel)
            .await
            .expect("heal_party");
        assert!(
            matches!(result, HealPartyResult::Healed { .. }),
            "期望 healed，实际 {}:{}",
            result.kind(),
            result.detail()
        );
        assert!(!result.actions().is_empty());
        assert_eq!(action_at(&result, 0).purpose, RecoveryActionKind::Heal);
        assert_eq!(action_at(&result, 0).way, RecoveryActionWay::Spell);
        assert_eq!(action_at(&result, 0).caster.as_deref(), Some("角色乙"));
        assert_eq!(member_at(&result, 0).hp, 100);
        assert_eq!(member_at(&result, 1).mp, Some(12));
        assert!(result.evidence().iter().any(|evidence| matches!(
            evidence,
            RecoveryEvidence::Mp {
                member,
                after: Some(12),
                ..
            } if member == "角色乙"
        )));
    }

    #[tokio::test]
    async fn heal_party_cures_a_status_with_the_matching_item_after_hp_is_already_full() {
        let cancel = CancellationToken::new();
        let mut poisoned = member("角色甲");
        poisoned.status = vec!["毒".to_owned()];
        let world = FakeRecoveryWorld::new(FakeRecoveryOptions {
            members: vec![poisoned],
            items: vec![FakeRecoveryItem::new(
                "解毒药",
                1,
                FakeRecoveryEffect::Cure {
                    ailment: "毒".to_owned(),
                },
            )],
            ..FakeRecoveryOptions::default()
        });

        let result = heal_party(&world, HealPartyOptions::default(), &cancel)
            .await
            .expect("heal_party");
        assert!(
            matches!(result, HealPartyResult::Healed { .. }),
            "期望 healed，实际 {}:{}",
            result.kind(),
            result.detail()
        );
        let purposes: Vec<RecoveryActionKind> = result
            .actions()
            .iter()
            .map(|action| action.purpose)
            .collect();
        assert_eq!(purposes, vec![RecoveryActionKind::Cure]);
        assert!(member_at(&result, 0).statuses.is_empty());
        assert!(result.evidence().iter().any(|evidence| matches!(
            evidence,
            RecoveryEvidence::Status { member, before, .. }
                if member == "角色甲" && before.iter().any(|s| s == "毒")
        )));
    }

    #[tokio::test]
    async fn heal_party_uses_ether_on_a_short_mp_healer_and_then_heals() {
        let cancel = CancellationToken::new();
        let mut hurt = member("角色甲");
        hurt.hp = 20;
        let mut healer = member("角色乙");
        healer.mp = Some(5);
        healer.max_mp = Some(50);
        healer.job_name = Some("白魔法师".to_owned());
        healer.abilities = Some(vec![FakeRecoveryAbility {
            name: "治疗".to_owned(),
            mp: 10,
        }]);
        let world = FakeRecoveryWorld::new(FakeRecoveryOptions {
            members: vec![hurt, healer],
            items: vec![FakeRecoveryItem::new(
                "测试以太药",
                1,
                FakeRecoveryEffect::Ether { amount: 25 },
            )],
            ..FakeRecoveryOptions::default()
        });

        let result = heal_party(&world, HealPartyOptions::default(), &cancel)
            .await
            .expect("heal_party");
        let fully_healed = match &result {
            HealPartyResult::Healed { fully_healed, .. } => *fully_healed,
            other => panic!("期望 healed，实际 {}:{}", other.kind(), other.detail()),
        };
        let purposes: Vec<RecoveryActionKind> = result
            .actions()
            .iter()
            .map(|action| action.purpose)
            .collect();
        assert_eq!(
            purposes,
            vec![RecoveryActionKind::Ether, RecoveryActionKind::Heal]
        );
        assert_eq!(action_at(&result, 0).target, "角色乙");
        assert_eq!(member_at(&result, 1).mp, Some(20));
        assert_eq!(member_at(&result, 0).hp, 50);
        assert!(!fully_healed);
    }

    #[tokio::test]
    async fn heal_party_spends_elixir_only_while_someone_is_under_the_emergency_line() {
        let cancel = CancellationToken::new();
        let mut hurt = member("角色甲");
        hurt.hp = 10;
        let world = FakeRecoveryWorld::new(FakeRecoveryOptions {
            members: vec![hurt],
            items: vec![FakeRecoveryItem::new(
                "测试圣灵药",
                1,
                FakeRecoveryEffect::Elixir,
            )],
            ..FakeRecoveryOptions::default()
        });

        let result = heal_party(&world, HealPartyOptions::default(), &cancel)
            .await
            .expect("heal_party");
        let fully_healed = match &result {
            HealPartyResult::Healed { fully_healed, .. } => *fully_healed,
            other => panic!("期望 healed，实际 {}:{}", other.kind(), other.detail()),
        };
        let purposes: Vec<RecoveryActionKind> = result
            .actions()
            .iter()
            .map(|action| action.purpose)
            .collect();
        assert_eq!(purposes, vec![RecoveryActionKind::Elixir]);
        assert_eq!(member_at(&result, 0).hp, 100);
        assert!(fully_healed);
    }

    #[tokio::test]
    async fn heal_party_uses_a_tent_on_a_save_circle_when_the_caller_allows_it() {
        let cancel = CancellationToken::new();
        let mut first = member("角色甲");
        first.hp = 40;
        first.mp = Some(5);
        first.max_mp = Some(20);
        let mut second = member("角色乙");
        second.hp = 50;
        second.mp = Some(0);
        second.max_mp = Some(10);
        let mut tent = FakeRecoveryItem::new("测试帐篷", 1, FakeRecoveryEffect::Tent);
        tent.target_mode = FakeRecoveryTargetMode::All;
        let world = FakeRecoveryWorld::new(FakeRecoveryOptions {
            members: vec![first, second],
            items: vec![tent],
            ..FakeRecoveryOptions::default()
        });

        let result = heal_party(
            &world,
            HealPartyOptions {
                allow_tent: Some(true),
                ..HealPartyOptions::default()
            },
            &cancel,
        )
        .await
        .expect("heal_party");
        assert!(
            matches!(result, HealPartyResult::Healed { .. }),
            "期望 healed，实际 {}:{}",
            result.kind(),
            result.detail()
        );
        let purposes: Vec<RecoveryActionKind> = result
            .actions()
            .iter()
            .map(|action| action.purpose)
            .collect();
        assert_eq!(purposes, vec![RecoveryActionKind::Tent]);
        assert_eq!(member_at(&result, 0).hp, 100);
        assert_eq!(member_at(&result, 0).mp, Some(20));
        assert_eq!(member_at(&result, 1).mp, Some(10));
    }

    #[tokio::test]
    async fn heal_party_distinguishes_an_empty_bag_from_an_unreadable_one() {
        let cancel = CancellationToken::new();
        let mut hurt = member("角色甲");
        hurt.hp = 40;

        let empty = FakeRecoveryWorld::new(FakeRecoveryOptions {
            members: vec![hurt.clone()],
            items: vec![],
            ..FakeRecoveryOptions::default()
        });
        let none = heal_party(&empty, HealPartyOptions::default(), &cancel)
            .await
            .expect("empty bag");
        match &none {
            HealPartyResult::NoMeans {
                actions,
                missing,
                detail,
                ..
            } => {
                assert!(actions.is_empty());
                assert!(missing.contains(&RecoveryNeed::Heal));
                assert!(detail.contains("没有可用手段"));
            }
            other => panic!("期望 no-means，实际 {}:{}", other.kind(), other.detail()),
        }

        let broken = FakeRecoveryWorld::new(FakeRecoveryOptions {
            members: vec![hurt],
            items: vec![],
            unreadable_bag: true,
            ..FakeRecoveryOptions::default()
        });
        let unknown = heal_party(&broken, HealPartyOptions::default(), &cancel)
            .await
            .expect("unreadable bag");
        match &unknown {
            HealPartyResult::Unreadable {
                stage,
                before,
                after,
                ..
            } => {
                assert_eq!(*stage, ReadStage::Bag);
                assert!(before.is_some());
                assert!(after.is_none());
            }
            other => panic!("期望 unreadable，实际 {}:{}", other.kind(), other.detail()),
        }
    }

    #[tokio::test]
    async fn heal_party_reports_an_unreadable_party_instead_of_pretending_nothing_is_wrong() {
        let cancel = CancellationToken::new();
        let mut hurt = member("角色甲");
        hurt.hp = 40;
        let world = FakeRecoveryWorld::new(FakeRecoveryOptions {
            members: vec![hurt],
            items: vec![],
            unreadable_party: true,
            ..FakeRecoveryOptions::default()
        });

        let result = heal_party(&world, HealPartyOptions::default(), &cancel)
            .await
            .expect("unreadable party");
        match &result {
            HealPartyResult::Unreadable {
                stage,
                before,
                after,
                detail,
                ..
            } => {
                assert_eq!(*stage, ReadStage::Party);
                assert!(before.is_none());
                assert!(after.is_none());
                assert!(detail.contains("读不到队伍状态"));
            }
            other => panic!("期望 unreadable，实际 {}:{}", other.kind(), other.detail()),
        }
    }

    #[tokio::test]
    async fn heal_party_marks_an_item_used_without_any_visible_effect_as_unverified() {
        let cancel = CancellationToken::new();
        let mut hurt = member("角色甲");
        hurt.hp = 20;
        let world = FakeRecoveryWorld::new(FakeRecoveryOptions {
            members: vec![hurt],
            items: vec![FakeRecoveryItem::new("恢复药", 1, FakeRecoveryEffect::None)],
            ..FakeRecoveryOptions::default()
        });

        let result = heal_party(&world, HealPartyOptions::default(), &cancel)
            .await
            .expect("unverified");
        match &result {
            HealPartyResult::Incomplete {
                evidence, blockers, ..
            } => {
                assert_eq!(action_at(&result, 0).purpose, RecoveryActionKind::Heal);
                assert!(!action_at(&result, 0).verified);
                assert!(
                    evidence
                        .iter()
                        .any(|entry| matches!(entry, RecoveryEvidence::Bag { .. }))
                );
                assert!(
                    blockers
                        .iter()
                        .any(|blocker| matches!(blocker, RecoveryBlocker::Unverified { .. }))
                );
                assert_eq!(member_at(&result, 0).hp, 20);
            }
            other => panic!("期望 incomplete，实际 {}:{}", other.kind(), other.detail()),
        }
    }

    #[tokio::test]
    async fn heal_party_says_the_party_needs_nothing_when_hp_is_already_full() {
        let cancel = CancellationToken::new();
        let world = FakeRecoveryWorld::new(FakeRecoveryOptions {
            members: vec![member("角色甲")],
            items: vec![],
            ..FakeRecoveryOptions::default()
        });

        let result = heal_party(&world, HealPartyOptions::default(), &cancel)
            .await
            .expect("not needed");
        match &result {
            HealPartyResult::NotNeeded {
                reason,
                actions,
                fully_healed,
                ..
            } => {
                assert_eq!(*reason, NotNeededReason::Full);
                assert!(actions.is_empty());
                assert!(*fully_healed);
                assert!(world.keys().is_empty());
            }
            other => panic!("期望 not-needed，实际 {}:{}", other.kind(), other.detail()),
        }
    }

    #[tokio::test]
    async fn a_zero_spell_white_mage_never_guesses_a_heal_spell_and_uses_an_item() {
        let cancel = CancellationToken::new();
        assert_eq!(heal_spells_of(&None::<Vec<MemberAbility>>), Vec::new());
        assert_eq!(
            heal_spells_of(&Some(Vec::<MemberAbility>::new())),
            Vec::new()
        );

        for abilities in [None, Some(Vec::new())] {
            let mut mage = member("角色甲");
            mage.hp = 20;
            mage.mp = Some(20);
            mage.max_mp = Some(20);
            mage.job_name = Some("白魔法师".to_owned());
            mage.abilities = abilities;
            let world = FakeRecoveryWorld::new(FakeRecoveryOptions {
                members: vec![mage],
                items: vec![FakeRecoveryItem::new(
                    "恢复药",
                    1,
                    FakeRecoveryEffect::Heal { amount: 100 },
                )],
                ..FakeRecoveryOptions::default()
            });

            let result = heal_party(&world, HealPartyOptions::default(), &cancel)
                .await
                .expect("heal_party");
            assert!(
                matches!(result, HealPartyResult::Healed { .. }),
                "期望 healed，实际 {}:{}",
                result.kind(),
                result.detail()
            );
            assert_eq!(action_at(&result, 0).way, RecoveryActionWay::Item);
            assert_eq!(action_at(&result, 0).name, "恢复药");
            assert_eq!(member_at(&result, 0).hp, 100);
            assert_eq!(member_at(&result, 0).mp, Some(20));
        }
    }

    #[test]
    fn heal_spells_of_accepts_party_member_and_uses_default_costs() {
        let party_member = PartyMember {
            id: Some(1),
            name: Some("角色甲".to_owned()),
            job: Some(1),
            job_name: Some("骑士".to_owned()),
            lv: Some(1),
            hp: Some(100),
            max_hp: Some(100),
            mp: Some(20),
            max_mp: Some(20),
            status: vec![],
            abilities: Some(vec![
                PartyAbility {
                    name: Some(" 治疗 ".to_owned()),
                    r#type: Some(1),
                    mp: None,
                },
                PartyAbility {
                    name: Some("救疗".to_owned()),
                    r#type: Some(1),
                    mp: None,
                },
                PartyAbility {
                    name: Some("测试火球术".to_owned()),
                    r#type: Some(1),
                    mp: Some(5),
                },
            ]),
        };
        assert_eq!(
            heal_spells_of(&party_member),
            vec![
                HealSpell {
                    spell: "治疗".to_owned(),
                    cost: 4,
                },
                HealSpell {
                    spell: "救疗".to_owned(),
                    cost: 8,
                },
            ]
        );
    }

    #[test]
    fn serialized_json_preserves_ts_field_names_and_key_order() {
        let snap = PartySnapshot {
            members: vec![MemberSnapshot {
                name: "角色甲".to_owned(),
                hp: 100,
                max_hp: 100,
                mp: Some(10),
                max_mp: Some(20),
                job_name: None,
                statuses: vec![],
                abilities: None,
            }],
        };

        let not_needed = HealPartyResult::NotNeeded {
            before: snap.clone(),
            after: snap.clone(),
            actions: vec![],
            evidence: vec![],
            reason: NotNeededReason::AboveThreshold,
            fully_healed: true,
            detail: "队伍 HP 都在目标线以上，没有需要回复的".to_owned(),
        };
        let not_needed_val = serde_json::to_value(&not_needed).expect("serialize not-needed");
        let keys: Vec<&str> = not_needed_val
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            vec![
                "kind",
                "before",
                "after",
                "actions",
                "evidence",
                "reason",
                "fullyHealed",
                "detail"
            ]
        );
        assert_eq!(not_needed_val["kind"], "not-needed");
        assert_eq!(not_needed_val["reason"], "above-threshold");
        assert_eq!(
            not_needed_val["before"]["members"][0]["jobName"],
            serde_json::Value::Null
        );
        assert_eq!(
            not_needed_val["before"]["members"][0]["abilities"],
            serde_json::Value::Null
        );

        let unreadable = HealPartyResult::Unreadable {
            stage: ReadStage::Bag,
            before: Some(snap.clone()),
            after: None,
            actions: vec![],
            evidence: vec![],
            error: "测试:读不到背包".to_owned(),
            detail: "读不到背包:测试:读不到背包".to_owned(),
        };
        let unreadable_val = serde_json::to_value(&unreadable).expect("serialize unreadable");
        let unreadable_keys: Vec<&str> = unreadable_val
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            unreadable_keys,
            vec![
                "kind", "stage", "before", "after", "actions", "evidence", "error", "detail"
            ]
        );

        let incomplete = HealPartyResult::Incomplete {
            before: snap.clone(),
            after: snap,
            actions: vec![],
            evidence: vec![RecoveryEvidence::Bag {
                item: "恢复药".to_owned(),
                before: 2,
                after: 1,
            }],
            blockers: vec![RecoveryBlocker::BelowFloor {
                names: vec!["角色甲".to_owned()],
                lowest_percent: 20,
                floor_percent: 30,
            }],
            detail: "最低 20%，低于 30% 底线(角色甲)；".to_owned(),
        };
        let incomplete_val = serde_json::to_value(&incomplete).expect("serialize incomplete");
        let blocker_keys: Vec<&str> = incomplete_val["blockers"][0]
            .as_object()
            .expect("blocker object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            blocker_keys,
            vec!["kind", "names", "lowestPercent", "floorPercent"]
        );
        assert_eq!(incomplete_val["blockers"][0]["kind"], "below-floor");
    }

    #[tokio::test]
    async fn heal_party_propagates_cancellation_and_invokes_say_callback() {
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let mut hurt = member("角色甲");
        hurt.hp = 20;
        let world = FakeRecoveryWorld::new(FakeRecoveryOptions {
            members: vec![hurt.clone()],
            items: vec![FakeRecoveryItem::new(
                "恢复药",
                1,
                FakeRecoveryEffect::Heal { amount: 100 },
            )],
            ..FakeRecoveryOptions::default()
        });
        assert!(
            heal_party(
                &world,
                HealPartyOptions {
                    wait_for_battle_end: Some(false),
                    ..HealPartyOptions::default()
                },
                &cancelled
            )
            .await
            .is_err()
        );

        let active = CancellationToken::new();
        let mut lines = Vec::new();
        let mut say = |line: String| lines.push(line);
        let result = heal_party(
            &world,
            HealPartyOptions {
                wait_for_battle_end: Some(false),
                say: Some(&mut say),
                ..HealPartyOptions::default()
            },
            &active,
        )
        .await
        .expect("heal with say");
        assert!(matches!(result, HealPartyResult::Healed { .. }));
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("恢复药"));
    }

    #[tokio::test]
    async fn heal_party_reports_above_threshold_and_revives_or_cures_with_spells() {
        let cancel = CancellationToken::new();
        let mut slightly_hurt = member("角色甲");
        slightly_hurt.hp = 96;
        let above = FakeRecoveryWorld::new(FakeRecoveryOptions {
            members: vec![slightly_hurt],
            items: vec![],
            ..FakeRecoveryOptions::default()
        });
        let not_needed = heal_party(&above, HealPartyOptions::default(), &cancel)
            .await
            .expect("above threshold");
        match &not_needed {
            HealPartyResult::NotNeeded { reason, detail, .. } => {
                assert_eq!(*reason, NotNeededReason::AboveThreshold);
                assert_eq!(detail, "队伍 HP 都在目标线以上，没有需要回复的");
            }
            other => panic!("期望 not-needed，实际 {}:{}", other.kind(), other.detail()),
        }

        let mut fallen = member("角色甲");
        fallen.hp = 0;
        fallen.status = vec!["毒".to_owned()];
        let mut mage = member("角色乙");
        mage.mp = Some(30);
        mage.max_mp = Some(30);
        mage.job_name = Some("白魔法师".to_owned());
        mage.abilities = Some(vec![
            FakeRecoveryAbility {
                name: "复活".to_owned(),
                mp: 8,
            },
            FakeRecoveryAbility {
                name: "治疗".to_owned(),
                mp: 4,
            },
            FakeRecoveryAbility {
                name: "解毒".to_owned(),
                mp: 2,
            },
        ]);
        let world = FakeRecoveryWorld::new(FakeRecoveryOptions {
            members: vec![fallen, mage],
            items: vec![],
            ..FakeRecoveryOptions::default()
        });
        let result = heal_party(&world, HealPartyOptions::default(), &cancel)
            .await
            .expect("spell revive + heal + cure");
        assert!(
            matches!(result, HealPartyResult::Healed { .. }),
            "期望 healed，实际 {}:{}",
            result.kind(),
            result.detail()
        );
        let purposes: Vec<RecoveryActionKind> = result
            .actions()
            .iter()
            .map(|action| action.purpose)
            .collect();
        assert_eq!(purposes.first().copied(), Some(RecoveryActionKind::Revive));
        assert_eq!(purposes.last().copied(), Some(RecoveryActionKind::Cure));
        assert_eq!(member_at(&result, 0).hp, 100);
        assert!(member_at(&result, 0).statuses.is_empty());
    }

    #[tokio::test]
    async fn heal_party_picks_cura_for_large_hp_gap_and_respects_mp_reserve() {
        let cancel = CancellationToken::new();
        let mut hurt = member("角色甲");
        hurt.hp = 20;
        let mut healer = member("角色乙");
        healer.mp = Some(20);
        healer.max_mp = Some(20);
        healer.job_name = Some("白魔法师".to_owned());
        healer.abilities = Some(vec![
            FakeRecoveryAbility {
                name: "治疗".to_owned(),
                mp: 4,
            },
            FakeRecoveryAbility {
                name: "救疗".to_owned(),
                mp: 8,
            },
        ]);
        let world = FakeRecoveryWorld::new(FakeRecoveryOptions {
            members: vec![hurt, healer],
            items: vec![],
            ..FakeRecoveryOptions::default()
        });
        let result = heal_party(
            &world,
            HealPartyOptions {
                mp_reserve_percent: Some(50),
                attempts: Some(2),
                ..HealPartyOptions::default()
            },
            &cancel,
        )
        .await
        .expect("heal with reserve");
        match &result {
            HealPartyResult::Healed { fully_healed, .. } => {
                // Gap is 80 (> 4*12=48, <= 8*12=96): first cast picks 救疗 (cost 8, leaving 12 >= 10),
                // then MP is 12 and gap is 20 (<= 48): cannot cast 治疗 (12-4=8 < 10 reserve), stops.
                assert_eq!(result.actions().len(), 1);
                assert_eq!(action_at(&result, 0).name, "救疗");
                assert_eq!(member_at(&result, 0).hp, 80);
                assert_eq!(member_at(&result, 1).mp, Some(12));
                assert!(!fully_healed);
            }
            other => panic!("期望 healed，实际 {}:{}", other.kind(), other.detail()),
        }
    }

    #[tokio::test]
    async fn heal_party_reports_after_stage_unreadable_and_all_fallen_no_means() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use async_trait::async_trait;
        use ffpr_io::types::{Fields, GameIO, GameIoError, Reply};

        struct FailAfterUse {
            inner: FakeRecoveryWorld,
            sample_calls: AtomicUsize,
        }

        #[async_trait]
        impl GameIO for FailAfterUse {
            async fn send(
                &self,
                op: &str,
                fields: Option<Fields>,
                wait_ms: Option<u64>,
                cancellation: &CancellationToken,
            ) -> Result<Reply, GameIoError> {
                self.inner.send(op, fields, wait_ms, cancellation).await
            }

            async fn query(
                &self,
                query: &str,
                fields: Option<Fields>,
                cancellation: &CancellationToken,
            ) -> Result<Reply, GameIoError> {
                if query == "sample" {
                    let count = self.sample_calls.fetch_add(1, Ordering::Relaxed);
                    // 0 = heal_party before, 1 = use_item pre-check, 2 = use_item after-check,
                    // 3 = perform_action post-read
                    if count >= 3 {
                        return Err(GameIoError::new("测试:操作后断链"));
                    }
                }
                self.inner.query(query, fields, cancellation).await
            }

            async fn run_ps(
                &self,
                script: &str,
                cancellation: &CancellationToken,
            ) -> Result<String, GameIoError> {
                self.inner.run_ps(script, cancellation).await
            }

            async fn sleep(
                &self,
                ms: u64,
                cancellation: &CancellationToken,
            ) -> Result<(), GameIoError> {
                self.inner.sleep(ms, cancellation).await
            }

            fn now(&self) -> f64 {
                self.inner.now()
            }
        }

        let cancel = CancellationToken::new();
        let mut hurt = member("角色甲");
        hurt.hp = 20;
        let world = FailAfterUse {
            inner: FakeRecoveryWorld::new(FakeRecoveryOptions {
                members: vec![hurt],
                items: vec![FakeRecoveryItem::new(
                    "恢复药",
                    1,
                    FakeRecoveryEffect::Heal { amount: 50 },
                )],
                ..FakeRecoveryOptions::default()
            }),
            sample_calls: AtomicUsize::new(0),
        };
        let result = heal_party(&world, HealPartyOptions::default(), &cancel)
            .await
            .expect("after unreadable");
        match &result {
            HealPartyResult::Unreadable {
                stage,
                before,
                after,
                error,
                detail,
                ..
            } => {
                assert_eq!(*stage, ReadStage::After);
                assert!(before.is_some());
                assert!(after.is_none());
                assert_eq!(error, "操作后测试:操作后断链");
                assert_eq!(detail, "读不到回复后的队伍:操作后测试:操作后断链");
            }
            other => panic!("期望 unreadable，实际 {}:{}", other.kind(), other.detail()),
        }

        let mut dead = member("角色甲");
        dead.hp = 0;
        let wipe_world = FakeRecoveryWorld::new(FakeRecoveryOptions {
            members: vec![dead],
            items: vec![],
            ..FakeRecoveryOptions::default()
        });
        let no_means = heal_party(&wipe_world, HealPartyOptions::default(), &cancel)
            .await
            .expect("all fallen no-means");
        match &no_means {
            HealPartyResult::NoMeans {
                missing, detail, ..
            } => {
                assert_eq!(missing, &[RecoveryNeed::Revive]);
                assert_eq!(
                    detail,
                    "没有可用手段(复活)；1 人倒下(角色甲)，队伍全员倒下，目标 95%，底线 30%"
                );
            }
            other => panic!("期望 no-means，实际 {}:{}", other.kind(), other.detail()),
        }
    }
}
