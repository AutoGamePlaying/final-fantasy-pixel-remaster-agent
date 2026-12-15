//! Master CSV resources for maps, scripts, contents, and treasure flags
//! (`docs/migration-plan.md` §6 M2a, `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/export/resources.ts`.

use indexmap::IndexMap;

use super::csv::{csv_integer, is_js_whitespace, none_as_null, parse_csv_table};
use super::types::{ContentEntry, ItemKind, MapResource};

/// Derives the package directory name for a map row.
///
/// `asset_name` is lower-case; the package directory starts with an upper-case letter. When
/// `asset_name` is empty, a trailing `_<digits>` suffix is stripped from `map_name`.
pub fn package_name_of(map_name: &str, asset_name: &str) -> String {
    if !asset_name.is_empty() {
        let mut chars = asset_name.chars();
        if let Some(first) = chars.next() {
            let mut package = first.to_uppercase().to_string();
            package.push_str(chars.as_str());
            return package;
        }
    }
    let without_digits = map_name.trim_end_matches(|ch: char| ch.is_ascii_digit());
    if without_digits.len() < map_name.len()
        && let Some(prefix) = without_digits.strip_suffix('_')
    {
        return prefix.to_owned();
    }
    map_name.to_owned()
}

/// Parses `Data/Master/map.csv` into [`MapResource`] rows.
pub fn parse_map_csv(csv_text: &str) -> Vec<MapResource> {
    parse_csv_table(csv_text)
        .into_iter()
        .filter_map(|row| {
            let id = csv_integer(row.get("id").map(String::as_str))?;
            let name = row
                .get("map_name")
                .map(String::as_str)
                .unwrap_or("")
                .trim_matches(is_js_whitespace);
            if id <= 0 || name.is_empty() {
                return None;
            }
            let asset_name = row
                .get("asset_name")
                .map(String::as_str)
                .unwrap_or("")
                .trim_matches(is_js_whitespace);
            let save = row
                .get("save_availability")
                .map(String::as_str)
                .unwrap_or("")
                .trim_matches(is_js_whitespace);
            Some(MapResource {
                id,
                name: name.to_owned(),
                asset_name: asset_name.to_owned(),
                package_name: package_name_of(name, asset_name),
                title_key: none_as_null(row.get("map_title").map(String::as_str)),
                area_id: csv_integer(row.get("area_id").map(String::as_str)),
                save_available: if save.is_empty() {
                    None
                } else {
                    Some(save == "1")
                },
                monster_set_id: csv_integer(row.get("monster_set_id").map(String::as_str)),
                encount_area_grid_id: csv_integer(
                    row.get("encount_area_grid_id").map(String::as_str),
                ),
                required_steps_min: Some(csv_integer(
                    row.get("required_steps_min").map(String::as_str),
                )),
                required_steps_max: Some(csv_integer(
                    row.get("required_steps_max").map(String::as_str),
                )),
                subtract_steps: Some(csv_integer(row.get("subtract_steps").map(String::as_str))),
            })
        })
        .collect()
}

/// Parses `Data/Master/script.csv` into `id -> script_name`.
pub fn parse_script_names(csv_text: &str) -> IndexMap<i64, String> {
    let mut names = IndexMap::new();
    for row in parse_csv_table(csv_text) {
        let Some(id) = csv_integer(row.get("id").map(String::as_str)) else {
            continue;
        };
        let name = row
            .get("script_name")
            .map(String::as_str)
            .unwrap_or("")
            .trim_matches(is_js_whitespace);
        if !name.is_empty() {
            names.insert(id, name.to_owned());
        }
    }
    names
}

fn content_kind(type_id: Option<i64>) -> ItemKind {
    match type_id {
        Some(1) => ItemKind::Item,
        Some(2) => ItemKind::Weapon,
        Some(3) => ItemKind::Armor,
        Some(4) => ItemKind::Magic,
        Some(5) => ItemKind::Gil,
        Some(7) => ItemKind::Command,
        _ => ItemKind::Other,
    }
}

