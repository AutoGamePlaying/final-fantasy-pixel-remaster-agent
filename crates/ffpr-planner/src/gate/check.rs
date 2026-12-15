//! The data-backed submit gate for chapter plan v2 (task 33, `docs/migration-plan.md` §2
//! principles 2–4 and §4 chapter plan). It runs before the executor: every reference must resolve
//! in the game export, the object must be reachable by the data layer's trigger mode (`step` on
//! its own cell, `confirm` from a standable neighbour, `auto` without walking), story flags are
//! walked in plan order, bosses must have a real `EncountBoss` object, shops must sell what the
//! plan buys, choices must exist in the script, and skips of one-time rewards warn.
//!
//! Only `退回` (reject) blocks a submission. Missing data (no flag graph, no collision, incomplete
//! script analysis) produces `无法确认` (unverifiable) warnings instead of pretending the plan
//! passed or failed.
//!
//! Corresponds to `src/planner/gate/check.ts`.

use ffpr_data::{
    GameData, encounters_for_map, item_by_id, map_by_id, monster_by_id, monsters_by_book_id,
};
use ffpr_runner::plan::{
    ChapterPlan, ChapterSkipped, PlanBoss, PlanPrepPurchase, PlanStation, PlanStationAction,
    StationTarget,
};

use super::context::{
    GateContext, GateLocation, chapter_location, create_context, push_problem, segment_location,
    station_location,
};
use super::flags::{check_boss_station, check_choice_station, check_event_station};
use super::reachability::{check_reference_reachability, check_shop_clerks};
use super::reference::{
    ResolvedReference, cell_text, reference_candidates, reference_label, resolve_reference,
};
use super::required::check_required_story;
use super::skipped::check_skipped_retention;
use super::types::{GateOptions, GateProblem, GateResult, GateSeverity};

const MAX_SHOP_CANDIDATES: usize = 8;

fn check_reference(
    context: &mut GateContext<'_>,
    location: &GateLocation,
    target: &StationTarget,
) -> Option<ResolvedReference> {
    let resolution = resolve_reference(context.data, target, context.graph);
    if resolution.value.is_some() {
        return resolution.value;
    }
    let candidates = reference_candidates(context.data, target, context.graph);
    push_problem(
        context,
        GateSeverity::Reject,
        location,
        format!(
            "引用解析不了：{}。{}",
            reference_label(target),
            resolution.reason
        ),
        candidates,
    );
    None
}

fn product_matches(context: &GateContext<'_>, shop_id: i64, wanted: &str) -> bool {
    let Some(shop) = context.data.shops.iter().find(|row| row.shop_id == shop_id) else {
        return false;
    };
    let text = crate::guide::js_trim(wanted);
    let numeric = if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()) {
        text.parse::<i64>().ok()
    } else {
        None
    };
    shop.products.iter().any(|product| {
        if numeric.is_some() && product.item_id == numeric {
            return true;
        }
        if product.name.as_deref() == Some(text) {
            return true;
        }
        let Some(item_id) = product.item_id else {
            return false;
        };
        let Some(item) = item_by_id(context.data, item_id).value else {
            return false;
        };
        [
            item.names.ja.as_deref(),
            item.names.en.as_deref(),
            item.names.zhc.as_deref(),
        ]
        .into_iter()
        .any(|name| name == Some(text))
    })
}

fn shop_candidates(context: &GateContext<'_>, shop_id: i64) -> Vec<String> {
    let Some(shop) = context.data.shops.iter().find(|row| row.shop_id == shop_id) else {
        return Vec::new();
    };
    shop.products
        .iter()
        .take(MAX_SHOP_CANDIDATES)
        .map(|product| {
            let item_id = match product.item_id {
                Some(item_id) => item_id.to_string(),
                None => "?".to_owned(),
            };
            let name = product.name.clone().unwrap_or_else(|| "?".to_owned());
            format!("{item_id}「{name}」")
        })
        .collect()
}

