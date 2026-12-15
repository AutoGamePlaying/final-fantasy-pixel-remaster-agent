//! Shared utilities and offline game data layer for FFPR.
//!
//! Corresponds to TypeScript directories `src/shared/` and `src/data/` (`docs/rust-plan.md` §2):
//! paths, export loading and manifest verification, game data, message tables, event scripts
//! (CFG, effect summaries, flag graph), static world model, queries, and canonical parity
//! formatting.
//!
//! Top-level re-exports mirror `src/data/index.ts` in snake_case so higher crates only need to
//! import public data-layer items from `ffpr_data`.

pub mod export;
pub mod parity;
pub mod query;
pub mod script;
pub mod shared;
pub mod world;

// --- export (`src/data/export/index.ts`) ---
pub use export::{
    ACTION_SIDE_BITS, ALL_ACTION_SIDES, AbilityMasterRow, ActionSide, AtlasSummary,
    BuildWorldEncounterExportInput, CellRect, CellTuple, CharacterExperienceRow, CharacterExport,
    CharacterExportError, CharacterGrowthRow, CharacterLevelStats, CharacterStats, CollisionLayer,
    CollisionSummary, ConditionMasterRow, ContentEntry, CsvRow, DiskSubmaps,
    EMPTY_CHARACTER_EXPORT, EncounterAreaFootResource, EncounterAreaGridResource,
    EncounterAreaResource, EntityCondition, EntityConditions, EntityParse, EventScripts,
    EventTrigger, ExitVehicleContext, ExportSummary, FunctionGroupSlot, GameCharacter,
    GameHiddenItem, GameItem, GameMapChest, GameMapFile, GameMapNpc, GameMapPoint,
    GameMapPointEntry, HiddenItemTrigger, HiddenItemsParse, InlineEventLayer, InlineScript,
    ItemEffect, ItemKind, ItemMasterRow, ItemMasterTables, ItemRestores, ItemRevive, JUMP_DELTAS,
    JUMP_FACINGS, JumpFacing, JumpKind, JumpParse, JumpSkip, JumpSkippedSummary, ManifestError,
    MapBounds, MapDoorSwitch, MapExit, MapExitKind, MapFileSet, MapJump, MapResource, MapSolid,
    MapSolidReference, MapSwitchReference, Marker, MessageTables, MonsterPartyResource,
    MonsterResource, MonsterReward, MonsterSetResource, MonsterSetSlot, MoveArea, NamedJsonFile,
    Npc, ObjectTransportFields, ParsedMap, ScriptHiddenParse, ScriptItemGrant, TRANSPORT_KINDS,
    ToLayer, TransportKind, TrilingualNames, UnresolvedObject, UnresolvedSummary, VEHICLE_KINDS,
    ValueLayer, VehicleKind, VehicleSource, VerifiedGameExport, WORLD_GROUP_MODES, WORLD_MODES,
    WorldArrival, WorldAttribute, WorldEncounterArea, WorldEncounterAreaResource,
    WorldEncounterExport, WorldEncounterFoot, WorldEncounterGrid, WorldEncounterGridResource,
    WorldEncounterGroup, WorldEncounterMap, WorldEncounterMapResource, WorldEncounterParseError,
    WorldEncounterSourceMap, WorldEncounters, WorldExit, WorldMapData, WorldMode,
    action_direction_allows, action_side_bit, action_side_of_facing, action_side_text,
    action_sides_text, align_event_trigger_cells, allowed_transport_from_ids, apply_item_effects,
    build_character_export, build_export_summary, build_item_effects, build_items,
    build_world_encounter_export, build_world_map, character_level_from_growth, csv_integer,
    csv_integer_str, csv_integer_value, dedupe_npcs, dedupe_points, dedupe_solid_objects,
    empty_item_master_tables, empty_world_encounters, entity_object_list, foot_attribute_id,
    format_export_summary, game_map_file_from_parsed, has_verified_game_export, hidden_items_of,
    is_item_grant_mnemonic, is_transport_kind, is_transport_kind_value, is_vehicle_kind,
    is_vehicle_kind_value, is_world_map_resource, jump_delta, layer_condition, map_size_of,
    map_title_names, merge_party_rewards, none_as_null, npc_interaction_cells, object_cell,
    object_name, object_number, object_rect, object_type, package_name_of,
    parse_ability_master_csv, parse_attribute_layer, parse_character_export,
    parse_collision_layers, parse_condition_csv, parse_condition_group_csv, parse_content_csv,
    parse_csv, parse_csv_table, parse_door_switches, parse_encounter_area_grids,
    parse_encounter_areas, parse_encounter_grid, parse_entity, parse_entity_events,
    parse_entity_points, parse_event_exits, parse_event_file, parse_event_npcs, parse_function_csv,
    parse_function_group_csv, parse_game_export_manifest, parse_game_items, parse_game_map_file,
    parse_hidden_items, parse_hidden_items_detailed, parse_item_master_csv, parse_jumps,
    parse_map_csv, parse_message_table, parse_monster_parties, parse_monster_party_slots,
    parse_monster_resources, parse_monster_rewards, parse_monster_sets, parse_non_encount_areas,
    parse_package_entity_layers, parse_script_hidden_items, parse_script_hidden_items_detailed,
    parse_script_names, parse_solid_objects, parse_submap, parse_transportation_groups,
    parse_transportation_kinds, parse_transportation_modes, parse_treasure_box_csv,
    parse_value_layers, parse_world_arrivals, parse_world_encounters, parse_world_exit_scripts,
    property_value, read_action_direction, script_item_grants, tile_layer_size, tile_layers,
    transport_fields_for_object, vehicle_after_exit_for_object, vehicle_from_ids,
    vehicle_from_script, vehicle_required_for_object, verify_game_export,
};

