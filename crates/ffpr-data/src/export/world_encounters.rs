//! World-map encounter export (task 69, `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/export/world-encounters.ts`. `encount_grid.json` says which
//! encounter-area grid number every cell belongs to; the map's `attribute.json` says which
//! foot/terrain attribute the cell has. `encount_area.csv`'s `footNN_monster_set` columns are
//! indexed by that foot id (not by a probability slot), so one area can roll different sets on
//! land and at sea.
//!
//! The exported `world-encounters.json` keeps both grids separate: `cells` is the grid-number
//! table and `feet` is the normalized foot id `1..=32` per cell. `areas` maps a grid number to
//! its foot columns and their `monster_set.csv` parties.

use std::collections::HashMap;
use std::fmt::Write as _;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::shared::{list, records, text};

use super::csv::{csv_integer_str, csv_integer_value};
use super::tiled::{object_rect, object_type};
use super::types::{
    CellRect, EncounterAreaResource, MonsterPartyResource, MonsterSetResource, WorldEncounterArea,
    WorldEncounterAreaResource, WorldEncounterExport, WorldEncounterFoot, WorldEncounterGrid,
    WorldEncounterGridResource, WorldEncounterGroup, WorldEncounterMap, WorldEncounterMapResource,
    WorldEncounters,
};

/// Input attribute layer and no-encounter rectangles for one world map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldEncounterSourceMap {
    pub map_id: i64,
    pub grid_id: i64,
    pub width: i64,
    pub height: i64,
    pub values: Vec<i64>,
    /// `NonEncountArea` rectangles from the map's `entity_default.json`; optional for old callers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub non_encount_areas: Option<Vec<CellRect>>,
}

/// Master tables and map grids joined by [`build_world_encounter_export`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildWorldEncounterExportInput {
    pub game: String,
    pub grids: Vec<WorldEncounterGridResource>,
    pub maps: Vec<WorldEncounterSourceMap>,
    pub areas: Vec<EncounterAreaResource>,
    pub monster_sets: Vec<MonsterSetResource>,
    pub monster_parties: Vec<MonsterPartyResource>,
}

/// Errors returned by [`parse_world_encounters`], matching `src/data/export/world-encounters.ts`
/// Chinese diagnostic messages verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum WorldEncounterParseError {
    #[error("world-encounters.json 不是 JSON 对象")]
    NotAnObject,
    #[error("world-encounters.json 属于 {actual}，不是 {expected}")]
    GameMismatch { actual: String, expected: String },
    #[error("{label} 不是整数")]
    NotAnInteger { label: String },
    #[error("{label} 的 rows 必须是 {height} 行")]
    WrongRowCount { label: String, height: i64 },
    #[error("{label} 的 rows[{y}] 不是字符串")]
    RowNotAString { label: String, y: usize },
    #[error("{label} 的 rows[{y}] 应有 {width} 个格号，实际 {actual} 个")]
    WrongColumnCount {
        label: String,
        y: usize,
        width: i64,
        actual: usize,
    },
    #[error("{label} 的 rows[{y}] 含有不是整数的 {part}")]
    CellNotAnInteger {
        label: String,
        y: usize,
        part: String,
    },
}

/// The attribute layer packs the foot id into the low bits: values `1..=32` already are the foot,
/// and `33..=64` are `32 + foot` (the high bit marks the same terrain through a special entry).
/// Anything else is not a foot and gets `0` so the caller never rolls a table for it.
pub const fn foot_attribute_id(value: i64) -> i64 {
    if value <= 0 {
        return 0;
    }
    if value <= 32 {
        return value;
    }
    let foot = value - 32;
    if foot >= 1 && foot <= 32 { foot } else { 0 }
}

/// `object_type` 23 is the map object the game calls `NonEncountArea`; its rectangle is inclusive.
/// World map 1 carries 95 of them over the Tule inland sea (the `ev_e_encount_off` event files
/// elsewhere are the same object type). They are map data, not a story flag.
pub fn parse_non_encount_areas(value: &Value) -> Vec<CellRect> {
    fn walk(node: &Value, found: &mut Vec<CellRect>) {
        match node {
            Value::Object(map) => {
                if let Some(objects) = map.get("objects") {
                    for object in list(objects) {
                        if !object.is_object() {
                            continue;
                        }
                        if object_type(object) != Some(23) {
                            continue;
                        }
                        if let Some(rect) = object_rect(object) {
                            found.push(rect);
                        }
                    }
                }
                for child in map.values() {
                    walk(child, found);
                }
            }
            Value::Array(items) => {
                for child in items {
                    walk(child, found);
                }
            }
            _ => {}
        }
    }

    let mut found = Vec::new();
    walk(value, &mut found);
    found
}

