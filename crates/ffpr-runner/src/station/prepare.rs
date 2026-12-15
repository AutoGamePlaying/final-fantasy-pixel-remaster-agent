//! Departure preparation before a segment: finish a leftover dialog, close a leftover menu,
//! change jobs, put on the strongest equipment and buy supplies (`docs/game-split.md` §2.3
//! `planChangeJob`/`optimizeEquipment`/`planLeaveMenu`, §3.5 `healLogged/prepareBoss`,
//! §4 `runner/prepare`, §5 task J and §7 item 5). A failed preparation is logged and never
//! aborts the segment; the station loop still runs and the chapter report keeps the warning.
//!
//! Corresponds to TypeScript `src/runner/station/prepare.ts`.

use std::collections::HashMap;

use ffpr_io::create_game_client;
use ffpr_skills::menu::{change_job, leave_menu, optimize_equipment};
use ffpr_skills::story::{AdvanceStoryOptions, advance_story, read_scene};
use tokio_util::sync::CancellationToken;

use crate::log::{RunEventInput, RunEventType};
use crate::plan::{PlanEquipMode, PlanPrepPurchase, PlanPurchase, SegmentPlan};

use super::context::with_segment;
use super::purchases::buy_at_shop;
use super::resolve::{ResolveOutcome, ResolvedTarget, resolve_shop_reference};
use super::types::{
    PrepareAction, PrepareActionKind, PrepareOutcome, PrepareOutcomeKind, RunnerContext,
    StationError, StationEvidence, StationEvidenceKind, evidence,
};

fn action(
    kind: PrepareActionKind,
    ok: bool,
    detail: impl Into<String>,
    rows: Vec<StationEvidence>,
) -> PrepareAction {
    PrepareAction {
        kind,
        ok,
        detail: detail.into(),
        evidence: rows,
    }
}

/// 11-10: a restart can leave the main menu open; close it before any preparation reads state.
async fn close_residual_menu(
    context: &RunnerContext<'_>,
    cancel: &CancellationToken,
) -> Option<PrepareAction> {
    let scene = match read_scene(context.io, cancel).await {
        Ok(scene) => scene,
        Err(error) => {
            return Some(action(
                PrepareActionKind::Menu,
                false,
                format!("准备前读不到场面:{error}"),
                Vec::new(),
            ));
        }
    };
    if scene.kind() == "free" {
        return None;
    }
    if matches!(scene.kind(), "dialog" | "naming") {
        match advance_story(context.io, AdvanceStoryOptions::default(), cancel).await {
            Ok(outcome) => {
                if outcome.stop() == "free" {
                    let detail = format!("准备前翻完残留对话（{} 页）", outcome.pages());
                    return Some(action(
                        PrepareActionKind::Menu,
                        true,
                        detail.clone(),
                        vec![evidence(StationEvidenceKind::Dialog, detail)],
                    ));
                }
                return Some(action(
                    PrepareActionKind::Menu,
                    false,
                    format!("准备前推进残留对话后停在 {}，不能准备", outcome.stop()),
                    Vec::new(),
                ));
            }
            Err(error) => {
                return Some(action(
                    PrepareActionKind::Menu,
                    false,
                    format!("准备前翻残留对话失败:{error}"),
                    Vec::new(),
                ));
            }
        }
    }
    // 11-12 (G:3898): choices and battles still own the screen; preparation cannot choose or fight.
    if !matches!(scene.kind(), "menu" | "shop") {
        return Some(action(
            PrepareActionKind::Menu,
            false,
            format!("当前场面是 {}，不能准备；等能自由行动再准备", scene.kind()),
            Vec::new(),
        ));
    }
    match leave_menu(context.io, cancel).await {
        Ok(text) => Some(action(
            PrepareActionKind::Menu,
            true,
            format!(
                "关掉残留{}:{text}",
                if scene.kind() == "shop" {
                    "商店"
                } else {
                    "菜单"
                }
            ),
            vec![evidence(StationEvidenceKind::Menu, text)],
        )),
        Err(error) => Some(action(
            PrepareActionKind::Menu,
            false,
            format!("关残留菜单失败:{error}"),
            Vec::new(),
        )),
    }
}

