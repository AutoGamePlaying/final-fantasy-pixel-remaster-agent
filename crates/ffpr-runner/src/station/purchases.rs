//! Opening one data-resolved shop and buying the plan's list (`docs/game-split.md` §2.3
//! `planOpenShop`/`planBuy`, §3.5 `buyAtStation`, §4 `runner/station` and §7 item 5). The shop
//! skill already verifies each purchase against the gil; this module only walks to the clerk,
//! keeps one purchase account for prep and buy stations, and closes the shop.
//! 10-27 (E:548): stand beside the clerk, never on the clerk's cell.
//!
//! Corresponds to TypeScript `src/runner/station/purchases.ts`.

use std::collections::HashMap;
use std::sync::PoisonError;

use ffpr_io::replies::ItemRow;
use ffpr_io::{GameIO, create_game_client};
use ffpr_skills::interact::{
    InteractHandoffReason, InteractOptions, InteractResult, NavigateOverrides, interact_at,
};
use ffpr_skills::menu::{buy, leave_menu};
use ffpr_skills::move_::{BattleStepResult, FightFuture, FightHook, NavigateError, SayHook};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::log::{RunEventInput, RunEventType};
use crate::plan::PlanPurchase;

use super::battle::{BattleRunKind, FightCurrentOptions, battle_hooks_for, fight_current};
use super::reach::reach_map;
use super::resolve::ResolvedShop;
use super::types::{StationContext, StationError, StationEvidence, StationEvidenceKind, evidence};

/// One successfully bought line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PurchaseBought {
    pub item: String,
    pub count: i64,
}

/// Result of opening the shop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenShopOutcome {
    pub ok: bool,
    pub detail: String,
}

/// Result of buying every planned line at one shop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PurchaseOutcome {
    pub ok: bool,
    pub detail: String,
    pub bought: Vec<PurchaseBought>,
    pub evidence: Vec<StationEvidence>,
}

fn bag_counts(rows: &[ItemRow]) -> HashMap<String, i64> {
    let mut out = HashMap::new();
    for row in rows {
        let (Some(name), Some(count)) = (&row.name, row.count) else {
            continue;
        };
        *out.entry(name.clone()).or_insert(0) += count;
    }
    out
}

async fn read_bag(io: &dyn GameIO, cancel: &CancellationToken) -> Option<HashMap<String, i64>> {
    match create_game_client(io, cancel).items().await {
        Ok(bag) => {
            let rows: Vec<ItemRow> = bag.normal.into_iter().chain(bag.important).collect();
            Some(bag_counts(&rows))
        }
        Err(_) => None,
    }
}

fn interact_failure(result: &InteractResult) -> String {
    if matches!(result.kind(), "failed" | "uncertain") {
        result.detail().to_owned()
    } else {
        String::new()
    }
}

fn handoff_reason_text(reason: InteractHandoffReason) -> &'static str {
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

fn normal_fight_hook<'a>(
    context: &StationContext<'a>,
    cancel: &CancellationToken,
) -> FightHook<'a> {
    let context = StationContext::clone(context);
    let cancel = cancel.clone();
    FightHook::new(move || {
        let context = context.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            let result = fight_current(
                context.io,
                &cancel,
                &context,
                FightCurrentOptions {
                    kind: BattleRunKind::Normal,
                    ..Default::default()
                },
            )
            .await
            .map_err(|error| NavigateError::Failed(error.to_string()))?;
            Ok(BattleStepResult {
                ok: result.ok,
                detail: result.detail,
            })
        }) as FightFuture<'a>
    })
}

fn rebind_fight<'a: 'b, 'b>(hook: &FightHook<'a>) -> FightHook<'b> {
    let original = hook.clone();
    FightHook::new(move || {
        let original = original.clone();
        let future: FightFuture<'b> = Box::pin(async move { original.call().await });
        future
    })
}

fn say_hook<'a>(say: Option<&crate::station::types::SayFn>) -> Option<SayHook<'a>> {
    say.map(|say| {
        let say = say.clone();
        SayHook::new(move |line: &str| say(line))
    })
}