fn check_buy_station(
    context: &mut GateContext<'_>,
    location: &GateLocation,
    station: &PlanStation,
    resolved: &ResolvedReference,
) {
    let Some(shop) = resolved.shop.as_ref() else {
        return;
    };
    let wanted = station.items.as_deref().unwrap_or(&[]);
    if wanted.is_empty() {
        push_problem(
            context,
            GateSeverity::Warning,
            location,
            "无法确认：买站没有写 items。".to_owned(),
            Vec::new(),
        );
        return;
    }
    for purchase in wanted {
        if product_matches(context, shop.shop_id, &purchase.item) {
            continue;
        }
        let candidates = shop_candidates(context, shop.shop_id);
        push_problem(
            context,
            GateSeverity::Reject,
            location,
            format!(
                "商店 {} 不卖「{}」，买了也拿不到。",
                shop.shop_id, purchase.item
            ),
            candidates,
        );
    }
}

/// One departure purchase: the named shop must exist and sell the item, and the optional clerk
/// must really be one of that shop's clerks and reachable. Without a clerk the shop check uses
/// the same “at least one clerk is reachable” rule as a buy station.
fn check_prep_purchase(
    context: &mut GateContext<'_>,
    segment_index: usize,
    index: usize,
    purchase: &PlanPrepPurchase,
) {
    let location = segment_location(
        context.plan,
        segment_index,
        &format!("prep.buy[{index}] {}×{}", purchase.item, purchase.count),
    );
    let shop = check_reference(
        context,
        &location,
        &StationTarget::Shop(purchase.shop.clone()),
    );
    let Some(shop) = shop else {
        return;
    };
    let Some(shop_details) = shop.shop.as_ref() else {
        return;
    };
    if !product_matches(context, shop_details.shop_id, &purchase.item) {
        let candidates = shop_candidates(context, shop_details.shop_id);
        push_problem(
            context,
            GateSeverity::Reject,
            &location,
            format!(
                "商店 {} 不卖采购项「{}」，买了也拿不到。",
                shop_details.shop_id, purchase.item
            ),
            candidates,
        );
    }
    let Some(clerk_ref) = purchase.clerk.as_ref() else {
        check_shop_clerks(context, &location, &shop);
        return;
    };
    let clerk = check_reference(context, &location, &StationTarget::Npc(clerk_ref.clone()));
    let Some(clerk) = clerk else {
        return;
    };
    let Some(npc) = clerk.npc.as_ref() else {
        return;
    };
    let matches = shop_details.clerks.iter().any(|row| {
        row.map_id == npc.map_id && row.cell[0] == npc.cell[0] && row.cell[1] == npc.cell[1]
    });
    if !matches {
        let candidates: Vec<String> = shop_details
            .clerks
            .iter()
            .map(|row| format!("{}「{}」", cell_text(row.cell), row.name))
            .collect();
        push_problem(
            context,
            GateSeverity::Reject,
            &location,
            format!(
                "店员引用不是商店 {} 的店员，走错柜台买不到东西。",
                shop_details.shop_id
            ),
            candidates,
        );
        return;
    }
    check_reference_reachability(context, &location, &clerk);
}

fn check_boss_save(
    context: &mut GateContext<'_>,
    segment_index: usize,
    index: usize,
    boss: &PlanBoss,
) {
    let Some(save_first) = boss.save_first.as_ref() else {
        return;
    };
    let location = segment_location(
        context.plan,
        segment_index,
        &format!(
            "bosses[{index}].saveFirst 存档点 地图 {} {}",
            save_first.map_id,
            cell_text(save_first.cell)
        ),
    );
    let resolved = check_reference(
        context,
        &location,
        &StationTarget::SavePoint(save_first.clone()),
    );
    if let Some(resolved) = resolved {
        check_reference_reachability(context, &location, &resolved);
    }
}

fn bestiary_candidate(data: &GameData, monster_id: i64) -> Option<String> {
    let monster = monster_by_id(data, monster_id).value?;
    let book_id = monster.book_id?;
    Some(format!(
        "图鉴 {book_id}「{}」（怪物 id {}）",
        monster.name.unwrap_or_default(),
        monster.id
    ))
}

struct EncounterBestiary {
    has_encounters: bool,
    books: std::collections::HashSet<i64>,
    candidates: Vec<String>,
}

