//! Vehicle data for M2a exits (`docs/migration-plan.md` §6 M2a, `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/export/vehicles.ts`. The game stores an entrance's allowed vehicle ids
//! in the map object's `target_transportation_ids` property; that is the only entrance condition.
//! Separately, an exit script can select a vehicle with `SetVehicle`/`OnTheVehicle` before
//! `ChangeMap`; that is the ride after the exit, not a requirement (11-23: the old code mixed the
//! two and blocked 54 walking airship exits). An id names a row in `Data/Master/transportation.csv`;
//! that row's `type_id` is a `MapConstants.TransportationType` (decompiled game code). Nothing here
//! reads an exit name.

use indexmap::{IndexMap, IndexSet};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::shared::{list, records, text};

use super::csv::{
    csv_integer, csv_integer_str, csv_integer_value, is_js_whitespace, parse_csv_table,
};
use super::tiled::property_value;
use super::types::{NamedJsonFile, TransportKind, VehicleKind};

/// `MapConstants.TransportationType` 1 (Player) is walking, not a vehicle.
const fn type_vehicle(type_id: i64) -> Option<VehicleKind> {
    match type_id {
        2 => Some(VehicleKind::Ship),
        3 | 8 => Some(VehicleKind::Airship),
        6 => Some(VehicleKind::Submarine),
        7 => Some(VehicleKind::Drake),
        9 | 11 => Some(VehicleKind::Chocobo),
        10 => Some(VehicleKind::BlackChocobo),
        12 => Some(VehicleKind::MagicalArmor),
        _ => None,
    }
}

/// `transportation.csv` row id -> transport kind, including `walk` for type 1. Unknown type stays
/// absent so callers do not turn it into a guess.
pub fn parse_transportation_modes(csv_text: &str) -> IndexMap<i64, TransportKind> {
    let mut modes = IndexMap::new();
    for row in parse_csv_table(csv_text) {
        let id = csv_integer(row.get("id").map(String::as_str));
        let type_id = csv_integer(row.get("type_id").map(String::as_str));
        let (Some(id), Some(type_id)) = (id, type_id) else {
            continue;
        };
        if id <= 0 {
            continue;
        }
        if type_id == 1 {
            modes.insert(id, TransportKind::Walk);
            continue;
        }
        if let Some(kind) = type_vehicle(type_id) {
            modes.insert(id, kind.into());
        }
    }
    modes
}

/// Vehicle-only view of [`parse_transportation_modes`], for callers that cannot use walking.
pub fn parse_transportation_kinds(csv_text: &str) -> IndexMap<i64, VehicleKind> {
    let mut kinds = IndexMap::new();
    for (id, mode) in parse_transportation_modes(csv_text) {
        if let Some(kind) = mode.as_vehicle_kind() {
            kinds.insert(id, kind);
        }
    }
    kinds
}

/// Context passed when resolving an exit object's allowed transport and script-selected vehicle.
#[derive(Debug, Clone, Copy, Default)]
pub struct ExitVehicleContext<'a> {
    pub transportation_kinds: Option<&'a IndexMap<i64, TransportKind>>,
    pub script_names: Option<&'a IndexMap<i64, String>>,
    pub scripts: Option<&'a [NamedJsonFile]>,
}

struct ScriptProgram<'a> {
    mnemonic: &'a str,
    values: Vec<i64>,
}

fn script_program(value: &Value) -> Option<Vec<ScriptProgram<'_>>> {
    let obj = value.as_object()?;
    let mnemonics = obj.get("Mnemonics").filter(|entry| entry.is_array())?;
    let mut program = Vec::new();
    for entry in records(mnemonics) {
        let values = entry
            .get("operands")
            .and_then(Value::as_object)
            .and_then(|operands| operands.get("iValues"))
            .map_or(&[] as &[Value], list)
            .iter()
            .map(|item| csv_integer_value(item).unwrap_or(0))
            .collect();
        program.push(ScriptProgram {
            mnemonic: entry.get("mnemonic").and_then(text).unwrap_or(""),
            values,
        });
    }
    Some(program)
}

