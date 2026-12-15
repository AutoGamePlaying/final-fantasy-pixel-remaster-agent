//! Self-made map files and [`GameData`] for the cross-map travel tests. No exported game data is
//! used; every exit, landing, collision row and world zone here is invented for the test.
//!
//! Corresponds to TypeScript `test/fixtures/skills/travel/maps.ts`.

use ffpr_data::query::{BuildIndexesExtras, ExportInput, StaticTables, build_indexes};
use ffpr_data::{GameData, GameDataSummary, GameMapFile, parse_game_map_file};
use serde_json::{Map, Value, json};

/// Builds one self-authored [`GameMapFile`] by merging `fields` onto the empty fixture template.
pub fn make_map(id: i64, fields: Value) -> GameMapFile {
    let mut base = json!({
        "id": id,
        "name": format!("TravelMap_{id}"),
        "title": null,
        "packageName": format!("Travel_{id}"),
        "assetName": format!("travel_{id}"),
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

fn ground(rows: &[&str]) -> Value {
    json!([{
        "name": "GroundCollision",
        "width": rows.first().map_or(0, |row| row.len()),
        "height": rows.len(),
        "rows": rows,
    }])
}

fn exit(
    cell: [i64; 2],
    to_map: i64,
    to_point: Option<i64>,
    name: &str,
    kind: &str,
    fields: Value,
) -> Value {
    let mut value = Map::new();
    value.insert("cell".to_owned(), json!(cell));
    value.insert("name".to_owned(), json!(name));
    value.insert("toMap".to_owned(), json!(to_map));
    value.insert("toPoint".to_owned(), json!(to_point));
    value.insert("kind".to_owned(), json!(kind));
    if let Some(extra) = fields.as_object() {
        for (key, item) in extra {
            value.insert(key.clone(), item.clone());
        }
    }
    Value::Object(value)
}

fn point(id: i64, cell: [i64; 2]) -> Value {
    json!({ "id": id, "cell": cell, "layer": 1 })
}

/// The world map: two land blocks (x0-1, x5) joined by a sea road (x2-4).
pub fn travel_world(fields: Value) -> GameMapFile {
    let mut base = json!({
        "world": {
            "width": 6,
            "height": 1,
            "terrain": ["3,3,16,16,16,4"],
            "modes": { "walk": ["110001"], "ship": ["001110"], "drake": ["111111"] },
            "points": [
                { "point": 1, "cell": [0, 0], "name": "world arrival" },
                { "point": 2, "cell": [2, 0], "name": "sea arrival" },
            ],
        },
        // The entrance name says nothing about the vehicle; only requiresVehicle does.
        "exits": [
            exit([5, 0], 20, Some(1), "港", "goto", json!({ "allowedTransport": ["walk"] })),
            exit([5, 0], 21, Some(1), "港口の入口", "world", json!({ "requiresVehicle": "ship" })),
            exit(
                [5, 0],
                22,
                Some(1),
                "水陆两用入口",
                "event",
                json!({ "allowedTransport": ["walk", "ship"], "vehicleAfterExit": "ship" }),
            ),
        ],
    });
    if let (Some(target), Some(extra)) = (base.as_object_mut(), fields.as_object()) {
        for (key, value) in extra {
            target.insert(key.clone(), value.clone());
        }
    }
    make_map(1, base)
}

/// Builds the self-authored travel map fixture data.
pub fn travel_game_data() -> GameData {
    let maps = vec![
        travel_world(json!({})),
        // 10 is split by the wall column x2; the same-map detour leaves by 11 and comes back.
        make_map(
            10,
            json!({
                "collision": ground(&["00100", "00100"]),
                "points": [point(1, [0, 0]), point(2, [4, 0])],
                "exits": [
                    exit([0, 0], 11, Some(1), "", "goto", json!({})),
                    exit([1, 0], 12, Some(1), "", "goto", json!({})),
                    exit([1, 1], 12, Some(2), "", "goto", json!({})),
                ],
            }),
        ),
        make_map(
            11,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [0, 0])],
                "exits": [exit([0, 0], 10, Some(2), "", "goto", json!({}))],
            }),
        ),
        // 12 is split too; only the entrance landing on (4,0) can reach the goal (4,0).
        make_map(
            12,
            json!({
                "collision": ground(&["00100", "00100"]),
                "points": [point(1, [0, 0]), point(2, [4, 0])],
            }),
        ),
        make_map(
            20,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [1, 0])],
            }),
        ),
        make_map(
            21,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [1, 0])],
            }),
        ),
        make_map(
            22,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [1, 0])],
            }),
        ),
        // 23 leaves to the world map at its arrival point (0,0).
        make_map(
            23,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [0, 0])],
                "exits": [exit([0, 0], 1, None, "world exit", "world", json!({}))],
                "worldExits": [{ "to": 1, "point": 1 }],
            }),
        ),
        // 26 is the goal map; 27 lands in its west half, 28 in the east half.
        make_map(
            26,
            json!({
                "collision": ground(&["00100"]),
                "points": [point(1, [0, 0]), point(2, [4, 0])],
            }),
        ),
        make_map(
            27,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [0, 0])],
                "exits": [exit([0, 0], 26, Some(1), "", "goto", json!({}))],
            }),
        ),
        make_map(
            28,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [0, 0])],
                "exits": [exit([0, 0], 26, Some(2), "", "goto", json!({}))],
            }),
        ),
        make_map(
            29,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [0, 0])],
                "exits": [
                    exit([0, 0], 27, Some(1), "", "goto", json!({})),
                    exit([1, 0], 28, Some(1), "", "goto", json!({})),
                ],
            }),
        ),
        // 30 -> 31 -> 33 is the planned route; 31's exit actually lands on 32.
        make_map(
            30,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [0, 0])],
                "exits": [exit([0, 0], 31, Some(1), "", "goto", json!({}))],
            }),
        ),
        make_map(
            31,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [0, 0])],
                "exits": [exit([0, 0], 33, Some(1), "", "goto", json!({}))],
            }),
        ),
        make_map(
            32,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [0, 0])],
                "exits": [exit([0, 0], 33, Some(1), "", "goto", json!({}))],
            }),
        ),
        make_map(
            33,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [0, 0])],
            }),
        ),
        // 40 leaves onto the world map's sea point and its script puts the party on a ship.
        make_map(
            40,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [0, 0])],
                "exits": [exit([0, 0], 1, Some(2), "船で出る", "world", json!({ "vehicleAfterExit": "ship" }))],
                "worldExits": [{ "to": 1, "point": 2 }],
            }),
        ),
        // 50-52 are joined only by script-driven map changes.
        make_map(
            50,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [0, 0])],
            }),
        ),
        make_map(
            51,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [0, 0])],
            }),
        ),
        make_map(
            52,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [0, 0])],
            }),
        ),
        // 35 is split with no other map entering its east half: a detour with no entrance.
        make_map(
            35,
            json!({
                "collision": ground(&["00100"]),
                "points": [point(1, [0, 0]), point(2, [4, 0])],
            }),
        ),
        // 60's only exit allows the bird (list without walking); 61 is where it leads.
        make_map(
            60,
            json!({
                "collision": ground(&["00000"]),
                "points": [point(1, [0, 0])],
                "exits": [exit(
                    [4, 0],
                    61,
                    Some(1),
                    "骑鸟出口",
                    "goto",
                    json!({ "allowedTransport": ["chocobo"], "requiresVehicle": "chocobo" }),
                )],
            }),
        ),
        make_map(
            61,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [0, 0])],
            }),
        ),
        // 62's only exit allows walking; a party on a bird must get off first.
        make_map(
            62,
            json!({
                "collision": ground(&["00000"]),
                "points": [point(1, [0, 0])],
                "exits": [exit(
                    [4, 0],
                    63,
                    Some(1),
                    "只能步行",
                    "goto",
                    json!({ "allowedTransport": ["walk"] }),
                )],
            }),
        ),
        make_map(
            63,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [0, 0])],
            }),
        ),
        // 64 has a step trigger that only fires while riding the bird.
        make_map(
            64,
            json!({
                "collision": ground(&["00000"]),
                "points": [point(1, [0, 0])],
                "events": [{
                    "file": "ev_test.json",
                    "name": "骑鸟触发",
                    "cell": [4, 0],
                    "rect": { "x1": 4, "y1": 0, "x2": 4, "y2": 0 },
                    "scriptId": 1,
                    "objectType": 2,
                    "entityId": 1,
                    "solid": null,
                    "encounterGroupId": null,
                    "monsterIds": null,
                    "layer": null,
                    "condition": [],
                    "inline": false,
                    "allowedTransport": ["chocobo"],
                    "requiresVehicle": "chocobo",
                }],
            }),
        ),
        // 65's allow-list includes walking, so it is not a vehicle-only entrance.
        make_map(
            65,
            json!({
                "collision": ground(&["00000"]),
                "points": [point(1, [0, 0])],
                "exits": [exit(
                    [4, 0],
                    66,
                    Some(1),
                    "徒步或骑鸟",
                    "goto",
                    json!({ "allowedTransport": ["walk", "chocobo"] }),
                )],
            }),
        ),
        make_map(
            66,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [0, 0])],
            }),
        ),
        // 70 has a 3 (HALF_RIGHT) and a 5 (HALF_LEFT) on row 0. A party on GroundCollision's
        // height 1 must walk around the walled sides, not treat either cell as a wall.
        make_map(
            70,
            json!({
                "collision": ground(&["00350", "00000"]),
                "points": [point(1, [0, 0]), point(2, [4, 0])],
                "exits": [exit([4, 0], 71, Some(1), "半墙后的出口", "goto", json!({}))],
            }),
        ),
        make_map(
            71,
            json!({
                "collision": ground(&["000"]),
                "points": [point(1, [0, 0])],
            }),
        ),
    ];
    let count = maps.len() as i64;
    build_indexes(
        "travel-fixture",
        ExportInput {
            maps,
            items: Vec::new(),
            characters: None,
            summary: GameDataSummary {
                game: "travel-fixture".to_owned(),
                maps: count,
            },
        },
        StaticTables::default(),
        BuildIndexesExtras::default(),
    )
}

/// Collision rows by map, for a fake bridge that follows the party.
pub const TRAVEL_COLLISION: &[(i64, &[&str])] = &[
    (10, &["00100", "00100"]),
    (11, &["000"]),
    (12, &["00100", "00100"]),
    (20, &["000"]),
    (21, &["000"]),
    (23, &["000"]),
    (26, &["00100"]),
    (27, &["000"]),
    (28, &["000"]),
    (29, &["000"]),
    (30, &["000"]),
    (31, &["000"]),
    (32, &["000"]),
    (33, &["000"]),
    (35, &["00100"]),
    (40, &["000"]),
    (50, &["000"]),
    (51, &["000"]),
    (52, &["000"]),
    (70, &["00350", "00000"]),
    (71, &["000"]),
];

/// Collision rows for one map, or `None` when the fixture has none.
pub fn travel_collision_rows(map_id: i64) -> Option<&'static [&'static str]> {
    TRAVEL_COLLISION
        .iter()
        .find_map(|(id, rows)| (*id == map_id).then_some(*rows))
}