fn encounter_bestiary(data: &GameData, map_id: i64) -> EncounterBestiary {
    let mut monster_ids: Vec<i64> = Vec::new();
    let mut seen_ids: std::collections::HashSet<i64> = std::collections::HashSet::new();
    for row in encounters_for_map(data, map_id).values {
        if row.weight.unwrap_or(0) <= 0 {
            continue;
        }
        for id in row.monster_ids {
            if seen_ids.insert(id) {
                monster_ids.push(id);
            }
        }
    }
    let mut rows: Vec<ffpr_data::MonsterRow> = monster_ids
        .into_iter()
        .filter_map(|id| monster_by_id(data, id).value)
        .filter(|monster| monster.book_id.is_some())
        .collect();
    let has_encounters = !seen_ids.is_empty();
    let books = rows
        .iter()
        .filter_map(|row| row.book_id)
        .collect::<std::collections::HashSet<i64>>();
    rows.sort_by_key(|left| left.book_id.unwrap_or(0));
    let candidates = rows
        .iter()
        .map(|row| bestiary_candidate(data, row.id).unwrap_or_default())
        .collect();
    EncounterBestiary {
        has_encounters,
        books,
        candidates,
    }
}

fn check_until_references(
    context: &mut GateContext<'_>,
    location: &GateLocation,
    station: &PlanStation,
) {
    let map_id = if station.do_action == PlanStationAction::Grind
        && let StationTarget::Map(target) = &station.target
    {
        Some(target.map_id)
    } else {
        None
    };
    let available = map_id.map(|map_id| encounter_bestiary(context.data, map_id));
    let bestiary = station
        .until
        .as_ref()
        .and_then(|until| until.bestiary.as_deref())
        .unwrap_or(&[]);
    for (index, book_id) in bestiary.iter().enumerate() {
        let rows: Vec<ffpr_data::MonsterRow> = monsters_by_book_id(context.data, *book_id)
            .values
            .into_iter()
            .filter(|row| row.name.as_deref() != Some("？？？？"))
            .collect();
        let ids: std::collections::HashSet<i64> = rows.iter().map(|row| row.id).collect();
        let unique = ids.len() == 1;
        let in_facts = match &available {
            None => true,
            Some(available) => !available.has_encounters || available.books.contains(book_id),
        };
        if unique && in_facts {
            continue;
        }
        let intended = bestiary_candidate(context.data, *book_id);
        let reason = if rows.is_empty() {
            if intended.is_none() {
                format!("until.bestiary[{index}] 引用的图鉴 {book_id} 不在怪物表里。")
            } else {
                format!(
                    "until.bestiary[{index}] 的 {book_id} 不是本章事实单里的图鉴号，像是误写了怪物 id。"
                )
            }
        } else if !unique {
            format!("until.bestiary[{index}] 引用的图鉴 {book_id} 对应多个怪物编号，不能任选一条。")
        } else {
            let map_text = match map_id {
                Some(map_id) => map_id.to_string(),
                None => "null".to_owned(),
            };
            format!(
                "until.bestiary[{index}] 的图鉴 {book_id} 不在本站地图 {map_text} 的遇敌事实里。"
            )
        };
        let mut candidates: Vec<String> = Vec::new();
        if let Some(intended) = intended {
            candidates.push(intended);
        }
        if let Some(available) = &available {
            candidates.extend(available.candidates.iter().cloned());
        }
        let mut seen = std::collections::HashSet::new();
        let candidates: Vec<String> = candidates
            .into_iter()
            .filter(|candidate| seen.insert(candidate.clone()))
            .take(6)
            .collect();
        push_problem(context, GateSeverity::Reject, location, reason, candidates);
    }
    let blue_magic = station
        .until
        .as_ref()
        .and_then(|until| until.blue_magic.as_deref())
        .unwrap_or(&[]);
    for (index, content_id) in blue_magic.iter().enumerate() {
        if context.data.magic.iter().any(|row| row.id == *content_id) {
            continue;
        }
        push_problem(
            context,
            GateSeverity::Reject,
            location,
            format!("until.blueMagic[{index}] 引用的魔法 {content_id} 不在魔法表里。"),
            Vec::new(),
        );
    }
}