/// A script that mounts a vehicle before leaving carries the vehicle through the exit.
pub fn vehicle_from_script(
    value: &Value,
    transportation_kinds: Option<&IndexMap<i64, TransportKind>>,
) -> Option<VehicleKind> {
    let program = script_program(value)?;
    let mut found = IndexSet::new();
    for instruction in program {
        if instruction.mnemonic == "ChangeMap" {
            break;
        }
        if instruction.mnemonic != "SetVehicle" && instruction.mnemonic != "OnTheVehicle" {
            continue;
        }
        let Some(&id) = instruction.values.first() else {
            continue;
        };
        if id <= 1 {
            continue;
        }
        let Some(kind) = transportation_kinds
            .and_then(|kinds| kinds.get(&id))
            .copied()
        else {
            continue;
        };
        if let Some(vehicle) = kind.as_vehicle_kind() {
            found.insert(vehicle);
        }
    }
    if found.len() == 1 {
        found.into_iter().next()
    } else {
        None
    }
}

fn transportation_ids_from_str(raw: &str) -> Vec<i64> {
    raw.split(|ch: char| ch == ',' || ch == '、' || is_js_whitespace(ch))
        .filter_map(csv_integer_str)
        .collect()
}

fn transportation_ids(value: &Value) -> Vec<i64> {
    match value {
        Value::Number(_) => csv_integer_value(value).into_iter().collect(),
        Value::String(raw) => transportation_ids_from_str(raw),
        _ => Vec::new(),
    }
}

struct ParsedTransportationIds {
    /// Distinct kinds in list order; `walk` stays in the list because it is an allowed mode.
    modes: Vec<TransportKind>,
    /// False when any id is unknown, so the list cannot be represented without guessing.
    complete: bool,
}

fn parse_transportation_id_list(
    ids: &[i64],
    transportation_kinds: Option<&IndexMap<i64, TransportKind>>,
) -> ParsedTransportationIds {
    let mut modes = Vec::new();
    let mut complete = !ids.is_empty();
    for &id in ids {
        // Row 1 is `TransportationType` 1 (walking) even in older maps built without that row.
        let mode = if id == 1 {
            Some(TransportKind::Walk)
        } else {
            transportation_kinds
                .and_then(|kinds| kinds.get(&id))
                .copied()
        };
        let Some(mode) = mode else {
            complete = false;
            continue;
        };
        if !modes.contains(&mode) {
            modes.push(mode);
        }
    }
    ParsedTransportationIds { modes, complete }
}

fn parse_transportation_ids(
    value: &Value,
    transportation_kinds: Option<&IndexMap<i64, TransportKind>>,
) -> ParsedTransportationIds {
    let ids = transportation_ids(value);
    parse_transportation_id_list(&ids, transportation_kinds)
}

fn required_vehicle(modes: &[TransportKind]) -> Option<VehicleKind> {
    let mut vehicles = modes.iter().filter_map(|mode| mode.as_vehicle_kind());
    let first = vehicles.next()?;
    if vehicles.next().is_some() {
        None
    } else {
        Some(first)
    }
}

/// The full allow-list, or `None` when the raw list cannot be read without guessing.
pub fn allowed_transport_from_ids(
    value: &Value,
    transportation_kinds: Option<&IndexMap<i64, TransportKind>>,
) -> Option<Vec<TransportKind>> {
    let parsed = parse_transportation_ids(value, transportation_kinds);
    if parsed.complete && !parsed.modes.is_empty() {
        Some(parsed.modes)
    } else {
        None
    }
}

/// The one vehicle the entrance requires, only when the list excludes `walk` and names one vehicle
/// kind. A list like `walk,chocobo` accepts walking, so it never requires the bird.
pub fn vehicle_from_ids(
    value: &Value,
    transportation_kinds: Option<&IndexMap<i64, TransportKind>>,
) -> Option<VehicleKind> {
    let parsed = parse_transportation_ids(value, transportation_kinds);
    if !parsed.complete || parsed.modes.contains(&TransportKind::Walk) {
        return None;
    }
    required_vehicle(&parsed.modes)
}

