//! Event-level flag graph.
//!
//! Corresponds to `src/data/script/graph.ts`. Each node starts at a bound map object; battle
//! continuations, `ChangeScript` chains, and post-`ChangeMap` scripts are followed and their
//! effects attributed to the starting event. Edges go from a flag writer to every event condition
//! that reads that flag.

use std::borrow::Borrow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::export::{CellTuple, GameMapFile};

use super::bindings::{
    BindingIssue, BindingIssueKind, BoundObject, BoundObjectKind, MapBinding, MapBindings,
    ParsedScriptCache, ResolvedScript, ScriptResolution, bind_map_scripts_with_cache,
    resolve_map_script_with_cache,
};
use super::cfg::{Condition, PathCondition, PathNode, StateKind, ValueOperand, all_conditions};
use super::conditions::{flag_key, flag_reads};
use super::effects::{ScriptEffect, ScriptEffectPayload, ScriptSummary, summarize_script};
use super::files::ScriptFileIndex;
use super::ir::{ScriptParseError, main_entry_point};

/// One script effect attributed to an event node after following continuations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventEffect {
    pub script_name: String,
    pub script_location: String,
    pub instruction_index: usize,
    pub path: PathCondition,
    pub after_battle: bool,
    pub effect: ScriptEffect,
}

/// One flag write effect flattened onto its owning [`EventNode`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventFlagWrite {
    pub flag: String,
    pub index: i64,
    pub value: bool,
    pub path: PathCondition,
    pub after_battle: bool,
    pub script_name: String,
}

/// Context in which an event reads a flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EventFlagReadKind {
    Availability,
    EffectPath,
    Condition,
}

/// One flag read attributed to an [`EventNode`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventFlagRead {
    pub flag: String,
    pub index: i64,
    pub path: PathCondition,
    pub kind: EventFlagReadKind,
    pub script_name: String,
}

/// Event-level node in the flag graph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventNode {
    pub id: String,
    pub map_id: i64,
    pub map_name: String,
    pub object_kind: BoundObjectKind,
    pub object_name: String,
    pub cell: Option<CellTuple>,
    pub entity_id: Option<i64>,
    pub script_id: i64,
    pub script_name: String,
    pub script_location: String,
    pub layer: Option<String>,
    pub availability: PathCondition,
    pub effects: Vec<EventEffect>,
    pub writes: Vec<EventFlagWrite>,
    pub reads: Vec<EventFlagRead>,
}

/// Directed dependency edge from a flag writer event to a flag reader event.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlagDependencyEdge {
    pub from_event_id: String,
    pub to_event_id: String,
    pub flag: String,
    pub index: i64,
    pub value_written: bool,
    pub read_kind: EventFlagReadKind,
}

/// Diagnostic emitted during map binding or continuation expansion (`GraphIssue extends BindingIssue`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphIssue {
    pub map_id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_name: Option<String>,
    pub kind: BindingIssueKind,
    pub reason: String,
    pub candidates: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
}

impl GraphIssue {
    fn from_binding(issue: BindingIssue, event_id: Option<String>) -> Self {
        Self {
            map_id: issue.map_id,
            object_name: issue.object_name,
            script_id: issue.script_id,
            script_name: issue.script_name,
            kind: issue.kind,
            reason: issue.reason,
            candidates: issue.candidates,
            event_id,
        }
    }
}

/// Per-map summary of solved `SetEntities` layer visibility sites.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapLayerConditionStat {
    pub map_id: i64,
    pub map_name: String,
    pub script_name: Option<String>,
    pub sites: usize,
    pub solved: usize,
    pub issues: Vec<String>,
}

/// Complete event-level flag graph for a title.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlagGraph {
    pub nodes: Vec<EventNode>,
    pub edges: Vec<FlagDependencyEdge>,
    pub bindings: Vec<MapBinding>,
    pub issues: Vec<GraphIssue>,
    pub layer_stats: Vec<MapLayerConditionStat>,
}

struct ChainContext {
    path: PathCondition,
    after_battle: bool,
    selection_offset: i64,
}

struct CollectState<'a> {
    effects: &'a mut Vec<EventEffect>,
    reads: &'a mut Vec<EventFlagRead>,
    issues: &'a mut Vec<GraphIssue>,
    event_id: &'a str,
}

struct BuildCaches<'a> {
    maps_by_id: &'a HashMap<i64, &'a GameMapFile>,
    scripts: &'a ScriptFileIndex,
    parsed_scripts: &'a mut ParsedScriptCache,
    summaries: &'a mut HashMap<String, Arc<ScriptSummary>>,
}