fn check_station(
    context: &mut GateContext<'_>,
    segment_index: usize,
    station_index: usize,
    station: &PlanStation,
) {
    let detail = format!("{} {}", station.do_action, reference_label(&station.target));
    let location = station_location(context.plan, segment_index, station_index, &detail);
    let Some(resolved) = check_reference(context, &location, &station.target) else {
        return;
    };
    check_reference_reachability(context, &location, &resolved);
    check_until_references(context, &location, station);
    match station.do_action {
        PlanStationAction::Story | PlanStationAction::Talk | PlanStationAction::Open => {
            if matches!(
                station.target,
                StationTarget::Event(_) | StationTarget::Npc(_)
            ) {
                check_event_station(context, &location, &resolved);
            }
        }
        PlanStationAction::Choose => {
            if matches!(
                station.target,
                StationTarget::Event(_) | StationTarget::Npc(_)
            ) {
                check_choice_station(context, &location, &resolved, station.choose.as_ref());
            }
        }
        PlanStationAction::Boss => {
            let group_id = match &station.target {
                StationTarget::Boss(boss) => boss.group_id,
                _ => 0,
            };
            context.boss_stations.insert(group_id);
            check_boss_station(context, &location, &resolved, true);
        }
        PlanStationAction::Buy => {
            check_shop_clerks(context, &location, &resolved);
            check_buy_station(context, &location, station, &resolved);
        }
        _ => {}
    }
}

fn check_dropped(context: &mut GateContext<'_>, segment_index: usize) {
    let plan = context.plan;
    let Some(segment) = plan.segments.get(segment_index) else {
        return;
    };
    for (index, dropped) in segment.dropped.as_deref().unwrap_or(&[]).iter().enumerate() {
        let location = segment_location(
            context.plan,
            segment_index,
            &format!(
                "dropped[{index}] {} {}",
                dropped.do_action,
                reference_label(&dropped.target)
            ),
        );
        check_reference(context, &location, &dropped.target);
    }
}

fn check_segment_bosses(context: &mut GateContext<'_>, segment_index: usize) {
    let plan = context.plan;
    let Some(segment) = plan.segments.get(segment_index) else {
        return;
    };
    for (index, boss) in segment.bosses.iter().enumerate() {
        if context.boss_stations.contains(&boss.target.group_id) {
            continue;
        }
        let location = segment_location(
            context.plan,
            segment_index,
            &format!("bosses[{index}] 遇敌组 {}", boss.target.group_id),
        );
        let resolved = check_reference(
            context,
            &location,
            &StationTarget::Boss(boss.target.clone()),
        );
        if let Some(resolved) = resolved {
            check_boss_station(context, &location, &resolved, false);
        }
    }
}

fn check_segment_battles(context: &mut GateContext<'_>, segment_index: usize) {
    let plan = context.plan;
    let Some(segment) = plan.segments.get(segment_index) else {
        return;
    };
    for (battle_index, battle) in segment.battle.iter().enumerate() {
        for (map_index, map_id) in battle.maps.iter().enumerate() {
            if map_by_id(context.data, *map_id).value.is_some() {
                continue;
            }
            let location = segment_location(
                context.plan,
                segment_index,
                &format!("battle[{battle_index}].maps[{map_index}]"),
            );
            push_problem(
                context,
                GateSeverity::Reject,
                &location,
                format!("战斗规则引用的地图 {map_id} 不在导出数据里。"),
                Vec::new(),
            );
        }
    }
}

fn check_growth(context: &mut GateContext<'_>) {
    let plan = context.plan;
    for (index, growth) in plan.growth.iter().enumerate() {
        let location = chapter_location(&format!("growth[{index}]"));
        check_reference(
            context,
            &location,
            &StationTarget::Map(growth.where_map.clone()),
        );
    }
}

fn check_fallback(context: &mut GateContext<'_>) {
    let plan = context.plan;
    let Some(where_map) = plan.fallback.boss_lost.where_map.as_ref() else {
        return;
    };
    let location = chapter_location("fallback.bossLost.where");
    check_reference(context, &location, &StationTarget::Map(where_map.clone()));
}

fn check_segment_prep(context: &mut GateContext<'_>, segment_index: usize) {
    let plan = context.plan;
    let Some(segment) = plan.segments.get(segment_index) else {
        return;
    };
    for (index, purchase) in segment.prep.buy.iter().enumerate() {
        check_prep_purchase(context, segment_index, index, purchase);
    }
}

fn check_segment_boss_saves(context: &mut GateContext<'_>, segment_index: usize) {
    let plan = context.plan;
    let Some(segment) = plan.segments.get(segment_index) else {
        return;
    };
    for (index, boss) in segment.bosses.iter().enumerate() {
        check_boss_save(context, segment_index, index, boss);
    }
}

