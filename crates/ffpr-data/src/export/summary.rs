//! Aggregate counts for one offline export (`docs/migration-plan.md` §6 M2a,
//! `docs/rust-plan.md` §2); runtime atlas/cache comparisons stay out.
//!
//! Corresponds to `src/data/export/summary.ts`.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::types::{GameItem, MapExitKind, ParsedMap};

/// Submap directories discovered on disk during export.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskSubmaps {
    pub count: usize,
    pub unmapped: Vec<String>,
}

/// Legacy atlas comparison summary (always empty in offline export for schema compatibility).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AtlasSummary {
    pub maps_compared: usize,
    pub missing_maps: usize,
    pub chests_compared: usize,
    pub chests_matched: usize,
    pub exits_compared: usize,
    pub exits_matched: usize,
    pub mismatches: Vec<Value>,
}

/// Legacy collision comparison summary (always empty in offline export for schema compatibility).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollisionSummary {
    pub maps_compared: usize,
    pub missing_maps: usize,
    pub layers_compared: usize,
    pub cells_compared: usize,
    pub cells_matched: usize,
    pub mismatches: Vec<Value>,
}

/// Aggregate summary of skipped candidate jump objects.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JumpSkippedSummary {
    pub total: usize,
    pub by_map: IndexMap<String, usize>,
    pub examples: Vec<String>,
}

/// Aggregate summary of unresolved map objects.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnresolvedSummary {
    pub total: usize,
    pub by_type: IndexMap<String, usize>,
    pub examples: Vec<String>,
}

/// Aggregate export counts written to `summary.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportSummary {
    pub game: String,
    pub maps: usize,
    pub maps_in_csv: usize,
    pub missing_maps: i64,
    pub submaps_on_disk: usize,
    pub unmapped_submaps: Vec<String>,
    pub chests: usize,
    pub hidden_items: usize,
    pub hidden_chests: usize,
    pub script_hidden_items: usize,
    pub hidden_item_skipped: i64,
    pub boss_triggers: usize,
    pub boss_encounters: usize,
    pub inline_events: usize,
    pub inline_event_maps: IndexMap<String, usize>,
    pub exits: usize,
    pub event_exits: usize,
    pub events: usize,
    pub jumps: usize,
    pub jump_skipped: JumpSkippedSummary,
    pub npcs: usize,
    pub save_points: usize,
    pub restore_points: usize,
    pub move_areas: usize,
    pub collision_layers: usize,
    pub damage_cells: usize,
    pub hidden_passage_cells: usize,
    pub items: usize,
    pub unresolved: UnresolvedSummary,
    pub atlas: AtlasSummary,
    pub collisions: CollisionSummary,
}

/// Returns `Some(n)` when `key` is an ECMAScript array index (`0 <= n < 2^32 - 1` in canonical
/// decimal form), matching `OwnPropertyKeys` integer-index ordering.
fn js_array_index(key: &str) -> Option<u32> {
    let parsed = key.parse::<u32>().ok()?;
    if parsed == u32::MAX {
        return None;
    }
    (parsed.to_string() == key).then_some(parsed)
}

/// Reorders map entries to match ECMAScript `Object.entries` key order: canonical array indices
/// ascending first, followed by all other string keys in insertion order.
fn sort_js_object_keys(map: IndexMap<String, usize>) -> IndexMap<String, usize> {
    let mut numeric: Vec<(u32, String, usize)> = Vec::new();
    let mut string_keys: Vec<(String, usize)> = Vec::new();
    for (key, value) in map {
        if let Some(index) = js_array_index(&key) {
            numeric.push((index, key, value));
        } else {
            string_keys.push((key, value));
        }
    }
    numeric.sort_by_key(|&(index, _, _)| index);
    let mut ordered = IndexMap::with_capacity(numeric.len() + string_keys.len());
    for (_, key, value) in numeric {
        ordered.insert(key, value);
    }
    for (key, value) in string_keys {
        ordered.insert(key, value);
    }
    ordered
}

