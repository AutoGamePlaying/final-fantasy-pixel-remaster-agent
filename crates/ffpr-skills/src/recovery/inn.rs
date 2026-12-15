//! Inn sleeping (`docs/game-split.md` §2.2 `planRestAt`, §3.3 `sleepAtInn/restAtInn`, §4
//! `skills/recovery/inn` and §5 task I). The caller resolves the innkeeper from data and passes
//! its map, cell and entity id; this module only walks up to it, answers the lodging question,
//! and verifies the result from the party read before and after. An unreadable party is a
//! different answer from "still hurt", and a failed read never becomes a successful sleep.
//!
//! Dated field experience kept from the old `skills/grind.ts`:
//! - 11-12: the inn question is selected by cursor, not by matching Chinese question text; the
//!   first option is the yes answer for FF5, but the caller may pass another index or text.
//! - The old code also refused to report success when nobody was revived: an inn revives the
//!   fallen and must refill every living member's HP and MP.
//!
//! Corresponds to TypeScript `src/skills/recovery/inn.ts`.

use std::sync::{Arc, Mutex, PoisonError};

use ffpr_data::{Cell, GameData};
use ffpr_io::{GameClientError, GameIO, create_game_client};
use serde::{Deserialize, Deserializer, Serialize};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::interact::{
    InteractError, InteractOptions, InteractResult, InteractionKind, InteractionTarget,
    NavigateOverrides,
};
use crate::menu::MenuError;
use crate::move_::{BoxFuture, MoveSession, NavigateError, SayHook, StoryHook};
use crate::story::{AdvanceStoryOptions, ChoiceOption, StoryError, advance_story, choose_option};

/// Errors propagated by recovery entry points (failed interactions, navigation, or menus).
#[derive(Debug, Error)]
pub enum RecoveryError {
    #[error(transparent)]
    Interact(#[from] InteractError),
    #[error(transparent)]
    Navigate(#[from] NavigateError),
    #[error(transparent)]
    Menu(#[from] MenuError),
}

fn deserialize_optional_nullable<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// One member's vitals as read from `sample.party`; null fields stay unknown, never zero.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VitalRow {
    pub name: String,
    pub hp: Option<i64>,
    pub max_hp: Option<i64>,
    pub mp: Option<i64>,
    pub max_mp: Option<i64>,
    pub statuses: Vec<String>,
}

/// Party vitals snapshot used by inn and restore point checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartyVitals {
    pub members: Vec<VitalRow>,
}

/// The innkeeper the caller found in data; `cell` is the keeper's own cell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InnTarget {
    pub map_id: i64,
    pub cell: Cell,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub entity_id: Option<Option<i64>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub name: Option<Option<String>>,
    /// Which option is the yes answer: a zero-based index or the exact label (default 0, the
    /// first option). The plan may pass the game's own text; no question text is matched here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<ChoiceOption>,
}

impl InnTarget {
    /// Creates an inn target with only the required map id and cell set.
    pub fn new(map_id: i64, cell: Cell) -> Self {
        Self {
            map_id,
            cell,
            entity_id: None,
            name: None,
            choice: None,
        }
    }
}

/// Failure reason reported by [`sleep_at_inn`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SleepFailure {
    NotFound,
    Interact,
    NoChoice,
    Choice,
    Story,
    Battle,
    Shop,
    Gameover,
}

/// Which read failed when [`sleep_at_inn`] returns [`SleepAtInnResult::Unknown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SleepUnknownStage {
    PartyBefore,
    PartyAfter,
}

/// Result of [`sleep_at_inn`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SleepAtInnResult {
    Slept {
        target: InnTarget,
        before: PartyVitals,
        after: PartyVitals,
        /// How many fallen members the inn brought back.
        revived: i64,
        detail: String,
    },
    Incomplete {
        target: InnTarget,
        before: PartyVitals,
        after: PartyVitals,
        blockers: Vec<String>,
        detail: String,
    },
    Failed {
        target: InnTarget,
        before: Option<PartyVitals>,
        after: Option<PartyVitals>,
        reason: SleepFailure,
        detail: String,
    },
    Unknown {
        target: InnTarget,
        before: Option<PartyVitals>,
        after: Option<PartyVitals>,
        stage: SleepUnknownStage,
        error: String,
        detail: String,
    },
}

