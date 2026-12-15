//! Tiled layers, world transportation grids, and whole-map assembly for M2a
//! (`docs/migration-plan.md` §6 M2a, `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/export/maps.ts`. The JSON writer uses [`game_map_file_from_parsed`]
//! so exported field names, order, and values stay stable for later layers.

use std::collections::{HashMap, HashSet};

use indexmap::{IndexMap, IndexSet};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::shared::{Json, list, records, text};

use super::csv::{csv_integer, csv_integer_value, is_js_whitespace, parse_csv_table};
use super::doors::{dedupe_solid_objects, parse_door_switches, parse_solid_objects};
use super::entities::{
    EventScripts, HiddenItemTrigger, align_event_trigger_cells, dedupe_npcs, dedupe_points,
    hidden_items_of, layer_condition, npc_interaction_cells, parse_entity, parse_entity_events,
    parse_entity_points, parse_event_exits, parse_event_file, parse_event_npcs,
};
use super::jumps::parse_jumps;
use super::tiled::{
    map_size_of, object_cell, object_name, object_type, property_value, tile_layer_size,
    tile_layers,
};
use super::types::{
    CollisionLayer, EntityConditions, EventTrigger, GameHiddenItem, GameMapChest,
    GameMapPointEntry, InlineScript, MapDoorSwitch, MapExit, MapFileSet, MapJump, MapResource,
    MapSolid, Marker, MoveArea, NamedJsonFile, Npc, ParsedMap, ToLayer, TrilingualNames,
    UnresolvedObject, ValueLayer, WorldArrival, WorldExit, WorldMapData, WorldMode,
};
use super::vehicles::ExitVehicleContext;
use super::world_encounters::foot_attribute_id;

/// First tile layer of `attribute.json`: one raw terrain value per world cell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldAttribute {
    pub width: i64,
    pub height: i64,
    pub values: Vec<i64>,
}

/// Transportation group ids in fixed export order paired with their [`WorldMode`].
pub const WORLD_GROUP_MODES: [(i64, WorldMode); 7] = [
    (1, WorldMode::Walk),
    (2, WorldMode::Ship),
    (3, WorldMode::Chocobo),
    (4, WorldMode::Drake),
    (5, WorldMode::BlackChocobo),
    (6, WorldMode::Airship),
    (7, WorldMode::Submarine),
];

/// Parses Tiled collision `tilelayer` grids into row strings.
pub fn parse_collision_layers(value: &Value) -> Vec<CollisionLayer> {
    let mut layers = Vec::new();
    for layer in tile_layers(value) {
        if layer.get("type").and_then(text) != Some("tilelayer") {
            continue;
        }
        let Some(data) = layer.get("data").and_then(Value::as_array) else {
            continue;
        };
        let Some((width, height)) = tile_layer_size(layer) else {
            continue;
        };
        let (Ok(width_usize), Ok(height_usize)) = (usize::try_from(width), usize::try_from(height))
        else {
            continue;
        };
        let mut rows = Vec::with_capacity(height_usize);
        for y in 0..height_usize {
            let mut row = String::with_capacity(width_usize);
            for x in 0..width_usize {
                let cell = y
                    .checked_mul(width_usize)
                    .and_then(|offset| offset.checked_add(x))
                    .and_then(|index| data.get(index))
                    .and_then(csv_integer_value)
                    .unwrap_or(0);
                row.push_str(&cell.to_string());
            }
            rows.push(row);
        }
        layers.push(CollisionLayer {
            name: layer.get("name").and_then(text).unwrap_or("").to_owned(),
            width,
            height,
            rows,
        });
    }
    layers
}

/// Damage and hidden-passage layers keep only non-zero cells.
pub fn parse_value_layers(value: &Value) -> Vec<ValueLayer> {
    let mut layers = Vec::new();
    for layer in tile_layers(value) {
        if layer.get("type").and_then(text) != Some("tilelayer") {
            continue;
        }
        let Some(data) = layer.get("data").and_then(Value::as_array) else {
            continue;
        };
        let Some((width, height)) = tile_layer_size(layer) else {
            continue;
        };
        let (Ok(width_usize), Ok(height_usize)) = (usize::try_from(width), usize::try_from(height))
        else {
            continue;
        };
        let mut cells = Vec::new();
        for y in 0..height_usize {
            for x in 0..width_usize {
                let cell = y
                    .checked_mul(width_usize)
                    .and_then(|offset| offset.checked_add(x))
                    .and_then(|index| data.get(index))
                    .and_then(csv_integer_value);
                if let Some(cell) = cell
                    && cell != 0
                {
                    cells.push([x as i64, y as i64, cell]);
                }
            }
        }
        layers.push(ValueLayer {
            name: layer.get("name").and_then(text).unwrap_or("").to_owned(),
            width,
            height,
            cells,
        });
    }
    layers
}

/// The first tile layer of `attribute.json` holds one terrain value per world cell.
pub fn parse_attribute_layer(value: &Value) -> Option<WorldAttribute> {
    for layer in tile_layers(value) {
        if layer.get("type").and_then(text) != Some("tilelayer") {
            continue;
        }
        let Some(data) = layer.get("data").and_then(Value::as_array) else {
            continue;
        };
        let Some((width, height)) = tile_layer_size(layer) else {
            continue;
        };
        let Some(total) = usize::try_from(width)
            .ok()
            .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
        else {
            continue;
        };
        let mut values = Vec::with_capacity(total);
        for index in 0..total {
            values.push(data.get(index).and_then(csv_integer_value).unwrap_or(0));
        }
        return Some(WorldAttribute {
            width,
            height,
            values,
        });
    }
    None
}

fn group_column(row: &IndexMap<String, String>, index: i64) -> &str {
    let direct = format!("type{index}");
    if let Some(value) = row.get(&direct) {
        return value.as_str();
    }
    let underscored = format!("type_{index}");
    row.get(&underscored).map_or("0", String::as_str)
}

/// Each row's 32 flags say which attribute values that transportation group may enter.
pub fn parse_transportation_groups(csv_text: &str) -> IndexMap<i64, IndexSet<i64>> {
    let mut groups: IndexMap<i64, IndexSet<i64>> = IndexMap::new();
    for row in parse_csv_table(csv_text) {
        let Some(id) = csv_integer(row.get("id").map(String::as_str)) else {
            continue;
        };
        let mut allowed = IndexSet::new();
        for index in 1..=32 {
            if group_column(&row, index).trim_matches(is_js_whitespace) == "1" {
                allowed.insert(index);
            }
        }
        groups.insert(id, allowed);
    }
    groups
}

/// Parses `object_type == 0` numbered arrival points from a world map's entity layers.
pub fn parse_world_arrivals(value: &Value) -> Vec<WorldArrival> {
    let mut found = Vec::new();
    for layer in tile_layers(value) {
        for object in layer.get("objects").map(list).unwrap_or(&[]) {
            if !object.is_object() {
                continue;
            }
            if object_type(object) != Some(0) {
                continue;
            }
            let point = property_value(object, "object_id").and_then(csv_integer_value);
            let cell = object_cell(object);
            let name = object_name(object);
            let (Some(point), Some(cell)) = (point, cell) else {
                continue;
            };
            if point <= 0 {
                continue;
            }
            found.push(WorldArrival {
                point,
                cell,
                name: name.to_owned(),
            });
        }
    }
    found
}

/// Scans map scripts for `ChangeMap` instructions targeting known world map ids.
pub fn parse_world_exit_scripts(
    scripts: &[NamedJsonFile],
    world_ids: &IndexSet<i64>,
) -> Vec<WorldExit> {
    let mut found = Vec::new();
    let mut seen: HashSet<(i64, i64)> = HashSet::new();
    for script in scripts {
        let Some(root) = script.value.as_object() else {
            continue;
        };
        let Some(raw_mnemonics) = root.get("Mnemonics") else {
            continue;
        };
        for mnemonic in records(raw_mnemonics) {
            if mnemonic.get("mnemonic").and_then(text) != Some("ChangeMap") {
                continue;
            }
            let Some(operands) = mnemonic.get("operands").and_then(Value::as_object) else {
                continue;
            };
            let values = operands.get("iValues").map(list).unwrap_or(&[]);
            let to = values.first().and_then(csv_integer_value);
            let point = values.get(1).and_then(csv_integer_value);
            let (Some(to), Some(point)) = (to, point) else {
                continue;
            };
            if point <= 0 || !world_ids.contains(&to) {
                continue;
            }
            if !seen.insert((to, point)) {
                continue;
            }
            found.push(WorldExit { to, point });
        }
    }
    found
}

