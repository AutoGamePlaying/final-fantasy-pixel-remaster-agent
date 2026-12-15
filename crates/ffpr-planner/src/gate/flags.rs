//! Event-level submit checks: walk the flag graph in plan order, decide whether a story event's
//! conditions hold, name the flag that is missing and the events that set it, verify that a boss
//! group has a real `EncountBoss` object, and read the `Select` branches of a choice station.
//! A missing graph or an incomplete script summary is a `无法确认` (unverifiable) warning, never a
//! pass and never a rejection (`docs/migration-plan.md` §2 principles 2–3, §4 chapter plan).
//!
//! Corresponds to `src/planner/gate/flags.ts`.

use std::collections::HashSet;

use ffpr_data::{
    Condition, EventNode, FlagGraph, MapEvent, PathCondition, PathNode, ScriptEffectPayload,
    StateKind, TriggerObject, Truth, ValueOperand, evaluate_path, events_setting_flag, flag_key,
    flag_reads, format_path,
};
use ffpr_runner::plan::{PlanChoose, PlanStationAction, StationTarget};

use super::context::{GateContext, GateLocation, push_problem};
use super::reachability::{BossCellCheck, check_boss_cell};
use super::reference::{ResolvedReference, cell_text, reference_label, resolve_reference};
use super::types::GateSeverity;

const MAX_CANDIDATES: usize = 6;

struct NodeLookup {
    node: Option<EventNode>,
    reason: String,
}

/// Evaluates a path with missing flags defaulting to 0, matching the JS Proxy in `flagState`.
fn evaluate_with_default_flags(context: &GateContext<'_>, path: &PathCondition) -> Truth {
    let mut flags = context.flags.clone();
    for read in flag_reads(path) {
        flags.entry(flag_key(&read.flag, read.index)).or_insert(0);
    }
    evaluate_path(path, &flags)
}

fn is_scenario_flag(flag: &str) -> bool {
    flag.strip_prefix("ScenarioFlag")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit()))
}

fn locate_node(context: &GateContext<'_>, resolved: &ResolvedReference) -> NodeLookup {
    let Some(graph) = context.graph else {
        return NodeLookup {
            node: None,
            reason: "没有提供旗标图。".to_owned(),
        };
    };
    struct ObjectInfo {
        map_id: i64,
        entity_id: Option<i64>,
        script_id: Option<i64>,
        cell: Option<[i64; 2]>,
    }
    let object = if let Some(event) = &resolved.event {
        Some(ObjectInfo {
            map_id: event.map_id,
            entity_id: event.entity_id,
            script_id: event.script_id,
            cell: event.cell,
        })
    } else {
        resolved.npc.as_ref().map(|npc| ObjectInfo {
            map_id: npc.map_id,
            entity_id: npc.entity_id,
            script_id: npc.script_id,
            cell: Some(npc.cell),
        })
    };
    let Some(object) = object else {
        return NodeLookup {
            node: None,
            reason: "目标不是事件或 NPC。".to_owned(),
        };
    };
    let Some(script_id) = object.script_id else {
        return NodeLookup {
            node: None,
            reason: format!("{}没有 scriptId。", reference_label(&resolved.target)),
        };
    };
    let matches: Vec<&EventNode> = graph
        .nodes
        .iter()
        .filter(|node| {
            node.map_id == object.map_id
                && node.entity_id == object.entity_id
                && node.script_id == script_id
                && node.cell == object.cell
        })
        .collect();
    if matches.len() == 1 {
        let node = matches[0].clone();
        return NodeLookup {
            node: Some(node),
            reason: String::new(),
        };
    }
    if matches.is_empty() {
        return NodeLookup {
            node: None,
            reason: format!(
                "旗标图里没有{}的脚本节点（脚本绑定缺失或脚本名对不上）。",
                reference_label(&resolved.target)
            ),
        };
    }
    NodeLookup {
        node: None,
        reason: format!(
            "旗标图里{}有 {} 个节点，不能确定是哪一个。",
            reference_label(&resolved.target),
            matches.len()
        ),
    }
}

fn graph_issue_candidates(graph: &FlagGraph, node: &EventNode) -> Vec<String> {
    graph
        .issues
        .iter()
        .filter(|issue| {
            issue.map_id == node.map_id
                && (issue.script_name.as_deref() == Some(node.script_name.as_str())
                    || issue.object_name.as_deref() == Some(node.object_name.as_str()))
        })
        .take(MAX_CANDIDATES)
        .map(|issue| issue.reason.clone())
        .collect()
}