fn rows_of(values: &[i64], width: i64, height: i64) -> Vec<String> {
    let Ok(h) = usize::try_from(height) else {
        return Vec::new();
    };
    let Ok(w) = usize::try_from(width) else {
        return vec![String::new(); h];
    };
    let mut rows = Vec::with_capacity(h);
    for y in 0..h {
        let mut row = String::new();
        for x in 0..w {
            if x > 0 {
                row.push(',');
            }
            let value = y
                .checked_mul(w)
                .and_then(|base| base.checked_add(x))
                .and_then(|idx| values.get(idx).copied())
                .unwrap_or(0);
            let _ = write!(row, "{value}");
        }
        rows.push(row);
    }
    rows
}

/// Parses `encount_grid.json`; the caller supplies the grid id from `map.csv`.
pub fn parse_encounter_grid(value: &Value, id: i64) -> Option<WorldEncounterGridResource> {
    let obj = value.as_object()?;
    let width = obj.get("width").and_then(csv_integer_value)?;
    let height = obj.get("height").and_then(csv_integer_value)?;
    if width <= 0 || height <= 0 {
        return None;
    }
    let raw_cells = obj.get("cells")?.as_array()?;
    let total = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?;
    let mut cells = Vec::with_capacity(total);
    for index in 0..total {
        let cell = raw_cells.get(index).and_then(csv_integer_value)?;
        cells.push(cell);
    }
    Some(WorldEncounterGridResource {
        id,
        width,
        height,
        rows: rows_of(&cells, width, height),
    })
}

fn groups_of(
    set_id: i64,
    sets: &HashMap<i64, &MonsterSetResource>,
    parties: &HashMap<i64, &MonsterPartyResource>,
) -> Vec<WorldEncounterGroup> {
    if set_id <= 0 {
        return Vec::new();
    }
    let Some(set) = sets.get(&set_id) else {
        return Vec::new();
    };
    let mut groups = Vec::with_capacity(set.slots.len());
    for slot in &set.slots {
        let monster_ids = parties
            .get(&slot.party_id)
            .map(|party| party.monster_ids.clone())
            .unwrap_or_default();
        groups.push(WorldEncounterGroup {
            party_id: slot.party_id,
            weight: slot.rate.unwrap_or(0),
            monster_ids,
        });
    }
    groups
}

/// Joins the master tables into the file the query layer reads.
///
/// The `footNN` column order is preserved, and a set is expanded through
/// `monster_set.csv`/`monster_party.csv` here so a query never has to guess a set from an area's
/// aggregate rows.
pub fn build_world_encounter_export(
    input: &BuildWorldEncounterExportInput,
) -> WorldEncounterExport {
    let mut sets: HashMap<i64, &MonsterSetResource> =
        HashMap::with_capacity(input.monster_sets.len());
    for set in &input.monster_sets {
        sets.insert(set.id, set);
    }
    let mut parties: HashMap<i64, &MonsterPartyResource> =
        HashMap::with_capacity(input.monster_parties.len());
    for party in &input.monster_parties {
        parties.insert(party.id, party);
    }
    let mut grids_by_id: IndexMap<i64, WorldEncounterGridResource> = IndexMap::new();
    for grid in &input.grids {
        grids_by_id.insert(grid.id, grid.clone());
    }
    let mut grids: Vec<WorldEncounterGridResource> = grids_by_id.into_values().collect();
    grids.sort_by_key(|grid| grid.id);

    let mut maps: Vec<WorldEncounterMapResource> = input
        .maps
        .iter()
        .map(|map| {
            let feet_values: Vec<i64> = map.values.iter().copied().map(foot_attribute_id).collect();
            WorldEncounterMapResource {
                map_id: map.map_id,
                grid_id: map.grid_id,
                width: map.width,
                height: map.height,
                feet: rows_of(&feet_values, map.width, map.height),
                non_encount_areas: map.non_encount_areas.clone().unwrap_or_default(),
            }
        })
        .collect();
    maps.sort_by_key(|map| map.map_id);

    let mut areas: Vec<WorldEncounterAreaResource> = input
        .areas
        .iter()
        .map(|area| WorldEncounterAreaResource {
            id: area.id,
            grid_number: area.grid_number,
            feet: area
                .feet
                .iter()
                .map(|foot| WorldEncounterFoot {
                    foot: foot.foot,
                    monster_set_id: foot.monster_set_id,
                    groups: groups_of(foot.monster_set_id, &sets, &parties),
                })
                .collect(),
        })
        .collect();
    areas.sort_by_key(|area| area.grid_number);

    WorldEncounterExport {
        game: input.game.clone(),
        grids,
        maps,
        areas,
    }
}

