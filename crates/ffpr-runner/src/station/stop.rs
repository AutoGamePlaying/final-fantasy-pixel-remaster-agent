//! The last look at the screen before a chapter stops (task 93, 11-24). Twice on the live machine
//! the executor blocked on a failed state read while a battle was still running; the party stood
//! there until Bartz fell and the battle could no longer finish. Every chapter stop goes through
//! `settleBattleBeforeStop`: if the scene is a battle, fight it with the current segment's table
//! (the default table when the segment has none) before stopping. A fight that cannot be finished
//! is reported with the visible party/enemy HP instead of leaving the battle running.
//!
//! Corresponds to TypeScript `src/runner/station/stop.ts`.

use std::fmt;

use ffpr_io::{BattleUnit, PartyMember, create_game_client};
use ffpr_skills::story::StoryScene;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::plan::{PlanEquipMode, PlanPrep, SegmentPlan};

use super::battle::{BattleRunKind, FightCurrentOptions, fight_current};
use super::context::with_segment;
use super::observe::{PartyHealthMember, observe, read_party_health};
use super::types::RunnerContext;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StopBattleSettlement {
    /// Text appended to the stop reason; empty when the scene was not a battle.
    pub detail: String,
    pub fought: bool,
    pub won: bool,
}

#[derive(Debug, Clone)]
struct StopUnit {
    name: Option<String>,
    hp: Option<i64>,
    max_hp: Option<i64>,
    status: Vec<String>,
}

/// Rules-only segment used when a stop is outside any segment: no plan row, so the default.
fn empty_segment() -> SegmentPlan {
    SegmentPlan {
        version: 2,
        index: 0,
        section: String::new(),
        goal: String::new(),
        prep: PlanPrep {
            jobs: Vec::new(),
            equip: PlanEquipMode::Keep,
            buy: Vec::new(),
            rows: Vec::new(),
        },
        stations: Vec::new(),
        battle: Vec::new(),
        bosses: Vec::new(),
        turn_back: Vec::new(),
        notes: None,
        dropped: None,
    }
}

struct StopState {
    active: bool,
    boss: bool,
    enemies: Vec<StopUnit>,
    party: Vec<StopUnit>,
    read_error: Option<String>,
}

fn error_text(error: &dyn fmt::Display) -> String {
    error.to_string()
}

fn party_units_health(members: &[PartyHealthMember]) -> Vec<StopUnit> {
    members
        .iter()
        .map(|member| StopUnit {
            name: Some(member.name.clone()),
            hp: member.hp,
            max_hp: member.max_hp,
            status: Vec::new(),
        })
        .collect()
}

fn party_units_rows(rows: &[PartyMember]) -> Vec<StopUnit> {
    rows.iter()
        .map(|member| StopUnit {
            name: member.name.clone(),
            hp: member.hp,
            max_hp: member.max_hp,
            status: Vec::new(),
        })
        .collect()
}

fn battle_units(rows: &[BattleUnit]) -> Vec<StopUnit> {
    rows.iter()
        .map(|row| StopUnit {
            name: row.name.clone(),
            hp: row.hp,
            max_hp: row.max_hp,
            status: row.status.clone(),
        })
        .collect()
}

/// The same battle reading with a direct snapshot fallback when `observe` cannot read.
async fn read_stop_state(context: &RunnerContext<'_>, cancel: &CancellationToken) -> StopState {
    match observe(context.io, cancel).await {
        Ok(seen) => {
            if seen.scene.kind() != "battle" {
                return StopState {
                    active: false,
                    boss: false,
                    enemies: Vec::new(),
                    party: Vec::new(),
                    read_error: None,
                };
            }
            let (boss, enemies) = match &seen.scene {
                StoryScene::Battle(scene) => (scene.boss, battle_units(&scene.enemies)),
                _ => (false, Vec::new()),
            };
            let health = read_party_health(context.io, cancel).await;
            let party = health
                .as_ref()
                .map_or_else(Vec::new, |health| party_units_health(&health.members));
            StopState {
                active: true,
                boss,
                enemies,
                party,
                read_error: None,
            }
        }
        Err(error) => match create_game_client(context.io, cancel).sample().await {
            Ok(sample) => {
                let battle = sample.battle.as_ref();
                let enemy_rows = battle
                    .and_then(|battle| battle.enemies.as_deref())
                    .unwrap_or(&[]);
                let enemies = battle_units(enemy_rows);
                let active = battle.is_some_and(|battle| battle.active)
                    || sample
                        .scene
                        .as_ref()
                        .and_then(|scene| scene.state.as_deref())
                        == Some("Battle")
                    || !enemies.is_empty();
                let boss = battle.and_then(|battle| battle.boss) == Some(true);
                StopState {
                    active,
                    boss,
                    enemies,
                    party: party_units_rows(&sample.party),
                    read_error: Some(format!("读场面失败：{}", error_text(&error))),
                }
            }
            Err(fallback_error) => StopState {
                active: false,
                boss: false,
                enemies: Vec::new(),
                party: Vec::new(),
                read_error: Some(format!(
                    "读场面失败：{}；读快照也失败：{}",
                    error_text(&error),
                    error_text(&fallback_error)
                )),
            },
        },
    }
}

fn hp_text(unit: &StopUnit) -> String {
    match (unit.hp, unit.max_hp) {
        (Some(hp), Some(max_hp)) => format!("{hp}/{max_hp}"),
        _ => "HP 读不到".to_owned(),
    }
}

