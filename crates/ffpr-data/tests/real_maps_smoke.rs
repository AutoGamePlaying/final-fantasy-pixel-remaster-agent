//! Real FF5 game-export smoke test for `ffpr_data::export::maps`.
//!
//! Skips cleanly when no verified FF5 export is configured (`FFPR_GAME_EXPORT`).

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use ffpr_data::export::{
    InlineScript, MapFileSet, MapResource, MessageTables, NamedJsonFile, ParsedMap,
    game_map_file_from_parsed, has_verified_game_export, is_world_map_resource, map_title_names,
    parse_entity_events, parse_game_map_file, parse_map_csv, parse_message_table,
    parse_monster_parties, parse_package_entity_layers, parse_script_names, parse_submap,
    parse_transportation_groups, parse_transportation_modes, parse_treasure_box_csv,
    verify_game_export,
};
use ffpr_data::shared::Env;
use indexmap::{IndexMap, IndexSet};
use serde_json::Value;

fn read_optional_text(path: &Path) -> Option<String> {
    match fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == ErrorKind::NotFound => None,
        Err(err) => panic!("failed to read {}: {err}", path.display()),
    }
}

fn read_optional_json(path: &Path) -> Value {
    match read_optional_text(path) {
        None => Value::Null,
        Some(text) => serde_json::from_str(&text)
            .unwrap_or_else(|err| panic!("failed to parse JSON {}: {err}", path.display())),
    }
}

fn read_named_json_files(directory: &Path, predicate: impl Fn(&str) -> bool) -> Vec<NamedJsonFile> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Vec::new(),
        Err(err) => panic!("failed to read dir {}: {err}", directory.display()),
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            predicate(&name).then_some(name)
        })
        .collect();
    names.sort();
    let mut files = Vec::new();
    for name in names {
        let value = read_optional_json(&directory.join(&name));
        if !value.is_null() {
            files.push(NamedJsonFile { file: name, value });
        }
    }
    files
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

fn read_package_scripts(package_value: &Value) -> Vec<InlineScript> {
    let Some(maps) = package_value.get("map").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut scripts = Vec::new();
    for map in maps {
        let Some(entries) = map.get("script").and_then(Value::as_array) else {
            continue;
        };
        for entry in entries {
            let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
            let inline = entry.get("inline").and_then(Value::as_str).unwrap_or("");
            if name.is_empty() || inline.is_empty() {
                continue;
            }
            if let Ok(value) = serde_json::from_slice::<Value>(&decode_base64(inline)) {
                scripts.push(InlineScript {
                    name: name.to_owned(),
                    value,
                });
            }
        }
    }
    scripts
}

#[allow(clippy::too_many_arguments)]
fn parse_real_map(
    files_root: &Path,
    map: &MapResource,
    treasure_types: &IndexMap<i64, i64>,
    transportation_groups: &IndexMap<i64, IndexSet<i64>>,
    transportation_kinds: &IndexMap<i64, ffpr_data::export::TransportKind>,
    world_ids: &IndexSet<i64>,
    script_names: &IndexMap<i64, String>,
    monster_parties: &IndexMap<i64, Vec<i64>>,
) -> Option<ParsedMap> {
    let package_dir = files_root.join("Res").join("Map").join(&map.package_name);
    let directory = package_dir.join(&map.name);
    let entity_text = read_optional_text(&directory.join("entity_default.json"))?;
    let entity: Value = serde_json::from_str(&entity_text).unwrap_or_else(|err| {
        panic!(
            "failed to parse entity_default.json in {}: {err}",
            directory.display()
        )
    });
    let scripts = read_named_json_files(&directory, |name| {
        name.starts_with("sc_") && name.ends_with(".json") && name.len() > "sc_.json".len()
    });
    let to_world: Vec<NamedJsonFile> = scripts
        .iter()
        .filter(|script| script.file.ends_with("_to_world.json"))
        .cloned()
        .collect();
    let world_scripts = if to_world.is_empty() {
        scripts.clone()
    } else {
        to_world
    };
    let package_json = read_optional_json(&package_dir.join("package.json"));
    let inline_events = parse_package_entity_layers(&package_json, &map.name);
    let need_package_scripts = !inline_events.is_empty()
        || is_world_map_resource(map)
        || !parse_entity_events(&entity, None, None).is_empty();
    let package_scripts = need_package_scripts.then(|| read_package_scripts(&package_json));
    let events = read_named_json_files(&directory, |name| {
        name.starts_with("ev_e_") && name.ends_with(".json") && name.len() > "ev_e_.json".len()
    });
    let files = MapFileSet {
        map: map.clone(),
        entity,
        treasure_types: Some(treasure_types.clone()),
        collision: read_optional_json(&directory.join("collision.json")),
        damage: read_optional_json(&directory.join("damage.json")),
        hidden_passage: read_optional_json(&directory.join("hidden_passage.json")),
        events,
        inline_events: Some(inline_events),
        attribute: is_world_map_resource(map)
            .then(|| read_optional_json(&directory.join("attribute.json"))),
        scripts: Some(world_scripts),
        jump_scripts: Some(scripts),
        script_names: Some(script_names.clone()),
        monster_parties: Some(monster_parties.clone()),
        package_scripts,
        transportation_groups: Some(transportation_groups.clone()),
        transportation_kinds: Some(transportation_kinds.clone()),
        world_ids: Some(world_ids.clone()),
    };
    Some(parse_submap(&files))
}