fn warn_incomplete_script(
    context: &mut GateContext<'_>,
    location: &GateLocation,
    node: &EventNode,
) {
    let Some(graph) = context.graph else {
        return;
    };
    let candidates = graph_issue_candidates(graph, node);
    if candidates.is_empty() {
        return;
    }
    push_problem(
        context,
        GateSeverity::Warning,
        location,
        format!(
            "无法确认：{} 的脚本分析不完整，旗标推进可能缺效果。",
            node.script_name
        ),
        candidates,
    );
}

fn writer_text(node: &EventNode) -> String {
    let cell = match node.cell {
        Some(cell) => cell_text(cell),
        None => "无格".to_owned(),
    };
    format!(
        "地图 {} {cell}「{}」{}",
        node.map_id, node.object_name, node.script_name
    )
}

struct MissingFlags {
    keys: Vec<String>,
    reason: String,
    candidates: Vec<String>,
}

fn unsatisfied_positive_flags(path: &PathCondition, context: &GateContext<'_>) -> Vec<String> {
    if evaluate_with_default_flags(context, path) == Truth::True {
        return Vec::new();
    }
    match path.node() {
        PathNode::All { values } | PathNode::Any { values } => values
            .iter()
            .flat_map(|value| unsatisfied_positive_flags(value, context))
            .collect(),
        PathNode::Atom { condition } => {
            let Condition::Comparison {
                left,
                operator,
                right,
            } = condition
            else {
                return Vec::new();
            };
            if (operator != "=" && operator != "＝")
                || !matches!(
                    left,
                    ValueOperand::State {
                        state_kind: StateKind::Flag,
                        ..
                    }
                )
                || !matches!(right, ValueOperand::Immediate { value: 1 })
            {
                return Vec::new();
            }
            let ValueOperand::State {
                name,
                index,
                state_kind: StateKind::Flag,
            } = left
            else {
                return Vec::new();
            };
            vec![flag_key(name, *index)]
        }
        _ => Vec::new(),
    }
}

fn planned_flag_writes(context: &GateContext<'_>) -> HashSet<String> {
    let Some(graph) = context.graph else {
        return HashSet::new();
    };
    let mut nodes: Vec<EventNode> = Vec::new();
    for segment in &context.plan.segments {
        for station in &segment.stations {
            let target = &station.target;
            if !matches!(
                station.do_action,
                PlanStationAction::Story | PlanStationAction::Choose | PlanStationAction::Boss
            ) {
                continue;
            }
            let resolved = resolve_reference(context.data, target, Some(graph)).value;
            let Some(resolved) = resolved else {
                continue;
            };
            if let StationTarget::Boss(boss) = target {
                for node in &graph.nodes {
                    if node.effects.iter().any(|entry| {
                        matches!(
                            &entry.effect.payload,
                            ScriptEffectPayload::Battle {
                                group: Some(group),
                                boss: true,
                                ..
                            } if *group == boss.group_id
                        )
                    }) {
                        nodes.push(node.clone());
                    }
                }
            } else if let Some(node) = locate_node(context, &resolved).node {
                nodes.push(node);
            }
        }
    }
    let mut writes: HashSet<String> = HashSet::new();
    for node in &nodes {
        for write in &node.writes {
            if write.value {
                writes.insert(flag_key(&write.flag, write.index));
            }
        }
    }
    for node in &graph.nodes {
        let keys: HashSet<String> = node
            .writes
            .iter()
            .filter(|write| write.value && is_scenario_flag(&write.flag))
            .map(|write| flag_key(&write.flag, write.index))
            .collect();
        if keys.is_empty() {
            continue;
        }
        let automatic = nodes.iter().any(|planned| {
            flag_reads(&planned.availability)
                .into_iter()
                .any(|read| keys.contains(&flag_key(&read.flag, read.index)))
        });
        if automatic {
            for key in keys {
                writes.insert(key);
            }
        }
    }
    writes
}

