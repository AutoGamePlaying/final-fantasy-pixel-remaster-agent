//! Map objects whose scripts create and mount a vehicle (`docs/migration-plan.md` §6,
//! `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/script/vehicle-mounts.ts`. Travel uses this data to hand an NPC or
//! confirm event back to the chapter plan when no parked vehicle exists on the current map.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::Path;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::export::vehicles::parse_transportation_kinds;
use crate::export::{CellTuple, GameMapFile, ManifestError, TransportKind, verify_game_export};
use crate::query::{LoadGameDataError, load_game_data};
use crate::shared::Env;

use super::bindings::BoundObjectKind;
use super::effects::{ScriptEffectPayload, SysCallMeaning, VehicleOperation};
use super::graph::{EventNode, FlagGraph};
use super::load::{LoadScriptError, load_flag_graph};

/// Trigger mode for a [`VehicleMountEvent`] (always `"confirm"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VehicleMountTrigger {
    Confirm,
}

/// One NPC object whose script creates and mounts a non-walking vehicle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VehicleMountEvent {
    pub map_id: i64,
    pub object_name: String,
    pub object_kind: BoundObjectKind,
    pub entity_id: Option<i64>,
    pub file: Option<String>,
    pub cell: Option<CellTuple>,
    pub script_id: Option<i64>,
    pub trigger: VehicleMountTrigger,
    pub vehicle: TransportKind,
}

