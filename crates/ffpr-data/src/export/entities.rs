//! Entities, event layers, conditional openings, NPCs, treasure and script-granted hidden items
//! (`docs/migration-plan.md` §6, M2a; `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/export/entities.ts`. These functions only transform already-read JSON
//! values.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::shared::{Json, list, records, text};

use super::action_direction::read_action_direction;
use super::csv::{csv_integer_value, none_as_null};
use super::internal_types::MapBounds;
use super::tiled::{
    object_cell, object_name, object_rect, object_type, property_value, tile_layers,
};
use super::types::{
    CellTuple, EntityCondition, EntityConditions, EntityParse, EventTrigger, GameHiddenItem,
    GameMapChest, GameMapPointEntry, InlineEventLayer, InlineScript, MapExit, MapExitKind, Marker,
    MoveArea, NamedJsonFile, Npc, ToLayer, TransportKind, UnresolvedObject, VehicleSource,
};
use super::vehicles::{
    ExitVehicleContext, transport_fields_for_object, vehicle_after_exit_for_object,
    vehicle_from_script,
};

const WORLD_MAP_ID: i64 = 1;

/// PointIn objects sit in one of these object groups; their names carry the floor height.
fn object_layer_z(layer_name: &str) -> Option<i64> {
    match layer_name {
        "BottomObject" => Some(0),
        "GroundObject" => Some(1),
        "UpperObject" => Some(2),
        _ => None,
    }
}

const fn is_known_object_type(object_type: i64) -> bool {
    matches!(
        object_type,
        0..=14 | 16..=20 | 22 | 23 | 25 | 26 | 28
    )
}

fn layer_object_values(layer: &Json) -> impl Iterator<Item = &Value> {
    layer
        .get("objects")
        .map_or(&[] as &[Value], list)
        .iter()
        .filter(|entry| entry.is_object())
}

fn entity_objects(value: &Value) -> (Vec<&Value>, Vec<UnresolvedObject>) {
    let mut objects = Vec::new();
    let mut unresolved = Vec::new();
    for layer in tile_layers(value) {
        for object in layer_object_values(layer) {
            objects.push(object);
            match object_type(object) {
                None => {
                    unresolved.push(UnresolvedObject {
                        file: "entity_default.json".to_owned(),
                        object_type: None,
                        name: object_name(object).to_owned(),
                        reason: "缺少 object_type".to_owned(),
                    });
                }
                Some(kind) if !is_known_object_type(kind) => {
                    unresolved.push(UnresolvedObject {
                        file: "entity_default.json".to_owned(),
                        object_type: Some(kind),
                        name: object_name(object).to_owned(),
                        reason: format!("未知 object_type {kind}"),
                    });
                }
                Some(_) => {}
            }
        }
    }
    (objects, unresolved)
}

/// Deduplicates `PointIn` entries by `(id, cell, layer)`, keeping first occurrence order.
pub fn dedupe_points(points: &[GameMapPointEntry]) -> Vec<GameMapPointEntry> {
    let mut seen = HashSet::new();
    points
        .iter()
        .filter(|point| seen.insert((point.id, point.cell[0], point.cell[1], point.layer)))
        .cloned()
        .collect()
}

/// `PointIn` is `object_type` 0 and its `object_id` is the number a `GotoMap` `point_id` names.
/// 11-23: the number is not the array index; some maps skip ids (map 1 has 20 then 31).
pub fn parse_entity_points(value: &Value) -> Vec<GameMapPointEntry> {
    let mut points = Vec::new();
    for layer in tile_layers(value) {
        let layer_z = layer.get("name").and_then(text).and_then(object_layer_z);
        for object in layer_object_values(layer) {
            if object_type(object) != Some(0) {
                continue;
            }
            let id = property_value(object, "object_id").and_then(csv_integer_value);
            let cell = object_cell(object);
            let (Some(id), Some(cell)) = (id, cell) else {
                continue;
            };
            let direction = property_value(object, "direction").and_then(csv_integer_value);
            points.push(GameMapPointEntry {
                id,
                cell,
                layer: layer_z,
                direction,
            });
        }
    }
    dedupe_points(&points)
}

fn is_world_map_name(name: &str) -> bool {
    name.contains("ワールドマップ")
        || name.contains("第一世界")
        || name.contains("第二世界")
        || name.contains("第三世界")
}

fn dedupe_markers(markers: &[Marker]) -> Vec<Marker> {
    let mut seen = HashSet::new();
    markers
        .iter()
        .filter(|marker| seen.insert(marker.cell))
        .cloned()
        .collect()
}

fn npc_object(object: &Value, file: &str) -> Option<Npc> {
    let kind = object_type(object)?;
    let cell = object_cell(object)?;
    let name = object_name(object);
    if (kind != 6 && kind != 17) || name.is_empty() {
        return None;
    }
    Some(Npc {
        cell,
        spawn_cell: None,
        name: name.to_owned(),
        object_type: kind,
        file: file.to_owned(),
        entity_id: property_value(object, "entity_id").and_then(csv_integer_value),
        message_key: none_as_null(property_value(object, "message_key").and_then(text)),
        script_id: property_value(object, "script_id").and_then(csv_integer_value),
        shop_id: if kind == 17 {
            property_value(object, "product_group_id").and_then(csv_integer_value)
        } else {
            None
        },
        accept_action_direction: read_action_direction(object),
    })
}

#[derive(PartialEq, Eq, Hash)]
enum NpcKey<'a> {
    Entity(i64),
    CellName(CellTuple, &'a str),
}

/// Deduplicates NPC entries by `entity_id` when present, or `(cell, name)` otherwise.
pub fn dedupe_npcs(npcs: &[Npc]) -> Vec<Npc> {
    let mut seen = HashSet::new();
    npcs.iter()
        .filter(|npc| {
            let key = match npc.entity_id {
                Some(entity_id) => NpcKey::Entity(entity_id),
                None => NpcKey::CellName(npc.cell, &npc.name),
            };
            seen.insert(key)
        })
        .cloned()
        .collect()
}

const RESTORE_POINT_NAMES: [&str; 5] = ["回復", "休憩", "休息", "少し眠る", "HP/MP完全回復"];

fn has_restore_point_name(name: &str) -> bool {
    RESTORE_POINT_NAMES
        .iter()
        .any(|pattern| name.contains(pattern))
}

/// Real FF5 restore points (healing pots, springs, and free sleepable beds such as
/// `sc_sty_marineship` / `sc_e_0432:休息できる`) are scripted `Entity` (`object_type` 5) or `Event`
/// (`object_type` 2) objects with `action_id=2` (`RunScript`) and `script_id>0`.
///
/// 11-25 live map 39 (4,9) `ベッド頭(左)`: decompiled `MapConstants.ObjectType` shows 10 is
/// `AnimEntity` (`Last.Map.PropertyDefaultAnimEntity` /
/// `Last.Entity.Field.FieldMapObjectAnimDefault`), and `Data/Master/action.csv` /
/// `Last.Map.EventActionDefine.NoneActionId` shows `action_id=0` performs no action. All 24
/// `ベッド頭` sprites across FF5 have `object_type=10`, `action_id=0`, `script_id=0`,
/// `collision=false`, `front=true` — decorative foreground overlays for sleep cutscenes, never
/// interactable beds. `object_type=0` (`PointIn`) arrival markers named `休憩所` are not restore
/// points either.
fn is_restore_point_object(object: &Value, kind: Option<i64>, name: &str) -> bool {
    if !has_restore_point_name(name) || name.contains("制御用") {
        return false;
    }
    if matches!(kind, Some(0 | 1)) {
        return false;
    }
    let action_id = property_value(object, "action_id").and_then(csv_integer_value);
    let script_id = property_value(object, "script_id").and_then(csv_integer_value);
    if action_id == Some(0) || script_id == Some(0) {
        return false;
    }
    if kind == Some(10) && script_id.is_none_or(|id| id <= 0) {
        return false;
    }
    true
}

fn is_save_point_name(name: &str) -> bool {
    name.contains("セーブポイント") || name.contains("SavePoint")
}

fn build_exit(
    object: &Value,
    cell: CellTuple,
    name: &str,
    to_map: i64,
    to_point: Option<i64>,
    kind: MapExitKind,
    vehicles: &ExitVehicleContext<'_>,
) -> MapExit {
    let transport = transport_fields_for_object(object, vehicles.transportation_kinds);
    let vehicle_after_exit = vehicle_after_exit_for_object(object, vehicles);
    MapExit {
        cell,
        name: name.to_owned(),
        to_map,
        to_point,
        kind,
        layer: None,
        condition: None,
        allowed_transport: transport.allowed_transport,
        requires_vehicle: transport.requires_vehicle,
        vehicle_after_exit,
        vehicle_source: vehicle_after_exit.map(|_| VehicleSource::Script),
    }
}

