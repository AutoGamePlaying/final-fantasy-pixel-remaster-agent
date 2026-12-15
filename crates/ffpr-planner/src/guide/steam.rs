//! Parse the Steam Community guides for FINAL FANTASY V (Pixel Remaster, app 1173810):
//! the full walkthrough (77 sections: shops with prices, each area's monsters by bestiary number,
//! boss stat tables with weaknesses, strategies) and the simplified bestiary (bestiary number ->
//! English name for every enemy).
//!
//! Corresponds to `src/planner/guide/steam.ts` (`docs/migration-plan.md` §3 and `docs/rust-plan.md` §2).
//! The pages are cached by the old Python tool; this module only parses, it never downloads.

use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::js_trim;
use super::ludo::unescape_html;

pub const APP: u32 = 1_173_810;
pub const WALKTHROUGH: &str = "https://steamcommunity.com/sharedfiles/filedetails/?id=2651014732";
pub const BESTIARY: &str = "https://steamcommunity.com/sharedfiles/filedetails/?id=2682517364";
pub const MISSABLES: &str = "https://steamcommunity.com/sharedfiles/filedetails/?id=2651019340";

pub const SHOP_KINDS: [(&str, &str); 8] = [
    ("Inn", "旅店"),
    ("Items", "道具"),
    ("Weapons", "武器"),
    ("Armor", "防具"),
    ("Shields", "盾"),
    ("Helmets", "头盔"),
    ("Accessories", "饰品"),
    ("Magic", "魔法"),
];

const TABLE_WORDS: [&str; 10] = [
    "Item",
    "Service",
    "Cost",
    "Description",
    "ID",
    "MONSTER",
    "HP",
    "MP",
    "GIL",
    "EXP",
];

// Static regexes are compile-time constants and cannot fail to compile.
static ENTRY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([0-9]{1,3})\.\s+(.+)$").expect("valid static regex"));

static BR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<br\s*/?>").expect("valid static regex"));

static BLOCK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<(div|td|th|tr|li|p)[^>]*>").expect("valid static regex"));

static TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<[^>]+>").expect("valid static regex"));

static COMMENT_THREAD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"<div class="commentthread|<div id="commentthread"#).expect("valid static regex")
});

static CHEST_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[([0-9]+)(?:-[0-9]+)?/225\]").expect("valid static regex"));

static HIDDEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{([0-9]+)(?:-[0-9]+)?/46\}").expect("valid static regex"));

