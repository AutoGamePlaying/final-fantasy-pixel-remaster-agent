//! Decide which maps one chapter covers.
//!
//! Corresponds to `src/planner/facts/select.ts` (`docs/rust-plan.md` §2). The chapter table is
//! defined by walkthrough sections, so the guide supplies only the chapter's boundary sections and
//! the area names they mention; the event flag graph supplies every map where a story flag in the
//! chapter's window is written. Game data remains the source of truth: area ids, map ids and flag
//! writes all come from it.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use ffpr_data::{EventNode, GameData, GameMap};
use regex::Regex;

use crate::chapters::{chapter_by_number, chapter_range_sections};
use crate::guide::{Guide, GuideAliasTable, is_place};

use super::FactsError;
use super::types::ChapterFlagRange;

/// Selected maps, story-flag window, guide-seeded areas, and diagnostic notes for one chapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChapterMapSelection {
    pub map_ids: Vec<i64>,
    pub flag_range: Option<ChapterFlagRange>,
    pub seed_area_ids: Vec<i64>,
    pub notes: Vec<String>,
}

/// Inputs for [`select_chapter_maps`].
pub struct SelectChapterMapsInput<'a> {
    pub data: &'a GameData,
    pub guide: Option<&'a Guide>,
    pub aliases: &'a GuideAliasTable,
    pub nodes: &'a [EventNode],
    pub chapter: i64,
    /// Caller-supplied story window; lets a guide-less call still list flag-graph maps.
    pub flag_range: Option<ChapterFlagRange>,
}

/// Story progress uses this flag bank in FF5; other banks carry counters and side flags.
const STORY_FLAG: &str = "ScenarioFlag1";
/// A jump larger than this between story flags is an optional/side branch, not chapter progress.
const STORY_GAP: i64 = 10;

// Static regexes are compile-time constants and cannot fail to compile.
static NORMALIZE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\s\u{feff}'’`\-_:：·・.,，!?！？()（）\[\]【】]+").expect("valid static regex")
});

static PLACE_SPLIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+(?:and|&)\s+|\s+-\s+").expect("valid static regex"));

fn normalize(value: &str) -> String {
    let lower = value.to_lowercase();
    NORMALIZE_RE.replace_all(&lower, "").into_owned()
}

struct AreaMatcher {
    alias_areas: HashMap<String, HashSet<i64>>,
    area_names: HashMap<String, HashSet<i64>>,
}

fn area_matcher(data: &GameData, aliases: &GuideAliasTable) -> AreaMatcher {
    let mut area_names: HashMap<String, HashSet<i64>> = HashMap::new();
    for map in &data.maps {
        let (Some(area_id), Some(area_name)) = (map.area_id, map.area_name.as_deref()) else {
            continue;
        };
        let key = normalize(area_name);
        if key.is_empty() {
            continue;
        }
        area_names.entry(key).or_default().insert(area_id);
    }

    let areas_for_value = |value: &str| -> HashSet<i64> {
        let key = normalize(value);
        let mut out = HashSet::new();
        if key.is_empty() {
            return out;
        }
        if let Some(exact) = area_names.get(&key) {
            out.extend(exact.iter().copied());
        }
        if key.encode_utf16().count() >= 3 {
            for (name, areas) in &area_names {
                if name.starts_with(&key) {
                    out.extend(areas.iter().copied());
                }
            }
        }
        out
    };

    let mut alias_areas: HashMap<String, HashSet<i64>> = HashMap::new();
    for (title, values) in aliases {
        let mut out = HashSet::new();
        for value in values {
            out.extend(areas_for_value(value));
        }
        alias_areas.insert(normalize(title), out);
    }

    AreaMatcher {
        alias_areas,
        area_names,
    }
}

fn place_areas(place: &str, matcher: &AreaMatcher) -> HashSet<i64> {
    let mut segments = Vec::new();
    segments.push(place);
    segments.extend(PLACE_SPLIT_RE.split(place));
    for segment in segments {
        let key = normalize(segment);
        if let Some(alias) = matcher.alias_areas.get(&key)
            && !alias.is_empty()
        {
            return alias.clone();
        }
        if let Some(area) = matcher.area_names.get(&key)
            && !area.is_empty()
        {
            return area.clone();
        }
    }
    HashSet::new()
}

