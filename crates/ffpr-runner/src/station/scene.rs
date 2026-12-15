//! Scene stabilization for stations (`docs/game-split.md` §3.5 `settleScene`, §4 `runner/scene`,
//! §5 task J and §7 item 4). A scene that is not free is finished first: story pages are
//! advanced, a battle on screen is fought with the plan's table, and a leftover menu is closed.
//! Game over and a title screen are handed back; a visible choice is returned without answering.
//!
//! Corresponds to TypeScript `src/runner/station/scene.ts`.

use ffpr_data::Cell;
use ffpr_data::shared::format_js_number;
use ffpr_skills::battle::rules::Strategy;
use ffpr_skills::menu::leave_menu;
use ffpr_skills::move_::{FightHook, NavigateError, NavigateOptions, NavigateResult, navigate};
use ffpr_skills::story::{
    AdvanceStoryOptions, StoryChoice, StoryOutcome, StoryScene, advance_story,
};
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use tokio_util::sync::CancellationToken;

use super::battle::{BattleRunKind, FightCurrentOptions, battle_step, fight_current};
use super::observe::{Observation, observe};
use super::types::{StationContext, StationError, StationHandlingNeed, StationPolicy};

const MAX_SETTLE_STEPS: i64 = 8;
/// A map change or scene load normally ends within seconds; longer means something is wrong.
const LOADING_WAIT_MS: u64 = 30_000;
const LOADING_POLL_MS: u64 = 500;
/// 11-24 live: a step trigger (map 1 (156,139) -> map 578 sc_e_0480) can keep reporting `Player`
/// for a beat after walking onto the cell. Poll briefly before declaring the step done so the
/// cutscene stays on the station that triggered it.
const STEP_EVENT_GRACE_MS: u64 = 1_500;
const STEP_EVENT_POLL_MS: u64 = 250;