async fn prepare_jobs(
    context: &RunnerContext<'_>,
    segment: &SegmentPlan,
    cancel: &CancellationToken,
) -> Vec<PrepareAction> {
    let mut actions = Vec::new();
    if segment.prep.jobs.is_empty() {
        return actions;
    }
    let party = match create_game_client(context.io, cancel).sample().await {
        Ok(sample) => sample.party,
        Err(error) => {
            return vec![action(
                PrepareActionKind::Job,
                false,
                format!("换职业前读不到队伍:{error}"),
                Vec::new(),
            )];
        }
    };
    for change in &segment.prep.jobs {
        let Some(member) = party
            .iter()
            .find(|row| row.name.as_deref() == Some(change.member.as_str()))
        else {
            actions.push(action(
                PrepareActionKind::Job,
                false,
                format!("队伍里没有「{}」，没有换职业", change.member),
                Vec::new(),
            ));
            continue;
        };
        if member.job_name.as_deref() == Some(change.job.as_str()) {
            actions.push(action(
                PrepareActionKind::Job,
                true,
                format!("{} 已经是「{}」", change.member, change.job),
                vec![evidence(
                    StationEvidenceKind::Job,
                    format!("{} 职业已经是 {}", change.member, change.job),
                )],
            ));
            continue;
        }
        match change_job(context.io, &change.member, &change.job, cancel).await {
            Ok(text) => {
                actions.push(action(
                    PrepareActionKind::Job,
                    true,
                    text.clone(),
                    vec![evidence(StationEvidenceKind::Job, text)],
                ));
            }
            Err(error) => {
                actions.push(action(
                    PrepareActionKind::Job,
                    false,
                    format!("换职业失败:{error}"),
                    Vec::new(),
                ));
            }
        }
    }
    actions
}

async fn prepare_equipment(
    context: &RunnerContext<'_>,
    segment: &SegmentPlan,
    cancel: &CancellationToken,
) -> PrepareAction {
    if segment.prep.equip == PlanEquipMode::Keep {
        return action(
            PrepareActionKind::Equipment,
            true,
            "计划要求保留当前装备",
            Vec::new(),
        );
    }
    match optimize_equipment(context.io, cancel).await {
        Ok(text) => action(
            PrepareActionKind::Equipment,
            true,
            text.clone(),
            vec![evidence(StationEvidenceKind::Equipment, text)],
        ),
        Err(error) => action(
            PrepareActionKind::Equipment,
            false,
            format!("最强装备失败:{error}"),
            Vec::new(),
        ),
    }
}

struct PurchaseGroup {
    shop: crate::plan::ShopReference,
    clerk: Option<crate::plan::NpcReference>,
    purchases: Vec<PlanPurchase>,
}

fn purchase_groups(purchases: &[PlanPrepPurchase]) -> Vec<PurchaseGroup> {
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut groups: Vec<PurchaseGroup> = Vec::new();
    for purchase in purchases {
        let clerk_key = purchase
            .clerk
            .as_ref()
            .map(|clerk| {
                format!(
                    "{}/{file}#{}",
                    clerk.map_id,
                    clerk.entity_id,
                    file = clerk.file
                )
            })
            .unwrap_or_default();
        let key = format!("{}|{clerk_key}", purchase.shop.shop_id);
        let position = if let Some(position) = index.get(&key) {
            *position
        } else {
            let position = groups.len();
            groups.push(PurchaseGroup {
                shop: purchase.shop.clone(),
                clerk: purchase.clerk.clone(),
                purchases: Vec::new(),
            });
            index.insert(key, position);
            position
        };
        groups[position].purchases.push(PlanPurchase {
            item: purchase.item.clone(),
            count: purchase.count,
        });
    }
    groups
}

/**
 * Buy each planned line at the shop the plan names, walking to the optional clerk when one is
 * given. The old “only buy when exactly one data shop sells everything” inference is gone; a
 * missing or unreachable shop/clerk is a logged preparation warning, never a guessed town.
 */
