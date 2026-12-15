//! Parity dump implementation for the `data-gamedata` layer (`docs/rust-plan.md` §3).
//!
//! Mirrors `src/host/cli/parity/gamedata.ts` and `src/host/cli/parity-dump.ts`: loads the
//! complete [`ffpr_data::query::GameData`] repository for a title and writes canonical parity JSON
//! for the entire object or a single top-level `--part <field>`.

use std::fmt::Display;
use std::io::Write;

use anyhow::bail;
use ffpr_data::export::WorldEncounters;
use ffpr_data::parity::{canonical_json, to_canonical_json};
use ffpr_data::query::{GameData, GameDataIndexes, load_game_data};
use ffpr_data::shared::Env;
use serde_json::Value;

use crate::cli::GameKey;

/// All top-level `GameData` fields in Unicode code point sorted order.
const TOP_LEVEL_PARTS: &[&str] = &[
    "characterExperience",
    "characterGrowth",
    "characters",
    "chests",
    "encounters",
    "events",
    "exits",
    "game",
    "hiddenItems",
    "indexes",
    "items",
    "magic",
    "maps",
    "monsters",
    "npcDoorOpeners",
    "npcs",
    "points",
    "restorePoints",
    "savePoints",
    "shops",
    "staticMaps",
    "summary",
    "treasures",
    "worldEncounters",
];

fn write_indent<W: Write>(writer: &mut W, depth: usize) -> anyhow::Result<()> {
    for _ in 0..depth {
        writer.write_all(b"  ")?;
    }
    Ok(())
}

fn write_json_key<W: Write>(writer: &mut W, key: &str) -> anyhow::Result<()> {
    let encoded = canonical_json(&Value::String(key.to_owned()));
    let token = encoded.strip_suffix('\n').unwrap_or(&encoded);
    writer.write_all(token.as_bytes())?;
    Ok(())
}

fn write_indented_body<W: Write>(
    writer: &mut W,
    formatted: &str,
    depth: usize,
) -> anyhow::Result<()> {
    let body = formatted.strip_suffix('\n').unwrap_or(formatted);
    for (line_index, line) in body.split('\n').enumerate() {
        if line_index > 0 {
            writer.write_all(b"\n")?;
            write_indent(writer, depth)?;
        }
        writer.write_all(line.as_bytes())?;
    }
    Ok(())
}

fn write_canonical_slice<W: Write, T>(
    writer: &mut W,
    items: &[T],
    depth: usize,
    format_item: fn(&T) -> Result<String, serde_json::Error>,
) -> anyhow::Result<()> {
    if items.is_empty() {
        writer.write_all(b"[]")?;
        return Ok(());
    }
    writer.write_all(b"[\n")?;
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            writer.write_all(b",\n")?;
        }
        write_indent(writer, depth + 1)?;
        let formatted = format_item(item)?;
        write_indented_body(writer, &formatted, depth + 1)?;
    }
    writer.write_all(b"\n")?;
    write_indent(writer, depth)?;
    writer.write_all(b"]")?;
    Ok(())
}

fn write_canonical_map<'a, W: Write, K: Display + 'a, V: 'a>(
    writer: &mut W,
    entries_iter: impl IntoIterator<Item = (&'a K, &'a V)>,
    depth: usize,
    format_value: fn(&V) -> Result<String, serde_json::Error>,
) -> anyhow::Result<()> {
    let mut entries: Vec<(String, &'a V)> = entries_iter
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
    if entries.is_empty() {
        writer.write_all(b"{}")?;
        return Ok(());
    }
    entries.sort_by(|(left, _), (right, _)| left.cmp(right));

    writer.write_all(b"{\n")?;
    for (index, (key, value)) in entries.iter().enumerate() {
        if index > 0 {
            writer.write_all(b",\n")?;
        }
        write_indent(writer, depth + 1)?;
        write_json_key(writer, key)?;
        writer.write_all(b": ")?;
        let formatted = format_value(value)?;
        write_indented_body(writer, &formatted, depth + 1)?;
    }
    writer.write_all(b"\n")?;
    write_indent(writer, depth)?;
    writer.write_all(b"}")?;
    Ok(())
}

fn write_world_encounters<W: Write>(
    writer: &mut W,
    world: &WorldEncounters,
    depth: usize,
) -> anyhow::Result<()> {
    writer.write_all(b"{\n")?;

    write_indent(writer, depth + 1)?;
    write_json_key(writer, "areas")?;
    writer.write_all(b": ")?;
    write_canonical_map(writer, &world.areas, depth + 1, to_canonical_json)?;
    writer.write_all(b",\n")?;

    write_indent(writer, depth + 1)?;
    write_json_key(writer, "grids")?;
    writer.write_all(b": ")?;
    write_canonical_map(writer, &world.grids, depth + 1, to_canonical_json)?;
    writer.write_all(b",\n")?;

    write_indent(writer, depth + 1)?;
    write_json_key(writer, "maps")?;
    writer.write_all(b": ")?;
    write_canonical_map(writer, &world.maps, depth + 1, to_canonical_json)?;

    writer.write_all(b"\n")?;
    write_indent(writer, depth)?;
    writer.write_all(b"}")?;
    Ok(())
}

fn write_index_field<'a, W: Write, K: Display + 'a, V: 'a>(
    writer: &mut W,
    key: &str,
    entries_iter: impl IntoIterator<Item = (&'a K, &'a V)>,
    depth: usize,
    first: bool,
    format_value: fn(&V) -> Result<String, serde_json::Error>,
) -> anyhow::Result<()> {
    if !first {
        writer.write_all(b",\n")?;
    }
    write_indent(writer, depth)?;
    write_json_key(writer, key)?;
    writer.write_all(b": ")?;
    write_canonical_map(writer, entries_iter, depth, format_value)?;
    Ok(())
}

