//! Resolve chapter-plan references through `data/query` and build candidate lists for problems.
//! Every lookup demands one unique row: zero rows and several rows are both reported, and no
//! closest or first row is ever selected (`docs/migration-plan.md` §2 principle 4).
//!
//! Corresponds to `src/planner/gate/reference.ts`.

use ffpr_data::{
    EncounterGroup, EncounterScope, FlagGraph, GameData, GameMap, MapChest, MapEvent,
    MapHiddenItem, MapNpc, ScriptEffectPayload, ShopDetails, boss_group_by_id, chest_by_flag,
    encounter_group_by_id, event_by_id, exit_at, hidden_item_at, hidden_item_by_flag, map_by_id,
    npc_by_id, restore_point_at, save_point_at, shop_by_id,
};
use ffpr_runner::plan::{PlanCell, StationTarget};

/// One resolved station target with every query row the checks need.
#[derive(Debug, Clone)]
pub struct ResolvedReference {
    pub target: StationTarget,
    pub map: Option<GameMap>,
    pub cell: Option<PlanCell>,
    pub event: Option<MapEvent>,
    pub npc: Option<MapNpc>,
    pub chest: Option<MapChest>,
    pub hidden_item: Option<MapHiddenItem>,
    pub shop: Option<ShopDetails>,
    pub boss: Option<EncounterGroup>,
}

/// Resolution result plus the query module's Chinese explanation when missing.
#[derive(Debug, Clone)]
pub struct ReferenceResolution {
    pub value: Option<ResolvedReference>,
    pub reason: String,
}

const MAX_CANDIDATES: usize = 6;

fn empty(target: &StationTarget) -> ResolvedReference {
    ResolvedReference {
        target: target.clone(),
        map: None,
        cell: None,
        event: None,
        npc: None,
        chest: None,
        hidden_item: None,
        shop: None,
        boss: None,
    }
}

/// Formats a grid cell as `(x,y)`.
pub fn cell_text(cell: PlanCell) -> String {
    format!("({},{})", cell[0], cell[1])
}

/// Chinese label of a station target.
pub fn reference_label(target: &StationTarget) -> String {
    match target {
        StationTarget::Map(target) => format!("地图 {}", target.map_id),
        StationTarget::Event(target) => format!("事件 {}#{}", target.file, target.entity_id),
        StationTarget::Npc(target) => format!("NPC {}#{}", target.file, target.entity_id),
        StationTarget::Chest(target) => {
            format!("宝箱 地图 {} 旗标 {}", target.map_id, target.flag_id)
        }
        StationTarget::HiddenItem(target) => {
            if let Some(flag_id) = target.flag_id {
                format!("隐藏道具 地图 {} 旗标 {flag_id}", target.map_id)
            } else {
                let cell = match target.cell {
                    Some(cell) => cell_text(cell),
                    None => "未知格".to_owned(),
                };
                format!("隐藏道具 地图 {} {cell}", target.map_id)
            }
        }
        StationTarget::Shop(target) => format!("商店 {}", target.shop_id),
        StationTarget::Boss(target) => format!("遇敌组 {}", target.group_id),
        StationTarget::Exit(target) => {
            format!("出口 地图 {} {}", target.map_id, cell_text(target.cell))
        }
        StationTarget::SavePoint(target) => {
            format!("存档点 地图 {} {}", target.map_id, cell_text(target.cell))
        }
        StationTarget::RestorePoint(target) => {
            format!("回复点 地图 {} {}", target.map_id, cell_text(target.cell))
        }
    }
}