struct ContinuationTarget {
    name: String,
    map_id: i64,
    after_battle: bool,
}

/// Builds the full event-level [`FlagGraph`] from exported maps, raw scripts, and `script.csv`.
pub fn build_flag_graph<M: Borrow<GameMapFile>>(
    maps: &[M],
    scripts: &ScriptFileIndex,
    script_names: &IndexMap<i64, String>,
) -> Result<FlagGraph, ScriptParseError> {
    let (bound, mut parsed_scripts, visibility_issues) =
        bind_map_scripts_with_cache(maps, scripts, script_names)?;
    build_flag_graph_from_bindings(
        bound,
        visibility_issues,
        maps,
        scripts,
        &mut parsed_scripts,
        &mut HashMap::new(),
    )
}

fn build_flag_graph_from_bindings<M: Borrow<GameMapFile>>(
    bound: MapBindings,
    visibility_issues: Vec<Vec<String>>,
    maps: &[M],
    scripts: &ScriptFileIndex,
    parsed_scripts: &mut ParsedScriptCache,
    summaries: &mut HashMap<String, Arc<ScriptSummary>>,
) -> Result<FlagGraph, ScriptParseError> {
    let maps_by_id: HashMap<i64, &GameMapFile> = maps
        .iter()
        .map(|map| (map.borrow().id, map.borrow()))
        .collect();
    let mut issues: Vec<GraphIssue> = bound
        .issues
        .iter()
        .cloned()
        .map(|issue| GraphIssue::from_binding(issue, None))
        .collect();
    let layer_stats = bound
        .maps
        .iter()
        .zip(visibility_issues)
        .map(|(binding, map_issues)| layer_stat(binding, map_issues))
        .collect();
    let mut nodes = Vec::new();
    let mut caches = BuildCaches {
        maps_by_id: &maps_by_id,
        scripts,
        parsed_scripts,
        summaries,
    };
    for binding in &bound.maps {
        for object in &binding.objects {
            nodes.push(build_node(object, binding, &mut caches, &mut issues)?);
        }
    }

    caches.summaries.clear();
    caches.parsed_scripts.clear();
    let edges = build_edges(&nodes);

    Ok(FlagGraph {
        nodes,
        edges,
        bindings: bound.maps,
        issues: unique_graph_issues(issues),
        layer_stats,
    })
}

fn summary_of(
    resolved: &ResolvedScript,
    summaries: &mut HashMap<String, Arc<ScriptSummary>>,
) -> Arc<ScriptSummary> {
    if let Some(cached) = summaries.get(&resolved.file.location) {
        return Arc::clone(cached);
    }
    let summary = Arc::new(summarize_script(&resolved.script));
    summaries.insert(resolved.file.location.clone(), Arc::clone(&summary));
    summary
}

fn build_node(
    object: &BoundObject,
    binding: &MapBinding,
    caches: &mut BuildCaches<'_>,
    issues: &mut Vec<GraphIssue>,
) -> Result<EventNode, ScriptParseError> {
    let mut effects = Vec::new();
    let mut collected_reads = Vec::new();
    let mut state = CollectState {
        effects: &mut effects,
        reads: &mut collected_reads,
        issues,
        event_id: &object.id,
    };
    collect_effects(
        &object.resolved,
        object.map_id,
        &ChainContext {
            path: object.availability.clone(),
            after_battle: false,
            selection_offset: 0,
        },
        caches,
        &mut state,
        &HashSet::new(),
        0,
    )?;

    let writes: Vec<EventFlagWrite> = effects.iter().filter_map(event_write).collect();
    let mut reads: Vec<EventFlagRead> = flag_reads(&object.availability)
        .into_iter()
        .map(|read| EventFlagRead {
            flag: read.flag,
            index: read.index,
            path: object.availability.clone(),
            kind: EventFlagReadKind::Availability,
            script_name: object.script_name.clone(),
        })
        .collect();
    reads.extend(collected_reads);
    reads.shrink_to_fit();
    effects.shrink_to_fit();

    let object_kind = if is_exit_object(object, &binding.map, &effects) {
        BoundObjectKind::Exit
    } else {
        object.object_kind
    };

    Ok(EventNode {
        id: object.id.clone(),
        map_id: object.map_id,
        map_name: object.map_name.clone(),
        object_kind,
        object_name: object.object_name.clone(),
        cell: object.cell,
        entity_id: object.entity_id,
        script_id: object.script_id,
        script_name: object.script_name.clone(),
        script_location: object.resolved.file.location.clone(),
        layer: object.layer.clone(),
        availability: object.availability.clone(),
        effects,
        writes,
        reads,
    })
}