fn condition_flag_state(context: &GateContext<'_>, path: &PathCondition) -> String {
    let mut seen: HashSet<String> = HashSet::new();
    let mut keys: Vec<String> = Vec::new();
    for read in flag_reads(path) {
        let key = flag_key(&read.flag, read.index);
        if seen.insert(key.clone()) {
            keys.push(key);
        }
    }
    if keys.is_empty() {
        return "没有可读取的旗标".to_owned();
    }
    keys.iter()
        .map(|key| {
            let value = context.flags.get(key).copied().unwrap_or(0);
            format!("{key}={value}")
        })
        .collect::<Vec<_>>()
        .join("、")
}

fn missing_flags(context: &GateContext<'_>, path: &PathCondition) -> MissingFlags {
    let graph = context.graph;
    let mut seen: HashSet<String> = HashSet::new();
    let mut missing: Vec<String> = Vec::new();
    let mut candidates: Vec<String> = Vec::new();
    let mut candidate_seen: HashSet<String> = HashSet::new();
    let mut add_candidate = |text: String| {
        if candidate_seen.insert(text.clone()) {
            candidates.push(text);
        }
    };
    for key in unsatisfied_positive_flags(path, context) {
        if !seen.insert(key.clone()) {
            continue;
        }
        let (flag, raw_index) = match key.split_once('[') {
            Some((flag, rest)) => (Some(flag), Some(rest)),
            None => (Some(key.as_str()), None),
        };
        let index = raw_index.and_then(|raw| {
            let trimmed = if raw.is_empty() {
                ""
            } else {
                &raw[..raw.len() - 1]
            };
            if trimmed.is_empty() {
                Some(0)
            } else {
                trimmed.parse::<i64>().ok()
            }
        });
        let writers = match (graph, flag, index) {
            (Some(graph), Some(flag), Some(index)) => {
                events_setting_flag(graph, flag, index, Some(true))
            }
            _ => Vec::new(),
        };
        missing.push(key.clone());
        if writers.is_empty() {
            add_candidate(format!("没有事件会设置 {key}"));
        } else {
            for writer in writers.iter().take(MAX_CANDIDATES) {
                add_candidate(writer_text(writer));
            }
            if writers.len() > MAX_CANDIDATES {
                add_candidate(format!(
                    "还有 {} 个事件会设置 {key}",
                    writers.len() - MAX_CANDIDATES
                ));
            }
        }
    }
    let wanted = if missing.is_empty() {
        "不是单独缺“旗标 = 1”，要核对 =0、≠、否定条件和非旗标状态".to_owned()
    } else {
        format!(
            "缺旗标 {}，把候选中能设置它的事件作为 story/choose/boss 站放在本站之前",
            missing.join("、")
        )
    };
    let reason = format!(
        "条件 {} 不满足（当前 {}），{wanted}。请调整前置剧情站的引用或先后顺序，不要发明 do，也不要用 turnBack 跳过失败站；若当前值和顺序确实符合整个条件仍被退回，属于关口对脚本条件的解析缺口",
        format_path(path),
        condition_flag_state(context, path)
    );
    candidates.truncate(MAX_CANDIDATES + 2);
    MissingFlags {
        keys: missing,
        reason,
        candidates,
    }
}

fn apply_node_writes(context: &mut GateContext<'_>, location: &GateLocation, node: &EventNode) {
    let mut unknown = 0usize;
    for write in &node.writes {
        let truth = evaluate_with_default_flags(context, &write.path);
        if truth == Truth::True {
            context.flags.insert(
                flag_key(&write.flag, write.index),
                if write.value { 1 } else { 0 },
            );
        } else if truth == Truth::Unknown {
            if write.value && is_scenario_flag(&write.flag) {
                context.flags.insert(flag_key(&write.flag, write.index), 1);
            }
            unknown += 1;
        }
    }
    if unknown > 0 {
        push_problem(
            context,
            GateSeverity::Warning,
            location,
            format!(
                "无法确认：{} 有 {unknown} 个旗标效果的条件未知；主线置位按该站已执行推进，其余效果没有推进。",
                node.script_name
            ),
            Vec::new(),
        );
    }
}