/// Open a shop; a visible shop already on screen is accepted without pressing anything.
pub async fn open_shop<'a>(
    context: &StationContext<'a>,
    cancel: &CancellationToken,
    shop: &ResolvedShop,
) -> Result<OpenShopOutcome, StationError> {
    // The clerk's own cell is solid (behind the counter). Ask travel for the map, not that cell:
    // reachMap's exact-goal check rejected the whole map ("map 40 has no route to 43") and the
    // clerk could never be reached. interactAt then stands beside the counter and faces it.
    let reached = reach_map(context, cancel, shop.map_id, None, None).await?;
    match reached {
        super::reach::ReachOutcome::Handoff { handoff, detail } => {
            if handoff.reason == InteractHandoffReason::Shop {
                return Ok(OpenShopOutcome {
                    ok: true,
                    detail: "路上打开的就是商店".to_owned(),
                });
            }
            return Ok(OpenShopOutcome {
                ok: false,
                detail: format!(
                    "路上打开了 {}，不是商店：{detail}",
                    handoff_reason_text(handoff.reason)
                ),
            });
        }
        super::reach::ReachOutcome::Failed { detail, .. } => {
            return Ok(OpenShopOutcome { ok: false, detail });
        }
        super::reach::ReachOutcome::Reached { .. } => {}
    }
    let fight = normal_fight_hook(context, cancel);
    let battle = battle_hooks_for(&context.segment);
    let say = context.say.as_ref();
    let mut session = context
        .session
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let mut options = InteractOptions::new(context.data);
    options.session = Some(&mut session);
    options.move_ = Some(NavigateOverrides {
        battle: Some(battle),
        ..Default::default()
    });
    options.fight = Some(rebind_fight(&fight));
    options.say = say_hook(say);
    let result = interact_at(context.io, cancel, shop.interaction.clone(), options).await;
    *context
        .session
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = session;
    let result = result.map_err(|error| StationError::Message(error.to_string()))?;
    match &result {
        InteractResult::Handoff(handoff) if handoff.reason == InteractHandoffReason::Shop => {
            Ok(OpenShopOutcome {
                ok: true,
                detail: "商店已打开".to_owned(),
            })
        }
        InteractResult::Handoff(handoff) => Ok(OpenShopOutcome {
            ok: false,
            detail: format!(
                "店员打开了 {} 场面,不是商店",
                handoff_reason_text(handoff.reason)
            ),
        }),
        _ => {
            let failure = interact_failure(&result);
            Ok(OpenShopOutcome {
                ok: false,
                detail: if failure.is_empty() {
                    format!("没能打开商店:{}", result.detail())
                } else {
                    failure
                },
            })
        }
    }
}

/**
 * Buy every planned line in an open shop. A failed line does not hide the successful ones; the
 * caller gets both the account and the first error, so prep can log it and a buy station can
 * fail without inventing a second attempt loop.
 */
pub async fn buy_at_shop<'a>(
    context: &StationContext<'a>,
    cancel: &CancellationToken,
    shop: &ResolvedShop,
    purchases: &[PlanPurchase],
) -> Result<PurchaseOutcome, StationError> {
    let opened = open_shop(context, cancel, shop).await?;
    if !opened.ok {
        return Ok(PurchaseOutcome {
            ok: false,
            detail: opened.detail,
            bought: Vec::new(),
            evidence: Vec::new(),
        });
    }
    let before = read_bag(context.io, cancel).await;
    let mut bought: Vec<PurchaseBought> = Vec::new();
    let mut rows: Vec<StationEvidence> = Vec::new();
    let mut error: Option<String> = None;
    for purchase in purchases {
        match buy(context.io, &purchase.item, Some(purchase.count), cancel).await {
            Ok(text) => {
                bought.push(PurchaseBought {
                    item: purchase.item.clone(),
                    count: purchase.count,
                });
                rows.push(evidence(StationEvidenceKind::Buy, text.clone()));
                let mut event = RunEventInput::new(RunEventType::Buy);
                event.item = Some(purchase.item.clone());
                event.count = Some(purchase.count);
                event.note = Some(text);
                context.log.record(event);
            }
            Err(cause) => {
                if error.is_none() {
                    error = Some(format!("买「{}」失败:{cause}", purchase.item));
                }
                break;
            }
        }
    }
    // The shop skill closed what it could; a failed leave is reported by the next scene read.
    let _ = leave_menu(context.io, cancel).await;
    let after = read_bag(context.io, cancel).await;
    if let (Some(before), Some(after)) = (before, after) {
        for row in &bought {
            let gained = after.get(&row.item).copied().unwrap_or(0)
                - before.get(&row.item).copied().unwrap_or(0);
            if gained > 0 {
                rows.push(evidence(
                    StationEvidenceKind::Item,
                    format!("背包里的「{}」多了 {gained}", row.item),
                ));
            }
        }
    }
    let detail = match &error {
        Some(message) => message.clone(),
        None if bought.is_empty() => "没有要买的".to_owned(),
        None => format!(
            "买了 {}",
            bought
                .iter()
                .map(|row| format!("{}×{}", row.item, row.count))
                .collect::<Vec<_>>()
                .join("、")
        ),
    };
    Ok(PurchaseOutcome {
        ok: error.is_none(),
        detail,
        bought,
        evidence: rows,
    })
}

