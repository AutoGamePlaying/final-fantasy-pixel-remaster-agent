//! Read a ludo.guide walkthrough into structured chapters: steps, tips, monsters with bestiary
//! numbers, bosses, items, and the chapter order.
//!
//! Corresponds to `src/planner/guide/ludo.ts` (`docs/migration-plan.md` §3 and `docs/rust-plan.md` §2).
//! The pages are cached under `knowledge_dir(game)` and never committed: this module only parses,
//! it never downloads.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::{is_ascii_word_byte, js_trim};

pub const BASE: &str = "https://www.ludo.guide/guide/final-fantasy-v";
pub const INDEX: &str = BASE;

const HEADINGS: [&str; 3] = ["Prerequisites", "Walkthrough", "Tips"];
const END: &str = "More in this chapter";
const PRONOUNS: [&str; 7] = ["he", "she", "it", "they", "this", "that", "the"];

// Static regexes are compile-time constants and cannot fail to compile.
static SLUG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"href="/guide/final-fantasy-v/([a-z0-9-]+)""#).expect("valid static regex")
});

// Mirrors `/(?<!\d)(\d{3})\s+([A-Za-z][^()]*?)\s*\((Level[^)]*)\)\s*:?\s*/g`.
// The `(?<!\d)` negative lookbehind is enforced manually in `monsters_in`.
static MONSTER_HEAD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"([0-9]{3})\s+([A-Za-z][^()]*?)\s*\((Level[^)]*)\)\s*:?\s*")
        .expect("valid static regex")
});

// Weakness prose for bosses without a numbered row: "Test Behemoth's weakness is Ice, ..."
static BOSS_WEAK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"([A-Z][A-Za-z' -]{2,40}?)(?:'s)?\s+(?:weaknesses are|weakness is|is weak to|are weak to)\s+([^.;]+)",
    )
    .expect("valid static regex")
});

static STEP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([0-9]{1,2})\s+(.+)$").expect("valid static regex"));

static STRIP_HIDDEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)<script.*?</script>|<style.*?</style>|<!--.*?-->").expect("valid static regex")
});

static BLOCK_BREAK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)<(br|/p|/li|/h[1-6]|/div|/tr|/dt|/dd)[^>]*>").expect("valid static regex")
});

static TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<[^>]+>").expect("valid static regex"));

static HORIZONTAL_SPACE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[ \t\u{00a0}]+").expect("valid static regex"));

static H1_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<h1[^>]*>(.*?)</h1>").expect("valid static regex"));

static INSIDE_LOOKAHEAD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[A-Z][A-Za-z ]+:|Level|HP)").expect("valid static regex"));

static ELEMENT_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:Weak|Absorb|Immune|Null)(?-u:\b)").expect("valid static regex")
});

static DETAIL_STEAL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)((?-u:\b)Steals?(?-u:\b)\s*:?)(\s*)").expect("valid static regex")
});

static DETAIL_DROP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)((?-u:\b)Drops?(?-u:\b)\s*:?)(\s*)").expect("valid static regex")
});

static DETAIL_BLUE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)((?-u:\b)Blue Magic(?-u:\b)\s*:?)(\s*)").expect("valid static regex")
});

static DETAIL_COMMA_STOP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^,\s*(?:Drops?|Weak|Absorb|Immune|Null|Blue Magic)")
        .expect("valid static regex")
});

// Prefix part of `ATTRIBUTE`; lookahead `(?=(?:[.;)]|\b(?:Weak|Absorb|Immune|Null)\b|$))`
// is scanned explicitly in `attributes_of`.
static ATTRIBUTE_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?-u:\b)(Weak(?:ness(?:es)?)?|Absorb(?:s|ed)?|Immune|Null(?:ifies)?)(?-u:\b)\s*(?:to|are|is|against|:|---)?\s*",
    )
    .expect("valid static regex")
});

static ATTRIBUTE_NEXT_KEYWORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:Weak|Absorb|Immune|Null)(?-u:\b)").expect("valid static regex")
});

static EXTIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"extit\{([^}]*)\}").expect("valid static regex"));

static PAREN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\([^)]*\)").expect("valid static regex"));

static NONE_ATTR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:none|nothing|no elements?|-)(?-u:\b)").expect("valid static regex")
});

