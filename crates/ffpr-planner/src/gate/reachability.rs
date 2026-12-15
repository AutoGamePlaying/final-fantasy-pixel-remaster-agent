//! Reachability checks for the submit gate. A cell is standable when any collision layer has a
//! component there. How an object is reached comes from the data layer's `trigger_mode_of`, the
//! same answer the fake game uses: `step` needs the object's own cell, `confirm` needs a standable
//! neighbour on any layer, `auto` is started by a map change and needs no walk, and `unknown`
//! only produces a `无法确认` (unverifiable) warning. No solidity is inferred from whether the
//! object's own cell happens to be a wall.
//!
//! Corresponds to `src/planner/gate/reachability.ts`.

use ffpr_data::{
    GameMap, LayerChange, MapRegion, MapRegionOptions, RegionOptions, TriggerMode, TriggerObject,
    build_map_region, build_region_from_snapshot, collision_snapshot_from_map,
    danger_cells_from_map, map_by_id, trigger_basis_of, trigger_mode_of,
};
use ffpr_runner::plan::{PlanCell, ReferenceKind};

use super::context::{GateContext, GateLocation, push_problem};
use super::reference::{ResolvedReference, cell_text, reference_label};
use super::types::GateSeverity;

struct RegionLookup {
    map: Option<GameMap>,
    region: Option<MapRegion>,
    /// Chinese reason when the region is unavailable; `None` when it was built.
    reason: Option<String>,
}

const NEIGHBOUR_OFFSETS: [PlanCell; 4] = [[1, 0], [-1, 0], [0, 1], [0, -1]];

fn lookup_map(context: &GateContext<'_>, map_id: i64) -> Option<GameMap> {
    map_by_id(context.data, map_id).value
}

fn normal_region(context: &mut GateContext<'_>, map_id: i64) -> RegionLookup {
    let map = lookup_map(context, map_id);
    let Some(map_file) = map.as_ref() else {
        return RegionLookup {
            map,
            region: None,
            reason: Some(format!("地图 {map_id} 不存在。")),
        };
    };
    if let Some(cached) = context.regions.get(&map_id) {
        return RegionLookup {
            map,
            region: cached.clone(),
            reason: None,
        };
    }
    let region = build_map_region(&map_file.file, &MapRegionOptions::default());
    let reason = if region.is_none() {
        Some(format!("地图 {map_id} 没有碰撞数据。"))
    } else {
        None
    };
    context.regions.insert(map_id, region.clone());
    RegionLookup {
        map,
        region,
        reason,
    }
}

/// Raw collision region: event cells are not forced open, so `step` really tests the cell.
fn raw_region(context: &mut GateContext<'_>, map_id: i64) -> RegionLookup {
    let map = lookup_map(context, map_id);
    let Some(map_file) = map.as_ref() else {
        return RegionLookup {
            map,
            region: None,
            reason: Some(format!("地图 {map_id} 不存在。")),
        };
    };
    if let Some(cached) = context.wall_regions.get(&map_id) {
        return RegionLookup {
            map,
            region: cached.clone(),
            reason: None,
        };
    }
    let Some(snapshot) = collision_snapshot_from_map(&map_file.file) else {
        context.wall_regions.insert(map_id, None);
        return RegionLookup {
            map,
            region: None,
            reason: Some(format!("地图 {map_id} 没有碰撞数据。")),
        };
    };
    let options = RegionOptions {
        dangers: danger_cells_from_map(&map_file.file),
        jumps: map_file.file.jumps.clone(),
        transitions: map_file
            .file
            .to_layers
            .iter()
            .map(|item| LayerChange {
                cell: item.cell,
                to: item.layer.map(|layer| layer as i32),
            })
            .collect(),
        ..RegionOptions::default()
    };
    let region = build_region_from_snapshot(map_file.id, &snapshot, [-1, -1], &options);
    let reason = if region.is_none() {
        Some(format!("地图 {map_id} 没有碰撞数据。"))
    } else {
        None
    };
    context.wall_regions.insert(map_id, region.clone());
    RegionLookup {
        map,
        region,
        reason,
    }
}

