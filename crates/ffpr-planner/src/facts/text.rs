//! Chinese text view of a chapter fact sheet, capped at the old 32,000-character prompt budget.
//!
//! Corresponds to `src/planner/facts/text.ts` (`docs/migration-plan.md` §2 principles 2-4 and M7;
//! `docs/rust-plan.md` §2). The opening tells the model to copy the reference objects instead of
//! writing cells or names; the structured data beside this text keeps every row when the tail has
//! to be cut.
//! 11-11 live lesson kept from the old chapter sheet: useful parts (story, bosses, monsters) come
//! before the long per-map list, so a truncation drops map tails rather than the boss list.

use std::collections::{HashMap, HashSet};

use ffpr_data::{PathCondition, TriggerMode};
use indexmap::IndexSet;
use serde::Serialize;

use crate::guide::{code_point_len, code_point_slice};

use super::conditions::{format_path_short, simplify_path};
use super::types::{
    BlueMagicSource, BossFact, ChapterFacts, ChapterMapFacts, ChoiceEventFact, ChoiceQuestionFact,
    ChoiceTrigger, MonsterFact, ShopFact, StoryEventFact,
};

pub const CHAPTER_FACTS_TEXT_LIMIT: usize = 32_000;

fn ref_json<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

fn path_text(paths: &[PathCondition]) -> String {
    let mut texts: IndexSet<String> = IndexSet::new();
    for path in paths {
        let rendered = format_path_short(&simplify_path(path));
        if rendered != "无条件" {
            texts.insert(rendered);
        }
    }
    if texts.is_empty() {
        "无".to_owned()
    } else {
        texts.into_iter().collect::<Vec<_>>().join("；")
    }
}

fn missable_text(missable: Option<bool>) -> &'static str {
    match missable {
        None => "未知",
        Some(true) => "会",
        Some(false) => "不会",
    }
}

fn opened_text(opened: Option<bool>) -> &'static str {
    match opened {
        None => "开没开未知",
        Some(true) => "已开",
        Some(false) => "未开",
    }
}

fn join_or<'a>(parts: &'a [String], sep: &str, fallback: &'a str) -> String {
    if parts.is_empty() {
        fallback.to_owned()
    } else {
        parts.join(sep)
    }
}

fn map_lines(map: &ChapterMapFacts) -> Vec<String> {
    let mut lines = vec![format!(
        "- 地图引用 {} {}",
        ref_json(&map.reference),
        map.name
    )];
    for chest in &map.chests {
        let count_suffix = chest
            .count
            .map_or_else(String::new, |count| format!(" x{count}"));
        lines.push(format!(
            "  - 宝箱引用 {} 内容 {}{count_suffix}；{}；错过：{}",
            ref_json(&chest.reference),
            chest.content_name.as_deref().unwrap_or("未知"),
            opened_text(chest.opened),
            missable_text(chest.missable),
        ));
    }
    for item in &map.hidden_items {
        let count_suffix = item
            .count
            .map_or_else(String::new, |count| format!(" x{count}"));
        let script_suffix = item
            .script
            .as_deref()
            .map_or_else(String::new, |script| format!("；脚本 {script}"));
        lines.push(format!(
            "  - 隐藏道具引用 {} 内容 {}{count_suffix}；{}{script_suffix}",
            ref_json(&item.reference),
            item.content_name.as_deref().unwrap_or("未知"),
            opened_text(item.opened),
        ));
    }
    for shop in &map.shops {
        lines.push(shop_line(shop));
    }
    for point in &map.save_points {
        lines.push(format!(
            "  - 存档点引用 {} {}",
            ref_json(&point.reference),
            point.name
        ));
    }
    for point in &map.restore_points {
        lines.push(format!(
            "  - 回复点引用 {} {}",
            ref_json(&point.reference),
            point.name
        ));
    }
    for door in &map.doors {
        let at = format!("({},{})", door.door.cell[0], door.door.cell[1]);
        if let Some(opener) = door.npc_opener.as_ref() {
            let npc_at = format!("({},{})", opener.npc_cell[0], opener.npc_cell[1]);
            let choice_label = opener
                .choice_text
                .as_deref()
                .map_or_else(String::new, |text| format!("「{text}」"));
            let how = match opener.choice_index {
                None => "对话即可打开".to_owned(),
                Some(choice_index) => format!(
                    "对话，选第 {} 项{choice_label}（choose: {choice_index}）才打开",
                    choice_index + 1
                ),
            };
            lines.push(format!(
                "  - 机关门 {at}「{}」：先和 NPC {}「{}」{npc_at} {how}（脚本 {}）",
                door.door.name,
                ref_json(&opener.npc),
                opener.npc_name,
                opener.script_name,
            ));
            continue;
        }
        let scripts_text = join_or(&door.scripts, "、", "未知");
        let switch_text = match door.switch.as_ref() {
            None => format!("开关未知（脚本 {scripts_text}）"),
            Some(switch_ref) => {
                let name_part = door
                    .switch_name
                    .as_deref()
                    .map_or_else(String::new, |name| format!("「{name}」"));
                let cell_part = door
                    .switch_cell
                    .map_or_else(String::new, |cell| format!("@({},{})", cell[0], cell[1]));
                format!("开关 {}{name_part}{cell_part}", ref_json(switch_ref))
            }
        };
        let label = if door.switch.is_none() {
            "脚本隐藏的实心物件"
        } else {
            "机关门"
        };
        let self_suffix = if door.is_self {
            "（门自身脚本）"
        } else {
            ""
        };
        lines.push(format!(
            "  - {label} {at}「{}」{self_suffix}；{switch_text}；脚本 {scripts_text}",
            door.door.name,
        ));
    }
    lines
}

