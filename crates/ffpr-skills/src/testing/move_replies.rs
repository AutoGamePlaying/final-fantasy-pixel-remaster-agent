//! Bridge replies in the shapes `ffpr_io::replies` narrows, for a small fake [`ffpr_io::GameIO`].
//!
//! Corresponds to TypeScript `test/fixtures/skills/move/replies.ts`.

use ffpr_data::Cell;
use ffpr_io::Reply;
use serde_json::{Map, Value, json};

/// Builds a `pos` reply with default `state: "Player"` and `moving: false`, merged with `fields`.
pub fn pos_reply(map: Option<i64>, cell: Option<Cell>, fields: Value) -> Reply {
    let mut pos = Map::new();
    pos.insert("map".to_owned(), json!(map));
    pos.insert("cell".to_owned(), json!(cell));
    pos.insert("state".to_owned(), json!("Player"));
    pos.insert("moving".to_owned(), json!(false));
    if let Some(extra) = fields.as_object() {
        for (key, value) in extra {
            pos.insert(key.clone(), value.clone());
        }
    }
    let mut reply = Map::new();
    reply.insert("ok".to_owned(), json!(true));
    reply.insert("pos".to_owned(), Value::Object(pos));
    reply
}

/// Builds a `cells` reply with `at` defaulting to `Some(center)`.
pub fn cells_reply(center: Cell, origin: Cell, attr: &[&[Option<i64>]]) -> Reply {
    cells_reply_at(center, origin, attr, Some(center))
}

/// Builds a `cells` reply with an explicit `at` cell.
pub fn cells_reply_at(
    center: Cell,
    origin: Cell,
    attr: &[&[Option<i64>]],
    at: Option<Cell>,
) -> Reply {
    let rows: Vec<Vec<Option<i64>>> = attr.iter().map(|row| row.to_vec()).collect();
    let mut reply = Map::new();
    reply.insert("ok".to_owned(), json!(true));
    reply.insert(
        "cells".to_owned(),
        json!({
            "center": center,
            "at": at,
            "origin": origin,
            "attr": rows,
        }),
    );
    reply
}

/// Builds a `collision` reply (`search_layer` defaults to `1` when `None`).
pub fn collision_reply(
    player_cell: Cell,
    layers: &[(&str, &[&str])],
    search_layer: Option<i64>,
) -> Reply {
    let layer_values: Vec<Value> = layers
        .iter()
        .map(|(name, rows)| json!({ "name": name, "rows": rows }))
        .collect();
    let mut reply = Map::new();
    reply.insert("ok".to_owned(), json!(true));
    reply.insert(
        "collision".to_owned(),
        json!({
            "name": null,
            "searchLayer": search_layer.unwrap_or(1),
            "playerCell": player_cell,
            "layers": layer_values,
        }),
    );
    reply
}

/// Builds an `entities` reply wrapping the given raw entity objects.
pub fn entities_reply(entities: &[Value]) -> Reply {
    let mut reply = Map::new();
    reply.insert("ok".to_owned(), json!(true));
    reply.insert(
        "entities".to_owned(),
        json!({
            "total": entities.len(),
            "entities": entities,
        }),
    );
    reply
}

/// Builds one raw entity object with `active: true` by default, merged with `fields`.
pub fn entity(fields: Value) -> Value {
    let mut map = Map::new();
    map.insert("active".to_owned(), json!(true));
    if let Some(extra) = fields.as_object() {
        for (key, value) in extra {
            map.insert(key.clone(), value.clone());
        }
    }
    Value::Object(map)
}

/// Empty `entities` reply (`NO_ENTITIES` in TypeScript).
pub fn no_entities() -> Reply {
    entities_reply(&[])
}

/// 5x5 all-zero `cells` reply (`EMPTY_GROUND` in TypeScript).
pub fn empty_ground() -> Reply {
    const ROW: [Option<i64>; 5] = [Some(0), Some(0), Some(0), Some(0), Some(0)];
    cells_reply([0, 0], [-2, -2], &[&ROW, &ROW, &ROW, &ROW, &ROW])
}