/// Area ids named by one walkthrough section's title and its place headings.
pub fn section_area_ids(
    data: &GameData,
    guide: Option<&Guide>,
    aliases: &GuideAliasTable,
    section_index: i64,
) -> Vec<i64> {
    let Some(guide) = guide else {
        return Vec::new();
    };
    let Some(idx) = usize::try_from(section_index).ok() else {
        return Vec::new();
    };
    let Some(section) = guide.walkthrough.get(idx) else {
        return Vec::new();
    };
    let matcher = area_matcher(data, aliases);
    let skip: HashSet<String> = guide.bestiary.values().cloned().collect();
    let mut places: HashSet<&str> = HashSet::new();
    places.insert(section.title.as_str());
    for line in section.text.split('\n') {
        if is_place(line, &skip) {
            places.insert(line);
        }
    }
    let mut areas = BTreeSet::new();
    for place in places {
        areas.extend(place_areas(place, &matcher));
    }
    areas.into_iter().collect()
}

fn maps_in_areas<'a>(data: &'a GameData, area_ids: &HashSet<i64>) -> Vec<&'a GameMap> {
    data.maps
        .iter()
        .filter(|map| map.area_id.is_some_and(|id| area_ids.contains(&id)))
        .collect()
}

fn story_indices(nodes: &[EventNode], map_ids: &HashSet<i64>) -> Vec<i64> {
    let mut found = BTreeSet::new();
    for node in nodes {
        if !map_ids.contains(&node.map_id) {
            continue;
        }
        for write in &node.writes {
            if write.flag == STORY_FLAG && write.value {
                found.insert(write.index);
            }
        }
    }
    found.into_iter().collect()
}

fn cluster_max(indices: &[i64], start: i64) -> Option<i64> {
    let mut previous: Option<i64> = None;
    for &index in indices {
        if index < start {
            continue;
        }
        let Some(prev) = previous else {
            previous = Some(index);
            continue;
        };
        if index - prev > STORY_GAP {
            break;
        }
        previous = Some(index);
    }
    previous
}

/// The chapter's story-flag window. The first flag is the previous chapter's exclusive end; the
/// end is the smallest story flag of the next chapter's first section that comes after this
/// chapter's last-section cluster. The guide's section range decides those two sections, but the
/// flags themselves are read from the event graph. `None` when the guide is missing or too short.
pub fn chapter_flag_range(
    chapter: i64,
    data: &GameData,
    guide: Option<&Guide>,
    aliases: &GuideAliasTable,
    nodes: &[EventNode],
) -> Option<ChapterFlagRange> {
    let range = chapter_by_number(chapter)?;
    let guide = guide?;
    for index in chapter_range_sections(range) {
        let idx = usize::try_from(index).ok()?;
        guide.walkthrough.get(idx)?;
    }
    let start = if chapter == 1 {
        1
    } else {
        chapter_flag_range(chapter - 1, data, Some(guide), aliases, nodes)
            .map_or(1, |prev| prev.end_exclusive)
    };
    let last_areas: HashSet<i64> = section_area_ids(data, Some(guide), aliases, range.to)
        .into_iter()
        .collect();
    if last_areas.is_empty() {
        return Some(ChapterFlagRange {
            start,
            end_exclusive: start + 1,
        });
    }
    let last_maps: HashSet<i64> = maps_in_areas(data, &last_areas)
        .into_iter()
        .map(|map| map.id)
        .collect();
    let last_max = cluster_max(&story_indices(nodes, &last_maps), start).unwrap_or(start);
    let Some(next) = chapter_by_number(chapter + 1) else {
        return Some(ChapterFlagRange {
            start,
            end_exclusive: last_max + 1,
        });
    };
    let next_areas: HashSet<i64> = section_area_ids(data, Some(guide), aliases, next.from)
        .into_iter()
        .collect();
    let next_maps: HashSet<i64> = maps_in_areas(data, &next_areas)
        .into_iter()
        .map(|map| map.id)
        .collect();
    let next_index = story_indices(nodes, &next_maps)
        .into_iter()
        .find(|&index| index > last_max);
    Some(ChapterFlagRange {
        start,
        end_exclusive: next_index.unwrap_or(last_max + 1),
    })
}

fn has_facts(data: &GameData, map: &GameMap) -> bool {
    if !map.chests.is_empty() || !map.hidden_items.is_empty() {
        return true;
    }
    if !map.events.is_empty() || !map.npcs.is_empty() {
        return true;
    }
    if !map.save_points.is_empty() || !map.restore_points.is_empty() {
        return true;
    }
    data.shops
        .iter()
        .any(|shop| shop.clerks.iter().any(|clerk| clerk.map_id == map.id))
}

fn is_world_map(map: Option<&GameMap>) -> bool {
    map.and_then(|m| m.area_type.as_deref()) == Some("0")
}