fn collect_effects(
    resolved: &ResolvedScript,
    map_id: i64,
    context: &ChainContext,
    caches: &mut BuildCaches<'_>,
    state: &mut CollectState<'_>,
    visited: &HashSet<String>,
    depth: usize,
) -> Result<(), ScriptParseError> {
    let visit_key = format!(
        "{map_id}:{}:{}",
        resolved.file.location, context.after_battle
    );
    if visited.contains(&visit_key) || depth >= 64 {
        state.issues.push(GraphIssue {
            map_id,
            object_name: None,
            script_id: None,
            script_name: Some(resolved.name.clone()),
            kind: BindingIssueKind::InvalidCondition,
            reason: format!(
                "事件 {} 的接续链在 {} 形成循环或超过 64 层",
                state.event_id, resolved.name
            ),
            candidates: Vec::new(),
            event_id: Some(state.event_id.to_owned()),
        });
        return Ok(());
    }

    let mut next_visited = visited.clone();
    next_visited.insert(visit_key);

    let summary = summary_of(resolved, caches.summaries);
    let main_entry = main_entry_point(&resolved.script);

    for condition in &summary.conditions {
        if condition.entry_point != main_entry {
            continue;
        }
        let shifted = if context.selection_offset > 0 {
            shift_selection_path(&condition.path, context.selection_offset)
        } else {
            condition.path.clone()
        };
        let path = all_conditions([context.path.clone(), shifted]);
        for read in flag_reads(&condition.condition) {
            state.reads.push(EventFlagRead {
                flag: read.flag,
                index: read.index,
                path: path.clone(),
                kind: EventFlagReadKind::Condition,
                script_name: resolved.name.clone(),
            });
        }
    }

    for effect in summary
        .effects
        .iter()
        .filter(|effect| effect.entry_point == main_entry)
    {
        let shifted = if context.selection_offset > 0 {
            shift_selection_path(&effect.path, context.selection_offset)
        } else {
            effect.path.clone()
        };
        let path = all_conditions([context.path.clone(), shifted]);
        state.effects.push(EventEffect {
            script_name: resolved.name.clone(),
            script_location: resolved.file.location.clone(),
            instruction_index: effect.instruction_index,
            path: path.clone(),
            after_battle: context.after_battle,
            effect: effect.clone(),
        });
        for read in flag_reads(&effect.path) {
            state.reads.push(EventFlagRead {
                flag: read.flag,
                index: read.index,
                path: path.clone(),
                kind: EventFlagReadKind::EffectPath,
                script_name: resolved.name.clone(),
            });
        }

        let Some(continuation) = continuation_of_effect(effect, map_id, state) else {
            continue;
        };
        let Some(&target_map) = caches.maps_by_id.get(&continuation.map_id) else {
            state.issues.push(GraphIssue {
                map_id,
                object_name: None,
                script_id: None,
                script_name: Some(continuation.name),
                kind: BindingIssueKind::MissingScript,
                reason: format!("接续地图 {} 不在导出地图中", continuation.map_id),
                candidates: Vec::new(),
                event_id: Some(state.event_id.to_owned()),
            });
            continue;
        };
        let target = match resolve_map_script_with_cache(
            caches.scripts,
            target_map,
            &continuation.name,
            Some(caches.parsed_scripts),
        )? {
            ScriptResolution::Resolved(target) => target,
            ScriptResolution::Issue(issue) => {
                state.issues.push(GraphIssue::from_binding(
                    issue,
                    Some(state.event_id.to_owned()),
                ));
                continue;
            }
        };
        let next_offset = context.selection_offset.max(max_selection_index(&path) + 1);
        collect_effects(
            &target,
            continuation.map_id,
            &ChainContext {
                path,
                after_battle: context.after_battle || continuation.after_battle,
                selection_offset: next_offset,
            },
            caches,
            state,
            &next_visited,
            depth + 1,
        )?;
    }

    Ok(())
}

