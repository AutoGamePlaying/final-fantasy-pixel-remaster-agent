//! The six Pixel Remaster titles on Steam.
//!
//! Corresponds to `src/shared/games.ts` (`docs/migration-plan.md` §3, `docs/rust-plan.md` §2).
//! Achievement counts are what the bridge and the achievement tools use to tell how much of a
//! game is done.

use std::fmt::{self, Write as _};

use serde::Serialize;

/// Static metadata for one Final Fantasy Pixel Remaster title.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Game {
    pub key: &'static str,
    pub app_id: u32,
    pub title: &'static str,
    /// Checked against Steam's public achievement list on 2026-10-19.
    pub achievement_count: u32,
    pub label: &'static str,
}

const fn game(
    key: &'static str,
    app_id: u32,
    title: &'static str,
    achievement_count: u32,
    label: &'static str,
) -> Game {
    Game {
        key,
        app_id,
        title,
        achievement_count,
        label,
    }
}

/// Registry of all six Pixel Remaster titles in release order (`ff1`..`ff6`).
pub const GAMES: [Game; 6] = [
    game("ff1", 1_173_770, "FINAL FANTASY", 24, "FF1"),
    game("ff2", 1_173_780, "FINAL FANTASY II", 28, "FF2"),
    game("ff3", 1_173_790, "FINAL FANTASY III", 31, "FF3"),
    game("ff4", 1_173_800, "FINAL FANTASY IV", 30, "FF4"),
    game("ff5", 1_173_810, "FINAL FANTASY V", 39, "FF5"),
    game("ff6", 1_173_820, "FINAL FANTASY VI", 37, "FF6"),
];

const fn sum_achievements(games: &[Game]) -> u32 {
    let mut total = 0;
    let mut index = 0;
    while index < games.len() {
        total += games[index].achievement_count;
        index += 1;
    }
    total
}

/// Sum of Steam achievement counts across all six titles.
pub const TOTAL_ACHIEVEMENTS: u32 = sum_achievements(&GAMES);

/// Error returned when a game key or Steam App ID is not in [`GAMES`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownGame {
    message: String,
}

impl UnknownGame {
    /// Returns the Chinese error message matching `UnknownGame` in `src/shared/games.ts`.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for UnknownGame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for UnknownGame {}

/// The Chinese name the sidebar and total-control card show.
fn chinese_title(key: &str) -> Option<&'static str> {
    match key {
        "ff1" => Some("最终幻想"),
        "ff2" => Some("最终幻想II"),
        "ff3" => Some("最终幻想III"),
        "ff4" => Some("最终幻想IV"),
        "ff5" => Some("最终幻想V"),
        "ff6" => Some("最终幻想VI"),
        _ => None,
    }
}

/// Returns the display title for a game key, matching `titleOf` in `src/shared/games.ts`.
///
/// Mirrors TS verbatim: exact lowercase keys (`"ff1"`..`"ff6"`) resolve to the Chinese title,
/// while mixed-case keys (such as `"FF5"`) miss the `TITLES` table and fall back to `by_key(key)?.title`.
pub fn title_of(key: &str) -> Result<&'static str, UnknownGame> {
    if let Some(title) = chinese_title(key) {
        return Ok(title);
    }
    Ok(by_key(key)?.title)
}

/// Returns `"FF5 · 最终幻想V"`, the one heading every game-scoped panel uses.
pub fn game_heading(key: &str) -> Result<String, UnknownGame> {
    let found = by_key(key)?;
    let title = title_of(found.key)?;
    Ok(format!("{} · {title}", found.label))
}

/// Looks up a title by case-insensitive key (`"ff1"`..`"ff6"`).
pub fn by_key(key: &str) -> Result<&'static Game, UnknownGame> {
    let wanted = key.to_lowercase();
    for item in &GAMES {
        if item.key == wanted {
            return Ok(item);
        }
    }
    let known = GAMES
        .iter()
        .map(|item| item.key)
        .collect::<Vec<_>>()
        .join(", ");
    Err(UnknownGame {
        message: format!("未知的作品 {},可选:{known}", python_repr(key)),
    })
}

/// Looks up a title by its Steam App ID.
pub fn by_app_id(app_id: u32) -> Result<&'static Game, UnknownGame> {
    for item in &GAMES {
        if item.app_id == app_id {
            return Ok(item);
        }
    }
    Err(UnknownGame {
        message: format!("未知的 App ID {app_id}"),
    })
}

