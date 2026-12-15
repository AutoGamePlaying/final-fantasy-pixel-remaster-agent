//! Resolve a v2 station reference to a game object and its cell with `data/query`
//! (`docs/game-split.md` §2.3 `parseTarget/waypointOf/reachOf`, §3.5, §4 `runner/station` and §7
//! item 2). A reference that does not resolve to exactly one row is a structured station
//! failure; no display name, nearest object or guessed cell is tried.
//!
//! Corresponds to TypeScript `src/runner/station/resolve.ts`.

use ffpr_data::{
    Cell, CellRect, EncounterGroup, EventNode, FlagGraph, GameData, LocatedExit, LocatedPoint,
    MapEvent, ShopClerk, ShopDetails, TriggerMode, boss_group_by_id, chest_by_flag,
    event_battle_groups, event_by_id, exit_at, hidden_item_at, hidden_item_by_flag, map_by_id,
    npc_by_id, restore_point_at, save_point_at, shop_by_id, trigger_basis_of, trigger_mode_of,
};
use ffpr_skills::interact::{InteractionKind, InteractionTarget};
use serde::Serialize;

use crate::plan::{
    BossReference, ChestReference, EventReference, HiddenItemReference, NpcReference,
    ShopReference, StationTarget,
};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedMap {
    pub reference: StationTarget,
    pub map_id: i64,
    pub cell: Option<Cell>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedInteract {
    pub reference: StationTarget,
    pub map_id: i64,
    pub cell: Cell,
    pub name: Option<String>,
    pub interaction: InteractionTarget,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger_mode: Option<TriggerMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger_basis: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger_cells: Option<Vec<Cell>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedSavePoint {
    pub reference: StationTarget,
    pub map_id: i64,
    pub cell: Cell,
    pub name: Option<String>,
    pub point: LocatedPoint,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedRestorePoint {
    pub reference: StationTarget,
    pub map_id: i64,
    pub cell: Cell,
    pub name: Option<String>,
    pub point: LocatedPoint,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedShop {
    pub reference: StationTarget,
    pub map_id: i64,
    pub cell: Cell,
    pub name: Option<String>,
    pub shop: ShopDetails,
    pub clerk: ShopClerk,
    pub interaction: InteractionTarget,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedExit {
    pub reference: StationTarget,
    pub map_id: i64,
    pub cell: Cell,
    pub name: Option<String>,
    pub exit: LocatedExit,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedBoss {
    pub reference: StationTarget,
    pub map_id: i64,
    pub cell: Cell,
    pub name: Option<String>,
    pub group: EncounterGroup,
    pub event: MapEvent,
    pub interaction: InteractionTarget,
    /// How the starting object fires, from `trigger_mode_of`; `unknown` stops the station.
    pub trigger_mode: TriggerMode,
    pub trigger_basis: String,
    /// Every cell the boss's step event covers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger_cells: Option<Vec<Cell>>,
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ResolvedTarget {
    Map(ResolvedMap),
    Interact(ResolvedInteract),
    SavePoint(ResolvedSavePoint),
    RestorePoint(ResolvedRestorePoint),
    Shop(ResolvedShop),
    Exit(ResolvedExit),
    Boss(ResolvedBoss),
}

impl ResolvedTarget {
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Map(_) => "map",
            Self::Interact(_) => "interact",
            Self::SavePoint(_) => "savePoint",
            Self::RestorePoint(_) => "restorePoint",
            Self::Shop(_) => "shop",
            Self::Exit(_) => "exit",
            Self::Boss(_) => "boss",
        }
    }

    pub const fn map_id(&self) -> i64 {
        match self {
            Self::Map(value) => value.map_id,
            Self::Interact(value) => value.map_id,
            Self::SavePoint(value) => value.map_id,
            Self::RestorePoint(value) => value.map_id,
            Self::Shop(value) => value.map_id,
            Self::Exit(value) => value.map_id,
            Self::Boss(value) => value.map_id,
        }
    }

    pub fn cell(&self) -> Option<Cell> {
        match self {
            Self::Map(value) => value.cell,
            Self::Interact(value) => Some(value.cell),
            Self::SavePoint(value) => Some(value.cell),
            Self::RestorePoint(value) => Some(value.cell),
            Self::Shop(value) => Some(value.cell),
            Self::Exit(value) => Some(value.cell),
            Self::Boss(value) => Some(value.cell),
        }
    }

    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Map(value) => value.name.as_deref(),
            Self::Interact(value) => value.name.as_deref(),
            Self::SavePoint(value) => value.name.as_deref(),
            Self::RestorePoint(value) => value.name.as_deref(),
            Self::Shop(value) => value.name.as_deref(),
            Self::Exit(value) => value.name.as_deref(),
            Self::Boss(value) => value.name.as_deref(),
        }
    }

    pub fn reference(&self) -> &StationTarget {
        match self {
            Self::Map(value) => &value.reference,
            Self::Interact(value) => &value.reference,
            Self::SavePoint(value) => &value.reference,
            Self::RestorePoint(value) => &value.reference,
            Self::Shop(value) => &value.reference,
            Self::Exit(value) => &value.reference,
            Self::Boss(value) => &value.reference,
        }
    }
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ResolveOutcome {
    Resolved { target: ResolvedTarget },
    Failed { detail: String },
}

fn failed(detail: impl Into<String>) -> ResolveOutcome {
    ResolveOutcome::Failed {
        detail: detail.into(),
    }
}

fn cell_of_rect(cell: Option<Cell>, rect: Option<CellRect>) -> Option<Cell> {
    if cell.is_some() {
        return cell;
    }
    rect.map(|rect| [rect.x1, rect.y1])
}

/// Every cell a step event can fire on; a point event has one.
fn cells_of_rect(cell: Option<Cell>, rect: Option<CellRect>) -> Vec<Cell> {
    let Some(rect) = rect else {
        return cell.into_iter().collect();
    };
    let mut cells = Vec::new();
    for y in rect.y1..=rect.y2 {
        for x in rect.x1..=rect.x2 {
            cells.push([x, y]);
        }
    }
    if cells.is_empty() && cell.is_some() {
        return cell.into_iter().collect();
    }
    cells
}

/// A step-on object is walked onto; every other object is confirmed from a neighbouring cell.
fn event_interaction_kind(event: &MapEvent) -> InteractionKind {
    if trigger_mode_of(&event.event) == TriggerMode::Step {
        InteractionKind::Trigger
    } else {
        InteractionKind::Event
    }
}

fn same_cell(left: Option<Cell>, right: Option<Cell>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => left[0] == right[0] && left[1] == right[1],
        _ => false,
    }
}

/// The exported object a graph node started from; no cell or name heuristic is used alone.
fn event_of_node(data: &GameData, node: &EventNode) -> Option<MapEvent> {
    let matches: Vec<MapEvent> = data
        .events
        .iter()
        .filter(|event| {
            if event.map_id != node.map_id {
                return false;
            }
            if node.entity_id.is_some() && event.entity_id != node.entity_id {
                return false;
            }
            if node.cell.is_some() && event.cell.is_some() && !same_cell(event.cell, node.cell) {
                return false;
            }
            if node.script_id > 0 && event.script_id != Some(node.script_id) {
                return false;
            }
            true
        })
        .cloned()
        .collect();
    if matches.len() == 1 {
        matches.into_iter().next()
    } else {
        None
    }
}

/// The map objects whose script chain reaches this group's `EncountBoss`. The battle may be in a
/// continuation script (`sc_e_0026_4`), so the event object's own `encounterGroupId` is not used.
fn boss_events_for(data: &GameData, graph: &FlagGraph, group_id: i64) -> Vec<MapEvent> {
    let nodes: Vec<&EventNode> = event_battle_groups(graph)
        .into_iter()
        .filter(|battle| battle.group_id == group_id && battle.boss)
        .filter_map(|battle| {
            graph
                .nodes
                .iter()
                .find(|candidate| candidate.id == battle.event_id)
        })
        .collect();
    let mut events = Vec::new();
    for node in nodes {
        if let Some(event) = event_of_node(data, node) {
            events.push(event);
        }
    }
    events
}

fn resolve_event(data: &GameData, target: &EventReference) -> ResolveOutcome {
    let found = event_by_id(data, target.map_id, &target.file, target.entity_id);
    let Some(event) = found.value else {
        return failed(
            found
                .reason
                .unwrap_or_else(|| "事件没有解析出来".to_owned()),
        );
    };
    let Some(cell) = cell_of_rect(event.cell, event.rect) else {
        return failed(format!(
            "事件 {}#{} 没有格子",
            target.file, target.entity_id
        ));
    };
    let interaction = InteractionTarget {
        kind: event_interaction_kind(&event),
        map_id: target.map_id,
        cell,
        entity_id: Some(event.entity_id),
        flag_id: None,
        name: Some(Some(event.name.clone())),
        content: None,
        accept_action_direction: None,
    };
    let trigger_mode = trigger_mode_of(&event.event);
    let trigger_basis = trigger_basis_of(&event.event);
    let trigger_cells = cells_of_rect(event.cell, event.rect);
    ResolveOutcome::Resolved {
        target: ResolvedTarget::Interact(ResolvedInteract {
            reference: StationTarget::Event(target.clone()),
            map_id: target.map_id,
            cell,
            name: Some(event.name.clone()),
            interaction,
            trigger_mode: Some(trigger_mode),
            trigger_basis: Some(trigger_basis),
            trigger_cells: Some(trigger_cells),
        }),
    }
}

fn resolve_npc(data: &GameData, target: &NpcReference) -> ResolveOutcome {
    let found = npc_by_id(data, target.map_id, &target.file, target.entity_id);
    let Some(npc) = found.value else {
        return failed(
            found
                .reason
                .unwrap_or_else(|| "NPC 没有解析出来".to_owned()),
        );
    };
    let interaction = InteractionTarget {
        kind: InteractionKind::Npc,
        map_id: target.map_id,
        cell: npc.cell,
        entity_id: Some(npc.entity_id),
        flag_id: None,
        name: Some(Some(npc.name.clone())),
        content: None,
        accept_action_direction: None,
    };
    ResolveOutcome::Resolved {
        target: ResolvedTarget::Interact(ResolvedInteract {
            reference: StationTarget::Npc(target.clone()),
            map_id: target.map_id,
            cell: npc.cell,
            name: Some(npc.name.clone()),
            interaction,
            trigger_mode: None,
            trigger_basis: None,
            trigger_cells: None,
        }),
    }
}

fn resolve_chest(data: &GameData, target: &ChestReference) -> ResolveOutcome {
    let found = chest_by_flag(data, target.map_id, target.flag_id);
    let Some(chest) = found.value else {
        return failed(
            found
                .reason
                .unwrap_or_else(|| "宝箱没有解析出来".to_owned()),
        );
    };
    let interaction = InteractionTarget {
        kind: InteractionKind::Chest,
        map_id: target.map_id,
        cell: chest.cell,
        entity_id: None,
        flag_id: Some(chest.flag_id),
        name: Some(Some(chest.name.clone())),
        content: Some(Some(chest.content_id.to_string())),
        accept_action_direction: None,
    };
    ResolveOutcome::Resolved {
        target: ResolvedTarget::Interact(ResolvedInteract {
            reference: StationTarget::Chest(target.clone()),
            map_id: target.map_id,
            cell: chest.cell,
            name: Some(chest.name.clone()),
            interaction,
            trigger_mode: None,
            trigger_basis: None,
            trigger_cells: None,
        }),
    }
}

fn resolve_hidden_item(data: &GameData, target: &HiddenItemReference) -> ResolveOutcome {
    let found = if let Some(flag_id) = target.flag_id {
        hidden_item_by_flag(data, target.map_id, flag_id)
    } else if let Some(cell) = target.cell {
        hidden_item_at(data, target.map_id, cell, target.content_id)
    } else {
        return failed("无旗标隐藏道具需要 cell 引用");
    };
    let Some(item) = found.value else {
        return failed(
            found
                .reason
                .unwrap_or_else(|| "隐藏道具没有解析出来".to_owned()),
        );
    };
    let interaction = InteractionTarget {
        kind: InteractionKind::HiddenItem,
        map_id: target.map_id,
        cell: item.cell,
        entity_id: None,
        flag_id: Some(item.flag_id),
        name: None,
        content: Some(Some(item.content_id.to_string())),
        accept_action_direction: None,
    };
    ResolveOutcome::Resolved {
        target: ResolvedTarget::Interact(ResolvedInteract {
            reference: StationTarget::HiddenItem(target.clone()),
            map_id: target.map_id,
            cell: item.cell,
            name: None,
            interaction,
            trigger_mode: None,
            trigger_basis: None,
            trigger_cells: None,
        }),
    }
}

fn clerk_places(clerks: &[ShopClerk]) -> String {
    clerks
        .iter()
        .map(|row| format!("地图 {} ({},{})", row.map_id, row.cell[0], row.cell[1]))
        .collect::<Vec<_>>()
        .join("、")
}

/// Resolve a shop and one clerk. A plan purchase may name the exact clerk; without it a shop
/// with several clerks stays ambiguous, exactly like a buy station. The static product row's
/// mapId is never used for location.
pub fn resolve_shop_reference(
    data: &GameData,
    target: &ShopReference,
    wanted_clerk: Option<&NpcReference>,
) -> ResolveOutcome {
    let found = shop_by_id(data, target.shop_id);
    let Some(shop) = found.value else {
        return failed(
            found
                .reason
                .unwrap_or_else(|| "商店没有解析出来".to_owned()),
        );
    };
    if shop.clerks.is_empty() {
        return failed(format!(
            "商店 {} 在地图数据里没有店员，不能猜位置",
            target.shop_id
        ));
    }
    let Some(mut clerk) = shop.clerks.first().cloned() else {
        return failed(format!(
            "商店 {} 在地图数据里没有店员，不能猜位置",
            target.shop_id
        ));
    };
    if let Some(wanted) = wanted_clerk {
        let npc = npc_by_id(data, wanted.map_id, &wanted.file, wanted.entity_id);
        let Some(found_npc) = npc.value else {
            return failed(
                npc.reason
                    .unwrap_or_else(|| "店员引用没有解析出来".to_owned()),
            );
        };
        let matched = shop.clerks.iter().find(|row| {
            row.map_id == found_npc.map_id
                && row.cell[0] == found_npc.cell[0]
                && row.cell[1] == found_npc.cell[1]
        });
        let Some(matched) = matched else {
            return failed(format!(
                "店员引用不是商店 {} 的店员；这家店在 {}",
                target.shop_id,
                clerk_places(&shop.clerks)
            ));
        };
        clerk = matched.clone();
    }
    if wanted_clerk.is_none() && shop.clerks.len() > 1 {
        return failed(format!(
            "商店 {} 有 {} 个店员({})，计划没有指定是哪一个",
            target.shop_id,
            shop.clerks.len(),
            clerk_places(&shop.clerks)
        ));
    }
    let interaction = InteractionTarget {
        kind: InteractionKind::Shop,
        map_id: clerk.map_id,
        cell: clerk.cell,
        entity_id: Some(clerk.entity_id),
        flag_id: None,
        name: Some(Some(clerk.name.clone())),
        content: None,
        accept_action_direction: None,
    };
    ResolveOutcome::Resolved {
        target: ResolvedTarget::Shop(ResolvedShop {
            reference: StationTarget::Shop(target.clone()),
            map_id: clerk.map_id,
            cell: clerk.cell,
            name: Some(clerk.name.clone()),
            shop,
            clerk,
            interaction,
        }),
    }
}

fn resolve_shop(data: &GameData, target: &ShopReference) -> ResolveOutcome {
    resolve_shop_reference(data, target, None)
}

fn resolve_boss(
    data: &GameData,
    target: &BossReference,
    graph: Option<&FlagGraph>,
) -> ResolveOutcome {
    let found = boss_group_by_id(data, target.group_id, graph);
    let Some(group) = found.value else {
        return failed(
            found
                .reason
                .unwrap_or_else(|| "首领组没有解析出来".to_owned()),
        );
    };
    let Some(graph) = graph else {
        return failed(format!(
            "首领组 {} 没有旗标图，找不到发起战斗的事件",
            target.group_id
        ));
    };
    let events = boss_events_for(data, graph, target.group_id);
    if events.is_empty() {
        let detail = format!(
            "首领组 {} 的 EncountBoss 触发事件不在旗标图里；不能只看事件对象的 encounterGroupId",
            target.group_id
        );
        return failed(detail);
    }
    if events.len() > 1 {
        let places = events
            .iter()
            .map(|event| {
                format!(
                    "{}:{}#{}",
                    event.map_id,
                    event.file,
                    event
                        .entity_id
                        .map_or_else(|| "?".to_owned(), |id| id.to_string())
                )
            })
            .collect::<Vec<_>>()
            .join("、");
        return failed(format!(
            "首领组 {} 有 {} 个发起事件({})，不能任选一个",
            target.group_id,
            events.len(),
            places
        ));
    }
    let Some(event) = events.into_iter().next() else {
        return failed(format!("首领组 {} 没有发起事件", target.group_id));
    };
    let Some(cell) = cell_of_rect(event.cell, event.rect) else {
        return failed(format!("首领组 {} 的发起事件没有格子", target.group_id));
    };
    let interaction = InteractionTarget {
        kind: event_interaction_kind(&event),
        map_id: event.map_id,
        cell,
        entity_id: Some(event.entity_id),
        flag_id: None,
        name: Some(Some(event.name.clone())),
        content: None,
        accept_action_direction: None,
    };
    let trigger_mode = trigger_mode_of(&event.event);
    let trigger_basis = trigger_basis_of(&event.event);
    let trigger_cells = cells_of_rect(event.cell, event.rect);
    let name = target.name.clone().or_else(|| Some(event.name.clone()));
    ResolveOutcome::Resolved {
        target: ResolvedTarget::Boss(ResolvedBoss {
            reference: StationTarget::Boss(target.clone()),
            map_id: event.map_id,
            cell,
            name,
            group,
            event,
            interaction,
            trigger_mode,
            trigger_basis,
            trigger_cells: Some(trigger_cells),
        }),
    }
}

/// Resolve one plan reference; never tries another row when the key is missing or ambiguous.
pub fn resolve_target(
    data: &GameData,
    target: &StationTarget,
    graph: Option<&FlagGraph>,
) -> ResolveOutcome {
    match target {
        StationTarget::Map(target) => {
            let found = map_by_id(data, target.map_id);
            if found.value.is_none() {
                return failed(
                    found
                        .reason
                        .unwrap_or_else(|| "地图没有解析出来".to_owned()),
                );
            }
            ResolveOutcome::Resolved {
                target: ResolvedTarget::Map(ResolvedMap {
                    reference: StationTarget::Map(target.clone()),
                    map_id: target.map_id,
                    cell: None,
                    name: target.name.clone(),
                }),
            }
        }
        StationTarget::Event(target) => resolve_event(data, target),
        StationTarget::Npc(target) => resolve_npc(data, target),
        StationTarget::Chest(target) => resolve_chest(data, target),
        StationTarget::HiddenItem(target) => resolve_hidden_item(data, target),
        StationTarget::Shop(target) => resolve_shop(data, target),
        StationTarget::Boss(target) => resolve_boss(data, target, graph),
        StationTarget::Exit(target) => {
            let found = exit_at(
                data,
                target.map_id,
                target.cell,
                target.to_map,
                target.to_point,
            );
            let Some(exit) = found.value else {
                return failed(
                    found
                        .reason
                        .unwrap_or_else(|| "出口没有解析出来".to_owned()),
                );
            };
            let cell = exit.cell;
            let name = Some(exit.name.clone());
            ResolveOutcome::Resolved {
                target: ResolvedTarget::Exit(ResolvedExit {
                    reference: StationTarget::Exit(target.clone()),
                    map_id: target.map_id,
                    cell,
                    name,
                    exit,
                }),
            }
        }
        StationTarget::SavePoint(target) => {
            let found = save_point_at(data, target.map_id, target.cell);
            let Some(point) = found.value else {
                return failed(
                    found
                        .reason
                        .unwrap_or_else(|| "存档点没有解析出来".to_owned()),
                );
            };
            let map_id = point.map_id;
            let cell = point.cell;
            let name = Some(point.name.clone());
            ResolveOutcome::Resolved {
                target: ResolvedTarget::SavePoint(ResolvedSavePoint {
                    reference: StationTarget::SavePoint(target.clone()),
                    map_id,
                    cell,
                    name,
                    point,
                }),
            }
        }
        StationTarget::RestorePoint(target) => {
            let found = restore_point_at(data, target.map_id, target.cell);
            let Some(point) = found.value else {
                return failed(
                    found
                        .reason
                        .unwrap_or_else(|| "回复点没有解析出来".to_owned()),
                );
            };
            let cell = point.cell;
            let name = Some(point.name.clone());
            ResolveOutcome::Resolved {
                target: ResolvedTarget::RestorePoint(ResolvedRestorePoint {
                    reference: StationTarget::RestorePoint(target.clone()),
                    map_id: target.map_id,
                    cell,
                    name,
                    point,
                }),
            }
        }
    }
}

/// Short stable label for logs; display names stay out of matching.
pub fn describe_reference(target: &StationTarget) -> String {
    match target {
        StationTarget::Map(target) => format!("map:{}", target.map_id),
        StationTarget::Event(target) => {
            format!(
                "event:{}/{}#{}",
                target.map_id, target.file, target.entity_id
            )
        }
        StationTarget::Npc(target) => {
            format!("npc:{}/{}#{}", target.map_id, target.file, target.entity_id)
        }
        StationTarget::Chest(target) => {
            format!("chest:{}/{}", target.map_id, target.flag_id)
        }
        StationTarget::HiddenItem(target) => {
            let key = match target.flag_id {
                Some(flag_id) => flag_id.to_string(),
                None => {
                    let x = target
                        .cell
                        .map_or_else(|| "undefined".to_owned(), |cell| cell[0].to_string());
                    let y = target
                        .cell
                        .map_or_else(|| "undefined".to_owned(), |cell| cell[1].to_string());
                    format!("{x},{y}")
                }
            };
            format!("hidden:{}/{}", target.map_id, key)
        }
        StationTarget::Shop(target) => format!("shop:{}", target.shop_id),
        StationTarget::Boss(target) => format!("boss:{}", target.group_id),
        StationTarget::Exit(target) => {
            format!(
                "exit:{}/{},{}",
                target.map_id, target.cell[0], target.cell[1]
            )
        }
        StationTarget::SavePoint(target) => {
            format!(
                "save:{}/{},{}",
                target.map_id, target.cell[0], target.cell[1]
            )
        }
        StationTarget::RestorePoint(target) => {
            format!(
                "restore:{}/{},{}",
                target.map_id, target.cell[0], target.cell[1]
            )
        }
    }
}