/// Errors returned by [`load_vehicle_mount_events`].
#[derive(Debug, Error)]
pub enum LoadVehicleMountsError {
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error(transparent)]
    Script(#[from] LoadScriptError),
    #[error(transparent)]
    GameData(#[from] LoadGameDataError),
    #[error("读取载具表 {path} 失败：{source}")]
    ReadTransportationCsv {
        path: String,
        #[source]
        source: io::Error,
    },
}

fn mount_effect<V: Copy + Into<TransportKind>>(
    node: &EventNode,
    kinds: &IndexMap<i64, V>,
) -> Option<TransportKind> {
    let mut vehicle: Option<TransportKind> = None;
    let mut mounts = false;
    for entry in &node.effects {
        match &entry.effect.payload {
            ScriptEffectPayload::StateChange {
                operation,
                operands,
                ..
            } => {
                if operation == "SetVehicle" {
                    vehicle = operands
                        .i_values
                        .first()
                        .and_then(|id| kinds.get(id).copied().map(Into::into));
                }
                if operation == "OnTheVehicle" {
                    mounts = true;
                }
            }
            ScriptEffectPayload::SysCall {
                meaning: SysCallMeaning::Vehicle { operation, .. },
                ..
            } => {
                mounts = *operation == VehicleOperation::Mount;
            }
            _ => {}
        }
    }
    if mounts && vehicle != Some(TransportKind::Walk) {
        vehicle
    } else {
        None
    }
}

fn object_file(map: Option<&GameMapFile>, node: &EventNode) -> Option<String> {
    if node.object_kind != BoundObjectKind::Npc {
        return node.layer.as_deref().map(|layer| format!("{layer}.json"));
    }
    map.and_then(|map| map.npcs.iter().find(|row| row.entity_id == node.entity_id))
        .map(|npc| npc.file.clone())
}

/// Extracts NPC objects whose scripts set and mount a vehicle from `graph` and `maps`.
pub fn vehicle_mount_events<M: Borrow<GameMapFile>, V: Copy + Into<TransportKind>>(
    graph: &FlagGraph,
    maps: &[M],
    transportation_kinds: &IndexMap<i64, V>,
) -> Vec<VehicleMountEvent> {
    let maps_by_id: HashMap<i64, &GameMapFile> = maps
        .iter()
        .map(|entry| {
            let map = entry.borrow();
            (map.id, map)
        })
        .collect();
    let mut found = Vec::new();
    for node in &graph.nodes {
        let Some(vehicle) = mount_effect(node, transportation_kinds) else {
            continue;
        };
        if node.object_kind != BoundObjectKind::Npc {
            continue;
        }
        found.push(VehicleMountEvent {
            map_id: node.map_id,
            object_name: node.object_name.clone(),
            object_kind: node.object_kind,
            entity_id: node.entity_id,
            file: object_file(maps_by_id.get(&node.map_id).copied(), node),
            cell: node.cell,
            script_id: Some(node.script_id),
            trigger: VehicleMountTrigger::Confirm,
            vehicle,
        });
    }
    found
}

/// Loads one title's flag graph, offline maps, and `transportation.csv` to collect vehicle mount
/// events.
pub fn load_vehicle_mount_events(
    game: &str,
    env: &Env,
) -> Result<Vec<VehicleMountEvent>, LoadVehicleMountsError> {
    let verified = verify_game_export(game, env)?;
    let csv_path = Path::new(&verified.directory)
        .join("Data")
        .join("Master")
        .join("transportation.csv");
    let graph = load_flag_graph(game, env)?;
    let data = load_game_data(game, env)?;
    let csv = fs::read_to_string(&csv_path).map_err(|source| {
        LoadVehicleMountsError::ReadTransportationCsv {
            path: csv_path.to_string_lossy().into_owned(),
            source,
        }
    })?;
    Ok(vehicle_mount_events(
        &graph,
        &data.maps,
        &parse_transportation_kinds(&csv),
    ))
}

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;
    use serde_json::{Value, json};

    use crate::export::{GameMapFile, TransportKind, parse_game_map_file};
    use crate::script::bindings::BoundObjectKind;
    use crate::script::files::{ScriptFile, ScriptFileIndex, ScriptSource};
    use crate::script::graph::build_flag_graph;

    use super::{VehicleMountEvent, VehicleMountTrigger, vehicle_mount_events};

    fn instruction(mnemonic: &str, i_values: &[i64], s_values: &[&str]) -> Value {
        json!({
            "mnemonic": mnemonic,
            "type": 1,
            "operands": { "iValues": i_values, "rValues": [], "sValues": s_values }
        })
    }

    fn program(name: &str, instructions: Vec<Value>) -> Value {
        json!({
            "Name": name,
            "Segments": [{ "Label": "main", "EntryPoint": 0, "Count": instructions.len() }],
            "Mnemonics": instructions,
        })
    }

    fn script_file(name: &str, value: Value) -> ScriptFile {
        ScriptFile {
            name: name.to_owned(),
            aliases: vec![name.to_owned()],
            source: ScriptSource::Disk,
            location: format!("Res/Map/Map_Test/Map_90010/{name}.json"),
            value: value.into(),
        }
    }

    fn script_index(files: Vec<ScriptFile>) -> ScriptFileIndex {
        let mut by_name: IndexMap<String, Vec<ScriptFile>> = IndexMap::new();
        for file in &files {
            for alias in &file.aliases {
                by_name
                    .entry(alias.to_lowercase())
                    .or_default()
                    .push(file.clone());
            }
        }
        ScriptFileIndex { files, by_name }
    }

    fn make_map(id: i64, name: &str, extra: Value) -> GameMapFile {
        let mut base = json!({
            "id": id,
            "name": name,
            "packageName": "Map_Test",
            "assetName": name.to_lowercase(),
            "width": 20,
            "height": 20,
            "events": [],
            "exits": [],
            "points": [],
            "npcs": [],
            "chests": [],
            "jumps": [],
            "hiddenItems": [],
            "savePoints": [],
            "restorePoints": [],
            "moveAreas": [],
            "collision": [],
            "damage": [],
            "hiddenPassages": [],
            "toLayers": [],
            "unresolved": [],
        });
        if let (Some(target), Some(patch)) = (base.as_object_mut(), extra.as_object()) {
            for (key, value) in patch {
                target.insert(key.clone(), value.clone());
            }
        }
        parse_game_map_file(&base).expect("valid test map")
    }

    /// Ported from `test/data/script/map-edges.test.ts` ("骑乘事件只从 SetVehicle 与实际上车指令识别并保留 NPC 引用").
    #[test]
    fn vehicle_mount_events_require_set_vehicle_plus_mount_and_preserve_npc_reference() {
        let scripts = script_index(vec![script_file(
            "sc_mount",
            program(
                "sc_mount",
                vec![
                    instruction("SetVehicle", &[3, 90010, 4, 5], &[]),
                    instruction("SysCall", &[0], &["乗り物に乗る：チョコボ"]),
                    instruction("Exit", &[], &[]),
                ],
            ),
        )]);
        let bound = make_map(
            90010,
            "Map_90010",
            json!({
                "events": [
                    {
                        "file": "entity_default.json",
                        "name": "测试坐骑",
                        "cell": [4, 5],
                        "rect": { "x1": 4, "y1": 5, "x2": 4, "y2": 5 },
                        "scriptId": 14,
                        "objectType": 6,
                        "entityId": 14,
                        "encounterGroupId": null,
                        "monsterIds": null,
                        "layer": "entity_default",
                        "condition": null,
                        "inline": false,
                    }
                ],
                "npcs": [
                    {
                        "cell": [4, 5],
                        "name": "测试坐骑",
                        "objectType": 6,
                        "file": "entity_default.json",
                        "entityId": 14,
                        "messageKey": null,
                        "scriptId": 14,
                        "shopId": null,
                    }
                ],
            }),
        );
        let graph = build_flag_graph(
            std::slice::from_ref(&bound),
            &scripts,
            &IndexMap::from([(14, "sc_mount".to_owned())]),
        )
        .expect("flag graph builds");
        let maps = [bound];
        assert_eq!(
            vehicle_mount_events(
                &graph,
                &maps,
                &IndexMap::from([(3, TransportKind::Chocobo)])
            ),
            vec![VehicleMountEvent {
                map_id: 90010,
                object_name: "测试坐骑".to_owned(),
                object_kind: BoundObjectKind::Npc,
                entity_id: Some(14),
                file: Some("entity_default.json".to_owned()),
                cell: Some([4, 5]),
                script_id: Some(14),
                trigger: VehicleMountTrigger::Confirm,
                vehicle: TransportKind::Chocobo,
            }]
        );
        assert!(
            vehicle_mount_events(
                &graph,
                &maps,
                &IndexMap::from([(99, TransportKind::Chocobo)])
            )
            .is_empty()
        );
    }
}