fn write_indexes<W: Write>(
    writer: &mut W,
    indexes: &GameDataIndexes,
    depth: usize,
) -> anyhow::Result<()> {
    writer.write_all(b"{\n")?;
    let d = depth + 1;
    // Fields emitted in Unicode code point sorted order.
    write_index_field(
        writer,
        "characters",
        &indexes.characters,
        d,
        true,
        to_canonical_json,
    )?;
    write_index_field(
        writer,
        "chests",
        &indexes.chests,
        d,
        false,
        to_canonical_json,
    )?;
    write_index_field(
        writer,
        "encounterGroups",
        &indexes.encounter_groups,
        d,
        false,
        to_canonical_json,
    )?;
    write_index_field(
        writer,
        "events",
        &indexes.events,
        d,
        false,
        to_canonical_json,
    )?;
    write_index_field(writer, "exits", &indexes.exits, d, false, to_canonical_json)?;
    write_index_field(
        writer,
        "hiddenItemsByCell",
        &indexes.hidden_items_by_cell,
        d,
        false,
        to_canonical_json,
    )?;
    write_index_field(
        writer,
        "hiddenItemsByFlag",
        &indexes.hidden_items_by_flag,
        d,
        false,
        to_canonical_json,
    )?;
    write_index_field(writer, "items", &indexes.items, d, false, to_canonical_json)?;
    write_index_field(writer, "maps", &indexes.maps, d, false, to_canonical_json)?;
    write_index_field(
        writer,
        "monsterParties",
        &indexes.monster_parties,
        d,
        false,
        to_canonical_json,
    )?;
    write_index_field(
        writer,
        "monsterRewards",
        &indexes.monster_rewards,
        d,
        false,
        to_canonical_json,
    )?;
    write_index_field(
        writer,
        "monsters",
        &indexes.monsters,
        d,
        false,
        to_canonical_json,
    )?;
    write_index_field(
        writer,
        "monstersByBookId",
        &indexes.monsters_by_book_id,
        d,
        false,
        to_canonical_json,
    )?;
    write_index_field(writer, "npcs", &indexes.npcs, d, false, to_canonical_json)?;
    write_index_field(
        writer,
        "objects",
        &indexes.objects,
        d,
        false,
        to_canonical_json,
    )?;
    write_index_field(
        writer,
        "points",
        &indexes.points,
        d,
        false,
        to_canonical_json,
    )?;
    write_index_field(
        writer,
        "restorePoints",
        &indexes.restore_points,
        d,
        false,
        to_canonical_json,
    )?;
    write_index_field(
        writer,
        "savePoints",
        &indexes.save_points,
        d,
        false,
        to_canonical_json,
    )?;
    write_index_field(writer, "shops", &indexes.shops, d, false, to_canonical_json)?;
    writer.write_all(b"\n")?;
    write_indent(writer, depth)?;
    writer.write_all(b"}")?;
    Ok(())
}

fn write_part_value<W: Write>(
    writer: &mut W,
    data: &GameData,
    part: &str,
    depth: usize,
) -> anyhow::Result<bool> {
    match part {
        "characterExperience" => {
            write_canonical_slice(writer, &data.character_experience, depth, to_canonical_json)?
        }
        "characterGrowth" => {
            write_canonical_slice(writer, &data.character_growth, depth, to_canonical_json)?
        }
        "characters" => write_canonical_slice(writer, &data.characters, depth, to_canonical_json)?,
        "chests" => write_canonical_slice(writer, &data.chests, depth, to_canonical_json)?,
        "encounters" => write_canonical_slice(writer, &data.encounters, depth, to_canonical_json)?,
        "events" => write_canonical_slice(writer, &data.events, depth, to_canonical_json)?,
        "exits" => write_canonical_slice(writer, &data.exits, depth, to_canonical_json)?,
        "game" => {
            let formatted = to_canonical_json(&data.game)?;
            write_indented_body(writer, &formatted, depth)?;
        }
        "hiddenItems" => {
            write_canonical_slice(writer, &data.hidden_items, depth, to_canonical_json)?
        }
        "indexes" => write_indexes(writer, &data.indexes, depth)?,
        "items" => write_canonical_slice(writer, &data.items, depth, to_canonical_json)?,
        "magic" => write_canonical_slice(writer, &data.magic, depth, to_canonical_json)?,
        "maps" => write_canonical_slice(writer, &data.maps, depth, to_canonical_json)?,
        "monsters" => write_canonical_slice(writer, &data.monsters, depth, to_canonical_json)?,
        "npcDoorOpeners" => {
            write_canonical_slice(writer, &data.npc_door_openers, depth, to_canonical_json)?
        }
        "npcs" => write_canonical_slice(writer, &data.npcs, depth, to_canonical_json)?,
        "points" => write_canonical_slice(writer, &data.points, depth, to_canonical_json)?,
        "restorePoints" => {
            write_canonical_slice(writer, &data.restore_points, depth, to_canonical_json)?
        }
        "savePoints" => write_canonical_slice(writer, &data.save_points, depth, to_canonical_json)?,
        "shops" => write_canonical_slice(writer, &data.shops, depth, to_canonical_json)?,
        "staticMaps" => write_canonical_slice(writer, &data.static_maps, depth, to_canonical_json)?,
        "summary" => {
            let formatted = to_canonical_json(&data.summary)?;
            write_indented_body(writer, &formatted, depth)?;
        }
        "treasures" => write_canonical_slice(writer, &data.treasures, depth, to_canonical_json)?,
        "worldEncounters" => write_world_encounters(writer, &data.world_encounters, depth)?,
        _ => return Ok(false),
    }
    Ok(true)
}

