//! Exact exit landing rules over exported maps, including world arrival points
//! (`docs/migration-plan.md` §6, M2a).
//!
//! Corresponds to `src/data/world/landings.ts`.

use std::borrow::Borrow;
use std::collections::{BTreeMap, HashMap};
use std::hash::BuildHasher;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::export::types::{GameMapFile, GameMapPointEntry, MapExit};

use super::nav::{Cell, LAYER_Z, OPEN};
use super::world::world_point;

/// How an [`ExitLanding`] was derived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LandingSource {
    /// An exported arrival point named by the point number.
    Point,
    /// Reverse-exit inference when no matching arrival point exists.
    Rule,
}

/// Resolved landing cell and floor height for a map exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExitLanding {
    pub cell: Cell,
    pub layer: Option<i32>,
    /// `Point`: an exported arrival point named the number; `Rule`: reverse-exit inference.
    pub source: LandingSource,
}

/// Read-only map lookup by map id, implemented for standard and ordered map collections.
pub trait GameMapLookup {
    fn get_map(&self, id: i64) -> Option<&GameMapFile>;
}

impl<V, S> GameMapLookup for HashMap<i64, V, S>
where
    V: Borrow<GameMapFile>,
    S: BuildHasher,
{
    fn get_map(&self, id: i64) -> Option<&GameMapFile> {
        self.get(&id).map(Borrow::borrow)
    }
}

impl<V, S> GameMapLookup for IndexMap<i64, V, S>
where
    V: Borrow<GameMapFile>,
    S: BuildHasher,
{
    fn get_map(&self, id: i64) -> Option<&GameMapFile> {
        self.get(&id).map(Borrow::borrow)
    }
}

impl<V> GameMapLookup for BTreeMap<i64, V>
where
    V: Borrow<GameMapFile>,
{
    fn get_map(&self, id: i64) -> Option<&GameMapFile> {
        self.get(&id).map(Borrow::borrow)
    }
}

fn layer_z(name: &str) -> Option<i32> {
    LAYER_Z
        .iter()
        .find_map(|&(layer_name, z)| (layer_name == name).then_some(z))
}

fn row_cell_is_open(rows: &[String], x: usize, y: usize) -> bool {
    let Some(row) = rows.get(y) else {
        return false;
    };
    let Some(ch) = (if row.is_ascii() {
        row.as_bytes().get(x).map(|&byte| char::from(byte))
    } else {
        row.encode_utf16()
            .nth(x)
            .and_then(|unit| char::from_u32(u32::from(unit)))
    }) else {
        return false;
    };
    let mut buf = [0_u8; 4];
    let text = ch.encode_utf8(&mut buf);
    OPEN.contains(&&*text)
}

/// Returns the floor height a landing cell is open on, preferring ground over other floors.
pub fn map_layer_at(file: &GameMapFile, cell: Cell) -> Option<i32> {
    let (Ok(x), Ok(y)) = (usize::try_from(cell[0]), usize::try_from(cell[1])) else {
        return None;
    };
    for name in [
        "GroundCollision",
        "BottomCollision",
        "UpperCollision",
        "TopCollision",
    ] {
        let layer = file
            .collision
            .iter()
            .find(|candidate| candidate.name == name);
        if let Some(layer) = layer
            && row_cell_is_open(&layer.rows, x, y)
        {
            return layer_z(name);
        }
    }
    for layer in &file.collision {
        if row_cell_is_open(&layer.rows, x, y) {
            return layer_z(&layer.name);
        }
    }
    None
}

/// `PointIn` names the number exactly; the exported id is not an array index.
fn point_for(points: &[GameMapPointEntry], to_point: i64) -> Option<&GameMapPointEntry> {
    points.iter().find(|point| point.id == to_point)
}

