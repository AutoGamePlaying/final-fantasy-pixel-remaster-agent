//! Build stable reference-key and reverse-cell indexes without importing runner plan types
//! (`docs/migration-plan.md` §3 M2c, `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/query/indexes.ts`.

use std::collections::HashSet;
use std::hash::Hash;

use indexmap::IndexMap;

use crate::export::characters::{CharacterExport, GameCharacter};
use crate::export::types::{
    GameItem, GameMapFile, ItemKind, ItemRestores, ItemRevive, Marker, MonsterReward,
    WorldEncounters,
};
use crate::script::npc_doors::NpcDoorOpener;
use crate::script::triggers::{trigger_basis_of_point, trigger_mode_of_point};

use super::static_data::StaticTables;
use super::types::{
    CellObjects, CellTuple, EncounterRow, GameData, GameDataIndexes, GameDataSummary,
    GameItemDetails, GameMap, LocatedExit, LocatedPoint, MagicRow, MapChest, MapEvent,
    MapHiddenItem, MapNpc, MapPoint, MonsterRow, PointKind, ShopClerk, ShopDetails, StaticItemRow,
    StaticMapRow,
};

/// Offline export files fed into [`build_indexes`].
#[derive(Debug, Clone, Default)]
pub struct ExportInput {
    pub maps: Vec<GameMapFile>,
    pub items: Vec<GameItem>,
    pub characters: Option<CharacterExport>,
    pub summary: GameDataSummary,
}

/// Optional master-table and script-derived enrichments fed into [`build_indexes`].
#[derive(Debug, Clone, Default)]
pub struct BuildIndexesExtras {
    pub monster_rewards: IndexMap<i64, MonsterReward>,
    pub monster_parties: IndexMap<i64, Vec<i64>>,
    pub world_encounters: WorldEncounters,
    pub npc_door_openers: Vec<NpcDoorOpener>,
}

/// Stable JSON tuple key for `(map_id, file, entity_id)`, matching `JSON.stringify([mapId, file, entityId])`.
pub fn entity_key(map_id: i64, file: &str, entity_id: i64) -> String {
    let encoded_file = serde_json::to_string(file).unwrap_or_else(|_| "\"\"".to_owned());
    format!("[{map_id},{encoded_file},{entity_id}]")
}

/// Stable key for `(map_id, flag_id)`.
pub fn flag_key(map_id: i64, flag_id: i64) -> String {
    format!("{map_id}:{flag_id}")
}

/// Stable key for `(map_id, [x, y])`.
pub fn cell_key(map_id: i64, cell: CellTuple) -> String {
    format!("{map_id}:{},{}", cell[0], cell[1])
}

/// Stable key for `(map_id, point_id)`.
pub fn point_key(map_id: i64, point_id: i64) -> String {
    format!("{map_id}:{point_id}")
}

/// A save/restore marker plus the trigger answer its same-cell event gives. The marker's own
/// `object_type` is not enough for `trigger_mode_of`; the event row supplies `script_id`/`collision`.
fn located_point(map: &GameMap, point: &Marker, kind: PointKind) -> LocatedPoint {
    LocatedPoint {
        map_id: map.file.id,
        kind,
        trigger_mode: trigger_mode_of_point(point, &map.file.events),
        trigger_basis: trigger_basis_of_point(point, &map.file.events),
        marker: point.clone(),
    }
}

fn add<K: Eq + Hash, V>(index: &mut IndexMap<K, Vec<V>>, key: K, value: V) {
    index.entry(key).or_default().push(value);
}

struct MapIndexes {
    maps: IndexMap<i64, Vec<GameMap>>,
    events: IndexMap<String, Vec<MapEvent>>,
    npcs: IndexMap<String, Vec<MapNpc>>,
    chests: IndexMap<String, Vec<MapChest>>,
    hidden_items_by_flag: IndexMap<String, Vec<MapHiddenItem>>,
    hidden_items_by_cell: IndexMap<String, Vec<MapHiddenItem>>,
    exits: IndexMap<String, Vec<LocatedExit>>,
    points: IndexMap<String, Vec<MapPoint>>,
    save_points: IndexMap<String, Vec<LocatedPoint>>,
    restore_points: IndexMap<String, Vec<LocatedPoint>>,
}

