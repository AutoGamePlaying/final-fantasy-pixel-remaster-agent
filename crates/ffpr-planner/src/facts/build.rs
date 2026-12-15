//! Build one chapter's structured fact sheet from game data.
//!
//! Corresponds to `src/planner/facts/build.ts` (`docs/migration-plan.md` §2 principles 2-4, §4
//! chapter plan, and M7; `docs/rust-plan.md` §2). The event flag graph decides the story order and
//! which story maps are in the chapter; the walkthrough only names the chapter's boundary sections
//! and supplies optional boss/blue-magic notes. Every station target is emitted as the
//! `runner::plan` v2 reference object, never as a free-form cell or display name.

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use ffpr_data::{
    BoundObjectKind, CellTuple, Condition, EncounterRow, EventEffect, EventFlagWrite, EventNode,
    FlagGraph, GameData, GameMap, ItemOperation, MapDoorSwitch, NpcDoorOpener, PathCondition,
    PathNode, ScriptEffect, ScriptEffectPayload, ShopDetails, StateKind, SysCallMeaning,
    TriggerMode, TrilingualNames, ValueOperand, VehicleOperation, boss_group_by_id,
    encounter_group_by_id, encounters_for_map, npc_door_openers_for_map, trigger_mode_of,
};
use ffpr_runner::plan::{
    BossReference, ChestReference, EventReference, HiddenItemReference, MapReference, NpcReference,
    RestorePointReference, SavePointReference, ShopReference,
};
use ffpr_skills::progress::{GameProfile, MissableRule};
use indexmap::{IndexMap, IndexSet};
use regex::Regex;

use crate::chapters::chapter_title;
use crate::guide::{Guide, GuideAliasTable, js_trim, steam_area_tables};

use super::FactsError;
use super::conditions::simplify_path;
use super::select::{SelectChapterMapsInput, select_chapter_maps};
use super::types::{
    BlueMagicSource, BossFact, ChapterFacts, ChapterFactsRange, ChapterFlagRange, ChapterMapFacts,
    ChestFact, ChoiceEventFact, ChoiceQuestionFact, ChoiceTrigger, DoorNpcOpenerFact,
    DoorSwitchFact, DoorTargetFact, EventOrNpcReference, HiddenItemFact, MonsterBlueMagicFact,
    MonsterFact, RestorePointFact, SavePointFact, ShopClerkFact, ShopFact, ShopProductFact,
    StoryEventFact, StoryFlagWriteFact, WorldEncounterSiteFact,
};

/// Inputs for [`build_chapter_facts`].
pub struct BuildChapterFactsInput<'a> {
    pub game: &'a str,
    pub range: ChapterFactsRange,
    pub data: &'a GameData,
    pub guide: Option<&'a Guide>,
    pub aliases: &'a GuideAliasTable,
    pub nodes: &'a [EventNode],
    /// Flag graph; a script-only boss group needs it to find its `EncountBoss` origin.
    pub graph: Option<&'a FlagGraph>,
    /// Title profile; `None` means it could not be read, so missable status stays unknown.
    pub profile: Option<&'a GameProfile>,
    /// Chinese reason the profile is unavailable, shown in the sheet's notes.
    pub profile_message: Option<&'a str>,
    /// Caller-supplied story window, overriding the guide-derived one (used when the guide is absent).
    pub flag_range: Option<ChapterFlagRange>,
    /// Caller-read treasure flags. `None` means the caller did not read progress.
    pub opened_treasure_flags: Option<&'a HashSet<i64>>,
    /// Story message table used to show the text immediately before each `Select`.
    pub messages: Option<&'a IndexMap<String, String>>,
}

const STORY_FLAG: &str = "ScenarioFlag1";
const YES_NO_MESSAGE_KEYS: [&str; 2] = ["MSG_SYSTEM_099", "MSG_SYSTEM_100"];

// Static regex is a compile-time constant and cannot fail to compile.
static INN_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)旅店|宿屋|(?-u:\b)inn(?-u:\b)").expect("valid static regex"));

/// Primary collation order for printable ASCII under `en-US` UCA (`String.prototype.localeCompare`).
const ASCII_PRIMARY_ORDER: &[u8] =
    b" _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$0123456789abcdefghijklmnopqrstuvwxyz";

const fn build_primary_table() -> [u16; 128] {
    let mut table = [0u16; 128];
    let mut i = 0;
    while i < ASCII_PRIMARY_ORDER.len() {
        let byte = ASCII_PRIMARY_ORDER[i];
        let weight = (i as u16) + 1;
        table[byte as usize] = weight;
        if byte >= b'a' && byte <= b'z' {
            table[(byte - b'a' + b'A') as usize] = weight;
        }
        i += 1;
    }
    table
}

const ASCII_PRIMARY_WEIGHT: [u16; 128] = build_primary_table();

fn char_primary_weight(ch: char) -> u32 {
    let code = ch as u32;
    if code < 128 {
        u32::from(ASCII_PRIMARY_WEIGHT[code as usize])
    } else {
        1_000 + code
    }
}

/// Compares two strings matching ECMAScript `en-US` `String.prototype.localeCompare` for ASCII
/// names and CJK code point order.
fn locale_compare(left: &str, right: &str) -> Ordering {
    let mut left_chars = left.chars();
    let mut right_chars = right.chars();
    loop {
        match (left_chars.next(), right_chars.next()) {
            (Some(a), Some(b)) => {
                let cmp = char_primary_weight(a).cmp(&char_primary_weight(b));
                if cmp != Ordering::Equal {
                    return cmp;
                }
            }
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (None, None) => break,
        }
    }
    for (a, b) in left.chars().zip(right.chars()) {
        if a != b {
            let a_upper = a.is_ascii_uppercase();
            let b_upper = b.is_ascii_uppercase();
            if a_upper != b_upper {
                return a_upper.cmp(&b_upper);
            }
            return a.cmp(&b);
        }
    }
    Ordering::Equal
}

