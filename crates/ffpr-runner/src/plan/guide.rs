//! Model-facing chapter-plan structure guide. The station action and enum values are the single
//! source used by both this text and structural validation, so adding an action cannot silently
//! leave the submit tool undocumented. The example is structural only; references come from facts.
//!
//! Corresponds to `src/runner/plan/guide.ts` (`docs/rust-plan.md` §2).

use std::sync::OnceLock;

use super::types::{
    ChapterBossLostFallback, ChapterFallback, ChapterPlan, ChestReference, EventReference,
    PlanEquipMode, PlanPrep, PlanStation, PlanStationAction, ReferenceKind, SegmentPlan,
    StationTarget,
};

/// Documentation entry for one station action, shared by the guide text and structural validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanStationActionGuide {
    pub action: PlanStationAction,
    pub targets: &'static [ReferenceKind],
    pub meaning: &'static str,
    pub fields: &'static str,
}

/// Authoritative list of station actions, their allowed target kinds, Chinese meanings, and
/// required fields.
pub const PLAN_STATION_ACTIONS: [PlanStationActionGuide; 10] = [
    PlanStationActionGuide {
        action: PlanStationAction::Story,
        targets: &[ReferenceKind::Event],
        meaning: "触发剧情事件",
        fields: "无额外必填字段",
    },
    PlanStationActionGuide {
        action: PlanStationAction::Open,
        targets: &[
            ReferenceKind::Chest,
            ReferenceKind::HiddenItem,
            ReferenceKind::Event,
        ],
        meaning: "开宝箱、取隐藏道具或开事件",
        fields: "无额外必填字段",
    },
    PlanStationActionGuide {
        action: PlanStationAction::Move,
        targets: &[ReferenceKind::Map, ReferenceKind::Exit],
        meaning: "移动到地图或出口",
        fields: "无额外必填字段",
    },
    PlanStationActionGuide {
        action: PlanStationAction::Grind,
        targets: &[ReferenceKind::Map],
        meaning: "在地图刷怪",
        fields: "until 必填；至少写 bestiary、blueMagic、battles、minutes 一项；bestiary 写图鉴号 bookId",
    },
    PlanStationActionGuide {
        action: PlanStationAction::Heal,
        targets: &[
            ReferenceKind::RestorePoint,
            ReferenceKind::Shop,
            ReferenceKind::Event,
        ],
        meaning: "在回复点、旅店或事件回复",
        fields: "无额外必填字段",
    },
    PlanStationActionGuide {
        action: PlanStationAction::Save,
        targets: &[ReferenceKind::SavePoint, ReferenceKind::Map],
        meaning: "在存档点或地图存档",
        fields: "无额外必填字段",
    },
    PlanStationActionGuide {
        action: PlanStationAction::Talk,
        targets: &[ReferenceKind::Npc, ReferenceKind::Event],
        meaning: "与 NPC 或事件交互",
        fields: "无额外必填字段",
    },
    PlanStationActionGuide {
        action: PlanStationAction::Buy,
        targets: &[ReferenceKind::Shop],
        meaning: "在商店购买",
        fields: "items 必填且非空：[{item:非空字符串,count:正整数}]",
    },
    PlanStationActionGuide {
        action: PlanStationAction::Choose,
        targets: &[ReferenceKind::Npc, ReferenceKind::Event],
        meaning: "回答剧情选项",
        fields: "choose 必填：0 开始的选项序号或非空选项文字",
    },
    PlanStationActionGuide {
        action: PlanStationAction::Boss,
        targets: &[ReferenceKind::Boss],
        meaning: "进入指定遇敌组的首领战",
        fields: "无额外必填字段",
    },
];

/// Wire names of every station action in [`PLAN_STATION_ACTIONS`] order.
pub const PLAN_STATION_ACTION_NAMES: [&str; 10] = [
    "story", "open", "move", "grind", "heal", "save", "talk", "buy", "choose", "boss",
];

/// Wire names of every game-data reference kind (`StationTarget["kind"]`).
pub const PLAN_REFERENCE_KINDS: [&str; 10] = [
    "map",
    "event",
    "npc",
    "chest",
    "hiddenItem",
    "shop",
    "boss",
    "exit",
    "savePoint",
    "restorePoint",
];