fn number_rows(
    value: Option<&Value>,
    width: i64,
    height: i64,
    label: &str,
) -> Result<Vec<i64>, WorldEncounterParseError> {
    let Some(rows) = value.and_then(Value::as_array) else {
        return Err(WorldEncounterParseError::WrongRowCount {
            label: label.to_owned(),
            height,
        });
    };
    let Ok(expected_height) = usize::try_from(height) else {
        return Err(WorldEncounterParseError::WrongRowCount {
            label: label.to_owned(),
            height,
        });
    };
    if rows.len() != expected_height {
        return Err(WorldEncounterParseError::WrongRowCount {
            label: label.to_owned(),
            height,
        });
    }
    let expected_width = usize::try_from(width).ok();
    let mut cells = Vec::with_capacity(
        expected_width
            .and_then(|w| w.checked_mul(expected_height))
            .unwrap_or(0),
    );
    for (y, row_value) in rows.iter().enumerate() {
        let Some(row) = row_value.as_str() else {
            return Err(WorldEncounterParseError::RowNotAString {
                label: label.to_owned(),
                y,
            });
        };
        let parts: Vec<&str> = row.split(',').collect();
        if expected_width != Some(parts.len()) {
            return Err(WorldEncounterParseError::WrongColumnCount {
                label: label.to_owned(),
                y,
                width,
                actual: parts.len(),
            });
        }
        for part in parts {
            let Some(parsed) = csv_integer_str(part) else {
                return Err(WorldEncounterParseError::CellNotAnInteger {
                    label: label.to_owned(),
                    y,
                    part: part.to_owned(),
                });
            };
            cells.push(parsed);
        }
    }
    Ok(cells)
}

fn parse_rects(value: Option<&Value>) -> Vec<CellRect> {
    let Some(value) = value else {
        return Vec::new();
    };
    records(value)
        .into_iter()
        .filter_map(|entry| {
            let x1 = entry.get("x1").and_then(csv_integer_value)?;
            let y1 = entry.get("y1").and_then(csv_integer_value)?;
            let x2 = entry.get("x2").and_then(csv_integer_value)?;
            let y2 = entry.get("y2").and_then(csv_integer_value)?;
            Some(CellRect { x1, y1, x2, y2 })
        })
        .collect()
}

fn resource_number(value: Option<&Value>, label: &str) -> Result<i64, WorldEncounterParseError> {
    value
        .and_then(csv_integer_value)
        .ok_or_else(|| WorldEncounterParseError::NotAnInteger {
            label: label.to_owned(),
        })
}

fn parse_groups(value: Option<&Value>) -> Vec<WorldEncounterGroup> {
    let Some(value) = value else {
        return Vec::new();
    };
    records(value)
        .into_iter()
        .filter_map(|entry| {
            let party_id = entry.get("partyId").and_then(csv_integer_value)?;
            let weight = entry.get("weight").and_then(csv_integer_value).unwrap_or(0);
            let monster_ids = entry
                .get("monsterIds")
                .map(list)
                .unwrap_or(&[])
                .iter()
                .filter_map(csv_integer_value)
                .collect();
            Some(WorldEncounterGroup {
                party_id,
                weight,
                monster_ids,
            })
        })
        .collect()
}

fn parse_feet(value: Option<&Value>) -> Vec<WorldEncounterFoot> {
    let Some(value) = value else {
        return Vec::new();
    };
    records(value)
        .into_iter()
        .filter_map(|entry| {
            let foot = entry.get("foot").and_then(csv_integer_value)?;
            let monster_set_id = entry.get("monsterSetId").and_then(csv_integer_value)?;
            if !(1..=32).contains(&foot) {
                return None;
            }
            Some(WorldEncounterFoot {
                foot,
                monster_set_id,
                groups: parse_groups(entry.get("groups")),
            })
        })
        .collect()
}