fn chinese_name(names: &TrilingualNames) -> Option<&str> {
    names
        .zhc
        .as_deref()
        .or(names.en.as_deref())
        .or(names.ja.as_deref())
}

fn content_name(data: &GameData, content_id: Option<i64>) -> Option<String> {
    let content_id = content_id?;
    if let Some(item) = data.items.iter().find(|row| row.id == content_id)
        && let Some(from_item) = chinese_name(&item.names)
    {
        return Some(from_item.to_owned());
    }
    data.magic
        .iter()
        .find(|row| row.id == content_id)
        .and_then(|magic| magic.name.clone())
}

fn map_display_name(map: &GameMap) -> String {
    let room = map.title.as_ref().and_then(chinese_name);
    let parts: Vec<&str> = [map.area_name.as_deref(), room]
        .into_iter()
        .flatten()
        .filter(|part| !js_trim(part).is_empty())
        .collect();
    if parts.is_empty() {
        format!("地图 {}", map.id)
    } else {
        parts.join("·")
    }
}

fn opened_of(flag_id: Option<i64>, opened: Option<&HashSet<i64>>) -> Option<bool> {
    let flag_id = flag_id?;
    let opened = opened?;
    Some(opened.contains(&flag_id))
}

fn chest_missable(profile: Option<&GameProfile>, area_id: Option<i64>) -> Option<bool> {
    let profile = profile?;
    let Some(area_id) = area_id else {
        return Some(false);
    };
    Some(
        profile
            .one_time_places
            .iter()
            .any(|place| place.area == area_id),
    )
}

fn missable_rule<'a>(
    profile: Option<&'a GameProfile>,
    book_id: Option<i64>,
    areas: &HashSet<i64>,
) -> Option<&'a MissableRule> {
    let profile = profile?;
    let book_id = book_id?;
    profile.bestiary_missables.iter().find(|rule| {
        rule.numbers.contains(&book_id) && rule.areas.iter().any(|area| areas.contains(area))
    })
}

fn chest_facts(
    data: &GameData,
    map: &GameMap,
    opened: Option<&HashSet<i64>>,
    profile: Option<&GameProfile>,
) -> Vec<ChestFact> {
    map.chests
        .iter()
        .filter_map(|chest| {
            let flag_id = chest.flag_id?;
            if chest.hidden {
                return None;
            }
            Some(ChestFact {
                reference: ChestReference {
                    map_id: map.id,
                    flag_id,
                    name: None,
                },
                content_name: content_name(data, Some(chest.content_id)),
                count: chest.content_num,
                opened: opened_of(Some(flag_id), opened),
                missable: chest_missable(profile, map.area_id),
            })
        })
        .collect()
}

fn hidden_item_facts(
    data: &GameData,
    map: &GameMap,
    opened: Option<&HashSet<i64>>,
) -> Vec<HiddenItemFact> {
    let mut unflagged: HashMap<CellTuple, usize> = HashMap::new();
    for item in &map.hidden_items {
        if item.flag_id.is_some() {
            continue;
        }
        *unflagged.entry(item.cell).or_insert(0) += 1;
    }
    map.hidden_items
        .iter()
        .map(|item| {
            let reference = if let Some(flag_id) = item.flag_id {
                HiddenItemReference {
                    map_id: map.id,
                    flag_id: Some(flag_id),
                    cell: None,
                    content_id: None,
                    name: None,
                }
            } else {
                let duplicate = unflagged.get(&item.cell).copied().unwrap_or(0) > 1;
                HiddenItemReference {
                    map_id: map.id,
                    flag_id: None,
                    cell: Some(item.cell),
                    content_id: duplicate.then_some(item.content_id),
                    name: None,
                }
            };
            HiddenItemFact {
                reference,
                content_name: content_name(data, Some(item.content_id)),
                count: item.content_num,
                opened: opened_of(item.flag_id, opened),
                script: item.script.clone(),
            }
        })
        .collect()
}

fn product_name(data: &GameData, item_id: Option<i64>, name: Option<&str>) -> String {
    if let Some(name) = name {
        return name.to_owned();
    }
    if let Some(resolved) = content_name(data, item_id) {
        return resolved;
    }
    match item_id {
        None => "未知商品".to_owned(),
        Some(id) => format!("道具 {id}"),
    }
}

fn shop_facts(data: &GameData, map: &GameMap) -> Vec<ShopFact> {
    // 11-11 live: a product group's areaName/kind can name another town (mithril weapons in a
    // wrong shop), so location comes only from the map files' clerks and room titles. The old
    // facts.ts chapter sheet already switched to this source; products still come from shopId.
    let mut shop_by_map: IndexMap<i64, &ShopDetails> = IndexMap::new();
    for shop in &data.shops {
        if shop.clerks.iter().any(|clerk| clerk.map_id == map.id) {
            shop_by_map.insert(shop.shop_id, shop);
        }
    }
    shop_by_map
        .into_values()
        .map(|shop| {
            let room = map.title.as_ref().and_then(chinese_name);
            let kind = room.or(shop.kind.as_deref()).unwrap_or("商店").to_owned();
            let products: Vec<ShopProductFact> = shop
                .products
                .iter()
                .map(|product| ShopProductFact {
                    item_id: product.item_id,
                    name: product_name(data, product.item_id, product.name.as_deref()),
                    price: product.price,
                })
                .collect();
            let clerks: Vec<ShopClerkFact> = shop
                .clerks
                .iter()
                .filter(|clerk| clerk.map_id == map.id)
                .map(|clerk| ShopClerkFact {
                    map_id: clerk.map_id,
                    cell: clerk.cell,
                    name: clerk.name.clone(),
                    reference: clerk.entity_id.map(|entity_id| NpcReference {
                        map_id: clerk.map_id,
                        file: clerk.file.clone(),
                        entity_id,
                        name: None,
                    }),
                })
                .collect();
            let inn =
                INN_NAME.is_match(&kind) || INN_NAME.is_match(shop.kind.as_deref().unwrap_or(""));
            ShopFact {
                reference: ShopReference {
                    shop_id: shop.shop_id,
                    name: None,
                },
                kind,
                inn,
                clerks,
                products,
            }
        })
        .collect()
}