/// Resolve one station target; the returned reason is the query module's Chinese explanation.
pub fn resolve_reference(
    data: &GameData,
    target: &StationTarget,
    graph: Option<&FlagGraph>,
) -> ReferenceResolution {
    match target {
        StationTarget::Map(target) => {
            let map = map_by_id(data, target.map_id);
            if map.value.is_none() {
                return ReferenceResolution {
                    value: None,
                    reason: map.reason.unwrap_or_else(|| "地图不存在。".to_owned()),
                };
            }
            let station_target = StationTarget::Map(target.clone());
            let mut resolved = empty(&station_target);
            resolved.map = map.value;
            ReferenceResolution {
                value: Some(resolved),
                reason: String::new(),
            }
        }
        StationTarget::Event(target) => {
            let event = event_by_id(data, target.map_id, &target.file, target.entity_id);
            if event.value.is_none() {
                return ReferenceResolution {
                    value: None,
                    reason: event.reason.unwrap_or_else(|| "事件不存在。".to_owned()),
                };
            }
            let event_row = event.value;
            let station_target = StationTarget::Event(target.clone());
            let mut resolved = empty(&station_target);
            resolved.map = map_by_id(data, target.map_id).value;
            resolved.cell = event_row.as_ref().and_then(|row| row.cell);
            resolved.event = event_row;
            ReferenceResolution {
                value: Some(resolved),
                reason: String::new(),
            }
        }
        StationTarget::Npc(target) => {
            let npc = npc_by_id(data, target.map_id, &target.file, target.entity_id);
            if npc.value.is_none() {
                return ReferenceResolution {
                    value: None,
                    reason: npc.reason.unwrap_or_else(|| "NPC 不存在。".to_owned()),
                };
            }
            let npc_row = npc.value;
            let station_target = StationTarget::Npc(target.clone());
            let mut resolved = empty(&station_target);
            resolved.map = map_by_id(data, target.map_id).value;
            resolved.cell = npc_row.as_ref().map(|row| row.cell);
            resolved.npc = npc_row;
            ReferenceResolution {
                value: Some(resolved),
                reason: String::new(),
            }
        }
        StationTarget::Chest(target) => {
            let chest = chest_by_flag(data, target.map_id, target.flag_id);
            if chest.value.is_none() {
                return ReferenceResolution {
                    value: None,
                    reason: chest.reason.unwrap_or_else(|| "宝箱不存在。".to_owned()),
                };
            }
            let chest_row = chest.value;
            let station_target = StationTarget::Chest(target.clone());
            let mut resolved = empty(&station_target);
            resolved.map = map_by_id(data, target.map_id).value;
            resolved.cell = chest_row.as_ref().map(|row| row.cell);
            resolved.chest = chest_row;
            ReferenceResolution {
                value: Some(resolved),
                reason: String::new(),
            }
        }
        StationTarget::HiddenItem(target) => {
            if target.flag_id.is_none() && target.cell.is_none() {
                return ReferenceResolution {
                    value: None,
                    reason: "隐藏道具引用既没有 flagId 也没有 cell。".to_owned(),
                };
            }
            let hidden = if let Some(flag_id) = target.flag_id {
                hidden_item_by_flag(data, target.map_id, flag_id)
            } else {
                hidden_item_at(
                    data,
                    target.map_id,
                    target.cell.unwrap_or([0, 0]),
                    target.content_id,
                )
            };
            if hidden.value.is_none() {
                return ReferenceResolution {
                    value: None,
                    reason: hidden
                        .reason
                        .unwrap_or_else(|| "隐藏道具不存在。".to_owned()),
                };
            }
            let hidden_row = hidden.value;
            let station_target = StationTarget::HiddenItem(target.clone());
            let mut resolved = empty(&station_target);
            resolved.map = map_by_id(data, target.map_id).value;
            resolved.cell = hidden_row.as_ref().map(|row| row.cell);
            resolved.hidden_item = hidden_row;
            ReferenceResolution {
                value: Some(resolved),
                reason: String::new(),
            }
        }
        StationTarget::Shop(target) => {
            let shop = shop_by_id(data, target.shop_id);
            if shop.value.is_none() {
                return ReferenceResolution {
                    value: None,
                    reason: shop.reason.unwrap_or_else(|| "商店不存在。".to_owned()),
                };
            }
            let station_target = StationTarget::Shop(target.clone());
            let mut resolved = empty(&station_target);
            resolved.shop = shop.value;
            ReferenceResolution {
                value: Some(resolved),
                reason: String::new(),
            }
        }
        StationTarget::Boss(target) => {
            // Without a graph the EncountBoss origin cannot be known; resolve the group itself so
            // the boss check can still give its `没有提供旗标图` warning instead of a false rejection.
            let boss = match graph {
                None => encounter_group_by_id(data, target.group_id, None),
                Some(graph) => boss_group_by_id(data, target.group_id, Some(graph)),
            };
            if boss.value.is_none() {
                return ReferenceResolution {
                    value: None,
                    reason: boss
                        .reason
                        .unwrap_or_else(|| format!("没有找到遇敌组 {}。", target.group_id)),
                };
            }
            let station_target = StationTarget::Boss(target.clone());
            let mut resolved = empty(&station_target);
            resolved.boss = boss.value;
            ReferenceResolution {
                value: Some(resolved),
                reason: String::new(),
            }
        }
        StationTarget::Exit(target) => {
            let exit = exit_at(
                data,
                target.map_id,
                target.cell,
                target.to_map,
                target.to_point,
            );
            if exit.value.is_none() {
                return ReferenceResolution {
                    value: None,
                    reason: exit.reason.unwrap_or_else(|| "出口不存在。".to_owned()),
                };
            }
            let exit_row = exit.value;
            let station_target = StationTarget::Exit(target.clone());
            let mut resolved = empty(&station_target);
            resolved.map = map_by_id(data, target.map_id).value;
            resolved.cell = exit_row.as_ref().map(|row| row.cell);
            ReferenceResolution {
                value: Some(resolved),
                reason: String::new(),
            }
        }
        StationTarget::SavePoint(target) => {
            let point = save_point_at(data, target.map_id, target.cell);
            if point.value.is_none() {
                return ReferenceResolution {
                    value: None,
                    reason: point.reason.unwrap_or_else(|| "存档点不存在。".to_owned()),
                };
            }
            let point_row = point.value;
            let station_target = StationTarget::SavePoint(target.clone());
            let mut resolved = empty(&station_target);
            // 12-14: a sanctuary-entrance decoy resolves to the save point on the room's map.
            resolved.map = point_row
                .as_ref()
                .and_then(|row| map_by_id(data, row.map_id).value);
            resolved.cell = point_row.as_ref().map(|row| row.cell);
            ReferenceResolution {
                value: Some(resolved),
                reason: String::new(),
            }
        }
        StationTarget::RestorePoint(target) => {
            let point = restore_point_at(data, target.map_id, target.cell);
            if point.value.is_none() {
                return ReferenceResolution {
                    value: None,
                    reason: point.reason.unwrap_or_else(|| "回复点不存在。".to_owned()),
                };
            }
            let point_row = point.value;
            let station_target = StationTarget::RestorePoint(target.clone());
            let mut resolved = empty(&station_target);
            resolved.map = map_by_id(data, target.map_id).value;
            resolved.cell = point_row.as_ref().map(|row| row.cell);
            ReferenceResolution {
                value: Some(resolved),
                reason: String::new(),
            }
        }
    }
}