/// Exported allow-list and optional single-vehicle requirement derived from an object's
/// `target_transportation_ids` property.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectTransportFields {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_transport: Option<Vec<TransportKind>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_vehicle: Option<VehicleKind>,
}

/// Both exported fields from one object's `target_transportation_ids` property.
pub fn transport_fields_for_object(
    object: &Value,
    transportation_kinds: Option<&IndexMap<i64, TransportKind>>,
) -> ObjectTransportFields {
    let Some(raw) = property_value(object, "target_transportation_ids").and_then(text) else {
        return ObjectTransportFields::default();
    };
    if raw.trim_matches(is_js_whitespace).is_empty() {
        return ObjectTransportFields::default();
    }
    let ids = transportation_ids_from_str(raw);
    let parsed = parse_transportation_id_list(&ids, transportation_kinds);
    if !parsed.complete || parsed.modes.is_empty() {
        return ObjectTransportFields::default();
    }
    let requires_vehicle = if parsed.modes.contains(&TransportKind::Walk) {
        None
    } else {
        required_vehicle(&parsed.modes)
    };
    ObjectTransportFields {
        allowed_transport: Some(parsed.modes),
        requires_vehicle,
    }
}

fn find_script<'a>(script_name: &str, scripts: &'a [NamedJsonFile]) -> Option<&'a NamedJsonFile> {
    scripts.iter().find(|script| {
        script.file == script_name || script.file.strip_suffix(".json") == Some(script_name)
    })
}

/// The entrance condition, from the object's own `target_transportation_ids` only.
pub fn vehicle_required_for_object(
    object: &Value,
    transportation_kinds: Option<&IndexMap<i64, TransportKind>>,
) -> Option<VehicleKind> {
    transport_fields_for_object(object, transportation_kinds).requires_vehicle
}