/// Parses `entity_default.json` into chests, exits, arrival points, NPCs, markers, move areas,
/// layer transitions, and unresolved objects.
///
/// `treasure_box.csv` is authoritative; `pick_up`/`interactive_icon_type` are fallbacks when that
/// table is absent.
pub fn parse_entity(
    value: &Value,
    treasure_types: Option<&IndexMap<i64, i64>>,
    vehicles: Option<&ExitVehicleContext<'_>>,
) -> EntityParse {
    let default_vehicles = ExitVehicleContext::default();
    let vehicles = vehicles.unwrap_or(&default_vehicles);
    let (objects, unresolved) = entity_objects(value);
    let mut chests = Vec::new();
    let mut exits = Vec::new();
    let mut npcs = Vec::new();
    let mut save_points = Vec::new();
    let mut restore_points = Vec::new();
    let mut move_areas = Vec::new();
    let mut to_layers = Vec::new();
    let points = parse_entity_points(value);

    for object in objects {
        let kind = object_type(object);
        let cell = object_cell(object);
        let name = object_name(object);
        if kind == Some(7)
            && let Some(cell) = cell
        {
            if let Some(content_id) =
                property_value(object, "content_id").and_then(csv_integer_value)
            {
                let icon =
                    property_value(object, "interactive_icon_type").and_then(csv_integer_value);
                let flag_id = property_value(object, "flag_id").and_then(csv_integer_value);
                let treasure_type =
                    flag_id.and_then(|id| treasure_types.and_then(|table| table.get(&id).copied()));
                let hidden = match treasure_type {
                    Some(tt) => tt == 2,
                    None => {
                        property_value(object, "pick_up") == Some(&Value::Bool(true))
                            || icon == Some(6)
                    }
                };
                chests.push(GameMapChest {
                    cell,
                    name: name.to_owned(),
                    content_id,
                    content_num: property_value(object, "content_num").and_then(csv_integer_value),
                    flag_id,
                    hidden,
                    accept_action_direction: read_action_direction(object),
                });
            }
        } else if kind == Some(3)
            && let Some(cell) = cell
        {
            if let Some(to_map) = property_value(object, "map_id")
                .and_then(csv_integer_value)
                .filter(|&id| id > 0)
            {
                let to_point = property_value(object, "point_id").and_then(csv_integer_value);
                exits.push(build_exit(
                    object,
                    cell,
                    name,
                    to_map,
                    to_point,
                    MapExitKind::Goto,
                    vehicles,
                ));
            }
        } else if kind == Some(2)
            && let Some(cell) = cell
            && is_world_map_name(name)
        {
            exits.push(build_exit(
                object,
                cell,
                name,
                WORLD_MAP_ID,
                None,
                MapExitKind::World,
                vehicles,
            ));
        } else if kind == Some(4)
            && let Some(cell) = cell
        {
            to_layers.push(ToLayer {
                cell,
                layer: property_value(object, "layer").and_then(csv_integer_value),
            });
        } else if matches!(kind, Some(6 | 17)) {
            if let Some(npc) = npc_object(object, "entity_default.json") {
                npcs.push(npc);
            }
        } else if kind != Some(0)
            && let Some(cell) = cell
            && is_save_point_name(name)
        {
            // 12-14 live: Wind Shrine 2F (map 203) has type-0 `セーブポイント_1/_2` objects. They
            // are the arrival points next to the same-named GotoMap into the sanctuary (map 204,
            // the real type-9 `SavePoint`), so the save menu stayed grey there. Eight such decoys
            // exist in FF5.
            save_points.push(Marker {
                cell,
                name: name.to_owned(),
                object_type: kind,
                accept_action_direction: read_action_direction(object),
            });
        } else if let Some(cell) = cell
            && is_restore_point_object(object, kind, name)
        {
            restore_points.push(Marker {
                cell,
                name: name.to_owned(),
                object_type: kind,
                accept_action_direction: read_action_direction(object),
            });
        } else if kind == Some(13)
            && let (Some(rect), Some(cell)) = (object_rect(object), cell)
        {
            move_areas.push(MoveArea {
                cell,
                rect,
                name: name.to_owned(),
            });
        }
    }

    EntityParse {
        chests,
        exits,
        points,
        to_layers,
        npcs,
        save_points: dedupe_markers(&save_points),
        restore_points: dedupe_markers(&restore_points),
        move_areas,
        unresolved,
    }
}

/// A scripted world event whose script runs `ChangeMap` is an entrance that `GotoMap` objects do
/// not expose. 11-11: omitting one such entrance made route analysis scan the whole world map.
pub fn parse_event_exits(
    entities: &Value,
    script_names: &IndexMap<i64, String>,
    scripts: &[InlineScript],
    transportation_kinds: Option<&IndexMap<i64, TransportKind>>,
) -> Vec<MapExit> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for object in entity_objects(entities).0 {
        if object_type(object) != Some(2) {
            continue;
        }
        let script_id = property_value(object, "script_id").and_then(csv_integer_value);
        let cell = object_cell(object);
        let (Some(script_id), Some(cell)) = (script_id, cell) else {
            continue;
        };
        let Some(script_name) = script_names.get(&script_id) else {
            continue;
        };
        let Some(script) = scripts.iter().find(|entry| entry.name == *script_name) else {
            continue;
        };
        let Some(script_obj) = script.value.as_object() else {
            continue;
        };
        let name = object_name(object);
        let after_exit = vehicle_from_script(&script.value, transportation_kinds);
        let Some(mnemonics) = script_obj.get("Mnemonics") else {
            continue;
        };
        for mnemonic in records(mnemonics) {
            if mnemonic.get("mnemonic").and_then(text) != Some("ChangeMap") {
                continue;
            }
            let Some(operands) = mnemonic.get("operands").and_then(Value::as_object) else {
                continue;
            };
            let values = operands.get("iValues").map_or(&[] as &[Value], list);
            let Some(to_map) = values.first().and_then(csv_integer_value) else {
                continue;
            };
            if to_map <= 0 || to_map == WORLD_MAP_ID {
                continue;
            }
            let to_point = values
                .get(1)
                .and_then(csv_integer_value)
                .filter(|&point| point > 0);
            if !seen.insert((cell[0], cell[1], to_map, to_point)) {
                continue;
            }
            let transport = transport_fields_for_object(object, transportation_kinds);
            found.push(MapExit {
                cell,
                name: name.to_owned(),
                to_map,
                to_point,
                kind: MapExitKind::Event,
                layer: None,
                condition: None,
                allowed_transport: transport.allowed_transport,
                requires_vehicle: transport.requires_vehicle,
                vehicle_after_exit: after_exit,
                vehicle_source: after_exit.map(|_| VehicleSource::Script),
            });
        }
    }
    found
}

fn decode_base64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

/// Decodes a Base64 string matching Node's `Buffer.from(str, "base64")` leniency (accepts URL-safe
/// `-`/`_`, ignores non-Base64 characters, stops on `=`, and decodes partial trailing groups).
fn decode_base64(input: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut quad = [0_u8; 4];
    let mut count = 0_usize;
    for byte in input.bytes() {
        if byte == b'=' {
            break;
        }
        let Some(val) = decode_base64_value(byte) else {
            continue;
        };
        quad[count] = val;
        count += 1;
        if count == 4 {
            out.push((quad[0] << 2) | (quad[1] >> 4));
            out.push((quad[1] << 4) | (quad[2] >> 2));
            out.push((quad[2] << 6) | quad[3]);
            count = 0;
        }
    }
    if count == 2 {
        out.push((quad[0] << 2) | (quad[1] >> 4));
    } else if count == 3 {
        out.push((quad[0] << 2) | (quad[1] >> 4));
        out.push((quad[1] << 4) | (quad[2] >> 2));
    }
    out
}

/// Decodes one map's package entity entries; one bad inline entry does not drop the others.
pub fn parse_package_entity_layers(value: &Value, map_name: &str) -> Vec<InlineEventLayer> {
    let Some(root) = value.as_object() else {
        return Vec::new();
    };
    let Some(raw_maps) = root.get("map").and_then(Value::as_array) else {
        return Vec::new();
    };
    let maps: Vec<&Json> = raw_maps.iter().filter_map(Value::as_object).collect();
    let Some(map) = maps
        .iter()
        .copied()
        .find(|entry| entry.get("name").and_then(text) == Some(map_name))
        .or_else(|| maps.first().copied())
    else {
        return Vec::new();
    };
    let Some(raw_entities) = map.get("entity") else {
        return Vec::new();
    };
    let mut layers = Vec::new();
    for entity in records(raw_entities) {
        let name = entity.get("name").and_then(text).unwrap_or("");
        let inline = entity.get("inline").and_then(text).unwrap_or("");
        if name.is_empty() || inline.is_empty() {
            continue;
        }
        let bytes = decode_base64(inline);
        let decoded = String::from_utf8_lossy(&bytes);
        if let Ok(parsed) = serde_json::from_str::<Value>(&decoded) {
            layers.push(InlineEventLayer {
                name: name.to_owned(),
                value: parsed,
            });
        }
    }
    layers
}

