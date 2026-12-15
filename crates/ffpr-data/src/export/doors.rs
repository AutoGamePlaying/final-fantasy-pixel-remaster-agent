//! Scripted solid map objects and the script that makes each one disappear (task 89, live map 193,
//! `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/export/doors.ts`. A door is not guessed from its name: the export
//! records every `object_type 5` object whose own `collision` property is `true`, then follows the
//! map's scripts' `SetPuppet` bindings and their parsed visibility moves. A script that hides a
//! different entity opens that door; a script that hides only itself is the door's own examine
//! script. A script that hides several entities is a switch (it also hides its own lever), not a
//! self-opening door.

use std::collections::HashMap;

use indexmap::{IndexMap, IndexSet};
use serde_json::Value;

use crate::script::effects::{PuppetEffect, ScriptEffectPayload, summarize_script};
use crate::script::ir::parse_script;
use crate::script::puppets::{PuppetEntity, PuppetMove};
use crate::shared::list;

use super::action_direction::read_action_direction;
use super::csv::f64_as_i64_if_integer;
use super::tiled::{object_cell, object_name, object_type, property_value, tile_layers};
use super::types::{
    EntityCondition, EntityConditions, EventTrigger, MapDoorSwitch, MapSolid, MapSolidReference,
    MapSwitchReference, NamedJsonFile,
};