fn same_cell(left: Option<PlanCell>, right: PlanCell) -> bool {
    match left {
        Some(left) => left[0] == right[0] && left[1] == right[1],
        None => false,
    }
}

fn limit(items: Vec<String>) -> Vec<String> {
    if items.len() <= MAX_CANDIDATES {
        return items;
    }
    let total = items.len();
    let mut limited: Vec<String> = items.into_iter().take(MAX_CANDIDATES).collect();
    limited.push(format!("等 {total} 个"));
    limited
}

fn event_text(event: &MapEvent) -> String {
    let cell = match event.cell {
        Some(cell) => cell_text(cell),
        None => "无格".to_owned(),
    };
    let entity_id = match event.entity_id {
        Some(entity_id) => entity_id.to_string(),
        None => "?".to_owned(),
    };
    format!("{cell}「{}」{}#{entity_id}", event.name, event.file)
}

fn npc_text(npc: &MapNpc) -> String {
    let entity_id = match npc.entity_id {
        Some(entity_id) => entity_id.to_string(),
        None => "?".to_owned(),
    };
    format!(
        "{}「{}」{}#{entity_id}",
        cell_text(npc.cell),
        npc.name,
        npc.file
    )
}

fn chest_text(chest: &MapChest) -> String {
    let flag_id = match chest.flag_id {
        Some(flag_id) => flag_id.to_string(),
        None => "?".to_owned(),
    };
    format!(
        "地图 {} 旗标 {flag_id} {}「{}」",
        chest.map_id,
        cell_text(chest.cell),
        chest.name
    )
}

fn hidden_text(item: &MapHiddenItem) -> String {
    let flag = match item.flag_id {
        Some(flag_id) => format!("旗标 {flag_id}"),
        None => "无旗标".to_owned(),
    };
    format!(
        "地图 {} {} {flag} 内容 {}",
        item.map_id,
        cell_text(item.cell),
        item.content_id
    )
}