fn shop_line(shop: &ShopFact) -> String {
    let clerks = if shop.clerks.is_empty() {
        "店员位置未知".to_owned()
    } else {
        shop.clerks
            .iter()
            .map(|clerk| {
                let ref_part = clerk
                    .reference
                    .as_ref()
                    .map_or_else(String::new, |reference| {
                        format!(" 店员引用 {}", ref_json(reference))
                    });
                format!(
                    "{}@({},{}){ref_part}",
                    clerk.name, clerk.cell[0], clerk.cell[1]
                )
            })
            .collect::<Vec<_>>()
            .join("；")
    };
    let goods = if shop.products.is_empty() {
        "没有货品记录".to_owned()
    } else {
        shop.products
            .iter()
            .map(|product| match product.price {
                None => format!("{} 价格未知", product.name),
                Some(price) => format!("{} {price}", product.name),
            })
            .collect::<Vec<_>>()
            .join("、")
    };
    let inn_suffix = if shop.inn { "（旅店）" } else { "" };
    format!(
        "  - 商店引用 {} {}{inn_suffix}；{clerks}；商品：{goods}",
        ref_json(&shop.reference),
        shop.kind,
    )
}

fn trigger_text(trigger: TriggerMode) -> &'static str {
    match trigger {
        TriggerMode::Confirm => "调查（talk/story 站）",
        TriggerMode::Step => "踩上（story 站）",
        TriggerMode::Auto => "自动",
        TriggerMode::Unknown => "未知",
    }
}

fn story_lines(fact: &StoryEventFact) -> Vec<String> {
    let flags = fact
        .flags
        .iter()
        .map(|write| format!("{}[{}]", write.flag, write.index))
        .collect::<Vec<_>>()
        .join("、");
    let target = match fact.reference.as_ref() {
        None => format!("{}（这条没有可直接引用的实体）", fact.event_name),
        Some(reference) => format!("{} {}", ref_json(reference), fact.event_name),
    };
    let effects = if fact.effects.is_empty() {
        "无".to_owned()
    } else {
        fact.effects.join("；")
    };
    vec![
        format!("- 旗标 {flags} 事件 {target}；地图 {}", fact.map_id),
        format!("  触发：{}", trigger_text(fact.trigger)),
        format!("  前置：{}", path_text(&fact.prerequisites)),
        format!("  效果：{effects}"),
    ]
}

fn question_text_of(question: &ChoiceQuestionFact) -> String {
    let raw = match question.question.as_deref() {
        Some(text) => text.to_owned(),
        None => match question.question_key.as_deref() {
            None => "没有前置消息".to_owned(),
            Some(key) => format!("消息 {key} 未读"),
        },
    };
    raw.replace("\\n", " / ")
        .replace("\r\n", " / ")
        .replace('\n', " / ")
}

fn options_text_of(question: &ChoiceQuestionFact) -> String {
    if !question.options.is_empty() {
        return question
            .options
            .iter()
            .enumerate()
            .map(|(index, label)| format!("{index}「{label}」"))
            .collect::<Vec<_>>()
            .join("、");
    }
    format!("{} 项（文字未读）", question.option_count)
}