/// Future returned by the interaction seam.
pub type InteractFuture<'a> = BoxFuture<'a, Result<InteractResult, InteractError>>;

type InteractFn<'a> = Box<
    dyn for<'b> FnMut(
            &'a dyn GameIO,
            &'a CancellationToken,
            InteractionTarget,
            InteractOptions<'b>,
        ) -> InteractFuture<'a>
        + Send
        + 'a,
>;

/// Test/host seam for [`crate::interact::interact_at`].
#[derive(Clone)]
pub struct InteractHook<'a> {
    inner: Arc<Mutex<InteractFn<'a>>>,
}

impl<'a> InteractHook<'a> {
    pub fn new<F>(hook: F) -> Self
    where
        F: for<'b> FnMut(
                &'a dyn GameIO,
                &'a CancellationToken,
                InteractionTarget,
                InteractOptions<'b>,
            ) -> InteractFuture<'a>
            + Send
            + 'a,
    {
        Self {
            inner: Arc::new(Mutex::new(Box::new(hook))),
        }
    }

    pub async fn call(
        &self,
        io: &'a dyn GameIO,
        cancel: &'a CancellationToken,
        target: InteractionTarget,
        options: InteractOptions<'_>,
    ) -> Result<InteractResult, InteractError> {
        let future = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            (**guard)(io, cancel, target, options)
        };
        future.await
    }
}

/// Future returned by the choice-selection seam.
pub type ChooseFuture<'a> = BoxFuture<'a, Result<(), StoryError>>;

type ChooseFn<'a> = Box<
    dyn FnMut(&'a dyn GameIO, &'a CancellationToken, ChoiceOption) -> ChooseFuture<'a> + Send + 'a,
>;

/// Test/host seam for [`crate::story::choose_option`]; the confirmed choice result is ignored.
#[derive(Clone)]
pub struct ChooseHook<'a> {
    inner: Arc<Mutex<ChooseFn<'a>>>,
}

impl<'a> ChooseHook<'a> {
    pub fn new<F>(hook: F) -> Self
    where
        F: FnMut(&'a dyn GameIO, &'a CancellationToken, ChoiceOption) -> ChooseFuture<'a>
            + Send
            + 'a,
    {
        Self {
            inner: Arc::new(Mutex::new(Box::new(hook))),
        }
    }

    pub async fn call(
        &self,
        io: &'a dyn GameIO,
        cancel: &'a CancellationToken,
        option: ChoiceOption,
    ) -> Result<(), StoryError> {
        let future = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            (**guard)(io, cancel, option)
        };
        future.await
    }
}

/// Options for [`sleep_at_inn`].
pub struct SleepAtInnOptions<'a> {
    /// Static data the interaction's walk planner reads.
    pub data: &'a GameData,
    pub session: Option<&'a mut MoveSession>,
    pub move_: Option<NavigateOverrides<'a>>,
    /// Display-only progress lines.
    pub say: Option<SayHook<'a>>,
    /// How long one interaction/story slice may take (passed through).
    pub wait_ms: Option<u64>,
    /// Test/host seam for the interaction; defaults to `interact::interact_at`.
    pub interact: Option<InteractHook<'a>>,
    /// Test/host seam for the choice press; defaults to `story::choose_option`.
    pub choose: Option<ChooseHook<'a>>,
    /// Test/host seam for the remaining story pages; defaults to `story::advance_story`.
    pub advance: Option<StoryHook<'a>>,
}

