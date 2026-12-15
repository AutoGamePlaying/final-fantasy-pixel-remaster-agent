//! Pure indexed lookups corresponding to runner plan reference keys (`docs/migration-plan.md` §2
//! principle 4, `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/query/query.ts`. Expressed only as numbers, filenames, and cells so
//! `ffpr-data` never imports runner. Missing and ambiguous keys never select a nearest or first
//! row. Name lookups are for display/manual debugging only: execution code must resolve ids, not
//! names.

use std::collections::BTreeSet;

use indexmap::IndexSet;

use crate::export::characters::{CharacterLevelStats, GameCharacter, character_level_from_growth};
use crate::export::types::{MapExitKind, MonsterReward};
use crate::script::FlagGraph;
use crate::script::npc_doors::NpcDoorOpener;

use super::event_battles::event_battle_groups;
use super::indexes::{cell_key, entity_key, flag_key, point_key};
use super::types::{
    CellObjects, CellTuple, EncounterGroup, EncounterGroupOrigin, EncounterRow, GameData,
    GameItemDetails, GameMap, LocatedExit, LocatedPoint, MagicRow, MapChest, MapEvent,
    MapHiddenItem, MapNpc, MapPoint, MonsterRow, QueryList, QueryResult, ShopDetails,
    TrilingualNames, WorldCellEncounter,
};

fn unique<T: Clone>(rows: &[T], description: &str) -> QueryResult<T> {
    if rows.len() == 1 {
        return QueryResult {
            value: Some(rows[0].clone()),
            reason: None,
        };
    }
    if rows.is_empty() {
        return QueryResult {
            value: None,
            reason: Some(format!("没有找到{description}。")),
        };
    }
    QueryResult {
        value: None,
        reason: Some(format!(
            "{description}有 {} 条，引用键不唯一，不能任选一条。",
            rows.len()
        )),
    }
}

fn non_empty<T>(values: Vec<T>, description: &str) -> QueryList<T> {
    if values.is_empty() {
        QueryList {
            values,
            reason: Some(format!("没有找到{description}。")),
        }
    } else {
        QueryList {
            values,
            reason: None,
        }
    }
}