/// Reads `world-encounters.json` into lookup maps; malformed input is an error, never empty.
pub fn parse_world_encounters(
    value: &Value,
    game: Option<&str>,
) -> Result<WorldEncounters, WorldEncounterParseError> {
    let Some(obj) = value.as_object() else {
        return Err(WorldEncounterParseError::NotAnObject);
    };
    let file_game = obj.get("game").and_then(text);
    if let (Some(expected), Some(actual)) = (game, file_game)
        && actual != expected
    {
        return Err(WorldEncounterParseError::GameMismatch {
            actual: actual.to_owned(),
            expected: expected.to_owned(),
        });
    }

    let mut grids = IndexMap::new();
    for entry in obj.get("grids").map(records).unwrap_or_default() {
        let id = resource_number(entry.get("id"), "world-encounters 的 grid.id")?;
        let width = resource_number(
            entry.get("width"),
            &format!("world-encounters 的 grid {id}.width"),
        )?;
        let height = resource_number(
            entry.get("height"),
            &format!("world-encounters 的 grid {id}.height"),
        )?;
        let cells = number_rows(
            entry.get("rows"),
            width,
            height,
            &format!("world-encounters 的 grid {id}"),
        )?;
        grids.insert(
            id,
            WorldEncounterGrid {
                id,
                width,
                height,
                cells,
            },
        );
    }

    let mut maps = IndexMap::new();
    for entry in obj.get("maps").map(records).unwrap_or_default() {
        let map_id = resource_number(entry.get("mapId"), "world-encounters 的 map.mapId")?;
        let grid_id = resource_number(
            entry.get("gridId"),
            &format!("world-encounters 的 map {map_id}.gridId"),
        )?;
        let width = resource_number(
            entry.get("width"),
            &format!("world-encounters 的 map {map_id}.width"),
        )?;
        let height = resource_number(
            entry.get("height"),
            &format!("world-encounters 的 map {map_id}.height"),
        )?;
        let feet = number_rows(
            entry.get("feet"),
            width,
            height,
            &format!("world-encounters 的 map {map_id}"),
        )?;
        maps.insert(
            map_id,
            WorldEncounterMap {
                map_id,
                grid_id,
                width,
                height,
                feet,
                non_encount_areas: parse_rects(entry.get("nonEncountAreas")),
            },
        );
    }

    let mut areas = IndexMap::new();
    for entry in obj.get("areas").map(records).unwrap_or_default() {
        let id = resource_number(entry.get("id"), "world-encounters 的 area.id")?;
        let grid_number = resource_number(
            entry.get("gridNumber"),
            &format!("world-encounters 的 area {id}.gridNumber"),
        )?;
        areas.insert(
            grid_number,
            WorldEncounterArea {
                id,
                grid_number,
                feet: parse_feet(entry.get("feet")),
            },
        );
    }

    Ok(WorldEncounters { maps, grids, areas })
}

