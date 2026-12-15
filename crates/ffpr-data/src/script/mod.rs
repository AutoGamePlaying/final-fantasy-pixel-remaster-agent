//! Core event script IR, mnemonic table, control-flow graph, visibility analysis, puppet programs,
//! and conservative effect summaries (`src/data/script/`).

pub mod bindings;
pub mod cfg;
pub mod conditions;
pub mod coverage;
pub mod effects;
pub mod files;
pub mod graph;
pub mod ir;
pub mod load;
pub mod map_edges;
pub mod mnemonics;
pub mod npc_doors;
pub mod paths;
pub mod puppets;
pub mod query;
pub mod required;
pub mod triggers;
pub mod vehicle_mounts;

pub use bindings::{
    BindingIssue, BindingIssueKind, BoundObject, BoundObjectKind, MapBinding, MapBindings,
    PuppetEntityVisibility, ResolvedScript, ScriptResolution, bind_map_scripts, resolve_map_script,
};
pub use cfg::{
    Condition, ControlFlow, ControlFlowEdge, ControlFlowEdgeKind, ControlFlowIssue,
    ControlFlowIssueKind, PathCondition, PathConditionInterner, PathNode, StateKind, ValueOperand,
    all_conditions, always, any_conditions, atom, build_control_flow, condition_of, negate,
    with_path_condition_interner,
};
pub use conditions::{
    FlagRead, FlagState, Truth, condition_of_entity, evaluate_path, flag_key, flag_reads,
    format_flag_state, format_path,
};
pub use coverage::{CategoryCoverage, ScriptCoverage, UnanalyzableScript, coverage_from_files};
pub use effects::{
    AnalysisIssue, AnalysisIssueKind, ConditionSite, EffectOccurrence, EntityOperation,
    EntityTarget, ItemOperation, PartyOperation, PuppetEffect, RandomRange, ScriptContinuation,
    ScriptContinuationKind, ScriptEffect, ScriptEffectPayload, ScriptSummary, SysCallMeaning,
    TimerOperation, VehicleOperation, classify_sys_call, summarize_script,
};
pub use files::{
    ScriptFile, ScriptFileError, ScriptFileIndex, ScriptJson, ScriptSource, load_scripts,
    load_scripts_from_root,
};
pub use graph::{
    EventEffect, EventFlagRead, EventFlagReadKind, EventFlagWrite, EventNode, FlagDependencyEdge,
    FlagGraph, GraphIssue, MapLayerConditionStat, build_flag_graph,
};
pub use ir::{
    DEFAULT_SCRIPT_NAME, InstructionType, Script, ScriptInstruction, ScriptJsonSource,
    ScriptOperands, ScriptParseError, ScriptSegment, integer_operand, main_entry_point,
    parse_script, real_operand, string_operand,
};
pub use load::{LoadScriptError, load_flag_graph, load_npc_door_openers, load_script_map_edges};
pub use map_edges::{
    ScriptMapEdge, ScriptMapEdgeTrigger, ScriptMapEdges, script_map_edge_flags, script_map_edges,
};
pub use mnemonics::{MNEMONIC_CATEGORIES, MnemonicCategory, classify_mnemonic, known_mnemonics};
pub use paths::{
    LayerVisibility, PuppetVisibility, SegmentConditions, VisibilityAnalysis, analyze_visibility,
    solve_segment_conditions,
};
pub use puppets::{
    PLAYER_PUPPET_ENTITY, PUPPET_DIRECTIONS, PuppetAxis, PuppetDirection, PuppetEntity, PuppetMove,
    PuppetMoveToTarget, PuppetPositionTarget, PuppetProgram, parse_puppet_program,
    puppet_direction_of, puppet_entity_of,
};
pub use vehicle_mounts::{
    LoadVehicleMountsError, VehicleMountEvent, VehicleMountTrigger, load_vehicle_mount_events,
    vehicle_mount_events,
};

#[cfg(test)]
pub(crate) mod test_support {
    use std::fs;
    use std::path::PathBuf;

    use indexmap::IndexMap;
    use serde_json::Value;

    use crate::export::{GameMapFile, parse_game_map_file};

    use super::files::{ScriptFileIndex, load_scripts_from_root};
    use super::ir::{Script, parse_script};

    pub(crate) fn fixtures_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test/fixtures/data/script")
    }

    pub(crate) fn fixture_json(name: &str) -> Value {
        let path = fixtures_dir().join(format!("{name}.json"));
        let raw = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("failed to read fixture {}: {error}", path.display()));
        serde_json::from_str(&raw)
            .unwrap_or_else(|error| panic!("failed to parse fixture {}: {error}", path.display()))
    }

    pub(crate) fn fixture_script(name: &str) -> Script {
        let value = fixture_json(name);
        parse_script(&value, None)
            .unwrap_or_else(|error| panic!("failed to parse script fixture {name}: {error}"))
    }

    pub(crate) fn binding_scripts() -> ScriptFileIndex {
        load_scripts_from_root(fixtures_dir().join("binding-files"))
            .unwrap_or_else(|error| panic!("failed to load binding-files fixture: {error}"))
    }

    pub(crate) fn binding_maps() -> Vec<GameMapFile> {
        let value = fixture_json("binding-maps");
        let entries = value
            .as_array()
            .expect("binding-maps.json must be an array");
        entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                parse_game_map_file(entry)
                    .unwrap_or_else(|| panic!("binding-maps.json entry {index} is not a valid map"))
            })
            .collect()
    }

    pub(crate) fn binding_script_names() -> IndexMap<i64, String> {
        IndexMap::from([
            (1, "sc_e_first".to_owned()),
            (2, "sc_e_second".to_owned()),
            (3, "sc_e_battle".to_owned()),
            (4, "sc_e_change".to_owned()),
            (5, "sc_e_dup".to_owned()),
            (6, "sc_e_layer".to_owned()),
        ])
    }
}