fn check_availability(
    context: &mut GateContext<'_>,
    location: &GateLocation,
    node: &EventNode,
    action: Option<PlanStationAction>,
) -> Truth {
    let truth = evaluate_with_default_flags(context, &node.availability);
    if truth == Truth::True {
        return truth;
    }
    if truth == Truth::False {
        let missing = missing_flags(context, &node.availability);
        let eventual = planned_flag_writes(context);
        if !missing.keys.is_empty() && missing.keys.iter().all(|key| eventual.contains(key)) {
            push_problem(
                context,
                GateSeverity::Warning,
                location,
                format!(
                    "{} 的 {} 由计划后续站或其显式自动前置设置，按完整剧情链继续核对。",
                    node.script_name,
                    missing.keys.join("、")
                ),
                missing.candidates,
            );
            return Truth::True;
        }
        let severity = if action == Some(PlanStationAction::Story) {
            GateSeverity::Reject
        } else {
            GateSeverity::Warning
        };
        push_problem(
            context,
            severity,
            location,
            format!("{} 现在触发不了：{}", node.script_name, missing.reason),
            missing.candidates,
        );
        return truth;
    }
    push_problem(
        context,
        GateSeverity::Warning,
        location,
        format!(
            "无法确认：{} 的触发条件 {} 有无法解析的部分。",
            node.script_name,
            format_path(&node.availability)
        ),
        Vec::new(),
    );
    truth
}

/// Check a story/talk/open event or NPC station, then advance flags when it can run.
pub fn check_event_station(
    context: &mut GateContext<'_>,
    location: &GateLocation,
    resolved: &ResolvedReference,
) {
    let lookup = locate_node(context, resolved);
    let Some(node) = lookup.node else {
        push_problem(
            context,
            GateSeverity::Warning,
            location,
            format!("无法确认：{}", lookup.reason),
            Vec::new(),
        );
        return;
    };
    warn_incomplete_script(context, location, &node);
    let truth = check_availability(context, location, &node, location.action);
    if truth == Truth::True {
        apply_node_writes(context, location, &node);
    }
}

fn boss_node_text(node: &EventNode, group_id: i64) -> String {
    let cell = match node.cell {
        Some(cell) => cell_text(cell),
        None => "无格".to_owned(),
    };
    format!(
        "地图 {} {cell}「{}」{}（EncountBoss 组 {group_id}）",
        node.map_id, node.object_name, node.script_name
    )
}

/// The map object behind a flag-graph node, which carries the trigger mode fields.
fn trigger_for_node(context: &GateContext<'_>, node: &EventNode) -> Option<TriggerObject> {
    let matches: Vec<&MapEvent> = context
        .data
        .events
        .iter()
        .filter(|event| {
            event.map_id == node.map_id
                && event.entity_id == node.entity_id
                && event.script_id == Some(node.script_id)
                && event.cell == node.cell
        })
        .collect();
    if matches.len() == 1 {
        let event = matches[0];
        Some(TriggerObject {
            object_type: event.object_type,
            script_id: event.script_id,
            inline: event.inline,
            solid: event.solid.flatten(),
        })
    } else {
        None
    }
}

fn boss_candidates(context: &GateContext<'_>, group_id: i64) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |text: String| {
        if seen.insert(text.clone()) {
            candidates.push(text);
        }
    };
    for event in &context.data.events {
        if event.encounter_group_id != Some(group_id) {
            continue;
        }
        let cell = match event.cell {
            Some(cell) => cell_text(cell),
            None => "无格".to_owned(),
        };
        add(format!(
            "地图 {} {cell}「{}」有遇敌组 {group_id}",
            event.map_id, event.name
        ));
    }
    if let Some(graph) = context.graph {
        for node in &graph.nodes {
            for effect in &node.effects {
                let ScriptEffectPayload::Battle {
                    group: Some(group),
                    boss: true,
                    ..
                } = &effect.effect.payload
                else {
                    continue;
                };
                add(boss_node_text(node, *group));
            }
        }
    }
    candidates.truncate(MAX_CANDIDATES + 2);
    candidates
}

struct BossCandidate {
    node: EventNode,
    truth: Truth,
    cell: BossCellCheck,
}