/// Returns an empty [`WorldEncounters`] index.
pub fn empty_world_encounters() -> WorldEncounters {
    WorldEncounters::default()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        BuildWorldEncounterExportInput, WorldEncounterSourceMap, build_world_encounter_export,
        empty_world_encounters, foot_attribute_id, parse_encounter_grid, parse_non_encount_areas,
        parse_world_encounters,
    };
    use crate::export::types::{
        CellRect, EncounterAreaFootResource, EncounterAreaResource, MonsterPartyResource,
        MonsterSetResource, MonsterSetSlot, WorldEncounterGridResource, WorldEncounterGroup,
    };

    #[test]
    fn foot_attribute_packs_1_to_32_directly_and_33_to_64_as_32_plus_foot() {
        assert_eq!(foot_attribute_id(0), 0);
        assert_eq!(foot_attribute_id(-1), 0);
        assert_eq!(foot_attribute_id(5), 5);
        assert_eq!(foot_attribute_id(32), 32);
        assert_eq!(foot_attribute_id(33), 1);
        assert_eq!(foot_attribute_id(64), 32);
        assert_eq!(foot_attribute_id(65), 0);
    }

    #[test]
    fn encounter_grids_keep_row_major_cells_and_area_feet_stay_in_column_order() {
        let grid = parse_encounter_grid(
            &json!({ "width": 3, "height": 2, "cells": [400, 401, 401, 402, 402, 402] }),
            4,
        )
        .expect("valid encounter grid");
        assert_eq!(
            grid,
            WorldEncounterGridResource {
                id: 4,
                width: 3,
                height: 2,
                rows: vec!["400,401,401".to_owned(), "402,402,402".to_owned()],
            }
        );

        let rect = CellRect {
            x1: 1,
            y1: 0,
            x2: 2,
            y2: 0,
        };
        let exported = build_world_encounter_export(&BuildWorldEncounterExportInput {
            game: "ff5".to_owned(),
            grids: vec![grid],
            maps: vec![WorldEncounterSourceMap {
                map_id: 1,
                grid_id: 4,
                width: 3,
                height: 2,
                values: vec![5, 17, 33, 64, 0, 5],
                non_encount_areas: Some(vec![rect]),
            }],
            areas: vec![EncounterAreaResource {
                id: 9,
                grid_number: 400,
                feet: vec![
                    EncounterAreaFootResource {
                        foot: 1,
                        monster_set_id: 30,
                    },
                    EncounterAreaFootResource {
                        foot: 5,
                        monster_set_id: 0,
                    },
                ],
            }],
            monster_sets: vec![MonsterSetResource {
                id: 30,
                slots: vec![MonsterSetSlot {
                    party_id: 800,
                    rate: Some(7),
                }],
            }],
            // Matches `parseMonsterPartySlots("id,monster1,monster2,monster3,get_ap\n800,71,72,71,4\n")`.
            monster_parties: vec![MonsterPartyResource {
                id: 800,
                monster_ids: vec![71, 72, 71],
                get_ap: Some(4),
            }],
        });

        assert_eq!(
            exported.maps[0].feet,
            vec!["5,17,1".to_owned(), "32,0,5".to_owned()]
        );
        assert_eq!(exported.maps[0].non_encount_areas, vec![rect]);
        assert_eq!(
            exported.areas[0].feet[0].groups,
            vec![WorldEncounterGroup {
                party_id: 800,
                weight: 7,
                monster_ids: vec![71, 72, 71],
            }]
        );

        let exported_json = serde_json::to_value(&exported).expect("serialize export");
        let parsed = parse_world_encounters(&exported_json, Some("ff5"))
            .expect("parse serialized world encounters");
        assert_eq!(parsed.grids.get(&4).map(|g| g.cells[1]), Some(401));
        assert_eq!(
            parsed
                .areas
                .get(&400)
                .map(|a| a.feet[0].groups[0].monster_ids[1]),
            Some(72)
        );
        assert_eq!(
            parsed.maps.get(&1).map(|m| m.non_encount_areas.as_slice()),
            Some(&[rect][..])
        );
    }

    #[test]
    fn non_encount_area_object_type_23_becomes_an_inclusive_cell_rectangle() {
        let areas = parse_non_encount_areas(&json!({
            "layers": [
                {
                    "objects": [
                        {
                            "x": 16,
                            "y": 32,
                            "width": 32,
                            "height": 16,
                            "properties": [{ "name": "object_type", "value": 23 }]
                        },
                        {
                            "x": 0,
                            "y": 0,
                            "width": 16,
                            "height": 16,
                            "properties": [{ "name": "object_type", "value": 13 }]
                        }
                    ]
                }
            ]
        }));
        assert_eq!(
            areas,
            vec![CellRect {
                x1: 1,
                y1: 2,
                x2: 2,
                y2: 2,
            }]
        );
    }

    #[test]
    fn malformed_world_encounters_and_grids_report_expected_errors() {
        assert_eq!(parse_encounter_grid(&json!(null), 1), None);
        assert_eq!(
            parse_encounter_grid(&json!({ "width": 2, "height": 2, "cells": [1, 2, 3] }), 1),
            None
        );

        let empty = empty_world_encounters();
        assert!(empty.maps.is_empty() && empty.grids.is_empty() && empty.areas.is_empty());

        let err = parse_world_encounters(&json!([]), None).expect_err("non-object must fail");
        assert_eq!(err.to_string(), "world-encounters.json 不是 JSON 对象");

        let err = parse_world_encounters(&json!({ "game": "ff4" }), Some("ff5"))
            .expect_err("mismatched game must fail");
        assert_eq!(err.to_string(), "world-encounters.json 属于 ff4，不是 ff5");

        let err = parse_world_encounters(
            &json!({ "grids": [{ "id": 1, "width": 2, "height": 2, "rows": ["1,2"] }] }),
            None,
        )
        .expect_err("wrong row count must fail");
        assert_eq!(
            err.to_string(),
            "world-encounters 的 grid 1 的 rows 必须是 2 行"
        );

        let err = parse_world_encounters(
            &json!({ "maps": [{ "mapId": 1, "gridId": 4, "width": 2, "height": 1, "feet": ["1,2,3"] }] }),
            None,
        )
        .expect_err("wrong column count must fail");
        assert_eq!(
            err.to_string(),
            "world-encounters 的 map 1 的 rows[0] 应有 2 个格号，实际 3 个"
        );

        let err = parse_world_encounters(
            &json!({ "grids": [{ "id": 1, "width": 2, "height": 1, "rows": ["1,bad"] }] }),
            None,
        )
        .expect_err("non-integer cell must fail");
        assert_eq!(
            err.to_string(),
            "world-encounters 的 grid 1 的 rows[0] 含有不是整数的 bad"
        );
    }
}
