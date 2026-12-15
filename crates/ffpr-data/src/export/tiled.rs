//! Shared Tiled object geometry and recursive layer traversal for M2a (`docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/export/tiled.ts`. A `gid` object's `y` is its bottom edge; a rectangle
//! without `gid` uses its top-left.
//! 11-11: applying the top-left rule to gid objects made every recorded chest one row too low.

use serde_json::Value;

use crate::shared::{Json, num, records, text};

use super::csv::{csv_integer_value, f64_as_i64_if_integer};
use super::internal_types::{CellRect, CellTuple, MapBounds};

const TILE_SIZE: f64 = 16.0;

/// Looks up the first property in `object.properties` whose `name` matches `name`, returning its
/// `value` field (or `None` if absent or missing a `value`).
pub fn property_value<'a>(object: &'a Value, name: &str) -> Option<&'a Value> {
    let obj = object.as_object()?;
    let properties = obj.get("properties")?;
    for property in records(properties) {
        if property.get("name").and_then(text) == Some(name) {
            return property.get("value");
        }
    }
    None
}

/// Reads a finite numeric field `key` directly on a Tiled object.
pub fn object_number(object: &Value, key: &str) -> Option<f64> {
    object.as_object()?.get(key).and_then(num)
}

/// Reads a Tiled object's `name` field, returning `""` when absent or not a string.
pub fn object_name(object: &Value) -> &str {
    object
        .as_object()
        .and_then(|obj| obj.get("name"))
        .and_then(text)
        .unwrap_or("")
}

/// Reads the `object_type` custom property as an integer (number or numeric string).
pub fn object_type(object: &Value) -> Option<i64> {
    property_value(object, "object_type").and_then(csv_integer_value)
}

/// Computes the primary `[x, y]` tile coordinate of a Tiled object.
///
/// Objects with a numeric `gid` anchor at their bottom edge (`floor(y / 16) - 1`); objects
/// without `gid` anchor at their top-left (`floor(y / 16)`).
pub fn object_cell(object: &Value) -> Option<CellTuple> {
    let x = object_number(object, "x")?;
    let y = object_number(object, "y")?;
    let gid = object_number(object, "gid");
    let cx = f64_as_i64_if_integer((x / TILE_SIZE).floor())?;
    let cy = f64_as_i64_if_integer((y / TILE_SIZE).floor())?.checked_sub(if gid.is_none() {
        0
    } else {
        1
    })?;
    Some([cx, cy])
}

/// Inclusive cell span of a Tiled object.
///
/// Mirrors `objectRect` in `src/data/export/tiled.ts` verbatim: `y2` stays `y1` when `gid` is
/// present, while `x2` expands using `width` whenever `width > 0`.
pub fn object_rect(object: &Value) -> Option<CellRect> {
    let x = object_number(object, "x")?;
    let y = object_number(object, "y")?;
    let width = object_number(object, "width").unwrap_or(0.0);
    let height = object_number(object, "height").unwrap_or(0.0);
    let gid = object_number(object, "gid");
    let x1 = f64_as_i64_if_integer((x / TILE_SIZE).floor())?;
    let y1 = f64_as_i64_if_integer((y / TILE_SIZE).floor())?.checked_sub(if gid.is_none() {
        0
    } else {
        1
    })?;
    let x2 = if width > 0.0 {
        f64_as_i64_if_integer(((x + width - 1.0) / TILE_SIZE).floor())?
    } else {
        x1
    };
    let y2 = if gid.is_some() {
        y1
    } else if height > 0.0 {
        f64_as_i64_if_integer(((y + height - 1.0) / TILE_SIZE).floor())?
    } else {
        y1
    };
    Some(CellRect { x1, y1, x2, y2 })
}

/// Walks nested `layers` arrays in pre-order depth-first order and collects every layer object.
pub fn tile_layers(value: &Value) -> Vec<&Json> {
    fn walk<'a>(node: &'a Json, found: &mut Vec<&'a Json>) {
        let Some(layers) = node.get("layers") else {
            return;
        };
        for layer in records(layers) {
            found.push(layer);
            walk(layer, found);
        }
    }

    let mut found = Vec::new();
    if let Some(root) = value.as_object() {
        walk(root, &mut found);
    }
    found
}

fn json_number_integer_only(value: Option<&Value>) -> Option<i64> {
    let Value::Number(number) = value? else {
        return None;
    };
    if let Some(integer) = number.as_i64() {
        Some(integer)
    } else if let Some(unsigned) = number.as_u64() {
        i64::try_from(unsigned).ok()
    } else {
        number.as_f64().and_then(f64_as_i64_if_integer)
    }
}

/// Returns positive integer `(width, height)` for a tile layer (accepting JSON numbers only, not
/// numeric strings, matching `tileLayerSize` in `src/data/export/tiled.ts`).
pub fn tile_layer_size(layer: &Json) -> Option<(i64, i64)> {
    let width = json_number_integer_only(layer.get("width"))?;
    let height = json_number_integer_only(layer.get("height"))?;
    if width <= 0 || height <= 0 {
        return None;
    }
    Some((width, height))
}

