//! Read-only queries over the event flag graph.
//!
//! Corresponds to `src/data/script/query.ts`.

use serde::{Deserialize, Serialize};

use super::cfg::PathCondition;
use super::conditions::{FlagState, Truth, evaluate_path};
use super::effects::ScriptEffect;
use super::graph::{EventNode, FlagGraph};

/// One [`super::graph::EventEffect`] annotated with its evaluated reachability under a flag state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueriedEffect {
    pub script_name: String,
    pub script_location: String,
    pub instruction_index: usize,
    pub path: PathCondition,
    pub after_battle: bool,
    pub effect: ScriptEffect,
    pub reachable: Truth,
}

/// Evaluation of one [`EventNode`]'s availability and per-effect reachability under a flag state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventQueryResult {
    pub node: EventNode,
    pub availability: Truth,
    pub effects: Vec<QueriedEffect>,
}

/// Filter criteria for [`find_events`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventSelector {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
}

/// Evaluates every event node's availability and effect reachability against `flags`.
pub fn query_events(graph: &FlagGraph, flags: &FlagState) -> Vec<EventQueryResult> {
    graph
        .nodes
        .iter()
        .map(|node| EventQueryResult {
            node: node.clone(),
            availability: evaluate_path(&node.availability, flags),
            effects: node
                .effects
                .iter()
                .map(|effect| QueriedEffect {
                    script_name: effect.script_name.clone(),
                    script_location: effect.script_location.clone(),
                    instruction_index: effect.instruction_index,
                    path: effect.path.clone(),
                    after_battle: effect.after_battle,
                    effect: effect.effect.clone(),
                    reachable: evaluate_path(&effect.path, flags),
                })
                .collect(),
        })
        .collect()
}

/// Returns only events whose availability evaluates to [`Truth::True`] under `flags`.
pub fn triggerable_events(graph: &FlagGraph, flags: &FlagState) -> Vec<EventQueryResult> {
    query_events(graph, flags)
        .into_iter()
        .filter(|result| result.availability == Truth::True)
        .collect()
}

/// Lists event nodes that write `(flag, index)`, optionally restricted to a specific boolean value.
pub fn events_setting_flag<'a>(
    graph: &'a FlagGraph,
    flag: &str,
    index: i64,
    value: Option<bool>,
) -> Vec<&'a EventNode> {
    graph
        .nodes
        .iter()
        .filter(|node| {
            node.writes.iter().any(|write| {
                write.flag == flag
                    && write.index == index
                    && value.is_none_or(|wanted| write.value == wanted)
            })
        })
        .collect()
}

/// Finds event nodes matching all present fields of `selector` (`script_name` is case-insensitive).
pub fn find_events<'a>(graph: &'a FlagGraph, selector: &EventSelector) -> Vec<&'a EventNode> {
    let wanted_script = selector.script_name.as_deref().map(str::to_lowercase);
    graph
        .nodes
        .iter()
        .filter(|node| {
            selector.map_id.is_none_or(|id| node.map_id == id)
                && wanted_script
                    .as_deref()
                    .is_none_or(|name| node.script_name.to_lowercase() == name)
                && selector
                    .event_id
                    .as_deref()
                    .is_none_or(|event_id| node.id == event_id)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use crate::script::conditions::{FlagState, Truth};
    use crate::script::effects::ScriptEffectPayload;
    use crate::script::graph::{FlagGraph, build_flag_graph};
    use crate::script::test_support::{binding_maps, binding_script_names, binding_scripts};

    use super::{
        EventSelector, events_setting_flag, find_events, query_events, triggerable_events,
    };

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

    #[test]
    fn lists_triggerable_events_by_flags_and_producers_by_target_flag() {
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

        let producers = events_setting_flag(&built, "ScenarioFlag1", 22, None);
        assert_eq!(producers.len(), 1);
        assert_eq!(producers[0].script_name, "sc_e_battle");
        assert_eq!(
            events_setting_flag(&built, "ScenarioFlag1", 22, Some(true)).len(),
            1
        );
        assert!(events_setting_flag(&built, "ScenarioFlag1", 22, Some(false)).is_empty());

        let battle_result = query_events(&built, &flags(&[("ScenarioFlag1[20]", 1)]))
            .into_iter()
            .find(|candidate| candidate.node.script_name == "sc_e_battle")
            .expect("sc_e_battle should be present");
        let write = battle_result
            .effects
            .iter()
            .find(|effect| matches!(effect.effect.payload, ScriptEffectPayload::FlagWrite { .. }))
            .expect("flag-write effect should exist");
        assert_eq!(write.reachable, Truth::True);

        // Verify QueriedEffect JSON key order matches `{ ...effect, reachable }`.
        let encoded = serde_json::to_value(write).expect("queried effect should serialize");
        let keys: Vec<&str> = encoded
            .as_object()
            .expect("queried effect should be JSON object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            vec![
                "scriptName",
                "scriptLocation",
                "instructionIndex",
                "path",
                "afterBattle",
                "effect",
                "reachable",
            ]
        );
        assert_eq!(
            encoded.get("reachable"),
            Some(&Value::String("true".to_owned()))
        );
    }

    #[test]
    fn find_events_filters_by_map_case_insensitive_script_name_and_event_id() {
        let built = graph();
        let writers = find_events(
            &built,
            &EventSelector {
                map_id: Some(90010),
                script_name: Some("SC_E_FIRST".to_owned()),
                event_id: None,
            },
        );
        assert_eq!(writers.len(), 1);
        let writer = writers[0];
        assert_eq!(writer.script_name, "sc_e_first");

        let by_id = find_events(
            &built,
            &EventSelector {
                map_id: None,
                script_name: None,
                event_id: Some(writer.id.clone()),
            },
        );
        assert_eq!(by_id.len(), 1);
        assert_eq!(by_id[0].id, writer.id);
    }
}