fn integer_property(object: &Value, name: &str) -> Option<i64> {
    let Value::Number(number) = property_value(object, name)? else {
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

/// Every entity-id solid in one Tiled layer, including switch/door objects without a script.
pub fn parse_solid_objects(
    value: &Value,
    file: &str,
    layer: Option<&str>,
    condition: Option<&[EntityCondition]>,
) -> Vec<MapSolid> {
    let mut found = Vec::new();
    for tile_layer in tile_layers(value) {
        for object in tile_layer.get("objects").map(list).unwrap_or(&[]) {
            if !object.is_object() {
                continue;
            }
            if object_type(object) != Some(5) {
                continue;
            }
            if property_value(object, "collision") != Some(&Value::Bool(true)) {
                continue;
            }
            let cell = object_cell(object);
            let name = object_name(object);
            let entity_id = integer_property(object, "entity_id");
            let (Some(cell), Some(entity_id)) = (cell, entity_id) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            found.push(MapSolid {
                entity_id: Some(entity_id),
                cell,
                name: name.to_owned(),
                object_type: Some(5),
                script_id: integer_property(object, "script_id"),
                file: file.to_owned(),
                layer: layer.map(str::to_owned),
                condition: condition.map(|items| Some(items.to_vec())),
                accept_action_direction: read_action_direction(object),
            });
        }
    }
    found
}

fn solid_key(solid: &MapSolid) -> String {
    match solid.entity_id {
        None => format!("name:{}|{},{}", solid.name, solid.cell[0], solid.cell[1]),
        Some(entity_id) => format!("id:{entity_id}"),
    }
}

/// Mirrors JS `primary ?? fallback` on `Option<EntityConditions>` where `None` is absent
/// (`undefined`), `Some(None)` is explicit `null`, and `Some(Some(vec))` is a condition list.
fn coalesce_condition(
    primary: &Option<EntityConditions>,
    fallback: &Option<EntityConditions>,
) -> Option<EntityConditions> {
    match primary {
        Some(Some(conditions)) => Some(Some(conditions.clone())),
        None | Some(None) => fallback.clone(),
    }
}

fn prefer_entity_default(left: &MapSolid, right: &MapSolid) -> MapSolid {
    let left_default = left.file == "entity_default.json";
    let right_default = right.file == "entity_default.json";
    if left_default == right_default {
        let mut merged = left.clone();
        merged.condition = coalesce_condition(&right.condition, &left.condition);
        return merged;
    }
    let (preferred, other) = if left_default {
        (left, right)
    } else {
        (right, left)
    };
    let mut merged = preferred.clone();
    merged.condition = coalesce_condition(&other.condition, &preferred.condition);
    merged
}

/// Deduplicates solid objects across `entity_default` and event layers.
///
/// The event layer can repeat a stale copy of an `entity_default` object at another cell (live map
/// 193: entity 11 in `ev_e_0207` vs the real `entity_default` object). Prefer the `entity_default`
/// row and keep any opening condition the event layer carries. Then collapse rows with the same
/// name and cell but different ids (live map 195 keeps the real door entity 148, not the stale
/// ev-layer id 36).
pub fn dedupe_solid_objects(solids: &[MapSolid]) -> Vec<MapSolid> {
    let mut by_entity: IndexMap<String, MapSolid> = IndexMap::new();
    for solid in solids {
        let key = solid_key(solid);
        let merged = match by_entity.get(&key) {
            None => solid.clone(),
            Some(existing) => prefer_entity_default(existing, solid),
        };
        by_entity.insert(key, merged);
    }
    let mut by_cell: IndexMap<String, MapSolid> = IndexMap::new();
    for solid in by_entity.into_values() {
        let key = format!("{}|{},{}", solid.name, solid.cell[0], solid.cell[1]);
        let merged = match by_cell.get(&key) {
            None => solid,
            Some(existing) => prefer_entity_default(existing, &solid),
        };
        by_cell.insert(key, merged);
    }
    by_cell.into_values().collect()
}

fn script_file_name(file: &str) -> &str {
    file.strip_suffix(".json").unwrap_or(file)
}

fn switch_reference(event: &EventTrigger) -> Option<MapSwitchReference> {
    let entity_id = event.entity_id?;
    let cell = event.cell?;
    Some(MapSwitchReference {
        entity_id,
        file: event.file.clone(),
        cell,
        name: event.name.clone(),
    })
}

fn same_reference_key(left: &MapSwitchReference, right: &MapSwitchReference) -> bool {
    left.entity_id == right.entity_id && left.file == right.file && left.cell == right.cell
}

struct HiddenByScript {
    hidden: IndexSet<i64>,
    script_id: i64,
    script_name: String,
    switch: Option<MapSwitchReference>,
}

/// The entities a script's `SetPuppet` programs hide, or `None` when a program is not decidable.
fn hidden_entities(script: &NamedJsonFile) -> Option<IndexSet<i64>> {
    let parsed = parse_script(&script.value, Some(script_file_name(&script.file))).ok()?;
    let summary = summarize_script(&parsed);
    let mut hidden = IndexSet::new();
    for effect in &summary.effects {
        let ScriptEffectPayload::StateChange {
            puppet: Some(PuppetEffect::Bind {
                entity, program, ..
            }),
            ..
        } = &effect.payload
        else {
            continue;
        };
        if program.issue.is_some() {
            return None;
        }
        let PuppetEntity::Entity { entity_id } = entity else {
            continue;
        };
        let hides = program.moves.iter().any(|puppet_move| {
            matches!(puppet_move, PuppetMove::Visibility { visible: false, .. })
        });
        if hides {
            hidden.insert(*entity_id);
        }
    }
    Some(hidden)
}

/// Pairs each hidden solid with the event that runs the hiding script.
///
/// Every event with the same script id counts as a possible switch; only one distinct event
/// becomes a reference, otherwise the switch is left unknown (never the first row, never a name
/// guess).
pub fn parse_door_switches(
    solids: &[MapSolid],
    events: &[EventTrigger],
    scripts: &[NamedJsonFile],
    script_names: &IndexMap<i64, String>,
) -> Vec<MapDoorSwitch> {
    let mut events_by_script: HashMap<i64, Vec<MapSwitchReference>> = HashMap::new();
    for event in events {
        let Some(script_id) = event.script_id.filter(|&id| id > 0) else {
            continue;
        };
        let Some(reference) = switch_reference(event) else {
            continue;
        };
        let rows = events_by_script.entry(script_id).or_default();
        if !rows.iter().any(|row| same_reference_key(row, &reference)) {
            rows.push(reference);
        }
    }

    let mut script_by_id: IndexMap<i64, &NamedJsonFile> = IndexMap::new();
    for script in scripts {
        let name = script_file_name(&script.file);
        for (&id, script_name) in script_names {
            if script_name != name {
                continue;
            }
            script_by_id.entry(id).or_insert(script);
        }
    }

    let mut hidden: Vec<HiddenByScript> = Vec::new();
    for (script_id, script) in script_by_id {
        let Some(entities) = hidden_entities(script) else {
            continue;
        };
        let switch = events_by_script
            .get(&script_id)
            .filter(|candidates| candidates.len() == 1)
            .and_then(|candidates| candidates.first().cloned());
        hidden.push(HiddenByScript {
            hidden: entities,
            script_id,
            script_name: script_file_name(&script.file).to_owned(),
            switch,
        });
    }

    let mut links: IndexMap<(i64, i64), MapDoorSwitch> = IndexMap::new();
    for entry in &hidden {
        for &entity_id in &entry.hidden {
            for solid in solids {
                if solid.entity_id != Some(entity_id) {
                    continue;
                }
                let is_self_target = entry
                    .switch
                    .as_ref()
                    .is_some_and(|switch| switch.entity_id == entity_id);
                // A switch hides its own lever after opening a different door; that is not a door.
                if is_self_target && entry.hidden.len() > 1 {
                    continue;
                }
                let key = (entity_id, entry.script_id);
                if links.contains_key(&key) {
                    continue;
                }
                links.insert(
                    key,
                    MapDoorSwitch {
                        door: MapSolidReference {
                            entity_id: solid.entity_id,
                            cell: solid.cell,
                            name: solid.name.clone(),
                        },
                        switch: entry.switch.clone(),
                        script_id: entry.script_id,
                        script_name: entry.script_name.clone(),
                        is_self: is_self_target && entry.hidden.len() == 1,
                    },
                );
            }
        }
    }

    links.into_values().collect()
}

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;
    use serde_json::{Value, json};

    use super::{dedupe_solid_objects, parse_door_switches, parse_solid_objects};
    use crate::export::types::{CellTuple, EntityCondition, EventTrigger, NamedJsonFile};

    fn tile_object(
        name: &str,
        cell: CellTuple,
        object_type: i64,
        extra: &[(&str, Value)],
        entity_id: Option<i64>,
    ) -> Value {
        let mut properties = vec![json!({ "name": "object_type", "value": object_type })];
        for (prop_name, value) in extra {
            properties.push(json!({ "name": prop_name, "value": value }));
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
            "properties": properties,
        })
    }

    fn instruction(mnemonic: &str, i_values: &[i64]) -> Value {
        json!({
            "mnemonic": mnemonic,
            "operands": { "iValues": i_values, "sValues": [] },
            "type": if mnemonic == "Nop" { 2 } else { 1 },
        })
    }

    fn hide_subroutine() -> Vec<Value> {
        vec![
            instruction("Nop", &[]),
            instruction("Hide", &[]),
            instruction("Exit", &[]),
        ]
    }

    fn script(name: &str, instructions: Vec<Value>) -> NamedJsonFile {
        let count = instructions.len();
        NamedJsonFile {
            file: format!("{name}.json"),
            value: json!({
                "Name": name,
                "Segments": [{ "Label": "Main", "EntryPoint": 0, "Count": count }],
                "Mnemonics": instructions,
            }),
        }
    }

    fn make_event(
        file: &str,
        name: &str,
        cell: CellTuple,
        script_id: Option<i64>,
        entity_id: Option<i64>,
    ) -> EventTrigger {
        EventTrigger {
            file: file.to_owned(),
            name: name.to_owned(),
            cell: Some(cell),
            rect: None,
            script_id,
            object_type: Some(5),
            entity_id,
            solid: Some(Some(true)),
            encounter_group_id: None,
            monster_ids: None,
            layer: Some("entity_default".to_owned()),
            condition: None,
            inline: false,
            allowed_transport: None,
            requires_vehicle: None,
            accept_action_direction: None,
        }
    }

    #[test]
    fn solid_door_objects_and_their_hiding_scripts_export_a_door_to_switch_link() {
        // Direct unit mirror of the `test/data/export/doors.test.ts` scenario (the outer
        // `parseSubmap` wiring test stays for task 132).
        let switch_name = "sc_test_switch:测试开关";
        let entity = json!({
            "layers": [
                {
                    "objects": [
                        tile_object(
                            switch_name,
                            [8, 2],
                            5,
                            &[("collision", json!(true)), ("script_id", json!(902))],
                            Some(60),
                        ),
                        tile_object("测试门碰撞", [7, 2], 5, &[("collision", json!(true))], Some(61)),
                        tile_object(
                            "sc_test_self:自开测试门",
                            [6, 2],
                            5,
                            &[("collision", json!(true)), ("script_id", json!(903))],
                            Some(62),
                        ),
                    ]
                }
            ]
        });
        let stale = json!({
            "layers": [
                {
                    "objects": [
                        tile_object(switch_name, [2, 4], 5, &[("collision", json!(true))], Some(60))
                    ]
                }
            ]
        });

        let mut switch_instructions = vec![
            instruction("Nop", &[]),
            instruction("SetPuppet", &[0, 61, 5]),
            instruction("SetPuppet", &[1, 60, 8]),
            instruction("ExecPuppet", &[0]),
            instruction("Exit", &[]),
        ];
        switch_instructions.extend(hide_subroutine());
        switch_instructions.extend(hide_subroutine());
        let switch_script = script("sc_test_switch", switch_instructions);

        let mut self_instructions = vec![
            instruction("Nop", &[]),
            instruction("SetPuppet", &[0, 62, 4]),
            instruction("ExecPuppet", &[0]),
            instruction("Exit", &[]),
        ];
        self_instructions.extend(hide_subroutine());
        let self_script = NamedJsonFile {
            file: "sc_test_self.json".to_owned(),
            value: json!({
                "Name": "sc_test_self",
                "Segments": [
                    { "Label": "Main", "EntryPoint": 0, "Count": 4 },
                    { "Label": "Door", "EntryPoint": 4, "Count": 3 },
                ],
                "Mnemonics": self_instructions,
            }),
        };

        let mut raw_solids =
            parse_solid_objects(&entity, "entity_default.json", Some("entity_default"), None);
        raw_solids.extend(parse_solid_objects(
            &stale,
            "ev_e_test.json",
            Some("ev_e_test"),
            None,
        ));
        let solids = dedupe_solid_objects(&raw_solids);
        let solid_summary: Vec<(Option<i64>, CellTuple)> = solids
            .iter()
            .map(|solid| (solid.entity_id, solid.cell))
            .collect();
        assert_eq!(
            solid_summary,
            vec![(Some(60), [8, 2]), (Some(61), [7, 2]), (Some(62), [6, 2])]
        );

        let events = vec![
            make_event(
                "entity_default.json",
                switch_name,
                [8, 2],
                Some(902),
                Some(60),
            ),
            make_event(
                "entity_default.json",
                "sc_test_self:自开测试门",
                [6, 2],
                Some(903),
                Some(62),
            ),
        ];
        let script_names = IndexMap::from([
            (902, "sc_test_switch".to_owned()),
            (903, "sc_test_self".to_owned()),
        ]);
        let doors = parse_door_switches(
            &solids,
            &events,
            &[switch_script, self_script],
            &script_names,
        );
        let door_summary: Vec<(Option<i64>, Option<i64>, bool)> = doors
            .iter()
            .map(|door| {
                (
                    door.door.entity_id,
                    door.switch.as_ref().map(|sw| sw.entity_id),
                    door.is_self,
                )
            })
            .collect();
        assert_eq!(
            door_summary,
            vec![(Some(61), Some(60), false), (Some(62), Some(62), true)]
        );
    }

    #[test]
    fn dedupe_solid_objects_prefers_entity_default_and_preserves_event_layer_condition() {
        let condition = [EntityCondition {
            flag: "ScenarioFlag1".to_owned(),
            index: 12,
            value: 1,
        }];
        let ev_layer = json!({
            "layers": [{
                "objects": [
                    tile_object("门A", [4, 5], 5, &[("collision", json!(true))], Some(36)),
                ]
            }]
        });
        let entity_default = json!({
            "layers": [{
                "objects": [
                    tile_object(
                        "门A",
                        [4, 5],
                        5,
                        &[
                            ("collision", json!(true)),
                            ("accept_action_direction", json!(4)),
                        ],
                        Some(148),
                    ),
                    // String entity_id must be ignored because TS checks `typeof value === "number"`.
                    tile_object(
                        "字符串ID",
                        [5, 5],
                        5,
                        &[("collision", json!(true)), ("entity_id", json!("99"))],
                        None,
                    ),
                ]
            }]
        });

        let mut solids = parse_solid_objects(
            &ev_layer,
            "ev_e_0207.json",
            Some("ev_e_0207"),
            Some(&condition),
        );
        solids.extend(parse_solid_objects(
            &entity_default,
            "entity_default.json",
            Some("entity_default"),
            None,
        ));
        let deduped = dedupe_solid_objects(&solids);
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].entity_id, Some(148));
        assert_eq!(deduped[0].file, "entity_default.json");
        assert_eq!(deduped[0].condition, Some(Some(condition.to_vec())));
        assert_eq!(deduped[0].accept_action_direction, Some(Some(4)));
    }

    #[test]
    fn ambiguous_switch_events_leave_switch_unknown_and_undecidable_scripts_are_skipped() {
        let entity = json!({
            "layers": [{
                "objects": [
                    tile_object("门B", [3, 3], 5, &[("collision", json!(true))], Some(70)),
                    tile_object("门C", [4, 3], 5, &[("collision", json!(true))], Some(71)),
                ]
            }]
        });
        let solids =
            parse_solid_objects(&entity, "entity_default.json", Some("entity_default"), None);

        let mut ambiguous_ins = vec![
            instruction("Nop", &[]),
            instruction("SetPuppet", &[0, 70, 4]),
            instruction("ExecPuppet", &[0]),
            instruction("Exit", &[]),
        ];
        ambiguous_ins.extend(hide_subroutine());
        let ambiguous_script = script("sc_ambig", ambiguous_ins);

        // Puppet subroutine contains a Branch, making `program.issue` non-null.
        let undecidable_script = NamedJsonFile {
            file: "sc_undecidable.json".to_owned(),
            value: json!({
                "Name": "sc_undecidable",
                "Segments": [{ "Label": "Main", "EntryPoint": 0, "Count": 6 }],
                "Mnemonics": [
                    instruction("Nop", &[]),
                    instruction("SetPuppet", &[0, 71, 4]),
                    instruction("ExecPuppet", &[0]),
                    instruction("Exit", &[]),
                    {
                        "mnemonic": "Branch",
                        "type": 2,
                        "operands": {
                            "iValues": [1, 1, 5],
                            "rValues": [],
                            "sValues": ["ScenarioFlag1", "＝", "imm"]
                        }
                    },
                    instruction("Hide", &[]),
                ],
            }),
        };

        let events = vec![
            make_event("entity_default.json", "开关1", [1, 1], Some(10), Some(100)),
            make_event("entity_default.json", "开关2", [2, 1], Some(10), Some(101)),
            make_event("entity_default.json", "坏开关", [3, 1], Some(11), Some(102)),
        ];
        let script_names = IndexMap::from([
            (10, "sc_ambig".to_owned()),
            (11, "sc_undecidable".to_owned()),
        ]);

        let doors = parse_door_switches(
            &solids,
            &events,
            &[ambiguous_script, undecidable_script],
            &script_names,
        );
        assert_eq!(doors.len(), 1);
        assert_eq!(doors[0].door.entity_id, Some(70));
        assert_eq!(doors[0].switch, None);
        assert_eq!(doors[0].script_id, 10);
        assert_eq!(doors[0].script_name, "sc_ambig");
        assert!(!doors[0].is_self);

        let serialized = serde_json::to_value(&doors[0]).expect("serialize MapDoorSwitch");
        assert_eq!(
            serialized,
            json!({
                "door": { "entityId": 70, "cell": [3, 3], "name": "门B" },
                "switch": null,
                "scriptId": 10,
                "scriptName": "sc_ambig",
                "self": false,
            })
        );
    }
}