/// Poll until the scene is no longer loading; false when it is still loading at the deadline.
async fn wait_while_loading(
    context: &StationContext<'_>,
    cancel: &CancellationToken,
) -> Result<bool, StationError> {
    let deadline = context.io.now() + LOADING_WAIT_MS as f64;
    while context.io.now() < deadline {
        context
            .io
            .sleep(LOADING_POLL_MS, cancel)
            .await
            .map_err(StationError::from)?;
        let observation = observe(context.io, cancel).await?;
        if observation.scene.kind() != "loading" {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SettleFailureReason {
    StoryFailed,
    BattleFailed,
    MenuFailed,
    ReadFailed,
}

impl SettleFailureReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StoryFailed => "story-failed",
            Self::BattleFailed => "battle-failed",
            Self::MenuFailed => "menu-failed",
            Self::ReadFailed => "read-failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SettleActionKind {
    Dialog,
    Naming,
    Battle,
    Menu,
    Loading,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettleAction {
    pub kind: SettleActionKind,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SettleOutcome {
    Free {
        observation: Observation,
        actions: Vec<SettleAction>,
    },
    Choice {
        observation: Observation,
        choice: StoryChoice,
        actions: Vec<SettleAction>,
    },
    Failed {
        reason: SettleFailureReason,
        detail: String,
        retryable: bool,
        observation: Option<Observation>,
        actions: Vec<SettleAction>,
    },
    NeedsHandling {
        need: StationHandlingNeed,
        detail: String,
        observation: Observation,
        actions: Vec<SettleAction>,
    },
}

impl SettleOutcome {
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Free { .. } => "free",
            Self::Choice { .. } => "choice",
            Self::Failed { .. } => "failed",
            Self::NeedsHandling { .. } => "needs-handling",
        }
    }

    pub fn actions(&self) -> &[SettleAction] {
        match self {
            Self::Free { actions, .. }
            | Self::Choice { actions, .. }
            | Self::Failed { actions, .. }
            | Self::NeedsHandling { actions, .. } => actions,
        }
    }
}

impl Serialize for SettleOutcome {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Free {
                observation,
                actions,
            } => {
                let mut map = serializer.serialize_map(Some(3))?;
                map.serialize_entry("kind", "free")?;
                map.serialize_entry("observation", observation)?;
                map.serialize_entry("actions", actions)?;
                map.end()
            }
            Self::Choice {
                observation,
                choice,
                actions,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("kind", "choice")?;
                map.serialize_entry("observation", observation)?;
                map.serialize_entry("choice", choice)?;
                map.serialize_entry("actions", actions)?;
                map.end()
            }
            Self::Failed {
                reason,
                detail,
                retryable,
                observation,
                actions,
            } => {
                let mut map = serializer.serialize_map(Some(6))?;
                map.serialize_entry("kind", "failed")?;
                map.serialize_entry("reason", reason)?;
                map.serialize_entry("detail", detail)?;
                map.serialize_entry("retryable", retryable)?;
                map.serialize_entry("observation", observation)?;
                map.serialize_entry("actions", actions)?;
                map.end()
            }
            Self::NeedsHandling {
                need,
                detail,
                observation,
                actions,
            } => {
                let mut map = serializer.serialize_map(Some(5))?;
                map.serialize_entry("kind", "needs-handling")?;
                map.serialize_entry("need", need)?;
                map.serialize_entry("detail", detail)?;
                map.serialize_entry("observation", observation)?;
                map.serialize_entry("actions", actions)?;
                map.end()
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SettleOptions {
    pub boss_tables: Option<Vec<Strategy>>,
    pub max_steps: Option<i64>,
    /// Reuse a scene just read by the caller on step 0 instead of reading the bridge twice.
    pub initial: Option<Observation>,
}

/// The walking seam used by travel/interact. Every battle met on the way goes through the
/// plan's table and the log; the path itself is still `skills/move.navigate`. This is the
/// executor-side binding, not another movement implementation.
pub struct PlanWalkOptions<'a> {
    pub kind: BattleRunKind,
    pub boss_tables: Option<Vec<Strategy>>,
    /// Caller-provided seam, e.g. a boss walk that counts the win for the boss station.
    pub fight: Option<FightHook<'a>>,
}

pub async fn plan_walk<'a>(
    context: &'a StationContext<'a>,
    cancel: &'a CancellationToken,
    options: PlanWalkOptions<'a>,
    goal: Cell,
    mut move_options: NavigateOptions<'a>,
) -> Result<NavigateResult, NavigateError> {
    let fight = match options.fight {
        Some(fight) => fight,
        None => battle_step(
            context,
            cancel,
            FightCurrentOptions {
                kind: options.kind,
                boss_tables: options.boss_tables,
                ..Default::default()
            },
        ),
    };
    move_options.fight = Some(fight);
    navigate(context.io, cancel, goal, move_options).await
}

fn story_detail(outcome: &StoryOutcome) -> String {
    match outcome {
        StoryOutcome::Stuck { detail, .. }
        | StoryOutcome::Timeout { detail, .. }
        | StoryOutcome::FieldHelp { detail, .. } => detail.clone(),
        _ => String::new(),
    }
}

/**
 * Finish everything that blocks field movement. Loops because a battle can be followed by a
 * dialog, and a dialog by another battle; the step cap stops a screen that keeps changing.
 */
pub async fn settle_scene(
    context: &StationContext<'_>,
    mut options: SettleOptions,
    cancel: &CancellationToken,
) -> Result<SettleOutcome, StationError> {
    let max_steps = options.max_steps.unwrap_or(MAX_SETTLE_STEPS).max(1) as usize;
    let mut actions: Vec<SettleAction> = Vec::new();
    let mut last: Option<Observation> = None;
    for step in 0..max_steps {
        let observation = if step == 0 {
            if let Some(initial) = options.initial.take() {
                initial
            } else {
                observe(context.io, cancel).await?
            }
        } else {
            observe(context.io, cancel).await?
        };
        last = Some(observation.clone());
        if let StoryScene::Choice(scene) = &observation.scene {
            let choice = scene.choice.clone();
            return Ok(SettleOutcome::Choice {
                observation,
                choice,
                actions,
            });
        }
        let kind = observation.scene.kind();
        if kind == "free" {
            return Ok(SettleOutcome::Free {
                observation,
                actions,
            });
        }
        if kind == "dialog" || kind == "naming" {
            let outcome =
                match advance_story(context.io, AdvanceStoryOptions::default(), cancel).await {
                    Ok(outcome) => outcome,
                    Err(error) => {
                        return Ok(SettleOutcome::Failed {
                            reason: SettleFailureReason::StoryFailed,
                            detail: format!("翻剧情失败:{error}"),
                            retryable: true,
                            observation: Some(observation),
                            actions,
                        });
                    }
                };
            let stop = outcome.stop();
            if matches!(stop, "stuck" | "timeout" | "fieldHelp" | "naming") {
                let detail = if stop == "stuck" || stop == "timeout" {
                    story_detail(&outcome)
                } else {
                    format!("剧情停在 {stop}")
                };
                let retryable = stop == "stuck" || stop == "timeout";
                return Ok(SettleOutcome::Failed {
                    reason: SettleFailureReason::StoryFailed,
                    detail,
                    retryable,
                    observation: Some(observation),
                    actions,
                });
            }
            let detail = if kind == "naming" {
                "确认起名".to_owned()
            } else if outcome.pages() > 0 {
                format!("翻剧情（{} 页）", outcome.pages())
            } else if !outcome.notes().is_empty() {
                outcome.notes().join("、")
            } else {
                "等剧情结束".to_owned()
            };
            let action_kind = if kind == "naming" {
                SettleActionKind::Naming
            } else {
                SettleActionKind::Dialog
            };
            actions.push(SettleAction {
                kind: action_kind,
                detail,
            });
            continue;
        }
        if kind == "battle" {
            let boss = options.boss_tables.is_some();
            let result = fight_current(
                context.io,
                cancel,
                context,
                FightCurrentOptions {
                    kind: if boss {
                        BattleRunKind::Boss
                    } else {
                        BattleRunKind::Normal
                    },
                    boss_tables: options.boss_tables.clone(),
                    ..Default::default()
                },
            )
            .await?;
            if !result.won {
                return Ok(SettleOutcome::Failed {
                    reason: SettleFailureReason::BattleFailed,
                    detail: result.detail,
                    retryable: false,
                    observation: Some(observation),
                    actions,
                });
            }
            let enemies = result.enemies.join("、");
            let detail = if enemies.is_empty() {
                "打完战斗".to_owned()
            } else {
                format!("打完战斗（{enemies}）")
            };
            actions.push(SettleAction {
                kind: SettleActionKind::Battle,
                detail,
            });
            continue;
        }
        if kind == "menu" {
            // 11-10: a restart can leave the field menu open; close it before reading anything else.
            match leave_menu(context.io, cancel).await {
                Ok(text) => {
                    if let Some(say) = &context.say {
                        say(&format!("  {text}"));
                    }
                    actions.push(SettleAction {
                        kind: SettleActionKind::Menu,
                        detail: "关掉菜单".to_owned(),
                    });
                }
                Err(error) => {
                    return Ok(SettleOutcome::Failed {
                        reason: SettleFailureReason::MenuFailed,
                        detail: format!("关菜单失败:{error}"),
                        retryable: true,
                        observation: Some(observation),
                        actions,
                    });
                }
            }
            continue;
        }
        if kind == "shop" {
            return Ok(SettleOutcome::NeedsHandling {
                need: StationHandlingNeed::Shop,
                detail: format!("商店还开着,交给上层:{}", observation.detail),
                observation,
                actions,
            });
        }
        if kind == "gameover" {
            return Ok(SettleOutcome::NeedsHandling {
                need: StationHandlingNeed::Gameover,
                detail: format!("游戏结束:{}", observation.detail),
                observation,
                actions,
            });
        }
        if kind == "title" {
            return Ok(SettleOutcome::NeedsHandling {
                need: StationHandlingNeed::Title,
                detail: format!("回到标题画面:{}", observation.detail),
                observation,
                actions,
            });
        }
        if kind == "loading" {
            // 11-24 live: right after a map change the bridge reports state ChangeMap for a moment;
            // the next station started inside it and blocked as "needs handling". Wait it out.
            if wait_while_loading(context, cancel).await? {
                actions.push(SettleAction {
                    kind: SettleActionKind::Loading,
                    detail: "等完载入".to_owned(),
                });
                continue;
            }
            return Ok(SettleOutcome::NeedsHandling {
                need: StationHandlingNeed::Loading,
                detail: format!(
                    "画面载入超过 {} 秒还没结束:{}",
                    LOADING_WAIT_MS / 1000,
                    observation.detail
                ),
                observation,
                actions,
            });
        }
    }
    if let Some(observation) = last {
        let detail = format!("场面在 {max_steps} 步内没有稳定下来:{}", observation.detail);
        if observation.scene.kind() == "menu" {
            return Ok(SettleOutcome::NeedsHandling {
                need: StationHandlingNeed::Menu,
                detail,
                observation,
                actions,
            });
        }
        return Ok(SettleOutcome::Failed {
            reason: SettleFailureReason::ReadFailed,
            detail,
            retryable: true,
            observation: Some(observation),
            actions,
        });
    }
    Ok(SettleOutcome::Failed {
        reason: SettleFailureReason::ReadFailed,
        detail: "读不到场面".to_owned(),
        retryable: true,
        observation: None,
        actions,
    })
}

/**
 * Watch briefly after a step trigger landed on a free scene. Returns the settled outcome if a
 * late-starting event (dialog, loading, battle, choice or map change) begins within the grace
 * window, or null when the scene stays free on the same map.
 */
pub async fn wait_for_step_event(
    context: &StationContext<'_>,
    initial: Observation,
    cancel: &CancellationToken,
) -> Result<Option<SettleOutcome>, StationError> {
    let deadline = context.io.now() + STEP_EVENT_GRACE_MS as f64;
    let mut base_map_id = initial.map_id;
    while context.io.now() < deadline {
        context
            .io
            .sleep(STEP_EVENT_POLL_MS, cancel)
            .await
            .map_err(StationError::from)?;
        let observation = observe(context.io, cancel).await?;
        if observation.scene.kind() != "free" {
            return Ok(Some(
                settle_scene(
                    context,
                    SettleOptions {
                        initial: Some(observation),
                        ..Default::default()
                    },
                    cancel,
                )
                .await?,
            ));
        }
        if observation.map_id != base_map_id {
            let settled = settle_scene(context, SettleOptions::default(), cancel).await?;
            let is_free = settled.kind() == "free";
            if !is_free || !settled.actions().is_empty() {
                return Ok(Some(settled));
            }
            if let SettleOutcome::Free { observation, .. } = &settled {
                base_map_id = observation.map_id;
            }
        }
    }
    Ok(None)
}

/// Kept for `run_segment` to know the fallback threshold without importing policy twice.
pub fn low_hp_line(policy: &StationPolicy, lowest: Option<i64>) -> Option<String> {
    let lowest = lowest?;
    if (lowest as f64) < policy.heal_below_pct {
        Some(format!(
            "队伍最低 HP {}%,低于 {}%",
            format_js_number(lowest as f64),
            format_js_number(policy.heal_below_pct)
        ))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use ffpr_io::{Fields, GameIO, GameIoError, Reply};
    use ffpr_skills::testing::story::FakeStoryIO;
    use tokio_util::sync::CancellationToken;

    use crate::testing::station_fake_game::fixture_game_data;
    use crate::testing::station_helpers::{MemoryLog, segment, station_context};

    use super::{SettleOptions, SettleOutcome, settle_scene};
    use crate::station::StationHandlingNeed;

    struct SampleAdvanceIo<'a> {
        world: &'a FakeStoryIO,
    }

    #[async_trait]
    impl GameIO for SampleAdvanceIo<'_> {
        async fn send(
            &self,
            op: &str,
            fields: Option<Fields>,
            wait_ms: Option<u64>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            self.world.send(op, fields, wait_ms, cancel).await
        }

        async fn query(
            &self,
            query: &str,
            fields: Option<Fields>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            let reply = self.world.query(query, fields, cancel).await?;
            if query == "sample" {
                let mut state = self.world.state();
                match state.state.as_deref() {
                    Some("ChangeMap") => state.state = Some("FieldReady".to_owned()),
                    Some("FieldReady") => state.state = Some("Player".to_owned()),
                    _ => {}
                }
            }
            Ok(reply)
        }

        async fn run_ps(
            &self,
            script: &str,
            cancel: &CancellationToken,
        ) -> Result<String, GameIoError> {
            self.world.run_ps(script, cancel).await
        }

        async fn sleep(&self, ms: u64, cancel: &CancellationToken) -> Result<(), GameIoError> {
            self.world.sleep(ms, cancel).await
        }

        fn now(&self) -> f64 {
            self.world.now()
        }
    }

    #[tokio::test]
    async fn settle_scene_waits_through_change_map_and_field_ready_without_needing_handling() {
        let world = FakeStoryIO::new();
        world.edit(|state| state.state = Some("ChangeMap".to_owned()));
        let io = SampleAdvanceIo { world: &world };
        let data = fixture_game_data();
        let log = MemoryLog::new();
        let context = station_context(
            &io,
            data.as_ref(),
            &log,
            segment(Vec::new()),
            Default::default(),
        );
        let cancel = CancellationToken::new();

        let result = settle_scene(&context, SettleOptions::default(), &cancel)
            .await
            .expect("settleScene");

        assert_eq!(result.kind(), "free");
        assert_eq!(world.state().state.as_deref(), Some("Player"));
        assert!(world.now() < 30_000.0);
    }

    #[tokio::test]
    async fn settle_scene_hands_loading_over_only_after_thirty_seconds() {
        let world = FakeStoryIO::new();
        world.edit(|state| state.state = Some("ChangeMap".to_owned()));
        let data = fixture_game_data();
        let log = MemoryLog::new();
        let context = station_context(
            &world,
            data.as_ref(),
            &log,
            segment(Vec::new()),
            Default::default(),
        );
        let cancel = CancellationToken::new();

        let result = settle_scene(&context, SettleOptions::default(), &cancel)
            .await
            .expect("settleScene");

        assert_eq!(result.kind(), "needs-handling");
        match result {
            SettleOutcome::NeedsHandling { need, detail, .. } => {
                assert_eq!(need, StationHandlingNeed::Loading);
                assert!(detail.contains("画面载入超过 30 秒还没结束"), "{detail}");
            }
            other => panic!("expected needs-handling, got {other:?}"),
        }
        assert!(world.now() >= 30_000.0);
        assert!(world.now() < 31_000.0);
    }
}