fn choice_lines(fact: &ChoiceEventFact) -> Vec<String> {
    let target = match fact.reference.as_ref() {
        None => "（没有可直接引用的实体）".to_owned(),
        Some(reference) => ref_json(reference),
    };
    let trigger = match fact.trigger {
        ChoiceTrigger::Step => "踩上",
        ChoiceTrigger::Confirm => "调查",
    };
    if fact.questions.len() == 1
        && let Some(first) = fact.questions.first()
    {
        let options = if !first.options.is_empty() {
            format!("；选项：{}", options_text_of(first))
        } else {
            String::new()
        };
        return vec![format!(
            "- 选项事件 {target} {}；触发：{trigger}；问题：{}{options}",
            fact.event_name,
            question_text_of(first),
        )];
    }
    let max_round = fact
        .questions
        .iter()
        .fold(0_i64, |best, question| best.max(question.round));
    if max_round == 0 {
        let mut lines = Vec::with_capacity(1 + fact.questions.len());
        lines.push(format!(
            "- 选项事件 {target} {}；触发：{trigger}；共 {} 个问题，按剧情进度只会问其中一个（写一个 choose 站）",
            fact.event_name,
            fact.questions.len(),
        ));
        for question in &fact.questions {
            lines.push(format!(
                "  - {}；选项：{}",
                question_text_of(question),
                options_text_of(question),
            ));
        }
        return lines;
    }
    let mut round_counts: HashMap<i64, usize> = HashMap::new();
    for question in &fact.questions {
        *round_counts.entry(question.round).or_insert(0) += 1;
    }
    let mut lines = Vec::with_capacity(1 + fact.questions.len());
    lines.push(format!(
        "- 选项事件 {target} {}；触发：{trigger}；最多连问 {} 个问题：后一问在答完前一问后、条件满足时才出现；每个出现的问题一个 choose 站，同一事件按顺序连着写",
        fact.event_name,
        max_round + 1,
    ));
    for question in &fact.questions {
        let multiple_in_round = round_counts.get(&question.round).copied().unwrap_or(0) > 1;
        let label = if multiple_in_round {
            format!("第 {} 问（按条件其一）", question.round + 1)
        } else {
            format!("第 {} 问", question.round + 1)
        };
        lines.push(format!(
            "  - {label}：{}；选项：{}",
            question_text_of(question),
            options_text_of(question),
        ));
    }
    lines
}

fn boss_lines(boss: &BossFact) -> Vec<String> {
    let event = match boss.event.as_ref() {
        None => format!("{}（无实体引用）", boss.event_name),
        Some(reference) => format!("{} {}", ref_json(reference), boss.event_name),
    };
    let names = if boss.monster_names.is_empty() {
        format!(
            "怪物未知（遇敌组 {} 没有编组数据）",
            boss.reference.group_id
        )
    } else {
        boss.monster_names.join("、")
    };
    let save_points = if boss.nearby_save_points.is_empty() {
        "附近没有存档点".to_owned()
    } else {
        boss.nearby_save_points
            .iter()
            .map(|point| ref_json(&point.reference))
            .collect::<Vec<_>>()
            .join("、")
    };
    let mut lines = vec![
        format!(
            "- 首领引用 {} {names}；地图 {}",
            ref_json(&boss.reference),
            boss.map_id
        ),
        format!("  事件：{event}"),
        format!(
            "  触发：可触发 {}；战斗 {}",
            format_path_short(&simplify_path(&boss.availability)),
            format_path_short(&simplify_path(&boss.trigger)),
        ),
        format!("  首领前存档点引用：{save_points}"),
    ];
    if let Some(note) = boss.guide_note.as_deref() {
        lines.push(format!(
            "  攻略：{note}（来源：{}）",
            boss.guide_source.as_deref().unwrap_or("攻略")
        ));
    }
    lines
}

fn monster_line(monster: &MonsterFact) -> String {
    let blue = match monster.blue_magic.as_ref() {
        None => "青魔法未知".to_owned(),
        Some(bm) if bm.names.is_empty() => "没有青魔法".to_owned(),
        Some(bm) => {
            let source = match bm.source {
                BlueMagicSource::Data => "游戏数据",
                BlueMagicSource::Guide => "攻略",
            };
            format!("青魔法 {}（来源：{source}）", bm.names.join("、"))
        }
    };
    let book = match monster.book_id {
        None => "图鉴未知".to_owned(),
        Some(id) => format!("图鉴 #{id}"),
    };
    let world = if monster.world_encounters.is_empty() {
        String::new()
    } else {
        let sites = monster
            .world_encounters
            .iter()
            .map(|site| {
                format!(
                    "{}（代表格 {},{}）",
                    site.area_id, site.cell[0], site.cell[1]
                )
            })
            .collect::<Vec<_>>()
            .join("、");
        format!("；世界地图遇敌区 {sites}")
    };
    let maps = if monster.maps.is_empty() {
        "未知".to_owned()
    } else {
        monster
            .maps
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join("、")
    };
    let groups = if monster.group_ids.is_empty() {
        "未知".to_owned()
    } else {
        monster
            .group_ids
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join("、")
    };
    format!(
        "- {book} {}；地图 {maps}；遇敌组 {groups}；{blue}；错过：{}{world}",
        monster.name,
        missable_text(monster.missable),
    )
}

