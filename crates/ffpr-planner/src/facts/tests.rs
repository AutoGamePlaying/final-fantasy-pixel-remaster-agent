//! Unit tests for `ffpr_planner::facts`, ported verbatim from
//! `test/planner/facts/{select,text,build}.test.ts` using the same synthetic data and shared
//! fixtures in `test/fixtures/`.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::PathBuf;

use ffpr_data::shared::Env;
use ffpr_data::{
    BoundObjectKind, CellRect, CellTuple, Condition, DoorOpenerDoor, DoorOpenerFlag, DoorOpenerNpc,
    EffectOccurrence, EncounterRow, EncounterScope, EntityConditions, EventEffect, EventFlagWrite,
    EventNode, EventTrigger, GameData, GameDataIndexes, GameDataSummary, GameHiddenItem,
    GameItemDetails, GameMap, GameMapChest, GameMapFile, ItemKind, MapDoorSwitch, MapExit,
    MapExitKind, MapSolidReference, MapSwitchReference, Marker, MonsterMoveRow, MonsterRow, Npc,
    NpcDoorOpener, PathCondition, ScriptEffect, ScriptEffectPayload, ShopClerk, ShopDetails,
    ShopProductRow, StateKind, TriggerMode, TrilingualNames, ValueOperand, WorldEncounterArea,
    WorldEncounterFoot, WorldEncounterGrid, WorldEncounterGroup, WorldEncounterMap,
    WorldEncounters, WorldExit, always, load_flag_graph, load_game_data, parse_message_table,
};
use ffpr_runner::plan::{
    BossReference, EventReference, HiddenItemReference, NpcReference, PlanEquipMode, PlanPrep,
    PlanPurchase, PlanStation, PlanStationAction, RestorePointReference, SavePointReference,
    SegmentPlan, ShopReference, StationTarget, validate_segment_plan,
};
use ffpr_skills::progress::{GameProfile, MissableRule, OneTimePlace};
use indexmap::IndexMap;
use regex::Regex;

use crate::chapters::ChapterRange;
use crate::guide::{Guide, GuideAliasTable, SteamSection};

use super::build::{BuildChapterFactsInput, build_chapter_facts, choice_event_facts};
use super::select::{SelectChapterMapsInput, chapter_flag_range, select_chapter_maps};
use super::text::{chapter_facts_text, chapter_facts_text_with_limit};
use super::types::{
    BlueMagicSource, ChapterFacts, ChapterFlagRange, ChoiceEventFact, ChoiceQuestionFact,
    ChoiceTrigger, DoorNpcOpenerFact, DoorSwitchFact, DoorTargetFact, EventOrNpcReference,
    MonsterBlueMagicFact, SavePointFact, ShopClerkFact, ShopProductFact, WorldEncounterSiteFact,
};

struct SyntheticFixture {
    data: GameData,
    guide: Guide,
    aliases: GuideAliasTable,
    nodes: Vec<EventNode>,
    messages: IndexMap<String, String>,
    range: ChapterRange,
}

fn title_names(zhc: Option<&str>, en: Option<&str>) -> TrilingualNames {
    TrilingualNames {
        zhc: zhc.map(str::to_owned),
        en: en.map(str::to_owned),
        ja: None,
    }
}

struct MapInit<'a> {
    id: i64,
    name: &'a str,
    area_id: i64,
    area_name: &'a str,
    title: Option<TrilingualNames>,
    area_type: &'a str,
    chests: Vec<GameMapChest>,
    hidden_items: Vec<GameHiddenItem>,
    npcs: Vec<Npc>,
    events: Vec<EventTrigger>,
    exits: Vec<MapExit>,
    save_points: Vec<Marker>,
    restore_points: Vec<Marker>,
    world_exits: Vec<WorldExit>,
}

impl<'a> MapInit<'a> {
    fn new(id: i64, name: &'a str, area_id: i64, area_name: &'a str) -> Self {
        Self {
            id,
            name,
            area_id,
            area_name,
            title: None,
            area_type: "1",
            chests: Vec::new(),
            hidden_items: Vec::new(),
            npcs: Vec::new(),
            events: Vec::new(),
            exits: Vec::new(),
            save_points: Vec::new(),
            restore_points: Vec::new(),
            world_exits: Vec::new(),
        }
    }

    fn build(self) -> GameMap {
        GameMap {
            file: GameMapFile {
                id: self.id,
                name: self.name.to_owned(),
                title: self.title,
                package_name: "Test".to_owned(),
                asset_name: "Test".to_owned(),
                title_key: None,
                area_id: Some(self.area_id),
                save_available: Some(true),
                required_steps_min: None,
                required_steps_max: None,
                subtract_steps: None,
                width: Some(20),
                height: Some(20),
                chests: self.chests,
                exits: self.exits,
                events: self.events,
                jumps: Vec::new(),
                npcs: self.npcs,
                hidden_items: self.hidden_items,
                hidden_item_skipped: 0,
                save_points: self.save_points,
                restore_points: self.restore_points,
                move_areas: Vec::new(),
                collision: Vec::new(),
                damage: Vec::new(),
                hidden_passages: Vec::new(),
                to_layers: Vec::new(),
                unresolved: Vec::new(),
                solids: None,
                doors: None,
                world: None,
                world_exits: self.world_exits,
                points: None,
            },
            area_name: Some(self.area_name.to_owned()),
            area_type: Some(self.area_type.to_owned()),
        }
    }
}

fn make_exit(cell: CellTuple, to_map: i64) -> MapExit {
    MapExit {
        cell,
        name: "出口".to_owned(),
        to_map,
        to_point: None,
        kind: MapExitKind::Goto,
        layer: None,
        condition: None,
        allowed_transport: None,
        requires_vehicle: None,
        vehicle_after_exit: None,
        vehicle_source: None,
    }
}

fn make_chest(cell: CellTuple, content_id: i64, flag_id: i64, hidden: bool) -> GameMapChest {
    GameMapChest {
        cell,
        name: if hidden { "隐藏宝箱" } else { "宝箱" }.to_owned(),
        content_id,
        content_num: Some(1),
        flag_id: Some(flag_id),
        hidden,
        accept_action_direction: None,
    }
}

fn make_flag_write(index: i64) -> EventFlagWrite {
    EventFlagWrite {
        flag: "ScenarioFlag1".to_owned(),
        index,
        value: true,
        path: always(),
        after_battle: false,
        script_name: "test".to_owned(),
    }
}

fn make_script_effect(instruction_index: usize, payload: ScriptEffectPayload) -> ScriptEffect {
    ScriptEffect {
        instruction_index,
        entry_point: 0,
        segment: "main".to_owned(),
        path: always(),
        occurrence: EffectOccurrence::Unconditional,
        payload,
    }
}

fn make_event_effect(effect: ScriptEffect) -> EventEffect {
    EventEffect {
        script_name: "test".to_owned(),
        script_location: "Test/test.json".to_owned(),
        instruction_index: effect.instruction_index,
        path: always(),
        after_battle: false,
        effect,
    }
}

fn make_node(
    map_id: i64,
    entity_id: i64,
    name: &str,
    layer: Option<&str>,
    writes: Vec<EventFlagWrite>,
    effects: Vec<EventEffect>,
) -> EventNode {
    EventNode {
        id: format!("{map_id}:event:{entity_id}:1,1:0"),
        map_id,
        map_name: format!("Map_{map_id}"),
        object_kind: BoundObjectKind::Event,
        object_name: name.to_owned(),
        cell: Some([1, 1]),
        entity_id: Some(entity_id),
        script_id: entity_id,
        script_name: format!("sc_e_{entity_id:04}"),
        script_location: "Test/test.json".to_owned(),
        layer: Some(
            layer
                .map(str::to_owned)
                .unwrap_or_else(|| format!("ev_e_{entity_id:04}")),
        ),
        availability: always(),
        effects,
        writes,
        reads: Vec::new(),
    }
}

fn make_item(id: i64, zhc: &str, en: &str, price: i64) -> GameItemDetails {
    GameItemDetails {
        id,
        kind: ItemKind::Item,
        type_id: None,
        type_value: None,
        name_key: None,
        names: title_names(Some(zhc), Some(en)),
        restores: None,
        revive: None,
        cures: Vec::new(),
        price: Some(price),
    }
}