fn map_indexes(maps: &[GameMap]) -> MapIndexes {
    let mut indexes = MapIndexes {
        maps: IndexMap::new(),
        events: IndexMap::new(),
        npcs: IndexMap::new(),
        chests: IndexMap::new(),
        hidden_items_by_flag: IndexMap::new(),
        hidden_items_by_cell: IndexMap::new(),
        exits: IndexMap::new(),
        points: IndexMap::new(),
        save_points: IndexMap::new(),
        restore_points: IndexMap::new(),
    };
    for map in maps {
        let map_id = map.file.id;
        add(&mut indexes.maps, map_id, map.clone());
        for event in &map.file.events {
            if let Some(entity_id) = event.entity_id {
                add(
                    &mut indexes.events,
                    entity_key(map_id, &event.file, entity_id),
                    MapEvent {
                        map_id,
                        event: event.clone(),
                    },
                );
            }
        }
        for npc in &map.file.npcs {
            if let Some(entity_id) = npc.entity_id {
                add(
                    &mut indexes.npcs,
                    entity_key(map_id, &npc.file, entity_id),
                    MapNpc {
                        map_id,
                        npc: npc.clone(),
                    },
                );
            }
        }
        for chest in &map.file.chests {
            if !chest.hidden
                && let Some(flag_id) = chest.flag_id
            {
                add(
                    &mut indexes.chests,
                    flag_key(map_id, flag_id),
                    MapChest {
                        map_id,
                        chest: chest.clone(),
                    },
                );
            }
        }
        for item in &map.file.hidden_items {
            let entry = MapHiddenItem {
                map_id,
                item: item.clone(),
            };
            if let Some(flag_id) = item.flag_id {
                add(
                    &mut indexes.hidden_items_by_flag,
                    flag_key(map_id, flag_id),
                    entry.clone(),
                );
            }
            add(
                &mut indexes.hidden_items_by_cell,
                cell_key(map_id, item.cell),
                entry,
            );
        }
        for exit in &map.file.exits {
            add(
                &mut indexes.exits,
                cell_key(map_id, exit.cell),
                LocatedExit {
                    map_id,
                    exit: exit.clone(),
                },
            );
        }
        for point in map.file.points.as_deref().unwrap_or(&[]) {
            add(
                &mut indexes.points,
                point_key(map_id, point.id),
                MapPoint {
                    map_id,
                    point: point.clone(),
                },
            );
        }
        for point in &map.file.save_points {
            let located = located_point(map, point, PointKind::Save);
            add(
                &mut indexes.save_points,
                cell_key(map_id, point.cell),
                located,
            );
        }
        for point in &map.file.restore_points {
            let located = located_point(map, point, PointKind::Restore);
            add(
                &mut indexes.restore_points,
                cell_key(map_id, point.cell),
                located,
            );
        }
    }
    indexes
}

fn object_cell(
    objects: &mut IndexMap<String, CellObjects>,
    map_id: i64,
    cell: CellTuple,
) -> &mut CellObjects {
    let key = cell_key(map_id, cell);
    objects.entry(key).or_insert_with(|| CellObjects {
        map_id,
        cell,
        events: Vec::new(),
        npcs: Vec::new(),
        chests: Vec::new(),
        hidden_items: Vec::new(),
        exits: Vec::new(),
        save_points: Vec::new(),
        restore_points: Vec::new(),
    })
}

fn build_object_index(maps: &[GameMap]) -> IndexMap<String, CellObjects> {
    let mut objects = IndexMap::new();
    for map in maps {
        let map_id = map.file.id;
        for event in &map.file.events {
            if let Some(cell) = event.cell {
                object_cell(&mut objects, map_id, cell)
                    .events
                    .push(MapEvent {
                        map_id,
                        event: event.clone(),
                    });
            }
        }
        for npc in &map.file.npcs {
            object_cell(&mut objects, map_id, npc.cell)
                .npcs
                .push(MapNpc {
                    map_id,
                    npc: npc.clone(),
                });
        }
        for chest in &map.file.chests {
            // Hidden chests are exported both as chests and as hidden items; keep the reverse-cell
            // list free of duplicates by listing them only as hidden items, like chestByFlag does.
            if !chest.hidden {
                object_cell(&mut objects, map_id, chest.cell)
                    .chests
                    .push(MapChest {
                        map_id,
                        chest: chest.clone(),
                    });
            }
        }
        for item in &map.file.hidden_items {
            object_cell(&mut objects, map_id, item.cell)
                .hidden_items
                .push(MapHiddenItem {
                    map_id,
                    item: item.clone(),
                });
        }
        for exit in &map.file.exits {
            object_cell(&mut objects, map_id, exit.cell)
                .exits
                .push(LocatedExit {
                    map_id,
                    exit: exit.clone(),
                });
        }
        for point in &map.file.save_points {
            object_cell(&mut objects, map_id, point.cell)
                .save_points
                .push(located_point(map, point, PointKind::Save));
        }
        for point in &map.file.restore_points {
            object_cell(&mut objects, map_id, point.cell)
                .restore_points
                .push(located_point(map, point, PointKind::Restore));
        }
    }
    objects
}