fn save_point_facts(map: &GameMap) -> Vec<SavePointFact> {
    map.save_points
        .iter()
        .map(|point| SavePointFact {
            reference: SavePointReference {
                map_id: map.id,
                cell: point.cell,
                name: None,
            },
            name: point.name.clone(),
        })
        .collect()
}

fn restore_point_facts(map: &GameMap) -> Vec<RestorePointFact> {
    map.restore_points
        .iter()
        .map(|point| RestorePointFact {
            reference: RestorePointReference {
                map_id: map.id,
                cell: point.cell,
                name: None,
            },
            name: point.name.clone(),
        })
        .collect()
}

fn choice_option_text(
    choice_index: Option<i64>,
    choice_count: Option<i64>,
    messages: Option<&IndexMap<String, String>>,
) -> Option<String> {
    let choice_index = choice_index?;
    if choice_count != Some(2) {
        return None;
    }
    let messages = messages?;
    let idx = usize::try_from(choice_index).ok()?;
    let key = *YES_NO_MESSAGE_KEYS.get(idx)?;
    messages.get(key).cloned()
}

fn choice_options(option_count: i64, messages: Option<&IndexMap<String, String>>) -> Vec<String> {
    if option_count != 2 {
        return Vec::new();
    }
    let Some(messages) = messages else {
        return Vec::new();
    };
    let mut labels = Vec::with_capacity(YES_NO_MESSAGE_KEYS.len());
    for key in YES_NO_MESSAGE_KEYS {
        let Some(label) = messages.get(key) else {
            return Vec::new();
        };
        labels.push(label.clone());
    }
    labels
}

fn unique_npc_openers_by_door(openers: &[NpcDoorOpener]) -> IndexMap<String, &NpcDoorOpener> {
    let mut grouped: IndexMap<String, Vec<&NpcDoorOpener>> = IndexMap::new();
    for opener in openers {
        let key = format!(
            "{}:{},{}",
            opener.door.entity_id, opener.door.cell[0], opener.door.cell[1]
        );
        grouped.entry(key).or_default().push(opener);
    }
    let mut unique = IndexMap::new();
    for (key, group) in grouped {
        let Some(&first) = group.first() else {
            continue;
        };
        let agrees = group.iter().all(|entry| {
            entry.npc.entity_id == first.npc.entity_id
                && entry.script_id == first.script_id
                && entry.choice_index == first.choice_index
                && entry.choice_count == first.choice_count
        });
        if agrees {
            unique.insert(key, first);
        }
    }
    unique
}

fn door_npc_opener_fact(
    map_id: i64,
    opener: &NpcDoorOpener,
    messages: Option<&IndexMap<String, String>>,
) -> DoorNpcOpenerFact {
    DoorNpcOpenerFact {
        npc: NpcReference {
            map_id,
            file: opener.npc.file.clone(),
            entity_id: opener.npc.entity_id,
            name: None,
        },
        npc_name: opener.npc.name.clone(),
        npc_cell: opener.npc.cell,
        script_name: opener.script_name.clone(),
        choice_index: opener.choice_index,
        choice_count: opener.choice_count,
        choice_text: choice_option_text(opener.choice_index, opener.choice_count, messages),
    }
}

fn unique_strings<'a>(iter: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen: IndexSet<&'a str> = IndexSet::new();
    for value in iter {
        seen.insert(value);
    }
    seen.into_iter().map(str::to_owned).collect()
}

fn door_facts(
    data: &GameData,
    map: &GameMap,
    messages: Option<&IndexMap<String, String>>,
) -> Vec<DoorSwitchFact> {
    let mut groups: IndexMap<String, Vec<&MapDoorSwitch>> = IndexMap::new();
    for link in map.doors.as_deref().unwrap_or(&[]) {
        let entity_key = link
            .door
            .entity_id
            .map_or_else(|| "?".to_owned(), |id| id.to_string());
        let key = format!("{entity_key}:{},{}", link.door.cell[0], link.door.cell[1]);
        groups.entry(key).or_default().push(link);
    }
    let map_openers = npc_door_openers_for_map(data, map.id);
    let npc_openers = unique_npc_openers_by_door(&map_openers);

    let mut facts = Vec::new();
    let mut emitted = HashSet::new();
    for (key, links) in groups {
        let Some(&first) = links.first() else {
            continue;
        };
        emitted.insert(key.clone());
        let mut switches = HashSet::new();
        let mut switch_fact: Option<EventOrNpcReference> = None;
        let mut switch_name: Option<String> = None;
        let mut switch_cell: Option<CellTuple> = None;
        for link in &links {
            let Some(reference) = link.switch.as_ref() else {
                continue;
            };
            switches.insert(format!("{}#{}", reference.file, reference.entity_id));
            let event = map.events.iter().find(|row| {
                row.file == reference.file
                    && row.entity_id == Some(reference.entity_id)
                    && row.cell == Some(reference.cell)
            });
            if let Some(event) = event {
                switch_fact = Some(EventOrNpcReference::Event(EventReference {
                    map_id: map.id,
                    file: event.file.clone(),
                    entity_id: reference.entity_id,
                    name: None,
                }));
                switch_name = Some(event.name.clone());
                switch_cell = Some(reference.cell);
            }
        }
        let scripts = unique_strings(links.iter().map(|link| link.script_name.as_str()));
        let is_self = links.iter().all(|link| link.is_self);
        let door = DoorTargetFact {
            entity_id: first.door.entity_id,
            cell: first.door.cell,
            name: first.door.name.clone(),
        };
        let unique = links.iter().all(|link| link.switch.is_some())
            && switches.len() == 1
            && switch_fact.is_some();
        if unique {
            facts.push(DoorSwitchFact {
                door,
                switch: switch_fact,
                switch_name,
                switch_cell,
                scripts,
                is_self,
                npc_opener: None,
            });
            continue;
        }
        if let Some(&opener) = npc_openers.get(&key) {
            let npc_opener = door_npc_opener_fact(map.id, opener, messages);
            facts.push(DoorSwitchFact {
                door,
                switch: Some(EventOrNpcReference::Npc(npc_opener.npc.clone())),
                switch_name: Some(npc_opener.npc_name.clone()),
                switch_cell: Some(npc_opener.npc_cell),
                scripts,
                is_self,
                npc_opener: Some(npc_opener),
            });
            continue;
        }
        facts.push(DoorSwitchFact {
            door,
            switch: None,
            switch_name: None,
            switch_cell: None,
            scripts,
            is_self,
            npc_opener: None,
        });
    }
    for (key, opener) in npc_openers {
        if emitted.contains(&key) {
            continue;
        }
        let npc_opener = door_npc_opener_fact(map.id, opener, messages);
        facts.push(DoorSwitchFact {
            door: DoorTargetFact {
                entity_id: Some(opener.door.entity_id),
                cell: opener.door.cell,
                name: opener.door.name.clone(),
            },
            switch: Some(EventOrNpcReference::Npc(npc_opener.npc.clone())),
            switch_name: Some(npc_opener.npc_name.clone()),
            switch_cell: Some(npc_opener.npc_cell),
            scripts: vec![opener.script_name.clone()],
            is_self: false,
            npc_opener: Some(npc_opener),
        });
    }
    facts
}