fn continuation_of_effect(
    effect: &ScriptEffect,
    map_id: i64,
    state: &mut CollectState<'_>,
) -> Option<ContinuationTarget> {
    match &effect.payload {
        ScriptEffectPayload::Battle {
            continuation: Some(name),
            ..
        } if !name.is_empty() => Some(ContinuationTarget {
            name: name.clone(),
            map_id,
            after_battle: true,
        }),
        ScriptEffectPayload::MapChange {
            map_id: target_map,
            continuation: Some(name),
            ..
        } if !name.is_empty() => Some(ContinuationTarget {
            name: name.clone(),
            map_id: target_map.unwrap_or(map_id),
            after_battle: false,
        }),
        ScriptEffectPayload::ScriptChange { script, on_trigger } => {
            if *on_trigger {
                state.issues.push(GraphIssue {
                    map_id,
                    object_name: None,
                    script_id: None,
                    script_name: None,
                    kind: BindingIssueKind::DynamicContinuation,
                    reason: "ChangeScriptAtOnTrigger 的目标在运行时绑定，未纳入当前旗标图"
                        .to_owned(),
                    candidates: script
                        .as_deref()
                        .filter(|name| !name.is_empty())
                        .map(|name| vec![name.to_owned()])
                        .unwrap_or_default(),
                    event_id: Some(state.event_id.to_owned()),
                });
                return None;
            }
            script
                .as_deref()
                .filter(|name| !name.is_empty())
                .map(|name| ContinuationTarget {
                    name: name.to_owned(),
                    map_id,
                    after_battle: false,
                })
        }
        _ => None,
    }
}

fn event_write(effect: &EventEffect) -> Option<EventFlagWrite> {
    let ScriptEffectPayload::FlagWrite {
        flag: ValueOperand::State { name, index, .. },
        value,
    } = &effect.effect.payload
    else {
        return None;
    };
    Some(EventFlagWrite {
        flag: name.clone(),
        index: *index,
        value: *value,
        path: effect.path.clone(),
        after_battle: effect.after_battle,
        script_name: effect.script_name.clone(),
    })
}

fn build_edges(nodes: &[EventNode]) -> Vec<FlagDependencyEdge> {
    let mut producers: HashMap<String, Vec<(&EventNode, &EventFlagWrite)>> = HashMap::new();
    for node in nodes {
        for write in &node.writes {
            let key = flag_key(&write.flag, write.index);
            producers.entry(key).or_default().push((node, write));
        }
    }

    let mut edges = Vec::new();
    let mut seen: HashSet<(&str, &str, &str, i64, bool, EventFlagReadKind)> = HashSet::new();
    for node in nodes {
        for read in &node.reads {
            let key = flag_key(&read.flag, read.index);
            let Some(writers) = producers.get(&key) else {
                continue;
            };
            for &(producer_node, producer_write) in writers {
                if producer_node.id == node.id {
                    continue;
                }
                let dedup_key = (
                    producer_node.id.as_str(),
                    node.id.as_str(),
                    read.flag.as_str(),
                    read.index,
                    producer_write.value,
                    read.kind,
                );
                if seen.insert(dedup_key) {
                    edges.push(FlagDependencyEdge {
                        from_event_id: producer_node.id.clone(),
                        to_event_id: node.id.clone(),
                        flag: read.flag.clone(),
                        index: read.index,
                        value_written: producer_write.value,
                        read_kind: read.kind,
                    });
                }
            }
        }
    }
    edges
}

fn is_exit_object(object: &BoundObject, map: &GameMapFile, effects: &[EventEffect]) -> bool {
    if object.object_kind == BoundObjectKind::Exit {
        return true;
    }
    let Some([x, y]) = object.cell else {
        return false;
    };
    map.exits.iter().any(|exit| {
        exit.cell[0] == x
            && exit.cell[1] == y
            && effects.iter().any(|effect| match &effect.effect.payload {
                ScriptEffectPayload::MapChange { map_id, .. } => {
                    *map_id == Some(exit.to_map) || effect.script_name == object.script_name
                }
                _ => false,
            })
    })
}

fn layer_stat(binding: &MapBinding, issues: Vec<String>) -> MapLayerConditionStat {
    MapLayerConditionStat {
        map_id: binding.map.id,
        map_name: binding.map.name.clone(),
        script_name: binding.main_script.as_ref().map(|main| main.name.clone()),
        sites: binding.layers.len(),
        solved: binding
            .layers
            .iter()
            .filter(|layer| known_path(&layer.path))
            .count(),
        issues,
    }
}

fn known_path(path: &PathCondition) -> bool {
    let mut memo = HashMap::new();
    known_path_memo(path, &mut memo)
}