/// Aggregates export counts across parsed maps, disk submaps, and items.
pub fn build_export_summary(
    game: &str,
    maps: &[ParsedMap],
    maps_in_csv: usize,
    disk: &DiskSubmaps,
    items: &[GameItem],
) -> ExportSummary {
    let mut unresolved: Vec<(i64, &super::types::UnresolvedObject)> = Vec::new();
    for map in maps {
        for entry in &map.unresolved {
            unresolved.push((map.map.id, entry));
        }
    }

    let mut by_type: IndexMap<String, usize> = IndexMap::new();
    for &(_, entry) in &unresolved {
        let key = match entry.object_type {
            None => "none".to_owned(),
            Some(object_type) => object_type.to_string(),
        };
        *by_type.entry(key).or_insert(0) += 1;
    }
    let by_type = sort_js_object_keys(by_type);

    let mut inline_event_maps = IndexMap::new();
    for map in maps {
        let count = map.events.iter().filter(|event| event.inline).count();
        if count > 0 {
            inline_event_maps.insert(map.map.id.to_string(), count);
        }
    }
    let inline_event_maps = sort_js_object_keys(inline_event_maps);

    let mut jump_skipped_by_map = IndexMap::new();
    let mut jump_skipped_examples = Vec::new();
    for map in maps {
        if !map.jump_skipped.is_empty() {
            jump_skipped_by_map.insert(map.map.id.to_string(), map.jump_skipped.len());
        }
        for entry in map.jump_skipped.iter().take(2) {
            let label = if !entry.name.is_empty() {
                entry.name.clone()
            } else {
                match entry.script_id {
                    Some(script_id) => script_id.to_string(),
                    None => "null".to_owned(),
                }
            };
            jump_skipped_examples.push(format!(
                "地图 {} {} ({}, {}) {}",
                map.map.id, label, entry.cell[0], entry.cell[1], entry.reason
            ));
        }
    }
    let jump_skipped_by_map = sort_js_object_keys(jump_skipped_by_map);

    let unresolved_examples = unresolved
        .iter()
        .take(20)
        .map(|&(map_id, entry)| {
            format!(
                "map {} {} {} {}",
                map_id, entry.file, entry.name, entry.reason
            )
        })
        .collect();

    ExportSummary {
        game: game.to_owned(),
        maps: maps.len(),
        maps_in_csv,
        missing_maps: (maps_in_csv as i64) - (maps.len() as i64),
        submaps_on_disk: disk.count,
        unmapped_submaps: disk.unmapped.clone(),
        chests: maps.iter().map(|map| map.chests.len()).sum(),
        hidden_items: maps.iter().map(|map| map.hidden_items.len()).sum(),
        hidden_chests: maps
            .iter()
            .map(|map| {
                map.hidden_items
                    .iter()
                    .filter(|item| item.script.is_none())
                    .count()
            })
            .sum(),
        script_hidden_items: maps
            .iter()
            .map(|map| {
                map.hidden_items
                    .iter()
                    .filter(|item| item.script.is_some())
                    .count()
            })
            .sum(),
        hidden_item_skipped: maps.iter().map(|map| map.hidden_item_skipped).sum(),
        boss_triggers: maps
            .iter()
            .map(|map| {
                map.events
                    .iter()
                    .filter(|event| event.object_type == Some(10))
                    .count()
            })
            .sum(),
        boss_encounters: maps
            .iter()
            .map(|map| {
                map.events
                    .iter()
                    .filter(|event| event.encounter_group_id.is_some())
                    .count()
            })
            .sum(),
        inline_events: maps
            .iter()
            .map(|map| map.events.iter().filter(|event| event.inline).count())
            .sum(),
        inline_event_maps,
        exits: maps.iter().map(|map| map.exits.len()).sum(),
        event_exits: maps
            .iter()
            .map(|map| {
                map.exits
                    .iter()
                    .filter(|exit| exit.kind == MapExitKind::Event)
                    .count()
            })
            .sum(),
        events: maps.iter().map(|map| map.events.len()).sum(),
        jumps: maps.iter().map(|map| map.jumps.len()).sum(),
        jump_skipped: JumpSkippedSummary {
            total: maps.iter().map(|map| map.jump_skipped.len()).sum(),
            by_map: jump_skipped_by_map,
            examples: jump_skipped_examples,
        },
        npcs: maps.iter().map(|map| map.npcs.len()).sum(),
        save_points: maps.iter().map(|map| map.save_points.len()).sum(),
        restore_points: maps.iter().map(|map| map.restore_points.len()).sum(),
        move_areas: maps.iter().map(|map| map.move_areas.len()).sum(),
        collision_layers: maps.iter().map(|map| map.collision.len()).sum(),
        damage_cells: maps
            .iter()
            .flat_map(|map| map.damage.iter().map(|layer| layer.cells.len()))
            .sum(),
        hidden_passage_cells: maps
            .iter()
            .flat_map(|map| map.hidden_passages.iter().map(|layer| layer.cells.len()))
            .sum(),
        items: items.len(),
        unresolved: UnresolvedSummary {
            total: unresolved.len(),
            by_type,
            examples: unresolved_examples,
        },
        // The old fields remain for schema compatibility; runtime observations are not read here.
        atlas: AtlasSummary::default(),
        collisions: CollisionSummary::default(),
    }
}