// --- script (`src/data/script/index.ts`) ---
pub use script::npc_doors::{
    DoorOpenerDoor, DoorOpenerFlag, DoorOpenerNpc, NpcDoorError, NpcDoorOpener,
    NpcDoorScriptAnalysis, analyze_npc_door_script, load_npc_door_openers_for_maps,
    npc_door_openers,
};
pub use script::query::{
    EventQueryResult, EventSelector, QueriedEffect, events_setting_flag, find_events, query_events,
    triggerable_events,
};
pub use script::required::{
    RequiredStoryEvent, RequiredStoryEvents, StoryEventSelector, flag_graph_nodes,
    required_story_events,
};
pub use script::triggers::{
    RestorePointBehavior, TriggerMode, TriggerObject, TriggerPoint, restore_behavior_of_effects,
    restore_behavior_of_point, trigger_basis_of, trigger_basis_of_point, trigger_mode_of,
    trigger_mode_of_point,
};
pub use script::{
    AnalysisIssue, AnalysisIssueKind, BindingIssue, BindingIssueKind, BoundObject, BoundObjectKind,
    CategoryCoverage, Condition, ConditionSite, ControlFlow, ControlFlowEdge, ControlFlowEdgeKind,
    ControlFlowIssue, ControlFlowIssueKind, DEFAULT_SCRIPT_NAME, EffectOccurrence, EntityOperation,
    EntityTarget, EventEffect, EventFlagRead, EventFlagReadKind, EventFlagWrite, EventNode,
    FlagDependencyEdge, FlagGraph, FlagRead, FlagState, GraphIssue, InstructionType, ItemOperation,
    LayerVisibility, LoadScriptError, LoadVehicleMountsError, MNEMONIC_CATEGORIES, MapBinding,
    MapBindings, MapLayerConditionStat, MnemonicCategory, PLAYER_PUPPET_ENTITY, PUPPET_DIRECTIONS,
    PartyOperation, PathCondition, PathConditionInterner, PathNode, PuppetAxis, PuppetDirection,
    PuppetEffect, PuppetEntity, PuppetEntityVisibility, PuppetMove, PuppetMoveToTarget,
    PuppetPositionTarget, PuppetProgram, PuppetVisibility, RandomRange, ResolvedScript, Script,
    ScriptContinuation, ScriptContinuationKind, ScriptCoverage, ScriptEffect, ScriptEffectPayload,
    ScriptFile, ScriptFileError, ScriptFileIndex, ScriptInstruction, ScriptJson, ScriptJsonSource,
    ScriptMapEdge, ScriptMapEdgeTrigger, ScriptMapEdges, ScriptOperands, ScriptParseError,
    ScriptResolution, ScriptSegment, ScriptSource, ScriptSummary, SegmentConditions, StateKind,
    SysCallMeaning, TimerOperation, Truth, UnanalyzableScript, ValueOperand, VehicleMountEvent,
    VehicleMountTrigger, VehicleOperation, VisibilityAnalysis, all_conditions, always,
    analyze_visibility, any_conditions, atom, bind_map_scripts, build_control_flow,
    build_flag_graph, classify_mnemonic, classify_sys_call, condition_of, condition_of_entity,
    coverage_from_files, evaluate_path, flag_key, flag_reads, format_flag_state, format_path,
    integer_operand, known_mnemonics, load_flag_graph, load_npc_door_openers,
    load_script_map_edges, load_scripts, load_scripts_from_root, load_vehicle_mount_events,
    main_entry_point, negate, parse_puppet_program, parse_script, puppet_direction_of,
    puppet_entity_of, real_operand, resolve_map_script, script_map_edge_flags, script_map_edges,
    solve_segment_conditions, string_operand, summarize_script, vehicle_mount_events,
    with_path_condition_interner,
};