fn check_skipped(context: &mut GateContext<'_>) {
    let plan = context.plan;
    let Some(skipped_items) = plan.skipped.as_deref() else {
        return;
    };
    for (index, skipped) in skipped_items.iter().enumerate() {
        let location = chapter_location(&format!("skipped[{index}] {}", skipped.kind()));
        let mut resolved: Option<ResolvedReference> = None;
        match skipped {
            ChapterSkipped::Hidden { target, .. } => {
                resolved = check_reference(
                    context,
                    &location,
                    &StationTarget::HiddenItem(target.clone()),
                );
                if resolved.is_none() {
                    continue;
                }
            }
            ChapterSkipped::Chest { target, .. } => {
                resolved =
                    check_reference(context, &location, &StationTarget::Chest(target.clone()));
                if resolved.is_none() {
                    continue;
                }
            }
            ChapterSkipped::Shop { target, .. } => {
                resolved =
                    check_reference(context, &location, &StationTarget::Shop(target.clone()));
                if resolved.is_none() {
                    continue;
                }
            }
            ChapterSkipped::Boss { target, .. } => {
                resolved =
                    check_reference(context, &location, &StationTarget::Boss(target.clone()));
                if resolved.is_none() {
                    continue;
                }
            }
            ChapterSkipped::Bestiary { monster_id, .. } => {
                if monster_by_id(context.data, *monster_id).value.is_none() {
                    push_problem(
                        context,
                        GateSeverity::Reject,
                        &location,
                        format!("skipped[{index}] 引用的怪物 {monster_id} 不在怪物表里。"),
                        Vec::new(),
                    );
                    continue;
                }
            }
            ChapterSkipped::BlueMagic { content_id, .. } => {
                if !context.data.magic.iter().any(|row| row.id == *content_id) {
                    push_problem(
                        context,
                        GateSeverity::Reject,
                        &location,
                        format!("skipped[{index}] 引用的魔法 {content_id} 不在魔法表里。"),
                        Vec::new(),
                    );
                    continue;
                }
            }
        }
        check_skipped_retention(context, &location, skipped, resolved.as_ref());
    }
}

trait SkippedKindLabel {
    fn kind(&self) -> &'static str;
}

impl SkippedKindLabel for ChapterSkipped {
    fn kind(&self) -> &'static str {
        match self {
            Self::Bestiary { .. } => "bestiary",
            Self::BlueMagic { .. } => "blueMagic",
            Self::Hidden { .. } => "hidden",
            Self::Chest { .. } => "chest",
            Self::Shop { .. } => "shop",
            Self::Boss { .. } => "boss",
        }
    }
}

/// Run every data-backed check; `ok` is false only when at least one problem is `退回` (reject).
pub fn check_plan_against_data(
    plan: &ChapterPlan,
    data: &GameData,
    options: GateOptions<'_>,
) -> GateResult {
    let mut context = create_context(plan, data, options);
    for (segment_index, segment) in plan.segments.iter().enumerate() {
        for (station_index, station) in segment.stations.iter().enumerate() {
            check_station(&mut context, segment_index, station_index, station);
        }
        check_segment_prep(&mut context, segment_index);
        check_segment_boss_saves(&mut context, segment_index);
        check_dropped(&mut context, segment_index);
        check_segment_bosses(&mut context, segment_index);
        check_segment_battles(&mut context, segment_index);
    }
    check_growth(&mut context);
    check_fallback(&mut context);
    check_skipped(&mut context);
    check_required_story(&mut context);
    let blocking = context
        .problems
        .iter()
        .filter(|problem| problem.severity == GateSeverity::Reject)
        .count();
    let warnings = context.problems.len() - blocking;
    GateResult {
        ok: blocking == 0,
        problems: context.problems,
        blocking,
        warnings,
    }
}

/// Text used in logs: one Chinese line per problem, candidates after the reason.
pub fn format_gate_problem(problem: &GateProblem) -> String {
    let suffix = if problem.candidates.is_empty() {
        String::new()
    } else {
        format!("；候选：{}", problem.candidates.join("；"))
    };
    format!(
        "{} {}：{}{suffix}",
        problem.severity, problem.where_, problem.reason
    )
}
