//! Chapter-ending reference and main-story coverage checks for the data-backed submit gate.
//!
//! Corresponds to `src/planner/gate/required.ts`.

use ffpr_data::{
    EventNode, RequiredStoryEvent, ScriptEffectPayload, StoryEventSelector, flag_graph_nodes,
    required_story_events,
};
use ffpr_runner::plan::{
    ChapterPlan, EventReference, PlanStation, PlanStationAction, StationTarget,
};

use super::context::{GateContext, chapter_location, push_problem};
use super::reachability::check_reference_reachability;
use super::reference::{reference_label, resolve_reference};
use super::types::GateSeverity;

fn is_scenario_flag(flag: &str) -> bool {
    flag.strip_prefix("ScenarioFlag")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit()))
}

fn event_text(node: &EventNode, required: &RequiredStoryEvent) -> String {
    let file = match &node.layer {
        None => "无事件层".to_owned(),
        Some(layer) => format!("{layer}.json"),
    };
    let entity_id = match node.entity_id {
        Some(entity_id) => entity_id.to_string(),
        None => "?".to_owned(),
    };
    format!(
        "地图 {} {file}#{entity_id}「{}」（{}[{}]）",
        node.map_id, node.object_name, required.flag, required.index
    )
}

fn same_node(node: &EventNode, target: &EventReference) -> bool {
    let layer = target.file.strip_suffix(".json").unwrap_or(&target.file);
    node.map_id == target.map_id
        && node.entity_id == Some(target.entity_id)
        && node.layer.as_deref() == Some(layer)
}

fn station_covers(station: &PlanStation, required: &RequiredStoryEvent) -> bool {
    let target = &station.target;
    if matches!(
        station.do_action,
        PlanStationAction::Story | PlanStationAction::Choose
    ) && let StationTarget::Event(target) = target
    {
        return required.nodes.iter().any(|node| same_node(node, target))
            || required
                .automatic_before
                .iter()
                .any(|node| same_node(node, target));
    }
    if station.do_action == PlanStationAction::Boss
        && let StationTarget::Boss(target) = target
    {
        return required.nodes.iter().any(|node| {
            node.effects.iter().any(|entry| {
                matches!(
                    &entry.effect.payload,
                    ScriptEffectPayload::Battle {
                        group: Some(group),
                        boss: true,
                        ..
                    } if *group == target.group_id
                )
            })
        });
    }
    false
}

fn planned_stations(plan: &ChapterPlan) -> Vec<&PlanStation> {
    plan.segments
        .iter()
        .flat_map(|segment| segment.stations.iter())
        .collect()
}

/// Every required story-flag group needs one matching story/choice station (or its boss station).
pub fn check_required_story(context: &mut GateContext<'_>) {
    let Some(end) = context.plan.end_event.as_ref() else {
        return;
    };
    let label_target = StationTarget::Event(end.clone());
    let location = chapter_location(&format!("endEvent {}", reference_label(&label_target)));
    let resolved = resolve_reference(context.data, &label_target, context.graph);
    let Some(resolved) = resolved.value else {
        push_problem(
            context,
            GateSeverity::Reject,
            &location,
            format!("收尾事件引用解析不了：{}", resolved.reason),
            Vec::new(),
        );
        return;
    };
    check_reference_reachability(context, &location, &resolved);
    let Some(graph) = context.graph else {
        push_problem(
            context,
            GateSeverity::Warning,
            &location,
            "无法确认必经剧情：没有提供旗标图。".to_owned(),
            Vec::new(),
        );
        return;
    };
    let has_story_flags = graph.nodes.iter().any(|node| {
        node.writes
            .iter()
            .any(|write| is_scenario_flag(&write.flag))
    });
    if !has_story_flags {
        return;
    }
    let end_nodes = flag_graph_nodes(
        graph,
        &StoryEventSelector {
            map_id: end.map_id,
            file: end.file.clone(),
            entity_id: end.entity_id,
        },
    );
    if end_nodes.len() != 1 {
        push_problem(
            context,
            GateSeverity::Warning,
            &location,
            format!(
                "无法确认必经剧情：收尾引用在旗标图里对应 {} 个节点。",
                end_nodes.len()
            ),
            Vec::new(),
        );
        return;
    }
    let end_node = end_nodes[0];
    let required = required_story_events(graph, end_node, &context.initial_flags);
    for issue in &required.issues {
        push_problem(
            context,
            GateSeverity::Warning,
            &location,
            format!("无法完整确认必经剧情：{issue}。"),
            Vec::new(),
        );
    }
    let stations = planned_stations(context.plan);
    for event in &required.events {
        if stations
            .iter()
            .any(|station| station_covers(station, event))
        {
            continue;
        }
        let Some(node) = event.nodes.first() else {
            continue;
        };
        let reason = format!(
            "必经剧情缺少对应的剧情站或选项站：{}。给该事件补 do=story 站；有剧情选项就写 do=choose 和 choose，并放在 endEvent 之前。候选列出的是同旗标的其他可引用事件，可替换 target，不要发明动作",
            event_text(node, event)
        );
        let candidates = event
            .nodes
            .iter()
            .skip(1)
            .map(|alternative| event_text(alternative, event))
            .collect();
        push_problem(context, GateSeverity::Reject, &location, reason, candidates);
    }
}