/// BossReference must name an existing encounter group and that group must be triggered by a
/// bound `EncountBoss` effect. A boss battle is stepped on, so its own cell must be standable.
pub fn check_boss_station(
    context: &mut GateContext<'_>,
    location: &GateLocation,
    resolved: &ResolvedReference,
    apply_writes: bool,
) {
    let Some(group) = resolved.boss.as_ref() else {
        return;
    };
    let group_id = group.group_id;
    let Some(graph) = context.graph else {
        push_problem(
            context,
            GateSeverity::Warning,
            location,
            format!(
                "无法确认：没有提供旗标图，不知道遇敌组 {group_id} 是否由 EncountBoss 事件触发（遇敌组本身存在）。"
            ),
            Vec::new(),
        );
        return;
    };
    let nodes: Vec<EventNode> = graph
        .nodes
        .iter()
        .filter(|node| {
            node.effects.iter().any(|effect| {
                matches!(
                    &effect.effect.payload,
                    ScriptEffectPayload::Battle {
                        group: Some(group),
                        boss: true,
                        ..
                    } if *group == group_id
                )
            })
        })
        .cloned()
        .collect();
    if nodes.is_empty() {
        push_problem(
            context,
            GateSeverity::Reject,
            location,
            format!("遇敌组 {group_id} 存在，但没有任何事件用 EncountBoss 触发它；不能当首领站。"),
            boss_candidates(context, group_id),
        );
        return;
    }
    let mut evaluated: Vec<BossCandidate> = Vec::with_capacity(nodes.len());
    for node in nodes {
        let truth = evaluate_with_default_flags(context, &node.availability);
        let trigger = trigger_for_node(context, &node);
        let cell = check_boss_cell(context, node.map_id, node.cell, trigger);
        evaluated.push(BossCandidate { node, truth, cell });
    }
    let cell_blocked: Vec<&BossCandidate> = evaluated
        .iter()
        .filter(|candidate| candidate.cell.reachable == Some(false))
        .collect();
    let feasible: Vec<&BossCandidate> = evaluated
        .iter()
        .filter(|candidate| {
            candidate.truth != Truth::False && candidate.cell.reachable != Some(false)
        })
        .collect();
    if feasible.is_empty() {
        let condition_blocked: Vec<&BossCandidate> = evaluated
            .iter()
            .filter(|candidate| candidate.truth == Truth::False)
            .collect();
        if !condition_blocked.is_empty() {
            let first = condition_blocked[0];
            let missing = missing_flags(context, &first.node.availability);
            push_problem(
                context,
                GateSeverity::Reject,
                location,
                format!(
                    "首领事件 {} 的条件不满足：{}",
                    first.node.script_name, missing.reason
                ),
                missing.candidates,
            );
            return;
        }
        if let Some(first) = cell_blocked.first() {
            let candidates: Vec<String> = cell_blocked
                .iter()
                .flat_map(|candidate| candidate.cell.candidates.clone())
                .take(MAX_CANDIDATES)
                .collect();
            push_problem(
                context,
                GateSeverity::Reject,
                location,
                format!(
                    "首领事件 {} 的格子站不上去：{}",
                    first.node.script_name,
                    if first.cell.reason.is_empty() {
                        "碰撞数据不可用。"
                    } else {
                        first.cell.reason.as_str()
                    }
                ),
                candidates,
            );
            return;
        }
    }
    let unknown: Vec<&BossCandidate> = feasible
        .iter()
        .copied()
        .filter(|candidate| candidate.truth == Truth::Unknown || candidate.cell.reachable.is_none())
        .collect();
    if let Some(first) = unknown.first() {
        push_problem(
            context,
            GateSeverity::Warning,
            location,
            format!(
                "无法确认：首领事件 {} 的条件或格子不完整。",
                first.node.script_name
            ),
            Vec::new(),
        );
    }
    if !apply_writes {
        return;
    }
    if let Some(first) = feasible.first()
        && first.truth == Truth::True
    {
        apply_node_writes(context, location, &first.node);
    }
}

struct SelectionName {
    name: String,
    index: i64,
}

struct SelectionSites {
    names: Vec<SelectionName>,
    values: Vec<i64>,
}

struct MutableSelectionSites {
    names: Vec<(String, i64)>,
    values: Vec<i64>,
}

fn collect_selection(path: &PathCondition, sites: &mut MutableSelectionSites) {
    match path.node() {
        PathNode::Always | PathNode::Unknown { .. } => {}
        PathNode::Not { value } => collect_selection(value, sites),
        PathNode::All { values } | PathNode::Any { values } => {
            for value in values {
                collect_selection(value, sites);
            }
        }
        PathNode::Atom { condition } => {
            let Condition::Comparison { left, right, .. } = condition else {
                return;
            };
            let sides = [left, right];
            for (position, side) in sides.iter().enumerate() {
                let ValueOperand::State {
                    state_kind: StateKind::Selection,
                    name,
                    index,
                } = side
                else {
                    continue;
                };
                let other = &sides[if position == 0 { 1 } else { 0 }];
                sites.names.push((name.clone(), *index));
                if let ValueOperand::Immediate { value } = other {
                    sites.values.push(*value);
                }
            }
        }
    }
}