fn clerks_by_shop(npcs: &[MapNpc]) -> IndexMap<i64, Vec<ShopClerk>> {
    let mut result = IndexMap::new();
    for npc in npcs {
        let Some(shop_id) = npc.npc.shop_id else {
            continue;
        };
        add(
            &mut result,
            shop_id,
            ShopClerk {
                map_id: npc.map_id,
                cell: npc.npc.cell,
                file: npc.npc.file.clone(),
                entity_id: npc.npc.entity_id,
                name: npc.npc.name.clone(),
                accept_action_direction: npc.npc.accept_action_direction,
            },
        );
    }
    result
}

fn merge_restores(
    exported: Option<&ItemRestores>,
    static_restores: Option<&ItemRestores>,
) -> Option<ItemRestores> {
    match (exported, static_restores) {
        (None, None) => None,
        (None, Some(over)) => Some(over.clone()),
        (Some(base), None) => Some(base.clone()),
        (Some(base), Some(over)) => Some(ItemRestores {
            hp: over.hp.or(base.hp),
            mp: over.mp.or(base.mp),
            hp_percent: over.hp_percent.or(base.hp_percent),
            mp_percent: over.mp_percent.or(base.mp_percent),
            full_hp: over.full_hp.or(base.full_hp),
            full_mp: over.full_mp.or(base.full_mp),
        }),
    }
}

fn merge_cures(static_cures: Option<&[String]>, exported_cures: Option<&[String]>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for cure in static_cures
        .unwrap_or(&[])
        .iter()
        .chain(exported_cures.unwrap_or(&[]).iter())
    {
        if seen.insert(cure.as_str()) {
            out.push(cure.clone());
        }
    }
    out
}

fn merge_revive(
    exported: Option<&ItemRevive>,
    static_revive: Option<&ItemRevive>,
) -> Option<ItemRevive> {
    static_revive.or(exported).cloned()
}

/// Content `type_value` is the Ability id; use it to fill the bridge table's empty magic names.
fn exported_magic_names(items: &[GameItem]) -> IndexMap<i64, String> {
    let mut candidates: IndexMap<i64, IndexMap<&str, usize>> = IndexMap::new();
    for item in items {
        if item.kind != ItemKind::Magic {
            continue;
        }
        let Some(type_value) = item.type_value else {
            continue;
        };
        let Some(name) = item
            .names
            .zhc
            .as_deref()
            .or(item.names.en.as_deref())
            .or(item.names.ja.as_deref())
        else {
            continue;
        };
        let names = candidates.entry(type_value).or_default();
        *names.entry(name).or_insert(0) += 1;
    }
    let mut unique = IndexMap::new();
    for (id, names) in candidates {
        if names.len() == 1
            && let Some((&only_name, _)) = names.first()
        {
            unique.insert(id, only_name.to_owned());
        }
    }
    unique
}