fn map_facts(
    data: &GameData,
    map: &GameMap,
    opened: Option<&HashSet<i64>>,
    profile: Option<&GameProfile>,
    messages: Option<&IndexMap<String, String>>,
) -> ChapterMapFacts {
    let room = map.title.as_ref().and_then(chinese_name).map(str::to_owned);
    ChapterMapFacts {
        reference: MapReference {
            map_id: map.id,
            name: None,
        },
        name: map_display_name(map),
        area_name: map.area_name.clone(),
        room_title: room,
        chests: chest_facts(data, map, opened, profile),
        hidden_items: hidden_item_facts(data, map, opened),
        shops: shop_facts(data, map),
        save_points: save_point_facts(map),
        restore_points: restore_point_facts(map),
        doors: door_facts(data, map, messages),
    }
}

/// Only the map's own `monster_set_id` rows. "area" rows are world-map grid cells whose `areaId`
/// is `encount_area.csv`'s id, not `map.csv`'s area id; joining them by map area put the sea table
/// on Tule village and the meteor cave (11-23 task 62). World-map encounters stay out until the
/// cell-to-area mapping is implemented, so the sheet says the world map's area is unknown.
fn encounter_rows_for(data: &GameData, map: &GameMap) -> Vec<EncounterRow> {
    encounters_for_map(data, map.id).values
}

/// Task 69: for each monster the chapter already lists, find world-map areas that can roll it.
/// A representative cell is chosen per (grid number, foot) once, so the sheet never prints a
/// cell whose terrain selects a different `footNN` column. One area is listed once even when
/// several of its feet (or several parties) contain the same monster.
fn world_encounter_sites(data: &GameData) -> HashMap<i64, Vec<WorldEncounterSiteFact>> {
    let mut found: HashMap<i64, Vec<WorldEncounterSiteFact>> = HashMap::new();
    let world = &data.world_encounters;
    if world.areas.is_empty() {
        return found;
    }
    let mut cells: HashMap<(i64, i64), (i64, CellTuple)> = HashMap::new();
    for mapping in world.maps.values() {
        let Some(grid) = world.grids.get(&mapping.grid_id) else {
            continue;
        };
        for y in 0..mapping.height {
            for x in 0..mapping.width {
                let Some(index) = y
                    .checked_mul(mapping.width)
                    .and_then(|row| row.checked_add(x))
                    .and_then(|idx| usize::try_from(idx).ok())
                else {
                    continue;
                };
                let grid_number = grid.cells.get(index).copied().unwrap_or(0);
                let foot = mapping.feet.get(index).copied().unwrap_or(0);
                if grid_number <= 0 || foot <= 0 {
                    continue;
                }
                cells
                    .entry((grid_number, foot))
                    .or_insert((mapping.map_id, [x, y]));
            }
        }
    }
    for area in world.areas.values() {
        for foot in &area.feet {
            let Some(&(map_id, cell)) = cells.get(&(area.grid_number, foot.foot)) else {
                continue;
            };
            for group in &foot.groups {
                for &monster_id in &group.monster_ids {
                    let list = found.entry(monster_id).or_default();
                    if list.iter().any(|site| site.area_id == area.id) {
                        continue;
                    }
                    list.push(WorldEncounterSiteFact {
                        map_id,
                        area_id: area.id,
                        grid_number: area.grid_number,
                        foot: foot.foot,
                        cell,
                    });
                }
            }
        }
    }
    for list in found.values_mut() {
        list.sort_by_key(|site| site.area_id);
    }
    found
}

fn guide_blue_magic(guide: Option<&Guide>) -> HashMap<i64, Vec<String>> {
    let mut found: HashMap<i64, IndexSet<String>> = HashMap::new();
    for table in steam_area_tables(guide) {
        for monster in table.monsters {
            if monster.blue_magic.is_empty() {
                continue;
            }
            let names = found.entry(monster.book).or_default();
            for name in monster.blue_magic {
                names.insert(name);
            }
        }
    }
    found
        .into_iter()
        .map(|(book, names)| (book, names.into_iter().collect()))
        .collect()
}

struct MonsterAccum {
    maps: BTreeSet<i64>,
    groups: BTreeSet<i64>,
    areas: HashSet<i64>,
}