/// Builds per-mode passability bitmaps and raw terrain rows for a world map.
pub fn build_world_map(
    attribute: &WorldAttribute,
    groups: &IndexMap<i64, IndexSet<i64>>,
    points: &[WorldArrival],
) -> WorldMapData {
    // 11-23: attribute values 33..64 are the same foot as 1..32 with the high bit set (Walse
    // Tower's landing is 44 = 32 + 12). The bridge reports the raw value; group membership uses
    // the foot id, exactly as the encounter export does.
    let width_usize = usize::try_from(attribute.width).unwrap_or(0);
    let height_usize = usize::try_from(attribute.height).unwrap_or(0);

    let mut terrain = Vec::with_capacity(height_usize);
    for y in 0..height_usize {
        let mut row = Vec::with_capacity(width_usize);
        for x in 0..width_usize {
            let value = y
                .checked_mul(width_usize)
                .and_then(|offset| offset.checked_add(x))
                .and_then(|index| attribute.values.get(index))
                .copied()
                .unwrap_or(0);
            row.push(value.to_string());
        }
        terrain.push(row.join(","));
    }

    let mut modes: IndexMap<WorldMode, Vec<String>> = IndexMap::new();
    for (group_id, mode) in WORLD_GROUP_MODES {
        let Some(allowed) = groups.get(&group_id) else {
            continue;
        };
        let mut rows = Vec::with_capacity(height_usize);
        for y in 0..height_usize {
            let mut row = String::with_capacity(width_usize);
            for x in 0..width_usize {
                let value = y
                    .checked_mul(width_usize)
                    .and_then(|offset| offset.checked_add(x))
                    .and_then(|index| attribute.values.get(index))
                    .copied()
                    .unwrap_or(0);
                row.push(if allowed.contains(&foot_attribute_id(value)) {
                    '1'
                } else {
                    '0'
                });
            }
            rows.push(row);
        }
        modes.insert(mode, rows);
    }

    WorldMapData {
        width: attribute.width,
        height: attribute.height,
        terrain,
        modes,
        points: points.to_vec(),
    }
}

/// Returns `true` when `map` is a world map resource (`Map_100*`).
pub fn is_world_map_resource(map: &MapResource) -> bool {
    map.name.starts_with("Map_100")
}

fn map_script_name(files: &MapFileSet) -> String {
    let suffix = files
        .map
        .name
        .strip_prefix("Map_")
        .unwrap_or(&files.map.name);
    format!("sc_map_{suffix}")
}

struct EventLayer<'a> {
    name: &'a str,
    file: String,
    value: &'a Value,
    inline: bool,
}

fn event_layers(files: &MapFileSet) -> Vec<EventLayer<'_>> {
    // Disk event files win over same-named inline layers on both world and ordinary maps.
    let inline_len = files.inline_events.as_ref().map_or(0, Vec::len);
    let mut disk_layer_names: HashSet<&str> = HashSet::with_capacity(files.events.len());
    let mut layers: Vec<EventLayer<'_>> = Vec::with_capacity(files.events.len() + inline_len);
    for event in &files.events {
        let name = event.file.strip_suffix(".json").unwrap_or(&event.file);
        disk_layer_names.insert(name);
        layers.push(EventLayer {
            name,
            file: event.file.clone(),
            value: &event.value,
            inline: false,
        });
    }
    if let Some(inline_events) = &files.inline_events {
        for layer in inline_events {
            if disk_layer_names.contains(layer.name.as_str()) {
                continue;
            }
            layers.push(EventLayer {
                name: &layer.name,
                file: format!("{}.json", layer.name),
                value: &layer.value,
                inline: true,
            });
        }
    }
    layers
}

/// Mirrors JS `primary ?? fallback` on `Option<Option<bool>>`.
fn coalesce_solid(
    primary: Option<Option<bool>>,
    fallback: Option<Option<bool>>,
) -> Option<Option<bool>> {
    match primary {
        Some(Some(value)) => Some(Some(value)),
        None | Some(None) => fallback,
    }
}

/// A stale ev-layer row may carry `script_id` 0 while `entity_default` has the real script (live
/// map 193: `sc_e_0206:扉が開く` is script 2003 in `entity_default`). Keep one row per entity/name
/// and fill only the fields the ev row lacks; the ev row still owns its condition and cell.
fn merge_event_rows(rows: &[EventTrigger]) -> Vec<EventTrigger> {
    let mut merged: Vec<EventTrigger> = Vec::new();
    for row in rows {
        let found_index = merged.iter().position(|known| {
            known.name == row.name && (known.entity_id == row.entity_id || known.cell == row.cell)
        });
        let Some(index) = found_index else {
            merged.push(row.clone());
            continue;
        };
        let existing = &merged[index];
        // Prefer entity_default as the script owner when the ev row repeats the same object under
        // a stale id (live map 195: ev id 36 vs the real door entity 148). Interaction and puppet
        // hiding must target the id the real bridge lists.
        let owner = if row.file == "entity_default.json" {
            row
        } else {
            existing
        };
        let mut updated = existing.clone();
        updated.entity_id = owner.entity_id.or(existing.entity_id);
        updated.script_id = if existing.script_id.is_none_or(|id| id <= 0) {
            row.script_id
        } else {
            existing.script_id
        };
        updated.solid = coalesce_solid(existing.solid, row.solid);
        merged[index] = updated;
    }
    merged
}