#[allow(clippy::too_many_arguments)]
fn make_monster(
    id: i64,
    name: &str,
    book_id: i64,
    level: i64,
    hp: i64,
    mp: i64,
    weak: Vec<String>,
    boss: bool,
    moves: Option<Vec<MonsterMoveRow>>,
) -> MonsterRow {
    MonsterRow {
        id,
        name: Some(name.to_owned()),
        book_id: Some(book_id),
        level: Some(level),
        hp: Some(hp),
        mp: Some(mp),
        weak,
        absorb: Vec::new(),
        nullify: Vec::new(),
        status_immune: Vec::new(),
        drops: Vec::new(),
        steal: Vec::new(),
        boss: Some(boss),
        script_id: Some(id.to_string()),
        moves,
    }
}

fn synthetic() -> SyntheticFixture {
    let mut world = MapInit::new(1, "Map_90000", 1, "世界地图");
    world.area_type = "0";
    world.npcs = vec![Npc {
        cell: [1, 1],
        spawn_cell: None,
        name: "陆行鸟".to_owned(),
        object_type: 1,
        file: "entity_default.json".to_owned(),
        entity_id: Some(1),
        message_key: None,
        script_id: None,
        shop_id: None,
        accept_action_direction: None,
    }];
    world.world_exits = vec![WorldExit { to: 1, point: 1 }];

    let mut town = MapInit::new(10, "Map_90010", 2, "测试镇");
    town.chests = vec![
        make_chest([2, 3], 1, 1, false),
        make_chest([8, 8], 4, 9, true),
    ];
    town.hidden_items = vec![
        GameHiddenItem {
            cell: [4, 5],
            content_id: 2,
            content_num: Some(1),
            flag_id: Some(2),
            script: None,
            accept_action_direction: None,
        },
        GameHiddenItem {
            cell: [6, 6],
            content_id: 4,
            content_num: Some(1),
            flag_id: None,
            script: None,
            accept_action_direction: None,
        },
    ];
    town.exits = vec![make_exit([9, 9], 1)];
    town.events = vec![EventTrigger {
        file: "entity_default.json".to_owned(),
        name: "测试离开".to_owned(),
        cell: Some([1, 1]),
        rect: Some(CellRect {
            x1: 1,
            y1: 1,
            x2: 1,
            y2: 1,
        }),
        script_id: Some(9),
        object_type: Some(2),
        entity_id: Some(9),
        solid: Some(None),
        encounter_group_id: None,
        monster_ids: None,
        layer: Some("entity_default".to_owned()),
        condition: EntityConditions::None,
        inline: false,
        allowed_transport: None,
        requires_vehicle: None,
        accept_action_direction: None,
    }];
    town.world_exits = vec![WorldExit { to: 1, point: 1 }];

    let mut inn = MapInit::new(11, "Map_90011", 2, "测试镇");
    inn.title = Some(title_names(Some("旅店"), Some("Inn")));
    inn.npcs = vec![Npc {
        cell: [7, 6],
        spawn_cell: None,
        name: "店主".to_owned(),
        object_type: 1,
        file: "entity_default.json".to_owned(),
        entity_id: Some(2),
        message_key: None,
        script_id: None,
        shop_id: Some(500),
        accept_action_direction: None,
    }];
    inn.exits = vec![make_exit([1, 1], 10)];
    inn.world_exits = vec![WorldExit { to: 1, point: 1 }];

    let mut empty_room = MapInit::new(12, "Map_90012", 2, "测试镇");
    empty_room.exits = vec![make_exit([1, 1], 10)];

    let mut cave = MapInit::new(13, "Map_90020", 3, "测试洞窟");
    cave.title = Some(title_names(Some("洞窟"), Some("Cave")));
    cave.chests = vec![make_chest([5, 5], 3, 3, false)];
    cave.save_points = vec![Marker {
        cell: [4, 4],
        name: "洞窟存档点".to_owned(),
        object_type: None,
        accept_action_direction: None,
    }];
    cave.restore_points = vec![Marker {
        cell: [6, 6],
        name: "回复泉".to_owned(),
        object_type: None,
        accept_action_direction: None,
    }];
    cave.exits = vec![make_exit([9, 9], 14)];
    cave.world_exits = vec![WorldExit { to: 1, point: 1 }];

    let mut sanctum = MapInit::new(14, "Map_90030", 4, "测试神殿");
    sanctum.save_points = vec![Marker {
        cell: [3, 4],
        name: "存档点".to_owned(),
        object_type: None,
        accept_action_direction: None,
    }];
    sanctum.exits = vec![make_exit([1, 1], 13)];
    sanctum.world_exits = vec![WorldExit { to: 1, point: 1 }];

    let mut next_land = MapInit::new(15, "Map_90040", 5, "下一地");
    next_land.chests = vec![make_chest([2, 2], 4, 4, false)];

    let maps = vec![
        world.build(),
        town.build(),
        inn.build(),
        empty_room.build(),
        cave.build(),
        sanctum.build(),
        next_land.build(),
    ];

    let shops = vec![ShopDetails {
        shop_id: 500,
        area_name: Some("别处".to_owned()),
        kind: Some("Inn".to_owned()),
        products: vec![
            ShopProductRow {
                item_id: Some(1),
                name: Some("恢复药".to_owned()),
                price: Some(30),
            },
            ShopProductRow {
                item_id: None,
                name: Some("住宿".to_owned()),
                price: Some(20),
            },
        ],
        clerks: vec![ShopClerk {
            map_id: 11,
            cell: [7, 6],
            file: "entity_default.json".to_owned(),
            entity_id: Some(2),
            name: "店主".to_owned(),
            accept_action_direction: None,
        }],
    }];

    let items = vec![
        make_item(1, "恢复药", "Potion", 30),
        make_item(2, "帐篷", "Tent", 100),
        make_item(3, "皮帽", "Leather Cap", 50),
        make_item(4, "以太", "Ether", 120),
    ];

    let monsters = vec![
        make_monster(100, "测试蝙蝠", 3, 1, 10, 0, vec![], false, None),
        make_monster(
            101,
            "测试发光体",
            4,
            2,
            20,
            5,
            vec![],
            false,
            Some(vec![MonsterMoveRow {
                ability_id: Some(900),
                name: Some("测试闪光".to_owned()),
                blue_magic: Some(true),
                conditions: Vec::new(),
                rate: None,
            }]),
        ),
        make_monster(
            102,
            "测试首领",
            9,
            5,
            100,
            0,
            vec!["雷".to_owned()],
            true,
            None,
        ),
        make_monster(103, "测试海怪", 12, 20, 500, 0, vec![], false, None),
    ];

    let encounters = vec![
        EncounterRow {
            scope: Some(EncounterScope::Area),
            map_id: None,
            area_id: Some(3),
            group_id: 700,
            weight: Some(1),
            monster_ids: vec![103],
        },
        EncounterRow {
            scope: Some(EncounterScope::Map),
            map_id: Some(13),
            area_id: None,
            group_id: 701,
            weight: Some(1),
            monster_ids: vec![100, 101],
        },
        EncounterRow {
            scope: Some(EncounterScope::Map),
            map_id: Some(13),
            area_id: None,
            group_id: 900,
            weight: Some(1),
            monster_ids: vec![102],
        },
    ];

    let mut world_maps = IndexMap::new();
    world_maps.insert(
        1,
        WorldEncounterMap {
            map_id: 1,
            grid_id: 1,
            width: 2,
            height: 1,
            feet: vec![2, 2],
            non_encount_areas: Vec::new(),
        },
    );
    let mut world_grids = IndexMap::new();
    world_grids.insert(
        1,
        WorldEncounterGrid {
            id: 1,
            width: 2,
            height: 1,
            cells: vec![900, 900],
        },
    );
    let mut world_areas = IndexMap::new();
    world_areas.insert(
        900,
        WorldEncounterArea {
            id: 990,
            grid_number: 900,
            feet: vec![WorldEncounterFoot {
                foot: 2,
                monster_set_id: 800,
                groups: vec![WorldEncounterGroup {
                    party_id: 800,
                    weight: 1,
                    monster_ids: vec![100],
                }],
            }],
        },
    );
    let world_encounters = WorldEncounters {
        maps: world_maps,
        grids: world_grids,
        areas: world_areas,
    };

    let mut indexes = GameDataIndexes::default();
    for map in &maps {
        indexes.maps.insert(map.id, vec![map.clone()]);
    }
    for row in &monsters {
        indexes.monsters.insert(row.id, vec![row.clone()]);
        if let Some(book_id) = row.book_id {
            indexes
                .monsters_by_book_id
                .entry(book_id)
                .or_default()
                .push(row.clone());
        }
    }
    for row in &encounters {
        indexes
            .encounter_groups
            .entry(row.group_id)
            .or_default()
            .push(row.clone());
    }
    indexes.monster_parties.insert(700, vec![103]);
    indexes.monster_parties.insert(701, vec![100, 101]);
    indexes.monster_parties.insert(900, vec![102]);

    let data = GameData {
        game: "ff5".to_owned(),
        summary: GameDataSummary {
            game: "ff5".to_owned(),
            maps: 7,
        },
        maps,
        static_maps: Vec::new(),
        events: Vec::new(),
        npcs: Vec::new(),
        chests: Vec::new(),
        hidden_items: Vec::new(),
        exits: Vec::new(),
        points: Vec::new(),
        save_points: Vec::new(),
        restore_points: Vec::new(),
        shops,
        monsters,
        encounters,
        world_encounters,
        items,
        magic: Vec::new(),
        treasures: Vec::new(),
        characters: Vec::new(),
        character_growth: Vec::new(),
        character_experience: Vec::new(),
        npc_door_openers: Vec::new(),
        indexes,
    };

    let sections = vec![
        SteamSection {
            title: "未使用".to_owned(),
            text: String::new(),
            shops: None,
            treasures: None,
        },
        SteamSection {
            title: "Test Start".to_owned(),
            text: "Overworld\nTest Town\nTest Cave\n\nBESTIARY: TEST CAVE\nID\nMONSTER\nHP\nMP\nGIL\nEXP\n003\nTest Bat\n10\n0\n5\n3\nBM: Test Spark".to_owned(),
            shops: None,
            treasures: None,
        },
        SteamSection {
            title: "Test Town".to_owned(),
            text: "Test Town\nRest at the Test Inn.".to_owned(),
            shops: None,
            treasures: None,
        },
        SteamSection {
            title: "Test Sanctum".to_owned(),
            text: "Test Sanctum\nA quiet room.".to_owned(),
            shops: None,
            treasures: None,
        },
        SteamSection {
            title: "Next Land".to_owned(),
            text: "Next Land\nThis is the next chapter.".to_owned(),
            shops: None,
            treasures: None,
        },
    ];

    let mut aliases = GuideAliasTable::new();
    aliases.insert("Test Start".to_owned(), vec!["测试镇".to_owned()]);
    aliases.insert("Test Town".to_owned(), vec!["测试镇".to_owned()]);
    aliases.insert("Test Cave".to_owned(), vec!["测试洞窟".to_owned()]);
    aliases.insert("Test Sanctum".to_owned(), vec!["测试神殿".to_owned()]);
    aliases.insert("Next Land".to_owned(), vec!["下一地".to_owned()]);

    let mut bestiary = BTreeMap::new();
    bestiary.insert(3, "Test Bat".to_owned());
    bestiary.insert(4, "Test Glow".to_owned());
    bestiary.insert(9, "Test Chieftain".to_owned());

    let mut sources = BTreeMap::new();
    sources.insert("walkthrough".to_owned(), "测试攻略".to_owned());

    let guide = Guide::new(
        sections,
        bestiary,
        Vec::new(),
        Vec::new(),
        sources,
        aliases.clone(),
    );

    let mut messages = IndexMap::new();
    messages.insert("TEST_LEAVE".to_owned(), "要离开测试镇吗？".to_owned());

    let mut leave_node = make_node(
        10,
        9,
        "测试离开",
        Some("entity_default"),
        Vec::new(),
        vec![
            make_event_effect(make_script_effect(
                1,
                ScriptEffectPayload::Message {
                    key: "TEST_LEAVE".to_owned(),
                    funfare: false,
                },
            )),
            make_event_effect(make_script_effect(
                1,
                ScriptEffectPayload::Choice {
                    mode: Some(0),
                    default_choice: Some(0),
                },
            )),
        ],
    );
    leave_node.object_kind = BoundObjectKind::Exit;

    let nodes = vec![
        leave_node,
        make_node(
            13,
            1,
            "进入洞窟",
            None,
            vec![make_flag_write(5)],
            Vec::new(),
        ),
        make_node(
            13,
            2,
            "洞窟的敌人",
            None,
            vec![make_flag_write(6)],
            vec![make_event_effect(make_script_effect(
                1,
                ScriptEffectPayload::Battle {
                    group: Some(900),
                    boss: true,
                    continuation: None,
                },
            ))],
        ),
        make_node(
            14,
            3,
            "打开水晶",
            None,
            vec![make_flag_write(12)],
            vec![make_event_effect(make_script_effect(
                1,
                ScriptEffectPayload::FlagWrite {
                    flag: ValueOperand::State {
                        state_kind: StateKind::Flag,
                        name: "ScenarioFlag1".to_owned(),
                        index: 12,
                    },
                    value: true,
                },
            ))],
        ),
        make_node(
            15,
            4,
            "下一章剧情",
            None,
            vec![make_flag_write(20)],
            Vec::new(),
        ),
    ];

    SyntheticFixture {
        data,
        guide,
        aliases,
        nodes,
        messages,
        range: ChapterRange {
            chapter: 1,
            from: 1,
            to: 3,
        },
    }
}