fn monster_facts(
    data: &GameData,
    guide: Option<&Guide>,
    maps: &[&GameMap],
    profile: Option<&GameProfile>,
) -> Vec<MonsterFact> {
    let blue_by_guide = guide_blue_magic(guide);
    let world_sites = world_encounter_sites(data);
    let mut by_monster: IndexMap<i64, MonsterAccum> = IndexMap::new();
    for map in maps {
        for row in encounter_rows_for(data, map) {
            for monster_id in row.monster_ids {
                let entry = by_monster
                    .entry(monster_id)
                    .or_insert_with(|| MonsterAccum {
                        maps: BTreeSet::new(),
                        groups: BTreeSet::new(),
                        areas: HashSet::new(),
                    });
                entry.maps.insert(map.id);
                entry.groups.insert(row.group_id);
                if let Some(area_id) = map.area_id {
                    entry.areas.insert(area_id);
                }
            }
        }
    }
    let mut facts: Vec<MonsterFact> = by_monster
        .into_iter()
        .map(|(monster_id, entry)| {
            let monster = data.monsters.iter().find(|row| row.id == monster_id);
            let book_id = monster.and_then(|row| row.book_id);
            let data_blue: Option<Vec<String>> = monster.and_then(|row| {
                row.moves.as_ref().map(|moves| {
                    let mut names: IndexSet<String> = IndexSet::new();
                    for mv in moves {
                        if mv.blue_magic == Some(true)
                            && let Some(name) = mv.name.as_ref()
                        {
                            names.insert(name.clone());
                        }
                    }
                    names.into_iter().collect()
                })
            });
            let guide_blue = book_id
                .and_then(|book| blue_by_guide.get(&book))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let blue_magic = if let Some(names) = data_blue {
                Some(MonsterBlueMagicFact {
                    names,
                    source: BlueMagicSource::Data,
                })
            } else if !guide_blue.is_empty() {
                Some(MonsterBlueMagicFact {
                    names: guide_blue.to_vec(),
                    source: BlueMagicSource::Guide,
                })
            } else {
                None
            };
            let missable =
                profile.map(|prof| missable_rule(Some(prof), book_id, &entry.areas).is_some());
            MonsterFact {
                monster_id,
                book_id,
                name: monster
                    .and_then(|row| row.name.clone())
                    .unwrap_or_else(|| format!("怪物 {monster_id}")),
                maps: entry.maps.into_iter().collect(),
                group_ids: entry.groups.into_iter().collect(),
                blue_magic,
                missable,
                boss: monster.and_then(|row| row.boss),
                world_encounters: world_sites.get(&monster_id).cloned().unwrap_or_default(),
            }
        })
        .collect();
    facts.sort_by(|left, right| {
        left.book_id
            .unwrap_or(i64::MAX)
            .cmp(&right.book_id.unwrap_or(i64::MAX))
            .then_with(|| locale_compare(&left.name, &right.name))
    });
    facts
}

fn reference_for_node(data: &GameData, node: &EventNode) -> Option<EventOrNpcReference> {
    let entity_id = node.entity_id?;
    match node.object_kind {
        BoundObjectKind::Event => {
            let layer = node.layer.as_deref()?;
            Some(EventOrNpcReference::Event(EventReference {
                map_id: node.map_id,
                file: format!("{layer}.json"),
                entity_id,
                name: None,
            }))
        }
        BoundObjectKind::Npc => {
            let npc = data
                .maps
                .iter()
                .find(|map| map.id == node.map_id)?
                .npcs
                .iter()
                .find(|row| row.entity_id == Some(entity_id))?;
            Some(EventOrNpcReference::Npc(NpcReference {
                map_id: node.map_id,
                file: npc.file.clone(),
                entity_id,
                name: None,
            }))
        }
        BoundObjectKind::Exit => None,
    }
}

fn preceding_message_key(
    effects: &[EventEffect],
    choice_index: usize,
    script_name: &str,
) -> Option<String> {
    let before = &effects[..choice_index];
    if let Some(key) = before.iter().rev().find_map(|candidate| {
        if candidate.script_name == script_name
            && let ScriptEffectPayload::Message { key, .. } = &candidate.effect.payload
        {
            Some(key.clone())
        } else {
            None
        }
    }) {
        return Some(key);
    }
    before.iter().rev().find_map(|candidate| {
        if let ScriptEffectPayload::Message { key, .. } = &candidate.effect.payload {
            Some(key.clone())
        } else {
            None
        }
    })
}

fn selection_index_of(operand: &ValueOperand) -> i64 {
    match operand {
        ValueOperand::State {
            state_kind: StateKind::Selection,
            index,
            ..
        } => *index,
        _ => -1,
    }
}

fn max_selection_index_memo(path: &PathCondition, memo: &mut HashMap<*const PathNode, i64>) -> i64 {
    let ptr = path.as_ptr();
    if let Some(&cached) = memo.get(&ptr) {
        return cached;
    }
    let result = match path.node() {
        PathNode::Always | PathNode::Unknown { .. } => -1,
        PathNode::Not { value } => max_selection_index_memo(value, memo),
        PathNode::All { values } | PathNode::Any { values } => {
            values.iter().fold(-1, |best, value| {
                best.max(max_selection_index_memo(value, memo))
            })
        }
        PathNode::Atom { condition } => match condition {
            Condition::Comparison { left, right, .. } => {
                selection_index_of(left).max(selection_index_of(right))
            }
            _ => -1,
        },
    };
    if matches!(
        path.node(),
        PathNode::Not { .. } | PathNode::All { .. } | PathNode::Any { .. }
    ) {
        memo.insert(ptr, result);
    }
    result
}

fn question_round_of(path: &PathCondition) -> i64 {
    let mut memo = HashMap::new();
    max_selection_index_memo(path, &mut memo) + 1
}

struct CollectedChoiceQuestion {
    script_name: String,
    instruction_index: usize,
    question: ChoiceQuestionFact,
}