/// Rows that share the reference's own key or name. These are strings for the problem's
/// `candidates`, not a resolution mechanism: a candidate is never silently used.
pub fn reference_candidates(
    data: &GameData,
    target: &StationTarget,
    graph: Option<&FlagGraph>,
) -> Vec<String> {
    match target {
        StationTarget::Map(_) => Vec::new(),
        StationTarget::Event(target) => limit(
            data.events
                .iter()
                .filter(|event| {
                    event.map_id == target.map_id
                        && (event.entity_id == Some(target.entity_id)
                            || target
                                .name
                                .as_deref()
                                .is_some_and(|name| event.name == name))
                })
                .map(event_text)
                .collect(),
        ),
        StationTarget::Npc(target) => limit(
            data.npcs
                .iter()
                .filter(|npc| {
                    npc.map_id == target.map_id
                        && (npc.entity_id == Some(target.entity_id)
                            || target.name.as_deref().is_some_and(|name| npc.name == name))
                })
                .map(npc_text)
                .collect(),
        ),
        StationTarget::Chest(target) => limit(
            data.chests
                .iter()
                .filter(|chest| {
                    chest.map_id == target.map_id && chest.flag_id == Some(target.flag_id)
                })
                .map(chest_text)
                .collect(),
        ),
        StationTarget::HiddenItem(target) => limit(
            data.hidden_items
                .iter()
                .filter(|item| {
                    item.map_id == target.map_id
                        && match target.flag_id {
                            None => same_cell(target.cell, item.cell),
                            Some(flag_id) => item.flag_id == Some(flag_id),
                        }
                })
                .map(hidden_text)
                .collect(),
        ),
        StationTarget::Shop(_) => Vec::new(),
        StationTarget::Boss(target) => {
            let boss_nodes: Vec<(bool, String)> = match graph {
                None => Vec::new(),
                Some(graph) => graph
                    .nodes
                    .iter()
                    .flat_map(|node| {
                        node.effects.iter().flat_map(|effect| {
                            let ScriptEffectPayload::Battle { group, boss, .. } =
                                &effect.effect.payload
                            else {
                                return Vec::new();
                            };
                            if !*boss {
                                return Vec::new();
                            }
                            let Some(group) = group else {
                                return Vec::new();
                            };
                            let own = *group == target.group_id;
                            let cell = match node.cell {
                                Some(cell) => cell_text(cell),
                                None => "无格".to_owned(),
                            };
                            vec![(
                                own,
                                format!(
                                    "地图 {} {cell}「{}」{} EncountBoss 组 {group}",
                                    node.map_id, node.object_name, node.script_name
                                ),
                            )]
                        })
                    })
                    .collect(),
            };
            let mut own: Vec<String> = Vec::new();
            for (is_own, text) in &boss_nodes {
                if *is_own {
                    own.push(text.clone());
                }
            }
            for event in &data.events {
                if event.encounter_group_id == Some(target.group_id) {
                    own.push(format!("{} 遇敌组 {}", event_text(event), target.group_id));
                }
            }
            for row in &data.encounters {
                if row.group_id != target.group_id {
                    continue;
                }
                let scope = if row.scope == Some(EncounterScope::Area) {
                    format!("区域 {}", option_number(row.area_id))
                } else {
                    format!("地图 {}", option_number(row.map_id))
                };
                own.push(format!("遇敌组 {} {scope}", row.group_id));
            }
            let boss_texts: Vec<String> = boss_nodes.iter().map(|(_, text)| text.clone()).collect();
            if own.is_empty() {
                limit(boss_texts)
            } else {
                let mut items = own;
                items.extend(boss_texts);
                limit(items)
            }
        }
        StationTarget::Exit(target) => limit(
            data.exits
                .iter()
                .filter(|exit| {
                    exit.map_id == target.map_id
                        && exit.cell[0] == target.cell[0]
                        && exit.cell[1] == target.cell[1]
                })
                .map(|exit| {
                    let to_point = match exit.to_point {
                        Some(to_point) => to_point.to_string(),
                        None => "?".to_owned(),
                    };
                    format!("{}→地图 {}:{to_point}", cell_text(exit.cell), exit.to_map)
                })
                .collect(),
        ),
        StationTarget::SavePoint(target) => limit(
            data.save_points
                .iter()
                .filter(|point| {
                    point.map_id == target.map_id
                        && point.cell[0] == target.cell[0]
                        && point.cell[1] == target.cell[1]
                })
                .map(|point| format!("存档点 {}「{}」", cell_text(point.cell), point.name))
                .collect(),
        ),
        StationTarget::RestorePoint(target) => limit(
            data.restore_points
                .iter()
                .filter(|point| {
                    point.map_id == target.map_id
                        && point.cell[0] == target.cell[0]
                        && point.cell[1] == target.cell[1]
                })
                .map(|point| format!("回复点 {}「{}」", cell_text(point.cell), point.name))
                .collect(),
        ),
    }
}

fn option_number(value: Option<i64>) -> String {
    match value {
        Some(value) => value.to_string(),
        None => "?".to_owned(),
    }
}

/// A compact map label for Chinese problem text.
pub fn map_label(map: Option<&GameMap>, map_id: Option<i64>) -> String {
    if let Some(map) = map {
        let title = map
            .title
            .as_ref()
            .and_then(|title| title.zhc.as_deref())
            .filter(|title| !title.is_empty());
        return match title {
            Some(title) => format!("地图 {}「{title}」", map.id),
            None => format!("地图 {}", map.id),
        };
    }
    match map_id {
        None => "地图未知".to_owned(),
        Some(map_id) => format!("地图 {map_id}"),
    }
}