/// Builds the complete indexed [`GameData`] repository from exported files, bridge static tables,
/// and master-table / script enrichments.
pub fn build_indexes(
    game: &str,
    exported: ExportInput,
    static_tables: StaticTables,
    extras: BuildIndexesExtras,
) -> GameData {
    let mut static_maps_by_id: IndexMap<i64, Vec<&StaticMapRow>> = IndexMap::new();
    for map in &static_tables.maps {
        add(&mut static_maps_by_id, map.id, map);
    }

    let maps: Vec<GameMap> = exported
        .maps
        .into_iter()
        .map(|mut map| {
            let static_map = static_maps_by_id
                .get(&map.id)
                .filter(|rows| rows.len() == 1)
                .and_then(|rows| rows.first().copied());
            map.area_id = map
                .area_id
                .or_else(|| static_map.and_then(|row| row.area_id));
            GameMap {
                file: map,
                area_name: static_map.and_then(|row| row.area_name.clone()),
                area_type: static_map.and_then(|row| row.area_type.clone()),
            }
        })
        .collect();

    let map_data = map_indexes(&maps);
    let npcs: Vec<MapNpc> = maps
        .iter()
        .flat_map(|map| {
            let map_id = map.file.id;
            map.file.npcs.iter().map(move |npc| MapNpc {
                map_id,
                npc: npc.clone(),
            })
        })
        .collect();

    let clerks = clerks_by_shop(&npcs);
    let shops: Vec<ShopDetails> = static_tables
        .shops
        .into_iter()
        .map(|shop| {
            let shop_clerks = clerks.get(&shop.id).cloned().unwrap_or_default();
            ShopDetails {
                shop_id: shop.id,
                area_name: shop.area_name,
                kind: shop.kind,
                products: shop.products,
                clerks: shop_clerks,
            }
        })
        .collect();
    let mut shop_index: IndexMap<i64, Vec<ShopDetails>> = IndexMap::new();
    for shop in &shops {
        add(&mut shop_index, shop.shop_id, shop.clone());
    }

    let mut monster_index: IndexMap<i64, Vec<MonsterRow>> = IndexMap::new();
    let mut book_index: IndexMap<i64, Vec<MonsterRow>> = IndexMap::new();
    for monster in &static_tables.monsters {
        add(&mut monster_index, monster.id, monster.clone());
        if let Some(book_id) = monster.book_id {
            add(&mut book_index, book_id, monster.clone());
        }
    }

    let mut encounter_index: IndexMap<i64, Vec<EncounterRow>> = IndexMap::new();
    for encounter in &static_tables.encounters {
        add(&mut encounter_index, encounter.group_id, encounter.clone());
    }

    let mut static_items_by_id: IndexMap<i64, Vec<&StaticItemRow>> = IndexMap::new();
    for item in &static_tables.items {
        add(&mut static_items_by_id, item.id, item);
    }

    let magic_names = exported_magic_names(&exported.items);
    let magic: Vec<MagicRow> = static_tables
        .magic
        .into_iter()
        .map(|mut row| {
            if row.name.is_none() {
                row.name = magic_names.get(&row.id).cloned();
            }
            row
        })
        .collect();

    let items: Vec<GameItemDetails> = exported
        .items
        .into_iter()
        .map(|item| {
            let static_item = static_items_by_id
                .get(&item.id)
                .filter(|rows| rows.len() == 1)
                .and_then(|rows| rows.first().copied());
            let exported_restores = item.restores.flatten();
            let exported_revive = item.revive.flatten();
            let cures = merge_cures(
                static_item.map(|s| s.cures.as_slice()),
                item.cures.as_deref(),
            );
            let restores = merge_restores(
                exported_restores.as_ref(),
                static_item.and_then(|s| s.restores.as_ref()),
            );
            let revive = merge_revive(
                exported_revive.as_ref(),
                static_item.and_then(|s| s.revive.as_ref()),
            );
            GameItemDetails {
                id: item.id,
                kind: item.kind,
                type_id: item.type_id,
                type_value: item.type_value,
                name_key: item.name_key,
                names: item.names,
                restores,
                revive,
                cures,
                price: static_item.and_then(|s| s.price),
            }
        })
        .collect();

    let mut item_index: IndexMap<i64, Vec<GameItemDetails>> = IndexMap::new();
    for item in &items {
        add(&mut item_index, item.id, item.clone());
    }

    let character_export = exported.characters.unwrap_or_default();
    let mut character_index: IndexMap<i64, Vec<GameCharacter>> = IndexMap::new();
    for character in &character_export.characters {
        add(&mut character_index, character.id, character.clone());
    }

    let objects = build_object_index(&maps);
    let indexes = GameDataIndexes {
        maps: map_data.maps,
        events: map_data.events,
        npcs: map_data.npcs,
        chests: map_data.chests,
        hidden_items_by_flag: map_data.hidden_items_by_flag,
        hidden_items_by_cell: map_data.hidden_items_by_cell,
        exits: map_data.exits,
        points: map_data.points,
        save_points: map_data.save_points,
        restore_points: map_data.restore_points,
        objects,
        shops: shop_index,
        monsters: monster_index,
        monsters_by_book_id: book_index,
        encounter_groups: encounter_index,
        items: item_index,
        characters: character_index,
        monster_rewards: extras.monster_rewards,
        monster_parties: extras.monster_parties,
    };

    let events = maps
        .iter()
        .flat_map(|map| {
            let map_id = map.file.id;
            map.file.events.iter().map(move |event| MapEvent {
                map_id,
                event: event.clone(),
            })
        })
        .collect();
    let chests = maps
        .iter()
        .flat_map(|map| {
            let map_id = map.file.id;
            map.file.chests.iter().map(move |chest| MapChest {
                map_id,
                chest: chest.clone(),
            })
        })
        .collect();
    let hidden_items = maps
        .iter()
        .flat_map(|map| {
            let map_id = map.file.id;
            map.file.hidden_items.iter().map(move |item| MapHiddenItem {
                map_id,
                item: item.clone(),
            })
        })
        .collect();
    let exits = maps
        .iter()
        .flat_map(|map| {
            let map_id = map.file.id;
            map.file.exits.iter().map(move |exit| LocatedExit {
                map_id,
                exit: exit.clone(),
            })
        })
        .collect();
    let points = maps
        .iter()
        .flat_map(|map| {
            let map_id = map.file.id;
            map.file
                .points
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .map(move |point| MapPoint {
                    map_id,
                    point: point.clone(),
                })
        })
        .collect();
    let save_points = maps
        .iter()
        .flat_map(|map| {
            map.file
                .save_points
                .iter()
                .map(move |point| located_point(map, point, PointKind::Save))
        })
        .collect();
    let restore_points = maps
        .iter()
        .flat_map(|map| {
            map.file
                .restore_points
                .iter()
                .map(move |point| located_point(map, point, PointKind::Restore))
        })
        .collect();

    GameData {
        game: game.to_owned(),
        summary: exported.summary,
        maps,
        static_maps: static_tables.maps,
        events,
        npcs,
        chests,
        hidden_items,
        exits,
        points,
        save_points,
        restore_points,
        shops,
        monsters: static_tables.monsters,
        encounters: static_tables.encounters,
        world_encounters: extras.world_encounters,
        items,
        magic,
        treasures: static_tables.treasures,
        characters: character_export.characters,
        character_growth: character_export.growth,
        character_experience: character_export.experience,
        npc_door_openers: extras.npc_door_openers,
        indexes,
    }
}