/// Streams the `data-gamedata` parity dump (or one top-level `--part`) as canonical JSON to
/// `writer`.
///
/// Streams arrays and maps element-by-element so full dumps of large titles (e.g. FF5) stay
/// bounded in memory instead of materializing a single multi-hundred-MB `serde_json::Value` tree.
pub fn write_parity_data_gamedata<W: Write>(
    game: GameKey,
    part: Option<&str>,
    env: &Env,
    writer: &mut W,
) -> anyhow::Result<()> {
    let data = load_game_data(game.as_str(), env)?;
    if let Some(part_name) = part {
        if !write_part_value(writer, &data, part_name, 0)? {
            bail!("对拍层「data-gamedata」没有 part「{part_name}」");
        }
        writer.write_all(b"\n")?;
        return Ok(());
    }

    writer.write_all(b"{\n")?;
    for (index, &part_name) in TOP_LEVEL_PARTS.iter().enumerate() {
        if index > 0 {
            writer.write_all(b",\n")?;
        }
        write_indent(writer, 1)?;
        write_json_key(writer, part_name)?;
        writer.write_all(b": ")?;
        write_part_value(writer, &data, part_name, 1)?;
    }
    writer.write_all(b"\n}\n")?;
    Ok(())
}

/// Formats the `data-gamedata` parity dump (or one `--part`) into a `String`.
pub fn parity_dump_data_gamedata(
    game: GameKey,
    part: Option<&str>,
    env: &Env,
) -> anyhow::Result<String> {
    let mut buffer = Vec::new();
    write_parity_data_gamedata(game, part, env, &mut buffer)?;
    Ok(String::from_utf8(buffer)?)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ffpr_data::parity::to_canonical_json;
    use ffpr_data::query::load_game_data;
    use ffpr_data::shared::Env;
    use serde_json::Value;

    use crate::cli::GameKey;
    use crate::parity_data_gamedata::{TOP_LEVEL_PARTS, parity_dump_data_gamedata};

    fn fixture_env() -> Env {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("data")
            .join("query")
            .to_string_lossy()
            .into_owned();
        Env::from_pairs([
            ("FFPR_DEPS", root.as_str()),
            ("FFPR_GAME_EXPORT", root.as_str()),
        ])
    }

    #[test]
    fn streamed_full_dump_matches_direct_canonical_json_byte_for_byte() {
        let env = fixture_env();
        let data = load_game_data("ff1", &env).expect("fixture game data loads");
        let direct = to_canonical_json(&*data).expect("direct canonical json succeeds");
        let streamed =
            parity_dump_data_gamedata(GameKey::Ff1, None, &env).expect("streamed dump succeeds");
        assert_eq!(streamed, direct);
    }

    #[test]
    fn dumps_every_top_level_part_and_rejects_unknown_part() {
        let env = fixture_env();
        let full = parity_dump_data_gamedata(GameKey::Ff1, None, &env).expect("full dump succeeds");
        let parsed: Value = serde_json::from_str(&full).expect("valid full JSON");
        let object = parsed.as_object().expect("top-level JSON object");
        let keys: Vec<&str> = object.keys().map(String::as_str).collect();
        assert_eq!(keys, TOP_LEVEL_PARTS);

        for &part in TOP_LEVEL_PARTS {
            let single = parity_dump_data_gamedata(GameKey::Ff1, Some(part), &env)
                .unwrap_or_else(|err| panic!("part {part} dump failed: {err}"));
            assert!(single.ends_with('\n'));
            let parsed_single: Value =
                serde_json::from_str(&single).expect("valid single-part JSON");
            assert_eq!(parsed_single, object[part], "mismatch on part {part}");
        }

        let err = parity_dump_data_gamedata(GameKey::Ff1, Some("nonexistent"), &env)
            .expect_err("unknown part must error");
        assert_eq!(
            err.to_string(),
            "对拍层「data-gamedata」没有 part「nonexistent」"
        );
    }
}