fn known_path_memo(path: &PathCondition, memo: &mut HashMap<*const PathNode, bool>) -> bool {
    if let Some(&cached) = memo.get(&path.as_ptr()) {
        return cached;
    }
    let result = match path.node() {
        PathNode::Unknown { .. } => false,
        PathNode::Not { value } => known_path_memo(value, memo),
        PathNode::All { values } | PathNode::Any { values } => {
            values.iter().all(|value| known_path_memo(value, memo))
        }
        PathNode::Atom { condition } => !matches!(condition, Condition::Unknown { .. }),
        PathNode::Always => true,
    };
    memo.insert(path.as_ptr(), result);
    result
}

fn unique_graph_issues(issues: Vec<GraphIssue>) -> Vec<GraphIssue> {
    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    for issue in issues {
        if seen.insert(issue.clone()) {
            unique.push(issue);
        }
    }
    unique
}

fn shift_selection_operand(operand: &ValueOperand, offset: i64) -> ValueOperand {
    match operand {
        ValueOperand::State {
            state_kind: StateKind::Selection,
            name,
            index,
        } => ValueOperand::State {
            state_kind: StateKind::Selection,
            name: name.clone(),
            index: index + offset,
        },
        other => other.clone(),
    }
}

fn shift_selection_path(path: &PathCondition, offset: i64) -> PathCondition {
    let mut memo = HashMap::new();
    shift_selection_path_memo(path, offset, &mut memo)
}

fn shift_selection_path_memo(
    path: &PathCondition,
    offset: i64,
    memo: &mut HashMap<*const PathNode, PathCondition>,
) -> PathCondition {
    if let Some(cached) = memo.get(&path.as_ptr()) {
        return cached.clone();
    }
    let shifted = match path.node() {
        PathNode::Always | PathNode::Unknown { .. } => path.clone(),
        PathNode::Not { value } => {
            PathCondition::not(shift_selection_path_memo(value, offset, memo))
        }
        PathNode::All { values } => PathCondition::all(
            values
                .iter()
                .map(|value| shift_selection_path_memo(value, offset, memo))
                .collect(),
        ),
        PathNode::Any { values } => PathCondition::any(
            values
                .iter()
                .map(|value| shift_selection_path_memo(value, offset, memo))
                .collect(),
        ),
        PathNode::Atom { condition } => match condition {
            Condition::Comparison {
                left,
                operator,
                right,
            } => PathCondition::atom(Condition::Comparison {
                left: shift_selection_operand(left, offset),
                operator: operator.clone(),
                right: shift_selection_operand(right, offset),
            }),
            _ => path.clone(),
        },
    };
    memo.insert(path.as_ptr(), shifted.clone());
    shifted
}

fn max_selection_index(path: &PathCondition) -> i64 {
    let mut memo = HashMap::new();
    max_selection_index_memo(path, &mut memo)
}

