//! Skipped-target warnings for the submit gate. A skip is a deliberate choice, but a boss, a
//! boss-only bestiary/blue-magic entry, or a treasure that is the item's only source cannot be
//! obtained later. Data that cannot answer (no move rows, no treasure table) is `无法确认`.
//!
//! Corresponds to `src/planner/gate/skipped.ts`.

use ffpr_data::{GameData, monster_by_id};
use ffpr_runner::plan::ChapterSkipped;

use super::context::{GateContext, GateLocation, push_problem};
use super::reference::{ResolvedReference, cell_text};
use super::types::GateSeverity;

fn item_sources(data: &GameData, content_id: i64) -> i64 {
    let treasures = data
        .treasures
        .iter()
        .filter(|row| row.content_id == Some(content_id))
        .count() as i64;
    let products = data
        .shops
        .iter()
        .filter(|shop| {
            shop.products
                .iter()
                .any(|product| product.item_id == Some(content_id))
        })
        .count() as i64;
    treasures + products
}

fn chest_or_hidden_warning(
    context: &mut GateContext<'_>,
    location: &GateLocation,
    resolved: &ResolvedReference,
    label: &str,
) {
    let content_id = resolved
        .chest
        .as_ref()
        .map(|chest| chest.content_id)
        .or_else(|| resolved.hidden_item.as_ref().map(|item| item.content_id));
    let Some(content_id) = content_id else {
        push_problem(
            context,
            GateSeverity::Warning,
            location,
            format!("无法确认：{label}没有道具内容编号。"),
            Vec::new(),
        );
        return;
    };
    let sources = item_sources(context.data, content_id);
    if sources == 0 {
        push_problem(
            context,
            GateSeverity::Warning,
            location,
            format!(
                "无法确认：道具 {content_id} 在宝箱/隐藏道具/商店表里都没有来源，判断不了是否还能再拿。"
            ),
            Vec::new(),
        );
        return;
    }
    if sources == 1 {
        let cell = match resolved.cell {
            Some(cell) => cell_text(cell),
            None => "未知格".to_owned(),
        };
        push_problem(
            context,
            GateSeverity::Warning,
            location,
            format!("跳过的是道具 {content_id} 的唯一来源（{label} {cell}），以后不可再获得。"),
            Vec::new(),
        );
    }
}

/// Warn when a skipped row is one-time; do not reject, because skipping is allowed.
pub fn check_skipped_retention(
    context: &mut GateContext<'_>,
    location: &GateLocation,
    skipped: &ChapterSkipped,
    resolved: Option<&ResolvedReference>,
) {
    match skipped {
        ChapterSkipped::Boss { target, .. } => {
            let name = target
                .name
                .clone()
                .unwrap_or_else(|| target.group_id.to_string());
            push_problem(
                context,
                GateSeverity::Warning,
                location,
                format!("跳过首领「{name}」；首领战通常只打一次，打不到就不可再获得。"),
                Vec::new(),
            );
        }
        ChapterSkipped::Shop { .. } => {}
        ChapterSkipped::Bestiary { monster_id, .. } => {
            let monster = monster_by_id(context.data, *monster_id);
            let Some(monster) = monster.value else {
                push_problem(
                    context,
                    GateSeverity::Warning,
                    location,
                    format!("无法确认：怪物 {monster_id} 不在怪物表里，判断不了图鉴是否还能补。"),
                    Vec::new(),
                );
                return;
            };
            if monster.boss == Some(true) {
                push_problem(
                    context,
                    GateSeverity::Warning,
                    location,
                    format!(
                        "跳过图鉴 {monster_id}「{}」；它是首领，错过就不可再获得。",
                        monster.name.unwrap_or_default()
                    ),
                    Vec::new(),
                );
            }
        }
        ChapterSkipped::BlueMagic { content_id, .. } => {
            let spell = context.data.magic.iter().find(|row| row.id == *content_id);
            let Some(spell) = spell else {
                push_problem(
                    context,
                    GateSeverity::Warning,
                    location,
                    format!("无法确认：魔法 {content_id} 不在魔法表里。"),
                    Vec::new(),
                );
                return;
            };
            let teachers: Vec<&ffpr_data::MonsterRow> = context
                .data
                .monsters
                .iter()
                .filter(|monster| {
                    monster
                        .moves
                        .as_deref()
                        .unwrap_or(&[])
                        .iter()
                        .any(|movement| {
                            movement.blue_magic == Some(true)
                                && movement.ability_id == Some(*content_id)
                        })
                })
                .collect();
            if teachers.is_empty() {
                push_problem(
                    context,
                    GateSeverity::Warning,
                    location,
                    format!("无法确认：没有怪物招式标出青魔法 {content_id}，判断不了是否还能学。"),
                    Vec::new(),
                );
                return;
            }
            if teachers.iter().all(|monster| monster.boss == Some(true)) {
                let names: Vec<String> = teachers
                    .iter()
                    .map(|monster| {
                        monster
                            .name
                            .clone()
                            .unwrap_or_else(|| monster.id.to_string())
                    })
                    .collect();
                push_problem(
                    context,
                    GateSeverity::Warning,
                    location,
                    format!(
                        "跳过青魔法 {content_id}「{}」；只有首领（{}）教它，错过就不可再获得。",
                        spell.name.clone().unwrap_or_default(),
                        names.join("、")
                    ),
                    Vec::new(),
                );
            }
        }
        ChapterSkipped::Chest { .. } | ChapterSkipped::Hidden { .. } => {
            let Some(resolved) = resolved else {
                push_problem(
                    context,
                    GateSeverity::Warning,
                    location,
                    "无法确认：跳过项没有解析出宝箱或隐藏道具。".to_owned(),
                    Vec::new(),
                );
                return;
            };
            let label = match skipped {
                ChapterSkipped::Chest { .. } => "宝箱",
                _ => "隐藏道具",
            };
            chest_or_hidden_warning(context, location, resolved, label);
        }
    }
}