async fn prepare_buy(
    context: &RunnerContext<'_>,
    segment: &SegmentPlan,
    cancel: &CancellationToken,
) -> Result<Vec<PrepareAction>, StationError> {
    if segment.prep.buy.is_empty() {
        return Ok(Vec::new());
    }
    let station_context = with_segment(context, segment.clone());
    let mut actions = Vec::new();
    for group in purchase_groups(&segment.prep.buy) {
        let resolved = resolve_shop_reference(context.data, &group.shop, group.clerk.as_ref());
        match resolved {
            ResolveOutcome::Failed { detail } => {
                actions.push(action(
                    PrepareActionKind::Buy,
                    false,
                    format!("商店 {} 解析不了，没有采购:{detail}", group.shop.shop_id),
                    Vec::new(),
                ));
            }
            ResolveOutcome::Resolved {
                target: ResolvedTarget::Shop(shop),
            } => {
                let result = buy_at_shop(&station_context, cancel, &shop, &group.purchases).await?;
                actions.push(action(
                    PrepareActionKind::Buy,
                    result.ok,
                    result.detail,
                    result.evidence,
                ));
            }
            ResolveOutcome::Resolved { .. } => {
                actions.push(action(
                    PrepareActionKind::Buy,
                    false,
                    "商店引用没有解析成商店，没有采购",
                    Vec::new(),
                ));
            }
        }
    }
    Ok(actions)
}

/**
 * Do the segment's preparation. Rows are deliberately not faked: the old `planSetRow` only
 * ever refused, and no `skills/menu` primitive implements formation yet (game-split §2.3).
 */
