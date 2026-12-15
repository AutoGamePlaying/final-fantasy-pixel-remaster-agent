//! Public L1 game-data query types, static bridge table parsers, reference indexes, and loader
//! (`docs/migration-plan.md` §2 principles 2 and 4, `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/query/{types,static,indexes,load}.ts`.

pub mod event_battles;
pub mod indexes;
pub mod load;
#[allow(clippy::module_inception)]
pub mod query;
pub mod script_map_edges;
pub mod static_data;
pub mod types;

pub use event_battles::{EventBattleGroup, event_battle_groups};
pub use indexes::{
    BuildIndexesExtras, ExportInput, build_indexes, cell_key, entity_key, flag_key, point_key,
};
pub use load::{LoadGameDataError, load_game_data};
pub use query::{
    boss_group_by_id, character_by_id, character_level_at, character_level_for_experience,
    characters_named, chest_by_flag, encounter_group_by_id, encounters_for_area,
    encounters_for_map, encounters_for_world_cell, event_by_id, exit_at, hidden_item_at,
    hidden_item_by_flag, item_by_id, items_named, magic_by_id, magic_named, map_by_id, maps_named,
    monster_by_id, monster_reward_by_id, monsters_by_book_id, npc_by_id, npc_door_openers_for_map,
    objects_at, point_by_id, restore_point_at, save_point_at, shop_by_id,
};
pub use script_map_edges::{script_map_edges_for_map, uncertain_script_map_edges_for_map};
pub use static_data::{
    STATIC_TABLES, StaticTable, StaticTables, parse_static_encounters, parse_static_items,
    parse_static_magic, parse_static_maps, parse_static_monsters, parse_static_shops,
    parse_static_treasures,
};
pub use types::{
    CellObjects, CellTuple, EncounterGroup, EncounterGroupOrigin, EncounterRow, EncounterScope,
    GameData, GameDataIndexes, GameDataSummary, GameItemDetails, GameMap, ItemRestores, ItemRevive,
    LocatedExit, LocatedPoint, MagicRow, MapChest, MapEvent, MapHiddenItem, MapNpc, MapPoint,
    MonsterDropRow, MonsterMoveRow, MonsterRow, PointKind, QueryList, QueryResult, ShopClerk,
    ShopDetails, ShopProductRow, ShopRow, StaticItemRow, StaticMapRow, TreasureRow,
    TrilingualNames, WorldCellEncounter, WorldEncounterGroup, WorldEncounters,
};