fn standable(region: &MapRegion, cell: PlanCell) -> bool {
    !region.blocks_at(cell, None).is_empty()
}

fn neighbours(cell: PlanCell) -> Vec<PlanCell> {
    NEIGHBOUR_OFFSETS
        .iter()
        .map(|[dx, dy]| [cell[0] + dx, cell[1] + dy])
        .collect()
}

fn standable_candidates(region: &MapRegion, cell: PlanCell) -> Vec<String> {
    let found: Vec<String> = neighbours(cell)
        .into_iter()
        .filter(|neighbour| standable(region, *neighbour))
        .map(|neighbour| format!("{} 可站", cell_text(neighbour)))
        .collect();
    if found.is_empty() {
        Vec::new()
    } else {
        vec![format!("附近可站：{}", found.join("、"))]
    }
}

fn rect_cells(rect: &ffpr_data::CellRect) -> Vec<PlanCell> {
    let mut cells = Vec::new();
    let y_start = rect.y1.min(rect.y2);
    let y_end = rect.y1.max(rect.y2);
    let x_start = rect.x1.min(rect.x2);
    let x_end = rect.x1.max(rect.x2);
    for y in y_start..=y_end {
        for x in x_start..=x_end {
            cells.push([x, y]);
        }
    }
    cells
}

fn target_cells(resolved: &ResolvedReference) -> Vec<PlanCell> {
    if let Some(event) = &resolved.event {
        if let Some(cell) = event.cell {
            return vec![cell];
        }
        return match &event.rect {
            Some(rect) => rect_cells(rect),
            None => Vec::new(),
        };
    }
    match resolved.cell {
        Some(cell) => vec![cell],
        None => Vec::new(),
    }
}

fn reachable(region: &MapRegion, cells: &[PlanCell], confirm: bool) -> Option<PlanCell> {
    if !confirm {
        for &cell in cells {
            if standable(region, cell) {
                return Some(cell);
            }
        }
        return None;
    }
    for &cell in cells {
        for neighbour in neighbours(cell) {
            if standable(region, neighbour) {
                return Some(neighbour);
            }
        }
    }
    None
}

fn layers_text(map: Option<&GameMap>) -> String {
    match map {
        None => "无碰撞层".to_owned(),
        Some(map) if map.collision.is_empty() => "无碰撞层".to_owned(),
        Some(map) => map
            .collision
            .iter()
            .map(|layer| layer.name.as_str())
            .collect::<Vec<_>>()
            .join("、"),
    }
}

fn check_cells(
    context: &mut GateContext<'_>,
    location: &GateLocation,
    resolved: &ResolvedReference,
    cells: &[PlanCell],
    confirm: bool,
    raw: bool,
) {
    if cells.is_empty() {
        push_problem(
            context,
            GateSeverity::Warning,
            location,
            format!(
                "无法确认：{}没有格子，数据里也读不出触发格。",
                reference_label(&resolved.target)
            ),
            Vec::new(),
        );
        return;
    }
    let Some(map_id) = resolved.map.as_ref().map(|map| map.id) else {
        push_problem(
            context,
            GateSeverity::Warning,
            location,
            format!(
                "无法确认：{}所属地图不在导出数据里。",
                reference_label(&resolved.target)
            ),
            Vec::new(),
        );
        return;
    };
    let lookup = if raw {
        raw_region(context, map_id)
    } else {
        normal_region(context, map_id)
    };
    let Some(region) = lookup.region.as_ref() else {
        push_problem(
            context,
            GateSeverity::Warning,
            location,
            format!(
                "无法确认：{}",
                lookup.reason.as_deref().unwrap_or("碰撞数据不可用。")
            ),
            Vec::new(),
        );
        return;
    };
    if reachable(region, cells, confirm).is_some() {
        return;
    }
    let map_name = match lookup.map.as_ref() {
        None => format!("地图 {map_id}"),
        Some(map) => format!("地图 {map_id}「{}」", map.name),
    };
    let where_cells = cells
        .iter()
        .map(|cell| cell_text(*cell))
        .collect::<Vec<_>>()
        .join("、");
    let wall_suffix = if confirm {
        "，四邻也不可站"
    } else {
        "，站不上去"
    };
    push_problem(
        context,
        GateSeverity::Reject,
        location,
        format!(
            "{map_name} 的 {} 在 {where_cells}，这一格是墙{wall_suffix}（{}）。",
            reference_label(&resolved.target),
            layers_text(lookup.map.as_ref())
        ),
        standable_candidates(region, cells.first().copied().unwrap_or([0, 0])),
    );
}