/// Wire values for `PlanPrep.equip`.
pub const PLAN_EQUIP_MODES: [&str; 2] = ["optimize", "keep"];

/// Wire values for `PlanPrep.rows[].row`.
pub const PLAN_ROW_MODES: [&str; 2] = ["front", "back"];

/// Wire values for `PlanTurnBack.then`.
pub const PLAN_TURN_BACK_THENS: [&str; 1] = ["heal-and-continue"];

/// Wire values for `ChapterSkipped.kind`.
pub const PLAN_SKIPPED_KINDS: [&str; 6] =
    ["bestiary", "blueMagic", "hidden", "chest", "shop", "boss"];

/// Minimal structural one-segment, two-station example matching `MINIMAL_CHAPTER_PLAN_EXAMPLE`.
pub fn minimal_chapter_plan_example() -> ChapterPlan {
    ChapterPlan {
        version: 2,
        chapter: 1,
        goal: "完成示例剧情并取得示例宝箱".to_owned(),
        end_event: Some(EventReference {
            map_id: 101,
            file: "ev_example.json".to_owned(),
            entity_id: 1,
            name: None,
        }),
        segments: vec![SegmentPlan {
            version: 2,
            index: 0,
            section: "示例段".to_owned(),
            goal: "触发示例剧情，再打开示例宝箱".to_owned(),
            prep: PlanPrep {
                jobs: Vec::new(),
                equip: PlanEquipMode::Keep,
                buy: Vec::new(),
                rows: Vec::new(),
            },
            stations: vec![
                PlanStation {
                    index: 0,
                    target: StationTarget::Event(EventReference {
                        map_id: 101,
                        file: "ev_example.json".to_owned(),
                        entity_id: 1,
                        name: None,
                    }),
                    do_action: PlanStationAction::Story,
                    why: None,
                    choose: None,
                    until: None,
                    items: None,
                    optional: None,
                    book: None,
                },
                PlanStation {
                    index: 1,
                    target: StationTarget::Chest(ChestReference {
                        map_id: 101,
                        flag_id: 10,
                        name: None,
                    }),
                    do_action: PlanStationAction::Open,
                    why: None,
                    choose: None,
                    until: None,
                    items: None,
                    optional: None,
                    book: None,
                },
            ],
            battle: Vec::new(),
            bosses: Vec::new(),
            turn_back: Vec::new(),
            notes: None,
            dropped: None,
        }],
        growth: Vec::new(),
        fallback: ChapterFallback {
            retries: 1,
            boss_lost: ChapterBossLostFallback {
                levels: 1,
                where_map: None,
                tries: 1,
            },
            skip_optional: true,
            heal_below_pct: 30.0,
        },
        skipped: None,
        notes: None,
    }
}