static ATTR_SPLIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s*(?:,|and|/|&)\s*").expect("valid static regex"));

static NON_ALPHA_SPACE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^A-Za-z ]").expect("valid static regex"));

static MULTISPACE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").expect("valid static regex"));

static STOP_ATTR_WORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:but|can|it|use|drop|steal|blue|level|hp|when|alone|susceptible|physical)$")
        .expect("valid static regex")
});

static DIGITS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[0-9]+").expect("valid static regex"));

static ENTITY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"&(?:#([0-9]+)|#x([0-9a-fA-F]+)|([A-Za-z][A-Za-z0-9]+));")
        .expect("valid static regex")
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Monster {
    /// The bestiary number (the game's PictureBook id).
    pub book: i64,
    pub name: String,
    pub area: String,
    pub level: Option<i64>,
    pub hp: Option<i64>,
    /// English element names, as the guide writes them.
    pub weak: Vec<String>,
    pub absorb: Vec<String>,
    pub immune: Vec<String>,
    pub steal: String,
    pub drop: String,
    /// Blue magic it teaches.
    pub blue: String,
    /// Anything else in the parentheses.
    pub notes: String,
    /// The guide's own numbered row, for the one-monster note (task 11).
    pub row: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chapter {
    pub slug: String,
    pub title: String,
    pub url: String,
    pub summary: String,
    pub prerequisites: Vec<String>,
    pub steps: Vec<String>,
    pub tips: Vec<String>,
    pub monsters: Vec<Monster>,
    /// Area -> boss names.
    pub bosses: BTreeMap<String, Vec<String>>,
    /// Area -> items.
    pub items: BTreeMap<String, Vec<String>>,
    pub previous: String,
    pub next: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonsterAttributes {
    pub weak: Vec<String>,
    pub absorb: Vec<String>,
    pub immune: Vec<String>,
}

/// Python's `dataclasses.asdict` for a [`Chapter`]: a plain, deep copy.
pub fn as_dict(chapter: &Chapter) -> Chapter {
    chapter.clone()
}

/// Chapter slugs in the index's order, unsectioned duplicates and `"about"` removed.
pub fn slugs(index_html: &str) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for captures in SLUG_RE.captures_iter(index_html) {
        if let Some(slug) = captures.get(1).map(|m| m.as_str())
            && !slug.is_empty()
            && slug != "about"
            && !seen.iter().any(|existing| existing == slug)
        {
            seen.push(slug.to_owned());
        }
    }
    seen
}

pub fn text_lines(page: &str) -> Vec<String> {
    let text = STRIP_HIDDEN_RE.replace_all(page, "");
    let text = BLOCK_BREAK_RE.replace_all(&text, "\n");
    let text = unescape_html(&TAG_RE.replace_all(&text, " "));
    text.split('\n')
        .map(|line| {
            let collapsed = HORIZONTAL_SPACE_RE.replace_all(line, " ");
            js_trim(&collapsed).to_owned()
        })
        .filter(|line| !line.is_empty())
        .collect()
}

/// The first monster row on a line, or `None`; rows may share a line with prose.
pub fn parse_monster(line: &str, area: &str) -> Option<Monster> {
    monsters_in(line, area).into_iter().next()
}

struct MonsterHeadMatch<'a> {
    start: usize,
    end: usize,
    number: &'a str,
    name: &'a str,
    inside: &'a str,
}