fn npc_trigger(npc: &ffpr_data::MapNpc) -> TriggerObject {
    TriggerObject {
        object_type: Some(npc.object_type),
        script_id: npc.script_id,
        inline: false,
        solid: None,
    }
}

/// Check the object a station interacts with. `map` targets, boss references and shop clerks are
/// handled elsewhere; a chest, hidden item, exit, save point or restore point is a confirm-like
/// interaction and keeps the old neighbour rule.
pub fn check_reference_reachability(
    context: &mut GateContext<'_>,
    location: &GateLocation,
    resolved: &ResolvedReference,
) {
    match resolved.target.kind() {
        ReferenceKind::Map | ReferenceKind::Shop | ReferenceKind::Boss => {}
        ReferenceKind::Event | ReferenceKind::Npc => {
            let trigger = if let Some(event) = &resolved.event {
                Some(TriggerObject {
                    object_type: event.object_type,
                    script_id: event.script_id,
                    inline: event.inline,
                    solid: event.solid.flatten(),
                })
            } else {
                resolved.npc.as_ref().map(npc_trigger)
            };
            let Some(trigger) = trigger else {
                push_problem(
                    context,
                    GateSeverity::Warning,
                    location,
                    format!(
                        "无法确认：{}不是事件或 NPC 对象。",
                        reference_label(&resolved.target)
                    ),
                    Vec::new(),
                );
                return;
            };
            let mode = trigger_mode_of(trigger);
            match mode {
                TriggerMode::Auto => return,
                TriggerMode::Unknown => {
                    push_problem(
                        context,
                        GateSeverity::Warning,
                        location,
                        format!(
                            "无法确认：{}的触发方式判断不了（{}）。",
                            reference_label(&resolved.target),
                            trigger_basis_of(trigger)
                        ),
                        Vec::new(),
                    );
                    return;
                }
                _ => {}
            }
            check_cells(
                context,
                location,
                resolved,
                &target_cells(resolved),
                mode == TriggerMode::Confirm,
                true,
            );
        }
        ReferenceKind::Chest | ReferenceKind::HiddenItem => {
            check_cells(
                context,
                location,
                resolved,
                &target_cells(resolved),
                true,
                false,
            );
        }
        ReferenceKind::SavePoint => {
            // A save point is a floor cell the party must stand on; raw collision does not open
            // event cells, so a point whose cell is a real wall is rejected.
            check_cells(
                context,
                location,
                resolved,
                &target_cells(resolved),
                false,
                true,
            );
        }
        ReferenceKind::Exit | ReferenceKind::RestorePoint => {
            check_cells(
                context,
                location,
                resolved,
                &target_cells(resolved),
                false,
                false,
            );
        }
    }
}

