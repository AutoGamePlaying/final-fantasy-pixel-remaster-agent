//! Script-driven map edges for M2b (`docs/migration-plan.md` §6, `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/script/map-edges.ts`: an object (step plate, switch, lever, elevator,
//! teleport) whose script effect is `ChangeMap(map, point)`. The start cell and trigger kind come
//! from the bound event, the landing from `world::landings` `PointIn` rules, and the condition
//! from the flag graph. Exits already in the exported map's `exits` are counted but not repeated.

use std::borrow::Borrow;
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::export::{CellTuple, EntityConditions, EventTrigger, GameMapFile, MapExit, MapExitKind};
use crate::world::landings::find_exit_landing;

use super::bindings::BoundObjectKind;
use super::cfg::{Condition, PathCondition, PathNode};
use super::conditions::{FlagRead, flag_reads};
use super::effects::{EffectOccurrence, ScriptEffectPayload};
use super::graph::{EventNode, FlagGraph};

/// How a script-driven map edge is activated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScriptMapEdgeTrigger {
    Step,
    Interact,
}

/// One script-driven `ChangeMap` transition edge derived from a bound event object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptMapEdge {
    pub map_id: i64,
    pub map_name: String,
    pub cell: Option<CellTuple>,
    pub trigger: ScriptMapEdgeTrigger,
    pub object_name: String,
    pub script_name: String,
    pub script_id: i64,
    pub layer: Option<String>,
    pub to_map: Option<i64>,
    pub to_point: Option<i64>,
    pub landing: Option<CellTuple>,
    pub landing_layer: Option<i32>,
    pub condition: PathCondition,
    /// The exported event's own flags, unchanged; `None` (`null`) means the opening flow was
    /// unreadable.
    pub entity_condition: EntityConditions,
    pub uncertain: bool,
    pub reason: Option<String>,
}

/// Collection of non-exported script-driven map edges plus candidate/dedup counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptMapEdges {
    /// Only edges not already present in the exported map's exits.
    pub edges: Vec<ScriptMapEdge>,
    /// Every `ChangeMap` effect seen before de-duplication, including already exported exits.
    pub candidate_count: usize,
    pub exported_count: usize,
}

struct EventSource<'a> {
    node: &'a EventNode,
    map: &'a GameMapFile,
    event: Option<&'a EventTrigger>,
    object_type: Option<i64>,
}

struct EdgeLanding {
    cell: CellTuple,
    layer: Option<i32>,
}

#[derive(PartialEq, Eq, Hash)]
struct EdgeKey {
    map_id: i64,
    cell: Option<CellTuple>,
    trigger: ScriptMapEdgeTrigger,
    to_map: Option<i64>,
    to_point: Option<i64>,
    script_name: String,
}

fn same_cell(left: Option<CellTuple>, right: Option<CellTuple>) -> bool {
    matches!((left, right), (Some(a), Some(b)) if a == b)
}

fn source_of<'a>(
    graph: &'a FlagGraph,
    maps: &HashMap<i64, &'a GameMapFile>,
) -> Vec<EventSource<'a>> {
    let nodes: HashMap<&str, &EventNode> = graph
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect();
    let mut sources = Vec::new();
    for binding in &graph.bindings {
        let Some(&map) = maps.get(&binding.map.id) else {
            continue;
        };
        for object in &binding.objects {
            let Some(&node) = nodes.get(object.id.as_str()) else {
                continue;
            };
            let event = binding.map.events.iter().find(|candidate| {
                candidate.script_id == Some(node.script_id)
                    && same_cell(candidate.cell, node.cell)
                    && candidate.layer == node.layer
                    && (node.entity_id.is_none() || candidate.entity_id == node.entity_id)
            });
            sources.push(EventSource {
                node,
                map,
                event,
                object_type: object.object_type,
            });
        }
    }
    sources
}

fn trigger_of(object_type: Option<i64>, object_kind: BoundObjectKind) -> ScriptMapEdgeTrigger {
    if object_type == Some(2) {
        return ScriptMapEdgeTrigger::Step;
    }
    if object_kind == BoundObjectKind::Npc {
        return ScriptMapEdgeTrigger::Interact;
    }
    ScriptMapEdgeTrigger::Interact
}

fn cell_of(event: Option<&EventTrigger>, node: &EventNode) -> Option<CellTuple> {
    if let Some(cell) = node.cell {
        return Some(cell);
    }
    if let Some(cell) = event.and_then(|ev| ev.cell) {
        return Some(cell);
    }
    if let Some(rect) = event.and_then(|ev| ev.rect) {
        return Some([rect.x1, rect.y1]);
    }
    None
}

fn path_unknown(path: &PathCondition) -> bool {
    let mut memo = HashMap::new();
    path_unknown_memo(path, &mut memo)
}