#[test]
fn ff5_real_maps_parse_without_error_and_report_counts() {
    let env = Env::process();
    if !has_verified_game_export("ff5", &env) {
        eprintln!(
            "skipping FF5 real maps smoke test: no verified FF5 export (set FFPR_GAME_EXPORT)"
        );
        return;
    }
    let verified = verify_game_export("ff5", &env).expect("verified FF5 export");
    let files_root = PathBuf::from(&verified.directory);
    let master = |name: &str| files_root.join("Data").join("Master").join(name);

    let resources = parse_map_csv(
        &fs::read_to_string(master("map.csv")).expect("map.csv exists in FF5 export"),
    );
    let treasure_types = parse_treasure_box_csv(
        &fs::read_to_string(master("treasure_box.csv")).expect("treasure_box.csv exists"),
    );
    let transportation_groups = parse_transportation_groups(
        &fs::read_to_string(master("transportation_group.csv"))
            .expect("transportation_group.csv exists"),
    );
    let transportation_kinds = parse_transportation_modes(
        &fs::read_to_string(master("transportation.csv")).expect("transportation.csv exists"),
    );
    let script_names =
        parse_script_names(&read_optional_text(&master("script.csv")).unwrap_or_default());
    let monster_parties: IndexMap<i64, Vec<i64>> = parse_monster_parties(
        &read_optional_text(&master("monster_party.csv")).unwrap_or_default(),
    )
    .into_iter()
    .map(|party| (party.id, party.monster_ids))
    .collect();
    let world_ids: IndexSet<i64> = resources
        .iter()
        .filter(|resource| is_world_map_resource(resource))
        .map(|resource| resource.id)
        .collect();
    let read_messages = |lang: &str| {
        let path = files_root
            .join("Data")
            .join("Message")
            .join(format!("system_{lang}.txt"));
        read_optional_text(&path)
            .map(|body| parse_message_table(&body))
            .unwrap_or_default()
    };
    let messages = MessageTables {
        ja: read_messages("ja"),
        en: read_messages("en"),
        zhc: read_messages("zhc"),
    };

    let mut maps = 0_usize;
    let mut events = 0_usize;
    let mut exits = 0_usize;
    let mut jumps = 0_usize;
    let mut chests = 0_usize;
    let mut hidden_items = 0_usize;
    let mut npcs = 0_usize;
    let mut solids = 0_usize;
    let mut doors = 0_usize;
    let mut points = 0_usize;
    let mut world_exits = 0_usize;

    for resource in &resources {
        let Some(parsed) = parse_real_map(
            &files_root,
            resource,
            &treasure_types,
            &transportation_groups,
            &transportation_kinds,
            &world_ids,
            &script_names,
            &monster_parties,
        ) else {
            continue;
        };
        let exported = game_map_file_from_parsed(&parsed, &map_title_names(&parsed.map, &messages));
        let round_tripped = parse_game_map_file(&Value::Object(exported)).unwrap_or_else(|| {
            panic!(
                "parse_game_map_file returned None for map {}",
                parsed.map.id
            )
        });
        assert_eq!(round_tripped.id, parsed.map.id);
        assert_eq!(round_tripped.events.len(), parsed.events.len());
        assert_eq!(round_tripped.exits.len(), parsed.exits.len());
        assert_eq!(round_tripped.jumps.len(), parsed.jumps.len());
        assert_eq!(round_tripped.chests.len(), parsed.chests.len());

        maps += 1;
        events += parsed.events.len();
        exits += parsed.exits.len();
        jumps += parsed.jumps.len();
        chests += parsed.chests.len();
        hidden_items += parsed.hidden_items.len();
        npcs += parsed.npcs.len();
        solids += parsed.solids.as_ref().map_or(0, Vec::len);
        doors += parsed.doors.as_ref().map_or(0, Vec::len);
        points += parsed.points.len();
        world_exits += parsed.world_exits.as_ref().map_or(0, Vec::len);
    }

    assert!(maps > 0, "expected at least one parsed FF5 map");
    assert!(events > 0, "expected FF5 events");
    assert!(exits > 0, "expected FF5 exits");
    assert!(jumps > 0, "expected FF5 jumps");
    assert!(chests > 0, "expected FF5 chests");

    println!(
        "FF5 Rust: maps={maps} events={events} exits={exits} jumps={jumps} chests={chests} \
         hiddenItems={hidden_items} npcs={npcs} solids={solids} doors={doors} points={points} \
         worldExits={world_exits}"
    );
}