/// A shop is buyable when at least one clerk is reachable; the static product row has no cell.
pub fn check_shop_clerks(
    context: &mut GateContext<'_>,
    location: &GateLocation,
    resolved: &ResolvedReference,
) {
    let Some(shop) = resolved.shop.as_ref() else {
        return;
    };
    if shop.clerks.is_empty() {
        push_problem(
            context,
            GateSeverity::Warning,
            location,
            format!(
                "无法确认：商店 {} 在导出数据里没有店员，判断不了位置。",
                shop.shop_id
            ),
            Vec::new(),
        );
        return;
    }
    let mut unknown: Option<String> = None;
    let mut cells: Vec<String> = Vec::new();
    for clerk in &shop.clerks {
        cells.push(format!("{}「{}」", cell_text(clerk.cell), clerk.name));
        let lookup = normal_region(context, clerk.map_id);
        let Some(region) = lookup.region.as_ref() else {
            if unknown.is_none() {
                unknown = Some(
                    lookup
                        .reason
                        .clone()
                        .unwrap_or_else(|| "碰撞数据不可用。".to_owned()),
                );
            }
            continue;
        };
        if reachable(region, &[clerk.cell], true).is_some() {
            return;
        }
    }
    if let Some(unknown) = unknown {
        push_problem(
            context,
            GateSeverity::Warning,
            location,
            format!("无法确认：{unknown}"),
            Vec::new(),
        );
        return;
    }
    push_problem(
        context,
        GateSeverity::Reject,
        location,
        format!(
            "商店 {} 的店员都够不到：{}。",
            shop.shop_id,
            cells.join("、")
        ),
        Vec::new(),
    );
}

/// Boss cell reachability answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BossCellCheck {
    /// `None` means the trigger mode or collision data is unknown, not that the boss is unreachable.
    pub reachable: Option<bool>,
    pub reason: String,
    pub candidates: Vec<String>,
}

/// A boss battle event uses the same trigger answer as any other event object: `step` needs a
/// standable own cell, `confirm` needs a standable neighbour, `auto` needs no walk, and `unknown`
/// leaves reachability unconfirmed.
pub fn check_boss_cell(
    context: &mut GateContext<'_>,
    map_id: i64,
    cell: Option<PlanCell>,
    trigger: Option<TriggerObject>,
) -> BossCellCheck {
    let Some(cell) = cell else {
        return BossCellCheck {
            reachable: None,
            reason: "首领战斗事件没有格子。".to_owned(),
            candidates: Vec::new(),
        };
    };
    let Some(trigger) = trigger else {
        return BossCellCheck {
            reachable: None,
            reason: "找不到首领战斗事件的在地图对象，判断不了触发方式。".to_owned(),
            candidates: Vec::new(),
        };
    };
    let mode = trigger_mode_of(trigger);
    if mode == TriggerMode::Unknown {
        return BossCellCheck {
            reachable: None,
            reason: format!("无法确认触发方式：{}。", trigger_basis_of(trigger)),
            candidates: Vec::new(),
        };
    }
    if mode == TriggerMode::Auto {
        return BossCellCheck {
            reachable: Some(true),
            reason: String::new(),
            candidates: Vec::new(),
        };
    }
    let lookup = raw_region(context, map_id);
    let Some(region) = lookup.region.as_ref() else {
        return BossCellCheck {
            reachable: None,
            reason: lookup
                .reason
                .unwrap_or_else(|| "碰撞数据不可用。".to_owned()),
            candidates: Vec::new(),
        };
    };
    let confirm = mode == TriggerMode::Confirm;
    if reachable(region, &[cell], confirm).is_some() {
        return BossCellCheck {
            reachable: Some(true),
            reason: String::new(),
            candidates: Vec::new(),
        };
    }
    let wall_suffix = if confirm {
        "，四邻也不可站"
    } else {
        "，站不上去"
    };
    BossCellCheck {
        reachable: Some(false),
        reason: format!(
            "地图 {map_id} 的 {} 是墙{wall_suffix}（{}）。",
            cell_text(cell),
            layers_text(lookup.map.as_ref())
        ),
        candidates: standable_candidates(region, cell),
    }
}