struct FlowInstruction<'a> {
    mnemonic: &'a str,
    values: Vec<i64>,
    flag: Option<&'a str>,
    op: Option<&'a str>,
}

fn flow_instructions(value: &Value) -> Option<Vec<FlowInstruction<'_>>> {
    let root = value.as_object()?;
    let mnemonics = root.get("Mnemonics").filter(|entry| entry.is_array())?;
    let mut out = Vec::new();
    for entry in records(mnemonics) {
        let operands = entry.get("operands").and_then(Value::as_object);
        let s_values = operands
            .and_then(|ops| ops.get("sValues"))
            .map_or(&[] as &[Value], list);
        let i_values = operands
            .and_then(|ops| ops.get("iValues"))
            .map_or(&[] as &[Value], list)
            .iter()
            .map(|item| csv_integer_value(item).unwrap_or(0))
            .collect();
        let flag = s_values.first().and_then(text).filter(|s| !s.is_empty());
        let op = s_values.get(1).and_then(text).filter(|s| !s.is_empty());
        out.push(FlowInstruction {
            mnemonic: entry.get("mnemonic").and_then(text).unwrap_or(""),
            values: i_values,
            flag,
            op,
        });
    }
    Some(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PredecessorKind {
    Branch,
    Jump,
    Fall,
}

fn collect_predecessors(
    code: &[FlowInstruction<'_>],
    current: usize,
) -> Vec<(usize, PredecessorKind)> {
    let mut predecessors = Vec::new();
    if let Some(previous) = current.checked_sub(1)
        && let Some(before) = code.get(previous)
        && !matches!(before.mnemonic, "Exit" | "Return" | "Jump" | "ChangeScript")
    {
        predecessors.push((previous, PredecessorKind::Fall));
    }
    let current_i64 = i64::try_from(current).ok();
    for (index, candidate) in code.iter().enumerate() {
        if candidate.mnemonic == "Branch" && candidate.values.get(2).copied() == current_i64 {
            predecessors.push((index, PredecessorKind::Branch));
        } else if candidate.mnemonic == "Jump" && candidate.values.first().copied() == current_i64 {
            predecessors.push((index, PredecessorKind::Jump));
        }
    }
    predecessors
}

fn branch_condition(
    before: &FlowInstruction<'_>,
    predecessor_index: usize,
    predecessor_kind: PredecessorKind,
    current: usize,
) -> Result<Option<EntityCondition>, ()> {
    match predecessor_kind {
        PredecessorKind::Branch => {
            let (Some("＝"), Some(flag)) = (before.op, before.flag) else {
                return Err(());
            };
            let (Some(&flag_index), Some(&flag_value)) =
                (before.values.first(), before.values.get(1))
            else {
                return Err(());
            };
            if i64::try_from(current).ok() == before.values.get(2).copied() {
                Ok(Some(EntityCondition {
                    flag: flag.to_owned(),
                    index: flag_index,
                    value: flag_value,
                }))
            } else if current == predecessor_index + 1 {
                if flag_value != 0 && flag_value != 1 {
                    return Err(());
                }
                Ok(Some(EntityCondition {
                    flag: flag.to_owned(),
                    index: flag_index,
                    value: if flag_value == 1 { 0 } else { 1 },
                }))
            } else {
                Err(())
            }
        }
        PredecessorKind::Fall if before.mnemonic == "Branch" => {
            let (Some("＝"), Some(flag)) = (before.op, before.flag) else {
                return Err(());
            };
            let (Some(&flag_index), Some(&flag_value)) =
                (before.values.first(), before.values.get(1))
            else {
                return Err(());
            };
            if flag_value != 0 && flag_value != 1 {
                return Err(());
            }
            Ok(Some(EntityCondition {
                flag: flag.to_owned(),
                index: flag_index,
                value: if flag_value == 1 { 0 } else { 1 },
            }))
        }
        PredecessorKind::Fall | PredecessorKind::Jump => Ok(None),
    }
}

/// Reads one `SetEntities` layer's opening flow. A `Branch [flag, value, target]` with `＝` jumps
/// when equal, so the straight-line path wants `value` on a taken branch and its boolean opposite
/// on fallthrough. Mirrors `layerCondition` in `src/data/export/entities.ts` verbatim (including
/// stopping and returning the reversed prefix on a merge with multiple predecessors).
pub fn layer_condition(value: &Value, layer_name: &str) -> EntityConditions {
    let code = flow_instructions(value)?;
    if layer_name.is_empty() {
        return None;
    }
    let sets: Vec<usize> = code
        .iter()
        .enumerate()
        .filter_map(|(index, instruction)| {
            (instruction.mnemonic == "SetEntities" && instruction.flag == Some(layer_name))
                .then_some(index)
        })
        .collect();
    if sets.len() != 1 {
        return None;
    }
    let mut current = *sets.first()?;
    let mut conditions = Vec::new();
    let mut seen = HashSet::new();
    for _ in 0..500 {
        if !seen.insert(current) {
            return None;
        }
        let Some(instruction) = code.get(current) else {
            conditions.reverse();
            return Some(conditions);
        };
        if matches!(
            instruction.mnemonic,
            "Call" | "Exit" | "Return" | "ChangeScript"
        ) {
            conditions.reverse();
            return Some(conditions);
        }
        let predecessors = collect_predecessors(&code, current);
        if predecessors.is_empty() || predecessors.len() > 1 {
            conditions.reverse();
            return Some(conditions);
        }
        let (pred_index, pred_kind) = *predecessors.first()?;
        let before = code.get(pred_index)?;
        match branch_condition(before, pred_index, pred_kind, current) {
            Ok(Some(condition)) => conditions.push(condition),
            Ok(None) => {}
            Err(()) => return None,
        }
        current = pred_index;
    }
    None
}

/// The object's own collision flag; absent/non-boolean is `None` (serialized as `null`).
fn object_solid(object: &Value) -> Option<bool> {
    property_value(object, "collision").and_then(Value::as_bool)
}

fn starts_with_encount(mnemonic: &str) -> bool {
    mnemonic.len() >= 7 && mnemonic.as_bytes()[..7].eq_ignore_ascii_case(b"Encount")
}

fn encounter_group_of(value: &Value) -> Option<i64> {
    let root = value.as_object()?;
    let mnemonics = root.get("Mnemonics")?;
    for entry in records(mnemonics) {
        let mnemonic = entry.get("mnemonic").and_then(text).unwrap_or("");
        if !starts_with_encount(mnemonic) {
            continue;
        }
        let group = entry
            .get("operands")
            .and_then(Value::as_object)
            .and_then(|operands| operands.get("iValues"))
            .map_or(&[] as &[Value], list)
            .iter()
            .map(|item| csv_integer_value(item).unwrap_or(0))
            .find(|&item| item > 0);
        if group.is_some() {
            return group;
        }
    }
    None
}

/// Script/encounter/transport lookup context for event trigger parsing.
#[derive(Debug, Clone, Copy, Default)]
pub struct EventScripts<'a> {
    pub scripts: Option<&'a [NamedJsonFile]>,
    pub script_names: Option<&'a IndexMap<i64, String>>,
    pub monster_parties: Option<&'a IndexMap<i64, Vec<i64>>>,
    pub transportation_kinds: Option<&'a IndexMap<i64, TransportKind>>,
}

fn encounter_for(
    script_id: Option<i64>,
    scripts: Option<&EventScripts<'_>>,
) -> (Option<i64>, Option<Vec<i64>>) {
    let (Some(script_id), Some(scripts)) = (script_id, scripts) else {
        return (None, None);
    };
    let Some(name) = scripts.script_names.and_then(|names| names.get(&script_id)) else {
        return (None, None);
    };
    let Some(script) = scripts.scripts.and_then(|list| {
        list.iter()
            .find(|entry| entry.file == *name || entry.file.strip_suffix(".json") == Some(name))
    }) else {
        return (None, None);
    };
    let Some(group_id) = encounter_group_of(&script.value) else {
        return (None, None);
    };
    let monster_ids = scripts
        .monster_parties
        .and_then(|parties| parties.get(&group_id))
        .cloned();
    (Some(group_id), monster_ids)
}

/// Parses one Tiled event layer file into [`EventTrigger`] records.
pub fn parse_event_file(
    file: &str,
    value: &Value,
    scripts: Option<&EventScripts<'_>>,
    layer_name: Option<&str>,
    condition: Option<&[EntityCondition]>,
    inline: bool,
) -> Vec<EventTrigger> {
    let mut triggers = Vec::new();
    let transportation_kinds = scripts.and_then(|ctx| ctx.transportation_kinds);
    for layer in tile_layers(value) {
        for object in layer_object_values(layer) {
            let name = object_name(object);
            let kind = object_type(object);
            let script_id = property_value(object, "script_id").and_then(csv_integer_value);
            let named = name.starts_with("sc_") || name.starts_with("ev_e_");
            let boss = kind == Some(10);
            // A solid type 5 with a script can be a door or switch, not merely decoration.
            let scripted_solid = kind == Some(5) && script_id.is_some_and(|id| id > 0);
            let scripted_event = kind == Some(2) && script_id.is_some_and(|id| id > 0);
            if !named && !boss && !scripted_solid && !scripted_event {
                continue;
            }
            if name.is_empty() && !boss {
                continue;
            }
            let (encounter_group_id, monster_ids) = encounter_for(script_id, scripts);
            let transport = transport_fields_for_object(object, transportation_kinds);
            triggers.push(EventTrigger {
                file: file.to_owned(),
                name: name.to_owned(),
                cell: object_cell(object),
                rect: object_rect(object),
                script_id,
                object_type: kind,
                entity_id: property_value(object, "entity_id").and_then(csv_integer_value),
                solid: Some(object_solid(object)),
                encounter_group_id,
                monster_ids,
                layer: layer_name.map(str::to_owned),
                condition: condition.map(<[EntityCondition]>::to_vec),
                inline,
                allowed_transport: transport.allowed_transport,
                requires_vehicle: transport.requires_vehicle,
                accept_action_direction: read_action_direction(object),
            });
        }
    }
    triggers
}

/// Scripted type 2 and 5 objects can live directly in `entity_default` without an `ev_e` file.
pub fn parse_entity_events(
    entity: &Value,
    scripts: Option<&EventScripts<'_>>,
    layer_name: Option<&str>,
) -> Vec<EventTrigger> {
    let layer = layer_name.unwrap_or("entity_default");
    let transportation_kinds = scripts.and_then(|ctx| ctx.transportation_kinds);
    let mut triggers = Vec::new();
    for object in entity_objects(entity).0 {
        let kind = object_type(object);
        if !matches!(kind, Some(2 | 5)) {
            continue;
        }
        let Some(script_id) = property_value(object, "script_id")
            .and_then(csv_integer_value)
            .filter(|&id| id > 0)
        else {
            continue;
        };
        let name = object_name(object);
        if name.is_empty() {
            continue;
        }
        let (encounter_group_id, monster_ids) = encounter_for(Some(script_id), scripts);
        let transport = transport_fields_for_object(object, transportation_kinds);
        triggers.push(EventTrigger {
            file: "entity_default.json".to_owned(),
            name: name.to_owned(),
            cell: object_cell(object),
            rect: object_rect(object),
            script_id: Some(script_id),
            object_type: kind,
            entity_id: property_value(object, "entity_id").and_then(csv_integer_value),
            solid: Some(object_solid(object)),
            encounter_group_id,
            monster_ids,
            layer: Some(layer.to_owned()),
            condition: None,
            inline: false,
            allowed_transport: transport.allowed_transport,
            requires_vehicle: transport.requires_vehicle,
            accept_action_direction: read_action_direction(object),
        });
    }
    triggers
}

/// A same `entity_id` and name in `entity_default` supplies the authoritative event cell.
pub fn align_event_trigger_cells(events: &[EventTrigger], entity: &Value) -> Vec<EventTrigger> {
    let mut by_id: HashMap<i64, Vec<&Value>> = HashMap::new();
    for object in entity_objects(entity).0 {
        if let Some(id) = property_value(object, "entity_id").and_then(csv_integer_value) {
            by_id.entry(id).or_default().push(object);
        }
    }
    events
        .iter()
        .map(|event| {
            let Some(entity_id) = event.entity_id else {
                return event.clone();
            };
            let Some(candidates) = by_id.get(&entity_id) else {
                return event.clone();
            };
            let Some(&matched) = candidates
                .iter()
                .find(|object| object_name(object) == event.name)
            else {
                return event.clone();
            };
            let Some(cell) = object_cell(matched) else {
                return event.clone();
            };
            let mut aligned = event.clone();
            aligned.cell = Some(cell);
            aligned.rect = object_rect(matched);
            aligned
        })
        .collect()
}

/// Parses NPC and shop clerk objects from an event layer file.
pub fn parse_event_npcs(file: &str, value: &Value) -> Vec<Npc> {
    let mut npcs = Vec::new();
    for layer in tile_layers(value) {
        for object in layer_object_values(layer) {
            if let Some(npc) = npc_object(object, file) {
                npcs.push(npc);
            }
        }
    }
    npcs
}

fn instruction_i_values(entry: &Json) -> Vec<i64> {
    entry
        .get("operands")
        .and_then(Value::as_object)
        .and_then(|operands| operands.get("iValues"))
        .map_or(&[] as &[Value], list)
        .iter()
        .map(|item| csv_integer_value(item).unwrap_or(0))
        .collect()
}

fn puppet_set_positions(value: &Value) -> HashMap<i64, Vec<CellTuple>> {
    let mut found: HashMap<i64, Vec<CellTuple>> = HashMap::new();
    let Some(root) = value.as_object() else {
        return found;
    };
    let Some(raw_mnemonics) = root.get("Mnemonics") else {
        return found;
    };
    let instructions = records(raw_mnemonics);
    let len = instructions.len();
    for instruction in &instructions {
        if instruction.get("mnemonic").and_then(text) != Some("SetPuppet") {
            continue;
        }
        let values = instruction_i_values(instruction);
        let (Some(&entity_id), Some(&entry)) = (values.get(1), values.get(2)) else {
            continue;
        };
        if entity_id <= 0 {
            continue;
        }
        let start = if entry < 0 {
            (len as i128 + i128::from(entry)).clamp(0, len as i128) as usize
        } else {
            usize::try_from(entry).unwrap_or(len).min(len)
        };
        let end = instructions
            .iter()
            .enumerate()
            .find_map(|(candidate_index, candidate)| {
                let label = candidate.get("label").and_then(text).unwrap_or("");
                ((candidate_index as i128) > i128::from(entry) && !label.is_empty())
                    .then_some(candidate_index)
            })
            .unwrap_or(len);
        let slice = if start < end {
            &instructions[start..end]
        } else {
            &[]
        };
        for movement in slice {
            if movement.get("mnemonic").and_then(text) != Some("SetPos") {
                continue;
            }
            let operands = instruction_i_values(movement);
            if operands.get(3).copied() != Some(0) {
                continue;
            }
            let (Some(&x), Some(&y)) = (operands.first(), operands.get(1)) else {
                continue;
            };
            let cells = found.entry(entity_id).or_default();
            if !cells.contains(&[x, y]) {
                cells.push([x, y]);
            }
        }
    }
    found
}

/// An off-screen NPC is interactable only after its script moves it on-map. If its own script has
/// exactly one direct `SetPos` bound to that entity, expose that as the plan cell and retain the
/// Tiled spawn cell for the simulator. Multiple/unknown positions stay unresolved, never guessed.
pub fn npc_interaction_cells(
    npcs: &[Npc],
    scripts: &[NamedJsonFile],
    script_names: Option<&IndexMap<i64, String>>,
    bounds: Option<MapBounds>,
) -> Vec<Npc> {
    let (Some(script_names), Some(bounds)) = (script_names, bounds) else {
        return npcs.to_vec();
    };
    let by_name = script_by_name(scripts);
    npcs.iter()
        .map(|npc| {
            let (Some(script_id), Some(entity_id)) = (npc.script_id, npc.entity_id) else {
                return npc.clone();
            };
            if cell_inside(npc.cell, Some(bounds)) {
                return npc.clone();
            }
            let Some(script_value) = script_names
                .get(&script_id)
                .and_then(|name| by_name.get(name.as_str()).copied())
            else {
                return npc.clone();
            };
            let positions = puppet_set_positions(script_value);
            let on_map: Vec<CellTuple> = positions
                .get(&entity_id)
                .into_iter()
                .flatten()
                .copied()
                .filter(|&cell| cell_inside(cell, Some(bounds)))
                .collect();
            if on_map.len() == 1 {
                let mut updated = npc.clone();
                updated.spawn_cell = Some(npc.cell);
                updated.cell = on_map[0];
                updated
            } else {
                npc.clone()
            }
        })
        .collect()
}

const ITEM_GRANT_VERBS: [&str; 7] = ["get", "add", "give", "receive", "obtain", "pick", "take"];
const ITEM_GRANT_NOUNS: [&str; 4] = ["item", "treasure", "content", "present"];
const ITEM_GRANT_EXCLUDES: [&str; 17] = [
    "check",
    "has",
    "have",
    "count",
    "num",
    "exist",
    "select",
    "use",
    "sell",
    "buy",
    "menu",
    "window",
    "kind",
    "name",
    "info",
    "condition",
    "flag",
];

fn fold_js_iu(input: &str) -> String {
    input
        .chars()
        .map(|ch| match ch {
            // Simple Unicode case folds into ASCII letters under ECMAScript `/iu`.
            '\u{017F}' => 's',
            '\u{212A}' => 'k',
            _ => ch.to_ascii_lowercase(),
        })
        .collect()
}

fn line_matches_pair_order(line: &str, first_set: &[&str], second_set: &[&str]) -> bool {
    let min_first_end = first_set
        .iter()
        .filter_map(|token| line.find(token).map(|pos| pos + token.len()))
        .min();
    let max_second_start = second_set
        .iter()
        .filter_map(|token| line.rfind(token))
        .max();
    matches!(
        (min_first_end, max_second_start),
        (Some(end), Some(start)) if end <= start
    )
}

/// Returns `true` when `name` matches an item-grant mnemonic pattern and no excluded predicate,
/// count, or UI keyword.
pub fn is_item_grant_mnemonic(name: &str) -> bool {
    let folded = fold_js_iu(name);
    let matches_grant = folded
        .split(['\n', '\r', '\u{2028}', '\u{2029}'])
        .any(|line| {
            line_matches_pair_order(line, &ITEM_GRANT_VERBS, &ITEM_GRANT_NOUNS)
                || line_matches_pair_order(line, &ITEM_GRANT_NOUNS, &ITEM_GRANT_VERBS)
        });
    if !matches_grant {
        return false;
    }
    !ITEM_GRANT_EXCLUDES
        .iter()
        .any(|excluded| folded.contains(excluded))
}

/// One distinct `(content_id, content_num)` item reward extracted from a script.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptItemGrant {
    pub content_id: i64,
    pub content_num: Option<i64>,
}