fn build_synthetic(
    fx: &SyntheticFixture,
    opened: Option<&HashSet<i64>>,
    profile: Option<&GameProfile>,
) -> ChapterFacts {
    build_chapter_facts(&BuildChapterFactsInput {
        game: "ff5",
        range: fx.range,
        data: &fx.data,
        guide: Some(&fx.guide),
        aliases: &fx.aliases,
        nodes: &fx.nodes,
        graph: None,
        profile,
        profile_message: None,
        flag_range: None,
        opened_treasure_flags: opened,
        messages: Some(&fx.messages),
    })
    .expect("synthetic chapter facts build")
}

fn synthetic_profile() -> GameProfile {
    GameProfile {
        key: "ff5".to_owned(),
        hidden_item_achievement: None,
        chest_completion_achievement: None,
        achievements: Vec::new(),
        one_time_places: vec![OneTimePlace {
            area: 3,
            until: "离开测试洞窟前".to_owned(),
            past: None,
        }],
        bestiary_missables: vec![MissableRule {
            numbers: vec![3],
            areas: vec![3],
            until: "离开测试洞窟前".to_owned(),
            past: None,
        }],
        area_goals: Vec::new(),
        elements: BTreeMap::new(),
    }
}

fn fixtures_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("test")
        .join("fixtures")
}

// --- select.test.ts ---

#[test]
fn select_uses_flag_graph_story_window_and_guide_area_names_with_facts_only() {
    let fx = synthetic();
    let selection = select_chapter_maps(&SelectChapterMapsInput {
        data: &fx.data,
        guide: Some(&fx.guide),
        aliases: &fx.aliases,
        nodes: &fx.nodes,
        chapter: 1,
        flag_range: None,
    })
    .expect("chapter 1 selects");
    assert_eq!(
        selection.flag_range,
        Some(ChapterFlagRange {
            start: 1,
            end_exclusive: 20,
        })
    );
    // The empty room 12 has nothing to do; 15 belongs to the next chapter's flag 20.
    assert_eq!(selection.map_ids, vec![1, 10, 11, 13, 14]);
    assert_eq!(selection.seed_area_ids, vec![2, 3, 4]);
    assert!(selection.notes.is_empty());
}

#[test]
fn select_lists_story_maps_when_guide_is_missing_but_caller_supplies_flag_range() {
    let fx = synthetic();
    let empty_aliases = GuideAliasTable::new();
    let selection = select_chapter_maps(&SelectChapterMapsInput {
        data: &fx.data,
        guide: None,
        aliases: &empty_aliases,
        nodes: &fx.nodes,
        chapter: 1,
        flag_range: Some(ChapterFlagRange {
            start: 1,
            end_exclusive: 20,
        }),
    })
    .expect("guide-less chapter 1 selects");
    assert_eq!(selection.map_ids, vec![1, 13, 14]);
    assert!(selection.notes.iter().any(|note| note.contains("攻略")));
}

