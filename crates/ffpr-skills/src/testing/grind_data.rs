//! Self-made game data for the grind tests: one indoor map with two encounter rows, three
//! monsters (two in the area, one only elsewhere) and one blue-magic ability. No exported game
//! data is used; every id, name and weight is invented for the test.
//!
//! Corresponds to TypeScript `test/fixtures/skills/grind/game-data.ts`.

use ffpr_data::query::{BuildIndexesExtras, ExportInput, StaticTables, build_indexes};
use ffpr_data::{
    Cell, EncounterRow, EncounterScope, GameData, GameDataSummary, GameMapFile, MagicRow,
    MonsterMoveRow, MonsterRow, StaticMapRow, parse_game_map_file,
};
use serde_json::{Value, json};

pub const GRIND_MAP: i64 = 500;
pub const GRIND_AREA: i64 = 7;
pub const EMPTY_MAP: i64 = 501;
/// A self-made map carrying one stepped and one confirmed restore point for recovery tests.
pub const POINT_MAP: i64 = 502;
pub const POINT_STEP_CELL: Cell = [3, 1];
pub const POINT_CONFIRM_CELL: Cell = [4, 1];
pub const SLIME_ID: i64 = 10;
pub const GOBLIN_ID: i64 = 11;
pub const SEA_SERPENT_ID: i64 = 12;
pub const SLIME_BOOK: i64 = 101;
pub const GOBLIN_BOOK: i64 = 102;
pub const SERPENT_BOOK: i64 = 103;
pub const BLUE_MAGIC_ID: i64 = 77;

fn make_map(id: i64, fields: Value) -> GameMapFile {
    let mut base = json!({
        "id": id,
        "name": format!("GrindMap_{id}"),
        "title": null,
        "packageName": format!("grind_{id}"),
        "assetName": format!("grind_{id}"),
        "titleKey": null,
        "areaId": GRIND_AREA,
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
    #[allow(clippy::expect_used)]
    parse_game_map_file(&base).unwrap_or_else(|| panic!("测试地图 {id} 解析失败"))
}

fn monster(id: i64, book_id: i64, name: &str, moves: Vec<MonsterMoveRow>) -> MonsterRow {
    MonsterRow {
        id,
        name: Some(name.to_owned()),
        book_id: Some(book_id),
        level: Some(1),
        hp: Some(10),
        mp: Some(0),
        weak: Vec::new(),
        absorb: Vec::new(),
        nullify: Vec::new(),
        status_immune: Vec::new(),
        drops: Vec::new(),
        steal: Vec::new(),
        boss: Some(false),
        script_id: None,
        moves: Some(moves),
    }
}

/// Self-made game data for the grind tests.
pub fn grind_game_data() -> GameData {
    let point_event =
        |name: &str, cell: Cell, object_type: i64, script_id: i64, solid: Option<bool>| {
            json!({
                "file": "ev_point.json",
                "name": name,
                "cell": cell,
                "rect": { "x1": cell[0], "y1": cell[1], "x2": cell[0], "y2": cell[1] },
                "scriptId": script_id,
                "objectType": object_type,
                "entityId": script_id,
                "solid": solid,
                "encounterGroupId": null,
                "monsterIds": null,
                "layer": null,
                "condition": null,
                "inline": false,
            })
        };
    let maps = vec![
        make_map(GRIND_MAP, json!({})),
        make_map(EMPTY_MAP, json!({})),
        make_map(
            POINT_MAP,
            json!({
                "restorePoints": [
                    { "cell": POINT_STEP_CELL, "name": "踩上回复点", "objectType": 2 },
                    { "cell": POINT_CONFIRM_CELL, "name": "调查回复点", "objectType": 5 },
                ],
                "events": [
                    point_event("踩上回复点", POINT_STEP_CELL, 2, 9001, None),
                    point_event("调查回复点", POINT_CONFIRM_CELL, 5, 9002, Some(true)),
                ],
            }),
        ),
    ];
    let tables = StaticTables {
        maps: vec![
            StaticMapRow {
                id: GRIND_MAP,
                name: Some("GrindMap_500".to_owned()),
                area_id: Some(GRIND_AREA),
                area_name: Some("测试区域".to_owned()),
                area_type: Some("field".to_owned()),
            },
            StaticMapRow {
                id: EMPTY_MAP,
                name: Some("GrindMap_501".to_owned()),
                area_id: Some(GRIND_AREA),
                area_name: Some("测试区域".to_owned()),
                area_type: Some("field".to_owned()),
            },
            StaticMapRow {
                id: POINT_MAP,
                name: Some("GrindMap_502".to_owned()),
                area_id: Some(GRIND_AREA),
                area_name: Some("测试区域".to_owned()),
                area_type: Some("field".to_owned()),
            },
        ],
        encounters: vec![
            EncounterRow {
                scope: Some(EncounterScope::Map),
                map_id: Some(GRIND_MAP),
                area_id: Some(GRIND_AREA),
                group_id: 1,
                weight: Some(100),
                monster_ids: vec![SLIME_ID, GOBLIN_ID],
            },
            EncounterRow {
                scope: Some(EncounterScope::Map),
                map_id: Some(GRIND_MAP),
                area_id: Some(GRIND_AREA),
                group_id: 2,
                weight: Some(20),
                monster_ids: vec![GOBLIN_ID],
            },
            // The sea serpent is only on a different map; targeting it on GRIND_MAP must fail early.
            EncounterRow {
                scope: Some(EncounterScope::Map),
                map_id: Some(EMPTY_MAP),
                area_id: Some(GRIND_AREA),
                group_id: 3,
                weight: Some(100),
                monster_ids: vec![SEA_SERPENT_ID],
            },
        ],
        items: Vec::new(),
        magic: vec![
            MagicRow {
                id: BLUE_MAGIC_ID,
                name: Some("测试青魔法".to_owned()),
                school: Some("BlueMagic".to_owned()),
                mp: Some(4),
                cures: Vec::new(),
            },
            MagicRow {
                id: 78,
                name: Some("测试白魔法".to_owned()),
                school: Some("WhiteMagic".to_owned()),
                mp: Some(4),
                cures: Vec::new(),
            },
        ],
        monsters: vec![
            monster(SLIME_ID, SLIME_BOOK, "测试史莱姆", Vec::new()),
            monster(
                GOBLIN_ID,
                GOBLIN_BOOK,
                "测试哥布林",
                vec![MonsterMoveRow {
                    ability_id: Some(BLUE_MAGIC_ID),
                    name: Some("测试青魔法".to_owned()),
                    blue_magic: Some(true),
                    conditions: Vec::new(),
                    rate: Some(100.0),
                }],
            ),
            monster(SEA_SERPENT_ID, SERPENT_BOOK, "测试海蛇", Vec::new()),
        ],
        shops: Vec::new(),
        treasures: Vec::new(),
    };
    let count = maps.len() as i64;
    build_indexes(
        "grind-fixture",
        ExportInput {
            maps,
            items: Vec::new(),
            characters: None,
            summary: GameDataSummary {
                game: "grind-fixture".to_owned(),
                maps: count,
            },
        },
        tables,
        BuildIndexesExtras::default(),
    )
}