fn path_unknown_memo(path: &PathCondition, memo: &mut HashMap<*const PathNode, bool>) -> bool {
    if let Some(&cached) = memo.get(&path.as_ptr()) {
        return cached;
    }
    let result = match path.node() {
        PathNode::Unknown { .. } => true,
        PathNode::Atom { condition } => matches!(condition, Condition::Unknown { .. }),
        PathNode::Not { value } => path_unknown_memo(value, memo),
        PathNode::All { values } | PathNode::Any { values } => {
            values.iter().any(|value| path_unknown_memo(value, memo))
        }
        PathNode::Always => false,
    };
    memo.insert(path.as_ptr(), result);
    result
}

fn exported_exit(
    map: &GameMapFile,
    cell: Option<CellTuple>,
    to_map: Option<i64>,
    to_point: Option<i64>,
) -> bool {
    let (Some(cell), Some(to_map)) = (cell, to_map) else {
        return false;
    };
    map.exits
        .iter()
        .any(|exit| exit.cell == cell && exit.to_map == to_map && exit.to_point == to_point)
}

fn landing_of(
    maps: &HashMap<i64, &GameMapFile>,
    source_map: i64,
    cell: Option<CellTuple>,
    to_map: Option<i64>,
    to_point: Option<i64>,
) -> Option<EdgeLanding> {
    let to_map = to_map.filter(|&id| id > 0)?;
    maps.get(&to_map)?;
    let exit = MapExit {
        cell: cell.unwrap_or([0, 0]),
        name: String::new(),
        to_map,
        to_point,
        kind: MapExitKind::Event,
        layer: None,
        condition: None,
        allowed_transport: None,
        requires_vehicle: None,
        vehicle_after_exit: None,
        vehicle_source: None,
    };
    let landing = find_exit_landing(maps, source_map, &exit)?;
    Some(EdgeLanding {
        cell: landing.cell,
        layer: landing.layer,
    })
}

fn reasons_for(
    cell: Option<CellTuple>,
    to_map: Option<i64>,
    to_point: Option<i64>,
    maps: &HashMap<i64, &GameMapFile>,
    landing: Option<&EdgeLanding>,
    path: &PathCondition,
    occurrence: EffectOccurrence,
) -> Vec<String> {
    let mut reasons = Vec::new();
    if cell.is_none() {
        reasons.push("触发格查不到".to_owned());
    }
    match to_map {
        None => reasons.push("ChangeMap 没有目标地图".to_owned()),
        Some(id) if id <= 0 => reasons.push("ChangeMap 没有目标地图".to_owned()),
        Some(id) if !maps.contains_key(&id) => {
            reasons.push(format!("目标地图 {id} 不在导出里"));
        }
        Some(_) => {}
    }
    if !matches!(to_point, Some(point) if point > 0) {
        reasons.push("ChangeMap 没有到达点".to_owned());
    }
    if let Some(id) = to_map
        && maps.contains_key(&id)
        && landing.is_none()
    {
        let point_text = to_point.map_or_else(|| "?".to_owned(), |point| point.to_string());
        reasons.push(format!("目标地图 {id} 的到达点 {point_text} 查不到落点"));
    }
    if path_unknown(path) {
        reasons.push("触发条件不完整".to_owned());
    }
    if occurrence == EffectOccurrence::Unknown {
        reasons.push("效果出现条件未知".to_owned());
    }
    reasons
}

/// Builds one edge per `ChangeMap` effect, keeping uncertain edges with their reasons.
pub fn script_map_edges<M: Borrow<GameMapFile>>(graph: &FlagGraph, maps: &[M]) -> ScriptMapEdges {
    let by_id: HashMap<i64, &GameMapFile> = maps
        .iter()
        .map(|entry| {
            let map = entry.borrow();
            (map.id, map)
        })
        .collect();
    let mut edges = Vec::new();
    let mut seen: HashSet<EdgeKey> = HashSet::new();
    let mut candidate_count = 0_usize;
    let mut exported_count = 0_usize;

    for source in source_of(graph, &by_id) {
        let cell = cell_of(source.event, source.node);
        let trigger = trigger_of(source.object_type, source.node.object_kind);
        let entity_condition = source.event.and_then(|event| event.condition.clone());
        for item in &source.node.effects {
            let ScriptEffectPayload::MapChange {
                map_id,
                arrival_point,
                ..
            } = &item.effect.payload
            else {
                continue;
            };
            candidate_count += 1;
            let to_map = *map_id;
            let to_point = arrival_point.filter(|&point| point > 0);
            if exported_exit(source.map, cell, to_map, to_point) {
                exported_count += 1;
                continue;
            }
            let landing = landing_of(&by_id, source.node.map_id, cell, to_map, to_point);
            let path = &item.path;
            let reason = reasons_for(
                cell,
                to_map,
                to_point,
                &by_id,
                landing.as_ref(),
                path,
                item.effect.occurrence,
            )
            .join("；");
            let key = EdgeKey {
                map_id: source.node.map_id,
                cell,
                trigger,
                to_map,
                to_point,
                script_name: item.script_name.clone(),
            };
            if !seen.insert(key) {
                continue;
            }
            edges.push(ScriptMapEdge {
                map_id: source.node.map_id,
                map_name: source.node.map_name.clone(),
                cell,
                trigger,
                object_name: source.node.object_name.clone(),
                script_name: item.script_name.clone(),
                script_id: source.node.script_id,
                layer: source.node.layer.clone(),
                to_map,
                to_point,
                landing: landing.as_ref().map(|entry| entry.cell),
                landing_layer: landing.as_ref().and_then(|entry| entry.layer),
                condition: path.clone(),
                entity_condition: entity_condition.clone(),
                uncertain: !reason.is_empty(),
                reason: (!reason.is_empty()).then_some(reason),
            });
        }
    }

    ScriptMapEdges {
        edges,
        candidate_count,
        exported_count,
    }
}