/// The Chinese sheet with the default [`CHAPTER_FACTS_TEXT_LIMIT`] budget.
pub fn chapter_facts_text(facts: &ChapterFacts) -> String {
    chapter_facts_text_with_limit(facts, CHAPTER_FACTS_TEXT_LIMIT)
}

/// The Chinese sheet; `limit` exists so tests can prove the truncation rule without 32k rows.
pub fn chapter_facts_text_with_limit(facts: &ChapterFacts, limit: usize) -> String {
    let mut shop_ids = HashSet::new();
    for map in &facts.maps {
        for shop in &map.shops {
            shop_ids.insert(shop.reference.shop_id);
        }
    }
    let mut lines = vec![
        format!(
            "第 {} 章事实单：{}（攻略第 {}–{} 节）",
            facts.chapter, facts.title, facts.from, facts.to
        ),
        "计划里用下面的引用键（JSON 里的 kind 和编号）；不要自己写格子或名字，格子由执行器按引用查。"
            .to_owned(),
        format!(
            "数据：地图 {} 张；剧情事件 {} 条；选项事件 {} 条；首领 {} 个；商店 {} 家；怪物 {} 种。",
            facts.maps.len(),
            facts.story.len(),
            facts.choices.len(),
            facts.bosses.len(),
            shop_ids.len(),
            facts.monsters.len(),
        ),
        "### 剧情事件（按故事旗标先后）".to_owned(),
    ];
    if facts.story.is_empty() {
        lines.push("- 没有可以按旗标排序的剧情事件。".to_owned());
    }
    for fact in &facts.story {
        lines.extend(story_lines(fact));
    }

    lines.push(format!(
        "### 本章收尾事件候选（{} 个）",
        facts.completion_candidates.len()
    ));
    lines.push("- 从下面选一个最靠后的主线事件，把它的引用原样写进章计划的 endEvent。".to_owned());
    if facts.completion_candidates.is_empty() {
        lines.push("- 没有可作 endEvent 的实体事件。".to_owned());
    }
    for fact in &facts.completion_candidates {
        if let Some(reference) = fact.reference.as_ref() {
            lines.push(format!(
                "- endEvent {} {}",
                ref_json(reference),
                fact.event_name
            ));
            lines.push(format!("  前置：{}", path_text(&fact.prerequisites)));
        }
    }

    lines.push(format!(
        "### 选项事件（{} 个，含非主线）",
        facts.choices.len()
    ));
    if facts.choices.is_empty() {
        lines.push("- 本章地图没有识别到踩格或调查选项事件。".to_owned());
    }
    for fact in &facts.choices {
        lines.extend(choice_lines(fact));
    }

    lines.push(format!("### 首领（{} 个）", facts.bosses.len()));
    if facts.bosses.is_empty() {
        lines.push("- 本章没有识别到首领战。".to_owned());
    }
    for boss in &facts.bosses {
        lines.extend(boss_lines(boss));
    }

    lines.push(format!("### 怪物（{} 种）", facts.monsters.len()));
    if facts.monsters.is_empty() {
        lines.push("- 本章地图没有遇敌记录。".to_owned());
    }
    for monster in &facts.monsters {
        lines.push(monster_line(monster));
    }

    lines.push(format!("### 地图（{} 张）", facts.maps.len()));
    if facts.maps.is_empty() {
        lines.push("- 没有可选地图。".to_owned());
    }
    for map in &facts.maps {
        lines.extend(map_lines(map));
    }

    if !facts.notes.is_empty() {
        lines.push("### 数据缺口与说明".to_owned());
        for note in &facts.notes {
            lines.push(format!("- {note}"));
        }
    }

    let text = lines.join("\n");
    if code_point_len(&text) <= limit {
        return text;
    }
    let suffix = "\n…(事实单太长，后面省略；完整内容见结构化数据)";
    let suffix_len = code_point_len(suffix);
    if limit <= suffix_len {
        return code_point_slice(suffix, 0, Some(limit)).to_owned();
    }
    format!(
        "{}{suffix}",
        code_point_slice(&text, 0, Some(limit - suffix_len))
    )
}