/// Python's `repr` for a string, mirroring `pythonRepr` in `src/shared/games.ts` so the
/// unknown-key message matches the reference behaviour.
fn python_repr(value: &str) -> String {
    let mut quoted = String::from("'");
    for ch in value.chars() {
        let code = ch as u32;
        match ch {
            '\\' => quoted.push_str("\\\\"),
            '\'' => quoted.push_str("\\'"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            _ if code < 0x20 || code == 0x7f => {
                let _ = write!(quoted, "\\x{code:02x}");
            }
            _ => quoted.push(ch),
        }
    }
    quoted.push('\'');
    quoted
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::PathBuf;

    use serde::Deserialize;

    use super::{GAMES, TOTAL_ACHIEVEMENTS, by_app_id, by_key, game_heading, title_of};

    #[derive(Debug, Deserialize, PartialEq, Eq)]
    struct FixtureGame {
        key: String,
        app_id: u32,
        title: String,
        achievement_count: u32,
        label: String,
    }

    #[derive(Debug, Deserialize)]
    struct GamesFixture {
        games: Vec<FixtureGame>,
        total_achievements: u32,
        by_key: BTreeMap<String, String>,
        by_app_id: BTreeMap<String, String>,
        unknown_key: String,
        unknown_app_id: String,
    }

    fn load_fixture() -> GamesFixture {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("games.json");
        let content = fs::read_to_string(&path).expect("test/fixtures/games.json must exist");
        serde_json::from_str(&content).expect("test/fixtures/games.json must be valid JSON")
    }

    #[test]
    fn registry_matches_steam_titles_and_achievement_total() {
        let fixture = load_fixture();
        let actual: Vec<FixtureGame> = GAMES
            .iter()
            .map(|item| FixtureGame {
                key: item.key.to_string(),
                app_id: item.app_id,
                title: item.title.to_string(),
                achievement_count: item.achievement_count,
                label: item.label.to_string(),
            })
            .collect();
        assert_eq!(actual, fixture.games);
        assert_eq!(TOTAL_ACHIEVEMENTS, fixture.total_achievements);
    }

    #[test]
    fn by_key_is_case_insensitive_and_by_app_id_finds_same_titles() {
        let fixture = load_fixture();
        for (key, expected) in &fixture.by_key {
            let found = by_key(key).expect("known game key must resolve");
            assert_eq!(found.key, expected);
        }
        for (app_id_text, expected) in &fixture.by_app_id {
            let app_id: u32 = app_id_text.parse().expect("fixture app_id must be u32");
            let found = by_app_id(app_id).expect("known app_id must resolve");
            assert_eq!(found.key, expected);
        }
    }

    #[test]
    fn unknown_keys_and_app_ids_use_expected_error_messages() {
        let fixture = load_fixture();
        let err = by_key("ff7").expect_err("ff7 must be rejected");
        assert_eq!(err.to_string(), fixture.unknown_key);
        assert_eq!(err.message(), fixture.unknown_key);

        let err_id = by_app_id(42).expect_err("app id 42 must be rejected");
        assert_eq!(err_id.to_string(), fixture.unknown_app_id);

        let escaped = by_key("a'b\\c\n\r\t\x00\x1f\x7f").expect_err("escaped key must fail");
        assert_eq!(
            escaped.to_string(),
            "未知的作品 'a\\'b\\\\c\\n\\r\\t\\x00\\x1f\\x7f',可选:ff1, ff2, ff3, ff4, ff5, ff6"
        );
    }

    #[test]
    fn title_of_and_game_heading_match_ts_behaviour() {
        assert_eq!(title_of("ff1"), Ok("最终幻想"));
        assert_eq!(title_of("ff5"), Ok("最终幻想V"));
        // TS `TITLES[key] ?? byKey(key).title` does not lowercase before checking TITLES.
        assert_eq!(title_of("FF5"), Ok("FINAL FANTASY V"));
        assert!(title_of("ff7").is_err());

        assert_eq!(game_heading("ff5"), Ok("FF5 · 最终幻想V".to_string()));
        assert_eq!(game_heading("FF5"), Ok("FF5 · 最终幻想V".to_string()));
        assert!(game_heading("ff7").is_err());
    }
}