/// Flags a caller can use to reason about the edge condition; the raw path stays on the edge.
pub fn script_map_edge_flags(edge: &ScriptMapEdge) -> Vec<FlagRead> {
    flag_reads(&edge.condition)
}

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;
    use serde_json::{Value, json};

    use crate::export::{EntityCondition, GameMapFile, parse_game_map_file};
    use crate::query::{script_map_edges_for_map, uncertain_script_map_edges_for_map};
    use crate::script::conditions::{FlagRead, FlagState, Truth, evaluate_path, flag_reads};
    use crate::script::files::{ScriptFile, ScriptFileIndex, ScriptSource};
    use crate::script::graph::build_flag_graph;

    use super::{ScriptMapEdgeTrigger, script_map_edge_flags, script_map_edges};

    fn script_file(name: &str, value: Value) -> ScriptFile {
        ScriptFile {
            name: name.to_owned(),
            aliases: vec![name.to_owned()],
            source: ScriptSource::Disk,
            location: format!("Res/Map/Map_Test/Map_90010/{name}.json"),
            value: value.into(),
        }
    }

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
        parse_game_map_file(&base).unwrap_or_else(|| panic!("invalid test map {id}"))
    }

    fn make_event(
        name: &str,
        cell: [i64; 2],
        script_id: i64,
        object_type: i64,
        condition: Value,
    ) -> Value {
        json!({
            "file": "entity_default.json",
            "name": name,
            "cell": cell,
            "rect": { "x1": cell[0], "y1": cell[1], "x2": cell[0], "y2": cell[1] },
            "scriptId": script_id,
            "objectType": object_type,
            "entityId": script_id,
            "encounterGroupId": null,
            "monsterIds": null,
            "layer": "entity_default",
            "condition": condition,
            "inline": false,
        })
    }

    fn built_edges() -> super::ScriptMapEdges {
        let scripts = script_index(vec![
            script_file(
                "sc_step",
                program(
                    "sc_step",
                    vec![
                        instruction("ChangeMap", &[90020, 1], &[]),
                        instruction("Exit", &[], &[]),
                    ],
                ),
            ),
            script_file(
                "sc_interact",
                program(
                    "sc_interact",
                    vec![
                        instruction("ChangeMap", &[90020, 2], &[]),
                        instruction("Exit", &[], &[]),
                    ],
                ),
            ),
            script_file(
                "sc_missing",
                program(
                    "sc_missing",
                    vec![
                        instruction("ChangeMap", &[90020, 99], &[]),
                        instruction("Exit", &[], &[]),
                    ],
                ),
            ),
            script_file(
                "sc_exported",
                program(
                    "sc_exported",
                    vec![
                        instruction("ChangeMap", &[90020, 3], &[]),
                        instruction("Exit", &[], &[]),
                    ],
                ),
            ),
            script_file(
                "sc_no_change",
                program("sc_no_change", vec![instruction("Exit", &[], &[])]),
            ),
        ]);
        let names = IndexMap::from([
            (1, "sc_step".to_owned()),
            (2, "sc_interact".to_owned()),
            (3, "sc_missing".to_owned()),
            (4, "sc_exported".to_owned()),
            (5, "sc_no_change".to_owned()),
        ]);
        let maps = vec![
            make_map(
                90010,
                "Map_90010",
                json!({
                    "events": [
                        make_event(
                            "踩上换图",
                            [2, 2],
                            1,
                            2,
                            json!([{ "flag": "ScenarioFlagTest", "index": 5, "value": 1 }]),
                        ),
                        make_event("调查换图", [3, 3], 2, 5, Value::Null),
                        make_event("点查不到", [5, 5], 3, 2, Value::Null),
                        make_event("普通出口重复", [4, 4], 4, 2, Value::Null),
                        make_event("没有换图", [6, 6], 5, 5, Value::Null),
                    ],
                    "exits": [{ "cell": [4, 4], "name": "普通出口", "toMap": 90020, "toPoint": 3, "kind": "goto" }],
                }),
            ),
            make_map(
                90020,
                "Map_90020",
                json!({
                    "points": [
                        { "id": 1, "cell": [10, 10] },
                        { "id": 2, "cell": [11, 11] },
                        { "id": 3, "cell": [12, 12] },
                    ],
                }),
            ),
        ];
        let graph = build_flag_graph(&maps, &scripts, &names).expect("flag graph builds");
        script_map_edges(&graph, &maps)
    }

    /// Ported from `test/data/script/map-edges.test.ts`.
    #[test]
    fn step_and_interact_change_map_scripts_become_edges_with_flag_conditions() {
        let result = built_edges();
        let step = result
            .edges
            .iter()
            .find(|edge| edge.object_name == "踩上换图")
            .expect("step edge present");
        let interact = result
            .edges
            .iter()
            .find(|edge| edge.object_name == "调查换图")
            .expect("interact edge present");
        assert_eq!(step.trigger, ScriptMapEdgeTrigger::Step);
        assert_eq!(interact.trigger, ScriptMapEdgeTrigger::Interact);
        assert_eq!(step.cell, Some([2, 2]));
        assert_eq!(step.to_map, Some(90020));
        assert_eq!(step.to_point, Some(1));
        assert_eq!(step.landing, Some([10, 10]));
        assert!(!step.uncertain);
        assert_eq!(
            step.entity_condition,
            Some(vec![EntityCondition {
                flag: "ScenarioFlagTest".to_owned(),
                index: 5,
                value: 1,
            }])
        );
        let expected_reads = vec![FlagRead {
            flag: "ScenarioFlagTest".to_owned(),
            index: 5,
        }];
        assert_eq!(flag_reads(&step.condition), expected_reads);
        assert_eq!(script_map_edge_flags(step), expected_reads);
        assert_eq!(
            evaluate_path(
                &step.condition,
                &FlagState::from([("ScenarioFlagTest[5]".to_owned(), 1)])
            ),
            Truth::True
        );
        assert_eq!(
            evaluate_path(
                &step.condition,
                &FlagState::from([("ScenarioFlagTest[5]".to_owned(), 0)])
            ),
            Truth::False
        );
        assert_eq!(interact.landing, Some([11, 11]));
        assert!(!interact.uncertain);
    }

    /// Ported from `test/data/script/map-edges.test.ts`.
    #[test]
    fn missing_target_point_stays_in_edges_marked_uncertain_with_reason() {
        let result = built_edges();
        let missing = result
            .edges
            .iter()
            .find(|edge| edge.object_name == "点查不到")
            .expect("missing point edge present");
        assert_eq!(missing.to_point, Some(99));
        assert_eq!(missing.landing, None);
        assert!(missing.uncertain);
        let reason = missing.reason.as_deref().unwrap_or("");
        assert!(
            reason.contains("99") && reason.contains("查不到落点"),
            "{reason}"
        );
    }

    /// Ported from `test/data/script/map-edges.test.ts`.
    #[test]
    fn exported_exits_are_deduplicated_while_preserving_candidate_and_exported_counts() {
        let result = built_edges();
        assert!(
            !result
                .edges
                .iter()
                .any(|edge| edge.object_name == "普通出口重复")
        );
        assert_eq!(result.candidate_count, 4);
        assert_eq!(result.exported_count, 1);
        assert_eq!(result.edges.len(), 3);
        assert!(
            !result
                .edges
                .iter()
                .any(|edge| edge.object_name == "没有换图")
        );
    }

    /// Ported from `test/data/script/map-edges.test.ts`.
    #[test]
    fn map_scoped_and_uncertain_queries_filter_edges_by_start_map() {
        let result = built_edges();
        let edges = script_map_edges_for_map(&result.edges, 90010);
        assert_eq!(edges.reason, None);
        assert_eq!(edges.values.len(), 3);
        let uncertain = uncertain_script_map_edges_for_map(&result.edges, 90010);
        let uncertain_names: Vec<&str> = uncertain
            .values
            .iter()
            .map(|edge| edge.object_name.as_str())
            .collect();
        assert_eq!(uncertain_names, vec!["点查不到"]);
        let none = script_map_edges_for_map(&result.edges, 90020);
        assert!(none.values.is_empty());
        assert!(none.reason.as_deref().unwrap_or("").contains("90020"));
    }
}
