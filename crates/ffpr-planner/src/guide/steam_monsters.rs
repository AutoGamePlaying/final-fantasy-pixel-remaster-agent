//! The Steam walkthrough's per-area monster tables (task 93 follow-up).
//!
//! Corresponds to `src/planner/guide/steam-monsters.ts` (`docs/migration-plan.md` §3 and
//! `docs/rust-plan.md` §2). Reads `BESTIARY:` tables from walkthrough sections, tolerant of the
//! walkthrough's filler characters and spacing.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::js_trim;
use super::kb::Guide;

// Static regexes are compile-time constants and cannot fail to compile.
static FILLER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("[\u{3164}\u{00a0}\u{200a}\u{200b}\u{200c}\u{feff}]").expect("valid static regex")
});

static MULTISPACE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").expect("valid static regex"));

static AREA_SUFFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s+AREA$").expect("valid static regex"));

static ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9]{3}$").expect("valid static regex"));

static COUNT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9]+$").expect("valid static regex"));

static BM_PREFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^BM\s*:").expect("valid static regex"));

static BLUE_SPLIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i),|;|/|(?-u:\b)and(?-u:\b)").expect("valid static regex"));

/// A guide table's origin; kept apart from the game-data merge's richer source type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideSource {
    pub kind: String,
    #[serde(rename = "ref")]
    pub reference: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteamAreaMonster {
    pub area: String,
    pub book: i64,
    pub name: String,
    pub hp: Option<i64>,
    pub mp: Option<i64>,
    pub gil: Option<i64>,
    pub exp: Option<i64>,
    pub blue_magic: Vec<String>,
    pub source: GuideSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteamAreaTable {
    pub area: String,
    pub section: String,
    pub source: GuideSource,
    pub monsters: Vec<SteamAreaMonster>,
}

fn clean(value: &str) -> String {
    let without_filler = FILLER_RE.replace_all(value, " ");
    let collapsed = MULTISPACE_RE.replace_all(&without_filler, " ");
    js_trim(&collapsed).to_owned()
}

fn blue_names(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in BLUE_SPLIT_RE.split(value) {
        let name = js_trim(part);
        if !name.is_empty() && !out.iter().any(|existing| existing == name) {
            out.push(name.to_owned());
        }
    }
    out
}

fn count_of(value: &str) -> Option<i64> {
    COUNT_RE
        .is_match(value)
        .then(|| value.parse::<i64>().ok())
        .flatten()
}

/// Every `BESTIARY:` table in the walkthrough, in section order. A table starts after the
/// `EXP` header cell; rows are id / name / HP / MP / GIL / EXP with an optional `BM:` line.
/// Anything that does not fit ends the table, so prose after it is ignored.
pub fn steam_area_tables(guide: Option<&Guide>) -> Vec<SteamAreaTable> {
    let Some(guide) = guide else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for section in &guide.walkthrough {
        let lines: Vec<&str> = section.text.split('\n').collect();
        let mut index = 0;
        while index < lines.len() {
            let marker = lines[index];
            let Some(marker_pos) = marker.find("BESTIARY:") else {
                index += 1;
                continue;
            };
            let raw_area = clean(&marker[marker_pos + "BESTIARY:".len()..]);
            let area = js_trim(&AREA_SUFFIX_RE.replace(&raw_area, "")).to_owned();
            if area.is_empty() {
                index += 1;
                continue;
            }
            let mut row = index + 1;
            while row < lines.len() && clean(lines[row]) != "EXP" {
                row += 1;
            }
            row += 1;
            let mut monsters = Vec::new();
            let source = GuideSource {
                kind: "guide".to_owned(),
                reference: format!("steam:{}", section.title),
            };
            while row + 5 < lines.len() {
                let book_text = clean(lines[row]);
                let name = clean(lines[row + 1]);
                let hp = count_of(&clean(lines[row + 2]));
                let mp = count_of(&clean(lines[row + 3]));
                let gil = count_of(&clean(lines[row + 4]));
                let exp = count_of(&clean(lines[row + 5]));
                let (Some(hp), Some(mp), Some(gil), Some(exp)) = (hp, mp, gil, exp) else {
                    break;
                };
                if !ID_RE.is_match(&book_text) || name.is_empty() {
                    break;
                }
                let Ok(book) = book_text.parse::<i64>() else {
                    break;
                };
                row += 6;
                let mut blue = Vec::new();
                if let Some(&next_raw) = lines.get(row) {
                    let next = clean(next_raw);
                    if BM_PREFIX_RE.is_match(&next) {
                        let rest = BM_PREFIX_RE.replace(&next, "");
                        blue = blue_names(&rest);
                        row += 1;
                    }
                }
                monsters.push(SteamAreaMonster {
                    area: area.clone(),
                    book,
                    name,
                    hp: Some(hp),
                    mp: Some(mp),
                    gil: Some(gil),
                    exp: Some(exp),
                    blue_magic: blue,
                    source: source.clone(),
                });
            }
            if !monsters.is_empty() {
                out.push(SteamAreaTable {
                    area,
                    section: section.title.clone(),
                    source,
                    monsters,
                });
            }
            index = row;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;

    use super::{GuideSource, SteamAreaMonster, steam_area_tables};
    use crate::guide::kb::Guide;
    use crate::guide::steam::{bestiary, sections};

    fn fixture(parts: &[&str]) -> String {
        let mut path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("planner")
            .join("guide");
        for part in parts {
            path.push(part);
        }
        fs::read_to_string(&path).expect("fixture file exists")
    }

    #[test]
    fn steam_area_tables_read_stats_blue_magic_and_section_source() {
        let walkthrough = sections(&fixture(&["steam", "walkthrough.html"]));
        let guide = Guide::new(
            walkthrough,
            bestiary(&fixture(&["steam", "bestiary.html"])),
            vec![],
            vec![],
            BTreeMap::new(),
            BTreeMap::new(),
        );
        let tables = steam_area_tables(Some(&guide));
        assert_eq!(tables.len(), 2);

        let cave = &tables[0];
        assert_eq!(cave.area, "TEST CAVERN");
        assert_eq!(cave.section, "Test Cave");
        assert_eq!(
            cave.source,
            GuideSource {
                kind: "guide".to_owned(),
                reference: "steam:Test Cave".to_owned(),
            }
        );
        assert_eq!(
            cave.monsters,
            vec![
                SteamAreaMonster {
                    area: "TEST CAVERN".to_owned(),
                    book: 1,
                    name: "Moss Pup".to_owned(),
                    hp: Some(24),
                    mp: Some(4),
                    gil: Some(6),
                    exp: Some(3),
                    blue_magic: vec!["Test Spark".to_owned(), "Test Ward".to_owned()],
                    source: GuideSource {
                        kind: "guide".to_owned(),
                        reference: "steam:Test Cave".to_owned(),
                    },
                },
                SteamAreaMonster {
                    area: "TEST CAVERN".to_owned(),
                    book: 2,
                    name: "Cave Wisp".to_owned(),
                    hp: Some(40),
                    mp: Some(12),
                    gil: Some(9),
                    exp: Some(5),
                    blue_magic: vec![],
                    source: GuideSource {
                        kind: "guide".to_owned(),
                        reference: "steam:Test Cave".to_owned(),
                    },
                },
            ]
        );
    }

    #[test]
    fn bestiary_marker_with_area_suffix_loses_suffix() {
        let walkthrough = sections(&fixture(&["steam", "walkthrough.html"]));
        let guide = Guide::new(
            walkthrough,
            bestiary(&fixture(&["steam", "bestiary.html"])),
            vec![],
            vec![],
            BTreeMap::new(),
            BTreeMap::new(),
        );
        let tables = steam_area_tables(Some(&guide));
        let field = &tables[1];
        assert_eq!(field.area, "TEST FIELD");
        assert_eq!(field.section, "Test Village");
        let names: Vec<&str> = field.monsters.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, vec!["Stone Hopper"]);
    }

    #[test]
    fn no_guide_means_no_area_tables() {
        assert!(steam_area_tables(None).is_empty());
    }

    #[test]
    fn malformed_row_ends_table_instead_of_inventing_stats() {
        let page = [
            r#"<div class="subSectionTitle">Test Cave</div>"#,
            "<div>BESTIARY:\u{3164}TEST CAVERN<br>",
            "ID<br>MONSTER<br>HP<br>MP<br>GIL<br>EXP<br>",
            "001<br>Moss Pup<br>not-a-number<br>4<br>6<br>3<br>",
            "Prose after the table.</div>",
        ]
        .join("");
        let parsed = Guide::new(
            sections(&page),
            BTreeMap::new(),
            vec![],
            vec![],
            BTreeMap::new(),
            BTreeMap::new(),
        );
        assert!(steam_area_tables(Some(&parsed)).is_empty());
    }

    #[test]
    fn filler_characters_around_marker_and_name_are_ignored() {
        let page = [
            r#"<div class="subSectionTitle">Test Cave</div>"#,
            "<div>BESTIARY:\u{3164}TEST CAVERN<br>",
            "ID<br>MONSTER<br>HP<br>MP<br>GIL<br>EXP<br>",
            "001<br>Moss\u{3164}Pup<br>24<br>4<br>6<br>3<br>",
            "End.</div>",
        ]
        .join("");
        let parsed = Guide::new(
            sections(&page),
            BTreeMap::new(),
            vec![],
            vec![],
            BTreeMap::new(),
            BTreeMap::new(),
        );
        let tables = steam_area_tables(Some(&parsed));
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].area, "TEST CAVERN");
        assert_eq!(tables[0].monsters[0].name, "Moss Pup");
    }
}