impl<'a> SleepAtInnOptions<'a> {
    pub fn new(data: &'a GameData) -> Self {
        Self {
            data,
            session: None,
            move_: None,
            say: None,
            wait_ms: None,
            interact: None,
            choose: None,
            advance: None,
        }
    }
}

impl std::fmt::Debug for SleepAtInnOptions<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SleepAtInnOptions")
            .field("game", &self.data.game)
            .field("has_session", &self.session.is_some())
            .field("move", &self.move_)
            .field("say", &self.say.as_ref().map(|_| "<fn>"))
            .field("wait_ms", &self.wait_ms)
            .field("interact", &self.interact.as_ref().map(|_| "<fn>"))
            .field("choose", &self.choose.as_ref().map(|_| "<fn>"))
            .field("advance", &self.advance.as_ref().map(|_| "<fn>"))
            .finish()
    }
}

/// Read the party as the inn needs it; a failed query fails for the caller to classify.
pub async fn read_party_vitals(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<PartyVitals, GameClientError> {
    let sample = create_game_client(io, cancel).sample().await?;
    Ok(PartyVitals {
        members: sample.party.into_iter().map(vital_of).collect(),
    })
}

fn vital_of(member: ffpr_io::PartyMember) -> VitalRow {
    VitalRow {
        name: member.name.unwrap_or_else(|| "?".to_owned()),
        hp: member.hp,
        max_hp: member.max_hp,
        mp: member.mp,
        max_mp: member.max_mp,
        statuses: member.status,
    }
}

pub(crate) fn fallen_count(party: &PartyVitals) -> i64 {
    party
        .members
        .iter()
        .filter(|member| member.hp.unwrap_or(0) <= 0)
        .count() as i64
}

/// Every living member at full HP and MP; a member with no max is not counted as full.
pub(crate) fn is_fully_restored(party: &PartyVitals) -> bool {
    if party.members.is_empty() {
        return false;
    }
    party.members.iter().all(|member| {
        if member.hp.is_none() || member.max_hp.is_none() {
            return false;
        }
        if member.hp.unwrap_or(0) <= 0 || member.hp.unwrap_or(0) < member.max_hp.unwrap_or(0) {
            return false;
        }
        if let Some(max_mp) = member.max_mp
            && max_mp > 0
            && (member.mp.is_none() || member.mp.unwrap_or(0) < max_mp)
        {
            return false;
        }
        true
    })
}

pub(crate) fn unmet_members(party: &PartyVitals) -> Vec<String> {
    party
        .members
        .iter()
        .filter(|member| {
            if member.hp.is_none() || member.max_hp.is_none() {
                return true;
            }
            if member.hp.unwrap_or(0) <= 0 || member.hp.unwrap_or(0) < member.max_hp.unwrap_or(0) {
                return true;
            }
            match member.max_mp {
                Some(max_mp) if max_mp > 0 => {
                    member.mp.is_none() || member.mp.unwrap_or(0) < max_mp
                }
                _ => false,
            }
        })
        .map(|member| {
            let hp = member
                .hp
                .map_or_else(|| "?".to_owned(), |value| value.to_string());
            let max_hp = member
                .max_hp
                .map_or_else(|| "?".to_owned(), |value| value.to_string());
            format!("{} {hp}/{max_hp} HP", member.name)
        })
        .collect()
}

fn target_of(target: &InnTarget) -> InteractionTarget {
    InteractionTarget {
        kind: InteractionKind::Npc,
        map_id: target.map_id,
        cell: target.cell,
        entity_id: target.entity_id,
        flag_id: None,
        name: target.name.clone(),
        content: None,
        accept_action_direction: None,
    }
}

pub(crate) fn handoff_reason_text(reason: crate::interact::InteractHandoffReason) -> &'static str {
    use crate::interact::InteractHandoffReason;
    match reason {
        InteractHandoffReason::Choice => "choice",
        InteractHandoffReason::Shop => "shop",
        InteractHandoffReason::Battle => "battle",
        InteractHandoffReason::Menu => "menu",
        InteractHandoffReason::Naming => "naming",
        InteractHandoffReason::Gameover => "gameover",
        InteractHandoffReason::Title => "title",
    }
}