fn selection_sites(node: &EventNode) -> SelectionSites {
    let mut sites = MutableSelectionSites {
        names: Vec::new(),
        values: Vec::new(),
    };
    for effect in &node.effects {
        collect_selection(&effect.path, &mut sites);
    }
    for read in &node.reads {
        collect_selection(&read.path, &mut sites);
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut names: Vec<SelectionName> = Vec::new();
    for (name, index) in sites.names {
        if seen.insert(flag_key(&name, index)) {
            names.push(SelectionName { name, index });
        }
    }
    let mut values = sites.values;
    values.sort_unstable();
    values.dedup();
    SelectionSites { names, values }
}

fn option_candidates(options: &[i64]) -> Vec<String> {
    if options.is_empty() {
        vec!["脚本里没读出选项序号".to_owned()]
    } else {
        vec![format!(
            "脚本里的选项序号：{}",
            options
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("、")
        )]
    }
}

/// A choose station must land on a real Select plus at least one MessageSelection branch.
pub fn check_choice_station(
    context: &mut GateContext<'_>,
    location: &GateLocation,
    resolved: &ResolvedReference,
    choose: Option<&PlanChoose>,
) {
    let lookup = locate_node(context, resolved);
    let Some(node) = lookup.node else {
        push_problem(
            context,
            GateSeverity::Warning,
            location,
            format!("无法确认：{}", lookup.reason),
            Vec::new(),
        );
        return;
    };
    warn_incomplete_script(context, location, &node);
    let has_choice = node
        .effects
        .iter()
        .any(|effect| matches!(effect.effect.payload, ScriptEffectPayload::Choice { .. }));
    if !has_choice {
        push_problem(
            context,
            GateSeverity::Reject,
            location,
            format!("{} 里没有 Select，选项站没有可选项。", node.script_name),
            Vec::new(),
        );
        return;
    }
    // Select(0) or omitted mode is the engine's ordinary 2-option yes/no prompt (0/1). Scripts
    // often branch only on `MessageSelection == 1` and fall through for 0, so `sites.values`
    // alone omits 0 (e.g. FF5 map 31 `sc_npc_20011_1_1`).
    let mode = node
        .effects
        .iter()
        .filter_map(|effect| match &effect.effect.payload {
            ScriptEffectPayload::Choice { mode, .. } => Some(match mode {
                None | Some(0) => 2,
                Some(mode) => *mode,
            }),
            _ => None,
        })
        .fold(0i64, i64::max);
    let sites = selection_sites(&node);
    let allowed: Vec<i64> = if mode > 0 {
        (0..mode).collect()
    } else {
        sites.values.clone()
    };
    if sites.names.is_empty() {
        push_problem(
            context,
            GateSeverity::Reject,
            location,
            format!(
                "{} 有 Select，但找不到 MessageSelection 分支，选项落点无法确定。",
                node.script_name
            ),
            option_candidates(&allowed),
        );
        return;
    }
    let truth = check_availability(context, location, &node, location.action);
    if truth == Truth::False {
        return;
    }
    match choose {
        Some(PlanChoose::Index(choice)) => {
            if !allowed.is_empty() && !allowed.contains(choice) {
                push_problem(
                    context,
                    GateSeverity::Reject,
                    location,
                    format!(
                        "选项序号 {choice} 不在 {} 的 Select 分支里。",
                        node.script_name
                    ),
                    option_candidates(&allowed),
                );
                return;
            }
            for site in &sites.names {
                context
                    .flags
                    .insert(flag_key(&site.name, site.index), *choice);
            }
        }
        Some(PlanChoose::Text(text)) => {
            push_problem(
                context,
                GateSeverity::Warning,
                location,
                format!(
                    "无法确认：脚本里没有选项文字，核对不了「{text}」；只确认了 {} 有 Select 和分支。",
                    node.script_name
                ),
                option_candidates(&allowed),
            );
        }
        None => {
            push_problem(
                context,
                GateSeverity::Warning,
                location,
                "无法确认：选项站没有写 choose。".to_owned(),
                Vec::new(),
            );
        }
    }
    if truth == Truth::True {
        apply_node_writes(context, location, &node);
    }
}