/// Formats an [`ExportSummary`] into the four Chinese CLI summary lines.
pub fn format_export_summary(summary: &ExportSummary) -> Vec<String> {
    let skipped_maps = summary
        .jump_skipped
        .by_map
        .iter()
        .map(|(id, count)| format!("{id}({count})"))
        .collect::<Vec<String>>()
        .join("，");
    let unresolved_types = summary
        .unresolved
        .by_type
        .iter()
        .map(|(kind, count)| format!("{kind}={count}"))
        .collect::<Vec<String>>()
        .join("，");
    let skipped_suffix = if skipped_maps.is_empty() {
        String::new()
    } else {
        format!("，按图：{skipped_maps}")
    };
    vec![
        format!(
            "地图 {}/{} 张（磁盘 {} 张子图，{} 张无地图编号），宝箱 {} 个，隐藏道具 {} 个，出口 {} 个，事件 {} 个，跳石 {} 个，NPC {} 个",
            summary.maps,
            summary.maps_in_csv,
            summary.submaps_on_disk,
            summary.unmapped_submaps.len(),
            summary.chests,
            summary.hidden_items,
            summary.exits,
            summary.events,
            summary.jumps,
            summary.npcs,
        ),
        format!(
            "物品 {} 条；碰撞 {} 层，伤害格 {}，隐藏通道格 {}，移动区域 {}",
            summary.items,
            summary.collision_layers,
            summary.damage_cells,
            summary.hidden_passage_cells,
            summary.move_areas,
        ),
        format!(
            "跳石另跳过 {} 个候选{}",
            summary.jump_skipped.total, skipped_suffix
        ),
        format!(
            "解析不了 {} 个物件：{}",
            summary.unresolved.total, unresolved_types
        ),
    ]
}

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;
    use serde_json::json;

    use super::{DiskSubmaps, build_export_summary, format_export_summary};
    use crate::export::types::{
        CollisionLayer, EventTrigger, GameHiddenItem, GameItem, GameMapChest, ItemKind, JumpSkip,
        MapExit, MapExitKind, MapResource, ParsedMap, TrilingualNames, UnresolvedObject,
        ValueLayer,
    };

    fn empty_parsed_map(id: i64, name: &str) -> ParsedMap {
        ParsedMap {
            map: MapResource {
                id,
                name: name.to_owned(),
                asset_name: name.to_lowercase(),
                package_name: name.to_owned(),
                title_key: None,
                area_id: None,
                save_available: None,
                monster_set_id: None,
                encount_area_grid_id: None,
                required_steps_min: Some(None),
                required_steps_max: Some(None),
                subtract_steps: Some(None),
            },
            chests: Vec::new(),
            exits: Vec::new(),
            points: Vec::new(),
            to_layers: Vec::new(),
            npcs: Vec::new(),
            save_points: Vec::new(),
            restore_points: Vec::new(),
            move_areas: Vec::new(),
            unresolved: Vec::new(),
            events: Vec::new(),
            hidden_items: Vec::new(),
            hidden_item_skipped: 0,
            width: Some(10),
            height: Some(5),
            jumps: Vec::new(),
            jump_skipped: Vec::new(),
            collision: Vec::new(),
            damage: Vec::new(),
            hidden_passages: Vec::new(),
            solids: None,
            doors: None,
            world: None,
            world_exits: None,
        }
    }

    #[test]
    fn builds_and_formats_export_summary_matching_ts_counts_and_key_order() {
        let mut map7 = empty_parsed_map(7, "Map_70001");
        map7.chests.push(GameMapChest {
            cell: [2, 2],
            name: "chest".to_owned(),
            content_id: 101,
            content_num: Some(1),
            flag_id: Some(500),
            hidden: false,
            accept_action_direction: None,
        });
        map7.hidden_items.push(GameHiddenItem {
            cell: [4, 2],
            content_id: 102,
            content_num: None,
            flag_id: Some(501),
            script: None,
            accept_action_direction: None,
        });
        map7.hidden_items.push(GameHiddenItem {
            cell: [3, 1],
            content_id: 102,
            content_num: Some(2),
            flag_id: None,
            script: Some("sc_test_item".to_owned()),
            accept_action_direction: None,
        });
        map7.hidden_item_skipped = 1;
        map7.exits.push(MapExit {
            cell: [5, 2],
            name: "door".to_owned(),
            to_map: 2,
            to_point: Some(7),
            kind: MapExitKind::Event,
            layer: None,
            condition: None,
            allowed_transport: None,
            requires_vehicle: None,
            vehicle_after_exit: None,
            vehicle_source: None,
        });
        map7.events.push(EventTrigger {
            file: "ev_e_9001.json".to_owned(),
            name: "boss".to_owned(),
            cell: Some([1, 1]),
            rect: None,
            script_id: Some(903),
            object_type: Some(10),
            entity_id: Some(1),
            solid: Some(Some(true)),
            encounter_group_id: Some(800),
            monster_ids: Some(vec![71, 72]),
            layer: Some("ev_e_9001".to_owned()),
            condition: None,
            inline: true,
            allowed_transport: None,
            requires_vehicle: None,
            accept_action_direction: None,
        });
        map7.jump_skipped.push(JumpSkip {
            cell: [1, 2],
            name: String::new(),
            script_id: Some(42),
            reason: "无落点".to_owned(),
        });
        map7.jump_skipped.push(JumpSkip {
            cell: [2, 2],
            name: String::new(),
            script_id: None,
            reason: "无脚本".to_owned(),
        });
        map7.jump_skipped.push(JumpSkip {
            cell: [3, 2],
            name: "third".to_owned(),
            script_id: Some(43),
            reason: "截断".to_owned(),
        });
        map7.collision.push(CollisionLayer {
            name: "GroundCollision".to_owned(),
            width: 2,
            height: 1,
            rows: vec!["00".to_owned()],
        });
        map7.damage.push(ValueLayer {
            name: "Damage".to_owned(),
            width: 2,
            height: 1,
            cells: vec![[0, 0, 2]],
        });
        map7.hidden_passages.push(ValueLayer {
            name: "Hidden".to_owned(),
            width: 2,
            height: 1,
            cells: vec![[1, 0, 1], [0, 0, 1]],
        });
        map7.unresolved.push(UnresolvedObject {
            file: "entity_default.json".to_owned(),
            object_type: None,
            name: "mystery".to_owned(),
            reason: "缺少 object_type".to_owned(),
        });
        map7.unresolved.push(UnresolvedObject {
            file: "entity_default.json".to_owned(),
            object_type: Some(99),
            name: "weird".to_owned(),
            reason: "未知类型".to_owned(),
        });

        let mut map1 = empty_parsed_map(1, "Map_10090");
        map1.jump_skipped.push(JumpSkip {
            cell: [0, 0],
            name: "stone".to_owned(),
            script_id: Some(1),
            reason: "跳过".to_owned(),
        });

        let items = vec![GameItem {
            id: 101,
            kind: ItemKind::Weapon,
            type_id: Some(2),
            type_value: Some(12),
            name_key: None,
            names: TrilingualNames {
                ja: None,
                en: None,
                zhc: None,
            },
            restores: Some(None),
            revive: Some(None),
            cures: Some(Vec::new()),
        }];
        let disk = DiskSubmaps {
            count: 3,
            unmapped: vec!["Map_Unlisted".to_owned()],
        };

        let summary = build_export_summary("ff1", &[map7, map1], 3, &disk, &items);
        assert_eq!(summary.maps, 2);
        assert_eq!(summary.missing_maps, 1);
        assert_eq!(summary.hidden_chests, 1);
        assert_eq!(summary.script_hidden_items, 1);
        assert_eq!(summary.hidden_item_skipped, 1);
        assert_eq!(summary.boss_triggers, 1);
        assert_eq!(summary.boss_encounters, 1);
        assert_eq!(summary.inline_events, 1);
        assert_eq!(
            summary.inline_event_maps,
            IndexMap::from([("7".to_owned(), 1)])
        );
        assert_eq!(summary.event_exits, 1);
        assert_eq!(summary.jump_skipped.total, 4);
        // Numeric map ids follow JS Object.entries order (1 before 7).
        assert_eq!(
            summary
                .jump_skipped
                .by_map
                .keys()
                .map(String::as_str)
                .collect::<Vec<&str>>(),
            vec!["1", "7"]
        );
        assert_eq!(
            summary.jump_skipped.examples,
            vec![
                "地图 7 42 (1, 2) 无落点".to_owned(),
                "地图 7 null (2, 2) 无脚本".to_owned(),
                "地图 1 stone (0, 0) 跳过".to_owned(),
            ]
        );
        assert_eq!(summary.damage_cells, 1);
        assert_eq!(summary.hidden_passage_cells, 2);
        // JS Object.entries puts integer keys ("99") before string keys ("none").
        assert_eq!(
            summary
                .unresolved
                .by_type
                .keys()
                .map(String::as_str)
                .collect::<Vec<&str>>(),
            vec!["99", "none"]
        );
        assert_eq!(
            summary.unresolved.examples,
            vec![
                "map 7 entity_default.json mystery 缺少 object_type".to_owned(),
                "map 7 entity_default.json weird 未知类型".to_owned(),
            ]
        );

        let lines = format_export_summary(&summary);
        assert_eq!(
            lines,
            vec![
                "地图 2/3 张（磁盘 3 张子图，1 张无地图编号），宝箱 1 个，隐藏道具 2 个，出口 1 个，事件 1 个，跳石 0 个，NPC 0 个".to_owned(),
                "物品 1 条；碰撞 1 层，伤害格 1，隐藏通道格 2，移动区域 0".to_owned(),
                "跳石另跳过 4 个候选，按图：1(1)，7(3)".to_owned(),
                "解析不了 2 个物件：99=1，none=1".to_owned(),
            ]
        );

        let encoded = serde_json::to_value(&summary).expect("serialize ExportSummary");
        assert_eq!(encoded["atlas"]["mismatches"], json!([]));
        assert_eq!(encoded["collisions"]["mismatches"], json!([]));
    }
}