// --- query (`src/data/query/index.ts`, excluding internal `indexes` and `static_data`) ---
pub use query::event_battles::{EventBattleGroup, event_battle_groups};
pub use query::load::{LoadGameDataError, load_game_data};
pub use query::query::{
    boss_group_by_id, character_by_id, character_level_at, character_level_for_experience,
    characters_named, chest_by_flag, encounter_group_by_id, encounters_for_area,
    encounters_for_map, encounters_for_world_cell, event_by_id, exit_at, hidden_item_at,
    hidden_item_by_flag, item_by_id, items_named, magic_by_id, magic_named, map_by_id, maps_named,
    monster_by_id, monster_reward_by_id, monsters_by_book_id, npc_by_id, npc_door_openers_for_map,
    objects_at, point_by_id, restore_point_at, save_point_at, shop_by_id,
};
pub use query::script_map_edges::{script_map_edges_for_map, uncertain_script_map_edges_for_map};
pub use query::types::{
    CellObjects, EncounterGroup, EncounterGroupOrigin, EncounterRow, EncounterScope, GameData,
    GameDataIndexes, GameDataSummary, GameItemDetails, GameMap, LocatedExit, LocatedPoint,
    MagicRow, MapChest, MapEvent, MapHiddenItem, MapNpc, MapPoint, MonsterDropRow, MonsterMoveRow,
    MonsterRow, PointKind, QueryList, QueryResult, ShopClerk, ShopDetails, ShopProductRow, ShopRow,
    StaticItemRow, StaticMapRow, TreasureRow, WorldCellEncounter,
};

// --- world (`src/data/world/index.ts`) ---
pub use world::jumps::{is_jump_move, jump_moves, jump_stand, jumps_from_observed};
pub use world::landings::{
    ExitLanding, GameMapLookup, LandingSource, find_exit_landing, map_layer_at,
};
pub use world::move_state::{
    MOVE_STATE_NAMES, MoveStateError, MoveStateName, move_state_of_world_mode,
    world_mode_of_move_state,
};
pub use world::nav::{
    BLOCKED_ON_FOOT, Cell, CellGrid, CellRule, CellValue, DangerCell, LAYER_Z, LayerChange,
    LayerNode, LayeredGrid, LayeredRouteResult, LayeredView, MOUNTAINS, NavError, NavResult, OPEN,
    ObservedMove, OrderedMap, PassageCell, SEA, STAIRS, Transition, cell_key, corners, edge_key,
    entity_layer, find_path, floor_rule, half_wall_blocks, has_terrain, indoor_grid,
    is_danger_node, is_passage_node, layered_components, layered_grid, layered_path, layered_route,
    layered_route_avoiding, layered_view, passable, path_toward, render_cells, search,
    terrain_rule,
};
pub use world::regions::{
    CollisionSnapshot, CollisionSnapshotLayer, MapRegion, MapRegionOptions, Reachability,
    RegionBlock, RegionOptions, build_map_region, build_region_from_snapshot, collision_snapshot,
    collision_snapshot_from_map, danger_cells_from_map, event_cells_from_map,
    passage_cells_from_map,
};
pub use world::world::{
    SURFACE_WORLD_MODES, WorldZones, build_world_zones, world_point, world_zone_at,
};