#[cfg(test)]
mod tests {
    use tokio_util::sync::CancellationToken;

    use crate::log::RunEventType;
    use crate::plan::{PlanPurchase, ShopReference};
    use crate::station::resolve::{
        ResolveOutcome, ResolvedShop, ResolvedTarget, resolve_shop_reference,
    };
    use crate::testing::station_fake_game::{
        FakeGame, FakeGameOptions, FakeGameStart, create_fake_game, empty_behaviors,
    };
    use crate::testing::station_helpers::{MemoryLog, segment, station_context};

    use super::buy_at_shop;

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

    fn shop_100(data: &ffpr_data::GameData) -> ResolvedShop {
        let outcome = resolve_shop_reference(
            data,
            &ShopReference {
                shop_id: 100,
                name: None,
            },
            None,
        );
        match outcome {
            ResolveOutcome::Resolved {
                target: ResolvedTarget::Shop(shop),
            } => shop,
            other => panic!("expected resolved shop, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn buy_at_shop_reports_the_purchase_error_when_the_shop_does_not_open() {
        let fake = game();
        let shop = shop_100(fake.data.as_ref());
        let log = MemoryLog::new();
        let context = station_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            segment(Vec::new()),
            Default::default(),
        );
        let cancel = CancellationToken::new();
        let purchases = vec![PlanPurchase {
            item: "测试药水".to_owned(),
            count: 1,
        }];

        let result = buy_at_shop(&context, &cancel, &shop, &purchases)
            .await
            .expect("buy_at_shop");

        assert!(!result.ok);
        assert_eq!(
            result.detail,
            "买「测试药水」失败:商店没有打开:先和店员说话"
        );
        assert!(result.bought.is_empty());
        assert!(result.evidence.is_empty());
        assert!(log.by_type(RunEventType::Buy).is_empty());
    }

    #[tokio::test]
    async fn buy_at_shop_without_lines_reports_there_is_nothing_to_buy() {
        let fake = game();
        let shop = shop_100(fake.data.as_ref());
        let log = MemoryLog::new();
        let context = station_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            segment(Vec::new()),
            Default::default(),
        );
        let cancel = CancellationToken::new();

        let result = buy_at_shop(&context, &cancel, &shop, &[])
            .await
            .expect("buy_at_shop");

        assert!(result.ok);
        assert_eq!(result.detail, "没有要买的");
        assert!(result.bought.is_empty());
        assert!(result.evidence.is_empty());
    }

    #[tokio::test]
    async fn buy_at_shop_returns_the_reach_failure_when_the_shop_map_is_unreachable() {
        let fake = game();
        let mut shop = shop_100(fake.data.as_ref());
        shop.map_id = 13;
        let log = MemoryLog::new();
        let context = station_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            segment(Vec::new()),
            Default::default(),
        );
        let cancel = CancellationToken::new();
        let purchases = vec![PlanPurchase {
            item: "测试药水".to_owned(),
            count: 1,
        }];

        let result = buy_at_shop(&context, &cancel, &shop, &purchases)
            .await
            .expect("buy_at_shop");

        assert!(!result.ok);
        assert_eq!(result.detail, "地图数据里没有从 10 到 13 的出口路线");
        assert!(result.bought.is_empty());
        assert!(result.evidence.is_empty());
    }
}