/// The first tile layer's size; a map with no sized tile layer has no bounds to check.
pub fn map_size_of(value: &Value) -> Option<MapBounds> {
    for layer in tile_layers(value) {
        if let Some((width, height)) = tile_layer_size(layer) {
            return Some(MapBounds { width, height });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use serde_json::{Value, json};

    use super::{
        map_size_of, object_cell, object_name, object_number, object_rect, object_type,
        property_value, tile_layer_size, tile_layers,
    };
    use crate::export::internal_types::{CellRect, MapBounds};

    fn fixture_json(relative: &str) -> Value {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("data")
            .join("deps")
            .join("ff1")
            .join("export")
            .join(relative);
        let body = fs::read_to_string(&path).expect("fixture JSON must exist");
        serde_json::from_str(&body).expect("fixture JSON must parse")
    }

    #[test]
    fn gid_objects_use_bottom_left_cells_and_rectangles_use_inclusive_top_left_spans() {
        let gid = json!({ "gid": 7, "x": 64, "y": 80, "width": 16, "height": 16 });
        assert_eq!(object_cell(&gid), Some([4, 4]));
        assert_eq!(
            object_rect(&gid),
            Some(CellRect {
                x1: 4,
                y1: 4,
                x2: 4,
                y2: 4
            })
        );

        let rectangle = json!({ "x": 32, "y": 48, "width": 48, "height": 32 });
        assert_eq!(object_cell(&rectangle), Some([2, 3]));
        assert_eq!(
            object_rect(&rectangle),
            Some(CellRect {
                x1: 2,
                y1: 3,
                x2: 4,
                y2: 4
            })
        );
    }

    #[test]
    fn gid_rect_preserves_ts_width_expansion_and_negative_coordinates() {
        let wide_gid = json!({ "gid": 1, "x": 16, "y": 32, "width": 32, "height": 32 });
        assert_eq!(
            object_rect(&wide_gid),
            Some(CellRect {
                x1: 1,
                y1: 1,
                x2: 2,
                y2: 1
            })
        );

        let offscreen = json!({ "gid": 1, "x": -32, "y": 48, "width": 16, "height": 16 });
        assert_eq!(object_cell(&offscreen), Some([-2, 2]));
        assert_eq!(
            object_rect(&offscreen),
            Some(CellRect {
                x1: -2,
                y1: 2,
                x2: -2,
                y2: 2
            })
        );
    }

    #[test]
    fn property_value_name_number_and_object_type_match_ts_narrowing() {
        let obj = json!({
            "name": "测试宝箱",
            "x": 32,
            "properties": [
                { "name": "object_type", "value": "7" },
                { "name": "empty_prop" },
                { "name": "empty_prop", "value": 99 },
                { "name": "flag_id", "value": 500 }
            ]
        });
        assert_eq!(object_name(&obj), "测试宝箱");
        assert_eq!(object_name(&json!(null)), "");
        assert_eq!(object_number(&obj, "x"), Some(32.0));
        assert_eq!(object_number(&obj, "missing"), None);
        assert_eq!(object_type(&obj), Some(7));
        assert_eq!(property_value(&obj, "flag_id"), Some(&json!(500)));
        // First matching property had no `value` field, so lookup stops and returns None.
        assert_eq!(property_value(&obj, "empty_prop"), None);

        let float_type = json!({ "properties": [{ "name": "object_type", "value": 2.5 }] });
        assert_eq!(object_type(&float_type), None);
    }

    #[test]
    fn recursive_tile_layers_and_map_size_of_read_nested_layers_and_fixtures() {
        let nested = json!({
            "layers": [
                {
                    "name": "Group",
                    "layers": [
                        { "name": "InvalidString", "width": "10", "height": 5 },
                        { "name": "Zero", "width": 0, "height": 5 },
                        { "name": "Valid", "width": 12, "height": 8 }
                    ]
                }
            ]
        });
        let layers = tile_layers(&nested);
        let names: Vec<&str> = layers
            .iter()
            .filter_map(|layer| layer.get("name").and_then(Value::as_str))
            .collect();
        assert_eq!(names, vec!["Group", "InvalidString", "Zero", "Valid"]);
        assert_eq!(tile_layer_size(layers[1]), None);
        assert_eq!(tile_layer_size(layers[2]), None);
        assert_eq!(tile_layer_size(layers[3]), Some((12, 8)));
        assert_eq!(
            map_size_of(&nested),
            Some(MapBounds {
                width: 12,
                height: 8
            })
        );

        let collision = fixture_json("Res/Map/Map_70001/Map_70001/collision.json");
        assert_eq!(
            map_size_of(&collision),
            Some(MapBounds {
                width: 10,
                height: 5
            })
        );
    }
}