/// The chapter's maps: fact-bearing maps of the guide-named areas, every map that writes a
/// story flag in the chapter window, the previous chapter's final-flag map where this chapter
/// starts, and the world maps those maps lead to. Empty transition rooms stay out, so the model
/// does not plan around maps with nothing to do.
pub fn select_chapter_maps(
    input: &SelectChapterMapsInput<'_>,
) -> Result<ChapterMapSelection, FactsError> {
    let data = input.data;
    let guide = input.guide;
    let aliases = input.aliases;
    let nodes = input.nodes;
    let chapter = input.chapter;

    let mut notes = Vec::new();
    let Some(range) = chapter_by_number(chapter) else {
        return Err(FactsError::InvalidChapter { chapter });
    };
    let flag_range = input
        .flag_range
        .or_else(|| chapter_flag_range(chapter, data, guide, aliases, nodes));
    let mut seed_areas: HashSet<i64> = HashSet::new();
    for index in chapter_range_sections(range) {
        seed_areas.extend(section_area_ids(data, guide, aliases, index));
    }
    if guide.is_none() {
        notes.push(
            "攻略缓存缺失，取不到章节边界和地名；只按旗标图能确定的地图生成事实单。".to_owned(),
        );
    } else if seed_areas.is_empty() {
        notes.push("攻略里的地名没有对上游戏数据的地图区域名，地图集合可能为空。".to_owned());
    }
    if flag_range.is_none() {
        notes.push("攻略缺少本章的节，推不出剧情旗标范围，旗标图里的故事地图没有列出。".to_owned());
    }

    let mut map_ids: HashSet<i64> = HashSet::new();
    for map in maps_in_areas(data, &seed_areas) {
        if has_facts(data, map) {
            map_ids.insert(map.id);
        }
    }
    if let Some(flag_range) = flag_range {
        for node in nodes {
            let in_range = node.writes.iter().any(|write| {
                write.flag == STORY_FLAG
                    && write.value
                    && write.index >= flag_range.start
                    && write.index < flag_range.end_exclusive
            });
            let chapter_start = chapter > 1
                && node.writes.iter().any(|write| {
                    write.flag == STORY_FLAG && write.value && write.index == flag_range.start - 1
                });
            if in_range || chapter_start {
                map_ids.insert(node.map_id);
            }
        }
    }

    let maps_by_id: HashMap<i64, &GameMap> = data.maps.iter().map(|map| (map.id, map)).collect();
    // A town's world exits list every later world map too; the chapter's maps agree on one world
    // map by majority, so add only that one instead of all three overworld variants.
    let mut world_counts: HashMap<i64, usize> = HashMap::new();
    for &map_id in &map_ids {
        let Some(&map) = maps_by_id.get(&map_id) else {
            continue;
        };
        for exit in &map.world_exits {
            if !is_world_map(maps_by_id.get(&exit.to).copied()) {
                continue;
            }
            *world_counts.entry(exit.to).or_insert(0) += 1;
        }
    }
    let mut world_entries: Vec<(i64, usize)> = world_counts.into_iter().collect();
    world_entries.sort_by(|&(left_id, left_count), &(right_id, right_count)| {
        right_count
            .cmp(&left_count)
            .then_with(|| left_id.cmp(&right_id))
    });
    if let Some(&(best_world, _)) = world_entries.first()
        && let Some(&map) = maps_by_id.get(&best_world)
        && has_facts(data, map)
    {
        map_ids.insert(best_world);
    }

    // Follow exits inside the same area so a pass-through room with a save/restore point or a
    // chest (the cave between the world map and the pirate hideout) is not lost. Do not walk
    // through world maps or into another area: that would pull in the rest of the game.
    let mut changed = true;
    while changed {
        changed = false;
        let snapshot: Vec<i64> = map_ids.iter().copied().collect();
        for map_id in snapshot {
            let Some(&map) = maps_by_id.get(&map_id) else {
                continue;
            };
            if map.area_type.as_deref() == Some("0") {
                continue;
            }
            for exit in &map.exits {
                if map_ids.contains(&exit.to_map) {
                    continue;
                }
                let Some(&target) = maps_by_id.get(&exit.to_map) else {
                    continue;
                };
                if target.area_type.as_deref() == Some("0") || target.area_id != map.area_id {
                    continue;
                }
                if !has_facts(data, target) {
                    continue;
                }
                map_ids.insert(target.id);
                changed = true;
            }
        }
    }

    let mut sorted_maps: Vec<i64> = map_ids.into_iter().collect();
    sorted_maps.sort_unstable();
    let mut sorted_seeds: Vec<i64> = seed_areas.into_iter().collect();
    sorted_seeds.sort_unstable();
    Ok(ChapterMapSelection {
        map_ids: sorted_maps,
        flag_range,
        seed_area_ids: sorted_seeds,
        notes,
    })
}