/// Every numbered monster row on a line. A guide page may put several rows in one walkthrough
/// step (`"Enemies: 001 Moss Pup (...) ... 002 Cave Wisp (...) ..."`), so a row is not
/// necessarily a whole line.
pub fn monsters_in(line: &str, area: &str) -> Vec<Monster> {
    let bytes = line.as_bytes();
    let mut matches: Vec<MonsterHeadMatch<'_>> = Vec::new();
    let mut search_from = 0;

    while search_from < line.len() {
        let Some(captures) = MONSTER_HEAD_RE.captures_at(line, search_from) else {
            break;
        };
        let Some(full) = captures.get(0) else {
            break;
        };
        let start = full.start();
        // Enforce JS `(?<!\d)`: reject if immediately preceded by an ASCII digit.
        if start > 0 && bytes[start - 1].is_ascii_digit() {
            search_from = start + 1;
            continue;
        }
        let (Some(number), Some(name), Some(inside)) =
            (captures.get(1), captures.get(2), captures.get(3))
        else {
            search_from = full.end().max(start + 1);
            continue;
        };
        matches.push(MonsterHeadMatch {
            start,
            end: full.end(),
            number: number.as_str(),
            name: name.as_str(),
            inside: inside.as_str(),
        });
        search_from = full.end().max(start + 1);
    }

    let mut out = Vec::with_capacity(matches.len());
    for (index, item) in matches.iter().enumerate() {
        let end = matches.get(index + 1).map_or(line.len(), |next| next.start);
        let after = &line[item.end..end];
        let row = js_trim(&line[item.start..end]);
        let book = item.number.parse::<i64>().unwrap_or(0);
        out.push(monster_from(
            book,
            js_trim(item.name),
            item.inside,
            after,
            area,
            row,
        ));
    }
    out
}

/// Mirrors `inside.split(/,\s*(?=[A-Z][A-Za-z ]+:|Level|HP)/)`.
fn split_inside(inside: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut seg_start = 0;
    let mut cursor = 0;

    while let Some(rel_comma) = inside[cursor..].find(',') {
        let comma_pos = cursor + rel_comma;
        let after_comma = &inside[comma_pos + 1..];
        let ws_len = after_comma
            .char_indices()
            .find(|&(_, ch)| !super::is_js_whitespace(ch))
            .map_or(after_comma.len(), |(idx, _)| idx);
        let next_start = comma_pos + 1 + ws_len;
        if INSIDE_LOOKAHEAD_RE.is_match(&inside[next_start..]) {
            parts.push(&inside[seg_start..comma_pos]);
            seg_start = next_start;
            cursor = next_start;
        } else {
            cursor = comma_pos + 1;
        }
    }
    parts.push(&inside[seg_start..]);
    parts
}

fn monster_from(
    book: i64,
    name: &str,
    inside: &str,
    after: &str,
    area: &str,
    row: &str,
) -> Monster {
    let mut monster = Monster {
        book,
        name: name.to_owned(),
        area: area.to_owned(),
        level: None,
        hp: None,
        weak: Vec::new(),
        absorb: Vec::new(),
        immune: Vec::new(),
        steal: String::new(),
        drop: String::new(),
        blue: String::new(),
        notes: String::new(),
        row: row.to_owned(),
    };
    let mut rest: Vec<&str> = Vec::new();
    for raw in split_inside(inside) {
        let part = js_trim(raw);
        if part.starts_with("Level") {
            monster.level = int_value(part);
        } else if part.starts_with("HP") {
            monster.hp = int_value(part);
        } else if let Some(val) = part.strip_prefix("Steal:") {
            monster.steal = js_trim(val).to_owned();
        } else if let Some(val) = part.strip_prefix("Drop:") {
            monster.drop = js_trim(val).to_owned();
        } else if let Some(val) = part.strip_prefix("Blue Magic:") {
            monster.blue = js_trim(val).to_owned();
        } else if ELEMENT_PREFIX_RE.is_match(part) {
            continue;
        } else if !part.is_empty() {
            rest.push(part);
        }
    }
    let combined = format!("{inside} {after}");
    let attributes = attributes_of(&combined);
    monster.weak = attributes.weak;
    monster.absorb = attributes.absorb;
    monster.immune = attributes.immune;
    // Some guide rows write "Steals ... Weak to ..." after the parentheses.
    if monster.steal.is_empty() {
        monster.steal = detail_of(after, &DETAIL_STEAL_RE);
    }
    if monster.drop.is_empty() {
        monster.drop = detail_of(after, &DETAIL_DROP_RE);
    }
    if monster.blue.is_empty() {
        monster.blue = detail_of(after, &DETAIL_BLUE_RE);
    }
    monster.notes = rest.join(", ");
    monster
}

fn is_detail_terminator(rest: &str) -> bool {
    rest.is_empty() || rest.starts_with('.') || DETAIL_COMMA_STOP_RE.is_match(rest)
}

