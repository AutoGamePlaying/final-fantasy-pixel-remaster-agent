//! Map-scoped queries over script-driven `ChangeMap` edges (`docs/migration-plan.md` §6 M2c,
//! task 34, `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/query/script-map-edges.ts`.

use crate::script::ScriptMapEdge;

use super::types::QueryList;

/// Returns every script edge whose start map is `map_id`. Edges already exported as ordinary exits
/// are not part of this list; `load_script_map_edges` keeps that de-duplication in `script`.
pub fn script_map_edges_for_map(edges: &[ScriptMapEdge], map_id: i64) -> QueryList<ScriptMapEdge> {
    let values: Vec<ScriptMapEdge> = edges
        .iter()
        .filter(|edge| edge.map_id == map_id)
        .cloned()
        .collect();
    if values.is_empty() {
        QueryList {
            values,
            reason: Some(format!("没有找到地图 {map_id} 的脚本换图边。")),
        }
    } else {
        QueryList {
            values,
            reason: None,
        }
    }
}

/// Returns uncertain script edges for one map, with their reasons already stored on each edge.
pub fn uncertain_script_map_edges_for_map(
    edges: &[ScriptMapEdge],
    map_id: i64,
) -> QueryList<ScriptMapEdge> {
    let values: Vec<ScriptMapEdge> = edges
        .iter()
        .filter(|edge| edge.map_id == map_id && edge.uncertain)
        .cloned()
        .collect();
    if values.is_empty() {
        QueryList {
            values,
            reason: Some(format!("地图 {map_id} 没有不确定的脚本换图边。")),
        }
    } else {
        QueryList {
            values,
            reason: None,
        }
    }
}