#[test]
fn select_later_chapter_includes_starting_map_from_previous_chapter_end_flag() {
    let fx = synthetic();
    let empty_aliases = GuideAliasTable::new();
    let selection = select_chapter_maps(&SelectChapterMapsInput {
        data: &fx.data,
        guide: None,
        aliases: &empty_aliases,
        nodes: &fx.nodes,
        chapter: 2,
        flag_range: Some(ChapterFlagRange {
            start: 13,
            end_exclusive: 20,
        }),
    })
    .expect("chapter 2 selects");
    assert_eq!(selection.map_ids, vec![1, 14]);
}

#[test]
fn select_matches_fixture_guide_json_loaded_via_guide_load() {
    let fx = synthetic();
    let path = fixtures_root()
        .join("planner")
        .join("facts")
        .join("guide")
        .join("guide.json");
    let guide = Guide::load(&path, fx.aliases.clone())
        .expect("guide loads")
        .expect("guide json exists");
    let selection = select_chapter_maps(&SelectChapterMapsInput {
        data: &fx.data,
        guide: Some(&guide),
        aliases: &fx.aliases,
        nodes: &fx.nodes,
        chapter: 1,
        flag_range: None,
    })
    .expect("chapter 1 selects from disk guide");
    assert_eq!(
        selection.flag_range,
        Some(ChapterFlagRange {
            start: 1,
            end_exclusive: 20,
        })
    );
    assert_eq!(selection.map_ids, vec![1, 10, 11, 13, 14]);
}

#[test]
fn chapter_flag_range_for_chapter_1_is_derived_from_boundary_sections() {
    let fx = synthetic();
    assert_eq!(
        chapter_flag_range(1, &fx.data, Some(&fx.guide), &fx.aliases, &fx.nodes),
        Some(ChapterFlagRange {
            start: 1,
            end_exclusive: 20,
        })
    );
}

// --- text.test.ts ---