/// Parses `Data/Master/content.csv` into [`ContentEntry`] rows.
pub fn parse_content_csv(csv_text: &str) -> Vec<ContentEntry> {
    parse_csv_table(csv_text)
        .into_iter()
        .filter_map(|row| {
            let id = csv_integer(row.get("id").map(String::as_str))?;
            if id <= 0 {
                return None;
            }
            let type_id = csv_integer(row.get("type_id").map(String::as_str));
            Some(ContentEntry {
                id,
                name_key: none_as_null(row.get("mes_id_name").map(String::as_str)),
                type_id,
                type_value: csv_integer(row.get("type_value").map(String::as_str)),
                kind: content_kind(type_id),
            })
        })
        .collect()
}

/// Parses `Data/Master/treasure_box.csv` into `flag -> treasure_type`.
///
/// `treasure_type` 1 is a chest and 2 a hidden item; map objects point at it by `flag_id`.
pub fn parse_treasure_box_csv(csv_text: &str) -> IndexMap<i64, i64> {
    let mut types = IndexMap::new();
    for row in parse_csv_table(csv_text) {
        let flag = csv_integer(row.get("flag").map(String::as_str));
        let treasure_type = csv_integer(row.get("treasure_type").map(String::as_str));
        if let (Some(flag), Some(treasure_type)) = (flag, treasure_type) {
            types.insert(flag, treasure_type);
        }
    }
    types
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::{
        package_name_of, parse_content_csv, parse_map_csv, parse_script_names,
        parse_treasure_box_csv,
    };
    use crate::export::types::{ContentEntry, ItemKind, MapResource};

    fn fixture_text(rel: &str) -> String {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("data")
            .join("deps")
            .join("ff1")
            .join("export")
            .join(rel);
        fs::read_to_string(&path).expect("read fixture file")
    }

    #[test]
    fn map_csv_derives_package_directories_and_nullable_resource_fields() {
        let maps = parse_map_csv(&fixture_text("Data/Master/map.csv"));
        let summary: Vec<_> = maps
            .iter()
            .map(|map| {
                (
                    map.id,
                    map.name.as_str(),
                    map.package_name.as_str(),
                    map.area_id,
                    map.save_available,
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                (7, "Map_70001", "Map_70001", Some(3), Some(true)),
                (1, "Map_10090", "Map_10090", Some(0), Some(true)),
            ]
        );

        assert_eq!(
            parse_map_csv("id,map_name,asset_name\n0,Skipped,\n8,Map_80001_2,map_80001,\n"),
            vec![MapResource {
                id: 8,
                name: "Map_80001_2".to_owned(),
                asset_name: "map_80001".to_owned(),
                package_name: "Map_80001".to_owned(),
                title_key: None,
                area_id: None,
                save_available: None,
                monster_set_id: None,
                encount_area_grid_id: None,
                required_steps_min: Some(None),
                required_steps_max: Some(None),
                subtract_steps: Some(None),
            }]
        );

        assert_eq!(package_name_of("Map_80001_2", ""), "Map_80001");
        assert_eq!(package_name_of("Map_80001_", ""), "Map_80001_");
        assert_eq!(package_name_of("Map_80001_2", "map_custom"), "Map_custom");
    }

    #[test]
    fn master_tables_read_scripts_contents_and_treasure_types() {
        let scripts = parse_script_names(&fixture_text("Data/Master/script.csv"));
        let first_script = scripts.iter().next().map(|(&id, name)| (id, name.as_str()));
        assert_eq!(first_script, Some((901, "sc_test_item")));

        let treasure_types: Vec<(i64, i64)> =
            parse_treasure_box_csv(&fixture_text("Data/Master/treasure_box.csv"))
                .into_iter()
                .collect();
        assert_eq!(treasure_types, vec![(500, 1), (501, 2)]);

        let contents = parse_content_csv(&fixture_text("Data/Master/content.csv"));
        assert_eq!(
            contents,
            vec![
                ContentEntry {
                    id: 101,
                    name_key: Some("ITEM_TEST_SWORD".to_owned()),
                    type_id: Some(2),
                    type_value: Some(12),
                    kind: ItemKind::Weapon,
                },
                ContentEntry {
                    id: 102,
                    name_key: Some("ITEM_TEST_POTION".to_owned()),
                    type_id: Some(1),
                    type_value: Some(1),
                    kind: ItemKind::Item,
                },
                ContentEntry {
                    id: 103,
                    name_key: Some("ITEM_TEST_GIL".to_owned()),
                    type_id: Some(5),
                    type_value: Some(30),
                    kind: ItemKind::Gil,
                },
            ]
        );
    }
}
