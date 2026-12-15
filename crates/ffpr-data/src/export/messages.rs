//! Three-language message and item names (`docs/migration-plan.md` §6 M2a,
//! `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/export/messages.ts`. Only the game's `<IC_...>` icon tags are
//! removed: a broad angle-bracket regexp would also remove rule text such as `"self.hp < 50"`.

use indexmap::IndexMap;

use crate::shared::clean_name;

use super::csv::is_js_whitespace;
use super::internal_types::{ContentEntry, GameItem, MapResource, MessageTables, TrilingualNames};

/// Parses a `key<TAB>text` message file with a possible UTF-8 BOM and menu icon tags.
///
/// Mirrors `parseMessageTable` in `src/data/export/messages.ts`:
/// - Strips a single leading UTF-8 BOM (`\u{FEFF}`).
/// - Splits lines by `/\r?\n/u` (leaving standalone `\r` inside the line).
/// - Splits each line at the first `\t`, trimming the key with JS whitespace semantics and
///   skipping lines without a tab or with an empty key.
/// - Applies [`clean_name`] to the value without unescaping literal `\n` sequences.
/// - Duplicate keys overwrite the value while preserving first-seen key order (`IndexMap`).
pub fn parse_message_table(message_text: &str) -> IndexMap<String, String> {
    let body = message_text
        .strip_prefix('\u{FEFF}')
        .unwrap_or(message_text);
    let mut messages = IndexMap::new();
    let mut rest = body;
    loop {
        let (line, next) = match rest.find('\n') {
            Some(newline) => {
                let raw_line = &rest[..newline];
                let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
                (line, Some(&rest[newline + 1..]))
            }
            None => (rest, None),
        };
        if let Some((raw_key, raw_value)) = line.split_once('\t') {
            let key = raw_key.trim_matches(is_js_whitespace);
            if !key.is_empty() {
                messages.insert(key.to_owned(), clean_name(raw_value));
            }
        }
        match next {
            Some(tail) => rest = tail,
            None => break,
        }
    }
    messages
}

fn lookup_trilingual(key: Option<&str>, messages: &MessageTables) -> TrilingualNames {
    match key {
        None => TrilingualNames {
            ja: None,
            en: None,
            zhc: None,
        },
        Some(name_key) => TrilingualNames {
            ja: messages.ja.get(name_key).cloned(),
            en: messages.en.get(name_key).cloned(),
            zhc: messages.zhc.get(name_key).cloned(),
        },
    }
}

/// Builds base [`GameItem`] entries from `content.csv` and three-language system message tables.
pub fn build_items(contents: &[ContentEntry], messages: &MessageTables) -> Vec<GameItem> {
    contents
        .iter()
        .map(|entry| GameItem {
            id: entry.id,
            kind: entry.kind,
            type_id: entry.type_id,
            type_value: entry.type_value,
            name_key: entry.name_key.clone(),
            names: lookup_trilingual(entry.name_key.as_deref(), messages),
            restores: Some(None),
            revive: Some(None),
            cures: Some(Vec::new()),
        })
        .collect()
}

/// Looks up the three-language title for one [`MapResource`].
pub fn map_title_names(map: &MapResource, messages: &MessageTables) -> TrilingualNames {
    lookup_trilingual(map.title_key.as_deref(), messages)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::{build_items, map_title_names, parse_message_table};
    use crate::export::internal_types::MessageTables;
    use crate::export::resources::{parse_content_csv, parse_map_csv};
    use crate::export::types::{GameItem, ItemKind, TrilingualNames};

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
    fn message_keys_become_clean_three_language_item_and_map_names() {
        let messages = MessageTables {
            ja: parse_message_table(&fixture_text("Data/Message/system_ja.txt")),
            en: parse_message_table(&fixture_text("Data/Message/system_en.txt")),
            zhc: parse_message_table(&fixture_text("Data/Message/system_zhc.txt")),
        };
        let items = build_items(
            &parse_content_csv(&fixture_text("Data/Master/content.csv")),
            &messages,
        );
        assert_eq!(
            items.first(),
            Some(&GameItem {
                id: 101,
                kind: ItemKind::Weapon,
                type_id: Some(2),
                type_value: Some(12),
                name_key: Some("ITEM_TEST_SWORD".to_owned()),
                names: TrilingualNames {
                    ja: Some("テスト剣".to_owned()),
                    en: Some("Test Sword".to_owned()),
                    zhc: Some("测试剑".to_owned()),
                },
                restores: Some(None),
                revive: Some(None),
                cures: Some(Vec::new()),
            })
        );
        assert_eq!(items.get(2).map(|item| item.kind), Some(ItemKind::Gil));

        let maps = parse_map_csv(&fixture_text("Data/Master/map.csv"));
        let map = maps
            .iter()
            .find(|entry| entry.name == "Map_70001")
            .expect("Map_70001 in fixture");
        assert_eq!(
            map_title_names(map, &messages),
            TrilingualNames {
                ja: Some("テスト庭園".to_owned()),
                en: Some("Test Garden".to_owned()),
                zhc: Some("测试庭院".to_owned()),
            }
        );

        let comparison = parse_message_table("KEY\tself.hp < 50")
            .get("KEY")
            .cloned()
            .unwrap_or_default();
        assert_eq!(comparison, "self.hp < 50");
    }

    #[test]
    fn parse_message_table_handles_bom_crlf_escapes_tabs_and_duplicate_keys() {
        let raw = concat!(
            "\u{feff}A\t<IC_BAG>第一行\\n第二行\r\n",
            "NO_TAB_LINE\r\n",
            "   \tignored\r\n",
            "B\tcol1\tcol2\r\n",
            "A\t覆盖值\n",
            "C\tleft\rright",
        );
        let table = parse_message_table(raw);
        let entries: Vec<(&str, &str)> = table
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(
            entries,
            vec![("A", "覆盖值"), ("B", "col1\tcol2"), ("C", "left\rright"),]
        );

        // Literal `\n` stays two characters instead of becoming a real newline.
        let escaped = parse_message_table("MSG\t<IC_ITEM>行一\\n行二");
        assert_eq!(escaped.get("MSG").map(String::as_str), Some("行一\\n行二"));
    }
}