fn max_selection_index_memo(path: &PathCondition, memo: &mut HashMap<*const PathNode, i64>) -> i64 {
    if let Some(&cached) = memo.get(&path.as_ptr()) {
        return cached;
    }
    let best = match path.node() {
        PathNode::Always | PathNode::Unknown { .. } => -1,
        PathNode::Not { value } => max_selection_index_memo(value, memo),
        PathNode::All { values } | PathNode::Any { values } => {
            values.iter().fold(-1, |acc, value| {
                acc.max(max_selection_index_memo(value, memo))
            })
        }
        PathNode::Atom { condition } => match condition {
            Condition::Comparison { left, right, .. } => {
                let left_index = match left {
                    ValueOperand::State {
                        state_kind: StateKind::Selection,
                        index,
                        ..
                    } => *index,
                    _ => -1,
                };
                let right_index = match right {
                    ValueOperand::State {
                        state_kind: StateKind::Selection,
                        index,
                        ..
                    } => *index,
                    _ => -1,
                };
                left_index.max(right_index)
            }
            _ => -1,
        },
    };
    memo.insert(path.as_ptr(), best);
    best
}

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;
    use serde_json::json;

    use crate::script::bindings::{BindingIssueKind, BoundObjectKind};
    use crate::script::conditions::{FlagState, Truth, evaluate_path};
    use crate::script::effects::ScriptEffectPayload;
    use crate::script::files::{ScriptFile, ScriptFileIndex, ScriptSource};
    use crate::script::test_support::{binding_maps, binding_script_names, binding_scripts};

    use super::{
        EventEffect, EventFlagReadKind, EventNode, FlagGraph, build_flag_graph,
        build_flag_graph_from_bindings, summary_of,
    };

    fn memory_mib(field: &str) -> f64 {
        let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
            return -1.0;
        };
        status
            .lines()
            .find_map(|line| line.strip_prefix(field))
            .and_then(|value| value.split_whitespace().next())
            .and_then(|value| value.parse::<f64>().ok())
            .map_or(-1.0, |kibibytes| kibibytes / 1024.0)
    }

    fn report_memory_stage(stage: &str, started: std::time::Instant) {
        eprintln!(
            "{stage}: {:.3} s, VmRSS {:.1} MiB, VmHWM {:.1} MiB",
            started.elapsed().as_secs_f64(),
            memory_mib("VmRSS:"),
            memory_mib("VmHWM:")
        );
    }

    #[test]
    #[ignore = "reads the real FF5 export and reports peak memory"]
    fn real_ff5_flag_graph_memory_by_stage() {
        use std::collections::HashMap;
        use std::time::Instant;

        use crate::export::{has_verified_game_export, parse_script_names, verify_game_export};
        use crate::query::load_game_data;
        use crate::script::bindings::bind_map_scripts_with_cache;
        use crate::script::load_scripts;
        use crate::shared::Env;

        let env = Env::process();
        assert!(
            has_verified_game_export("ff5", &env),
            "set FFPR_GAME_EXPORT to a verified FF5 export"
        );
        let total_started = Instant::now();
        let stage_started = Instant::now();
        let verified = verify_game_export("ff5", &env).expect("verify FF5 export");
        let data = load_game_data("ff5", &env).expect("load FF5 game data");
        report_memory_stage("read game data", stage_started);
        let stage_started = Instant::now();
        let script_csv = std::fs::read_to_string(
            std::path::Path::new(&verified.directory)
                .join("Data")
                .join("Master")
                .join("script.csv"),
        )
        .expect("read FF5 script.csv");
        let script_names = parse_script_names(&script_csv);
        let scripts = load_scripts("ff5", &env).expect("load FF5 scripts");
        report_memory_stage("read scripts", stage_started);

        let stage_started = Instant::now();
        let maps = &data.maps;
        let (bound, mut parsed_scripts, visibility_issues) =
            bind_map_scripts_with_cache(maps, &scripts, &script_names).expect("bind FF5 scripts");
        report_memory_stage("bind", stage_started);

        let stage_started = Instant::now();
        let mut summaries = HashMap::new();
        for resolved in bound
            .maps
            .iter()
            .flat_map(|binding| binding.objects.iter().map(|object| &object.resolved))
        {
            summary_of(resolved, &mut summaries);
        }
        report_memory_stage("summaries", stage_started);

        let stage_started = Instant::now();
        let graph = build_flag_graph_from_bindings(
            bound,
            visibility_issues,
            maps,
            &scripts,
            &mut parsed_scripts,
            &mut summaries,
        )
        .expect("build FF5 flag graph");
        report_memory_stage("build nodes and edges", stage_started);
        let effect_count: usize = graph.nodes.iter().map(|node| node.effects.len()).sum();
        let read_count: usize = graph.nodes.iter().map(|node| node.reads.len()).sum();
        let write_count: usize = graph.nodes.iter().map(|node| node.writes.len()).sum();
        eprintln!(
            "total: {:.3} s, VmHWM {:.1} MiB; {} nodes, {} edges, {} effects, {} reads, {} writes",
            total_started.elapsed().as_secs_f64(),
            memory_mib("VmHWM:"),
            graph.nodes.len(),
            graph.edges.len(),
            effect_count,
            read_count,
            write_count
        );
        std::hint::black_box(graph);
    }

    fn graph() -> FlagGraph {
        build_flag_graph(&binding_maps(), &binding_scripts(), &binding_script_names())
            .expect("flag graph fixtures should build")
    }

    fn flags(entries: &[(&str, i64)]) -> FlagState {
        entries
            .iter()
            .map(|&(key, value)| (key.to_owned(), value))
            .collect()
    }

    // Minimal query helpers mirroring `src/data/script/query.ts` for porting
    // `test/data/script/graph.test.ts` before `query.rs` is added in another task.
    fn find_events<'a>(
        graph: &'a FlagGraph,
        map_id: Option<i64>,
        script_name: Option<&str>,
    ) -> Vec<&'a EventNode> {
        graph
            .nodes
            .iter()
            .filter(|node| {
                map_id.is_none_or(|id| node.map_id == id)
                    && script_name.is_none_or(|name| node.script_name.eq_ignore_ascii_case(name))
            })
            .collect()
    }

    struct QueriedEvent<'a> {
        node: &'a EventNode,
        availability: Truth,
        effects: Vec<(&'a EventEffect, Truth)>,
    }

    fn query_events<'a>(graph: &'a FlagGraph, state: &FlagState) -> Vec<QueriedEvent<'a>> {
        graph
            .nodes
            .iter()
            .map(|node| QueriedEvent {
                node,
                availability: evaluate_path(&node.availability, state),
                effects: node
                    .effects
                    .iter()
                    .map(|effect| (effect, evaluate_path(&effect.path, state)))
                    .collect(),
            })
            .collect()
    }

    fn triggerable_events<'a>(graph: &'a FlagGraph, state: &FlagState) -> Vec<QueriedEvent<'a>> {
        query_events(graph, state)
            .into_iter()
            .filter(|result| result.availability == Truth::True)
            .collect()
    }

    fn events_setting_flag<'a>(graph: &'a FlagGraph, flag: &str, index: i64) -> Vec<&'a EventNode> {
        graph
            .nodes
            .iter()
            .filter(|node| {
                node.writes
                    .iter()
                    .any(|write| write.flag == flag && write.index == index)
            })
            .collect()
    }

    #[test]
    fn flag_writers_and_condition_readers_produce_dependency_edges() {
        let built = graph();
        let writer = find_events(&built, Some(90010), Some("sc_e_first"))
            .into_iter()
            .next()
            .expect("sc_e_first writer should exist");
        let reader = find_events(&built, Some(90010), Some("sc_e_second"))
            .into_iter()
            .next()
            .expect("sc_e_second reader should exist");

        let writes: Vec<String> = writer
            .writes
            .iter()
            .map(|write| format!("{}[{}]={}", write.flag, write.index, write.value))
            .collect();
        assert_eq!(writes, vec!["ScenarioFlag1[20]=true"]);
        assert_eq!(
            evaluate_path(&reader.availability, &flags(&[("ScenarioFlag1[20]", 1)])),
            Truth::True
        );

        let edge = built
            .edges
            .iter()
            .find(|candidate| {
                candidate.from_event_id == writer.id && candidate.to_event_id == reader.id
            })
            .expect("dependency edge should exist");
        assert_eq!(edge.flag, "ScenarioFlag1");
        assert_eq!(edge.index, 20);
        assert_eq!(edge.read_kind, EventFlagReadKind::Availability);
    }

    #[test]
    fn battle_continuations_and_change_script_chains_attribute_effects_to_starting_event() {
        let built = graph();
        let battle = find_events(&built, Some(90010), Some("sc_e_battle"))
            .into_iter()
            .next()
            .expect("sc_e_battle should exist");
        let change = find_events(&built, Some(90010), Some("sc_e_change"))
            .into_iter()
            .next()
            .expect("sc_e_change should exist");

        let battle_write = battle
            .writes
            .iter()
            .find(|write| write.index == 22)
            .expect("battle continuation write should exist");
        assert_eq!(battle_write.flag, "ScenarioFlag1");
        assert!(battle_write.after_battle);
        assert!(change.writes.iter().any(|write| write.index == 23));
        assert_eq!(change.object_kind, BoundObjectKind::Exit);
    }

    #[test]
    fn queries_list_triggerable_events_by_flag_state_and_producers_by_target_flag() {
        let built = graph();
        let available = triggerable_events(&built, &flags(&[("ScenarioFlag1[20]", 1)]));
        assert!(
            available
                .iter()
                .any(|result| result.node.script_name == "sc_e_second")
        );
        assert!(
            !triggerable_events(&built, &flags(&[("ScenarioFlag1[20]", 0)]))
                .iter()
                .any(|result| result.node.script_name == "sc_e_second")
        );

        let producers = events_setting_flag(&built, "ScenarioFlag1", 22);
        assert_eq!(producers.len(), 1);
        assert_eq!(producers[0].script_name, "sc_e_battle");

        let queried = query_events(&built, &flags(&[("ScenarioFlag1[20]", 1)]));
        let result = queried
            .iter()
            .find(|candidate| candidate.node.script_name == "sc_e_battle")
            .expect("sc_e_battle query result should exist");
        let write = result.effects.iter().find(|(effect, _)| {
            matches!(effect.effect.payload, ScriptEffectPayload::FlagWrite { .. })
        });
        assert_eq!(write.map(|(_, reachable)| *reachable), Some(Truth::True));
    }

    #[test]
    fn ambiguous_duplicate_scripts_stay_graph_issues_without_synthetic_nodes() {
        let built = graph();
        assert!(!built.nodes.iter().any(|node| node.map_id == 90020));
        assert!(
            built
                .issues
                .iter()
                .any(|issue| issue.map_id == 90020
                    && issue.kind == BindingIssueKind::AmbiguousScript)
        );
    }

    #[test]
    fn chained_scripts_shift_message_selection_ordinals_and_share_path_handles() {
        let mut maps = binding_maps();
        maps.truncate(1);
        maps[0].events.truncate(1);
        maps[0].npcs.clear();
        maps[0].events[0].script_id = Some(1);

        let first_file = ScriptFile {
            name: "sc_e_first".to_owned(),
            aliases: vec!["sc_e_first".to_owned()],
            source: ScriptSource::Disk,
            location: "Res/Map/Map_90010/Map_90010/sc_e_first.json".to_owned(),
            value: json!({
                "Name": "sc_e_first",
                "Segments": [{ "Label": "Main", "EntryPoint": 0, "Count": 4 }],
                "Mnemonics": [
                    { "mnemonic": "Select", "type": 1, "operands": { "iValues": [0, 0], "rValues": [], "sValues": [] } },
                    { "mnemonic": "Branch", "type": 1, "operands": { "iValues": [0, 1, 3], "rValues": [], "sValues": ["MessageSelection", "＝", "imm"] } },
                    { "mnemonic": "ChangeScript", "type": 1, "operands": { "iValues": [], "rValues": [], "sValues": ["sc_e_second"] } },
                    { "mnemonic": "Exit", "type": 1, "operands": { "iValues": [], "rValues": [], "sValues": [] } }
                ]
            })
            .into(),
        };
        let second_file = ScriptFile {
            name: "sc_e_second".to_owned(),
            aliases: vec!["sc_e_second".to_owned()],
            source: ScriptSource::Disk,
            location: "Res/Map/Map_90010/Map_90010/sc_e_second.json".to_owned(),
            value: json!({
                "Name": "sc_e_second",
                "Segments": [{ "Label": "Main", "EntryPoint": 0, "Count": 4 }],
                "Mnemonics": [
                    { "mnemonic": "Select", "type": 1, "operands": { "iValues": [0, 0], "rValues": [], "sValues": [] } },
                    { "mnemonic": "Branch", "type": 1, "operands": { "iValues": [0, 1, 3], "rValues": [], "sValues": ["MessageSelection", "＝", "imm"] } },
                    { "mnemonic": "SetFlag", "type": 1, "operands": { "iValues": [99], "rValues": [], "sValues": ["ScenarioFlag1"] } },
                    { "mnemonic": "Exit", "type": 1, "operands": { "iValues": [], "rValues": [], "sValues": [] } }
                ]
            })
            .into(),
        };
        let mut by_name = IndexMap::new();
        by_name.insert("sc_e_first".to_owned(), vec![first_file.clone()]);
        by_name.insert("sc_e_second".to_owned(), vec![second_file.clone()]);
        let scripts = ScriptFileIndex {
            files: vec![first_file, second_file],
            by_name,
        };
        let mut names = IndexMap::new();
        names.insert(1, "sc_e_first".to_owned());

        let built = build_flag_graph(&maps, &scripts, &names).expect("chained graph builds");
        let node = built.nodes.first().expect("event node should exist");
        let write_effect = node
            .effects
            .iter()
            .find(|effect| matches!(effect.effect.payload, ScriptEffectPayload::FlagWrite { .. }))
            .expect("chained SetFlag effect should exist");
        let write = node.writes.first().expect("chained write should exist");
        // Write and effect must share the exact same PathCondition handle.
        assert!(write.path.ptr_eq(&write_effect.path));
        let path_json = serde_json::to_string(&write.path).expect("serialize path");
        assert!(
            path_json.contains(r#""name":"MessageSelection","index":0"#),
            "expected first script selection ordinal 0 in {path_json}"
        );
        assert!(
            path_json.contains(r#""name":"MessageSelection","index":1"#),
            "expected chained script selection ordinal shifted to 1 in {path_json}"
        );
    }

    #[test]
    fn flag_graph_canonical_json_matches_ts_fixture_byte_length_and_round_trips() {
        let built = graph();
        let canonical =
            crate::parity::to_canonical_json(&built).expect("FlagGraph canonical JSON succeeds");
        assert_eq!(canonical.len(), 66_166);
        let round_tripped: FlagGraph =
            serde_json::from_str(&canonical).expect("FlagGraph round-trips through JSON");
        assert_eq!(round_tripped, built);
    }
}
