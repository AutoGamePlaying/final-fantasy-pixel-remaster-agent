//! Self-made map files and [`GameData`] for the walking-model tests; no exported game data is
//! used.
//!
//! Corresponds to TypeScript `test/fixtures/skills/move/maps.ts`.

use ffpr_data::query::{BuildIndexesExtras, ExportInput, StaticTables, build_indexes};
use ffpr_data::{GameData, GameDataSummary, GameMapFile, parse_game_map_file};
use serde_json::{Value, json};

/// Builds one self-authored [`GameMapFile`] by merging `fields` onto the empty fixture template.
pub fn make_map(id: i64, fields: Value) -> GameMapFile {
    let mut base = json!({
        "id": id,
        "name": format!("TestMap_{id}"),
        "title": null,
        "packageName": format!("Test_{id}"),
        "assetName": format!("test_{id}"),
        "titleKey": null,
        "areaId": null,
        "saveAvailable": null,
        "width": null,
        "height": null,
        "chests": [],
        "exits": [],
        "events": [],
        "jumps": [],
        "npcs": [],
        "hiddenItems": [],
        "hiddenItemSkipped": 0,
        "savePoints": [],
        "restorePoints": [],
        "moveAreas": [],
        "collision": [],
        "damage": [],
        "hiddenPassages": [],
        "toLayers": [],
        "unresolved": [],
    });
    if let (Some(target), Some(extra)) = (base.as_object_mut(), fields.as_object()) {
        for (key, value) in extra {
            target.insert(key.clone(), value.clone());
        }
    }
    // Invariant: self-authored test map fixture always has a valid positive id and schema.
    #[allow(clippy::expect_used)]
    parse_game_map_file(&base).unwrap_or_else(|| panic!("测试地图 {id} 解析失败"))
}

/// Builds one world map with an arrival point at `(0, 0)`.
pub fn world_map(id: i64, fields: Value) -> GameMapFile {
    let mut base = json!({
        "world": {
            "width": 5,
            "height": 1,
            "terrain": ["3,3,3,3,3"],
            "modes": { "walk": ["11111"], "ship": ["00000"] },
            "points": [{ "point": 1, "cell": [0, 0], "name": "测试到达点" }],
        },
        "worldExits": [{ "to": 2, "point": 1 }],
    });
    if let (Some(target), Some(extra)) = (base.as_object_mut(), fields.as_object()) {
        for (key, value) in extra {
            target.insert(key.clone(), value.clone());
        }
    }
    make_map(id, base)
}

/// Static data for the move tests: one generic indoor map per scenario plus a world map. The live
/// collision still comes from the fake bridge; only passages, jumps, damage and `ToLayer` cells
/// come from these files.
pub fn move_game_data() -> GameData {
    let maps = vec![
        make_map(100, json!({})),
        make_map(101, json!({ "toLayers": [{ "cell": [2, 0], "layer": 1 }] })),
        make_map(102, json!({})),
        make_map(
            103,
            json!({
                "hiddenPassages": [
                    { "name": "GroundHiddenPassage", "width": 3, "height": 3, "cells": [[1, 1, 1]] }
                ],
            }),
        ),
        make_map(
            104,
            json!({
                "jumps": [{
                    "cell": [1, 0],
                    "kind": "touch",
                    "facing": "Right",
                    "land": [2, 0],
                    "script": "test-jump",
                }],
            }),
        ),
        make_map(105, json!({})),
        make_map(106, json!({})),
        make_map(107, json!({})),
        make_map(108, json!({})),
        make_map(
            109,
            json!({
                "damage": [
                    { "name": "GroundDamage", "width": 3, "height": 3, "cells": [[1, 1, 1]] }
                ],
            }),
        ),
        make_map(
            110,
            json!({
                "events": [
                    {
                        "file": "entity.json",
                        "name": "实心跳石",
                        "cell": [1, 1],
                        "rect": null,
                        "scriptId": 1,
                        "objectType": 5,
                        "entityId": 51,
                        "solid": true,
                        "encounterGroupId": null,
                        "monsterIds": null,
                        "layer": "entity_default",
                        "condition": null,
                        "inline": false,
                    },
                    {
                        "file": "entity.json",
                        "name": "踩格剧情",
                        "cell": [2, 1],
                        "rect": null,
                        "scriptId": 2,
                        "objectType": 2,
                        "entityId": 52,
                        "solid": null,
                        "encounterGroupId": null,
                        "monsterIds": null,
                        "layer": "entity_default",
                        "condition": null,
                        "inline": false,
                    },
                    {
                        "file": "entity.json",
                        "name": "条件不成立的实心事件",
                        "cell": [2, 2],
                        "rect": null,
                        "scriptId": 3,
                        "objectType": 5,
                        "entityId": 53,
                        "solid": true,
                        "encounterGroupId": null,
                        "monsterIds": null,
                        "layer": "entity_default",
                        "condition": null,
                        "inline": false,
                    },
                ],
            }),
        ),
        make_map(
            111,
            json!({
                "events": [
                    {
                        "file": "ev_test_solid.json",
                        "name": "方向限制实心机关",
                        "cell": [2, 2],
                        "rect": null,
                        "scriptId": 4,
                        "objectType": 5,
                        "entityId": 61,
                        "solid": true,
                        "encounterGroupId": null,
                        "monsterIds": null,
                        "layer": "ev_test_solid",
                        "condition": null,
                        "inline": false,
                        "acceptActionDirection": 1,
                    },
                    {
                        "file": "ev_test_solid.json",
                        "name": "实心动画物件",
                        "cell": [1, 2],
                        "rect": null,
                        "scriptId": 5,
                        "objectType": 10,
                        "entityId": 62,
                        "solid": true,
                        "encounterGroupId": null,
                        "monsterIds": null,
                        "layer": "ev_test_solid",
                        "condition": null,
                        "inline": false,
                    },
                ],
                "solids": [
                    {
                        "entityId": 61,
                        "cell": [2, 2],
                        "name": "方向限制实心机关",
                        "objectType": 5,
                        "scriptId": 4,
                        "file": "ev_test_solid.json",
                        "layer": "ev_test_solid",
                        "acceptActionDirection": 1,
                    },
                    {
                        "entityId": 63,
                        "cell": [3, 2],
                        "name": "测试实心门碰撞",
                        "objectType": 5,
                        "scriptId": 0,
                        "file": "entity_default.json",
                        "layer": "entity_default",
                    },
                ],
            }),
        ),
        world_map(1, json!({})),
    ];
    let count = maps.len() as i64;
    build_indexes(
        "move-fixture",
        ExportInput {
            maps,
            items: Vec::new(),
            characters: None,
            summary: GameDataSummary {
                game: "move-fixture".to_owned(),
                maps: count,
            },
        },
        StaticTables::default(),
        BuildIndexesExtras::default(),
    )
}