/// Assembles a complete [`ParsedMap`] from one submap's raw exported files and master tables.
pub fn parse_submap(files: &MapFileSet) -> ParsedMap {
    let mut script_list: Vec<NamedJsonFile> = Vec::new();
    if let Some(jump_scripts) = &files.jump_scripts {
        script_list.extend(jump_scripts.iter().cloned());
    }
    if let Some(scripts) = &files.scripts {
        script_list.extend(scripts.iter().cloned());
    }
    if let Some(package_scripts) = &files.package_scripts {
        script_list.extend(package_scripts.iter().map(|script| NamedJsonFile {
            file: script.name.clone(),
            value: script.value.clone(),
        }));
    }

    let vehicle_context = ExitVehicleContext {
        transportation_kinds: files.transportation_kinds.as_ref(),
        script_names: files.script_names.as_ref(),
        scripts: Some(&script_list),
    };
    let entity = parse_entity(
        &files.entity,
        files.treasure_types.as_ref(),
        Some(&vehicle_context),
    );
    let collision = parse_collision_layers(&files.collision);
    let jump_scripts = files.jump_scripts.as_deref().unwrap_or(&[]);
    let jump_parse = parse_jumps(
        &files.entity,
        jump_scripts,
        files.script_names.as_ref(),
        &collision,
    );

    let layers = event_layers(files);
    let wanted_map_script = map_script_name(files);
    let wanted_map_script_json = format!("{wanted_map_script}.json");
    let map_script_value: Option<&Value> = files
        .package_scripts
        .as_deref()
        .and_then(|scripts| {
            scripts
                .iter()
                .find(|script| script.name == wanted_map_script)
                .map(|script| &script.value)
        })
        .or_else(|| {
            files.jump_scripts.as_deref().and_then(|scripts| {
                scripts
                    .iter()
                    .find(|script| {
                        script.file == wanted_map_script_json || script.file == wanted_map_script
                    })
                    .map(|script| &script.value)
            })
        });

    let mut conditions: HashMap<&str, EntityConditions> = HashMap::with_capacity(layers.len());
    for layer in &layers {
        let condition =
            map_script_value.and_then(|script_value| layer_condition(script_value, layer.name));
        conditions.insert(layer.name, condition);
    }

    let event_scripts = EventScripts {
        scripts: Some(&script_list),
        script_names: files.script_names.as_ref(),
        monster_parties: files.monster_parties.as_ref(),
        transportation_kinds: files.transportation_kinds.as_ref(),
    };
    let mut raw_events: Vec<EventTrigger> = Vec::new();
    for layer in &layers {
        let condition = conditions.get(layer.name).and_then(|c| c.as_deref());
        raw_events.extend(parse_event_file(
            &layer.file,
            layer.value,
            Some(&event_scripts),
            Some(layer.name),
            condition,
            layer.inline,
        ));
    }
    raw_events.extend(parse_entity_events(
        &files.entity,
        Some(&event_scripts),
        None,
    ));
    let events = merge_event_rows(&align_event_trigger_cells(&raw_events, &files.entity));

    let mut raw_solids = parse_solid_objects(
        &files.entity,
        "entity_default.json",
        Some("entity_default"),
        None,
    );
    for layer in &layers {
        let condition = conditions.get(layer.name).and_then(|c| c.as_deref());
        raw_solids.extend(parse_solid_objects(
            layer.value,
            &layer.file,
            Some(layer.name),
            condition,
        ));
    }
    let solids = dedupe_solid_objects(&raw_solids);
    let empty_script_names = IndexMap::new();
    let script_names_map = files.script_names.as_ref().unwrap_or(&empty_script_names);
    let doors = parse_door_switches(&solids, &events, &script_list, script_names_map);

    let mut event_npcs: Vec<Npc> = Vec::new();
    for layer in &layers {
        event_npcs.extend(parse_event_npcs(&layer.file, layer.value));
    }

    let mut raw_points = entity.points;
    for layer in layers.iter().filter(|layer| layer.inline) {
        raw_points.extend(parse_entity_points(layer.value));
    }
    let points = dedupe_points(&raw_points);

    let inline_exits: Vec<MapExit> = match (
        files.script_names.as_ref(),
        files.package_scripts.as_deref(),
    ) {
        (Some(script_names), Some(package_scripts)) => layers
            .iter()
            .filter(|layer| layer.inline)
            .flat_map(|layer| {
                let condition = conditions.get(layer.name).cloned().unwrap_or(None);
                parse_event_exits(
                    layer.value,
                    script_names,
                    package_scripts,
                    files.transportation_kinds.as_ref(),
                )
                .into_iter()
                .map(move |mut exit| {
                    exit.layer = Some(Some(layer.name.to_owned()));
                    exit.condition = Some(condition.clone());
                    exit
                })
            })
            .collect(),
        _ => Vec::new(),
    };

    let hidden_scripts = files
        .jump_scripts
        .as_deref()
        .or(files.scripts.as_deref())
        .unwrap_or(&[]);
    let bounds = map_size_of(&files.entity)
        .or_else(|| map_size_of(&files.collision))
        .or_else(|| map_size_of(&files.damage))
        .or_else(|| map_size_of(&files.hidden_passage));
    let triggers: Vec<HiddenItemTrigger> = events
        .iter()
        .filter_map(|event| {
            let script_id = event.script_id?;
            let cell = event
                .cell
                .or_else(|| event.rect.map(|rect| [rect.x1, rect.y1]));
            Some(HiddenItemTrigger { script_id, cell })
        })
        .collect();
    let hidden = hidden_items_of(
        &entity.chests,
        &files.entity,
        hidden_scripts,
        files.script_names.as_ref(),
        bounds,
        &triggers,
    );

    let world = if is_world_map_resource(&files.map)
        && let (Some(attribute), Some(transportation_groups)) = (
            files.attribute.as_ref(),
            files.transportation_groups.as_ref(),
        ) {
        parse_attribute_layer(attribute).map(|parsed| {
            build_world_map(
                &parsed,
                transportation_groups,
                &parse_world_arrivals(&files.entity),
            )
        })
    } else {
        None
    };

    let world_exits = match (files.scripts.as_deref(), files.world_ids.as_ref()) {
        (Some(scripts), Some(world_ids)) => parse_world_exit_scripts(scripts, world_ids),
        _ => Vec::new(),
    };

    let entity_exits: Vec<MapExit> = match files.script_names.as_ref() {
        None => Vec::new(),
        Some(script_names) => {
            let inline_script_list: Vec<InlineScript> = script_list
                .iter()
                .map(|script| InlineScript {
                    name: script
                        .file
                        .strip_suffix(".json")
                        .unwrap_or(&script.file)
                        .to_owned(),
                    value: script.value.clone(),
                })
                .collect();
            parse_event_exits(
                &files.entity,
                script_names,
                &inline_script_list,
                files.transportation_kinds.as_ref(),
            )
            .into_iter()
            .map(|mut exit| {
                exit.layer = Some(Some("entity_default".to_owned()));
                exit.condition = Some(None);
                exit
            })
            .collect()
        }
    };

    let mut exits = entity.exits;
    for exit in inline_exits.into_iter().chain(entity_exits) {
        if exits.iter().any(|known| {
            known.cell == exit.cell
                && known.to_map == exit.to_map
                && known.to_point == exit.to_point
        }) {
            continue;
        }
        exits.push(exit);
    }

    let mut all_npcs = entity.npcs;
    all_npcs.extend(event_npcs);
    let npcs = npc_interaction_cells(
        &dedupe_npcs(&all_npcs),
        &script_list,
        files.script_names.as_ref(),
        bounds,
    );

    ParsedMap {
        map: files.map.clone(),
        chests: entity.chests,
        exits,
        points,
        to_layers: entity.to_layers,
        npcs,
        save_points: entity.save_points,
        restore_points: entity.restore_points,
        move_areas: entity.move_areas,
        unresolved: entity.unresolved,
        events,
        hidden_items: hidden.items,
        hidden_item_skipped: hidden.skipped,
        width: bounds.map(|b| b.width),
        height: bounds.map(|b| b.height),
        jumps: jump_parse.jumps,
        jump_skipped: jump_parse.skipped,
        collision,
        damage: parse_value_layers(&files.damage),
        hidden_passages: parse_value_layers(&files.hidden_passage),
        solids: (!solids.is_empty()).then_some(solids),
        doors: (!doors.is_empty()).then_some(doors),
        world,
        world_exits: (!world_exits.is_empty()).then_some(world_exits),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GameMapFileExport<'a> {
    id: i64,
    name: &'a str,
    title: &'a TrilingualNames,
    package_name: &'a str,
    asset_name: &'a str,
    title_key: &'a Option<String>,
    area_id: Option<i64>,
    save_available: Option<bool>,
    required_steps_min: Option<i64>,
    required_steps_max: Option<i64>,
    subtract_steps: Option<i64>,
    width: Option<i64>,
    height: Option<i64>,
    chests: &'a [GameMapChest],
    exits: &'a [MapExit],
    events: &'a [EventTrigger],
    jumps: &'a [MapJump],
    npcs: &'a [Npc],
    hidden_items: &'a [GameHiddenItem],
    hidden_item_skipped: i64,
    save_points: &'a [Marker],
    restore_points: &'a [Marker],
    move_areas: &'a [MoveArea],
    collision: &'a [CollisionLayer],
    damage: &'a [ValueLayer],
    hidden_passages: &'a [ValueLayer],
    to_layers: &'a [ToLayer],
    unresolved: &'a [UnresolvedObject],
    #[serde(skip_serializing_if = "Option::is_none")]
    solids: Option<&'a [MapSolid]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    doors: Option<&'a [MapDoorSwitch]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    world: Option<&'a WorldMapData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    world_exits: Option<&'a [WorldExit]>,
    points: &'a [GameMapPointEntry],
}

/// Exact on-disk map shape and field order of the original exporter.
pub fn game_map_file_from_parsed(map: &ParsedMap, title: &TrilingualNames) -> Json {
    let export = GameMapFileExport {
        id: map.map.id,
        name: &map.map.name,
        title,
        package_name: &map.map.package_name,
        asset_name: &map.map.asset_name,
        title_key: &map.map.title_key,
        area_id: map.map.area_id,
        save_available: map.map.save_available,
        required_steps_min: map.map.required_steps_min.flatten(),
        required_steps_max: map.map.required_steps_max.flatten(),
        subtract_steps: map.map.subtract_steps.flatten(),
        width: map.width,
        height: map.height,
        chests: &map.chests,
        exits: &map.exits,
        events: &map.events,
        jumps: &map.jumps,
        npcs: &map.npcs,
        hidden_items: &map.hidden_items,
        hidden_item_skipped: map.hidden_item_skipped,
        save_points: &map.save_points,
        restore_points: &map.restore_points,
        move_areas: &map.move_areas,
        collision: &map.collision,
        damage: &map.damage,
        hidden_passages: &map.hidden_passages,
        to_layers: &map.to_layers,
        unresolved: &map.unresolved,
        solids: map.solids.as_deref(),
        doors: map.doors.as_deref(),
        world: map.world.as_ref(),
        world_exits: map.world_exits.as_deref(),
        points: &map.points,
    };
    match serde_json::to_value(export) {
        Ok(Value::Object(object)) => object,
        // All fields are integers, booleans, strings, enums, slices, and string-keyed structs/maps,
        // so serializing to a JSON object cannot fail.
        _ => unreachable!("GameMapFileExport always serializes to a JSON object"),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use indexmap::{IndexMap, IndexSet};
    use serde_json::{Value, json};

    use super::{
        WorldAttribute, build_world_map, game_map_file_from_parsed, is_world_map_resource,
        parse_attribute_layer, parse_collision_layers, parse_submap, parse_transportation_groups,
        parse_value_layers, parse_world_arrivals, parse_world_exit_scripts,
    };
    use crate::export::{
        CellTuple, CollisionLayer, EntityCondition, GameHiddenItem, GameMapPointEntry,
        InlineScript, JumpFacing, JumpKind, MapExit, MapExitKind, MapFileSet, MapResource,
        NamedJsonFile, ParsedMap, TransportKind, TrilingualNames, VehicleKind, VehicleSource,
        WorldArrival, WorldExit, WorldMode, parse_entity, parse_game_map_file, parse_map_csv,
        parse_monster_parties, parse_package_entity_layers, parse_script_names,
        parse_transportation_modes, parse_treasure_box_csv,
    };

    fn fixture_path(relative: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("data")
            .join("deps")
            .join("ff1")
            .join("export")
            .join(relative)
    }

    fn fixture_json(relative: &str) -> Value {
        let body = fs::read_to_string(fixture_path(relative)).expect("fixture JSON exists");
        serde_json::from_str(&body).expect("fixture JSON parses")
    }

    fn fixture_text(relative: &str) -> String {
        fs::read_to_string(fixture_path(relative)).expect("fixture text exists")
    }

    fn fixture_map(name: &str) -> MapResource {
        parse_map_csv(&fixture_text("Data/Master/map.csv"))
            .into_iter()
            .find(|entry| entry.name == name)
            .unwrap_or_else(|| panic!("fixture missing map {name}"))
    }

    fn encode_base64(input: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
        for chunk in input.chunks(3) {
            let b0 = chunk[0];
            let b1 = chunk.get(1).copied().unwrap_or(0);
            let b2 = chunk.get(2).copied().unwrap_or(0);
            out.push(TABLE[(b0 >> 2) as usize] as char);
            out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
            if chunk.len() > 1 {
                out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(TABLE[(b2 & 0x3f) as usize] as char);
            } else {
                out.push('=');
            }
        }
        out
    }

    fn decode_base64(input: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(input.len() * 3 / 4);
        let mut quad = [0_u8; 4];
        let mut count = 0_usize;
        for byte in input.bytes() {
            if byte == b'=' {
                break;
            }
            let val = match byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'+' | b'-' => 62,
                b'/' | b'_' => 63,
                _ => continue,
            };
            quad[count] = val;
            count += 1;
            if count == 4 {
                out.push((quad[0] << 2) | (quad[1] >> 4));
                out.push((quad[1] << 4) | (quad[2] >> 2));
                out.push((quad[2] << 6) | quad[3]);
                count = 0;
            }
        }
        if count == 2 {
            out.push((quad[0] << 2) | (quad[1] >> 4));
        } else if count == 3 {
            out.push((quad[0] << 2) | (quad[1] >> 4));
            out.push((quad[1] << 4) | (quad[2] >> 2));
        }
        out
    }

    fn fixture_package_scripts(relative: &str) -> Vec<InlineScript> {
        let value = fixture_json(relative);
        let Some(maps) = value.get("map").and_then(Value::as_array) else {
            return Vec::new();
        };
        let mut scripts = Vec::new();
        for map in maps {
            let Some(entries) = map.get("script").and_then(Value::as_array) else {
                continue;
            };
            for entry in entries {
                let Some(name) = entry.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let Some(inline) = entry.get("inline").and_then(Value::as_str) else {
                    continue;
                };
                let bytes = decode_base64(inline);
                let parsed: Value =
                    serde_json::from_slice(&bytes).expect("fixture inline script JSON parses");
                scripts.push(InlineScript {
                    name: name.to_owned(),
                    value: parsed,
                });
            }
        }
        scripts
    }

    fn tile_object(
        name: &str,
        cell: CellTuple,
        object_type: i64,
        extra: &[(&str, Value)],
        entity_id: Option<i64>,
    ) -> Value {
        let mut properties = vec![json!({ "name": "object_type", "value": object_type })];
        for (prop_name, prop_value) in extra {
            properties.push(json!({ "name": prop_name, "value": prop_value }));
        }
        if let Some(id) = entity_id {
            properties.push(json!({ "name": "entity_id", "value": id }));
        }
        json!({
            "gid": 1,
            "x": cell[0] * 16,
            "y": (cell[1] + 1) * 16,
            "width": 16,
            "height": 16,
            "name": name,
            "properties": properties
        })
    }

    fn empty_file_set(map: MapResource, entity: Value) -> MapFileSet {
        MapFileSet {
            map,
            entity,
            treasure_types: None,
            collision: Value::Null,
            damage: Value::Null,
            hidden_passage: Value::Null,
            events: Vec::new(),
            inline_events: None,
            attribute: None,
            scripts: None,
            jump_scripts: None,
            script_names: None,
            monster_parties: None,
            package_scripts: None,
            transportation_groups: None,
            transportation_kinds: None,
            world_ids: None,
        }
    }

    // Ported from test/data/export/maps.test.ts
    #[test]
    fn recursive_tiled_layers_retain_collision_values_and_sparse_non_zero_value_cells() {
        assert_eq!(
            parse_collision_layers(&fixture_json("Res/Map/Map_70001/Map_70001/collision.json")),
            vec![CollisionLayer {
                name: "GroundCollision".to_owned(),
                width: 10,
                height: 5,
                rows: vec!["0000000000".to_owned(); 5],
            }]
        );
        assert_eq!(
            parse_value_layers(&fixture_json("Res/Map/Map_70001/Map_70001/damage.json"))[0].cells,
            vec![[2, 3, 2]]
        );
        assert_eq!(
            parse_value_layers(&fixture_json(
                "Res/Map/Map_70001/Map_70001/hidden_passage.json"
            ))[0]
                .cells,
            vec![[3, 3, 1]]
        );
    }

    // Ported from test/data/export/maps.test.ts
    #[test]
    fn submap_combines_hidden_script_items_events_boss_parties_and_duplicate_npcs() {
        let directory = "Res/Map/Map_70001/Map_70001";
        let scripts: Vec<NamedJsonFile> = ["sc_test_item", "sc_test_event", "sc_test_boss"]
            .iter()
            .map(|name| NamedJsonFile {
                file: format!("{name}.json"),
                value: fixture_json(&format!("{directory}/{name}.json")),
            })
            .collect();
        let monster_parties: IndexMap<i64, Vec<i64>> =
            parse_monster_parties(&fixture_text("Data/Master/monster_party.csv"))
                .into_iter()
                .map(|party| (party.id, party.monster_ids))
                .collect();
        let mut files = empty_file_set(
            fixture_map("Map_70001"),
            fixture_json(&format!("{directory}/entity_default.json")),
        );
        files.treasure_types = Some(parse_treasure_box_csv(&fixture_text(
            "Data/Master/treasure_box.csv",
        )));
        files.collision = fixture_json(&format!("{directory}/collision.json"));
        files.damage = fixture_json(&format!("{directory}/damage.json"));
        files.hidden_passage = fixture_json(&format!("{directory}/hidden_passage.json"));
        files.events = vec![NamedJsonFile {
            file: "ev_e_9001.json".to_owned(),
            value: fixture_json(&format!("{directory}/ev_e_9001.json")),
        }];
        files.inline_events = Some(parse_package_entity_layers(
            &fixture_json("Res/Map/Map_70001/package.json"),
            "Map_70001",
        ));
        files.package_scripts = Some(fixture_package_scripts("Res/Map/Map_70001/package.json"));
        files.jump_scripts = Some(scripts);
        files.script_names = Some(parse_script_names(&fixture_text("Data/Master/script.csv")));
        files.monster_parties = Some(monster_parties);

        let parsed = parse_submap(&files);
        assert_eq!(parsed.width, Some(10));
        assert_eq!(parsed.height, Some(5));
        assert_eq!(
            parsed.hidden_items,
            vec![
                GameHiddenItem {
                    cell: [4, 2],
                    content_id: 102,
                    content_num: None,
                    flag_id: Some(501),
                    script: None,
                    accept_action_direction: None,
                },
                GameHiddenItem {
                    cell: [3, 1],
                    content_id: 102,
                    content_num: Some(2),
                    flag_id: None,
                    script: Some("sc_test_item".to_owned()),
                    accept_action_direction: None,
                },
            ]
        );
        assert_eq!(parsed.events.len(), 4);
        let boss = parsed
            .events
            .iter()
            .find(|event| event.object_type == Some(10))
            .expect("boss trigger exists");
        assert_eq!(boss.monster_ids, Some(vec![71, 72]));
        assert_eq!(boss.encounter_group_id, Some(800));
        assert_eq!(
            boss.solid,
            Some(Some(true)),
            "the object's own collision property is exported"
        );
        let stepped = parsed
            .events
            .iter()
            .find(|event| event.object_type == Some(2))
            .expect("stepped event exists");
        assert_eq!(
            stepped.solid,
            Some(None),
            "a stepped event region does not set collision"
        );
        assert_eq!(parsed.npcs.len(), 1);
        let inline = parsed
            .events
            .iter()
            .find(|event| event.inline)
            .expect("inline event exists");
        assert_eq!(
            inline.condition,
            Some(vec![EntityCondition {
                flag: "ScenarioFlagTest".to_owned(),
                index: 4,
                value: 1,
            }])
        );
        assert!(parsed.exits.iter().any(|exit| {
            exit.kind == MapExitKind::Event
                && exit.to_map == 12
                && exit.layer == Some(Some("ev_e_9101".to_owned()))
        }));
    }

    // Ported from test/data/export/maps.test.ts
    #[test]
    fn world_attributes_become_per_mode_rows_and_arrivals_and_change_map_points_stay_numeric() {
        let attribute =
            parse_attribute_layer(&fixture_json("Res/Map/Map_10090/Map_10090/attribute.json"))
                .expect("attribute layer exists");
        let groups =
            parse_transportation_groups(&fixture_text("Data/Master/transportation_group.csv"));
        let entity = fixture_json("Res/Map/Map_10090/Map_10090/entity_default.json");
        let world = build_world_map(&attribute, &groups, &parse_world_arrivals(&entity));
        assert_eq!(world.terrain, vec!["5,17,6", "6,5,17"]);
        assert_eq!(
            world.modes.get(&WorldMode::Walk),
            Some(&vec!["101".to_owned(), "110".to_owned()])
        );
        assert_eq!(
            world.modes.get(&WorldMode::Ship),
            Some(&vec!["010".to_owned(), "001".to_owned()])
        );
        assert_eq!(
            world.points,
            vec![WorldArrival {
                point: 5,
                cell: [1, 1],
                name: "5:测试落脚点".to_owned(),
            }]
        );
        assert_eq!(
            parse_world_exit_scripts(
                &[NamedJsonFile {
                    file: "sc_world.json".to_owned(),
                    value: json!({
                        "Mnemonics": [{ "mnemonic": "ChangeMap", "operands": { "iValues": [1, 5] } }]
                    }),
                }],
                &IndexSet::from([1]),
            ),
            vec![WorldExit { to: 1, point: 5 }]
        );
        assert!(is_world_map_resource(&fixture_map("Map_10090")));
        assert!(!is_world_map_resource(&fixture_map("Map_70001")));
    }

    // Ported from test/data/export/maps.test.ts
    #[test]
    fn world_modes_read_33_to_64_attributes_as_their_foot_while_terrain_keeps_raw_value() {
        // Walse Tower's real landing cell is attribute 44 = 32 + 12 (the chocobo/landing foot).
        let world = build_world_map(
            &WorldAttribute {
                width: 2,
                height: 1,
                values: vec![44, 19],
            },
            &IndexMap::from([(1, IndexSet::from([12])), (3, IndexSet::from([12]))]),
            &[],
        );
        assert_eq!(world.terrain, vec!["44,19"]);
        assert_eq!(
            world.modes.get(&WorldMode::Walk),
            Some(&vec!["10".to_owned()])
        );
        assert_eq!(
            world.modes.get(&WorldMode::Chocobo),
            Some(&vec!["10".to_owned()])
        );
    }

    // Ported from test/data/export/maps.test.ts
    #[test]
    fn unknown_map_reader_preserves_complete_export_rather_than_query_subset() {
        let directory = "Res/Map/Map_70001/Map_70001";
        let mut files = empty_file_set(
            fixture_map("Map_70001"),
            fixture_json(&format!("{directory}/entity_default.json")),
        );
        files.collision = fixture_json(&format!("{directory}/collision.json"));
        let parsed = parse_submap(&files);
        let value = json!({
            "id": parsed.map.id,
            "name": parsed.map.name,
            "title": null,
            "packageName": "Map_70001",
            "assetName": "map_70001",
            "titleKey": "MAP_TEST",
            "areaId": 3,
            "saveAvailable": true,
            "width": 10,
            "height": 5,
            "chests": parsed.chests,
            "exits": parsed.exits,
            "events": parsed.events,
            "jumps": [],
            "npcs": parsed.npcs,
            "hiddenItems": [],
            "hiddenItemSkipped": 0,
            "savePoints": parsed.save_points,
            "restorePoints": parsed.restore_points,
            "moveAreas": parsed.move_areas,
            "collision": parsed.collision,
            "damage": [],
            "hiddenPassages": [],
            "toLayers": parsed.to_layers,
            "unresolved": parsed.unresolved,
        });
        let map = parse_game_map_file(&value).expect("valid map file parses");
        assert_eq!(map.id, 7);
        assert_eq!(map.to_layers[0].layer, Some(2));
        assert_eq!(map.collision[0].rows.len(), 5);
        assert_eq!(parse_game_map_file(&json!({ "id": "bad" })), None);
    }

    // Ported from test/data/export/hidden.test.ts (parseSubmap integration case)
    #[test]
    fn off_map_reward_duplicates_collapse_to_entity_or_event_cell_and_count_omissions() {
        let scripts: Vec<NamedJsonFile> = ["sc_reward_a", "sc_reward_b", "sc_reward_c"]
            .iter()
            .enumerate()
            .map(|(index, name)| NamedJsonFile {
                file: format!("{name}.json"),
                value: json!({
                    "Mnemonics": [
                        { "mnemonic": "GetItem", "operands": { "iValues": [90 + index as i64, 1] } }
                    ]
                }),
            })
            .collect();
        let entity = json!({
            "layers": [
                {
                    "objects": [
                        tile_object("测试壶甲", [-2, 3], 9, &[("script_id", json!(301))], None),
                        tile_object("测试壶乙", [5, 2], 9, &[("script_id", json!(301))], None),
                        tile_object("测试壶丙", [-2, 3], 9, &[("script_id", json!(302))], None),
                        tile_object("测试壶丁", [-2, 3], 9, &[("script_id", json!(303))], None),
                    ]
                }
            ]
        });
        let event = json!({
            "layers": [
                { "objects": [tile_object("sc_reward_b", [7, 3], 2, &[("script_id", json!(302))], None)] }
            ]
        });
        let mut files = empty_file_set(fixture_map("Map_70001"), entity);
        files.events = vec![NamedJsonFile {
            file: "ev_e_reward.json".to_owned(),
            value: event,
        }];
        files.collision = json!({
            "layers": [
                {
                    "name": "GroundCollision",
                    "type": "tilelayer",
                    "width": 10,
                    "height": 5,
                    "data": vec![0; 50],
                }
            ]
        });
        files.jump_scripts = Some(scripts);
        files.script_names = Some(IndexMap::from([
            (301, "sc_reward_a".to_owned()),
            (302, "sc_reward_b".to_owned()),
            (303, "sc_reward_c".to_owned()),
        ]));

        let parsed = parse_submap(&files);
        let summary: Vec<(Option<&str>, i64, CellTuple)> = parsed
            .hidden_items
            .iter()
            .map(|item| (item.script.as_deref(), item.content_id, item.cell))
            .collect();
        assert_eq!(
            summary,
            vec![
                (Some("sc_reward_a"), 90, [5, 2]),
                (Some("sc_reward_b"), 91, [7, 3]),
            ]
        );
        assert_eq!(parsed.hidden_item_skipped, 1);
    }

    // Ported from test/data/export/inline.test.ts (parseSubmap integration case)
    #[test]
    fn inline_layers_decode_carry_conditions_and_lose_to_same_named_disk_layer() {
        let map_script = json!({
            "Mnemonics": [
                { "mnemonic": "Branch", "operands": { "iValues": [8, 1, 2], "sValues": ["ScenarioFlagTest", "＝"] } },
                { "mnemonic": "Exit", "operands": {} },
                { "mnemonic": "SetEntities", "operands": { "sValues": ["ev_e_9200"] } },
            ]
        });
        let layer = json!({
            "layers": [
                { "objects": [tile_object("sc_test_inline:测试内嵌事件", [6, 3], 2, &[("script_id", json!(902))], Some(60))] }
            ]
        });
        let pkg = json!({
            "map": [
                {
                    "name": "Map_70001",
                    "entity": [
                        { "name": "ev_e_9200", "inline": encode_base64(layer.to_string().as_bytes()) }
                    ]
                }
            ]
        });
        let decoded = parse_package_entity_layers(&pkg, "Map_70001");
        assert_eq!(decoded[0].name, "ev_e_9200");

        let mut input = empty_file_set(fixture_map("Map_70001"), json!({ "layers": [] }));
        input.inline_events = Some(decoded);
        input.package_scripts = Some(vec![InlineScript {
            name: "sc_map_70001".to_owned(),
            value: map_script,
        }]);
        input.script_names = Some(IndexMap::from([(902, "sc_test_event".to_owned())]));

        let inline = parse_submap(&input);
        assert_eq!(inline.events.len(), 1);
        assert_eq!(inline.events[0].cell, Some([6, 3]));
        assert!(inline.events[0].inline);
        assert_eq!(
            inline.events[0].condition,
            Some(vec![EntityCondition {
                flag: "ScenarioFlagTest".to_owned(),
                index: 8,
                value: 1,
            }])
        );

        let mut disk_input = input;
        disk_input.events = vec![NamedJsonFile {
            file: "ev_e_9200.json".to_owned(),
            value: layer,
        }];
        let disk = parse_submap(&disk_input);
        assert_eq!(disk.events.len(), 1);
        assert!(!disk.events[0].inline);
    }

    // Ported from test/data/export/inline.test.ts (parseSubmap integration case)
    #[test]
    fn entity_events_deduplicate_by_entity_id_and_align_stale_event_cells() {
        let entity = json!({
            "layers": [
                { "objects": [tile_object("sc_test_door:测试门", [8, 2], 5, &[("script_id", json!(902))], Some(60))] }
            ]
        });
        let event = json!({
            "layers": [
                { "objects": [tile_object("sc_test_door:测试门", [2, 4], 5, &[], Some(60))] }
            ]
        });
        let mut map = fixture_map("Map_70001");
        map.name = "Map_70002".to_owned();
        let mut files = empty_file_set(map, entity);
        files.events = vec![NamedJsonFile {
            file: "ev_e_9201.json".to_owned(),
            value: event,
        }];
        files.script_names = Some(IndexMap::from([(902, "sc_test_event".to_owned())]));

        let parsed = parse_submap(&files);
        assert_eq!(parsed.events.len(), 1);
        let trigger = &parsed.events[0];
        assert_eq!(trigger.cell, Some([8, 2]));
        assert_eq!(trigger.layer.as_deref(), Some("ev_e_9201"));
        assert_eq!(trigger.script_id, Some(902));
    }

    // Ported from test/data/export/points.test.ts (parseSubmap + gameMapFileFromParsed case)
    #[test]
    fn package_inline_point_in_objects_join_map_and_exact_duplicates_collapse() {
        let inline = json!({
            "layers": [
                {
                    "name": "GroundObject",
                    "type": "objectgroup",
                    "objects": [
                        tile_object("PointIn", [1, 1], 0, &[("object_id", json!(1)), ("direction", json!(4))], None),
                        tile_object("PointIn", [1, 1], 0, &[("object_id", json!(1)), ("direction", json!(4))], None),
                        tile_object("PointIn", [8, 2], 0, &[("object_id", json!(9)), ("direction", json!(1))], None),
                    ]
                }
            ]
        });
        let inline_events = parse_package_entity_layers(
            &json!({
                "map": [
                    {
                        "name": "Map_70001",
                        "entity": [
                            { "name": "ev_e_9200", "inline": encode_base64(inline.to_string().as_bytes()) }
                        ]
                    }
                ]
            }),
            "Map_70001",
        );
        let mut files = empty_file_set(
            fixture_map("Map_70001"),
            json!({
                "layers": [
                    {
                        "name": "GroundObject",
                        "type": "objectgroup",
                        "objects": [
                            tile_object("PointIn", [1, 1], 0, &[("object_id", json!(1)), ("direction", json!(4))], None),
                        ]
                    }
                ]
            }),
        );
        files.inline_events = Some(inline_events);

        let parsed = parse_submap(&files);
        assert_eq!(
            parsed.points,
            vec![
                GameMapPointEntry {
                    id: 1,
                    cell: [1, 1],
                    layer: Some(1),
                    direction: Some(4),
                },
                GameMapPointEntry {
                    id: 9,
                    cell: [8, 2],
                    layer: Some(1),
                    direction: Some(1),
                },
            ]
        );
        let exported = game_map_file_from_parsed(
            &parsed,
            &TrilingualNames {
                ja: None,
                en: None,
                zhc: None,
            },
        );
        assert_eq!(
            exported.get("points"),
            Some(&serde_json::to_value(&parsed.points).expect("serialize points"))
        );
        assert_eq!(
            exported.keys().next_back().map(String::as_str),
            Some("points")
        );
        assert!(!exported.contains_key("solids"));
        assert!(!exported.contains_key("doors"));
        assert!(!exported.contains_key("world"));
        assert!(!exported.contains_key("worldExits"));
    }

    // Ported from test/data/export/doors.test.ts (parseSubmap integration case left for task 132)
    #[test]
    fn solid_door_objects_and_hiding_scripts_export_door_to_switch_link_through_parse_submap() {
        let instruction = |mnemonic: &str, i_values: &[i64]| -> Value {
            json!({
                "mnemonic": mnemonic,
                "operands": { "iValues": i_values, "sValues": [] },
                "type": if mnemonic == "Nop" { 2 } else { 1 },
            })
        };
        let hide_subroutine = || -> Vec<Value> {
            vec![
                instruction("Nop", &[]),
                instruction("Hide", &[]),
                instruction("Exit", &[]),
            ]
        };
        let switch_name = "sc_test_switch:测试开关";
        let entity = json!({
            "layers": [
                {
                    "objects": [
                        tile_object(switch_name, [8, 2], 5, &[("collision", json!(true)), ("script_id", json!(902))], Some(60)),
                        tile_object("测试门碰撞", [7, 2], 5, &[("collision", json!(true))], Some(61)),
                        tile_object("sc_test_self:自开测试门", [6, 2], 5, &[("collision", json!(true)), ("script_id", json!(903))], Some(62)),
                    ]
                }
            ]
        });
        let stale = json!({
            "layers": [
                {
                    "objects": [
                        tile_object(switch_name, [2, 4], 5, &[("collision", json!(true))], Some(60)),
                    ]
                }
            ]
        });
        let mut switch_ins = vec![
            instruction("Nop", &[]),
            instruction("SetPuppet", &[0, 61, 5]),
            instruction("SetPuppet", &[1, 60, 8]),
            instruction("ExecPuppet", &[0]),
            instruction("Exit", &[]),
        ];
        switch_ins.extend(hide_subroutine());
        switch_ins.extend(hide_subroutine());
        let switch_script = NamedJsonFile {
            file: "sc_test_switch.json".to_owned(),
            value: json!({
                "Name": "sc_test_switch",
                "Segments": [{ "Label": "Main", "EntryPoint": 0, "Count": switch_ins.len() }],
                "Mnemonics": switch_ins,
            }),
        };
        let mut self_ins = vec![
            instruction("Nop", &[]),
            instruction("SetPuppet", &[0, 62, 4]),
            instruction("ExecPuppet", &[0]),
            instruction("Exit", &[]),
        ];
        self_ins.extend(hide_subroutine());
        let self_script = NamedJsonFile {
            file: "sc_test_self.json".to_owned(),
            value: json!({
                "Name": "sc_test_self",
                "Segments": [
                    { "Label": "Main", "EntryPoint": 0, "Count": 4 },
                    { "Label": "Door", "EntryPoint": 4, "Count": 3 },
                ],
                "Mnemonics": self_ins,
            }),
        };

        let mut files = empty_file_set(fixture_map("Map_70001"), entity);
        files.events = vec![NamedJsonFile {
            file: "ev_e_test.json".to_owned(),
            value: stale,
        }];
        files.scripts = Some(vec![switch_script.clone(), self_script.clone()]);
        files.jump_scripts = Some(vec![switch_script, self_script]);
        files.script_names = Some(IndexMap::from([
            (902, "sc_test_switch".to_owned()),
            (903, "sc_test_self".to_owned()),
        ]));

        let parsed = parse_submap(&files);
        let event_summary: Vec<(Option<i64>, Option<CellTuple>, Option<i64>)> = parsed
            .events
            .iter()
            .map(|event| (event.entity_id, event.cell, event.script_id))
            .collect();
        assert_eq!(
            event_summary,
            vec![
                (Some(60), Some([8, 2]), Some(902)),
                (Some(62), Some([6, 2]), Some(903)),
            ]
        );
        let solid_summary: Vec<(Option<i64>, CellTuple)> = parsed
            .solids
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|solid| (solid.entity_id, solid.cell))
            .collect();
        assert_eq!(
            solid_summary,
            vec![(Some(60), [8, 2]), (Some(61), [7, 2]), (Some(62), [6, 2])]
        );
        let door_summary: Vec<(Option<i64>, Option<i64>, bool)> = parsed
            .doors
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|door| {
                (
                    door.door.entity_id,
                    door.switch.as_ref().map(|sw| sw.entity_id),
                    door.is_self,
                )
            })
            .collect();
        assert_eq!(
            door_summary,
            vec![(Some(61), Some(60), false), (Some(62), Some(62), true)]
        );
    }

    // Ported from test/data/export/vehicles.test.ts (parseSubmap + gameMapFileFromParsed cases)
    #[test]
    fn vehicles_parse_submap_and_game_map_file_from_parsed_round_trip() {
        let csv = ["id,type_id", "1,1", "2,2", "3,11", "4,7", "6,8"].join("\n");
        let kinds = parse_transportation_modes(&csv);
        let script_names = IndexMap::from([
            (1, "sc_ship_exit".to_owned()),
            (2, "sc_plain_exit".to_owned()),
        ]);
        let scripts = vec![
            NamedJsonFile {
                file: "sc_ship_exit.json".to_owned(),
                value: json!({
                    "Name": "sc_ship_exit",
                    "Mnemonics": [
                        { "mnemonic": "SetVehicle", "operands": { "iValues": [2, 1, 0, 0], "sValues": [] } },
                        { "mnemonic": "ChangeMap", "operands": { "iValues": [9, 1], "sValues": [] } },
                    ]
                }),
            },
            NamedJsonFile {
                file: "sc_plain_exit.json".to_owned(),
                value: json!({
                    "Name": "sc_plain_exit",
                    "Mnemonics": [
                        { "mnemonic": "Exit", "operands": { "iValues": [], "sValues": [] } },
                    ]
                }),
            },
        ];
        let test_map = MapResource {
            id: 8,
            name: "Map_Test".to_owned(),
            asset_name: "map_test".to_owned(),
            package_name: "Map_Test".to_owned(),
            title_key: None,
            area_id: None,
            save_available: None,
            monster_set_id: None,
            encount_area_grid_id: None,
            required_steps_min: None,
            required_steps_max: None,
            subtract_steps: None,
        };

        // Case 1: target_transportation_ids keeps walking in allow-list via parse_submap
        let mut files = empty_file_set(
            test_map.clone(),
            json!({
                "layers": [{
                    "name": "Objects",
                    "type": "objectgroup",
                    "objects": [
                        tile_object(
                            "任意名字的ワールドマップ出口",
                            [7, 3],
                            2,
                            &[("target_transportation_ids", json!("1,3")), ("script_id", json!(2))],
                            Some(20),
                        )
                    ]
                }]
            }),
        );
        files.script_names = Some(script_names.clone());
        files.scripts = Some(scripts.clone());
        files.transportation_kinds = Some(kinds.clone());
        let exits = parse_submap(&files).exits;
        assert_eq!(
            exits,
            vec![MapExit {
                cell: [7, 3],
                name: "任意名字的ワールドマップ出口".to_owned(),
                to_map: 1,
                to_point: None,
                kind: MapExitKind::World,
                layer: None,
                condition: None,
                allowed_transport: Some(vec![TransportKind::Walk, TransportKind::Chocobo]),
                requires_vehicle: None,
                vehicle_after_exit: None,
                vehicle_source: None,
            }]
        );

        // Case 2: game_map_file_from_parsed round-trip preserves allow-list and requires_vehicle
        let vehicle_ctx = crate::export::ExitVehicleContext {
            transportation_kinds: Some(&kinds),
            ..Default::default()
        };
        let parsed_entity = parse_entity(
            &json!({
                "layers": [{
                    "name": "Objects",
                    "type": "objectgroup",
                    "objects": [
                        tile_object(
                            "乘船入口",
                            [1, 1],
                            3,
                            &[
                                ("map_id", json!(9)),
                                ("point_id", json!(1)),
                                ("target_transportation_ids", json!("2")),
                            ],
                            Some(1),
                        )
                    ]
                }]
            }),
            None,
            Some(&vehicle_ctx),
        );
        let parsed_map = ParsedMap {
            map: test_map.clone(),
            chests: parsed_entity.chests,
            exits: parsed_entity.exits,
            points: parsed_entity.points,
            to_layers: parsed_entity.to_layers,
            npcs: parsed_entity.npcs,
            save_points: parsed_entity.save_points,
            restore_points: parsed_entity.restore_points,
            move_areas: parsed_entity.move_areas,
            unresolved: parsed_entity.unresolved,
            events: Vec::new(),
            hidden_items: Vec::new(),
            hidden_item_skipped: 0,
            width: None,
            height: None,
            jumps: Vec::new(),
            jump_skipped: Vec::new(),
            collision: Vec::new(),
            damage: Vec::new(),
            hidden_passages: Vec::new(),
            solids: None,
            doors: None,
            world: None,
            world_exits: Some(Vec::new()),
        };
        let file = game_map_file_from_parsed(
            &parsed_map,
            &TrilingualNames {
                ja: None,
                en: None,
                zhc: None,
            },
        );
        assert!(file.contains_key("worldExits"));
        let loaded = parse_game_map_file(&Value::Object(file)).expect("round-trip parses");
        assert_eq!(
            loaded.exits[0].allowed_transport,
            Some(vec![TransportKind::Ship])
        );
        assert_eq!(loaded.exits[0].requires_vehicle, Some(VehicleKind::Ship));

        // Case 3: vehicle_after_exit and vehicle_source survive game_map_file_from_parsed round-trip
        let script_ctx = crate::export::ExitVehicleContext {
            transportation_kinds: Some(&kinds),
            script_names: Some(&script_names),
            scripts: Some(&scripts),
        };
        let parsed_ride = parse_entity(
            &json!({
                "layers": [{
                    "name": "Objects",
                    "type": "objectgroup",
                    "objects": [
                        tile_object(
                            "上船出口",
                            [3, 1],
                            3,
                            &[
                                ("map_id", json!(9)),
                                ("point_id", json!(2)),
                                ("script_id", json!(1)),
                            ],
                            Some(2),
                        )
                    ]
                }]
            }),
            None,
            Some(&script_ctx),
        );
        let ride_map = ParsedMap {
            map: test_map,
            chests: parsed_ride.chests,
            exits: parsed_ride.exits,
            points: parsed_ride.points,
            to_layers: parsed_ride.to_layers,
            npcs: parsed_ride.npcs,
            save_points: parsed_ride.save_points,
            restore_points: parsed_ride.restore_points,
            move_areas: parsed_ride.move_areas,
            unresolved: parsed_ride.unresolved,
            events: Vec::new(),
            hidden_items: Vec::new(),
            hidden_item_skipped: 0,
            width: None,
            height: None,
            jumps: Vec::new(),
            jump_skipped: Vec::new(),
            collision: Vec::new(),
            damage: Vec::new(),
            hidden_passages: Vec::new(),
            solids: None,
            doors: None,
            world: None,
            world_exits: Some(Vec::new()),
        };
        let ride_file = game_map_file_from_parsed(
            &ride_map,
            &TrilingualNames {
                ja: None,
                en: None,
                zhc: None,
            },
        );
        let ride_loaded =
            parse_game_map_file(&Value::Object(ride_file)).expect("ride round-trip parses");
        assert_eq!(ride_loaded.exits[0].requires_vehicle, None);
        assert_eq!(
            ride_loaded.exits[0].vehicle_after_exit,
            Some(VehicleKind::Ship)
        );
        assert_eq!(
            ride_loaded.exits[0].vehicle_source,
            Some(VehicleSource::Script)
        );
    }

    // Ported from test/data/export/resources.test.ts (parseTransportationGroups case)
    #[test]
    fn transportation_groups_read_fixture_and_mixed_type_headers() {
        let groups =
            parse_transportation_groups(&fixture_text("Data/Master/transportation_group.csv"));
        assert_eq!(
            groups
                .get(&1)
                .map(|set| set.iter().copied().collect::<Vec<_>>()),
            Some(vec![5, 6])
        );
        assert_eq!(
            groups
                .get(&2)
                .map(|set| set.iter().copied().collect::<Vec<_>>()),
            Some(vec![17])
        );
        // Empty `type1` takes precedence over `type_1` (JS `??` semantics).
        let mixed = parse_transportation_groups("id,type1,type_1,type_2\n10,,1, 1 \n");
        assert_eq!(
            mixed
                .get(&10)
                .map(|set| set.iter().copied().collect::<Vec<_>>()),
            Some(vec![2])
        );
    }

    #[test]
    fn parse_submap_wires_jumps_world_map_stale_event_owner_and_exact_export_key_order() {
        // 1. Stale ev-layer entity id replaced by entity_default id when matching on name+cell.
        let entity = json!({
            "layers": [{
                "objects": [
                    tile_object("sc_door:铁门", [4, 2], 5, &[("collision", json!(true)), ("script_id", json!(2003))], Some(148)),
                ]
            }]
        });
        let stale_ev = json!({
            "layers": [{
                "objects": [
                    tile_object("sc_door:铁门", [4, 2], 5, &[("script_id", json!(0))], Some(36)),
                ]
            }]
        });
        let mut stale_files = empty_file_set(fixture_map("Map_70001"), entity);
        stale_files.events = vec![NamedJsonFile {
            file: "ev_e_0206.json".to_owned(),
            value: stale_ev,
        }];
        let stale_parsed = parse_submap(&stale_files);
        assert_eq!(stale_parsed.events.len(), 1);
        assert_eq!(stale_parsed.events[0].entity_id, Some(148));
        assert_eq!(stale_parsed.events[0].script_id, Some(2003));
        assert_eq!(stale_parsed.events[0].solid, Some(Some(true)));
        assert_eq!(stale_parsed.events[0].layer.as_deref(), Some("ev_e_0206"));

        // 2. Jumps flow through parse_submap.
        let jump_entity = json!({
            "layers": [{
                "objects": [
                    tile_object("测试踏步", [2, 1], 2, &[("script_id", json!(1))], None),
                ]
            }]
        });
        let mut jump_files = empty_file_set(fixture_map("Map_70001"), jump_entity);
        jump_files.collision = json!({
            "layers": [{
                "name": "GroundCollision",
                "type": "tilelayer",
                "width": 17,
                "height": 4,
                "data": [
                    1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,
                    0,0,0,1,1,1,1,1,1,0,1,1,1,1,1,0,0,
                    0,0,0,1,1,1,1,1,1,0,1,1,1,1,1,0,0,
                    1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,
                ]
            }]
        });
        jump_files.jump_scripts = Some(vec![NamedJsonFile {
            file: "sc_step_test.json".to_owned(),
            value: json!({
                "Mnemonics": [
                    { "mnemonic": "Nop", "operands": {} },
                    { "mnemonic": "SetPuppet", "operands": { "iValues": [0, -1001, 3] } },
                    { "mnemonic": "Return", "operands": {} },
                    { "mnemonic": "Nop", "operands": {} },
                    { "mnemonic": "Move", "operands": { "iValues": [1, 7] } },
                    { "mnemonic": "Exit", "operands": {} },
                ]
            }),
        }]);
        jump_files.script_names = Some(IndexMap::from([(1, "sc_step_test".to_owned())]));
        let jump_parsed = parse_submap(&jump_files);
        assert_eq!(jump_parsed.jumps.len(), 2);
        assert_eq!(jump_parsed.jumps[0].kind, JumpKind::Step);
        assert_eq!(jump_parsed.jumps[0].facing, JumpFacing::Up);
        assert_eq!(jump_parsed.jumps[0].land, [9, 1]);

        // 3. World map + world_exits + exact key order of game_map_file_from_parsed.
        let world_dir = "Res/Map/Map_10090/Map_10090";
        let mut world_files = empty_file_set(
            fixture_map("Map_10090"),
            fixture_json(&format!("{world_dir}/entity_default.json")),
        );
        world_files.attribute = Some(fixture_json(&format!("{world_dir}/attribute.json")));
        world_files.transportation_groups = Some(parse_transportation_groups(&fixture_text(
            "Data/Master/transportation_group.csv",
        )));
        world_files.scripts = Some(vec![NamedJsonFile {
            file: "sc_world.json".to_owned(),
            value: json!({
                "Mnemonics": [{ "mnemonic": "ChangeMap", "operands": { "iValues": [1, 5] } }]
            }),
        }]);
        world_files.world_ids = Some(IndexSet::from([1]));
        let world_parsed = parse_submap(&world_files);
        assert!(world_parsed.world.is_some());
        assert_eq!(
            world_parsed.world_exits,
            Some(vec![WorldExit { to: 1, point: 5 }])
        );

        let exported = game_map_file_from_parsed(
            &world_parsed,
            &TrilingualNames {
                ja: Some("テスト世界".to_owned()),
                en: Some("Test World".to_owned()),
                zhc: Some("测试世界".to_owned()),
            },
        );
        let keys: Vec<&str> = exported.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            vec![
                "id",
                "name",
                "title",
                "packageName",
                "assetName",
                "titleKey",
                "areaId",
                "saveAvailable",
                "requiredStepsMin",
                "requiredStepsMax",
                "subtractSteps",
                "width",
                "height",
                "chests",
                "exits",
                "events",
                "jumps",
                "npcs",
                "hiddenItems",
                "hiddenItemSkipped",
                "savePoints",
                "restorePoints",
                "moveAreas",
                "collision",
                "damage",
                "hiddenPassages",
                "toLayers",
                "unresolved",
                "world",
                "worldExits",
                "points",
            ]
        );
    }
}