/// The ride after the exit, from the bound script's `SetVehicle`/`OnTheVehicle` before
/// `ChangeMap`.
pub fn vehicle_after_exit_for_object(
    object: &Value,
    context: &ExitVehicleContext<'_>,
) -> Option<VehicleKind> {
    let script_id = property_value(object, "script_id").and_then(csv_integer_value)?;
    let script_names = context.script_names?;
    let scripts = context.scripts?;
    let script_name = script_names.get(&script_id)?;
    let script = find_script(script_name, scripts)?;
    vehicle_from_script(&script.value, context.transportation_kinds)
}

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;
    use serde_json::{Value, json};

    use super::{
        ExitVehicleContext, allowed_transport_from_ids, parse_transportation_kinds,
        parse_transportation_modes, transport_fields_for_object, vehicle_after_exit_for_object,
        vehicle_from_ids, vehicle_from_script, vehicle_required_for_object,
    };
    use crate::export::entities::{
        EventScripts, parse_entity, parse_entity_events, parse_event_exits,
    };
    use crate::export::types::{
        InlineScript, MapExit, MapExitKind, NamedJsonFile, TransportKind, VehicleKind,
        VehicleSource, parse_game_map_file,
    };

    const CSV: &str = "id,type_id\n1,1\n2,2\n3,11\n4,7\n6,8";

    fn sample_kinds() -> IndexMap<i64, TransportKind> {
        parse_transportation_modes(CSV)
    }

    fn sample_script_names() -> IndexMap<i64, String> {
        IndexMap::from([
            (1, "sc_ship_exit".to_owned()),
            (2, "sc_plain_exit".to_owned()),
        ])
    }

    fn sample_scripts() -> Vec<NamedJsonFile> {
        vec![
            NamedJsonFile {
                file: "sc_ship_exit.json".to_owned(),
                value: json!({
                    "Name": "sc_ship_exit",
                    "Mnemonics": [
                        { "mnemonic": "SetVehicle", "operands": { "iValues": [2, 1, 0, 0], "sValues": [] } },
                        { "mnemonic": "ChangeMap", "operands": { "iValues": [9, 1], "sValues": [] } }
                    ]
                }),
            },
            NamedJsonFile {
                file: "sc_plain_exit.json".to_owned(),
                value: json!({
                    "Name": "sc_plain_exit",
                    "Mnemonics": [
                        { "mnemonic": "Exit", "operands": { "iValues": [], "sValues": [] } }
                    ]
                }),
            },
        ]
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

    fn entity_with(objects: Vec<Value>) -> Value {
        json!({ "layers": [{ "name": "Objects", "type": "objectgroup", "objects": objects }] })
    }

    #[test]
    fn transportation_csv_type_1_is_walking_while_parse_transportation_kinds_keeps_vehicles_only() {
        let modes: Vec<(i64, TransportKind)> = sample_kinds().into_iter().collect();
        assert_eq!(
            modes,
            vec![
                (1, TransportKind::Walk),
                (2, TransportKind::Ship),
                (3, TransportKind::Chocobo),
                (4, TransportKind::Drake),
                (6, TransportKind::Airship),
            ]
        );
        let kinds: Vec<(i64, VehicleKind)> = parse_transportation_kinds(CSV).into_iter().collect();
        assert_eq!(
            kinds,
            vec![
                (2, VehicleKind::Ship),
                (3, VehicleKind::Chocobo),
                (4, VehicleKind::Drake),
                (6, VehicleKind::Airship),
            ]
        );
    }

    #[test]
    fn set_vehicle_script_records_ride_after_exit_not_entrance_requirement() {
        let kinds = sample_kinds();
        let script_names = sample_script_names();
        let scripts = sample_scripts();
        let entity = entity_with(vec![
            tile_object(
                "测试船入口",
                [4, 2],
                3,
                &[
                    ("map_id", json!(9)),
                    ("point_id", json!(1)),
                    ("script_id", json!(1)),
                ],
                Some(10),
            ),
            tile_object(
                "普通出口",
                [5, 2],
                3,
                &[
                    ("map_id", json!(9)),
                    ("point_id", json!(2)),
                    ("script_id", json!(2)),
                ],
                Some(11),
            ),
        ]);
        let context = ExitVehicleContext {
            transportation_kinds: Some(&kinds),
            script_names: Some(&script_names),
            scripts: Some(&scripts),
        };
        let parsed = parse_entity(&entity, None, Some(&context));
        let ship = parsed
            .exits
            .iter()
            .find(|exit| exit.name == "测试船入口")
            .expect("ship exit");
        let plain = parsed
            .exits
            .iter()
            .find(|exit| exit.name == "普通出口")
            .expect("plain exit");
        assert_eq!(ship.requires_vehicle, None);
        assert_eq!(ship.vehicle_after_exit, Some(VehicleKind::Ship));
        assert_eq!(ship.vehicle_source, Some(VehicleSource::Script));
        assert_eq!(plain.requires_vehicle, None);
        assert_eq!(plain.vehicle_after_exit, None);
        assert_eq!(plain.to_map, 9);
    }

    #[test]
    fn script_only_event_exit_gets_vehicle_after_exit_never_requires_vehicle() {
        let kinds = sample_kinds();
        let script_names = sample_script_names();
        let scripts = sample_scripts();
        let exits = parse_event_exits(
            &entity_with(vec![tile_object(
                "事件出口",
                [6, 2],
                2,
                &[("script_id", json!(1))],
                Some(30),
            )]),
            &script_names,
            &[InlineScript {
                name: "sc_ship_exit".to_owned(),
                value: scripts[0].value.clone(),
            }],
            Some(&kinds),
        );
        assert_eq!(
            exits,
            vec![MapExit {
                cell: [6, 2],
                name: "事件出口".to_owned(),
                to_map: 9,
                to_point: Some(1),
                kind: MapExitKind::Event,
                layer: None,
                condition: None,
                allowed_transport: None,
                requires_vehicle: None,
                vehicle_after_exit: Some(VehicleKind::Ship),
                vehicle_source: Some(VehicleSource::Script),
            }]
        );
    }

    #[test]
    fn target_transportation_ids_keeps_walking_in_allow_list_and_never_requires_bird() {
        let kinds = sample_kinds();
        let script_names = sample_script_names();
        let scripts = sample_scripts();
        let entity = entity_with(vec![tile_object(
            "任意名字的ワールドマップ出口",
            [7, 3],
            2,
            &[
                ("target_transportation_ids", json!("1,3")),
                ("script_id", json!(2)),
            ],
            Some(20),
        )]);
        let context = ExitVehicleContext {
            transportation_kinds: Some(&kinds),
            script_names: Some(&script_names),
            scripts: Some(&scripts),
        };
        let exits = parse_entity(&entity, None, Some(&context)).exits;
        assert_eq!(
            exits,
            vec![MapExit {
                cell: [7, 3],
                name: "任意名字的ワールドマップ出口".to_owned(),
                to_map: 1,
                to_point: None,
                kind: MapExitKind::World,
                layer: None,
                condition: None,
                allowed_transport: Some(vec![TransportKind::Walk, TransportKind::Chocobo]),
                requires_vehicle: None,
                vehicle_after_exit: None,
                vehicle_source: None,
            }]
        );
    }

    #[test]
    fn one_vehicle_allow_list_without_walking_still_exports_requires_vehicle() {
        let kinds = sample_kinds();
        let context = ExitVehicleContext {
            transportation_kinds: Some(&kinds),
            ..Default::default()
        };
        let parsed = parse_entity(
            &entity_with(vec![
                tile_object(
                    "只能骑鸟",
                    [3, 3],
                    3,
                    &[
                        ("map_id", json!(9)),
                        ("target_transportation_ids", json!("3")),
                    ],
                    Some(30),
                ),
                tile_object(
                    "只能步行",
                    [4, 3],
                    3,
                    &[
                        ("map_id", json!(9)),
                        ("target_transportation_ids", json!("1")),
                    ],
                    Some(31),
                ),
            ]),
            None,
            Some(&context),
        );
        let bird = parsed
            .exits
            .iter()
            .find(|exit| exit.name == "只能骑鸟")
            .expect("bird exit");
        let walk = parsed
            .exits
            .iter()
            .find(|exit| exit.name == "只能步行")
            .expect("walk exit");
        assert_eq!(bird.allowed_transport, Some(vec![TransportKind::Chocobo]));
        assert_eq!(bird.requires_vehicle, Some(VehicleKind::Chocobo));
        assert_eq!(walk.allowed_transport, Some(vec![TransportKind::Walk]));
        assert_eq!(walk.requires_vehicle, None);
    }

    #[test]
    fn unreadable_id_keeps_allow_list_unrepresentable_instead_of_guessing() {
        let kinds = sample_kinds();
        let context = ExitVehicleContext {
            transportation_kinds: Some(&kinds),
            ..Default::default()
        };
        let parsed = parse_entity(
            &entity_with(vec![tile_object(
                "名单里有不认识的 id",
                [5, 3],
                3,
                &[
                    ("map_id", json!(9)),
                    ("target_transportation_ids", json!("2,99")),
                ],
                Some(32),
            )]),
            None,
            Some(&context),
        );
        assert_eq!(parsed.exits[0].allowed_transport, None);
        assert_eq!(parsed.exits[0].requires_vehicle, None);
    }

    #[test]
    fn event_trigger_object_keeps_its_own_allow_list() {
        let kinds = sample_kinds();
        let scripts = EventScripts {
            transportation_kinds: Some(&kinds),
            ..Default::default()
        };
        let events = parse_entity_events(
            &entity_with(vec![tile_object(
                "哥布林触发",
                [9, 4],
                2,
                &[
                    ("script_id", json!(2)),
                    ("target_transportation_ids", json!("3")),
                ],
                Some(40),
            )]),
            Some(&scripts),
            None,
        );
        let event = events.first().expect("event trigger");
        assert_eq!(event.allowed_transport, Some(vec![TransportKind::Chocobo]));
        assert_eq!(event.requires_vehicle, Some(VehicleKind::Chocobo));
    }

    #[test]
    fn object_requirement_and_script_ride_are_exported_as_different_fields() {
        let kinds = sample_kinds();
        let script_names = sample_script_names();
        let scripts = sample_scripts();
        let entity = entity_with(vec![tile_object(
            "乘船入口",
            [2, 1],
            3,
            &[
                ("map_id", json!(9)),
                ("point_id", json!(1)),
                ("target_transportation_ids", json!("1,3")),
                ("script_id", json!(1)),
            ],
            Some(1),
        )]);
        let context = ExitVehicleContext {
            transportation_kinds: Some(&kinds),
            script_names: Some(&script_names),
            scripts: Some(&scripts),
        };
        let parsed = parse_entity(&entity, None, Some(&context));
        let exit = parsed.exits.first().expect("exit");
        assert_eq!(
            exit.allowed_transport,
            Some(vec![TransportKind::Walk, TransportKind::Chocobo])
        );
        assert_eq!(exit.requires_vehicle, None);
        assert_eq!(exit.vehicle_after_exit, Some(VehicleKind::Ship));
        assert_eq!(exit.vehicle_source, Some(VehicleSource::Script));
    }

    #[test]
    fn exported_exit_json_keeps_allow_list_and_requires_vehicle_older_files_need_neither() {
        let kinds = sample_kinds();
        let context = ExitVehicleContext {
            transportation_kinds: Some(&kinds),
            ..Default::default()
        };
        let parsed = parse_entity(
            &entity_with(vec![tile_object(
                "乘船入口",
                [1, 1],
                3,
                &[
                    ("map_id", json!(9)),
                    ("point_id", json!(1)),
                    ("target_transportation_ids", json!("2")),
                ],
                Some(1),
            )]),
            None,
            Some(&context),
        );
        let export_value = json!({
            "id": 8,
            "name": "Map_Test",
            "title": { "ja": null, "en": null, "zhc": null },
            "packageName": "Map_Test",
            "assetName": "map_test",
            "titleKey": null,
            "areaId": null,
            "saveAvailable": null,
            "width": null,
            "height": null,
            "chests": parsed.chests,
            "exits": parsed.exits,
            "events": [],
            "jumps": [],
            "npcs": parsed.npcs,
            "hiddenItems": [],
            "hiddenItemSkipped": 0,
            "savePoints": parsed.save_points,
            "restorePoints": parsed.restore_points,
            "moveAreas": parsed.move_areas,
            "collision": [],
            "damage": [],
            "hiddenPassages": [],
            "toLayers": parsed.to_layers,
            "unresolved": parsed.unresolved,
            "points": parsed.points
        });
        let loaded = parse_game_map_file(&export_value).expect("map file parses");
        let loaded_exit = loaded.exits.first().expect("loaded exit");
        assert_eq!(
            loaded_exit.allowed_transport,
            Some(vec![TransportKind::Ship])
        );
        assert_eq!(loaded_exit.requires_vehicle, Some(VehicleKind::Ship));

        let old = parse_game_map_file(&json!({
            "id": 8,
            "exits": [{ "cell": [0, 0], "name": "旧", "toMap": 9, "toPoint": 1, "kind": "goto" }]
        }))
        .expect("old map parses");
        assert_eq!(old.exits[0].requires_vehicle, None);
        assert_eq!(old.exits[0].allowed_transport, None);
    }

    #[test]
    fn vehicle_after_exit_and_vehicle_source_survive_export_round_trip() {
        let kinds = sample_kinds();
        let script_names = sample_script_names();
        let scripts = sample_scripts();
        let context = ExitVehicleContext {
            transportation_kinds: Some(&kinds),
            script_names: Some(&script_names),
            scripts: Some(&scripts),
        };
        let parsed = parse_entity(
            &entity_with(vec![tile_object(
                "上船出口",
                [3, 1],
                3,
                &[
                    ("map_id", json!(9)),
                    ("point_id", json!(2)),
                    ("script_id", json!(1)),
                ],
                Some(2),
            )]),
            None,
            Some(&context),
        );
        let export_value = json!({
            "id": 8,
            "name": "Map_Test",
            "exits": parsed.exits
        });
        let loaded = parse_game_map_file(&export_value).expect("map file parses");
        let loaded_exit = loaded.exits.first().expect("loaded exit");
        assert_eq!(loaded_exit.requires_vehicle, None);
        assert_eq!(loaded_exit.vehicle_after_exit, Some(VehicleKind::Ship));
        assert_eq!(loaded_exit.vehicle_source, Some(VehicleSource::Script));
    }

    #[test]
    fn direct_vehicle_helpers_handle_separators_multi_vehicles_and_after_change_map() {
        let kinds = sample_kinds();
        assert_eq!(
            allowed_transport_from_ids(&json!("1、2 3\n2"), Some(&kinds)),
            Some(vec![
                TransportKind::Walk,
                TransportKind::Ship,
                TransportKind::Chocobo,
            ])
        );
        assert_eq!(
            allowed_transport_from_ids(&json!(2), Some(&kinds)),
            Some(vec![TransportKind::Ship])
        );
        assert_eq!(allowed_transport_from_ids(&json!(2.5), Some(&kinds)), None);
        assert_eq!(
            vehicle_from_ids(&json!("2,3"), Some(&kinds)),
            None,
            "multiple distinct vehicles do not collapse to one required vehicle"
        );
        assert_eq!(
            vehicle_from_ids(&json!("2,2"), Some(&kinds)),
            Some(VehicleKind::Ship)
        );
        assert_eq!(
            allowed_transport_from_ids(&json!("1"), None),
            Some(vec![TransportKind::Walk]),
            "row 1 is always walking even without transportation.csv"
        );

        // `transport_fields_for_object` only reads string properties, matching TS `text(...)`.
        let numeric_prop = tile_object(
            "数字属性",
            [1, 1],
            3,
            &[("target_transportation_ids", json!(2))],
            None,
        );
        assert_eq!(
            transport_fields_for_object(&numeric_prop, Some(&kinds)),
            Default::default()
        );
        let str_prop = tile_object(
            "字符串属性",
            [1, 1],
            3,
            &[("target_transportation_ids", json!("6"))],
            None,
        );
        assert_eq!(
            vehicle_required_for_object(&str_prop, Some(&kinds)),
            Some(VehicleKind::Airship)
        );

        // Instructions after ChangeMap are ignored; two distinct vehicles before ChangeMap -> None.
        let after_change = json!({
            "Mnemonics": [
                { "mnemonic": "ChangeMap", "operands": { "iValues": [9, 1] } },
                { "mnemonic": "SetVehicle", "operands": { "iValues": [2] } }
            ]
        });
        assert_eq!(vehicle_from_script(&after_change, Some(&kinds)), None);

        let conflicting = json!({
            "Mnemonics": [
                { "mnemonic": "SetVehicle", "operands": { "iValues": [2] } },
                { "mnemonic": "OnTheVehicle", "operands": { "iValues": [6] } },
                { "mnemonic": "ChangeMap", "operands": { "iValues": [9, 1] } }
            ]
        });
        assert_eq!(vehicle_from_script(&conflicting, Some(&kinds)), None);

        let script_names = sample_script_names();
        let scripts = sample_scripts();
        let obj = tile_object("出口", [1, 1], 3, &[("script_id", json!(1))], None);
        let ctx = ExitVehicleContext {
            transportation_kinds: Some(&kinds),
            script_names: Some(&script_names),
            scripts: Some(&scripts),
        };
        assert_eq!(
            vehicle_after_exit_for_object(&obj, &ctx),
            Some(VehicleKind::Ship)
        );
    }
}