#[cfg(test)]
mod tests {
    use crate::export::characters::{
        CharacterExport, CharacterLevelStats, CharacterStats, build_character_export,
        character_level_from_growth,
    };
    use crate::export::internal_types::MessageTables;
    use crate::export::messages::parse_message_table;
    use crate::export::types::{
        EventTrigger, GameHiddenItem, GameItem, GameMapChest, GameMapFile, ItemKind, ItemRestores,
        ItemRevive, Marker, Npc, TrilingualNames,
    };
    use crate::query::static_data::StaticTables;
    use crate::query::types::{
        GameDataSummary, MagicRow, ShopProductRow, ShopRow, StaticItemRow, StaticMapRow,
    };
    use crate::script::triggers::TriggerMode;

    use super::{
        BuildIndexesExtras, ExportInput, build_indexes, cell_key, entity_key, flag_key, point_key,
    };

    const STATUS: &str = concat!(
        "id,lv,exp,growth_curve_group_id,job_id,mes_id_name,hp,mp,strength,vitality,agility,intelligence,spirit,magic,luck\n",
        "7,1,0,23,3,CHAR_TEST,0,0,2,1,3,0,0,4,0",
    );
    const DEFAULT_NAMES: &str = "id,character_id,mes_id_name\n1,7,CHAR_DEFAULT\n";
    const JOB: &str = "id,mes_id_name,strength,vitality,agility,magic\n3,JOB_TEST,24,24,24,24";
    const INTERMEDIATE: &str =
        "id,character_id,job_id,growth_curve_group_id,exp_table_group_id\n23,7,3,5,1";
    const GROWTH: &str = concat!(
        "id,group_id,lv,insert_type_1,hp_value1,mp_value1,strength,vitality,agility,intelligence,spirit,magic,luck\n",
        "1,5,1,3,20,3,0,0,0,0,0,0,0\n",
        "2,5,2,3,25,5,1,0,0,0,0,0,0\n",
        "3,5,3,3,30,8,1,0,0,0,0,0,0",
    );
    const EXPERIENCE: &str = concat!(
        "id,type_id,group_id,lv,total_exp\n",
        "1,1,1,1,0\n",
        "2,1,1,2,10\n",
        "3,1,1,3,33",
    );