/// The first positive operand is the content id and the next positive operand is its count.
pub fn script_item_grants(value: &Value) -> Vec<ScriptItemGrant> {
    let mut grants = Vec::new();
    let Some(root) = value.as_object() else {
        return grants;
    };
    let Some(mnemonics) = root.get("Mnemonics") else {
        return grants;
    };
    let mut seen = HashSet::new();
    for entry in records(mnemonics) {
        let mnemonic = entry.get("mnemonic").and_then(text).unwrap_or("");
        if !is_item_grant_mnemonic(mnemonic) {
            continue;
        }
        let values = instruction_i_values(entry);
        let Some(id_index) = values.iter().position(|&item| item > 0) else {
            continue;
        };
        let content_id = values[id_index];
        if content_id <= 0 {
            continue;
        }
        let content_num = values.get(id_index + 1).copied().filter(|&count| count > 0);
        if !seen.insert((content_id, content_num)) {
            continue;
        }
        grants.push(ScriptItemGrant {
            content_id,
            content_num,
        });
    }
    grants
}

fn script_by_name(scripts: &[NamedJsonFile]) -> HashMap<&str, &Value> {
    let mut by_name = HashMap::new();
    for script in scripts {
        by_name.insert(script.file.as_str(), &script.value);
        if let Some(stem) = script.file.strip_suffix(".json") {
            by_name.insert(stem, &script.value);
        }
    }
    by_name
}