/// Step/confirm events with one or more `Select` instructions (same script, intra-script `Call`,
/// or inlined continuations). Questions are grouped under each event ordered by round, then
/// script name and instruction index; pass `map_ids: None` to scan every map in the graph.
pub fn choice_event_facts(
    data: &GameData,
    nodes: &[EventNode],
    map_ids: Option<&HashSet<i64>>,
    messages: Option<&IndexMap<String, String>>,
) -> Vec<ChoiceEventFact> {
    let mut found = Vec::new();
    for node in nodes {
        if let Some(allowed) = map_ids
            && !allowed.contains(&node.map_id)
        {
            continue;
        }
        let map = data
            .maps
            .iter()
            .find(|candidate| candidate.id == node.map_id);
        let object = map.and_then(|m| {
            m.events.iter().find(|candidate| {
                candidate.entity_id == node.entity_id
                    && candidate.layer == node.layer
                    && candidate.cell == node.cell
            })
        });
        let trigger = if node.object_kind == BoundObjectKind::Npc {
            TriggerMode::Confirm
        } else if let Some(object) = object {
            trigger_mode_of(object)
        } else {
            TriggerMode::Unknown
        };
        let choice_trigger = match trigger {
            TriggerMode::Step => ChoiceTrigger::Step,
            TriggerMode::Confirm => ChoiceTrigger::Confirm,
            TriggerMode::Auto | TriggerMode::Unknown => continue,
        };
        let mut collected = Vec::new();
        for (index, entry) in node.effects.iter().enumerate() {
            let ScriptEffectPayload::Choice { mode, .. } = &entry.effect.payload else {
                continue;
            };
            let question_key = preceding_message_key(&node.effects, index, &entry.script_name);
            let option_count = match *mode {
                None | Some(0) => 2,
                Some(count) => count,
            };
            let question = question_key
                .as_deref()
                .and_then(|key| messages.and_then(|table| table.get(key).cloned()));
            collected.push(CollectedChoiceQuestion {
                script_name: entry.script_name.clone(),
                instruction_index: entry.instruction_index,
                question: ChoiceQuestionFact {
                    round: question_round_of(&entry.path),
                    question_key,
                    question,
                    option_count,
                    options: choice_options(option_count, messages),
                },
            });
        }
        if collected.is_empty() {
            continue;
        }
        collected.sort_by(|left, right| {
            left.question
                .round
                .cmp(&right.question.round)
                .then_with(|| locale_compare(&left.script_name, &right.script_name))
                .then_with(|| left.instruction_index.cmp(&right.instruction_index))
        });
        let questions: Vec<ChoiceQuestionFact> =
            collected.into_iter().map(|entry| entry.question).collect();
        let reference = if node.object_kind != BoundObjectKind::Npc
            && let Some(object) = object
            && let Some(entity_id) = node.entity_id
        {
            Some(EventOrNpcReference::Event(EventReference {
                map_id: node.map_id,
                file: object.file.clone(),
                entity_id,
                name: None,
            }))
        } else {
            reference_for_node(data, node)
        };
        found.push(ChoiceEventFact {
            reference,
            map_id: node.map_id,
            script_name: node.script_name.clone(),
            event_name: node.object_name.clone(),
            trigger: choice_trigger,
            questions,
        });
    }
    found
}

fn dedupe_writes(writes: &[&EventFlagWrite]) -> Vec<StoryFlagWriteFact> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for write in writes {
        let key = format!(
            "{}[{}]={}",
            write.flag,
            write.index,
            if write.value { 1 } else { 0 }
        );
        if seen.insert(key) {
            out.push(StoryFlagWriteFact {
                flag: write.flag.clone(),
                index: write.index,
                value: write.value,
            });
        }
    }
    out
}

fn operand_text(operand: &ValueOperand) -> String {
    match operand {
        ValueOperand::Immediate { value } => value.to_string(),
        ValueOperand::State { name, index, .. } => format!("{name}[{index}]"),
        ValueOperand::Unknown { name } => name.clone(),
    }
}

fn item_operation_label(operation: ItemOperation) -> &'static str {
    match operation {
        ItemOperation::Get => "获得",
        ItemOperation::Treasure => "宝箱",
        ItemOperation::Use => "使用",
        ItemOperation::Remove => "失去",
    }
}

fn effect_text(data: &GameData, effect: &ScriptEffect) -> Option<String> {
    match &effect.payload {
        ScriptEffectPayload::FlagWrite { flag, value } => Some(format!(
            "写旗标 {}={}",
            operand_text(flag),
            if *value { 1 } else { 0 }
        )),
        ScriptEffectPayload::Battle { group, boss, .. } => Some(format!(
            "{} 组{}",
            if *boss { "首领战" } else { "战斗" },
            group.map_or_else(|| "?".to_owned(), |id| id.to_string())
        )),
        ScriptEffectPayload::Item {
            operation,
            item_id,
            quantity,
        } => {
            let op = item_operation_label(*operation);
            let item_label = content_name(data, *item_id).unwrap_or_else(|| {
                format!(
                    "道具 {}",
                    item_id.map_or_else(|| "?".to_owned(), |id| id.to_string())
                )
            });
            let qty = quantity.map_or_else(String::new, |q| format!(" x{q}"));
            Some(format!("{op} {item_label}{qty}"))
        }
        ScriptEffectPayload::MapChange { map_id, .. } => Some(format!(
            "换图到 {}",
            map_id.map_or_else(|| "?".to_owned(), |id| id.to_string())
        )),
        ScriptEffectPayload::SysCall { meaning, .. } => match meaning {
            SysCallMeaning::JobUnlock { .. } => Some("开放职业".to_owned()),
            SysCallMeaning::Vehicle {
                operation: VehicleOperation::Mount,
                ..
            } => Some("骑乘交通工具".to_owned()),
            _ => None,
        },
        ScriptEffectPayload::StateChange { operation, .. } => match operation.as_str() {
            "SetVehicle" => Some("设置交通工具".to_owned()),
            "OnTheVehicle" => Some("骑乘交通工具".to_owned()),
            "LoseVehicle" => Some("停用交通工具".to_owned()),
            _ => None,
        },
        ScriptEffectPayload::Choice { .. } => Some("剧情选项".to_owned()),
        ScriptEffectPayload::Timer { script, .. } => {
            script.as_ref().map(|name| format!("计时器接续 {name}"))
        }
        ScriptEffectPayload::ScriptChange { script, .. } => {
            script.as_ref().map(|name| format!("改脚本 {name}"))
        }
        _ => None,
    }
}