    fn character_export() -> CharacterExport {
        build_character_export(
            STATUS,
            DEFAULT_NAMES,
            JOB,
            INTERMEDIATE,
            GROWTH,
            EXPERIENCE,
            &MessageTables {
                ja: parse_message_table("CHAR_DEFAULT\tテスト子\nJOB_TEST\tテスト職\n"),
                en: parse_message_table("CHAR_DEFAULT\tTest Child\nJOB_TEST\tTest Job\n"),
                zhc: parse_message_table("CHAR_DEFAULT\t测试子\nJOB_TEST\t测试职\n"),
            },
        )
        .expect("character export builds")
    }

    fn minimal_map(id: i64) -> GameMapFile {
        GameMapFile {
            id,
            name: format!("Map_{id}"),
            title: None,
            package_name: format!("Map_{id}"),
            asset_name: format!("map_{id}"),
            title_key: None,
            area_id: None,
            save_available: None,
            required_steps_min: Some(None),
            required_steps_max: Some(None),
            subtract_steps: Some(None),
            width: Some(16),
            height: Some(16),
            chests: Vec::new(),
            exits: Vec::new(),
            events: Vec::new(),
            jumps: Vec::new(),
            npcs: Vec::new(),
            hidden_items: Vec::new(),
            hidden_item_skipped: 0,
            save_points: Vec::new(),
            restore_points: Vec::new(),
            move_areas: Vec::new(),
            collision: Vec::new(),
            damage: Vec::new(),
            hidden_passages: Vec::new(),
            to_layers: Vec::new(),
            unresolved: Vec::new(),
            solids: None,
            doors: None,
            world: None,
            world_exits: Vec::new(),
            points: None,
        }
    }