/// The text after a label such as `"Steals"` or `"Drop:"`, up to the sentence or next label.
///
/// Mirrors `new RegExp(\`${label}\\s*:?\\s*([^.;]+?)(?=\\.|,\\s*(?:Drops?|Weak|Absorb|Immune|Null|Blue Magic)|$)\`, "i")`.
fn detail_of(text: &str, label_re: &Regex) -> String {
    let mut search_from = 0;
    while search_from < text.len() {
        let Some(captures) = label_re.captures_at(text, search_from) else {
            break;
        };
        let Some(full) = captures.get(0) else {
            break;
        };
        let value_start = full.end();
        let ws_non_empty = captures.get(2).is_some_and(|m| !m.as_str().is_empty());

        let tail = &text[value_start..];
        let mut blocked = false;
        for (idx, ch) in tail.char_indices() {
            if idx > 0 && is_detail_terminator(&tail[idx..]) {
                return js_trim(&tail[..idx]).to_owned();
            }
            if ch == '.' || ch == ';' {
                blocked = true;
                break;
            }
        }
        if !blocked && !tail.is_empty() {
            // Reached end of string (`$`) without encountering `.` or `;`.
            return js_trim(tail).to_owned();
        }
        // If greedy `\s*` consumed whitespace right before a terminator (e.g. `"Steals ."`),
        // JS backtracks `\s*` by one whitespace char so `([^.;]+?)` captures it and `.trim()` is `""`.
        if ws_non_empty && is_detail_terminator(tail) {
            return String::new();
        }

        // Advance past this match start by one UTF-8 character.
        let step = text[full.start()..]
            .chars()
            .next()
            .map_or(1, char::len_utf8);
        search_from = full.start() + step;
    }
    String::new()
}

/// Weak, absorb and immune lists from a monster row or a boss sentence (English names).
pub fn attributes_of(source: &str) -> MonsterAttributes {
    let mut result = MonsterAttributes {
        weak: Vec::new(),
        absorb: Vec::new(),
        immune: Vec::new(),
    };
    let text = EXTIT_RE.replace_all(source, "$1");
    let bytes = text.as_bytes();
    let mut search_from = 0;

    while search_from <= text.len() {
        let Some(captures) = ATTRIBUTE_PREFIX_RE.captures_at(&text, search_from) else {
            break;
        };
        let Some(full) = captures.get(0) else {
            break;
        };
        let kind = captures
            .get(1)
            .map_or("", |m| m.as_str())
            .to_ascii_lowercase();
        let value_start = full.end();
        let mut value_end = text.len();

        for (rel_idx, ch) in text[value_start..].char_indices() {
            let pos = value_start + rel_idx;
            if matches!(ch, '.' | ';' | ')') {
                value_end = pos;
                break;
            }
            let at_word_boundary = pos == 0 || !is_ascii_word_byte(bytes[pos - 1]);
            if at_word_boundary && ATTRIBUTE_NEXT_KEYWORD_RE.is_match(&text[pos..]) {
                value_end = pos;
                break;
            }
        }

        let names = split_attributes(&text[value_start..value_end]);
        let target = if kind.starts_with("weak") {
            &mut result.weak
        } else if kind.starts_with("absorb") {
            &mut result.absorb
        } else {
            &mut result.immune
        };
        for name in names {
            if !target.contains(&name) {
                target.push(name);
            }
        }

        search_from = if value_end > full.start() {
            value_end
        } else {
            full.start()
                + text[full.start()..]
                    .chars()
                    .next()
                    .map_or(1, char::len_utf8)
        };
    }

    result
}

fn split_attributes(value: &str) -> Vec<String> {
    let no_dashes = value.replace("---", " ");
    let no_parens = PAREN_RE.replace_all(&no_dashes, " ");
    let cleaned = js_trim(&no_parens);
    if cleaned.is_empty() || NONE_ATTR_RE.is_match(cleaned) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for raw in ATTR_SPLIT_RE.split(cleaned) {
        let alpha = NON_ALPHA_SPACE_RE.replace_all(raw, " ");
        let collapsed = MULTISPACE_RE.replace_all(&alpha, " ");
        let name = js_trim(&collapsed);
        if name.is_empty() || name.split(' ').count() > 2 {
            continue;
        }
        if STOP_ATTR_WORD_RE.is_match(name) {
            continue;
        }
        out.push(name.to_owned());
    }
    out
}