fn is_down(unit: &StopUnit) -> bool {
    if unit.hp.is_some_and(|hp| hp <= 0) {
        return true;
    }
    unit.status
        .iter()
        .any(|status| status.contains("战斗不能") || status.contains("无法战斗"))
}

fn unit_text(unit: &StopUnit) -> String {
    let name = unit
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("?");
    let down = if is_down(unit) { "（倒下）" } else { "" };
    format!("{name} {}{down}", hp_text(unit))
}

fn state_text(state: &StopState) -> String {
    let enemies = if state.enemies.is_empty() {
        "敌人读不到".to_owned()
    } else {
        state
            .enemies
            .iter()
            .map(unit_text)
            .collect::<Vec<_>>()
            .join("、")
    };
    let party = if state.party.is_empty() {
        "队伍读不到".to_owned()
    } else {
        state
            .party
            .iter()
            .map(unit_text)
            .collect::<Vec<_>>()
            .join("、")
    };
    format!("当时敌人：{enemies}；队伍：{party}")
}

/**
 * Fight a battle that is still on screen before the chapter stops. `segment` is the segment the
 * chapter was executing; null means no segment applies and `fight_current` uses the default table.
 * This function never throws: a failed read or fight is returned as stop text.
 */
pub async fn settle_battle_before_stop(
    context: &RunnerContext<'_>,
    segment: Option<&SegmentPlan>,
    cancel: &CancellationToken,
) -> StopBattleSettlement {
    let state = read_stop_state(context, cancel).await;
    if !state.active {
        let detail = match &state.read_error {
            None => String::new(),
            Some(error) => format!("；停下前读不到场面（{error}）"),
        };
        return StopBattleSettlement {
            detail,
            fought: false,
            won: false,
        };
    }
    let before = state_text(&state);
    let station_context = with_segment(context, segment.cloned().unwrap_or_else(empty_segment));
    match fight_current(
        context.io,
        cancel,
        &station_context,
        FightCurrentOptions {
            kind: if state.boss {
                BattleRunKind::Boss
            } else {
                BattleRunKind::Normal
            },
            ..Default::default()
        },
    )
    .await
    {
        Ok(run) => {
            if run.won {
                StopBattleSettlement {
                    detail: format!("；停下前先把当前的战斗打完：{}", run.detail),
                    fought: true,
                    won: true,
                }
            } else {
                StopBattleSettlement {
                    detail: format!("；停下时这场战斗没打完：{}；{before}", run.detail),
                    fought: true,
                    won: false,
                }
            }
        }
        Err(error) => StopBattleSettlement {
            detail: format!(
                "；停下时还在战斗，没能打完：{}；{before}",
                error_text(&error)
            ),
            fought: true,
            won: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use ffpr_io::sim::Facing;
    use ffpr_io::{Fields, GameIO, GameIoError, Reply};
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use crate::testing::chapter_fake_game::{
        ChapterFakeIo, ChapterGameOptions, ChapterStart, create_chapter_game,
    };
    use crate::testing::station_helpers::MemoryLog;

    use super::settle_battle_before_stop;
    use crate::station::context::{RunnerContextInput, create_runner_context};

    struct BattlemenuFailsIo<'a> {
        inner: &'a ChapterFakeIo,
    }

    #[async_trait]
    impl GameIO for BattlemenuFailsIo<'_> {
        async fn send(
            &self,
            op: &str,
            fields: Option<Fields>,
            wait_ms: Option<u64>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            self.inner.send(op, fields, wait_ms, cancel).await
        }

        async fn query(
            &self,
            query: &str,
            fields: Option<Fields>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            if query == "battlemenu" {
                return Err(GameIoError::new("测试读不到战斗菜单"));
            }
            self.inner.query(query, fields, cancel).await
        }

        async fn run_ps(
            &self,
            script: &str,
            cancel: &CancellationToken,
        ) -> Result<String, GameIoError> {
            self.inner.run_ps(script, cancel).await
        }

        async fn sleep(&self, ms: u64, cancel: &CancellationToken) -> Result<(), GameIoError> {
            self.inner.sleep(ms, cancel).await
        }

        fn now(&self) -> f64 {
            self.inner.now()
        }
    }

    #[tokio::test]
    async fn stop_reports_both_hp_sides_and_fallen_members_when_battlemenu_cannot_be_read() {
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            start: Some(ChapterStart {
                map_id: 12,
                cell: [3, 1],
                facing: Some(Facing::Right),
            }),
            encounter_every_steps: Some(1.0),
            ..Default::default()
        })
        .expect("chapter game");
        let mut fields = Fields::new();
        fields.insert("path".to_owned(), json!([[4, 1]]));
        game.io
            .send("walkpath", Some(fields), None, &cancel)
            .await
            .expect("walkpath");
        assert_eq!(game.state.snapshot().scene, ffpr_io::sim::GameScene::Battle);
        let io = BattlemenuFailsIo { inner: &game.io };
        let log = MemoryLog::new();
        let context = create_runner_context(RunnerContextInput::new(&io, game.data.as_ref(), &log));

        let settlement = settle_battle_before_stop(&context, None, &cancel).await;

        assert!(settlement.fought);
        assert!(!settlement.won);
        assert!(
            settlement.detail.contains("读不到战斗菜单"),
            "{}",
            settlement.detail
        );
        assert!(
            settlement.detail.contains("当时敌人："),
            "{}",
            settlement.detail
        );
        assert!(
            settlement.detail.contains("队伍："),
            "{}",
            settlement.detail
        );
    }
}