#[test]
fn text_opening_instructs_reference_keys_and_includes_key_sections() {
    let fx = synthetic();
    let opened = HashSet::from([1]);
    let facts = build_synthetic(&fx, Some(&opened), None);
    let text = chapter_facts_text(&facts);
    assert!(text.contains("计划里用下面的引用键"));
    assert!(text.contains("不要自己写格子或名字"));
    assert!(text.contains(r#""kind":"chest","mapId":10,"flagId":1"#));
    assert!(text.contains(r#""kind":"boss","groupId":900"#));
    assert!(text.contains(r#"首领前存档点引用：{"kind":"savePoint","mapId":13,"cell":[4,4]}"#));
    assert!(text.contains(r#"店员引用 {"kind":"npc","mapId":11"#));
    assert!(text.contains("本章收尾事件候选"));
    assert!(text.contains(
        r#"选项事件 {"kind":"event","mapId":10,"file":"entity_default.json","entityId":9}"#
    ));
    assert!(text.contains("触发：踩上；问题：要离开测试镇吗？"));
    assert!(
        text.contains(
            r#"endEvent {"kind":"event","mapId":14,"file":"ev_e_0003.json","entityId":3}"#
        )
    );
    assert!(text.contains("前置："));
    assert!(text.contains("触发：未知"));
    assert!(text.contains("世界地图遇敌区 990（代表格 0,0）"));
}

#[test]
fn text_truncates_by_code_points_with_ellipsis_notice() {
    let fx = synthetic();
    let opened = HashSet::from([1]);
    let facts = build_synthetic(&fx, Some(&opened), None);
    let text = chapter_facts_text_with_limit(&facts, 160);
    assert!(text.chars().count() <= 160);
    assert!(text.contains("事实单太长"));
    assert!(!text.contains("### 说明"), "tail must be cut");
}

#[test]
fn text_explains_mutually_exclusive_same_round_choice_questions() {
    let fx = synthetic();
    let opened = HashSet::from([1]);
    let mut facts = build_synthetic(&fx, Some(&opened), None);
    facts.choices = vec![ChoiceEventFact {
        reference: Some(EventOrNpcReference::Npc(NpcReference {
            map_id: 10,
            file: "entity_default.json".to_owned(),
            entity_id: 9,
            name: None,
        })),
        map_id: 10,
        script_name: "sc_npc_0009".to_owned(),
        event_name: "测试向导".to_owned(),
        trigger: ChoiceTrigger::Confirm,
        questions: vec![
            ChoiceQuestionFact {
                round: 0,
                question_key: Some("Q1".to_owned()),
                question: Some("要去新手馆吗？".to_owned()),
                option_count: 2,
                options: vec!["是".to_owned(), "否".to_owned()],
            },
            ChoiceQuestionFact {
                round: 0,
                question_key: Some("Q2".to_owned()),
                question: Some("已经很熟练了吗？".to_owned()),
                option_count: 2,
                options: vec!["是".to_owned(), "否".to_owned()],
            },
        ],
    }];
    let text = chapter_facts_text(&facts);
    assert!(text.contains("共 2 个问题，按剧情进度只会问其中一个（写一个 choose 站）"));
    assert!(text.contains("  - 要去新手馆吗？；选项：0「是」、1「否」"));
    assert!(text.contains("  - 已经很熟练了吗？；选项：0「是」、1「否」"));
    assert!(!text.contains("最多连问"));
}

#[test]
fn text_labels_sequential_choice_rounds_and_multiple_options_within_round() {
    let fx = synthetic();
    let opened = HashSet::from([1]);
    let mut facts = build_synthetic(&fx, Some(&opened), None);
    facts.choices = vec![
        ChoiceEventFact {
            reference: Some(EventOrNpcReference::Event(EventReference {
                map_id: 10,
                file: "entity_default.json".to_owned(),
                entity_id: 9,
                name: None,
            })),
            map_id: 10,
            script_name: "sc_e_0009".to_owned(),
            event_name: "测试出口".to_owned(),
            trigger: ChoiceTrigger::Step,
            questions: vec![
                ChoiceQuestionFact {
                    round: 0,
                    question_key: Some("Q1".to_owned()),
                    question: Some("要离开吗？".to_owned()),
                    option_count: 2,
                    options: vec!["是".to_owned(), "否".to_owned()],
                },
                ChoiceQuestionFact {
                    round: 1,
                    question_key: Some("Q2".to_owned()),
                    question: Some("要看说明吗？".to_owned()),
                    option_count: 2,
                    options: vec!["是".to_owned(), "否".to_owned()],
                },
            ],
        },
        ChoiceEventFact {
            reference: Some(EventOrNpcReference::Event(EventReference {
                map_id: 10,
                file: "entity_default.json".to_owned(),
                entity_id: 10,
                name: None,
            })),
            map_id: 10,
            script_name: "sc_e_0010".to_owned(),
            event_name: "测试混合连问".to_owned(),
            trigger: ChoiceTrigger::Confirm,
            questions: vec![
                ChoiceQuestionFact {
                    round: 0,
                    question_key: Some("M1A".to_owned()),
                    question: Some("第 1 轮条件 A？".to_owned()),
                    option_count: 2,
                    options: vec!["是".to_owned(), "否".to_owned()],
                },
                ChoiceQuestionFact {
                    round: 0,
                    question_key: Some("M1B".to_owned()),
                    question: Some("第 1 轮条件 B？".to_owned()),
                    option_count: 2,
                    options: vec!["是".to_owned(), "否".to_owned()],
                },
                ChoiceQuestionFact {
                    round: 1,
                    question_key: Some("M2".to_owned()),
                    question: Some("第 2 轮追问？".to_owned()),
                    option_count: 2,
                    options: vec!["是".to_owned(), "否".to_owned()],
                },
            ],
        },
    ];
    let text = chapter_facts_text(&facts);
    assert!(text.contains(
        "测试出口；触发：踩上；最多连问 2 个问题：后一问在答完前一问后、条件满足时才出现；每个出现的问题一个 choose 站，同一事件按顺序连着写"
    ));
    assert!(text.contains("  - 第 1 问：要离开吗？；选项：0「是」、1「否」"));
    assert!(text.contains("  - 第 2 问：要看说明吗？；选项：0「是」、1「否」"));
    assert!(text.contains("  - 第 1 问（按条件其一）：第 1 轮条件 A？；选项：0「是」、1「否」"));
    assert!(text.contains("  - 第 1 问（按条件其一）：第 1 轮条件 B？；选项：0「是」、1「否」"));
    assert!(text.contains("  - 第 2 问：第 2 轮追问？；选项：0「是」、1「否」"));
}

// --- build.test.ts ---

#[test]
fn build_lists_visible_chests_and_all_hidden_items_with_caller_opened_flags() {
    let fx = synthetic();
    let opened = HashSet::from([1]);
    let facts = build_synthetic(&fx, Some(&opened), None);
    let town = facts
        .maps
        .iter()
        .find(|map| map.reference.map_id == 10)
        .expect("town map");
    let chest_flags: Vec<i64> = town.chests.iter().map(|c| c.reference.flag_id).collect();
    assert_eq!(chest_flags, vec![1]);
    let first_chest = town.chests.first().expect("first chest");
    assert_eq!(first_chest.opened, Some(true));
    assert_eq!(first_chest.content_name.as_deref(), Some("恢复药"));
    let hidden_refs: Vec<&HiddenItemReference> =
        town.hidden_items.iter().map(|i| &i.reference).collect();
    assert_eq!(
        hidden_refs,
        vec![
            &HiddenItemReference {
                map_id: 10,
                flag_id: Some(2),
                cell: None,
                content_id: None,
                name: None,
            },
            &HiddenItemReference {
                map_id: 10,
                flag_id: None,
                cell: Some([6, 6]),
                content_id: None,
                name: None,
            },
        ]
    );
    assert_eq!(town.hidden_items[0].opened, Some(false));
    assert_eq!(town.hidden_items[1].opened, None);
}

#[test]
fn build_locates_shops_by_clerk_map_with_inn_flag_and_prices() {
    let fx = synthetic();
    let facts = build_synthetic(&fx, None, None);
    let inn = facts
        .maps
        .iter()
        .find(|map| map.reference.map_id == 11)
        .expect("inn map");
    assert_eq!(inn.shops.len(), 1);
    let shop = &inn.shops[0];
    assert_eq!(
        shop.reference,
        ShopReference {
            shop_id: 500,
            name: None
        }
    );
    assert_eq!(shop.kind, "旅店");
    assert!(shop.inn);
    assert_eq!(
        shop.clerks,
        vec![ShopClerkFact {
            map_id: 11,
            cell: [7, 6],
            name: "店主".to_owned(),
            reference: Some(NpcReference {
                map_id: 11,
                file: "entity_default.json".to_owned(),
                entity_id: 2,
                name: None,
            }),
        }]
    );
    assert_eq!(
        shop.products,
        vec![
            ShopProductFact {
                item_id: Some(1),
                name: "恢复药".to_owned(),
                price: Some(30),
            },
            ShopProductFact {
                item_id: None,
                name: "住宿".to_owned(),
                price: Some(20),
            },
        ]
    );
}

#[test]
fn build_emits_save_points_restore_points_bosses_and_monsters_with_v2_references() {
    let fx = synthetic();
    let facts = build_synthetic(&fx, None, None);
    let sanctum = facts
        .maps
        .iter()
        .find(|map| map.reference.map_id == 14)
        .expect("sanctum map");
    assert_eq!(
        sanctum.save_points[0].reference,
        SavePointReference {
            map_id: 14,
            cell: [3, 4],
            name: None,
        }
    );
    let cave = facts
        .maps
        .iter()
        .find(|map| map.reference.map_id == 13)
        .expect("cave map");
    assert_eq!(
        cave.restore_points[0].reference,
        RestorePointReference {
            map_id: 13,
            cell: [6, 6],
            name: None,
        }
    );

    let boss_refs: Vec<&BossReference> = facts.bosses.iter().map(|b| &b.reference).collect();
    assert_eq!(
        boss_refs,
        vec![&BossReference {
            group_id: 900,
            name: None
        }]
    );
    assert_eq!(facts.bosses[0].monster_names, vec!["测试首领".to_owned()]);
    assert_eq!(
        facts.bosses[0].nearby_save_points,
        vec![SavePointFact {
            reference: SavePointReference {
                map_id: 13,
                cell: [4, 4],
                name: None,
            },
            name: "洞窟存档点".to_owned(),
        }]
    );
    let bat = facts
        .monsters
        .iter()
        .find(|m| m.book_id == Some(3))
        .expect("bat monster");
    assert_eq!(
        bat.blue_magic,
        Some(MonsterBlueMagicFact {
            names: vec!["Test Spark".to_owned()],
            source: BlueMagicSource::Guide,
        })
    );
    assert_eq!(bat.missable, None);
    let glow = facts
        .monsters
        .iter()
        .find(|m| m.book_id == Some(4))
        .expect("glow monster");
    assert_eq!(
        glow.blue_magic,
        Some(MonsterBlueMagicFact {
            names: vec!["测试闪光".to_owned()],
            source: BlueMagicSource::Data,
        })
    );
}

#[test]
fn build_excludes_same_area_id_area_encounters_and_lists_world_encounters_by_grid() {
    let fx = synthetic();
    let facts = build_synthetic(&fx, None, None);
    assert!(facts.maps.iter().any(|map| map.reference.map_id == 1));
    // The cave map's own rows (groups 701/900) stay; the area row (group 700, sea monster 103)
    // shares the cave's map area id 3 and must not be joined by it.
    assert!(facts.monsters.iter().any(|m| m.monster_id == 100));
    assert!(facts.monsters.iter().any(|m| m.monster_id == 101));
    assert!(!facts.monsters.iter().any(|m| m.monster_id == 103));
    assert!(!facts.monsters.iter().any(|m| m.group_ids.contains(&700)));
    let bat = facts
        .monsters
        .iter()
        .find(|m| m.monster_id == 100)
        .expect("bat");
    assert_eq!(
        bat.world_encounters,
        vec![WorldEncounterSiteFact {
            map_id: 1,
            area_id: 990,
            grid_number: 900,
            foot: 2,
            cell: [0, 0],
        }]
    );
    assert!(
        !facts
            .notes
            .iter()
            .any(|note| note.contains("世界地图的遇敌区未知"))
    );
}

#[test]
fn build_fills_missable_bestiary_and_one_time_chest_places_from_profile() {
    let fx = synthetic();
    let profile = synthetic_profile();
    let facts = build_synthetic(&fx, None, Some(&profile));
    let bat = facts
        .monsters
        .iter()
        .find(|m| m.book_id == Some(3))
        .expect("bat");
    assert_eq!(bat.missable, Some(true));
    let glow = facts
        .monsters
        .iter()
        .find(|m| m.book_id == Some(4))
        .expect("glow");
    assert_eq!(glow.missable, Some(false));
    let town = facts
        .maps
        .iter()
        .find(|m| m.reference.map_id == 10)
        .expect("town");
    assert_eq!(town.chests[0].missable, Some(false));
    let cave = facts
        .maps
        .iter()
        .find(|m| m.reference.map_id == 13)
        .expect("cave");
    assert_eq!(cave.chests[0].missable, Some(true));
}

#[test]
fn build_leaves_missable_unknown_when_profile_is_absent() {
    let fx = synthetic();
    let facts = build_synthetic(&fx, None, None);
    assert!(facts.monsters.iter().all(|m| m.missable.is_none()));
    assert!(
        facts
            .maps
            .iter()
            .all(|map| map.chests.iter().all(|c| c.missable.is_none()))
    );
}

#[test]
fn build_orders_story_events_by_flag_with_prerequisites_and_effects() {
    let fx = synthetic();
    let facts = build_synthetic(&fx, None, None);
    let flag_indices: Vec<Option<i64>> = facts
        .story
        .iter()
        .map(|e| e.flags.first().map(|w| w.index))
        .collect();
    assert_eq!(flag_indices, vec![Some(5), Some(6), Some(12)]);
    assert!(
        facts.story[0]
            .reference
            .as_ref()
            .is_some_and(EventOrNpcReference::is_event)
    );
    let triggers: Vec<TriggerMode> = facts.story.iter().map(|e| e.trigger).collect();
    assert_eq!(
        triggers,
        vec![
            TriggerMode::Unknown,
            TriggerMode::Unknown,
            TriggerMode::Unknown
        ]
    );
    assert!(facts.story[1].effects.iter().any(|e| e == "首领战 组900"));
    assert_eq!(facts.story[1].prerequisites.len(), 1);
    let candidate_refs: Vec<&Option<EventOrNpcReference>> = facts
        .completion_candidates
        .iter()
        .map(|e| &e.reference)
        .collect();
    let expected_refs: Vec<&Option<EventOrNpcReference>> = facts
        .story
        .iter()
        .filter(|e| {
            e.reference
                .as_ref()
                .is_some_and(EventOrNpcReference::is_event)
        })
        .map(|e| &e.reference)
        .collect();
    assert_eq!(candidate_refs, expected_refs);
    let last = facts.completion_candidates.last().expect("last candidate");
    assert_eq!(last.event_name, "打开水晶");
    assert!(!last.prerequisites.is_empty());
}

#[test]
fn build_includes_non_story_step_choice_event_with_reference_trigger_and_question() {
    let fx = synthetic();
    let facts = build_synthetic(&fx, None, None);
    assert_eq!(
        facts.choices,
        vec![ChoiceEventFact {
            reference: Some(EventOrNpcReference::Event(EventReference {
                map_id: 10,
                file: "entity_default.json".to_owned(),
                entity_id: 9,
                name: None,
            })),
            map_id: 10,
            script_name: "sc_e_0009".to_owned(),
            event_name: "测试离开".to_owned(),
            trigger: ChoiceTrigger::Step,
            questions: vec![ChoiceQuestionFact {
                round: 0,
                question_key: Some("TEST_LEAVE".to_owned()),
                question: Some("要离开测试镇吗？".to_owned()),
                option_count: 2,
                options: Vec::new(),
            }],
        }]
    );
    assert!(!facts.story.iter().any(|e| e.event_name == "测试离开"));
}

#[test]
fn build_separates_sequential_select_questions_by_round_and_renders_them_in_text() {
    let fx = synthetic();
    let second_path = PathCondition::all(vec![
        PathCondition::not(PathCondition::atom(Condition::Comparison {
            left: ValueOperand::State {
                state_kind: StateKind::Selection,
                name: "MessageSelection".to_owned(),
                index: 0,
            },
            operator: "＝".to_owned(),
            right: ValueOperand::Immediate { value: 1 },
        })),
        PathCondition::not(PathCondition::atom(Condition::Comparison {
            left: ValueOperand::State {
                state_kind: StateKind::Flag,
                name: "ScenarioFlag1".to_owned(),
                index: 5,
            },
            operator: "＝".to_owned(),
            right: ValueOperand::Immediate { value: 1 },
        })),
    ]);
    let mk =
        |instruction_index: usize, payload: ScriptEffectPayload, path: PathCondition| EventEffect {
            script_name: "sc_e_0009".to_owned(),
            script_location: "Test/test.json".to_owned(),
            instruction_index,
            path,
            after_battle: false,
            effect: make_script_effect(instruction_index, payload),
        };
    let multi_nodes: Vec<EventNode> = fx
        .nodes
        .iter()
        .cloned()
        .map(|mut node| {
            if node.map_id == 10 && node.entity_id == Some(9) {
                node.effects = vec![
                    mk(
                        1,
                        ScriptEffectPayload::Message {
                            key: "TEST_LEAVE".to_owned(),
                            funfare: false,
                        },
                        always(),
                    ),
                    mk(
                        2,
                        ScriptEffectPayload::Choice {
                            mode: Some(0),
                            default_choice: Some(0),
                        },
                        always(),
                    ),
                    mk(
                        8,
                        ScriptEffectPayload::Message {
                            key: "TEST_TUTORIAL".to_owned(),
                            funfare: false,
                        },
                        second_path.clone(),
                    ),
                    mk(
                        9,
                        ScriptEffectPayload::Choice {
                            mode: Some(0),
                            default_choice: Some(0),
                        },
                        second_path.clone(),
                    ),
                ];
            }
            node
        })
        .collect();
    let mut messages = fx.messages.clone();
    messages.insert("TEST_TUTORIAL".to_owned(), "要听系统说明吗？".to_owned());
    messages.insert("MSG_SYSTEM_099".to_owned(), "是".to_owned());
    messages.insert("MSG_SYSTEM_100".to_owned(), "否".to_owned());

    let facts = build_chapter_facts(&BuildChapterFactsInput {
        game: "ff5",
        range: fx.range,
        data: &fx.data,
        guide: Some(&fx.guide),
        aliases: &fx.aliases,
        nodes: &multi_nodes,
        graph: None,
        profile: None,
        profile_message: None,
        flag_range: None,
        opened_treasure_flags: None,
        messages: Some(&messages),
    })
    .expect("multi choice build");

    assert_eq!(
        facts.choices,
        vec![ChoiceEventFact {
            reference: Some(EventOrNpcReference::Event(EventReference {
                map_id: 10,
                file: "entity_default.json".to_owned(),
                entity_id: 9,
                name: None,
            })),
            map_id: 10,
            script_name: "sc_e_0009".to_owned(),
            event_name: "测试离开".to_owned(),
            trigger: ChoiceTrigger::Step,
            questions: vec![
                ChoiceQuestionFact {
                    round: 0,
                    question_key: Some("TEST_LEAVE".to_owned()),
                    question: Some("要离开测试镇吗？".to_owned()),
                    option_count: 2,
                    options: vec!["是".to_owned(), "否".to_owned()],
                },
                ChoiceQuestionFact {
                    round: 1,
                    question_key: Some("TEST_TUTORIAL".to_owned()),
                    question: Some("要听系统说明吗？".to_owned()),
                    option_count: 2,
                    options: vec!["是".to_owned(), "否".to_owned()],
                },
            ],
        }]
    );

    let text = chapter_facts_text(&facts);
    assert!(text.contains(
        r#"选项事件 {"kind":"event","mapId":10,"file":"entity_default.json","entityId":9} 测试离开；触发：踩上；最多连问 2 个问题：后一问在答完前一问后、条件满足时才出现；每个出现的问题一个 choose 站，同一事件按顺序连着写"#
    ));
    assert!(text.contains("  - 第 1 问：要离开测试镇吗？；选项：0「是」、1「否」"));
    assert!(text.contains("  - 第 2 问：要听系统说明吗？；选项：0「是」、1「否」"));
}

#[test]
fn build_keeps_flag_mutually_exclusive_questions_in_round_0_sorted_by_instruction_index() {
    let fx = synthetic();
    let flag_on = PathCondition::atom(Condition::Comparison {
        left: ValueOperand::State {
            state_kind: StateKind::Flag,
            name: "ScenarioFlag1".to_owned(),
            index: 125,
        },
        operator: "＝".to_owned(),
        right: ValueOperand::Immediate { value: 1 },
    });
    let flag_off = PathCondition::not(flag_on.clone());
    let mk =
        |instruction_index: usize, payload: ScriptEffectPayload, path: PathCondition| EventEffect {
            script_name: "sc_e_0009".to_owned(),
            script_location: "Test/test.json".to_owned(),
            instruction_index,
            path,
            after_battle: false,
            effect: make_script_effect(instruction_index, payload),
        };
    let branch_nodes: Vec<EventNode> = fx
        .nodes
        .iter()
        .cloned()
        .map(|mut node| {
            if node.map_id == 10 && node.entity_id == Some(9) {
                node.effects = vec![
                    mk(
                        14,
                        ScriptEffectPayload::Message {
                            key: "TEST_LATE".to_owned(),
                            funfare: false,
                        },
                        flag_on.clone(),
                    ),
                    mk(
                        15,
                        ScriptEffectPayload::Choice {
                            mode: Some(0),
                            default_choice: Some(0),
                        },
                        flag_on.clone(),
                    ),
                    mk(
                        3,
                        ScriptEffectPayload::Message {
                            key: "TEST_EARLY".to_owned(),
                            funfare: false,
                        },
                        flag_off.clone(),
                    ),
                    mk(
                        4,
                        ScriptEffectPayload::Choice {
                            mode: Some(0),
                            default_choice: Some(0),
                        },
                        flag_off.clone(),
                    ),
                ];
            }
            node
        })
        .collect();
    let mut messages = fx.messages.clone();
    messages.insert("TEST_EARLY".to_owned(), "前期提问？".to_owned());
    messages.insert("TEST_LATE".to_owned(), "后期提问？".to_owned());
    messages.insert("MSG_SYSTEM_099".to_owned(), "是".to_owned());
    messages.insert("MSG_SYSTEM_100".to_owned(), "否".to_owned());

    let facts = build_chapter_facts(&BuildChapterFactsInput {
        game: "ff5",
        range: fx.range,
        data: &fx.data,
        guide: Some(&fx.guide),
        aliases: &fx.aliases,
        nodes: &branch_nodes,
        graph: None,
        profile: None,
        profile_message: None,
        flag_range: None,
        opened_treasure_flags: None,
        messages: Some(&messages),
    })
    .expect("branch choice build");

    assert_eq!(
        facts.choices[0].questions,
        vec![
            ChoiceQuestionFact {
                round: 0,
                question_key: Some("TEST_EARLY".to_owned()),
                question: Some("前期提问？".to_owned()),
                option_count: 2,
                options: vec!["是".to_owned(), "否".to_owned()],
            },
            ChoiceQuestionFact {
                round: 0,
                question_key: Some("TEST_LATE".to_owned()),
                question: Some("后期提问？".to_owned()),
                option_count: 2,
                options: vec!["是".to_owned(), "否".to_owned()],
            },
        ]
    );

    let text = chapter_facts_text(&facts);
    assert!(text.contains(
        r#"选项事件 {"kind":"event","mapId":10,"file":"entity_default.json","entityId":9} 测试离开；触发：踩上；共 2 个问题，按剧情进度只会问其中一个（写一个 choose 站）"#
    ));
    assert!(text.contains("  - 前期提问？；选项：0「是」、1「否」"));
    assert!(text.contains("  - 后期提问？；选项：0「是」、1「否」"));
}

#[test]
fn real_script_fixture_distinguishes_sequential_and_flag_branch_choice_rounds() {
    let fixture_dir = fixtures_root().join("io").join("sim").join("events");
    let fixture_str = fixture_dir.to_string_lossy().into_owned();
    let env = Env::from_pairs([
        ("FFPR_DEPS", fixture_str.as_str()),
        ("FFPR_GAME_EXPORT", fixture_str.as_str()),
    ]);
    let data = load_game_data("ff1", &env).expect("fixture game data");
    let graph = load_flag_graph("ff1", &env).expect("fixture flag graph");
    let system_table = fs::read_to_string(
        fixture_dir
            .join("ff1")
            .join("export")
            .join("Data")
            .join("Message")
            .join("system_zhc.txt"),
    )
    .expect("system_zhc.txt");
    let story_table = fs::read_to_string(
        fixture_dir
            .join("ff1")
            .join("export")
            .join("Data")
            .join("Message")
            .join("story_mes_zhc.txt"),
    )
    .expect("story_mes_zhc.txt");
    let mut messages = parse_message_table(&system_table);
    for (k, v) in parse_message_table(&story_table) {
        messages.insert(k, v);
    }
    let map_ids = HashSet::from([20]);
    let choices = choice_event_facts(&data, &graph.nodes, Some(&map_ids), Some(&messages));

    let sequential = choices
        .iter()
        .find(|fact| fact.script_name == "sc_flow_multi_choice")
        .expect("sc_flow_multi_choice")
        .clone();
    assert_eq!(
        sequential.questions,
        vec![
            ChoiceQuestionFact {
                round: 0,
                question_key: Some("TEST_MULTI_Q1".to_owned()),
                question: Some("第一问：要继续吗？".to_owned()),
                option_count: 2,
                options: vec!["是".to_owned(), "否".to_owned()],
            },
            ChoiceQuestionFact {
                round: 1,
                question_key: Some("TEST_MULTI_Q2".to_owned()),
                question: Some("第二问：要看说明吗？".to_owned()),
                option_count: 2,
                options: vec!["是".to_owned(), "否".to_owned()],
            },
        ]
    );

    let exclusive = choices
        .iter()
        .find(|fact| fact.script_name == "sc_flow_branch_choice")
        .expect("sc_flow_branch_choice")
        .clone();
    assert_eq!(
        exclusive.questions,
        vec![
            ChoiceQuestionFact {
                round: 0,
                question_key: Some("TEST_BRANCH_Q1".to_owned()),
                question: Some("旗标未置位时的提问？".to_owned()),
                option_count: 2,
                options: vec!["是".to_owned(), "否".to_owned()],
            },
            ChoiceQuestionFact {
                round: 0,
                question_key: Some("TEST_BRANCH_Q2".to_owned()),
                question: Some("旗标已置位时的提问？".to_owned()),
                option_count: 2,
                options: vec!["是".to_owned(), "否".to_owned()],
            },
        ]
    );

    let fx = synthetic();
    let mut facts = build_synthetic(&fx, None, None);
    facts.choices = vec![sequential, exclusive];
    let text = chapter_facts_text(&facts);
    assert!(text.contains(
        "流程多选项事件；触发：踩上；最多连问 2 个问题：后一问在答完前一问后、条件满足时才出现；每个出现的问题一个 choose 站，同一事件按顺序连着写"
    ));
    assert!(text.contains("  - 第 1 问：第一问：要继续吗？；选项：0「是」、1「否」"));
    assert!(text.contains("  - 第 2 问：第二问：要看说明吗？；选项：0「是」、1「否」"));
    assert!(text.contains(
        "流程分支选项事件；触发：踩上；共 2 个问题，按剧情进度只会问其中一个（写一个 choose 站）"
    ));
    assert!(text.contains("  - 旗标未置位时的提问？；选项：0「是」、1「否」"));
    assert!(text.contains("  - 旗标已置位时的提问？；选项：0「是」、1「否」"));
}

#[test]
fn build_reference_keys_pass_runner_plan_structural_validation() {
    let fx = synthetic();
    let opened = HashSet::from([1]);
    let facts = build_synthetic(&fx, Some(&opened), None);
    let town = facts
        .maps
        .iter()
        .find(|m| m.reference.map_id == 10)
        .expect("town");
    let inn = facts
        .maps
        .iter()
        .find(|m| m.reference.map_id == 11)
        .expect("inn");
    let cave = facts
        .maps
        .iter()
        .find(|m| m.reference.map_id == 13)
        .expect("cave");
    let sanctum = facts
        .maps
        .iter()
        .find(|m| m.reference.map_id == 14)
        .expect("sanctum");

    let targets: Vec<StationTarget> = vec![
        StationTarget::Map(facts.maps[0].reference.clone()),
        StationTarget::Chest(town.chests[0].reference.clone()),
        StationTarget::HiddenItem(town.hidden_items[0].reference.clone()),
        StationTarget::HiddenItem(town.hidden_items[1].reference.clone()),
        StationTarget::Shop(inn.shops[0].reference.clone()),
        StationTarget::RestorePoint(cave.restore_points[0].reference.clone()),
        StationTarget::SavePoint(sanctum.save_points[0].reference.clone()),
        StationTarget::Boss(facts.bosses[0].reference.clone()),
        facts.story[0]
            .reference
            .clone()
            .expect("story ref")
            .into_station_target(),
    ];
    let actions = [
        PlanStationAction::Move,
        PlanStationAction::Open,
        PlanStationAction::Open,
        PlanStationAction::Open,
        PlanStationAction::Buy,
        PlanStationAction::Heal,
        PlanStationAction::Save,
        PlanStationAction::Boss,
        PlanStationAction::Story,
    ];
    let stations: Vec<PlanStation> = targets
        .into_iter()
        .enumerate()
        .map(|(index, target)| {
            let do_action = actions[index];
            PlanStation {
                index: index as i64,
                target,
                do_action,
                why: None,
                choose: None,
                until: None,
                items: (do_action == PlanStationAction::Buy).then(|| {
                    vec![PlanPurchase {
                        item: "恢复药".to_owned(),
                        count: 1,
                    }]
                }),
                optional: None,
                book: None,
            }
        })
        .collect();
    let segment = SegmentPlan {
        version: 2,
        index: 0,
        section: "测试".to_owned(),
        goal: "走完测试章".to_owned(),
        prep: PlanPrep {
            jobs: Vec::new(),
            equip: PlanEquipMode::Keep,
            buy: Vec::new(),
            rows: Vec::new(),
        },
        stations,
        battle: Vec::new(),
        bosses: Vec::new(),
        turn_back: Vec::new(),
        notes: None,
        dropped: None,
    };
    let value = serde_json::to_value(&segment).expect("serialize segment");
    let result = validate_segment_plan(&value, 0);
    assert_eq!(result.problems, Vec::<String>::new());
}

#[test]
fn build_succeeds_without_guide_using_caller_flag_range_and_notes_missing_guide() {
    let fx = synthetic();
    let empty_aliases = GuideAliasTable::new();
    let facts = build_chapter_facts(&BuildChapterFactsInput {
        game: "ff5",
        range: fx.range,
        data: &fx.data,
        guide: None,
        aliases: &empty_aliases,
        nodes: &fx.nodes,
        graph: None,
        profile: None,
        profile_message: None,
        flag_range: Some(ChapterFlagRange {
            start: 1,
            end_exclusive: 20,
        }),
        opened_treasure_flags: None,
        messages: None,
    })
    .expect("guide-less build");
    assert!(!facts.guide_available);
    let map_ids: Vec<i64> = facts.maps.iter().map(|m| m.reference.map_id).collect();
    assert_eq!(map_ids, vec![1, 13, 14]);
    let guide_notes: Vec<&Option<String>> = facts.bosses.iter().map(|b| &b.guide_note).collect();
    assert_eq!(guide_notes, vec![&None]);
    assert!(facts.notes.iter().any(|note| note.contains("攻略缓存缺失")));
}

#[test]
fn build_emits_door_switch_fact_with_unique_event_reference_and_text() {
    let mut fx = synthetic();
    for map in &mut fx.data.maps {
        if map.id == 10 {
            map.file.doors = Some(vec![MapDoorSwitch {
                door: MapSolidReference {
                    entity_id: Some(60),
                    cell: [2, 2],
                    name: "测试门碰撞".to_owned(),
                },
                switch: Some(MapSwitchReference {
                    entity_id: 9,
                    file: "entity_default.json".to_owned(),
                    cell: [1, 1],
                    name: "测试离开".to_owned(),
                }),
                script_id: 9,
                script_name: "sc_test_door".to_owned(),
                is_self: false,
            }]);
        }
    }
    let facts = build_synthetic(&fx, None, None);
    let town = facts
        .maps
        .iter()
        .find(|m| m.reference.map_id == 10)
        .expect("town");
    assert_eq!(
        town.doors,
        vec![DoorSwitchFact {
            door: DoorTargetFact {
                entity_id: Some(60),
                cell: [2, 2],
                name: "测试门碰撞".to_owned(),
            },
            switch: Some(EventOrNpcReference::Event(EventReference {
                map_id: 10,
                file: "entity_default.json".to_owned(),
                entity_id: 9,
                name: None,
            })),
            switch_name: Some("测试离开".to_owned()),
            switch_cell: Some([1, 1]),
            scripts: vec!["sc_test_door".to_owned()],
            is_self: false,
            npc_opener: None,
        }]
    );
    let text = chapter_facts_text(&facts);
    assert!(
        Regex::new(r"机关门 \(2,2\)「测试门碰撞」")
            .expect("regex")
            .is_match(&text)
    );
}

#[test]
fn build_renders_npc_opened_doors_with_choice_or_talk_and_unknown_doors() {
    let mut fx = synthetic();
    for map in &mut fx.data.maps {
        if map.id == 10 {
            map.file.doors = Some(vec![
                MapDoorSwitch {
                    door: MapSolidReference {
                        entity_id: Some(71),
                        cell: [4, 3],
                        name: "测试柜台门".to_owned(),
                    },
                    switch: None,
                    script_id: 901,
                    script_name: "sc_npc_test_counter".to_owned(),
                    is_self: false,
                },
                MapDoorSwitch {
                    door: MapSolidReference {
                        entity_id: Some(72),
                        cell: [5, 3],
                        name: "测试城门".to_owned(),
                    },
                    switch: None,
                    script_id: 902,
                    script_name: "sc_npc_test_gate".to_owned(),
                    is_self: false,
                },
                MapDoorSwitch {
                    door: MapSolidReference {
                        entity_id: Some(73),
                        cell: [6, 3],
                        name: "测试未知门".to_owned(),
                    },
                    switch: None,
                    script_id: 903,
                    script_name: "sc_npc_test_unknown".to_owned(),
                    is_self: false,
                },
            ]);
        }
    }
    fx.data.npc_door_openers = vec![
        NpcDoorOpener {
            map_id: 10,
            door: DoorOpenerDoor {
                entity_id: 71,
                cell: [4, 3],
                name: "测试柜台门".to_owned(),
            },
            npc: DoorOpenerNpc {
                entity_id: 8,
                cell: [2, 1],
                name: "测试接待员".to_owned(),
                file: "entity_default.json".to_owned(),
                accept_action_direction: Some(Some(15)),
            },
            script_id: 901,
            script_name: "sc_npc_test_counter".to_owned(),
            choice_index: Some(0),
            choice_count: Some(2),
            sets_flags: vec![DoorOpenerFlag {
                flag: "ScenarioFlag3".to_owned(),
                index: 1,
            }],
        },
        NpcDoorOpener {
            map_id: 10,
            door: DoorOpenerDoor {
                entity_id: 72,
                cell: [5, 3],
                name: "测试城门".to_owned(),
            },
            npc: DoorOpenerNpc {
                entity_id: 10,
                cell: [5, 1],
                name: "测试卫兵".to_owned(),
                file: "entity_default.json".to_owned(),
                accept_action_direction: Some(Some(15)),
            },
            script_id: 902,
            script_name: "sc_npc_test_gate".to_owned(),
            choice_index: None,
            choice_count: None,
            sets_flags: vec![DoorOpenerFlag {
                flag: "ScenarioFlag3".to_owned(),
                index: 2,
            }],
        },
    ];
    fx.messages
        .insert("MSG_SYSTEM_099".to_owned(), "是".to_owned());
    fx.messages
        .insert("MSG_SYSTEM_100".to_owned(), "否".to_owned());

    let facts = build_synthetic(&fx, None, None);
    let town = facts
        .maps
        .iter()
        .find(|m| m.reference.map_id == 10)
        .expect("town");
    assert_eq!(town.doors.len(), 3);
    assert_eq!(
        town.doors[0].npc_opener,
        Some(DoorNpcOpenerFact {
            npc: NpcReference {
                map_id: 10,
                file: "entity_default.json".to_owned(),
                entity_id: 8,
                name: None,
            },
            npc_name: "测试接待员".to_owned(),
            npc_cell: [2, 1],
            script_name: "sc_npc_test_counter".to_owned(),
            choice_index: Some(0),
            choice_count: Some(2),
            choice_text: Some("是".to_owned()),
        })
    );
    assert_eq!(
        town.doors[1].npc_opener,
        Some(DoorNpcOpenerFact {
            npc: NpcReference {
                map_id: 10,
                file: "entity_default.json".to_owned(),
                entity_id: 10,
                name: None,
            },
            npc_name: "测试卫兵".to_owned(),
            npc_cell: [5, 1],
            script_name: "sc_npc_test_gate".to_owned(),
            choice_index: None,
            choice_count: None,
            choice_text: None,
        })
    );
    assert_eq!(town.doors[2].npc_opener, None);
    assert_eq!(town.doors[2].switch, None);

    let text = chapter_facts_text(&facts);
    assert!(text.contains(
        r#"机关门 (4,3)「测试柜台门」：先和 NPC {"kind":"npc","mapId":10,"file":"entity_default.json","entityId":8}「测试接待员」(2,1) 对话，选第 1 项「是」（choose: 0）才打开（脚本 sc_npc_test_counter）"#
    ));
    assert!(text.contains(
        r#"机关门 (5,3)「测试城门」：先和 NPC {"kind":"npc","mapId":10,"file":"entity_default.json","entityId":10}「测试卫兵」(5,1) 对话即可打开（脚本 sc_npc_test_gate）"#
    ));
    assert!(text.contains("脚本隐藏的实心物件 (6,3)「测试未知门」；开关未知"));
}