/// Bosses named only in prose (`"Test Behemoth's weaknesses are Ice, Water, and Wind"`).
fn boss_monsters(lines: &[String], area: &str) -> Vec<Monster> {
    let mut out = Vec::new();
    for line in lines {
        for captures in BOSS_WEAK_RE.captures_iter(line) {
            let full = captures.get(0).map_or("", |m| m.as_str());
            let name = js_trim(captures.get(1).map_or("", |m| m.as_str()));
            if name.is_empty() || PRONOUNS.contains(&name.to_lowercase().as_str()) {
                continue;
            }
            let weak = split_attributes(captures.get(2).map_or("", |m| m.as_str()));
            if weak.is_empty() {
                continue;
            }
            out.push(Monster {
                book: 0,
                name: name.to_owned(),
                area: area.to_owned(),
                level: None,
                hp: None,
                weak,
                absorb: Vec::new(),
                immune: Vec::new(),
                steal: String::new(),
                drop: String::new(),
                blue: String::new(),
                notes: String::new(),
                row: js_trim(full).to_owned(),
            });
        }
    }
    out
}

fn int_value(text: &str) -> Option<i64> {
    let stripped = text.replace(',', "");
    DIGITS_RE
        .find(&stripped)
        .and_then(|m| m.as_str().parse::<i64>().ok())
}