fn merge_hidden_items(items: &[GameHiddenItem]) -> Vec<GameHiddenItem> {
    let mut seen = HashSet::new();
    items
        .iter()
        .filter(|item| {
            seen.insert((
                item.cell[0],
                item.cell[1],
                item.content_id,
                item.script.as_deref().unwrap_or(""),
            ))
        })
        .cloned()
        .collect()
}

/// Result of parsing script-granted or combined hidden items, including off-map skipped counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptHiddenParse {
    pub items: Vec<GameHiddenItem>,
    pub skipped: i64,
}

/// Alias matching `HiddenItemsParse = ScriptHiddenParse` in `src/data/export/entities.ts`.
pub type HiddenItemsParse = ScriptHiddenParse;

/// Extra event trigger cell associated with a script id for resolving off-map script rewards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HiddenItemTrigger {
    pub script_id: i64,
    pub cell: Option<CellTuple>,
}

fn cell_inside(cell: CellTuple, bounds: Option<MapBounds>) -> bool {
    match bounds {
        None => true,
        Some(bounds) => {
            cell[0] >= 0 && cell[1] >= 0 && cell[0] < bounds.width && cell[1] < bounds.height
        }
    }
}

fn script_trigger_cells<'a>(
    entity: &Value,
    script_names: Option<&'a IndexMap<i64, String>>,
    extra: &[HiddenItemTrigger],
) -> HashMap<&'a str, Vec<CellTuple>> {
    let mut out: HashMap<&'a str, Vec<CellTuple>> = HashMap::new();
    let Some(script_names) = script_names else {
        return out;
    };
    let mut add = |script_id: Option<i64>, cell: Option<CellTuple>| {
        let (Some(script_id), Some(cell)) = (script_id, cell) else {
            return;
        };
        let Some(name) = script_names.get(&script_id) else {
            return;
        };
        let found = out.entry(name.as_str()).or_default();
        if !found.contains(&cell) {
            found.push(cell);
        }
    };
    for object in entity_objects(entity).0 {
        add(
            property_value(object, "script_id").and_then(csv_integer_value),
            object_cell(object),
        );
    }
    for trigger in extra {
        add(Some(trigger.script_id), trigger.cell);
    }
    out
}

struct ScriptGrantOccurrence<'a> {
    script: &'a str,
    content_id: i64,
    content_num: Option<i64>,
    cell: CellTuple,
}

/// Groups rewards by script and item. Keeps one in-map entity cell, else an in-map trigger, else
/// counts the item as skipped; this removes duplicate and off-map placeholders.
pub fn parse_script_hidden_items_detailed(
    entity: &Value,
    scripts: &[NamedJsonFile],
    script_names: Option<&IndexMap<i64, String>>,
    bounds: Option<MapBounds>,
    triggers: &[HiddenItemTrigger],
) -> ScriptHiddenParse {
    let Some(script_names) = script_names else {
        return ScriptHiddenParse {
            items: Vec::new(),
            skipped: 0,
        };
    };
    let by_name = script_by_name(scripts);
    let trigger_cells = script_trigger_cells(entity, Some(script_names), triggers);
    let mut groups: IndexMap<(&str, i64), Vec<ScriptGrantOccurrence<'_>>> = IndexMap::new();

    for object in entity_objects(entity).0 {
        if object_type(object) == Some(7) {
            continue;
        }
        let cell = object_cell(object);
        let script_id = property_value(object, "script_id").and_then(csv_integer_value);
        let (Some(cell), Some(script_id)) = (cell, script_id) else {
            continue;
        };
        let Some(script_name) = script_names.get(&script_id) else {
            continue;
        };
        let script_value = by_name.get(script_name.as_str()).copied().or_else(|| {
            let with_ext = format!("{script_name}.json");
            by_name.get(with_ext.as_str()).copied()
        });
        let Some(script_value) = script_value else {
            continue;
        };
        for grant in script_item_grants(script_value) {
            groups
                .entry((script_name.as_str(), grant.content_id))
                .or_default()
                .push(ScriptGrantOccurrence {
                    script: script_name.as_str(),
                    content_id: grant.content_id,
                    content_num: grant.content_num,
                    cell,
                });
        }
    }

    let mut items = Vec::new();
    let mut skipped: i64 = 0;
    for group in groups.values() {
        let Some(first) = group.first() else {
            continue;
        };
        let inside = group.iter().find(|entry| cell_inside(entry.cell, bounds));
        let mut cell = inside.map(|entry| entry.cell);
        let mut content_num = inside
            .and_then(|entry| entry.content_num)
            .or(first.content_num);
        if cell.is_none()
            && let Some(trigger_cell) = trigger_cells
                .get(first.script)
                .and_then(|cells| cells.iter().copied().find(|&c| cell_inside(c, bounds)))
        {
            cell = Some(trigger_cell);
            content_num = first.content_num;
        }
        let Some(cell) = cell else {
            skipped += 1;
            continue;
        };
        items.push(GameHiddenItem {
            cell,
            content_id: first.content_id,
            content_num,
            flag_id: None,
            script: Some(first.script.to_owned()),
            accept_action_direction: None,
        });
    }
    ScriptHiddenParse {
        items: merge_hidden_items(&items),
        skipped,
    }
}

/// Convenience wrapper over [`parse_script_hidden_items_detailed`] returning only the item list.
pub fn parse_script_hidden_items(
    entity: &Value,
    scripts: &[NamedJsonFile],
    script_names: Option<&IndexMap<i64, String>>,
) -> Vec<GameHiddenItem> {
    parse_script_hidden_items_detailed(entity, scripts, script_names, None, &[]).items
}