/// Stand beside the innkeeper, answer the lodging question and prove the inn worked. The caller
/// must already be on the inn's map; travelling here and back is `skills/grind`'s job.
pub async fn sleep_at_inn<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    target: InnTarget,
    options: SleepAtInnOptions<'a>,
) -> Result<SleepAtInnResult, RecoveryError> {
    let mut options = options;
    let say = options.say.clone();

    let before = match read_party_vitals(io, cancel).await {
        Ok(before) => before,
        Err(error) => {
            let error = error.to_string();
            return Ok(SleepAtInnResult::Unknown {
                target,
                before: None,
                after: None,
                stage: SleepUnknownStage::PartyBefore,
                detail: format!("住宿前读不到队伍:{error}"),
                error,
            });
        }
    };

    let interact_options = InteractOptions {
        data: options.data,
        approach: None,
        session: options.session.take(),
        move_: options.move_.take(),
        story: None,
        fight: None,
        max_stands: None,
        say: options.say.clone(),
    };
    let acted = match options.interact.as_ref() {
        Some(hook) => {
            hook.call(io, cancel, target_of(&target), interact_options)
                .await?
        }
        None => {
            crate::interact::interact_at(io, cancel, target_of(&target), interact_options).await?
        }
    };
    match acted {
        InteractResult::Failed(failed) => {
            return Ok(SleepAtInnResult::Failed {
                target,
                before: Some(before),
                after: None,
                reason: SleepFailure::Interact,
                detail: format!("和旅店店主说话失败:{}", failed.detail),
            });
        }
        InteractResult::Handoff(handoff) => {
            if handoff.reason != crate::interact::InteractHandoffReason::Choice {
                let reason = match handoff.reason {
                    crate::interact::InteractHandoffReason::Battle => SleepFailure::Battle,
                    crate::interact::InteractHandoffReason::Shop => SleepFailure::Shop,
                    crate::interact::InteractHandoffReason::Gameover => SleepFailure::Gameover,
                    _ => SleepFailure::NoChoice,
                };
                return Ok(SleepAtInnResult::Failed {
                    target,
                    before: Some(before),
                    after: None,
                    reason,
                    detail: format!(
                        "旅店没有问要不要住宿(场面:{})",
                        handoff_reason_text(handoff.reason)
                    ),
                });
            }
            let option = target.choice.clone().unwrap_or(ChoiceOption::Index(0));
            let chosen = match options.choose.as_ref() {
                Some(hook) => hook.call(io, cancel, option.clone()).await,
                None => choose_option(io, option, cancel).await.map(|_| ()),
            };
            if let Err(error) = chosen {
                return Ok(SleepAtInnResult::Failed {
                    target,
                    before: Some(before),
                    after: None,
                    reason: SleepFailure::Choice,
                    detail: format!("没选成住宿:{error}"),
                });
            }
            let outcome = match options.advance.as_ref() {
                Some(hook) => hook.call().await.map_err(|error| error.to_string()),
                None => advance_story(io, AdvanceStoryOptions::default(), cancel)
                    .await
                    .map_err(|error| error.to_string()),
            };
            match outcome {
                Ok(outcome) => {
                    if outcome.stop() != "free" {
                        return Ok(SleepAtInnResult::Failed {
                            target,
                            before: Some(before),
                            after: None,
                            reason: SleepFailure::Story,
                            detail: format!("住宿对话没有结束(停在 {})", outcome.stop()),
                        });
                    }
                }
                Err(error) => {
                    return Ok(SleepAtInnResult::Failed {
                        target,
                        before: Some(before),
                        after: None,
                        reason: SleepFailure::Story,
                        detail: format!("住宿对话翻页失败:{error}"),
                    });
                }
            }
        }
        InteractResult::Done(_) | InteractResult::AlreadyDone(_) => {}
        other => {
            return Ok(SleepAtInnResult::Failed {
                target,
                before: Some(before),
                after: None,
                reason: SleepFailure::Interact,
                detail: format!("旅店交互没有成功:{}", other.detail()),
            });
        }
    }

    // The sleep screen is an animation before the healed party is readable. A wait that fails
    // must not be mistaken for a completed sleep; the party read below still decides.
    let wait_ms = options.wait_ms.unwrap_or(30_000);
    if let Err(error) = create_game_client(io, cancel)
        .wait(Some(wait_ms), Some(wait_ms + 10_000))
        .await
        && let Some(hook) = say.as_ref()
    {
        hook.call(&format!("  住宿后等待动画失败:{error}"));
    }

    let after = match read_party_vitals(io, cancel).await {
        Ok(after) => after,
        Err(error) => {
            let error = error.to_string();
            return Ok(SleepAtInnResult::Unknown {
                target,
                before: Some(before),
                after: None,
                stage: SleepUnknownStage::PartyAfter,
                detail: format!("住宿后读不到队伍:{error}"),
                error,
            });
        }
    };

    let revived = 0_i64.max(fallen_count(&before) - fallen_count(&after));
    if !is_fully_restored(&after) {
        let blockers = unmet_members(&after);
        let detail = format!(
            "住了一晚但没有回满:{}",
            if blockers.is_empty() {
                "队伍仍是空的".to_owned()
            } else {
                blockers.join("、")
            }
        );
        return Ok(SleepAtInnResult::Incomplete {
            target,
            before,
            after,
            blockers,
            detail,
        });
    }
    let text = format!(
        "在旅店住了一晚,HP/MP 回满{}",
        if revived > 0 {
            format!(",倒下 {revived} 人复活")
        } else {
            String::new()
        }
    );
    if let Some(hook) = say.as_ref() {
        hook.call(&format!("  {text}"));
    }
    Ok(SleepAtInnResult::Slept {
        target,
        before,
        after,
        revived,
        detail: text,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tokio_util::sync::CancellationToken;

    use super::{
        ChooseHook, InnTarget, InteractHook, SleepAtInnOptions, SleepAtInnResult, SleepFailure,
        sleep_at_inn,
    };
    use crate::interact::types::{
        InteractFailed, InteractFailedReason, InteractHandoff, InteractHandoffReason,
        InteractResult, InteractionKind, InteractionTarget,
    };
    use crate::move_::StoryHook;
    use crate::story::{ChoiceKind, ChoiceScene, FreeScene, StoryChoice, StoryOutcome, StoryScene};
    use crate::testing::point_world::{
        FakePointMember, FakePointOptions, FakePointWorld, grind_game_data,
    };

    fn inn() -> InnTarget {
        InnTarget {
            map_id: 5,
            cell: [4, 2],
            entity_id: Some(Some(88)),
            name: Some(Some("测试旅店店主".to_owned())),
            choice: None,
        }
    }

    fn free_scene() -> StoryOutcome {
        StoryOutcome::Free {
            pages: 1,
            notes: Vec::new(),
            scene: FreeScene {
                state: Some("Player".to_owned()),
                map: 5,
                cell: Some([4, 1]),
            },
        }
    }

    fn handoff() -> InteractResult {
        InteractResult::Handoff(InteractHandoff {
            reason: InteractHandoffReason::Choice,
            scene: StoryScene::Choice(ChoiceScene {
                state: Some("Event".to_owned()),
                map: Some(5),
                choice: StoryChoice {
                    kind: ChoiceKind::Select,
                    options: vec!["是".to_owned(), "否".to_owned()],
                    default_index: Some(0),
                    question: None,
                },
            }),
            target: InteractionTarget {
                entity_id: Some(Some(88)),
                ..InteractionTarget::new(InteractionKind::Npc, 5, [4, 2])
            },
            effects: Vec::new(),
            pages: 1,
            attempts: 1,
            detail: "店主问要不要住宿".to_owned(),
        })
    }

    fn member(name: &str, hp: i64, max_hp: i64, mp: i64, max_mp: i64) -> FakePointMember {
        FakePointMember::with_vitals(name, hp, max_hp, mp, max_mp)
    }

    #[tokio::test]
    async fn sleep_at_inn_revives_the_fallen_and_verifies_full_hp_mp() {
        let game = Arc::new(FakePointWorld::new(FakePointOptions {
            party: Some(vec![
                member("角色甲", 0, 100, 10, 20),
                member("角色乙", 30, 80, 2, 10),
            ]),
            ..FakePointOptions::default()
        }));
        let game_choose = game.clone();
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let mut options = SleepAtInnOptions::new(&data);
        options.interact = Some(InteractHook::new(|_io, _cancel, _target, _options| {
            Box::pin(async { Ok(handoff()) })
        }));
        options.choose = Some(ChooseHook::new(move |_io, _cancel, _option| {
            game_choose.set_party(vec![
                member("角色甲", 100, 100, 20, 20),
                member("角色乙", 80, 80, 10, 10),
            ]);
            Box::pin(async { Ok(()) })
        }));
        options.advance = Some(StoryHook::new(|| {
            let outcome = free_scene();
            Box::pin(async move { Ok(outcome) })
        }));
        let result = sleep_at_inn(game.as_ref(), &cancel, inn(), options)
            .await
            .expect("sleep_at_inn");

        match result {
            SleepAtInnResult::Slept { revived, after, .. } => {
                assert_eq!(revived, 1);
                assert_eq!(after.members[0].hp, Some(100));
            }
            other => panic!("unexpected result: {other:?}"),
        }
    }

    #[tokio::test]
    async fn sleep_at_inn_reports_an_incomplete_stay_when_the_party_is_not_refilled() {
        let game = Arc::new(FakePointWorld::new(FakePointOptions {
            party: Some(vec![member("角色甲", 30, 100, 2, 20)]),
            ..FakePointOptions::default()
        }));
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let mut options = SleepAtInnOptions::new(&data);
        options.interact = Some(InteractHook::new(|_io, _cancel, _target, _options| {
            Box::pin(async { Ok(handoff()) })
        }));
        options.choose = Some(ChooseHook::new(|_io, _cancel, _option| {
            Box::pin(async { Ok(()) })
        }));
        options.advance = Some(StoryHook::new(|| {
            let outcome = free_scene();
            Box::pin(async move { Ok(outcome) })
        }));
        let result = sleep_at_inn(game.as_ref(), &cancel, inn(), options)
            .await
            .expect("sleep_at_inn");

        match result {
            SleepAtInnResult::Incomplete { blockers, .. } => {
                assert!(!blockers.is_empty());
            }
            other => panic!("unexpected result: {other:?}"),
        }
    }

    #[tokio::test]
    async fn sleep_at_inn_reports_a_failed_interaction_instead_of_pretending_to_sleep() {
        let game = Arc::new(FakePointWorld::new(FakePointOptions::default()));
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let mut options = SleepAtInnOptions::new(&data);
        options.interact = Some(InteractHook::new(|_io, _cancel, _target, _options| {
            Box::pin(async {
                Ok(InteractResult::Failed(InteractFailed {
                    target: InteractionTarget::new(InteractionKind::Npc, 5, [4, 2]),
                    reason: InteractFailedReason::Unreachable,
                    detail: "找不到店主".to_owned(),
                    walk_failures: Vec::new(),
                }))
            })
        }));
        let result = sleep_at_inn(game.as_ref(), &cancel, inn(), options)
            .await
            .expect("sleep_at_inn");

        match result {
            SleepAtInnResult::Failed { reason, .. } => {
                assert_eq!(reason, SleepFailure::Interact);
            }
            other => panic!("unexpected result: {other:?}"),
        }
    }
}