pub fn parse(slug: &str, page: &str) -> Chapter {
    let lines = text_lines(page);
    let title = H1_RE
        .captures(page)
        .and_then(|caps| caps.get(1))
        .map_or_else(
            || slug.to_owned(),
            |m| js_trim(&unescape_html(&TAG_RE.replace_all(m.as_str(), ""))).to_owned(),
        );

    let mut chapter = Chapter {
        slug: slug.to_owned(),
        title,
        url: format!("{BASE}/{slug}"),
        summary: String::new(),
        prerequisites: Vec::new(),
        steps: Vec::new(),
        tips: Vec::new(),
        monsters: Vec::new(),
        bosses: BTreeMap::new(),
        items: BTreeMap::new(),
        previous: String::new(),
        next: String::new(),
    };

    let mut section = String::new();
    let mut area = String::new();

    for (index, line) in lines.iter().enumerate() {
        if line == END {
            break;
        }
        if HEADINGS.contains(&line.as_str()) {
            section = line.clone();
            if index > 0 && chapter.summary.is_empty() && section == "Prerequisites" {
                let previous = line_at(&lines, (index as isize) - 1).unwrap_or("");
                chapter.summary = if previous == "⚡" {
                    line_at(&lines, (index as isize) - 2)
                        .unwrap_or("")
                        .to_owned()
                } else {
                    previous.to_owned()
                };
            }
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("Monsters in ")
            .and_then(|s| s.strip_suffix(':'))
        {
            section = "Monsters".to_owned();
            area = rest.to_owned();
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("Bosses in ")
            .and_then(|s| s.strip_suffix(':'))
        {
            section = "Bosses".to_owned();
            area = rest.to_owned();
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("Items in ")
            .and_then(|s| s.strip_suffix(':'))
        {
            section = "Items".to_owned();
            area = rest.to_owned();
            continue;
        }

        match section.as_str() {
            "Prerequisites" => chapter.prerequisites.push(line.clone()),
            "Walkthrough" => {
                if let Some(captures) = STEP_RE.captures(line)
                    && let Some(step) = captures.get(2)
                {
                    chapter.steps.push(step.as_str().to_owned());
                } else if let Some(last) = chapter.steps.last_mut() {
                    last.push(' ');
                    last.push_str(line);
                }
                let monster_area = if area.is_empty() {
                    chapter.title.as_str()
                } else {
                    area.as_str()
                };
                for monster in monsters_in(line, monster_area) {
                    add_monster(&mut chapter, monster);
                }
            }
            "Tips" => chapter.tips.push(line.clone()),
            "Monsters" => {
                for monster in monsters_in(line, &area) {
                    add_monster(&mut chapter, monster);
                }
            }
            "Bosses" => {
                chapter
                    .bosses
                    .entry(area.clone())
                    .or_default()
                    .push(line.clone());
            }
            "Items" => {
                chapter
                    .items
                    .entry(area.clone())
                    .or_default()
                    .push(line.clone());
            }
            _ => {}
        }
    }

    let chapter_title = chapter.title.clone();
    for monster in boss_monsters(&lines, &chapter_title) {
        add_monster(&mut chapter, monster);
    }
    for line in &lines {
        if let Some(prev) = line.strip_prefix("Previous: ") {
            chapter.previous = prev.to_owned();
        } else if let Some(next) = line.strip_prefix("Next: ") {
            chapter.next = next.to_owned();
        }
    }
    chapter
}

/// Add a row found in prose, merging with the numbered row of the same monster.
fn add_monster(chapter: &mut Chapter, monster: Monster) {
    let existing_index = if monster.book > 0 {
        chapter
            .monsters
            .iter()
            .position(|known| known.book == monster.book)
    } else {
        None
    }
    .or_else(|| {
        let lower = monster.name.to_lowercase();
        chapter
            .monsters
            .iter()
            .position(|known| known.name.to_lowercase() == lower)
    });

    let Some(index) = existing_index else {
        chapter.monsters.push(monster);
        return;
    };

    let existing = &mut chapter.monsters[index];
    for weak in monster.weak {
        if !existing.weak.contains(&weak) {
            existing.weak.push(weak);
        }
    }
    for absorb in monster.absorb {
        if !existing.absorb.contains(&absorb) {
            existing.absorb.push(absorb);
        }
    }
    for immune in monster.immune {
        if !existing.immune.contains(&immune) {
            existing.immune.push(immune);
        }
    }
    if existing.book <= 0 && monster.book > 0 {
        existing.book = monster.book;
    }
    if existing.row.is_empty() && !monster.row.is_empty() {
        existing.row = monster.row;
    }
}

/// Python's negative list indexing: `line_at(lines, -1)` is the last line.
fn line_at(lines: &[String], index: isize) -> Option<&str> {
    let resolved = if index >= 0 {
        usize::try_from(index).ok()?
    } else {
        let len = isize::try_from(lines.len()).ok()?;
        usize::try_from(len + index).ok()?
    };
    lines.get(resolved).map(String::as_str)
}

fn named_entity(name: &str) -> Option<&'static str> {
    match name {
        "amp" => Some("&"),
        "lt" => Some("<"),
        "gt" => Some(">"),
        "quot" => Some("\""),
        "apos" => Some("'"),
        "nbsp" => Some("\u{00a0}"),
        "eacute" => Some("é"),
        "mdash" => Some("—"),
        "ndash" => Some("–"),
        "hellip" => Some("…"),
        "lsquo" => Some("‘"),
        "rsquo" => Some("’"),
        "ldquo" => Some("“"),
        "rdquo" => Some("”"),
        "copy" => Some("©"),
        "reg" => Some("®"),
        "times" => Some("×"),
        "laquo" => Some("«"),
        "raquo" => Some("»"),
        _ => None,
    }
}

/// HTML entities decoded matching TS `unescapeHtml` in `src/planner/guide/ludo.ts`.
pub fn unescape_html(text: &str) -> String {
    ENTITY_RE
        .replace_all(text, |captures: &regex::Captures<'_>| {
            let full = captures.get(0).map_or("", |m| m.as_str());
            if let Some(decimal) = captures.get(1) {
                return decimal
                    .as_str()
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .map_or_else(|| full.to_owned(), |ch| ch.to_string());
            }
            if let Some(hexadecimal) = captures.get(2) {
                return u32::from_str_radix(hexadecimal.as_str(), 16)
                    .ok()
                    .and_then(char::from_u32)
                    .map_or_else(|| full.to_owned(), |ch| ch.to_string());
            }
            if let Some(name) = captures.get(3)
                && let Some(decoded) = named_entity(name.as_str())
            {
                return decoded.to_owned();
            }
            full.to_owned()
        })
        .into_owned()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;

    use super::{
        MonsterAttributes, as_dict, attributes_of, monsters_in, parse, parse_monster, slugs,
        text_lines, unescape_html,
    };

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
    fn ludo_parses_chapter_summary_prerequisites_steps_tips_and_links() {
        let village = parse("test-village", &fixture(&["ludo", "test-village.html"]));
        assert_eq!(village.title, "Test Town (Test Village and Cavern)");
        assert_eq!(
            village.summary,
            "A quiet village built only for parser tests."
        );
        assert_eq!(
            village.prerequisites,
            vec!["Test Hero and Test Mage in the party."]
        );
        assert_eq!(village.steps.len(), 3);
        assert_eq!(
            village.steps[1],
            "In the cellar, RUN from the Cave Wisp. The left path holds a chest."
        );
        assert_eq!(
            village.steps[2],
            "The cellar continues past a broken bridge. Then it forks beside a test torch."
        );
        assert_eq!(
            village.tips,
            vec![
                "Cave Wisps in the cellar are very tough; it is recommended to run from them.",
                "The Moss Pup is not dangerous unless it calls a friend.",
                "Test Chieftain waits for a challenger.",
            ]
        );
        assert!(
            !village
                .tips
                .iter()
                .any(|tip| tip == "This afterword must not become a tip.")
        );
        assert_eq!(village.previous, "Test Field & Test Gate");
        assert_eq!(village.next, "Test Tower");
        assert_eq!(
            village.url,
            "https://www.ludo.guide/guide/final-fantasy-v/test-village"
        );
    }

    #[test]
    fn ludo_reads_numbered_monster_rows_with_elements_drops_and_blue_magic() {
        let village = parse("test-village", &fixture(&["ludo", "test-village.html"]));
        assert_eq!(village.monsters.len(), 3);
        let pup = &village.monsters[0];
        let wisp = &village.monsters[1];
        let hopper = &village.monsters[2];

        assert_eq!(pup.book, 1);
        assert_eq!(pup.name, "Moss Pup");
        assert_eq!(pup.area, "Test Cavern");
        assert_eq!(pup.level, Some(3));
        assert_eq!(pup.hp, Some(24));
        assert_eq!(pup.weak, vec!["Fire"]);
        assert_eq!(pup.absorb, vec!["Water"]);
        assert_eq!(pup.immune, vec!["Lightning", "Holy"]);
        assert_eq!(pup.steal, "Test Herb");
        assert_eq!(pup.drop, "Soft Stone");
        assert_eq!(pup.blue, "");
        assert_eq!(
            pup.row,
            "001 Moss Pup (Level 3, HP 24, Steal: Test Herb, Drop: Soft Stone, Weak: Fire, Absorb: Water, Immune: Lightning, Null: Holy)"
        );

        assert!(wisp.weak.is_empty());
        assert_eq!(wisp.blue, "Test Spark");
        assert_eq!(wisp.steal, "Test Tonic");
        assert_eq!(wisp.drop, "Echo Shard");

        assert_eq!(hopper.steal, "Test Herb, Elixir");
        assert_eq!(hopper.drop, "Test Fang");
        assert_eq!(hopper.weak, vec!["Ice", "Water"]);
    }

    #[test]
    fn ludo_keeps_boss_and_item_areas() {
        let village = parse("test-village", &fixture(&["ludo", "test-village.html"]));
        assert_eq!(
            village.bosses,
            BTreeMap::from([(
                "Test Cavern".to_owned(),
                vec!["Test Chieftain, Twin Sentinels".to_owned()]
            )])
        );
        assert_eq!(
            village.items,
            BTreeMap::from([(
                "Test Cavern".to_owned(),
                vec![
                    "Test Shield (Chest)".to_owned(),
                    "Test Ring (Hidden)".to_owned()
                ]
            )])
        );
    }

    #[test]
    fn ludo_strips_scripts_styles_and_comments_from_page_text() {
        let html = [
            "<html><head><title>Test Village</title>",
            "<style>.hidden-style { color: red; }</style>",
            r#"<script>const hiddenScript = "no";</script>"#,
            "</head><body><!-- this comment is hidden -->",
            "<h1>Test Village</h1><div>Visible text.</div></body></html>",
        ]
        .join("\n");
        let lines = text_lines(&html);
        assert!(!lines.iter().any(|line| line.contains("hiddenScript")));
        assert!(!lines.iter().any(|line| line.contains("hidden-style")));
        assert!(!lines.iter().any(|line| line.contains("this comment")));
        assert_eq!(lines.first().map(String::as_str), Some("Test Village"));
    }

    #[test]
    fn several_numbered_monster_rows_may_share_one_walkthrough_line() {
        let cavern = parse("test-cavern", &fixture(&["ludo", "test-cavern.html"]));
        let names: Vec<&str> = cavern.monsters.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["Ash Bat", "Gloom Toad", "Iron Shell", "Test Behemoth"]
        );
        let bat = &cavern.monsters[0];
        let toad = &cavern.monsters[1];
        let shell = &cavern.monsters[2];
        assert_eq!(bat.book, 10);
        assert_eq!(bat.level, Some(9));
        assert_eq!(toad.weak, vec!["Fire"]);
        assert_eq!(toad.blue, "Test Croak");
        assert_eq!(shell.absorb, vec!["Water"]);
        assert_eq!(shell.immune, vec!["Earth"]);
        assert_eq!(
            cavern.bosses,
            BTreeMap::from([("Test Cavern".to_owned(), vec!["Test Behemoth".to_owned()])])
        );
    }

    #[test]
    fn boss_named_only_in_prose_gets_its_weakness_sentence() {
        let cavern = parse("test-cavern", &fixture(&["ludo", "test-cavern.html"]));
        let boss = cavern
            .monsters
            .iter()
            .find(|monster| monster.name == "Test Behemoth")
            .expect("boss exists");
        assert_eq!(boss.book, 0);
        assert_eq!(boss.weak, vec!["Ice", "Water", "Wind"]);
        assert!(boss.row.contains("weaknesses are Ice, Water, and Wind"));
    }

    #[test]
    fn attributes_of_handles_weak_absorb_immune_and_null_lists() {
        assert_eq!(
            attributes_of("Weak: Fire, Ice. Absorb: Water. Immune: Earth. Null: Holy."),
            MonsterAttributes {
                weak: vec!["Fire".to_owned(), "Ice".to_owned()],
                absorb: vec!["Water".to_owned()],
                immune: vec!["Earth".to_owned(), "Holy".to_owned()],
            }
        );
        assert_eq!(
            attributes_of("Weak to nothing"),
            MonsterAttributes {
                weak: vec![],
                absorb: vec![],
                immune: vec![],
            }
        );
        assert_eq!(
            attributes_of("Weak: extit{Fire}"),
            MonsterAttributes {
                weak: vec!["Fire".to_owned()],
                absorb: vec![],
                immune: vec![],
            }
        );
    }

    #[test]
    fn parse_monster_reads_one_row_and_returns_none_for_prose() {
        let monster = parse_monster(
            "005 Test Slime (Level 2, HP 12, Steal: Test Herb)",
            "Test Cave",
        )
        .expect("parses monster");
        assert_eq!(monster.name, "Test Slime");
        assert_eq!(monster.level, Some(2));
        assert!(parse_monster("Just prose about a cave.", "Test Cave").is_none());
        assert!(monsters_in("No rows here.", "Test Cave").is_empty());
    }

    #[test]
    fn ludo_slugs_keep_index_order_without_about_or_duplicates() {
        assert_eq!(
            slugs(&fixture(&["ludo", "index.html"])),
            vec!["test-village", "test-cavern"]
        );
    }

    #[test]
    fn as_dict_is_a_deep_copy() {
        let village = parse("test-village", &fixture(&["ludo", "test-village.html"]));
        let mut copy = as_dict(&village);
        copy.monsters[0].weak.push("Earth".to_owned());
        assert_eq!(village.monsters[0].weak, vec!["Fire"]);
        copy.bosses
            .get_mut("Test Cavern")
            .expect("area exists")
            .push("Another Boss".to_owned());
        assert_eq!(
            village.bosses,
            BTreeMap::from([(
                "Test Cavern".to_owned(),
                vec!["Test Chieftain, Twin Sentinels".to_owned()]
            )])
        );
    }

    #[test]
    fn unescape_html_decodes_named_decimal_and_hexadecimal_entities() {
        assert_eq!(
            unescape_html("A &amp; B &#65; &#x42; &unknown;"),
            "A & B A B &unknown;"
        );
    }
}