fn story_trigger(data: &GameData, node: &EventNode) -> TriggerMode {
    if node.object_kind == BoundObjectKind::Npc {
        return TriggerMode::Confirm;
    }
    let object = data
        .maps
        .iter()
        .find(|map| map.id == node.map_id)
        .and_then(|map| {
            map.events.iter().find(|candidate| {
                candidate.entity_id == node.entity_id
                    && candidate.layer == node.layer
                    && candidate.cell == node.cell
            })
        });
    object.map_or(TriggerMode::Unknown, trigger_mode_of)
}

struct OrderedStoryFact {
    order: i64,
    fact: StoryEventFact,
}

fn story_facts(
    data: &GameData,
    nodes: &[EventNode],
    flag_range: ChapterFlagRange,
) -> Vec<StoryEventFact> {
    let mut selected = Vec::new();
    let mut seen = HashSet::new();
    for node in nodes {
        let story_writes: Vec<&EventFlagWrite> = node
            .writes
            .iter()
            .filter(|write| {
                write.flag == STORY_FLAG
                    && write.value
                    && write.index >= flag_range.start
                    && write.index < flag_range.end_exclusive
            })
            .collect();
        if story_writes.is_empty() {
            continue;
        }
        let flags = dedupe_writes(&story_writes);
        let flag_indices = flags
            .iter()
            .map(|write| write.index.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let key = format!("{}|{}|{flag_indices}", node.map_id, node.object_name);
        if !seen.insert(key) {
            continue;
        }
        let mut effect_set: IndexSet<String> = IndexSet::new();
        for entry in &node.effects {
            if let Some(text) = effect_text(data, &entry.effect) {
                effect_set.insert(text);
            }
        }
        let effects: Vec<String> = effect_set.into_iter().collect();
        let mut prerequisites = Vec::new();
        prerequisites.push(simplify_path(&node.availability));
        for entry in &node.effects {
            if matches!(entry.effect.payload, ScriptEffectPayload::FlagWrite { .. }) {
                prerequisites.push(simplify_path(&entry.path));
            }
        }
        let all_write_refs: Vec<&EventFlagWrite> = node.writes.iter().collect();
        let order = story_writes
            .iter()
            .map(|write| write.index)
            .min()
            .unwrap_or(flag_range.start);
        selected.push(OrderedStoryFact {
            order,
            fact: StoryEventFact {
                reference: reference_for_node(data, node),
                map_id: node.map_id,
                event_name: node.object_name.clone(),
                object_kind: node.object_kind,
                trigger: story_trigger(data, node),
                flags,
                all_writes: dedupe_writes(&all_write_refs),
                prerequisites,
                effects,
            },
        });
    }
    selected.sort_by(|left, right| {
        left.order
            .cmp(&right.order)
            .then_with(|| left.fact.map_id.cmp(&right.fact.map_id))
            .then_with(|| locale_compare(&left.fact.event_name, &right.fact.event_name))
    });
    selected.into_iter().map(|entry| entry.fact).collect()
}

fn nearby_save_points(map_facts: &[ChapterMapFacts], boss_map_id: i64) -> Vec<SavePointFact> {
    let Some(index) = map_facts
        .iter()
        .position(|map| map.reference.map_id == boss_map_id)
    else {
        return Vec::new();
    };
    if !map_facts[index].save_points.is_empty() {
        return map_facts[index].save_points.clone();
    }
    for before in (0..index).rev() {
        if !map_facts[before].save_points.is_empty() {
            return map_facts[before].save_points.clone();
        }
    }
    Vec::new()
}

/// The group's real monster ids and names. `boss_group_by_id` includes groups that exist only in
/// an `EncountBoss` script; without a graph the terrain/event lists are still read by
/// `encounter_group_by_id`. A missing or inconsistent group leaves both lists empty (unknown).
fn group_facts(
    data: &GameData,
    group_id: i64,
    graph: Option<&FlagGraph>,
) -> (Vec<i64>, Vec<String>) {
    let result = match graph {
        None => encounter_group_by_id(data, group_id, None),
        Some(flag_graph) => boss_group_by_id(data, group_id, Some(flag_graph)),
    };
    let Some(group) = result.value else {
        return (Vec::new(), Vec::new());
    };
    let names: Vec<String> = group
        .monster_ids
        .iter()
        .enumerate()
        .map(|(index, &id)| {
            group
                .monster_names
                .as_deref()
                .and_then(|ns| ns.get(index))
                .and_then(|name| name.as_deref())
                .or_else(|| {
                    data.monsters
                        .iter()
                        .find(|row| row.id == id)
                        .and_then(|row| row.name.as_deref())
                })
                .map(str::to_owned)
                .unwrap_or_else(|| format!("怪物 {id}"))
        })
        .collect();
    (group.monster_ids, names)
}

fn boss_guide_note(
    data: &GameData,
    guide: Option<&Guide>,
    monster_ids: &[i64],
) -> Option<(String, String)> {
    let guide = guide?;
    for &monster_id in monster_ids {
        let Some(book_id) = data
            .monsters
            .iter()
            .find(|row| row.id == monster_id)
            .and_then(|row| row.book_id)
        else {
            continue;
        };
        let note = guide.monster_note(book_id, 300);
        if !note.is_empty() {
            let source = guide
                .sources
                .get("walkthrough")
                .cloned()
                .unwrap_or_else(|| "攻略".to_owned());
            return Some((note, source));
        }
    }
    None
}

/// 11-11 live: a boss row could lack its guide number, and the bestiary was not a reliable
/// "defeated" marker. This sheet does not mark bosses defeated at all: save progress is not an
/// input, while the story-flag order tells the model which fight comes next. The old
/// `markDefeatedBosses`/`bossStoryFlagDefeated` code is therefore not migrated.
fn boss_facts(
    data: &GameData,
    guide: Option<&Guide>,
    nodes: &[EventNode],
    map_ids: &HashSet<i64>,
    maps: &[ChapterMapFacts],
    flag_range: Option<ChapterFlagRange>,
    graph: Option<&FlagGraph>,
) -> Vec<BossFact> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for node in nodes {
        if !map_ids.contains(&node.map_id) {
            continue;
        }
        let Some(flag_range) = flag_range else {
            continue;
        };
        let in_window = node.writes.iter().any(|write| {
            write.flag == STORY_FLAG
                && write.value
                && write.index >= flag_range.start
                && write.index < flag_range.end_exclusive
        });
        if !in_window {
            continue;
        }
        for entry in &node.effects {
            let ScriptEffectPayload::Battle {
                group: Some(group_id),
                boss: true,
                ..
            } = &entry.effect.payload
            else {
                continue;
            };
            let group_id = *group_id;
            let key = format!("{}|{group_id}", node.id);
            if !seen.insert(key) {
                continue;
            }
            let (monster_ids, monster_names) = group_facts(data, group_id, graph);
            let guide_note = boss_guide_note(data, guide, &monster_ids);
            found.push(BossFact {
                reference: BossReference {
                    group_id,
                    name: None,
                },
                map_id: node.map_id,
                event: reference_for_node(data, node),
                event_name: node.object_name.clone(),
                monster_ids,
                monster_names,
                availability: simplify_path(&node.availability),
                trigger: simplify_path(&entry.path),
                nearby_save_points: nearby_save_points(maps, node.map_id),
                guide_note: guide_note.as_ref().map(|(text, _)| text.clone()),
                guide_source: guide_note.map(|(_, source)| source),
            });
        }
    }
    found.sort_by(|left, right| {
        left.map_id
            .cmp(&right.map_id)
            .then_with(|| left.reference.group_id.cmp(&right.reference.group_id))
    });
    found
}