/// Resolves where `exit` from `source_map` lands inside `maps`.
pub fn find_exit_landing<M: GameMapLookup + ?Sized>(
    maps: &M,
    source_map: i64,
    exit: &MapExit,
) -> Option<ExitLanding> {
    if let Some(target_world_file) = maps.get_map(exit.to_map)
        && let Some(world) = &target_world_file.world
    {
        let source = maps.get_map(source_map);
        // A source map can arrive on the same world from several points (map 129 has both point 1
        // and the black-chocobo point 1001). Pick the worldExits row that matches this exit's
        // toPoint instead of the first one; otherwise a script edge to 1001 landed on point 1 and
        // the route continued from the wrong world cell.
        let candidates: Vec<_> = source
            .map(|file| {
                file.world_exits
                    .iter()
                    .filter(|candidate| candidate.to == exit.to_map)
                    .collect()
            })
            .unwrap_or_default();
        let from_script = candidates
            .iter()
            .copied()
            .find(|candidate| Some(candidate.point) == exit.to_point)
            .or_else(|| (candidates.len() == 1).then(|| candidates[0]));
        let point = from_script.map(|entry| entry.point).or(exit.to_point);
        let cell = point.and_then(|point_id| world_point(world, point_id));
        if let Some(cell) = cell {
            return Some(ExitLanding {
                cell,
                layer: map_layer_at(target_world_file, cell),
                source: LandingSource::Point,
            });
        }
    }
    let to_point = exit.to_point?;
    let target = maps.get_map(exit.to_map)?;
    if let Some(point) = target
        .points
        .as_deref()
        .and_then(|points| point_for(points, to_point))
    {
        return Some(ExitLanding {
            cell: point.cell,
            layer: point
                .layer
                .map(|layer| layer as i32)
                .or_else(|| map_layer_at(target, point.cell)),
            source: LandingSource::Point,
        });
    }
    let back: Vec<&MapExit> = target
        .exits
        .iter()
        .filter(|candidate| candidate.to_map == source_map)
        .collect();
    let exact = back
        .iter()
        .copied()
        .find(|candidate| candidate.to_point == Some(to_point));
    let same_point: Vec<&MapExit> = target
        .exits
        .iter()
        .filter(|candidate| candidate.to_point == Some(to_point))
        .collect();
    let landing = exact.or_else(|| {
        if back.len() == 1 {
            Some(back[0])
        } else if same_point.len() == 1 {
            Some(same_point[0])
        } else {
            None
        }
    })?;
    Some(ExitLanding {
        cell: landing.cell,
        layer: map_layer_at(target, landing.cell),
        source: LandingSource::Rule,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::json;

    use crate::export::types::{GameMapFile, MapExit, MapExitKind, parse_game_map_file};

    use super::{ExitLanding, LandingSource, find_exit_landing, map_layer_at};

    fn make_map(id: i64, extra: serde_json::Value) -> GameMapFile {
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
            "unresolved": []
        });
        if let (Some(base_obj), Some(extra_obj)) = (base.as_object_mut(), extra.as_object()) {
            for (key, value) in extra_obj {
                base_obj.insert(key.clone(), value.clone());
            }
        }
        parse_game_map_file(&base).expect("synthetic map parses")
    }

    fn make_exit(cell: [i64; 2], to_map: i64, to_point: Option<i64>) -> MapExit {
        MapExit {
            cell,
            name: "测试出口".to_owned(),
            to_map,
            to_point,
            kind: MapExitKind::Goto,
            layer: None,
            condition: None,
            allowed_transport: None,
            requires_vehicle: None,
            vehicle_after_exit: None,
            vehicle_source: None,
        }
    }

    #[test]
    fn map_layer_at_prefers_ground_and_handles_out_of_bounds_and_unknown_layers() {
        let map = make_map(
            40,
            json!({
                "collision": [
                    { "name": "BottomCollision", "width": 3, "height": 1, "rows": ["001"] },
                    { "name": "GroundCollision", "width": 3, "height": 1, "rows": ["011"] },
                    { "name": "CustomCollision", "width": 3, "height": 1, "rows": ["110"] }
                ]
            }),
        );
        assert_eq!(map_layer_at(&map, [0, 0]), Some(1));
        assert_eq!(map_layer_at(&map, [1, 0]), Some(0));
        assert_eq!(map_layer_at(&map, [2, 0]), None);
        assert_eq!(map_layer_at(&map, [-1, 0]), None);
        assert_eq!(map_layer_at(&map, [0, 5]), None);
    }

    #[test]
    fn find_exit_landing_falls_back_to_unique_same_point_when_back_exits_are_ambiguous() {
        let source = make_map(50, json!({}));
        let target = make_map(
            51,
            json!({
                "exits": [
                    { "cell": [1, 1], "name": "甲", "toMap": 50, "toPoint": 1, "kind": "goto" },
                    { "cell": [2, 2], "name": "乙", "toMap": 50, "toPoint": 3, "kind": "goto" },
                    { "cell": [4, 4], "name": "丙", "toMap": 99, "toPoint": 7, "kind": "goto" }
                ]
            }),
        );
        let maps = HashMap::from([(50, source), (51, target)]);
        assert_eq!(
            find_exit_landing(&maps, 50, &make_exit([0, 0], 51, Some(7))),
            Some(ExitLanding {
                cell: [4, 4],
                layer: None,
                source: LandingSource::Rule,
            })
        );
        assert_eq!(
            find_exit_landing(&maps, 50, &make_exit([0, 0], 51, Some(9))),
            None
        );
    }
}