/// Combines hidden treasure chests with script-granted hidden items and sums off-map skips.
pub fn hidden_items_of(
    chests: &[GameMapChest],
    entity: &Value,
    scripts: &[NamedJsonFile],
    script_names: Option<&IndexMap<i64, String>>,
    bounds: Option<MapBounds>,
    triggers: &[HiddenItemTrigger],
) -> HiddenItemsParse {
    let mut skipped: i64 = 0;
    let mut combined = Vec::new();
    for chest in chests.iter().filter(|chest| chest.hidden) {
        if !cell_inside(chest.cell, bounds) {
            skipped += 1;
            continue;
        }
        combined.push(GameHiddenItem {
            cell: chest.cell,
            content_id: chest.content_id,
            content_num: chest.content_num,
            flag_id: chest.flag_id,
            script: None,
            accept_action_direction: chest.accept_action_direction,
        });
    }
    let script_items =
        parse_script_hidden_items_detailed(entity, scripts, script_names, bounds, triggers);
    combined.extend(script_items.items);
    HiddenItemsParse {
        items: merge_hidden_items(&combined),
        skipped: skipped + script_items.skipped,
    }
}

/// Parses chests from `entity` and combines hidden chests with script-granted hidden items.
pub fn parse_hidden_items_detailed(
    entity: &Value,
    scripts: &[NamedJsonFile],
    script_names: Option<&IndexMap<i64, String>>,
    treasure_types: Option<&IndexMap<i64, i64>>,
    bounds: Option<MapBounds>,
    triggers: &[HiddenItemTrigger],
) -> HiddenItemsParse {
    let chests = parse_entity(entity, treasure_types, None).chests;
    hidden_items_of(&chests, entity, scripts, script_names, bounds, triggers)
}

/// Convenience wrapper over [`parse_hidden_items_detailed`] returning only the item list.
pub fn parse_hidden_items(
    entity: &Value,
    scripts: &[NamedJsonFile],
    script_names: Option<&IndexMap<i64, String>>,
    treasure_types: Option<&IndexMap<i64, i64>>,
) -> Vec<GameHiddenItem> {
    parse_hidden_items_detailed(entity, scripts, script_names, treasure_types, None, &[]).items
}