    #[test]
    fn key_formatters_match_ts_exact_strings() {
        assert_eq!(entity_key(1, "ev_town.json", 7), r#"[1,"ev_town.json",7]"#);
        assert_eq!(entity_key(1, "a\"b", 2), r#"[1,"a\"b",2]"#);
        assert_eq!(flag_key(1, 11), "1:11");
        assert_eq!(cell_key(1, [7, 8]), "1:7,8");
        assert_eq!(point_key(1, 3), "1:3");
    }

    /// Ported from `test/data/export/characters.test.ts` ("trilingual character names resolve one id
    /// and experience selects exact table levels") for the `buildIndexes` portion.
    #[test]
    fn build_indexes_indexes_characters_growth_and_experience_tables() {
        let data = build_indexes(
            "ff1",
            ExportInput {
                maps: Vec::new(),
                items: Vec::new(),
                characters: Some(character_export()),
                summary: GameDataSummary {
                    game: "ff1".to_owned(),
                    maps: 0,
                },
            },
            StaticTables::default(),
            BuildIndexesExtras::default(),
        );

        let indexed = data
            .indexes
            .characters
            .get(&7)
            .expect("character 7 indexed");
        assert_eq!(indexed.len(), 1);
        let character = &indexed[0];
        assert_eq!(character.id, 7);
        assert_eq!(character.names.ja.as_deref(), Some("テスト子"));
        assert_eq!(character.names.zhc.as_deref(), Some("测试子"));
        assert_eq!(character.names.en.as_deref(), Some("Test Child"));
        assert!(data.indexes.characters.get(&999).is_none());

        for name in ["テスト子", "测试子", "Test Child"] {
            let matched: Vec<i64> = data
                .characters
                .iter()
                .filter(|c| {
                    [
                        c.names.ja.as_deref(),
                        c.names.en.as_deref(),
                        c.names.zhc.as_deref(),
                    ]
                    .contains(&Some(name))
                })
                .map(|c| c.id)
                .collect();
            assert_eq!(matched, vec![7]);
        }

        let level_for_exp = |exp: i64| -> Option<i64> {
            data.character_experience
                .iter()
                .filter(|row| {
                    row.group_id == character.experience_table_group_id
                        && row.total_experience <= exp
                })
                .map(|row| row.level)
                .max()
        };
        assert_eq!(level_for_exp(9), Some(1));
        assert_eq!(level_for_exp(10), Some(2));
        assert_eq!(level_for_exp(50), Some(3));

        let growth_lv3 = data
            .character_growth
            .iter()
            .find(|row| row.group_id == character.growth_curve_group_id && row.level == 3)
            .expect("level 3 growth row");
        assert_eq!(
            character_level_from_growth(character, growth_lv3),
            CharacterLevelStats {
                level: 3,
                max_hp: 53,
                max_mp: 15,
                stats: CharacterStats {
                    strength: 27,
                    vitality: 25,
                    agility: 27,
                    intelligence: 0,
                    spirit: 0,
                    magic: 28,
                    luck: 0,
                },
            }
        );
    }

    #[test]
    fn build_indexes_merges_static_tables_hides_hidden_chests_and_fills_magic_names() {
        let mut map1 = minimal_map(1);
        map1.events.push(EventTrigger {
            file: "ev_spring.json".to_owned(),
            name: "回复泉".to_owned(),
            cell: Some([4, 5]),
            rect: None,
            script_id: Some(2002),
            object_type: Some(2),
            entity_id: Some(1),
            solid: Some(None),
            encounter_group_id: None,
            monster_ids: None,
            layer: None,
            condition: Some(Vec::new()),
            inline: false,
            allowed_transport: None,
            requires_vehicle: None,
            accept_action_direction: None,
        });
        map1.restore_points.push(Marker {
            cell: [4, 5],
            name: "回复泉".to_owned(),
            object_type: Some(2),
            accept_action_direction: None,
        });
        map1.chests.push(GameMapChest {
            cell: [2, 2],
            name: "显式宝箱".to_owned(),
            content_id: 10,
            content_num: Some(1),
            flag_id: Some(11),
            hidden: false,
            accept_action_direction: None,
        });
        map1.chests.push(GameMapChest {
            cell: [3, 3],
            name: "隐藏宝箱".to_owned(),
            content_id: 14,
            content_num: Some(1),
            flag_id: Some(12),
            hidden: true,
            accept_action_direction: None,
        });
        map1.hidden_items.push(GameHiddenItem {
            cell: [3, 3],
            content_id: 14,
            content_num: Some(1),
            flag_id: Some(12),
            script: None,
            accept_action_direction: None,
        });
        map1.npcs.push(Npc {
            cell: [5, 5],
            spawn_cell: None,
            name: "店员".to_owned(),
            object_type: 17,
            file: "entity_default.json".to_owned(),
            entity_id: Some(20),
            message_key: None,
            script_id: None,
            shop_id: Some(100),
            accept_action_direction: Some(Some(4)),
        });

        let mut map2 = minimal_map(2);
        map2.area_id = Some(99);

        let exported_items = vec![
            GameItem {
                id: 10,
                kind: ItemKind::Item,
                type_id: Some(1),
                type_value: Some(1),
                name_key: None,
                names: TrilingualNames {
                    ja: None,
                    en: Some("Potion".to_owned()),
                    zhc: Some("药水".to_owned()),
                },
                restores: Some(Some(ItemRestores {
                    hp: Some(50),
                    mp: Some(10),
                    hp_percent: None,
                    mp_percent: None,
                    full_hp: None,
                    full_mp: None,
                })),
                revive: Some(Some(ItemRevive {
                    hp: Some(10),
                    hp_percent: None,
                    full_hp: None,
                })),
                cures: Some(vec!["毒".to_owned(), "失明".to_owned()]),
            },
            GameItem {
                id: 30,
                kind: ItemKind::Magic,
                type_id: Some(4),
                type_value: Some(900),
                name_key: None,
                names: TrilingualNames {
                    ja: Some("テスト魔法".to_owned()),
                    en: Some("Test Magic".to_owned()),
                    zhc: Some("测试魔法".to_owned()),
                },
                restores: Some(None),
                revive: Some(None),
                cures: Some(Vec::new()),
            },
            GameItem {
                id: 31,
                kind: ItemKind::Magic,
                type_id: Some(4),
                type_value: Some(901),
                name_key: None,
                names: TrilingualNames {
                    ja: None,
                    en: Some("Alpha".to_owned()),
                    zhc: None,
                },
                restores: Some(None),
                revive: Some(None),
                cures: Some(Vec::new()),
            },
            GameItem {
                id: 32,
                kind: ItemKind::Magic,
                type_id: Some(4),
                type_value: Some(901),
                name_key: None,
                names: TrilingualNames {
                    ja: None,
                    en: Some("Beta".to_owned()),
                    zhc: None,
                },
                restores: Some(None),
                revive: Some(None),
                cures: Some(Vec::new()),
            },
        ];

        let static_tables = StaticTables {
            maps: vec![
                StaticMapRow {
                    id: 1,
                    name: Some("Map_1".to_owned()),
                    area_id: Some(10),
                    area_name: Some("测试镇".to_owned()),
                    area_type: Some("1".to_owned()),
                },
                // Duplicate static rows for map 2 must NOT fill area_name/area_type.
                StaticMapRow {
                    id: 2,
                    name: Some("Map_2a".to_owned()),
                    area_id: Some(20),
                    area_name: Some("甲".to_owned()),
                    area_type: Some("2".to_owned()),
                },
                StaticMapRow {
                    id: 2,
                    name: Some("Map_2b".to_owned()),
                    area_id: Some(21),
                    area_name: Some("乙".to_owned()),
                    area_type: Some("2".to_owned()),
                },
            ],
            items: vec![StaticItemRow {
                id: 10,
                name: Some("药水".to_owned()),
                kind: Some("Item".to_owned()),
                price: Some(30),
                cures: vec!["麻痹".to_owned(), "毒".to_owned()],
                restores: Some(ItemRestores {
                    hp: Some(100),
                    mp: None,
                    hp_percent: None,
                    mp_percent: None,
                    full_hp: None,
                    full_mp: None,
                }),
                revive: Some(ItemRevive {
                    hp: None,
                    hp_percent: Some(25.0),
                    full_hp: None,
                }),
            }],
            magic: vec![
                MagicRow {
                    id: 900,
                    name: None,
                    school: Some("白".to_owned()),
                    mp: Some(4),
                    cures: Vec::new(),
                },
                MagicRow {
                    id: 901,
                    name: None,
                    school: Some("黑".to_owned()),
                    mp: Some(5),
                    cures: Vec::new(),
                },
            ],
            shops: vec![ShopRow {
                id: 100,
                map_id: Some(2),
                area_name: Some("错误地点".to_owned()),
                kind: Some("Item".to_owned()),
                products: vec![ShopProductRow {
                    item_id: Some(10),
                    name: Some("药水".to_owned()),
                    price: Some(30),
                }],
            }],
            ..Default::default()
        };

        let data = build_indexes(
            "ff1",
            ExportInput {
                maps: vec![map1, map2],
                items: exported_items,
                characters: None,
                summary: GameDataSummary {
                    game: "ff1".to_owned(),
                    maps: 2,
                },
            },
            static_tables,
            BuildIndexesExtras::default(),
        );

        assert_eq!(data.maps[0].area_id, Some(10));
        assert_eq!(data.maps[0].area_name.as_deref(), Some("测试镇"));
        assert_eq!(data.maps[1].area_id, Some(99));
        assert_eq!(data.maps[1].area_name, None);

        // Hidden chest stays in `data.chests`, but is omitted from `indexes.chests` and `objects`.
        assert_eq!(data.chests.len(), 2);
        assert!(data.indexes.chests.contains_key("1:11"));
        assert!(!data.indexes.chests.contains_key("1:12"));
        assert!(data.indexes.objects["1:3,3"].chests.is_empty());
        assert_eq!(data.indexes.objects["1:3,3"].hidden_items.len(), 1);

        // Restore point gets TriggerMode::Step from same-cell object_type 2 event.
        assert_eq!(data.restore_points.len(), 1);
        assert_eq!(data.restore_points[0].trigger_mode, TriggerMode::Step);

        // Shop clerk inherits accept_action_direction.
        assert_eq!(data.shops[0].clerks.len(), 1);
        assert_eq!(
            data.shops[0].clerks[0].accept_action_direction,
            Some(Some(4))
        );

        // Magic names: unique id 900 is filled, ambiguous id 901 stays null.
        assert_eq!(data.magic[0].name.as_deref(), Some("测试魔法"));
        assert_eq!(data.magic[1].name, None);

        // Item merge: static cures come first, restores merges per field, revive prefers static.
        let potion = &data.items[0];
        assert_eq!(potion.price, Some(30));
        assert_eq!(
            potion.cures,
            vec!["麻痹".to_owned(), "毒".to_owned(), "失明".to_owned()]
        );
        assert_eq!(
            potion.restores,
            Some(ItemRestores {
                hp: Some(100),
                mp: Some(10),
                hp_percent: None,
                mp_percent: None,
                full_hp: None,
                full_mp: None,
            })
        );
        assert_eq!(
            potion.revive,
            Some(ItemRevive {
                hp: None,
                hp_percent: Some(25.0),
                full_hp: None,
            })
        );
    }
}
