//! Public offline game-file export API (`docs/migration-plan.md` §6 M2a, `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/export/index.ts`.

pub mod action_direction;
pub mod characters;
pub mod csv;
pub mod doors;
pub mod entities;
pub mod internal_types;
pub mod items;
pub mod jumps;
pub mod manifest;
pub mod maps;
pub mod messages;
pub mod monsters;
pub mod resources;
pub mod summary;
pub mod tiled;
pub mod types;
pub mod vehicles;
pub mod world_encounters;

pub use action_direction::{
    ACTION_SIDE_BITS, ALL_ACTION_SIDES, ActionSide, action_direction_allows, action_side_bit,
    action_side_of_facing, action_side_text, action_sides_text, read_action_direction,
};
pub use characters::{
    CharacterExperienceRow, CharacterExport, CharacterExportError, CharacterGrowthRow,
    CharacterLevelStats, CharacterStats, EMPTY_CHARACTER_EXPORT, GameCharacter,
    build_character_export, character_level_from_growth, parse_character_export,
};
pub use csv::{
    CsvRow, csv_integer, csv_integer_str, csv_integer_value, none_as_null, parse_csv,
    parse_csv_table,
};
pub use doors::{dedupe_solid_objects, parse_door_switches, parse_solid_objects};
pub use entities::{
    EventScripts, HiddenItemTrigger, HiddenItemsParse, ScriptHiddenParse, ScriptItemGrant,
    align_event_trigger_cells, dedupe_npcs, dedupe_points, entity_object_list, hidden_items_of,
    is_item_grant_mnemonic, layer_condition, npc_interaction_cells, parse_entity,
    parse_entity_events, parse_entity_points, parse_event_exits, parse_event_file,
    parse_event_npcs, parse_hidden_items, parse_hidden_items_detailed, parse_package_entity_layers,
    parse_script_hidden_items, parse_script_hidden_items_detailed, script_item_grants,
};
pub use internal_types::{MapBounds, MessageTables};
pub use items::{
    AbilityMasterRow, ConditionMasterRow, FunctionGroupSlot, ItemEffect, ItemMasterRow,
    ItemMasterTables, apply_item_effects, build_item_effects, empty_item_master_tables,
    parse_ability_master_csv, parse_condition_csv, parse_condition_group_csv, parse_function_csv,
    parse_function_group_csv, parse_item_master_csv,
};
pub use jumps::{JUMP_DELTAS, JUMP_FACINGS, JumpParse, jump_delta, parse_jumps};
pub use manifest::{
    ManifestError, VerifiedGameExport, has_verified_game_export, parse_game_export_manifest,
    verify_game_export,
};
pub use maps::{
    WORLD_GROUP_MODES, WorldAttribute, build_world_map, game_map_file_from_parsed,
    is_world_map_resource, parse_attribute_layer, parse_collision_layers, parse_submap,
    parse_transportation_groups, parse_value_layers, parse_world_arrivals,
    parse_world_exit_scripts,
};
pub use messages::{build_items, map_title_names, parse_message_table};
pub use monsters::{
    merge_party_rewards, parse_encounter_area_grids, parse_encounter_areas, parse_monster_parties,
    parse_monster_party_slots, parse_monster_resources, parse_monster_rewards, parse_monster_sets,
};
pub use resources::{
    package_name_of, parse_content_csv, parse_map_csv, parse_script_names, parse_treasure_box_csv,
};
pub use summary::{
    AtlasSummary, CollisionSummary, DiskSubmaps, ExportSummary, JumpSkippedSummary,
    UnresolvedSummary, build_export_summary, format_export_summary,
};
pub use tiled::{
    map_size_of, object_cell, object_name, object_number, object_rect, object_type, property_value,
    tile_layer_size, tile_layers,
};
pub use types::{
    CellRect, CellTuple, CollisionLayer, ContentEntry, EncounterAreaFootResource,
    EncounterAreaGridResource, EncounterAreaResource, EntityCondition, EntityConditions,
    EntityParse, EventTrigger, GameHiddenItem, GameItem, GameMapChest, GameMapFile, GameMapNpc,
    GameMapPoint, GameMapPointEntry, InlineEventLayer, InlineScript, ItemKind, ItemRestores,
    ItemRevive, JumpFacing, JumpKind, JumpSkip, MapDoorSwitch, MapExit, MapExitKind, MapFileSet,
    MapJump, MapResource, MapSolid, MapSolidReference, MapSwitchReference, Marker,
    MonsterPartyResource, MonsterResource, MonsterReward, MonsterSetResource, MonsterSetSlot,
    MoveArea, NamedJsonFile, Npc, ParsedMap, TRANSPORT_KINDS, ToLayer, TransportKind,
    TrilingualNames, UnresolvedObject, VEHICLE_KINDS, ValueLayer, VehicleKind, VehicleSource,
    WORLD_MODES, WorldArrival, WorldEncounterArea, WorldEncounterAreaResource,
    WorldEncounterExport, WorldEncounterFoot, WorldEncounterGrid, WorldEncounterGridResource,
    WorldEncounterGroup, WorldEncounterMap, WorldEncounterMapResource, WorldEncounters, WorldExit,
    WorldMapData, WorldMode, is_transport_kind, is_transport_kind_value, is_vehicle_kind,
    is_vehicle_kind_value, parse_game_items, parse_game_map_file,
};
pub use vehicles::{
    ExitVehicleContext, ObjectTransportFields, allowed_transport_from_ids,
    parse_transportation_kinds, parse_transportation_modes, transport_fields_for_object,
    vehicle_after_exit_for_object, vehicle_from_ids, vehicle_from_script,
    vehicle_required_for_object,
};
pub use world_encounters::{
    BuildWorldEncounterExportInput, WorldEncounterParseError, WorldEncounterSourceMap,
    build_world_encounter_export, empty_world_encounters, foot_attribute_id, parse_encounter_grid,
    parse_non_encount_areas, parse_world_encounters,
};