static STARTS_UPPER_LU_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\p{Lu}").expect("valid static regex"));

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShopGood {
    pub name: String,
    pub cost: Option<i64>,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShopTable {
    #[serde(rename = "where")]
    pub place: String,
    pub kind: String,
    pub goods: Vec<ShopGood>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TreasureKind {
    Chest,
    Hidden,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Treasure {
    pub kind: TreasureKind,
    pub n: i64,
    #[serde(rename = "where")]
    pub place: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteamSection {
    pub title: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shops: Option<Vec<ShopTable>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub treasures: Option<Vec<Treasure>>,
}

/// Maps an English Steam shop heading to its Chinese shop kind label.
pub fn shop_kind(heading: &str) -> Option<&'static str> {
    SHOP_KINDS
        .iter()
        .find_map(|&(key, value)| (key == heading).then_some(value))
}

fn is_ascii_digits(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
}

/// A section's HTML as lines of text (table cells one per line, as Steam renders them).
pub fn clean(fragment: &str) -> String {
    let text = BR_RE.replace_all(fragment, "\n");
    let text = BLOCK_RE.replace_all(&text, "\n");
    let text = unescape_html(&TAG_RE.replace_all(&text, ""));
    text.split('\n')
        .map(js_trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// `[{"title", "text"}]` in guide order.
pub fn sections(page: &str) -> Vec<SteamSection> {
    let mut out = Vec::new();
    for part in page.split(r#"<div class="subSectionTitle">"#).skip(1) {
        let (title, mut body) = match part.find("</div>") {
            Some(title_end) => (&part[..title_end], &part[title_end + "</div>".len()..]),
            None => (part, ""),
        };
        if let Some(next_section) = body.find(r#"<div class="subSectionTitle">"#) {
            body = &body[..next_section];
        }
        // The guide's footer and comments follow the last section.
        if let Some(comment_match) = COMMENT_THREAD_RE.find(body) {
            body = &body[..comment_match.start()];
        }
        out.push(SteamSection {
            title: clean(title),
            text: clean(body),
            shops: None,
            treasures: None,
        });
    }
    out
}

/// Bestiary number -> English name, from the simplified bestiary's list.
pub fn bestiary(page: &str) -> BTreeMap<i64, String> {
    let mut names = BTreeMap::new();
    for line in clean(page).split('\n') {
        let Some(captures) = ENTRY_RE.captures(line) else {
            continue;
        };
        let (Some(num_match), Some(name_match)) = (captures.get(1), captures.get(2)) else {
            continue;
        };
        let Ok(number) = num_match.as_str().parse::<i64>() else {
            continue;
        };
        names
            .entry(number)
            .or_insert_with(|| js_trim(name_match.as_str()).to_owned());
    }
    names
}

/// A sub-area heading in the walkthrough (`"Test Tower - 5F"`, `"Test Cavern"`): short, no sentence
/// punctuation, not a table cell, not a monster's name (`skip`: the bestiary's names, which the
/// monster tables put on lines of their own).
pub fn is_place(line: &str, skip: &HashSet<String>) -> bool {
    !skip.contains(line)
        && line.chars().count() <= 40
        && !line.chars().any(|ch| {
            matches!(
                ch,
                '.' | '!' | '?' | ':' | ',' | ';' | '{' | '}' | '[' | ']' | '(' | ')'
            )
        })
        && !is_ascii_digits(line)
        && !TABLE_WORDS.contains(&line)
        && shop_kind(line).is_none()
        && STARTS_UPPER_LU_RE.is_match(line)
}

/// Chests (`[n/225]`) and hidden items (`{n/46}`) of a section: the line that finds them, with its
/// running number and the sub-area heading above it.
pub fn treasures(section: &SteamSection, skip: &HashSet<String>) -> Vec<Treasure> {
    let mut out = Vec::new();
    let mut place = section.title.as_str();
    for line in section.text.split('\n') {
        if is_place(line, skip) {
            place = line;
        }
        for (kind, mark) in [
            (TreasureKind::Chest, &*CHEST_RE),
            (TreasureKind::Hidden, &*HIDDEN_RE),
        ] {
            if let Some(captures) = mark.captures(line)
                && let Some(num_match) = captures.get(1)
                && let Ok(n) = num_match.as_str().parse::<i64>()
            {
                let stripped = mark.replace_all(line, "");
                out.push(Treasure {
                    kind,
                    n,
                    place: place.to_owned(),
                    text: js_trim(&stripped).to_owned(),
                });
            }
        }
    }
    out
}

/// The shop tables of a section: `[{"where", "kind", "goods": [{"name", "cost", "note"}]}]`.
/// Tables run category, header cells, then name / cost / description triples (the inn: service
/// / cost pairs); a price cell sometimes reads `"Cost"` instead of a number.
pub fn shops(section: &SteamSection, skip: &HashSet<String>) -> Vec<ShopTable> {
    let lines: Vec<&str> = section.text.split('\n').collect();
    let mut out = Vec::new();
    let mut place = section.title.as_str();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let next_header = lines.get(index + 1).copied();
        if let Some(category) = shop_kind(line)
            && matches!(next_header, Some("Item" | "Service"))
        {
            let width = if next_header == Some("Service") { 2 } else { 3 };
            index += 1 + width; // past the header cells
            let mut goods = Vec::new();
            while index + width - 1 < lines.len() {
                let name = lines[index];
                let cost_text = lines[index + 1];
                if !(is_ascii_digits(cost_text) || cost_text == "Cost")
                    || TABLE_WORDS.contains(&name)
                {
                    break;
                }
                let note = if width == 3 { lines[index + 2] } else { "" };
                goods.push(ShopGood {
                    name: name.to_owned(),
                    cost: if is_ascii_digits(cost_text) {
                        cost_text.parse::<i64>().ok()
                    } else {
                        None
                    },
                    note: note.to_owned(),
                });
                index += width;
            }
            if !goods.is_empty() {
                out.push(ShopTable {
                    place: place.to_owned(),
                    kind: category.to_owned(),
                    goods,
                });
            }
            continue;
        }
        if is_place(line, skip) {
            place = line;
        }
        index += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::fs;
    use std::path::Path;

    use super::{ShopGood, Treasure, TreasureKind, bestiary, is_place, sections, shops, treasures};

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
    fn steam_sections_keep_guide_order_titles_and_text() {
        let walkthrough = sections(&fixture(&["steam", "walkthrough.html"]));
        let titles: Vec<&str> = walkthrough.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(
            titles,
            vec![
                "Test Town",
                "Tower of Test Town",
                "Test Market",
                "Test Wreck",
                "Test Skyship: Part I",
                "Test Cave",
                "Test Village",
            ]
        );
        assert!(walkthrough[0].text.contains("Rest\n12"));
        assert!(
            walkthrough[0]
                .text
                .contains("Open the chest for a Test Ring. [7/225]")
        );
        let last = walkthrough.last().expect("non-empty walkthrough");
        assert!(last.text.contains("End of the test walkthrough."));
        assert!(!last.text.contains("Comments after the walkthrough"));
    }

    #[test]
    fn steam_bestiary_reads_number_to_english_name_and_keeps_first_duplicate() {
        let map = bestiary(&fixture(&["steam", "bestiary.html"]));
        let entries: Vec<(i64, String)> = map.into_iter().collect();
        assert_eq!(
            entries,
            vec![
                (1, "Moss Pup".to_owned()),
                (2, "Cave Wisp".to_owned()),
                (90, "Test Chieftain☆".to_owned()),
                (99, "Test Behemoth".to_owned()),
            ]
        );
    }

    #[test]
    fn steam_shop_tables_carry_where_kind_price_and_description() {
        let walkthrough = sections(&fixture(&["steam", "walkthrough.html"]));
        let names: HashSet<String> = bestiary(&fixture(&["steam", "bestiary.html"]))
            .into_values()
            .collect();
        let tables = shops(&walkthrough[0], &names);
        let headers: Vec<(&str, &str)> = tables
            .iter()
            .map(|t| (t.place.as_str(), t.kind.as_str()))
            .collect();
        assert_eq!(
            headers,
            vec![
                ("Test Town", "旅店"),
                ("Test Town - Armory", "武器"),
                ("Test Town - Magic Shop", "魔法"),
            ]
        );
        assert_eq!(
            tables[0].goods,
            vec![ShopGood {
                name: "Rest".to_owned(),
                cost: Some(12),
                note: String::new(),
            }]
        );
        assert_eq!(
            tables[1].goods,
            vec![
                ShopGood {
                    name: "Test Blade".to_owned(),
                    cost: Some(150),
                    note: "Attack +8".to_owned(),
                },
                ShopGood {
                    name: "Test Guard".to_owned(),
                    cost: None,
                    note: "Defense +5".to_owned(),
                },
            ]
        );
        assert_eq!(
            tables[2].goods,
            vec![ShopGood {
                name: "Test Spark".to_owned(),
                cost: Some(90),
                note: "Zaps one foe.".to_owned(),
            }]
        );
    }

    #[test]
    fn steam_treasures_mark_chests_and_hidden_items_with_their_sub_area() {
        let walkthrough = sections(&fixture(&["steam", "walkthrough.html"]));
        let names: HashSet<String> = bestiary(&fixture(&["steam", "bestiary.html"]))
            .into_values()
            .collect();
        assert_eq!(
            treasures(&walkthrough[0], &names),
            vec![
                Treasure {
                    kind: TreasureKind::Hidden,
                    n: 3,
                    place: "Test Town".to_owned(),
                    text: "Inspect the blue pot for a Test Herb.".to_owned(),
                },
                Treasure {
                    kind: TreasureKind::Chest,
                    n: 7,
                    place: "Test Tower - 2F".to_owned(),
                    text: "Open the chest for a Test Ring.".to_owned(),
                },
            ]
        );
        let empty = HashSet::new();
        assert_eq!(treasures(&walkthrough[0], &empty)[1].place, "Moss Pup");
    }

    #[test]
    fn is_place_rejects_sentences_table_cells_and_monster_names() {
        let names: HashSet<String> = bestiary(&fixture(&["steam", "bestiary.html"]))
            .into_values()
            .collect();
        let empty = HashSet::new();
        assert!(is_place("Test Cavern - 1F", &empty));
        assert!(!is_place("Open the chest.", &empty));
        assert!(!is_place("Cost", &empty));
        assert!(is_place("Moss Pup", &empty));
        assert!(!is_place("Moss Pup", &names));
        assert!(!is_place("12", &empty));
        assert!(!is_place("Weapons", &empty));
    }
}