/// `MapReference`: `map_id` resolves exactly one exported map.
pub fn map_by_id(data: &GameData, map_id: i64) -> QueryResult<GameMap> {
    let rows = data
        .indexes
        .maps
        .get(&map_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    unique(rows, &format!("地图 {map_id}"))
}

/// `EventReference`: `(map_id, file, entity_id)`, with `entity_id` scoped to that map layer.
pub fn event_by_id(
    data: &GameData,
    map_id: i64,
    file: &str,
    entity_id: i64,
) -> QueryResult<MapEvent> {
    let key = entity_key(map_id, file, entity_id);
    let rows = data
        .indexes
        .events
        .get(&key)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    unique(rows, &format!("地图 {map_id} 的事件 {file}#{entity_id}"))
}

/// `NpcReference`: the same key as `EventReference`, but resolved only in the `npcs` array.
pub fn npc_by_id(data: &GameData, map_id: i64, file: &str, entity_id: i64) -> QueryResult<MapNpc> {
    let key = entity_key(map_id, file, entity_id);
    let rows = data
        .indexes
        .npcs
        .get(&key)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    unique(rows, &format!("地图 {map_id} 的 NPC {file}#{entity_id}"))
}

/// `ChestReference`: `(map_id, flag_id)`, restricted to non-hidden rows in `chests`.
pub fn chest_by_flag(data: &GameData, map_id: i64, flag_id: i64) -> QueryResult<MapChest> {
    let key = flag_key(map_id, flag_id);
    let rows = data
        .indexes
        .chests
        .get(&key)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    unique(rows, &format!("地图 {map_id} 旗标 {flag_id} 的宝箱"))
}

/// `HiddenItemReference` flagged form: `(map_id, flag_id)` in `hidden_items`.
pub fn hidden_item_by_flag(
    data: &GameData,
    map_id: i64,
    flag_id: i64,
) -> QueryResult<MapHiddenItem> {
    let key = flag_key(map_id, flag_id);
    let rows = data
        .indexes
        .hidden_items_by_flag
        .get(&key)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    unique(rows, &format!("地图 {map_id} 旗标 {flag_id} 的隐藏道具"))
}

/// `HiddenItemReference` unflagged form: `(map_id, cell)`, adding `content_id` if needed.
pub fn hidden_item_at(
    data: &GameData,
    map_id: i64,
    cell: CellTuple,
    content_id: Option<i64>,
) -> QueryResult<MapHiddenItem> {
    let rows: Vec<MapHiddenItem> = data
        .indexes
        .hidden_items_by_cell
        .get(&cell_key(map_id, cell))
        .map(Vec::as_slice)
        .unwrap_or(&[])
        .iter()
        .filter(|item| {
            item.flag_id.is_none() && content_id.is_none_or(|cid| item.content_id == cid)
        })
        .cloned()
        .collect();
    let suffix = content_id.map_or_else(String::new, |cid| format!("、内容 {cid}"));
    unique(
        &rows,
        &format!(
            "地图 {map_id} 格子 ({},{}){suffix} 的无旗标隐藏道具",
            cell[0], cell[1]
        ),
    )
}

/// `ExitReference`: `(map_id, cell)`, then optional `to_map` and `to_point` narrow repeated exits.
/// No array position is accepted, so export reordering cannot change a reference's meaning.
pub fn exit_at(
    data: &GameData,
    map_id: i64,
    cell: CellTuple,
    to_map: Option<i64>,
    to_point: Option<i64>,
) -> QueryResult<LocatedExit> {
    let rows: Vec<LocatedExit> = data
        .indexes
        .exits
        .get(&cell_key(map_id, cell))
        .map(Vec::as_slice)
        .unwrap_or(&[])
        .iter()
        .filter(|exit| {
            to_map.is_none_or(|target_map| exit.to_map == target_map)
                && to_point.is_none_or(|target_point| exit.to_point == Some(target_point))
        })
        .cloned()
        .collect();
    let suffix = format!(
        "{}{}",
        to_map.map_or_else(String::new, |target_map| format!("、目的地图 {target_map}")),
        to_point.map_or_else(String::new, |target_point| format!("、落点 {target_point}")),
    );
    unique(
        &rows,
        &format!(
            "地图 {map_id} 格子 ({},{}){suffix} 的出口",
            cell[0], cell[1]
        ),
    )
}

/// `PointInReference`: `(map_id, point_id)`, the number an exit's `to_point` names.
pub fn point_by_id(data: &GameData, map_id: i64, point_id: i64) -> QueryResult<MapPoint> {
    let rows = data
        .indexes
        .points
        .get(&point_key(map_id, point_id))
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    unique(rows, &format!("地图 {map_id} 的到达点 {point_id}"))
}

/// `SavePointReference`: `(map_id, cell)`, with no dependence on marker ordering.
pub fn save_point_at(data: &GameData, map_id: i64, cell: CellTuple) -> QueryResult<LocatedPoint> {
    let rows = data
        .indexes
        .save_points
        .get(&cell_key(map_id, cell))
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let found = unique(
        rows,
        &format!("地图 {map_id} 格子 ({},{}) 的存档点", cell[0], cell[1]),
    );
    if found.value.is_some() {
        return found;
    }
    match save_room_point(data, map_id, cell) {
        Some(room) => QueryResult {
            value: Some(room),
            reason: None,
        },
        None => found,
    }
}

/// 12-14 live: the export no longer lists the type-0 `セーブポイント` decoys (the arrival cell
/// next to the same-named `GotoMap` into a sanctuary, e.g. Wind Shrine 2F map 203 (16,10)). Plans
/// written against the old knowledge still name that cell; it means the sanctuary's single real
/// save point (map 204 (6,7)), so resolve to it only when the entrance link and the save point are
/// unique.
fn save_room_point(data: &GameData, map_id: i64, cell: CellTuple) -> Option<LocatedPoint> {
    let map = map_by_id(data, map_id).value?;
    let doors: Vec<_> = map
        .exits
        .iter()
        .filter(|exit| {
            exit.kind == MapExitKind::Goto
                && (exit.name.contains("セーブポイント") || exit.name.contains("SavePoint"))
                && exit.cell[0]
                    .abs_diff(cell[0])
                    .saturating_add(exit.cell[1].abs_diff(cell[1]))
                    <= 1
        })
        .collect();
    if doors.len() != 1 {
        return None;
    }
    let door = doors[0];
    let room = map_by_id(data, door.to_map).value?;
    if room.save_points.len() != 1 {
        return None;
    }
    let only = &room.save_points[0];
    let rows = data
        .indexes
        .save_points
        .get(&cell_key(room.id, only.cell))
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    unique(rows, "").value
}

/// `RestorePointReference`: `(map_id, cell)`, independently of any save point on that cell.
pub fn restore_point_at(
    data: &GameData,
    map_id: i64,
    cell: CellTuple,
) -> QueryResult<LocatedPoint> {
    let rows = data
        .indexes
        .restore_points
        .get(&cell_key(map_id, cell))
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    unique(
        rows,
        &format!("地图 {map_id} 格子 ({},{}) 的回复点", cell[0], cell[1]),
    )
}

/// `ShopReference`: `shop_id` joins static products to every clerk carrying that `shop_id`.
///
/// 11-11: a product group's own `mapId`/`kind` can point at another town; the map files' clerk
/// `shopId` and map titles are the reliable place, so location comes only from clerks.
pub fn shop_by_id(data: &GameData, shop_id: i64) -> QueryResult<ShopDetails> {
    let rows = data
        .indexes
        .shops
        .get(&shop_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    unique(rows, &format!("商店 {shop_id}"))
}

/// Resolves one unique [`MonsterRow`] by monster id.
pub fn monster_by_id(data: &GameData, monster_id: i64) -> QueryResult<MonsterRow> {
    let rows = data
        .indexes
        .monsters
        .get(&monster_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    unique(rows, &format!("怪物 {monster_id}"))
}

/// Battle reward from `Data/Master/monster.csv`. A missing row stays missing: callers must not
/// turn it into zero exp or zero gil (`docs/migration-plan.md` §9's "unknown is not no effect").
pub fn monster_reward_by_id(data: &GameData, monster_id: i64) -> QueryResult<MonsterReward> {
    match data.indexes.monster_rewards.get(&monster_id) {
        Some(reward) => QueryResult {
            value: Some(*reward),
            reason: None,
        },
        None => QueryResult {
            value: None,
            reason: Some(format!("没有找到怪物 {monster_id} 的 monster.csv 奖励。")),
        },
    }
}

/// Bestiary numbers are not unique in the FF5 export: the same book id can cover a normal row, an
/// unused variant, and a `？？？？` row. Return every row and let the caller choose; never pick
/// the first one.
pub fn monsters_by_book_id(data: &GameData, book_id: i64) -> QueryList<MonsterRow> {
    let rows = data
        .indexes
        .monsters_by_book_id
        .get(&book_id)
        .cloned()
        .unwrap_or_default();
    non_empty(rows, &format!("图鉴 {book_id} 号怪物"))
}

/// Map-scoped random encounters only (`map.csv`'s `monster_set_id`).
///
/// Rows with scope `"area"` are world-map grid cells from `encount_area.csv`; their `area_id` is
/// that table's id, not `map.csv`'s `area_id`. Falling back by map area put the level-20 sea table
/// on Tule village and the meteor cave and doubled the fake game's levels (11-23 task 62).
/// World-map encounters need the party's world cell, which is a position query, not a map query.
pub fn encounters_for_map(data: &GameData, map_id: i64) -> QueryList<EncounterRow> {
    let map = map_by_id(data, map_id);
    if map.value.is_none() {
        return QueryList {
            values: Vec::new(),
            reason: map.reason,
        };
    }
    let values: Vec<EncounterRow> = data
        .encounters
        .iter()
        .filter(|row| row.map_id == Some(map_id))
        .cloned()
        .collect();
    non_empty(values, &format!("地图 {map_id} 的遇敌"))
}

/// Rows of one encounter area from `encount_area.csv`; use a real area id, never `map.area_id`.
pub fn encounters_for_area(data: &GameData, area_id: i64) -> QueryList<EncounterRow> {
    let values: Vec<EncounterRow> = data
        .encounters
        .iter()
        .filter(|row| row.area_id == Some(area_id))
        .cloned()
        .collect();
    non_empty(values, &format!("遇敌区 {area_id} 的遇敌"))
}

/// Task 69: the world-map chain for one cell. `encount_grid.json` selects the area grid number,
/// the map's attribute layer selects the foot/terrain column 1..32, and that column's
/// `monster_set.csv` row supplies the weighted parties. A cell with no grid, no area, or no foot
/// table is a miss with a Chinese reason, never an empty success. A cell inside an `object_type`
/// 23 `NonEncountArea` is a deliberate no-encounter cell (task 71).
pub fn encounters_for_world_cell(
    data: &GameData,
    map_id: i64,
    cell: CellTuple,
) -> QueryResult<WorldCellEncounter> {
    let map = map_by_id(data, map_id);
    if map.value.is_none() {
        return QueryResult {
            value: None,
            reason: map.reason,
        };
    }
    let world = &data.world_encounters;
    if world.maps.is_empty() {
        return QueryResult {
            value: None,
            reason: Some(format!("没有 {} 的世界地图遇敌导出。", data.game)),
        };
    }
    let Some(mapping) = world.maps.get(&map_id) else {
        return QueryResult {
            value: None,
            reason: Some(format!("地图 {map_id} 不是带遇敌格的世界地图。")),
        };
    };
    let Some(grid) = world.grids.get(&mapping.grid_id) else {
        return QueryResult {
            value: None,
            reason: Some(format!(
                "地图 {map_id} 的遇敌格 {} 没有导出。",
                mapping.grid_id
            )),
        };
    };
    let x = cell[0];
    let y = cell[1];
    if x < 0 || y < 0 {
        return QueryResult {
            value: None,
            reason: Some(format!("格 ({x},{y}) 不是世界地图上的整数格。")),
        };
    }
    if x >= mapping.width || y >= mapping.height {
        return QueryResult {
            value: None,
            reason: Some(format!(
                "格 ({x},{y}) 超出地图 {map_id} 的遇敌格范围 {}×{}。",
                mapping.width, mapping.height
            )),
        };
    }
    let stopped = mapping
        .non_encount_areas
        .iter()
        .any(|rect| x >= rect.x1 && x <= rect.x2 && y >= rect.y1 && y <= rect.y2);
    if stopped {
        return QueryResult {
            value: None,
            reason: Some(format!("格 ({x},{y}) 在世界地图 {map_id} 的遇敌停止区里。")),
        };
    }
    let index = y
        .checked_mul(mapping.width)
        .and_then(|row_offset| row_offset.checked_add(x))
        .and_then(|idx| usize::try_from(idx).ok());
    let grid_number = index.and_then(|idx| grid.cells.get(idx).copied());
    let Some(grid_number) = grid_number.filter(|&number| number > 0) else {
        return QueryResult {
            value: None,
            reason: Some(format!("格 ({x},{y}) 没有遇敌区格号。")),
        };
    };
    let Some(area) = world.areas.get(&grid_number) else {
        return QueryResult {
            value: None,
            reason: Some(format!(
                "格 ({x},{y}) 的格号 {grid_number} 没有对应的遇敌区。"
            )),
        };
    };
    let foot = index
        .and_then(|idx| mapping.feet.get(idx).copied())
        .unwrap_or(0);
    if foot <= 0 {
        return QueryResult {
            value: None,
            reason: Some(format!("格 ({x},{y}) 没有地形属性，不能选 foot 表。")),
        };
    }
    let foot_row = area.feet.iter().find(|row| row.foot == foot);
    let Some(foot_row) = foot_row.filter(|row| row.monster_set_id > 0 && !row.groups.is_empty())
    else {
        return QueryResult {
            value: None,
            reason: Some(format!("格 ({x},{y}) 的 foot{foot:02} 没有遇敌组。")),
        };
    };
    QueryResult {
        value: Some(WorldCellEncounter {
            map_id,
            cell: [x, y],
            grid_id: mapping.grid_id,
            grid_number,
            area_id: area.id,
            foot,
            monster_set_id: foot_row.monster_set_id,
            groups: foot_row.groups.clone(),
        }),
        reason: None,
    }
}

/// `BossReference`: `group_id` determines one `monster_ids` list, from terrain rows,
/// `monster_party.csv`, and scripted `Encount`/`EncountBoss` effects. Passing the flag graph adds
/// event-only groups (FF5 441/442/443); without it only terrain rows are visible. Repeated terrain
/// rows stay in `rows`.
pub fn encounter_group_by_id(
    data: &GameData,
    group_id: i64,
    graph: Option<&FlagGraph>,
) -> QueryResult<EncounterGroup> {
    let rows: Vec<EncounterRow> = data
        .indexes
        .encounter_groups
        .get(&group_id)
        .cloned()
        .unwrap_or_default();
    let battles = match graph {
        None => Vec::new(),
        Some(graph) => event_battle_groups(graph)
            .into_iter()
            .filter(|battle| battle.group_id == group_id)
            .collect(),
    };
    if rows.is_empty() && battles.is_empty() {
        return QueryResult {
            value: None,
            reason: Some(format!("没有找到遇敌组 {group_id}。")),
        };
    }
    let party = data
        .indexes
        .monster_parties
        .get(&group_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let event_lists: Vec<&[i64]> = data
        .events
        .iter()
        .filter_map(|event| {
            if event.encounter_group_id != Some(group_id) {
                return None;
            }
            event
                .monster_ids
                .as_deref()
                .filter(|monster_ids| !monster_ids.is_empty())
        })
        .collect();
    let mut candidates: Vec<&[i64]> = Vec::new();
    if !party.is_empty() {
        candidates.push(party);
    }
    for row in &rows {
        candidates.push(&row.monster_ids);
    }
    candidates.extend(event_lists);

    let first = candidates.first().copied();
    if let Some(first_ids) = first
        && candidates
            .iter()
            .any(|ids| !same_monster_ids(ids, first_ids))
    {
        return QueryResult {
            value: None,
            reason: Some(format!(
                "遇敌组 {group_id} 的怪物列表在遇敌表、怪物编组和事件脚本之间不一致，不能确定编组。"
            )),
        };
    }
    let monster_ids: Vec<i64> = rows
        .first()
        .map(|row| row.monster_ids.clone())
        .or_else(|| first.map(|ids| ids.to_vec()))
        .unwrap_or_default();
    let mut origins: Vec<EncounterGroupOrigin> = Vec::new();
    if !rows.is_empty() {
        origins.push(EncounterGroupOrigin::Random {
            boss: false,
            rows: rows.clone(),
        });
    }
    for battle in &battles {
        origins.push(EncounterGroupOrigin::Event {
            boss: battle.boss,
            map_id: battle.map_id,
            event_id: battle.event_id.clone(),
            object_name: battle.object_name.clone(),
            script_name: battle.script_name.clone(),
        });
    }
    let monster_names = monster_ids
        .iter()
        .map(|&monster_id| monster_name_of(data, monster_id))
        .collect();
    let boss = battles.iter().any(|battle| battle.boss);
    QueryResult {
        value: Some(EncounterGroup {
            group_id,
            monster_ids,
            monster_names: Some(monster_names),
            rows,
            origins: Some(origins),
            boss: Some(boss),
        }),
        reason: None,
    }
}

/// `BossReference` that must be started by `EncountBoss`. A story `Encount` group is still
/// returned by [`encounter_group_by_id`], but not here: the gate must not accept an ordinary
/// scripted battle.
pub fn boss_group_by_id(
    data: &GameData,
    group_id: i64,
    graph: Option<&FlagGraph>,
) -> QueryResult<EncounterGroup> {
    let group = encounter_group_by_id(data, group_id, graph);
    let Some(value) = &group.value else {
        return group;
    };
    if graph.is_none() {
        return QueryResult {
            value: None,
            reason: Some(format!(
                "没有提供旗标图，不知道遇敌组 {group_id} 是否由 EncountBoss 触发。"
            )),
        };
    }
    let boss = value
        .origins
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .any(|origin| matches!(origin, EncounterGroupOrigin::Event { boss: true, .. }));
    if !boss {
        return QueryResult {
            value: None,
            reason: Some(format!(
                "遇敌组 {group_id} 不是由 EncountBoss 触发，不能当首领战。"
            )),
        };
    }
    group
}

fn same_monster_ids(left: &[i64], right: &[i64]) -> bool {
    let sorted_left: BTreeSet<i64> = left.iter().copied().collect();
    let sorted_right: BTreeSet<i64> = right.iter().copied().collect();
    sorted_left == sorted_right
}

/// One monster id's display name, or `None` when the row is missing or ambiguous.
fn monster_name_of(data: &GameData, monster_id: i64) -> Option<String> {
    let mut names: IndexSet<&str> = IndexSet::new();
    if let Some(rows) = data.indexes.monsters.get(&monster_id) {
        for row in rows {
            if let Some(name) = row.name.as_deref()
                && !name.is_empty()
            {
                names.insert(name);
            }
        }
    }
    if names.len() == 1 {
        names.into_iter().next().map(str::to_owned)
    } else {
        None
    }
}

/// Resolves one unique [`GameItemDetails`] by item id.
pub fn item_by_id(data: &GameData, item_id: i64) -> QueryResult<GameItemDetails> {
    let rows = data
        .indexes
        .items
        .get(&item_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    unique(rows, &format!("道具 {item_id}"))
}

/// Magic rows are keyed by the `Ability` id the game's magic menu reports.
pub fn magic_by_id(data: &GameData, magic_id: i64) -> QueryResult<MagicRow> {
    let rows: Vec<MagicRow> = data
        .magic
        .iter()
        .filter(|row| row.id == magic_id)
        .cloned()
        .collect();
    unique(&rows, &format!("魔法 {magic_id}"))
}

/// Exact name match; a `null` name in the bridge table can be filled from the content export.
pub fn magic_named(data: &GameData, name: &str) -> QueryList<MagicRow> {
    let rows: Vec<MagicRow> = data
        .magic
        .iter()
        .filter(|row| row.name.as_deref() == Some(name))
        .cloned()
        .collect();
    non_empty(rows, &format!("名称为「{name}」的魔法"))
}

/// Resolves one unique [`GameCharacter`] by character id.
pub fn character_by_id(data: &GameData, character_id: i64) -> QueryResult<GameCharacter> {
    let rows = data
        .indexes
        .characters
        .get(&character_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    unique(rows, &format!("角色 {character_id}"))
}

/// Exact trilingual name match for characters.
pub fn characters_named(data: &GameData, name: &str) -> QueryList<GameCharacter> {
    let rows: Vec<GameCharacter> = data
        .characters
        .iter()
        .filter(|character| matches_names(Some(&character.names), name))
        .cloned()
        .collect();
    non_empty(rows, &format!("三语名为「{name}」的角色"))
}

/// Computes one character's level parameters from `character_growth`.
pub fn character_level_at(
    data: &GameData,
    character_id: i64,
    level: i64,
) -> QueryResult<CharacterLevelStats> {
    let character = character_by_id(data, character_id);
    let Some(character_value) = character.value else {
        return QueryResult {
            value: None,
            reason: character.reason,
        };
    };
    let rows: Vec<_> = data
        .character_growth
        .iter()
        .filter(|row| row.group_id == character_value.growth_curve_group_id && row.level == level)
        .copied()
        .collect();
    let growth = unique(&rows, &format!("角色 {character_id} 的 {level} 级成长"));
    let Some(growth_value) = growth.value else {
        return QueryResult {
            value: None,
            reason: growth.reason,
        };
    };
    QueryResult {
        value: Some(character_level_from_growth(&character_value, &growth_value)),
        reason: None,
    }
}

/// Computes one character's level from cumulative experience using `character_experience`.
pub fn character_level_for_experience(
    data: &GameData,
    character_id: i64,
    experience: i64,
) -> QueryResult<i64> {
    let character = character_by_id(data, character_id);
    let Some(character_value) = character.value else {
        return QueryResult {
            value: None,
            reason: character.reason,
        };
    };
    let mut rows: Vec<_> = data
        .character_experience
        .iter()
        .filter(|row| {
            row.group_id == character_value.experience_table_group_id
                && row.total_experience <= experience
        })
        .copied()
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.level));
    let Some(first) = rows.first().copied() else {
        return QueryResult {
            value: None,
            reason: Some(format!(
                "角色 {character_id} 的经验 {experience} 在 exp_table.csv 里找不到等级。"
            )),
        };
    };
    if rows[1..].iter().any(|row| row.level == first.level) {
        return QueryResult {
            value: None,
            reason: Some(format!(
                "角色 {character_id} 的经验表有重复等级 {}。",
                first.level
            )),
        };
    }
    QueryResult {
        value: Some(first.level),
        reason: None,
    }
}

fn matches_names(names: Option<&TrilingualNames>, wanted: &str) -> bool {
    let Some(names) = names else {
        return false;
    };
    names.ja.as_deref() == Some(wanted)
        || names.en.as_deref() == Some(wanted)
        || names.zhc.as_deref() == Some(wanted)
}

/// Exact trilingual title match for display/debugging; execution must use `map_id` instead.
pub fn maps_named(data: &GameData, name: &str) -> QueryList<GameMap> {
    let rows: Vec<GameMap> = data
        .maps
        .iter()
        .filter(|map| matches_names(map.title.as_ref(), name))
        .cloned()
        .collect();
    non_empty(rows, &format!("三语名为「{name}」的地图"))
}

/// Exact trilingual content-name match for display/debugging; execution must use item id.
pub fn items_named(data: &GameData, name: &str) -> QueryList<GameItemDetails> {
    let rows: Vec<GameItemDetails> = data
        .items
        .iter()
        .filter(|item| matches_names(Some(&item.names), name))
        .cloned()
        .collect();
    non_empty(rows, &format!("三语名为「{name}」的道具"))
}

/// Returns every object exactly on the cell, grouped by kind; several objects of one kind stay in
/// their arrays and the caller decides what to do. No event rectangle is expanded into nearby
/// cells: this answers "what is on this cell", not "what could trigger from here".
pub fn objects_at(data: &GameData, map_id: i64, cell: CellTuple) -> QueryResult<CellObjects> {
    let description = format!("地图 {map_id} 格子 ({},{}) 的对象", cell[0], cell[1]);
    match data.indexes.objects.get(&cell_key(map_id, cell)) {
        Some(value) => QueryResult {
            value: Some(value.clone()),
            reason: None,
        },
        None => QueryResult {
            value: None,
            reason: Some(format!("没有找到{description}。")),
        },
    }
}

/// Doors on `map_id` opened by a unique same-map NPC script (empty when none are known).
pub fn npc_door_openers_for_map(data: &GameData, map_id: i64) -> Vec<NpcDoorOpener> {
    data.npc_door_openers
        .iter()
        .filter(|opener| opener.map_id == map_id)
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    use serde_json::json;

    use crate::export::{
        CharacterExperienceRow, CharacterGrowthRow, CharacterStats, GameCharacter,
        GameMapPointEntry, ItemRestores, ItemRevive, MapExit, MapExitKind, MonsterReward,
        TrilingualNames, WorldEncounterGroup, has_verified_game_export, parse_world_encounters,
    };
    use crate::query::{GameData, MapPoint, PointKind, WorldCellEncounter, load_game_data};
    use crate::shared::{Env, deps_dir};

    use super::{
        character_by_id, character_level_at, character_level_for_experience, characters_named,
        chest_by_flag, encounter_group_by_id, encounters_for_area, encounters_for_map,
        encounters_for_world_cell, event_by_id, exit_at, hidden_item_at, hidden_item_by_flag,
        item_by_id, items_named, magic_by_id, magic_named, map_by_id, maps_named, monster_by_id,
        monster_reward_by_id, monsters_by_book_id, npc_by_id, npc_door_openers_for_map, objects_at,
        point_by_id, restore_point_at, save_point_at, shop_by_id,
    };

    fn fixture_game_data() -> Arc<GameData> {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("data")
            .join("query")
            .to_string_lossy()
            .into_owned();
        let env = Env::from_pairs([
            ("FFPR_DEPS", root.as_str()),
            ("FFPR_GAME_EXPORT", root.as_str()),
        ]);
        load_game_data("ff1", &env).expect("fixture game data loads")
    }

    /// Ported from `test/data/query/lookups/query.test.ts`.
    #[test]
    fn map_by_id_resolves_map_with_trilingual_title_and_static_area_name() {
        let data = fixture_game_data();
        let hit = map_by_id(&data, 1);
        assert_eq!(hit.reason, None);
        let map = hit.value.expect("map 1 resolves");
        assert_eq!(
            map.title.as_ref().and_then(|title| title.en.as_deref()),
            Some("Test Town")
        );
        assert_eq!(map.area_name.as_deref(), Some("测试镇"));
        assert_eq!(map.area_type.as_deref(), Some("0"));

        let miss = map_by_id(&data, 99);
        assert_eq!(miss.value, None);
        assert!(
            miss.reason
                .as_deref()
                .unwrap_or("")
                .contains("没有找到地图 99")
        );
    }

    /// Ported from `test/data/query/lookups/query.test.ts`.
    #[test]
    fn event_and_npc_references_are_scoped_by_map_file_and_entity_id() {
        let data = fixture_game_data();
        let event = event_by_id(&data, 1, "ev_town.json", 7);
        assert_eq!(event.reason, None);
        assert_eq!(
            event.value.as_ref().map(|ev| ev.name.as_str()),
            Some("测试事件甲")
        );
        let event_miss = event_by_id(&data, 1, "ev_town.json", 8);
        assert_eq!(event_miss.value, None);
        assert!(
            event_miss
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("没有找到")
        );

        let npc = npc_by_id(&data, 1, "entity_default.json", 8);
        assert_eq!(npc.reason, None);
        assert_eq!(
            npc.value.as_ref().map(|row| row.name.as_str()),
            Some("测试路人")
        );
        assert_eq!(npc_by_id(&data, 1, "entity_default.json", 7).value, None);
    }

    /// Ported from `test/data/query/lookups/query.test.ts`.
    #[test]
    fn visible_chests_resolve_by_flag_and_hidden_chests_are_hidden_items_only() {
        let data = fixture_game_data();
        let chest = chest_by_flag(&data, 1, 11);
        assert_eq!(chest.reason, None);
        assert_eq!(chest.value.map(|row| row.content_id), Some(10));
        assert_eq!(chest_by_flag(&data, 1, 99).value, None);
        assert_eq!(
            chest_by_flag(&data, 2, 13).value,
            None,
            "hidden chest is not a visible chest"
        );

        let hidden_chest = hidden_item_by_flag(&data, 2, 13);
        assert_eq!(hidden_chest.reason, None);
        assert_eq!(hidden_chest.value.map(|row| row.content_id), Some(14));
    }

    /// Ported from `test/data/query/lookups/query.test.ts`.
    #[test]
    fn hidden_items_resolve_by_flag_or_by_cell_plus_content_id_when_unflagged() {
        let data = fixture_game_data();
        let flagged = hidden_item_by_flag(&data, 1, 12);
        assert_eq!(flagged.reason, None);
        assert_eq!(flagged.value.map(|row| row.content_id), Some(11));
        assert_eq!(hidden_item_by_flag(&data, 1, 99).value, None);

        let by_cell = hidden_item_at(&data, 1, [7, 7], None);
        assert_eq!(by_cell.reason, None);
        assert_eq!(
            by_cell.value.map(|row| row.content_id),
            Some(12),
            "the flagged row on that cell is not an unflagged hit"
        );

        let ambiguous = hidden_item_at(&data, 1, [9, 9], None);
        assert_eq!(ambiguous.value, None);
        assert!(
            ambiguous
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("有 2 条")
        );
        assert_eq!(
            hidden_item_at(&data, 1, [9, 9], Some(20))
                .value
                .map(|row| row.content_id),
            Some(20)
        );
        assert_eq!(hidden_item_at(&data, 1, [9, 9], Some(99)).value, None);
    }

    /// Ported from `test/data/query/lookups/query.test.ts`.
    #[test]
    fn exits_narrow_repeated_cells_by_to_map_and_to_point() {
        let data = fixture_game_data();
        let single = exit_at(&data, 1, [7, 7], None, None);
        assert_eq!(single.reason, None);
        let exit = single.value.expect("single exit resolves");
        assert_eq!(exit.to_map, 2);
        assert_eq!(exit.to_point, Some(3));

        let ambiguous = exit_at(&data, 2, [2, 2], None, None);
        assert_eq!(ambiguous.value, None);
        assert!(
            ambiguous
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("有 2 条")
        );
        assert_eq!(
            exit_at(&data, 2, [2, 2], Some(1), None)
                .value
                .and_then(|row| row.to_point),
            Some(1)
        );
        assert_eq!(
            exit_at(&data, 2, [2, 2], Some(3), None)
                .value
                .expect("exit to map 3 resolves")
                .to_point,
            None
        );
        assert_eq!(exit_at(&data, 1, [7, 7], Some(2), Some(99)).value, None);
    }

    /// Ported from `test/data/query/lookups/query.test.ts`.
    #[test]
    fn arrival_points_resolve_by_their_point_in_number() {
        let data = fixture_game_data();
        let hit = point_by_id(&data, 1, 3);
        assert_eq!(hit.reason, None);
        assert_eq!(
            hit.value,
            Some(MapPoint {
                map_id: 1,
                point: GameMapPointEntry {
                    id: 3,
                    cell: [4, 5],
                    layer: Some(1),
                    direction: Some(4),
                },
            })
        );
        let miss = point_by_id(&data, 1, 9);
        assert_eq!(miss.value, None);
        assert!(
            miss.reason
                .as_deref()
                .unwrap_or("")
                .contains("没有找到地图 1 的到达点 9")
        );
    }

    /// Ported from `test/data/query/lookups/query.test.ts`.
    #[test]
    fn save_and_restore_points_resolve_independently_by_cell() {
        let data = fixture_game_data();
        assert_eq!(
            save_point_at(&data, 1, [7, 7])
                .value
                .map(|point| point.kind),
            Some(PointKind::Save)
        );
        assert_eq!(save_point_at(&data, 1, [5, 5]).value, None);
        assert_eq!(
            restore_point_at(&data, 1, [7, 7])
                .value
                .map(|point| point.kind),
            Some(PointKind::Restore)
        );
        assert_eq!(restore_point_at(&data, 1, [5, 5]).value, None);
    }

    #[test]
    fn save_point_at_resolves_adjacent_save_room_goto_when_unique() {
        let mut data = (*fixture_game_data()).clone();
        // Add a sanctuary door on map 2 at (8,8) pointing into map 1 (which has a single save point at (7,7)).
        let sanctuary_exit = MapExit {
            cell: [8, 8],
            name: "セーブポイント".to_owned(),
            to_map: 1,
            to_point: Some(3),
            kind: MapExitKind::Goto,
            layer: None,
            condition: None,
            allowed_transport: None,
            requires_vehicle: None,
            vehicle_after_exit: None,
            vehicle_source: None,
        };
        if let Some(map_two) = data
            .indexes
            .maps
            .get_mut(&2)
            .and_then(|rows| rows.first_mut())
        {
            map_two.file.exits.push(sanctuary_exit);
        }
        let resolved = save_point_at(&data, 2, [8, 9]);
        assert_eq!(resolved.reason, None);
        let point = resolved.value.expect("sanctuary save point resolves");
        assert_eq!(point.map_id, 1);
        assert_eq!(point.cell, [7, 7]);
    }

    /// Ported from `test/data/query/lookups/query.test.ts`.
    #[test]
    fn shop_location_comes_from_clerk_shop_id_not_static_product_group_map_id() {
        let data = fixture_game_data();
        let hit = shop_by_id(&data, 100);
        assert_eq!(hit.reason, None);
        let shop = hit.value.expect("shop 100 resolves");
        assert_eq!(
            shop.area_name.as_deref(),
            Some("错误地点"),
            "static display text is kept as is"
        );
        assert_eq!(shop.clerks.len(), 1);
        let clerk = &shop.clerks[0];
        assert_eq!(clerk.map_id, 1);
        assert_eq!(clerk.cell, [5, 5]);
        assert_eq!(shop.products.first().and_then(|p| p.item_id), Some(10));

        let miss = shop_by_id(&data, 999);
        assert_eq!(miss.value, None);
        assert!(
            miss.reason
                .as_deref()
                .unwrap_or("")
                .contains("没有找到商店 999")
        );
    }

    /// Ported from `test/data/query/lookups/query.test.ts`.
    #[test]
    fn monsters_resolve_by_id_and_every_row_with_bestiary_number_is_returned() {
        let data = fixture_game_data();
        let hit = monster_by_id(&data, 50);
        assert_eq!(hit.reason, None);
        assert_eq!(
            hit.value.and_then(|row| row.name),
            Some("测试怪".to_owned())
        );
        assert_eq!(monster_by_id(&data, 999).value, None);

        let book_ids: Vec<i64> = monsters_by_book_id(&data, 500)
            .values
            .into_iter()
            .map(|monster| monster.id)
            .collect();
        assert_eq!(book_ids, vec![50]);
        let miss_book = monsters_by_book_id(&data, 999);
        assert!(miss_book.values.is_empty());
        assert!(
            miss_book
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("没有找到图鉴 999")
        );

        let reward = monster_reward_by_id(&data, 50);
        assert_eq!(
            reward.value,
            Some(MonsterReward {
                exp: Some(30),
                gil: Some(15),
                abp: Some(2),
            })
        );
        assert_eq!(reward.reason, None);
        let miss_reward = monster_reward_by_id(&data, 999);
        assert_eq!(miss_reward.value, None);
        assert!(
            miss_reward
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("monster.csv 奖励")
        );
    }

    /// Ported from `test/data/query/lookups/query.test.ts`.
    #[test]
    fn encounters_for_map_returns_only_map_own_rows_never_map_area_rows() {
        let data = fixture_game_data();
        let map1_groups: Vec<i64> = encounters_for_map(&data, 1)
            .values
            .into_iter()
            .map(|row| row.group_id)
            .collect();
        assert_eq!(map1_groups, vec![700]);

        let map2 = encounters_for_map(&data, 2);
        assert!(map2.values.is_empty());
        assert!(map2.reason.as_deref().unwrap_or("").contains("没有找到"));
        let map3 = encounters_for_map(&data, 3);
        assert!(map3.values.is_empty());
        assert!(map3.reason.as_deref().unwrap_or("").contains("没有找到"));

        let area10: Vec<i64> = encounters_for_area(&data, 10)
            .values
            .into_iter()
            .map(|row| row.group_id)
            .collect();
        assert_eq!(area10, vec![701]);
        let area20: Vec<i64> = encounters_for_area(&data, 20)
            .values
            .into_iter()
            .map(|row| row.group_id)
            .collect();
        assert_eq!(area20, vec![702, 700]);
        assert!(encounters_for_area(&data, 99).values.is_empty());

        let group = encounter_group_by_id(&data, 700, None);
        assert_eq!(group.reason, None);
        let encounter = group.value.expect("group 700 resolves");
        assert_eq!(encounter.monster_ids, vec![50, 50]);
        assert_eq!(encounter.rows.len(), 2);
        assert_eq!(encounter_group_by_id(&data, 999, None).value, None);
    }

    /// Ported from `test/data/query/lookups/query.test.ts`.
    #[test]
    fn items_resolve_by_id_with_merged_static_details_and_by_exact_trilingual_name() {
        let data = fixture_game_data();
        let hit = item_by_id(&data, 10);
        assert_eq!(hit.reason, None);
        let item = hit.value.expect("item 10 resolves");
        assert_eq!(item.price, Some(30));
        assert_eq!(item.cures, vec!["毒".to_owned()]);
        assert_eq!(
            item.restores,
            Some(ItemRestores {
                hp: Some(100),
                mp: None,
                hp_percent: None,
                mp_percent: None,
                full_hp: None,
                full_mp: None,
            })
        );
        assert_eq!(
            item.revive,
            Some(ItemRevive {
                hp: None,
                hp_percent: Some(25.0),
                full_hp: None,
            })
        );
        assert_eq!(item_by_id(&data, 999).value, None);

        let potion_ids: Vec<i64> = items_named(&data, "Test Potion")
            .values
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(potion_ids, vec![10]);
        let sword_ids: Vec<i64> = items_named(&data, "测试剑")
            .values
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(sword_ids, vec![20]);
        assert!(
            items_named(&data, "test potion").values.is_empty(),
            "exact match, not fuzzy"
        );
    }

    /// Ported from `test/data/query/lookups/query.test.ts`.
    #[test]
    fn magic_names_fall_back_to_content_export_and_magic_lookups_use_ability_ids() {
        let data = fixture_game_data();
        let hit = magic_by_id(&data, 900);
        assert_eq!(hit.reason, None);
        let magic = hit.value.expect("magic 900 resolves");
        assert_eq!(magic.name.as_deref(), Some("测试魔法"));
        assert_eq!(magic.school.as_deref(), Some("White"));
        assert_eq!(magic_by_id(&data, 999).value, None);
        let named_ids: Vec<i64> = magic_named(&data, "测试魔法")
            .values
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(named_ids, vec![900]);
    }

    /// Ported from `test/data/query/lookups/query.test.ts`.
    #[test]
    fn map_names_are_exact_trilingual_matches_for_display_and_debugging_only() {
        let data = fixture_game_data();
        let hit = maps_named(&data, "Test Cave");
        let ids: Vec<i64> = hit.values.iter().map(|map| map.id).collect();
        assert_eq!(ids, vec![2]);
        assert_eq!(hit.reason, None);
        assert!(maps_named(&data, "cave").values.is_empty());
    }

    /// Ported from `test/data/query/lookups/query.test.ts`.
    #[test]
    fn objects_at_lists_every_object_on_shared_cell_and_nothing_from_neighbours() {
        let data = fixture_game_data();
        let hit = objects_at(&data, 1, [7, 7]);
        assert_eq!(hit.reason, None);
        let objects = hit.value.expect("cell (7,7) has objects");
        assert_eq!(objects.events.len(), 2);
        assert_eq!(objects.npcs.len(), 1);
        assert_eq!(objects.chests.len(), 1);
        assert_eq!(objects.hidden_items.len(), 2);
        assert_eq!(objects.exits.len(), 1);
        assert_eq!(objects.save_points.len(), 1);
        assert_eq!(objects.restore_points.len(), 1);

        let hidden_cell = objects_at(&data, 2, [3, 3])
            .value
            .expect("cell (3,3) has hidden chest");
        assert_eq!(hidden_cell.chests.len(), 0);
        assert_eq!(hidden_cell.hidden_items.len(), 1);

        let miss = objects_at(&data, 1, [1, 1]);
        assert_eq!(miss.value, None);
        assert!(
            miss.reason
                .as_deref()
                .unwrap_or("")
                .contains("没有找到地图 1 格子 (1,1) 的对象")
        );
    }

    /// Ported from `test/data/query/lookups/query.test.ts`.
    #[test]
    fn world_cells_resolve_grid_number_area_foot_column_and_weighted_parties() {
        let mut data = (*fixture_game_data()).clone();
        data.world_encounters = parse_world_encounters(
            &json!({
                "game": "ff1",
                "grids": [{ "id": 4, "width": 2, "height": 2, "rows": ["400,400", "400,402"] }],
                "maps": [{ "mapId": 1, "gridId": 4, "width": 2, "height": 2, "feet": ["5,17", "0,5"] }],
                "areas": [
                    {
                        "id": 900,
                        "gridNumber": 400,
                        "feet": [
                            {
                                "foot": 5,
                                "monsterSetId": 30,
                                "groups": [{ "partyId": 800, "weight": 7, "monsterIds": [50, 50] }],
                            },
                        ],
                    },
                ],
            }),
            None,
        )
        .expect("parse world encounters");

        let hit = encounters_for_world_cell(&data, 1, [0, 0]);
        assert_eq!(hit.reason, None);
        assert_eq!(
            hit.value,
            Some(WorldCellEncounter {
                map_id: 1,
                cell: [0, 0],
                grid_id: 4,
                grid_number: 400,
                area_id: 900,
                foot: 5,
                monster_set_id: 30,
                groups: vec![WorldEncounterGroup {
                    party_id: 800,
                    weight: 7,
                    monster_ids: vec![50, 50],
                }],
            })
        );
        assert!(
            encounters_for_world_cell(&data, 1, [1, 0])
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("没有遇敌组")
        );
        assert!(
            encounters_for_world_cell(&data, 1, [2, 0])
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("超出")
        );
        assert!(
            encounters_for_world_cell(&data, 2, [0, 0])
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("不是带遇敌格")
        );
    }

    /// Ported from `test/data/query/lookups/query.test.ts`.
    #[test]
    fn world_cell_inside_non_encount_area_reports_stopped_area() {
        let mut data = (*fixture_game_data()).clone();
        data.world_encounters = parse_world_encounters(
            &json!({
                "game": "ff1",
                "grids": [{ "id": 4, "width": 2, "height": 2, "rows": ["400,400", "400,402"] }],
                "maps": [
                    {
                        "mapId": 1,
                        "gridId": 4,
                        "width": 2,
                        "height": 2,
                        "feet": ["5,17", "0,5"],
                        "nonEncountAreas": [{ "x1": 0, "y1": 0, "x2": 0, "y2": 0 }],
                    },
                ],
                "areas": [
                    {
                        "id": 900,
                        "gridNumber": 400,
                        "feet": [
                            {
                                "foot": 5,
                                "monsterSetId": 30,
                                "groups": [{ "partyId": 800, "weight": 7, "monsterIds": [50, 50] }],
                            },
                        ],
                    },
                ],
            }),
            None,
        )
        .expect("parse world encounters");

        let stopped = encounters_for_world_cell(&data, 1, [0, 0]);
        assert_eq!(stopped.value, None);
        assert!(
            stopped
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("遇敌停止区")
        );
    }

    #[test]
    fn character_lookups_and_level_calculations_match_ts() {
        let mut data = (*fixture_game_data()).clone();
        let stats = CharacterStats {
            strength: 10,
            vitality: 16,
            agility: 12,
            intelligence: 8,
            spirit: 8,
            magic: 8,
            luck: 10,
        };
        let hero = GameCharacter {
            id: 1,
            names: TrilingualNames {
                ja: Some("バッツ".to_owned()),
                en: Some("Bartz".to_owned()),
                zhc: Some("巴兹".to_owned()),
            },
            initial_job_id: 1,
            initial_job_names: TrilingualNames {
                ja: None,
                en: Some("Freelancer".to_owned()),
                zhc: None,
            },
            initial_level: 1,
            initial_experience: 0,
            initial_hp: 40,
            initial_mp: 10,
            initial_stats: stats,
            growth_curve_group_id: 7,
            experience_table_group_id: 9,
            base_hp: 30,
            base_mp: 10,
            base_stats: stats,
            job_stats: CharacterStats::default(),
        };
        data.characters = vec![hero.clone()];
        data.indexes.characters.insert(1, vec![hero]);
        data.character_growth = vec![CharacterGrowthRow {
            group_id: 7,
            level: 2,
            hp: 40,
            mp: 12,
            stats: CharacterStats {
                strength: 1,
                vitality: 0,
                agility: 0,
                intelligence: 0,
                spirit: 0,
                magic: 0,
                luck: 0,
            },
        }];
        data.character_experience = vec![
            CharacterExperienceRow {
                group_id: 9,
                level: 1,
                total_experience: 0,
            },
            CharacterExperienceRow {
                group_id: 9,
                level: 2,
                total_experience: 100,
            },
        ];

        assert_eq!(character_by_id(&data, 1).reason, None);
        assert_eq!(characters_named(&data, "巴兹").values.len(), 1);
        assert!(characters_named(&data, "不存在").values.is_empty());

        let lvl2 = character_level_at(&data, 1, 2);
        assert_eq!(lvl2.reason, None);
        assert_eq!(lvl2.value.map(|v| v.level), Some(2));
        assert_eq!(character_level_for_experience(&data, 1, 150).value, Some(2));
        assert_eq!(character_level_for_experience(&data, 1, 50).value, Some(1));
        assert!(
            character_level_for_experience(&data, 1, -1)
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("找不到等级")
        );
    }

    /// Ported from `test/data/script/npc-doors.test.ts` ("真实 FF5 数据：地图 31 的两个柜台都得到 NPC entity 8 和选项 0").
    #[test]
    fn real_ff5_map_31_counters_resolve_to_npc_entity_8_and_choice_0() {
        let env = Env::process();
        let has_knowledge = deps_dir(&env)
            .join("knowledge")
            .join("ff5")
            .join("files")
            .join("summary.json")
            .exists();
        if !has_knowledge || !has_verified_game_export("ff5", &env) {
            eprintln!(
                "skipping real FF5 map 31 NPC door opener test: missing knowledge/ff5 or verified FF5 export"
            );
            return;
        }
        let data = load_game_data("ff5", &env).expect("load FF5 game data");
        let openers = npc_door_openers_for_map(&data, 31);
        assert_eq!(openers.len(), 2);
        let by_door_id: HashMap<i64, _> = openers
            .iter()
            .map(|item| (item.door.entity_id, item))
            .collect();
        for (door_entity_id, cell) in [(104_i64, [11_i64, 12]), (105, [11, 13])] {
            let opener = by_door_id
                .get(&door_entity_id)
                .unwrap_or_else(|| panic!("missing door entity {door_entity_id}"));
            assert_eq!(opener.door.cell, cell);
            assert_eq!(opener.npc.entity_id, 8);
            assert_eq!(opener.npc.cell, [9, 10]);
            assert_eq!(opener.script_name, "sc_npc_20011_1_1");
            assert_eq!(opener.choice_index, Some(0));
            assert_eq!(opener.choice_count, Some(2));
            assert!(
                opener
                    .sets_flags
                    .iter()
                    .any(|flag| flag.flag == "ScenarioFlag3" && flag.index == 1),
                "should record ScenarioFlag3[1] set on door-opening branch"
            );
        }
    }
}
