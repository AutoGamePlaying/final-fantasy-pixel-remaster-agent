//! Self-made script-driven ChangeMap edges for travel tests; no exported game data is used.
//!
//! Corresponds to TypeScript `test/fixtures/skills/travel/script-edges.ts`.

use ffpr_data::{
    Cell, EntityCondition, PathCondition, ScriptMapEdge, ScriptMapEdgeTrigger, always,
    condition_of_entity,
};

/// A flag condition invented for tests: story[1] = 1.
pub fn story_flag_condition() -> PathCondition {
    condition_of_entity(&EntityCondition {
        flag: "story".to_owned(),
        index: 1,
        value: 1,
    })
}

/// Optional fields for [`script_edge`].
#[derive(Debug, Clone)]
pub struct ScriptEdgeFields {
    pub map_id: i64,
    pub cell: Cell,
    pub to_map: i64,
    pub landing: Cell,
    pub trigger: Option<ScriptMapEdgeTrigger>,
    pub script_id: Option<i64>,
    pub condition: Option<PathCondition>,
    pub entity_condition: Option<Vec<EntityCondition>>,
    pub uncertain: Option<bool>,
    pub reason: Option<String>,
}

impl ScriptEdgeFields {
    pub fn new(map_id: i64, cell: Cell, to_map: i64, landing: Cell) -> Self {
        Self {
            map_id,
            cell,
            to_map,
            landing,
            trigger: None,
            script_id: None,
            condition: None,
            entity_condition: None,
            uncertain: None,
            reason: None,
        }
    }
}

/// Builds one self-authored script-driven map edge.
pub fn script_edge(fields: ScriptEdgeFields) -> ScriptMapEdge {
    let script_id = fields.script_id.unwrap_or(1);
    ScriptMapEdge {
        map_id: fields.map_id,
        map_name: format!("TravelMap_{}", fields.map_id),
        cell: Some(fields.cell),
        trigger: fields.trigger.unwrap_or(ScriptMapEdgeTrigger::Step),
        object_name: format!("脚本换图_{script_id}"),
        script_name: format!("sc_travel_{script_id}"),
        script_id,
        layer: None,
        to_map: Some(fields.to_map),
        to_point: Some(1),
        landing: Some(fields.landing),
        landing_layer: Some(1),
        condition: fields.condition.unwrap_or_else(always),
        entity_condition: Some(fields.entity_condition.unwrap_or_default()),
        uncertain: fields.uncertain.unwrap_or(false),
        reason: fields.reason,
    }
}