/// Build the sheet. Missing guide or missing flags degrade to fewer facts with a Chinese note;
/// they never make the builder fail or invent a map/flag.
pub fn build_chapter_facts(input: &BuildChapterFactsInput<'_>) -> Result<ChapterFacts, FactsError> {
    let data = input.data;
    let guide = input.guide;
    let aliases = input.aliases;
    let nodes = input.nodes;
    let range = input.range;
    let opened = input.opened_treasure_flags;
    let graph = input.graph;
    let profile = input.profile;

    let selection = select_chapter_maps(&SelectChapterMapsInput {
        data,
        guide,
        aliases,
        nodes,
        chapter: range.chapter,
        flag_range: input.flag_range,
    })?;

    let maps_by_id: HashMap<i64, &GameMap> = data.maps.iter().map(|map| (map.id, map)).collect();
    let maps: Vec<ChapterMapFacts> = selection
        .map_ids
        .iter()
        .filter_map(|map_id| {
            maps_by_id
                .get(map_id)
                .map(|&map| map_facts(data, map, opened, profile, input.messages))
        })
        .collect();
    let selected_maps: Vec<&GameMap> = maps
        .iter()
        .filter_map(|fact| maps_by_id.get(&fact.reference.map_id).copied())
        .collect();
    let map_id_set: HashSet<i64> = selection.map_ids.iter().copied().collect();
    let story = selection
        .flag_range
        .map(|flag_range| story_facts(data, nodes, flag_range))
        .unwrap_or_default();
    let choices = choice_event_facts(data, nodes, Some(&map_id_set), input.messages);
    let completion_candidates: Vec<StoryEventFact> = story
        .iter()
        .filter(|event| {
            event
                .reference
                .as_ref()
                .is_some_and(EventOrNpcReference::is_event)
        })
        .cloned()
        .collect();
    let bosses = boss_facts(
        data,
        guide,
        nodes,
        &map_id_set,
        &maps,
        selection.flag_range,
        graph,
    );
    let monsters = monster_facts(data, guide, &selected_maps, profile);

    let mut notes = selection.notes;
    // 11-23 task 69: world-map cells now resolve through encount_grid + footNN, so the sheet
    // lists real areas on each monster instead of saying the world-map area is unknown.
    if selected_maps
        .iter()
        .any(|map| map.area_type.as_deref() == Some("0"))
        && data.world_encounters.areas.is_empty()
    {
        notes.push("没有世界地图遇敌格数据，事实单不列世界地图遇敌。".to_owned());
    }
    if profile.is_none() && input.profile_message.is_none() {
        notes.push("没有读到作品档案，会不会错过写未知；一次性宝箱地点也不判断。".to_owned());
    }
    if let Some(profile_message) = input.profile_message {
        notes.push(profile_message.to_owned());
    }
    if guide.is_none() {
        notes.push("攻略缓存缺失，首领打法提示和攻略青魔法不会出现。".to_owned());
    }
    if monsters.iter().any(|monster| monster.blue_magic.is_none()) {
        notes.push(
            "部分怪物没有招式数据，青魔法写未知；攻略表里的 BM 名字不能当 contentId 用。"
                .to_owned(),
        );
    }
    if maps.is_empty() {
        notes.push("本章没有可选地图，事实单仍按结构输出。".to_owned());
    }

    Ok(ChapterFacts {
        game: input.game.to_owned(),
        chapter: range.chapter,
        from: range.from,
        to: range.to,
        title: chapter_title(range, guide),
        guide_available: guide.is_some(),
        flag_range: selection.flag_range,
        maps,
        story,
        choices,
        completion_candidates,
        bosses,
        monsters,
        notes,
    })
}
