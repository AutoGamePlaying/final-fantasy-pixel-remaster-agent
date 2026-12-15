//! The guide index: read the cached Steam and ludo.guide walkthroughs and answer questions
//! about an area, a monster, a boss, shops and treasure.
//!
//! Corresponds to `src/planner/guide/` (`docs/migration-plan.md` §3 and `docs/rust-plan.md` §2).
//! Only reading is here; the downloader stays in the old repository, and merging guide rows into
//! game data is not migrated.

pub mod kb;
pub mod ludo;
mod paths;
pub mod steam;
pub mod steam_monsters;

pub use kb::{
    DEFAULT_AREA_LIMIT, DEFAULT_MONSTER_CONTEXT, DEFAULT_MONSTER_LIMIT, DEFAULT_MONSTER_NOTE_LIMIT,
    DEFAULT_SEARCH_LIMIT, DEFAULT_SHOPS_LIMIT, DEFAULT_TREASURES_LIMIT, DEFAULT_WARNINGS_LIMIT,
    Guide, GuideAliasTable, GuideError, LoadedGuide, LoadedGuideAliases, guide_aliases_path,
    guide_index_path, load_guide, read_guide_aliases,
};
pub use ludo::{
    BASE as LUDO_BASE, Chapter, INDEX as LUDO_INDEX, Monster, MonsterAttributes, as_dict,
    attributes_of, monsters_in, parse as parse_ludo, parse_monster, slugs, text_lines,
    unescape_html,
};
pub use steam::{
    APP as STEAM_APP, BESTIARY as STEAM_BESTIARY, MISSABLES as STEAM_MISSABLES, SHOP_KINDS,
    ShopGood, ShopTable, SteamSection, Treasure, TreasureKind, WALKTHROUGH as STEAM_WALKTHROUGH,
    bestiary, clean as clean_steam, is_place, sections, shop_kind, shops, treasures,
};
pub use steam_monsters::{GuideSource, SteamAreaMonster, SteamAreaTable, steam_area_tables};

/// ECMAScript whitespace (`WhiteSpace` + `LineTerminator`), matching JS `String.prototype.trim`.
pub(crate) fn is_js_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{feff}'
}

/// Trims ECMAScript whitespace from both ends, matching JS `String.prototype.trim`.
pub(crate) fn js_trim(value: &str) -> &str {
    value.trim_matches(is_js_whitespace)
}

/// ASCII word byte (`[A-Za-z0-9_]`), matching JS `\w` and `\b`.
pub(crate) fn is_ascii_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Unicode scalar value (code point) count, matching JS `Array.from(value).length`.
pub(crate) fn code_point_len(value: &str) -> usize {
    value.chars().count()
}

/// Slices a string by Unicode code point indices `[start, end)`, matching JS `codePointSlice`.
pub(crate) fn code_point_slice(value: &str, start: usize, end: Option<usize>) -> &str {
    let start_byte = value
        .char_indices()
        .nth(start)
        .map_or(value.len(), |(idx, _)| idx);
    let end_byte = match end {
        None => value.len(),
        Some(end_cp) => {
            if end_cp <= start {
                start_byte
            } else {
                value
                    .char_indices()
                    .nth(end_cp)
                    .map_or(value.len(), |(idx, _)| idx)
            }
        }
    };
    &value[start_byte..end_byte]
}