fn build_chapter_plan_structure_guide() -> String {
    let action_text = PLAN_STATION_ACTIONS
        .iter()
        .map(|entry| {
            let targets = entry
                .targets
                .iter()
                .map(|kind| kind.as_str())
                .collect::<Vec<_>>()
                .join("、");
            format!(
                "- {}：{}；target.kind 只能是 {}；{}。",
                entry.action.as_str(),
                entry.meaning,
                targets,
                entry.fields
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    // Infallible: `minimal_chapter_plan_example()` contains only finite numbers and plain strings.
    let example_text = serde_json::to_string_pretty(&minimal_chapter_plan_example())
        .unwrap_or_else(|_| "{}".to_owned());

    format!(
        "ChapterPlan v2 结构（? 表示可选；可空数组没有内容就写 []，不要省略或写 null）：\n\
- 章：必填 version:2、chapter:正整数、goal:非空字符串、endEvent:event 引用、segments:非空数组、growth:数组、fallback:对象；可选 notes:字符串、skipped:数组。\n\
- 每段：必填 version:2、index:从 0 连续编号、section/goal:非空字符串、prep:对象、stations/battle/bosses/turnBack:数组；可选 notes:字符串、dropped:数组（每项必填 target、do、why）。\n\
- 每站：必填 index:从 0 连续编号、target:引用对象、do:下表动作；可选 why:字符串、optional:布尔值、book:{{section:非空字符串,index:0 以上整数}}。choose/until/items 只供对应动作使用。\n\
- prep：必填 jobs/equip/buy/rows。equip={}；jobs 每项必填 member/job:非空字符串，可选 abilities:非空字符串数组；buy 每项必填 item:非空字符串、count:正整数、shop:shop 引用，可选 clerk:npc 引用；rows 每项必填 member:非空字符串、row={}。\n\
- battle 每项：必填 maps:地图号数组（[] 表示全段）、tables:1–3 套规则表。bosses 每项：必填 target:boss 引用、healFirst:布尔值、saveFirst:savePoint 引用或 null、tables:1–3 套规则表；可选 notes:字符串。\n\
- 规则表 Strategy：必填 version:2、roles:对象、reactions/phases/rules:数组；可选 summary:字符串。普通规则必填 who/do:非空字符串，可选 if/to/once/note/itemId/magicId；reaction 另需 on；phase 必填 name/rules，可选 when/note。phases 和 rules 不能同时非空。最小普攻表：{{version:2,roles:{{}},reactions:[],phases:[],rules:[{{who:\"all\",do:\"攻击\"}}]}}。\n\
- turnBack 每项：必填 when、then={}。when 写「左值 比较符 数字」；左值只能是 party.lowest_hp_pct、party.mp_pct、party.dead 或 item.道具名，比较符为 <=、>=、==、!=、<、>，例如 party.lowest_hp_pct < 30。它只用于回头治疗，不能写 station-error 或跳过失败站。\n\
- growth 每项：必填 before:段下标、where:map 引用、why:非空字符串、maxMinutes:正数，另至少写 level/gil 一个正整数目标。fallback 必填 retries:0–3、skipOptional:布尔值、healBelowPct:10–60、bossLost:{{levels:正整数,where:map 引用或 null,tries:0–3}}。\n\
- skipped 每项：必填 kind（{}）、why；bestiary 另需 monsterId，blueMagic 另需 contentId，hidden/chest/shop/boss 另需对应 target；bestiary/blueMagic 可选 name。\n\
- 引用都可带 name 供显示：map={{kind,mapId}}；event/npc={{kind,mapId,file:不带路径的 .json 文件名,entityId}}；chest={{kind,mapId,flagId}}；shop={{kind,shopId}}；boss={{kind,groupId}}；exit/savePoint/restorePoint={{kind,mapId,cell:[x,y]}}，exit 可选 toMap/toPoint；hiddenItem={{kind,mapId,flagId}} 或 {{kind,mapId,cell:[x,y],contentId?}}，flagId/cell 恰写一个。编号从事实单原样抄。\n\
\n\
站.do 合法值、含义和 target 限制：\n\
{}\n\
\n\
最小完整示例（一段两站；编号仅示意，实际引用必须换成本章事实单里的值）：\n\
{}",
        PLAN_EQUIP_MODES.join(" 或 "),
        PLAN_ROW_MODES.join(" 或 "),
        PLAN_TURN_BACK_THENS.join("、"),
        PLAN_SKIPPED_KINDS.join("、"),
        action_text,
        example_text
    )
}

/// Kept in the submit tool itself so structural errors can point to an always-visible contract.
///
/// Mirrors `CHAPTER_PLAN_STRUCTURE_GUIDE` in `src/runner/plan/guide.ts` byte-for-byte.
pub fn chapter_plan_structure_guide() -> &'static str {
    static GUIDE: OnceLock<String> = OnceLock::new();
    GUIDE.get_or_init(build_chapter_plan_structure_guide)
}

#[cfg(test)]
mod tests {
    use super::{
        PLAN_STATION_ACTION_NAMES, PLAN_STATION_ACTIONS, chapter_plan_structure_guide,
        minimal_chapter_plan_example,
    };

    #[test]
    fn guide_action_names_stay_aligned_with_action_entries() {
        let derived: Vec<&str> = PLAN_STATION_ACTIONS
            .iter()
            .map(|entry| entry.action.as_str())
            .collect();
        assert_eq!(derived.as_slice(), &PLAN_STATION_ACTION_NAMES);
    }

    #[test]
    fn chapter_plan_structure_guide_matches_ts_exact_length_and_example() {
        let guide = chapter_plan_structure_guide();
        assert_eq!(guide.len(), 5452);
        assert_eq!(guide.encode_utf16().count(), 3766);
        let example = serde_json::to_string_pretty(&minimal_chapter_plan_example())
            .expect("serialize minimal example");
        assert!(guide.ends_with(&example));
    }
}