pub async fn prepare_segment(
    context: &RunnerContext<'_>,
    segment: &SegmentPlan,
    cancel: &CancellationToken,
) -> Result<PrepareOutcome, StationError> {
    let mut actions: Vec<PrepareAction> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    if let Some(menu) = close_residual_menu(context, cancel).await {
        let failed = !menu.ok;
        let detail = menu.detail.clone();
        actions.push(menu);
        if failed {
            warnings.push(detail.clone());
            let mut event = RunEventInput::new(RunEventType::Warn);
            event.note = Some(detail);
            context.log.record(event);
            return Ok(PrepareOutcome {
                kind: PrepareOutcomeKind::Skipped,
                actions,
                warnings,
            });
        }
    }
    for action in prepare_jobs(context, segment, cancel).await {
        if !action.ok {
            warnings.push(action.detail.clone());
        }
        actions.push(action);
    }
    let equipment = prepare_equipment(context, segment, cancel).await;
    if !equipment.ok {
        warnings.push(equipment.detail.clone());
    }
    actions.push(equipment);
    for action in prepare_buy(context, segment, cancel).await? {
        if !action.ok {
            warnings.push(action.detail.clone());
        }
        actions.push(action);
    }
    if !segment.prep.rows.is_empty() {
        let row_action = action(
            PrepareActionKind::Rows,
            false,
            "计划写了队形，但 prep.rows 只表示前后排（front/back）；换队长/队伍顺序没有真机验证过的菜单原语，没有假装设置成功",
            Vec::new(),
        );
        warnings.push(row_action.detail.clone());
        actions.push(row_action);
    }
    for warning in &warnings {
        let mut event = RunEventInput::new(RunEventType::Warn);
        event.note = Some(warning.clone());
        context.log.record(event);
    }
    let kind = if warnings.is_empty() {
        PrepareOutcomeKind::Done
    } else if actions.is_empty() {
        PrepareOutcomeKind::Skipped
    } else {
        PrepareOutcomeKind::Partial
    };
    Ok(PrepareOutcome {
        kind,
        actions,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use ffpr_data::{ShopDetails, ShopProductRow};
    use ffpr_io::sim::GameScene;
    use tokio_util::sync::CancellationToken;

    use crate::log::RunEventType;
    use crate::plan::{
        PlanEquipMode, PlanPrep, PlanPrepJob, PlanPrepPurchase, PlanPrepRow, PlanRowMode,
        PlanStationAction, ShopReference,
    };
    use crate::station::types::{PrepareActionKind, PrepareOutcomeKind};
    use crate::testing::station_fake_game::{
        FakeGame, FakeGameOptions, FakeGameStart, create_fake_game, empty_behaviors,
    };
    use crate::testing::station_helpers::{
        MemoryLog, npc_target, runner_context, segment, station,
    };

    use super::prepare_segment;

    fn game() -> FakeGame {
        create_fake_game(
            FakeGameStart {
                map_id: 10,
                cell: [1, 1],
                facing: None,
            },
            empty_behaviors(),
            FakeGameOptions::default(),
        )
        .expect("station fake game")
    }

    #[tokio::test]
    async fn prepare_logs_failed_job_equipment_supply_steps_and_does_not_abort_the_segment() {
        let fake = game();
        let log = MemoryLog::new();
        let mut plan = segment(vec![station(
            0,
            PlanStationAction::Talk,
            npc_target(10, "entity_default.json", 8),
        )]);
        plan.prep = PlanPrep {
            jobs: vec![PlanPrepJob {
                member: "测试勇者".to_owned(),
                job: "骑士".to_owned(),
                abilities: None,
            }],
            equip: PlanEquipMode::Optimize,
            buy: vec![PlanPrepPurchase {
                item: "测试药水".to_owned(),
                count: 1,
                shop: ShopReference {
                    shop_id: 100,
                    name: None,
                },
                clerk: None,
            }],
            rows: vec![PlanPrepRow {
                member: "测试勇者".to_owned(),
                row: PlanRowMode::Front,
            }],
        };
        let context = runner_context(&fake.io, fake.data.as_ref(), &log, Default::default());
        let cancel = CancellationToken::new();

        let prep = prepare_segment(&context, &plan, &cancel)
            .await
            .expect("prepare_segment");

        assert_eq!(prep.kind, PrepareOutcomeKind::Partial);
        assert!(
            prep.actions
                .iter()
                .any(|action| action.kind == PrepareActionKind::Job && !action.ok)
        );
        assert!(
            prep.actions
                .iter()
                .any(|action| action.kind == PrepareActionKind::Equipment && !action.ok)
        );
        assert!(
            prep.actions
                .iter()
                .any(|action| action.kind == PrepareActionKind::Buy && !action.ok)
        );
        assert!(
            prep.actions
                .iter()
                .any(|action| action.kind == PrepareActionKind::Rows && !action.ok)
        );
        assert!(prep.warnings.len() >= 3);
        assert!(log.by_type(RunEventType::Warn).len() >= 3);
    }

    #[tokio::test]
    async fn segment_preparation_finishes_a_residual_dialog_before_changing_equipment() {
        let fake = game();
        fake.state.open_dialog("准备前的残留对话");
        let log = MemoryLog::new();
        let plan = segment(Vec::new());
        let context = runner_context(&fake.io, fake.data.as_ref(), &log, Default::default());
        let cancel = CancellationToken::new();

        let prep = prepare_segment(&context, &plan, &cancel)
            .await
            .expect("prepare_segment");

        assert_eq!(prep.kind, PrepareOutcomeKind::Done);
        assert_eq!(fake.state.snapshot().scene, GameScene::Free);
        assert!(
            prep.actions
                .iter()
                .any(|action| { action.ok && action.detail.contains("翻完残留对话") })
        );
        assert!(log.by_type(RunEventType::Warn).is_empty());
    }

    #[tokio::test]
    async fn preparation_buys_at_the_shop_the_plan_names_even_with_another_shop_in_data() {
        let fake = game();
        let mut data = (*fake.data).clone();
        let second = ShopDetails {
            shop_id: 101,
            area_name: Some("另一家店".to_owned()),
            kind: Some("Item".to_owned()),
            products: vec![ShopProductRow {
                item_id: Some(10),
                name: Some("测试药水".to_owned()),
                price: Some(30),
            }],
            clerks: Vec::new(),
        };
        data.shops.push(second.clone());
        data.indexes.shops.insert(101, vec![second]);
        let log = MemoryLog::new();
        let mut plan = segment(vec![station(
            0,
            PlanStationAction::Talk,
            npc_target(10, "entity_default.json", 8),
        )]);
        plan.prep = PlanPrep {
            jobs: Vec::new(),
            equip: PlanEquipMode::Keep,
            buy: vec![PlanPrepPurchase {
                item: "测试药水".to_owned(),
                count: 1,
                shop: ShopReference {
                    shop_id: 100,
                    name: None,
                },
                clerk: None,
            }],
            rows: Vec::new(),
        };
        let context = runner_context(&fake.io, &data, &log, Default::default());
        let cancel = CancellationToken::new();

        let prep = prepare_segment(&context, &plan, &cancel)
            .await
            .expect("prepare_segment");
        let buy = prep
            .actions
            .iter()
            .find(|action| action.kind == PrepareActionKind::Buy)
            .expect("buy action");

        assert!(!buy.ok);
        assert!(!buy.detail.contains("计划没有给商店引用"));
        assert!(
            buy.detail.contains("商店") || buy.detail.contains("店员"),
            "{}",
            buy.detail
        );
    }
}