/// Returns all Tiled object records across nested layers of an entity JSON document.
pub fn entity_object_list(value: &Value) -> Vec<&Value> {
    entity_objects(value).0
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use indexmap::IndexMap;
    use serde_json::{Value, json};

    use super::{
        EventScripts, HiddenItemTrigger, ScriptItemGrant, align_event_trigger_cells, dedupe_npcs,
        dedupe_points, entity_object_list, hidden_items_of, is_item_grant_mnemonic,
        layer_condition, npc_interaction_cells, parse_entity, parse_entity_events,
        parse_entity_points, parse_event_file, parse_event_npcs, parse_hidden_items,
        parse_package_entity_layers, parse_script_hidden_items_detailed, script_item_grants,
    };
    use crate::export::csv::{csv_integer, parse_csv_table};
    use crate::export::internal_types::MapBounds;
    use crate::export::types::{
        CellRect, EntityCondition, GameHiddenItem, GameMapPointEntry, MapExit, MapExitKind, Marker,
        NamedJsonFile, Npc, ToLayer,
    };

    fn fixture_path(relative: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("data")
            .join("deps")
            .join("ff1")
            .join("export")
            .join(relative)
    }

    fn fixture_json(relative: &str) -> Value {
        let body = fs::read_to_string(fixture_path(relative)).expect("fixture JSON exists");
        serde_json::from_str(&body).expect("fixture JSON parses")
    }

    fn fixture_text(relative: &str) -> String {
        fs::read_to_string(fixture_path(relative)).expect("fixture text exists")
    }

    fn tile_object(
        name: &str,
        cell: [i64; 2],
        object_type: i64,
        extra: &[(&str, Value)],
        entity_id: Option<i64>,
    ) -> Value {
        let mut properties = vec![json!({ "name": "object_type", "value": object_type })];
        for (prop_name, prop_value) in extra {
            properties.push(json!({ "name": prop_name, "value": prop_value }));
        }
        if let Some(id) = entity_id {
            properties.push(json!({ "name": "entity_id", "value": id }));
        }
        json!({
            "gid": 1,
            "x": cell[0] * 16,
            "y": (cell[1] + 1) * 16,
            "width": 16,
            "height": 16,
            "name": name,
            "properties": properties
        })
    }

    fn encode_base64(input: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
        for chunk in input.chunks(3) {
            let b0 = chunk[0];
            let b1 = chunk.get(1).copied().unwrap_or(0);
            let b2 = chunk.get(2).copied().unwrap_or(0);
            out.push(TABLE[(b0 >> 2) as usize] as char);
            out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
            if chunk.len() > 1 {
                out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(TABLE[(b2 & 0x3f) as usize] as char);
            } else {
                out.push('=');
            }
        }
        out
    }

    // Ported from test/data/export/hidden.test.ts
    #[test]
    fn item_grants_accept_rewards_but_reject_count_and_predicate_mnemonics() {
        assert!(is_item_grant_mnemonic("GetItem"));
        assert!(is_item_grant_mnemonic("AddTreasure"));
        assert!(!is_item_grant_mnemonic("GetItemCount"));
        assert!(!is_item_grant_mnemonic("HasItem"));
        // Overlapping verb/noun ("get" + "treasure" sharing 't') must not match `.*`.
        assert!(!is_item_grant_mnemonic("getreasure"));
        assert!(is_item_grant_mnemonic("ItemObtain"));
        assert_eq!(
            script_item_grants(&json!({
                "Mnemonics": [
                    { "mnemonic": "GetItem", "operands": { "iValues": [0, 90, 3] } },
                    { "mnemonic": "GetItem", "operands": { "iValues": [0, 90, 3] } }
                ]
            })),
            vec![ScriptItemGrant {
                content_id: 90,
                content_num: Some(3),
            }]
        );
    }

    // Ported from test/data/export/inline.test.ts
    #[test]
    fn unreadable_opening_flows_return_null_instead_of_guessed_conditions() {
        let map_script = json!({
            "Mnemonics": [
                { "mnemonic": "Branch", "operands": { "iValues": [8, 1, 2], "sValues": ["ScenarioFlagTest", "＝"] } },
                { "mnemonic": "Exit", "operands": {} },
                { "mnemonic": "SetEntities", "operands": { "sValues": ["ev_e_9200"] } }
            ]
        });
        assert_eq!(
            layer_condition(&map_script, "ev_e_9200"),
            Some(vec![EntityCondition {
                flag: "ScenarioFlagTest".to_owned(),
                index: 8,
                value: 1,
            }])
        );
        assert_eq!(
            layer_condition(
                &json!({
                    "Mnemonics": [
                        { "mnemonic": "SetEntities", "operands": { "sValues": ["ev_e_9200"] } },
                        { "mnemonic": "SetEntities", "operands": { "sValues": ["ev_e_9200"] } }
                    ]
                }),
                "ev_e_9200"
            ),
            None
        );
        assert_eq!(
            layer_condition(
                &json!({
                    "Mnemonics": [
                        {
                            "mnemonic": "Branch",
                            "operands": { "iValues": [8, 1, 0], "sValues": ["ScenarioFlagTest", "＝"] }
                        },
                        { "mnemonic": "SetEntities", "operands": { "sValues": ["ev_e_9200"] } }
                    ]
                }),
                "ev_e_9200"
            ),
            None
        );
        assert_eq!(layer_condition(&map_script, "ev_missing"), None);
    }

    // Ported from test/data/export/points.test.ts
    #[test]
    fn point_in_objects_export_their_object_id_cell_floor_and_direction() {
        let entity = json!({
            "layers": [
                {
                    "name": "GroundObject",
                    "type": "objectgroup",
                    "objects": [
                        tile_object("PointIn", [3, 4], 0, &[("object_id", json!(12)), ("direction", json!(4))], None),
                        tile_object("3:测试村", [5, 1], 0, &[("object_id", json!(7)), ("direction", json!(8))], None)
                    ]
                },
                {
                    "name": "UpperObject",
                    "type": "objectgroup",
                    "objects": [
                        tile_object("PointIn", [2, 0], 0, &[("object_id", json!(20)), ("direction", json!(2))], None)
                    ]
                }
            ]
        });
        let expected = vec![
            GameMapPointEntry {
                id: 12,
                cell: [3, 4],
                layer: Some(1),
                direction: Some(4),
            },
            GameMapPointEntry {
                id: 7,
                cell: [5, 1],
                layer: Some(1),
                direction: Some(8),
            },
            GameMapPointEntry {
                id: 20,
                cell: [2, 0],
                layer: Some(2),
                direction: Some(2),
            },
        ];
        assert_eq!(parse_entity_points(&entity), expected);
        assert_eq!(parse_entity(&entity, None, None).points, expected);
    }

    // Entity-only tests covering fixtures, hidden items, inline layers, NPCs, alignment, and action directions.
    #[test]
    fn entities_fixture_exposes_chests_exits_clerks_markers_move_areas_and_unresolved() {
        let entity = fixture_json("Res/Map/Map_70001/Map_70001/entity_default.json");
        let mut treasure_types = IndexMap::new();
        for row in parse_csv_table(&fixture_text("Data/Master/treasure_box.csv")) {
            if let (Some(flag), Some(tt)) = (
                csv_integer(row.get("flag").map(String::as_str)),
                csv_integer(row.get("treasure_type").map(String::as_str)),
            ) {
                treasure_types.insert(flag, tt);
            }
        }
        let parsed = parse_entity(&entity, Some(&treasure_types), None);
        let chest_summary: Vec<([i64; 2], i64, bool)> = parsed
            .chests
            .iter()
            .map(|chest| (chest.cell, chest.content_id, chest.hidden))
            .collect();
        assert_eq!(
            chest_summary,
            vec![([2, 2], 101, false), ([4, 2], 102, true)]
        );
        assert_eq!(
            parsed.exits[0],
            MapExit {
                cell: [5, 2],
                name: "测试门".to_owned(),
                to_map: 2,
                to_point: Some(7),
                kind: MapExitKind::Goto,
                layer: None,
                condition: None,
                allowed_transport: None,
                requires_vehicle: None,
                vehicle_after_exit: None,
                vehicle_source: None,
            }
        );
        assert_eq!(
            parsed.npcs[0],
            Npc {
                cell: [1, 2],
                spawn_cell: None,
                name: "测试店员".to_owned(),
                object_type: 17,
                file: "entity_default.json".to_owned(),
                entity_id: Some(31),
                message_key: None,
                script_id: None,
                shop_id: Some(9),
                accept_action_direction: None,
            }
        );
        assert_eq!(
            parsed
                .save_points
                .iter()
                .map(|point| point.cell)
                .collect::<Vec<_>>(),
            vec![[0, 1]]
        );
        assert_eq!(
            parsed
                .restore_points
                .iter()
                .map(|point| point.cell)
                .collect::<Vec<_>>(),
            vec![[1, 1]]
        );
        assert_eq!(
            parsed.move_areas[0].rect,
            CellRect {
                x1: 6,
                y1: 2,
                x2: 7,
                y2: 3,
            }
        );
        assert_eq!(
            parsed.to_layers,
            vec![ToLayer {
                cell: [6, 1],
                layer: Some(2),
            }]
        );
        assert_eq!(
            parsed
                .unresolved
                .iter()
                .map(|entry| entry.reason.as_str())
                .collect::<Vec<_>>(),
            vec!["缺少 object_type"]
        );
        assert_eq!(entity_object_list(&entity).len(), 11);
    }

    #[test]
    fn parse_entity_excludes_unscripted_type_10_bed_sprites_and_point_in_markers() {
        let entity = json!({
            "layers": [
                {
                    "name": "GroundObject",
                    "type": "objectgroup",
                    "objects": [
                        {
                            "gid": 1,
                            "x": 16,
                            "y": 32,
                            "width": 16,
                            "height": 16,
                            "name": "ベッド頭(左)",
                            "properties": [
                                { "name": "object_type", "value": 10 },
                                { "name": "action_id", "value": 0 },
                                { "name": "script_id", "value": 0 },
                                { "name": "collision", "value": false },
                                { "name": "accept_action_direction", "value": 15 }
                            ]
                        },
                        {
                            "gid": 2,
                            "x": 32,
                            "y": 32,
                            "width": 16,
                            "height": 16,
                            "name": "休憩所",
                            "properties": [
                                { "name": "object_type", "value": 0 },
                                { "name": "object_id", "value": 1 }
                            ]
                        },
                        {
                            "gid": 3,
                            "x": 48,
                            "y": 32,
                            "width": 16,
                            "height": 16,
                            "name": "少し眠る",
                            "properties": [
                                { "name": "object_type", "value": 5 },
                                { "name": "action_id", "value": 2 },
                                { "name": "script_id", "value": 718 },
                                { "name": "collision", "value": true },
                                { "name": "accept_action_direction", "value": 4 }
                            ]
                        },
                        {
                            "gid": 4,
                            "x": 64,
                            "y": 32,
                            "width": 16,
                            "height": 16,
                            "name": "sc_test:休息できる",
                            "properties": [
                                { "name": "object_type", "value": 2 },
                                { "name": "action_id", "value": 2 },
                                { "name": "script_id", "value": 901 }
                            ]
                        },
                        tile_object("セーブポイント_1", [5, 1], 0, &[("object_id", json!(2))], None)
                    ]
                }
            ]
        });
        let parsed = parse_entity(&entity, None, None);
        assert_eq!(
            parsed.restore_points,
            vec![
                Marker {
                    cell: [3, 1],
                    name: "少し眠る".to_owned(),
                    object_type: Some(5),
                    accept_action_direction: Some(Some(4)),
                },
                Marker {
                    cell: [4, 1],
                    name: "sc_test:休息できる".to_owned(),
                    object_type: Some(2),
                    accept_action_direction: None,
                },
            ]
        );
        assert!(parsed.save_points.is_empty());
    }

    #[test]
    fn chest_npc_and_event_exports_carry_accept_action_direction_and_solid_json() {
        let chest = tile_object(
            "测试宝箱",
            [2, 2],
            7,
            &[
                ("content_id", json!(10)),
                ("content_num", json!(1)),
                ("flag_id", json!(11)),
                ("accept_action_direction", json!(2)),
            ],
            Some(1),
        );
        let npc = tile_object(
            "测试 NPC",
            [3, 2],
            6,
            &[
                ("accept_action_direction", json!(15)),
                ("message_key", json!("MSG_TEST")),
            ],
            Some(2),
        );
        let parsed = parse_entity(
            &json!({ "layers": [{ "name": "GroundObject", "type": "objectgroup", "objects": [chest, npc] }] }),
            None,
            None,
        );
        assert_eq!(parsed.chests[0].accept_action_direction, Some(Some(2)));
        assert_eq!(parsed.npcs[0].accept_action_direction, Some(Some(15)));

        let absent = tile_object("sc_test:踩格", [1, 1], 2, &[("script_id", json!(40))], None);
        let unknown = tile_object(
            "sc_test:未知方向",
            [2, 1],
            5,
            &[
                ("script_id", json!(41)),
                ("accept_action_direction", json!(16)),
                ("collision", json!(true)),
            ],
            Some(9),
        );
        let events = parse_event_file(
            "ev_e_test.json",
            &json!({ "layers": [{ "name": "GroundObject", "type": "objectgroup", "objects": [absent, unknown] }] }),
            None,
            None,
            None,
            false,
        );
        let stepped = events
            .iter()
            .find(|event| event.object_type == Some(2))
            .expect("stepped event");
        let solid_unknown = events
            .iter()
            .find(|event| event.object_type == Some(5))
            .expect("solid event");
        assert_eq!(stepped.accept_action_direction, None);
        assert_eq!(stepped.solid, Some(None));
        assert_eq!(solid_unknown.accept_action_direction, Some(None));
        assert_eq!(solid_unknown.solid, Some(Some(true)));

        // Verify JSON matches TS: `"solid": null` present, absent `acceptActionDirection` omitted,
        // unknown `acceptActionDirection` emitted as `null`.
        let stepped_json = serde_json::to_value(stepped).expect("serialize stepped");
        assert_eq!(stepped_json.get("solid"), Some(&Value::Null));
        assert_eq!(stepped_json.get("acceptActionDirection"), None);
        let unknown_json = serde_json::to_value(solid_unknown).expect("serialize unknown");
        assert_eq!(unknown_json.get("solid"), Some(&json!(true)));
        assert_eq!(
            unknown_json.get("acceptActionDirection"),
            Some(&Value::Null)
        );
    }

    #[test]
    fn package_entity_layers_decode_base64_and_skip_bad_entries() {
        let package = fixture_json("Res/Map/Map_70001/package.json");
        let decoded = parse_package_entity_layers(&package, "Map_70001");
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].name, "ev_e_9101");

        let layer = json!({
            "layers": [{
                "name": "GroundObject",
                "objects": [
                    tile_object("PointIn", [1, 1], 0, &[("object_id", json!(1)), ("direction", json!(4))], None),
                    tile_object("PointIn", [1, 1], 0, &[("object_id", json!(1)), ("direction", json!(4))], None),
                    tile_object("PointIn", [8, 2], 0, &[("object_id", json!(9)), ("direction", json!(1))], None)
                ]
            }]
        });
        let encoded = encode_base64(serde_json::to_string(&layer).expect("serialize").as_bytes());
        let mixed = parse_package_entity_layers(
            &json!({
                "map": [{
                    "name": "Map_Other",
                    "entity": [
                        { "name": "broken", "inline": "bm90LWpzb24=" },
                        { "name": "ev_e_9200", "inline": encoded }
                    ]
                }]
            }),
            "Map_MissingFallsBackToFirst",
        );
        assert_eq!(mixed.len(), 1);
        assert_eq!(mixed[0].name, "ev_e_9200");
        let points = dedupe_points(&parse_entity_points(&mixed[0].value));
        assert_eq!(
            points,
            vec![
                GameMapPointEntry {
                    id: 1,
                    cell: [1, 1],
                    layer: Some(1),
                    direction: Some(4),
                },
                GameMapPointEntry {
                    id: 9,
                    cell: [8, 2],
                    layer: Some(1),
                    direction: Some(1),
                },
            ]
        );
    }

    #[test]
    fn off_map_script_hidden_items_collapse_to_entity_or_trigger_cell_and_count_skips() {
        let scripts: Vec<NamedJsonFile> = ["sc_reward_a", "sc_reward_b", "sc_reward_c"]
            .iter()
            .enumerate()
            .map(|(index, name)| NamedJsonFile {
                file: format!("{name}.json"),
                value: json!({
                    "Mnemonics": [{ "mnemonic": "GetItem", "operands": { "iValues": [90 + index as i64, 1] } }]
                }),
            })
            .collect();
        let entity = json!({
            "layers": [{
                "objects": [
                    tile_object("测试壶甲", [-2, 3], 9, &[("script_id", json!(301))], None),
                    tile_object("测试壶乙", [5, 2], 9, &[("script_id", json!(301))], None),
                    tile_object("测试壶丙", [-2, 3], 9, &[("script_id", json!(302))], None),
                    tile_object("测试壶丁", [-2, 3], 9, &[("script_id", json!(303))], None)
                ]
            }]
        });
        let script_names = IndexMap::from([
            (301, "sc_reward_a".to_owned()),
            (302, "sc_reward_b".to_owned()),
            (303, "sc_reward_c".to_owned()),
        ]);
        let parsed = parse_script_hidden_items_detailed(
            &entity,
            &scripts,
            Some(&script_names),
            Some(MapBounds {
                width: 10,
                height: 5,
            }),
            &[HiddenItemTrigger {
                script_id: 302,
                cell: Some([7, 3]),
            }],
        );
        assert_eq!(
            parsed.items,
            vec![
                GameHiddenItem {
                    cell: [5, 2],
                    content_id: 90,
                    content_num: Some(1),
                    flag_id: None,
                    script: Some("sc_reward_a".to_owned()),
                    accept_action_direction: None,
                },
                GameHiddenItem {
                    cell: [7, 3],
                    content_id: 91,
                    content_num: Some(1),
                    flag_id: None,
                    script: Some("sc_reward_b".to_owned()),
                    accept_action_direction: None,
                },
            ]
        );
        assert_eq!(parsed.skipped, 1);

        // Hidden chests retain accept_action_direction and count off-map skips.
        let chests = parse_entity(
            &json!({
                "layers": [{
                    "objects": [
                        tile_object("暗格内", [1, 1], 7, &[("content_id", json!(50)), ("pick_up", json!(true)), ("accept_action_direction", json!(4))], None),
                        tile_object("暗格外", [-1, 1], 7, &[("content_id", json!(51)), ("pick_up", json!(true))], None)
                    ]
                }]
            }),
            None,
            None,
        )
        .chests;
        let combined = hidden_items_of(
            &chests,
            &json!({ "layers": [] }),
            &[],
            None,
            Some(MapBounds {
                width: 5,
                height: 5,
            }),
            &[],
        );
        assert_eq!(combined.skipped, 1);
        assert_eq!(combined.items.len(), 1);
        assert_eq!(combined.items[0].accept_action_direction, Some(Some(4)));
        assert_eq!(
            parse_hidden_items(&entity, &scripts, Some(&script_names), None).len(),
            3
        );
    }

    #[test]
    fn align_event_trigger_cells_and_parse_event_npcs_match_ts_behavior() {
        let entity = json!({
            "layers": [{
                "objects": [
                    tile_object("sc_test_door:测试门", [8, 2], 5, &[("script_id", json!(902))], Some(60)),
                    tile_object("店员", [1, 2], 17, &[("product_group_id", json!(9))], Some(31))
                ]
            }]
        });
        let event_layer = json!({
            "layers": [{
                "objects": [
                    tile_object("sc_test_door:测试门", [2, 4], 5, &[], Some(60)),
                    tile_object("店员", [1, 2], 17, &[("product_group_id", json!(9))], Some(31))
                ]
            }]
        });
        let events = parse_event_file(
            "ev_e_9201.json",
            &event_layer,
            None,
            Some("ev_e_9201"),
            None,
            false,
        );
        let aligned = align_event_trigger_cells(&events, &entity);
        assert_eq!(aligned.len(), 1);
        assert_eq!(aligned[0].cell, Some([8, 2]));
        assert_eq!(aligned[0].layer.as_deref(), Some("ev_e_9201"));

        let entity_events = parse_entity_events(&entity, None, None);
        assert_eq!(entity_events.len(), 1);
        assert_eq!(entity_events[0].layer.as_deref(), Some("entity_default"));

        let mut all_npcs = parse_entity(&entity, None, None).npcs;
        all_npcs.extend(parse_event_npcs("ev_e_9201.json", &event_layer));
        assert_eq!(dedupe_npcs(&all_npcs).len(), 1);
    }

    #[test]
    fn off_screen_npc_interaction_cells_come_only_from_unique_puppet_set_pos() {
        let instruction = |mnemonic: &str, i_values: &[i64], label: &str| {
            json!({
                "mnemonic": mnemonic,
                "label": label,
                "operands": { "iValues": i_values, "rValues": [], "sValues": [] }
            })
        };
        let base_mnemonics = vec![
            instruction("SetPuppet", &[0, 12, 2], "Puppet_0000"),
            instruction("Return", &[], ""),
            instruction("SetPos", &[4, 5, 0, 0, 0], "Puppet_0000_00"),
            instruction("Exit", &[], ""),
            instruction("SetPuppet", &[0, -1001, 5], "Puppet_0001"),
            instruction("SetPos", &[8, 9, 0, 0, 0], "Puppet_0001_00"),
        ];
        let npc = Npc {
            cell: [-2, 2],
            spawn_cell: None,
            name: "测试坐骑".to_owned(),
            object_type: 6,
            file: "ev_test.json".to_owned(),
            entity_id: Some(12),
            message_key: None,
            script_id: Some(14),
            shop_id: None,
            accept_action_direction: None,
        };
        let script_names = IndexMap::from([(14, "sc_test".to_owned())]);
        let bounds = MapBounds {
            width: 20,
            height: 20,
        };

        let resolved = npc_interaction_cells(
            std::slice::from_ref(&npc),
            &[NamedJsonFile {
                file: "sc_test".to_owned(),
                value: json!({ "Mnemonics": base_mnemonics }),
            }],
            Some(&script_names),
            Some(bounds),
        );
        let mut expected = npc.clone();
        expected.spawn_cell = Some([-2, 2]);
        expected.cell = [4, 5];
        assert_eq!(resolved, vec![expected]);

        let mut ambiguous_mnemonics = base_mnemonics;
        ambiguous_mnemonics.push(instruction("SetPuppet", &[0, 12, 7], "Puppet_0002"));
        ambiguous_mnemonics.push(instruction("SetPos", &[7, 8, 0, 0, 0], "Puppet_0002_00"));
        let unresolved = npc_interaction_cells(
            std::slice::from_ref(&npc),
            &[NamedJsonFile {
                file: "sc_test".to_owned(),
                value: json!({ "Mnemonics": ambiguous_mnemonics }),
            }],
            Some(&script_names),
            Some(bounds),
        );
        assert_eq!(unresolved, vec![npc]);
    }

    #[test]
    fn parse_event_file_resolves_boss_encounter_group_and_monster_ids() {
        let ev = fixture_json("Res/Map/Map_70001/Map_70001/ev_e_9001.json");
        let boss_script = fixture_json("Res/Map/Map_70001/Map_70001/sc_test_boss.json");
        let scripts = vec![NamedJsonFile {
            file: "sc_test_boss.json".to_owned(),
            value: boss_script,
        }];
        let script_names = IndexMap::from([(903, "sc_test_boss".to_owned())]);
        let monster_parties = IndexMap::from([(800, vec![71, 72])]);
        let ctx = EventScripts {
            scripts: Some(&scripts),
            script_names: Some(&script_names),
            monster_parties: Some(&monster_parties),
            transportation_kinds: None,
        };
        let triggers = parse_event_file(
            "ev_e_9001.json",
            &ev,
            Some(&ctx),
            Some("ev_e_9001"),
            None,
            false,
        );
        let boss = triggers
            .iter()
            .find(|event| event.object_type == Some(10))
            .expect("boss trigger");
        assert_eq!(boss.encounter_group_id, Some(800));
        assert_eq!(boss.monster_ids, Some(vec![71, 72]));
        assert_eq!(boss.solid, Some(Some(true)));
    }
}
