//! The guide knowledge base: what the walkthroughs say about an area, a monster or a boss,
//! looked up by Chinese, Japanese or English name, or by bestiary number.
//!
//! Corresponds to `src/planner/guide/kb.ts` (`docs/migration-plan.md` §3 and `docs/rust-plan.md` §2).
//! The caches live under `knowledge_dir(game)` and are only read here. A missing cache is not an
//! error: [`load_guide`] returns no guide and a Chinese hint to download first.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};
use thiserror::Error;

use super::ludo::{self, Chapter, Monster};
use super::paths::{deps_dir, knowledge_dir};
use super::steam::{ShopGood, ShopTable, SteamSection, Treasure, TreasureKind};
use super::{code_point_len, code_point_slice, is_js_whitespace, js_trim};

/// Default character (code-point) limits and context sizes mirroring TS defaults.
pub const DEFAULT_AREA_LIMIT: usize = 3500;
pub const DEFAULT_MONSTER_CONTEXT: usize = 10;
pub const DEFAULT_MONSTER_LIMIT: usize = 3000;
pub const DEFAULT_WARNINGS_LIMIT: usize = 5;
pub const DEFAULT_MONSTER_NOTE_LIMIT: usize = 300;
pub const DEFAULT_SHOPS_LIMIT: usize = 2500;
pub const DEFAULT_TREASURES_LIMIT: usize = 2500;
pub const DEFAULT_SEARCH_LIMIT: usize = 3000;

// Static regexes are compile-time constants and cannot fail to compile.
static TOUGH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?-u:\b)run(?-u:\b)|tough|avoid|dangerous|careful|one-visit")
        .expect("valid static regex")
});

static BOSS_WORD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)boss").expect("valid static regex"));

static BOSS_PAREN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"([A-Z][A-Za-z' ]{2,30})\s*\(Boss\)").expect("valid static regex")
});

static BOOK_PREFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9]{3}\s").expect("valid static regex"));

static MONSTER_NAME_CLEAN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}' -]").expect("valid static regex"));

pub type GuideAliasTable = BTreeMap<String, Vec<String>>;

#[derive(Debug, Error)]
pub enum GuideError {
    #[error("读不了攻略地名别名 {}:{source}", path.display())]
    ReadAliases {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("读不懂攻略地名别名 {}:{source}", path.display())]
    ParseAliases {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("攻略地名别名 {} 不是 JSON 对象", path.display())]
    AliasesNotObject { path: PathBuf },
    #[error("攻略地名别名 {} 的 {key} 不是数组", path.display())]
    AliasEntryNotArray { path: PathBuf, key: String },
    #[error("读不了攻略索引 {}:{source}", path.display())]
    ReadIndex {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("读不懂攻略索引 {}:{source}", path.display())]
    ParseIndex {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("攻略索引 {} 不是 JSON 对象", path.display())]
    IndexNotObject { path: PathBuf },
    #[error("读不了攻略缓存目录 {}:{source}", path.display())]
    ReadPagesDir {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("读不了攻略缓存页面 {}:{source}", path.display())]
    ReadLudoPage {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

/// `<deps>/guide-aliases/<game>.json`: local localization aliases, never committed.
pub fn guide_aliases_path(game: &str, deps_override: Option<&Path>) -> PathBuf {
    deps_dir(deps_override)
        .join("guide-aliases")
        .join(format!("{game}.json"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedGuideAliases {
    pub aliases: GuideAliasTable,
    pub message: String,
}

/// Read the local alias table. A missing file is normal before it is exported: return an empty
/// table and a Chinese hint instead of returning an error.
pub fn read_guide_aliases(
    game: &str,
    deps_override: Option<&Path>,
) -> Result<LoadedGuideAliases, GuideError> {
    let path = guide_aliases_path(game, deps_override);
    let body = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(LoadedGuideAliases {
                aliases: GuideAliasTable::new(),
                message: format!("攻略地名别名不存在({})，先导出别名再查。", path.display()),
            });
        }
        Err(source) => return Err(GuideError::ReadAliases { path, source }),
    };

    let parsed: Value = serde_json::from_str(&body).map_err(|source| GuideError::ParseAliases {
        path: path.clone(),
        source,
    })?;
    let Some(object) = parsed.as_object() else {
        return Err(GuideError::AliasesNotObject { path });
    };

    let mut aliases = GuideAliasTable::new();
    for (key, value) in object {
        let Some(items) = value.as_array() else {
            return Err(GuideError::AliasEntryNotArray {
                path,
                key: key.clone(),
            });
        };
        let strings: Vec<String> = items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect();
        aliases.insert(key.clone(), strings);
    }
    Ok(LoadedGuideAliases {
        aliases,
        message: String::new(),
    })
}

/// `<deps>/knowledge/<game>/guide.json`: the index the old Python downloader writes.
pub fn guide_index_path(game: &str, deps_override: Option<&Path>) -> PathBuf {
    knowledge_dir(game, deps_override).join("guide.json")
}

/// A loaded guide, plus Chinese hints for anything that was missing on disk.
#[derive(Debug, Clone)]
pub struct LoadedGuide {
    pub guide: Option<Guide>,
    pub message: String,
}

/// Load one game's cached guide and local aliases. Missing files are normal before the first
/// download or alias export: return no guide / empty aliases plus a Chinese hint instead of
/// failing, so the planner can keep going without them.
pub fn load_guide(game: &str, deps_override: Option<&Path>) -> Result<LoadedGuide, GuideError> {
    let path = guide_index_path(game, deps_override);
    let alias_result = read_guide_aliases(game, deps_override)?;
    let guide = Guide::load(&path, alias_result.aliases)?;
    let mut missing = Vec::new();
    if guide.is_none() {
        missing.push(format!(
            "攻略缓存不存在({})，先下载攻略再查。",
            path.display()
        ));
    }
    if !alias_result.message.is_empty() {
        missing.push(alias_result.message);
    }
    Ok(LoadedGuide {
        guide,
        message: missing.join("；"),
    })
}

#[derive(Debug, Clone)]
pub struct Guide {
    pub walkthrough: Vec<SteamSection>,
    pub bestiary: BTreeMap<i64, String>,
    pub ludo: Vec<Chapter>,
    pub missables: Vec<SteamSection>,
    pub sources: BTreeMap<String, String>,
    pub aliases: GuideAliasTable,
}

impl Guide {
    pub fn new(
        walkthrough: Vec<SteamSection>,
        bestiary: BTreeMap<i64, String>,
        ludo: Vec<Chapter>,
        missables: Vec<SteamSection>,
        sources: BTreeMap<String, String>,
        aliases: GuideAliasTable,
    ) -> Self {
        Self {
            walkthrough,
            bestiary,
            ludo,
            missables,
            sources,
            aliases,
        }
    }

    pub fn aliases_for(&self, section_title: &str) -> &[String] {
        self.aliases
            .get(section_title)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn load(path: &Path, aliases: GuideAliasTable) -> Result<Option<Self>, GuideError> {
        let body = match fs::read_to_string(path) {
            Ok(content) => content,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(GuideError::ReadIndex {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };

        let parsed: Value =
            serde_json::from_str(&body).map_err(|source| GuideError::ParseIndex {
                path: path.to_path_buf(),
                source,
            })?;
        let Some(object) = parsed.as_object() else {
            return Err(GuideError::IndexNotObject {
                path: path.to_path_buf(),
            });
        };

        let mut bestiary = BTreeMap::new();
        if let Some(raw_bestiary) = object.get("bestiary").and_then(Value::as_object) {
            for (key, value) in raw_bestiary {
                if let (Some(number), Some(name)) = (js_parse_int_10(key), value.as_str()) {
                    bestiary.insert(number, name.to_owned());
                }
            }
        }

        let mut sources = BTreeMap::new();
        if let Some(raw_sources) = object.get("sources").and_then(Value::as_object) {
            for (key, value) in raw_sources {
                if let Some(source) = value.as_str() {
                    sources.insert(key.clone(), source.to_owned());
                }
            }
        }

        let mut chapters = read_chapters(object.get("ludo"));
        // The pages are the source, guide.json only an index: re-read the cached chapters so a
        // parser fix (task 07: monster elements, 10-27) reaches an index fetched before it. The
        // pages sit beside whichever per-game index was loaded.
        let home = path.parent().unwrap_or_else(|| Path::new(""));
        refresh_ludo_monsters(&mut chapters, home)?;

        Ok(Some(Self::new(
            read_sections(object.get("walkthrough")),
            bestiary,
            chapters,
            read_sections(object.get("missables")),
            sources,
            aliases,
        )))
    }

    fn walkthrough_source(&self) -> &str {
        self.sources
            .get("walkthrough")
            .map(String::as_str)
            .unwrap_or("")
    }

    /// English area names the query means: by Chinese / Japanese alias or by English.
    pub fn areas_for(&self, query: &str) -> Vec<String> {
        let trimmed = js_trim(query).to_lowercase();
        // A game map name carries a room suffix ("Test Market 旅店", "Tower of Test １层"); match
        // the part before the first space as well. English names with spaces still match whole.
        // The first word fallback is for "Test Town - Pub" / "Test Tower"; a short generic word
        // ("Wreck" in "Test Wreck - Sunken Vessel") must not pull in another area's title.
        let first = trimmed
            .split(is_js_whitespace)
            .next()
            .unwrap_or(trimmed.as_str());
        let mut queries: Vec<&str> = vec![trimmed.as_str()];
        if code_point_len(first) >= 5 && first != trimmed {
            queries.push(first);
        }

        let mut exact = Vec::new();
        let mut loose = Vec::new();
        let mut seen_titles: HashSet<&str> = HashSet::new();

        for section in &self.walkthrough {
            let key = section.title.as_str();
            if !seen_titles.insert(key) {
                continue;
            }
            let mut names = Vec::with_capacity(1 + self.aliases_for(key).len());
            names.push(key.to_lowercase());
            for alias in self.aliases_for(key) {
                names.push(alias.to_lowercase());
            }

            if queries
                .iter()
                .any(|&q| names.iter().any(|name| q == name.as_str()))
            {
                exact.push(key.to_owned());
            } else if queries.iter().any(|&q| {
                names.iter().any(|name| {
                    (code_point_len(name) > 1 && q.contains(name.as_str()))
                        || (code_point_len(q) > 2 && name.contains(q))
                })
            }) {
                loose.push(key.to_owned());
            }
        }
        if !exact.is_empty() { exact } else { loose }
    }

    /// The walkthrough sections for an area (an exact title first), and ludo's tips.
    pub fn area(&self, query: &str, limit: usize, part: usize) -> String {
        let keys = self.areas_for(query);
        if keys.is_empty() {
            return String::new();
        }
        let sections = self.sections_for(query);
        let exact: Vec<&SteamSection> = sections
            .iter()
            .copied()
            .filter(|section| keys.iter().any(|key| key == &section.title))
            .collect();
        let loose: Vec<&SteamSection> = sections
            .iter()
            .copied()
            .filter(|section| !keys.iter().any(|key| key == &section.title))
            .collect();

        let mut texts: Vec<String> = exact
            .into_iter()
            .chain(loose.into_iter().take(1))
            .map(|section| format!("【{}】\n{}", section.title, section.text))
            .collect();

        let keys_lower: Vec<String> = keys.iter().map(|key| key.to_lowercase()).collect();
        let tips: Vec<&str> = self
            .ludo
            .iter()
            .filter(|chapter| {
                let title_lower = chapter.title.to_lowercase();
                keys_lower
                    .iter()
                    .any(|key| title_lower.contains(key.as_str()))
            })
            .flat_map(|chapter| chapter.tips.iter().map(String::as_str))
            .collect();

        if !tips.is_empty() {
            let formatted: Vec<String> = tips.into_iter().map(|tip| format!("- {tip}")).collect();
            texts.push(format!("ludo.guide 提示:\n{}", formatted.join("\n")));
        }

        page(&texts.join("\n\n"), limit, part, self.walkthrough_source())
    }

    /// Where the guides mention a monster (by bestiary number or English name): the lines around
    /// each mention, with the section's title, and ludo's line for it.
    pub fn monster(&self, query: &str, context: usize, limit: usize) -> String {
        let trimmed = js_trim(query);
        let stripped = trimmed.trim_start_matches('#');
        let (name, number) = if is_ascii_digits(stripped) {
            let num = stripped.parse::<i64>().ok();
            let resolved = num
                .and_then(|n| self.bestiary.get(&n))
                .map(String::as_str)
                .unwrap_or("");
            (resolved, num)
        } else {
            (trimmed, None)
        };
        if name.is_empty() {
            return String::new();
        }

        let header = match number {
            Some(n) => format!("图鉴 #{n:03}:{name}"),
            None => format!("怪物:{name}"),
        };
        let mut out = vec![header];

        let Some(word) = word_boundary_regex(name) else {
            return String::new();
        };

        for section in &self.walkthrough {
            let lines: Vec<&str> = section.text.split('\n').collect();
            if let Some(first) = lines.iter().position(|line| word.is_match(line)) {
                let start = first.saturating_sub(3);
                let end = first.saturating_add(context).min(lines.len());
                out.push(format!(
                    "【{}】\n{}",
                    section.title,
                    lines[start..end].join("\n")
                ));
            }
        }

        let name_lower = name.to_lowercase();
        for chapter in &self.ludo {
            for monster in &chapter.monsters {
                if monster.name.to_lowercase() == name_lower {
                    out.push(format!("ludo.guide:{}", monster_python_repr(monster)));
                }
            }
            for tip in &chapter.tips {
                if word.is_match(tip) {
                    out.push(format!("ludo.guide 提示:{tip}"));
                }
            }
            for step in &chapter.steps {
                if word.is_match(step) {
                    out.push(format!("ludo.guide 步骤:{step}"));
                }
            }
        }

        if out.len() == 1 {
            return String::new();
        }
        page(
            &dedupe_ordered(out).join("\n\n"),
            limit,
            1,
            self.walkthrough_source(),
        )
    }

    /// Boss names the guide lists for an area (task 42 boss-prep). The ludo chapters carry
    /// `bosses` by area; the Steam sections only have prose, so a name is used when the section
    /// text names it beside `"Boss"`. Empty for an area the guide does not mark.
    pub fn boss_names(&self, area: &str) -> Vec<String> {
        if js_trim(area).is_empty() {
            return Vec::new();
        }
        let keys = self.areas_for(area);
        let keys_lower: Vec<String> = keys.iter().map(|key| key.to_lowercase()).collect();
        let mut out = Vec::new();
        let mut seen = HashSet::new();

        for chapter in &self.ludo {
            let title_lower = chapter.title.to_lowercase();
            let matched = keys_lower.iter().any(|key| {
                title_lower == *key
                    || title_lower
                        .strip_prefix(key.as_str())
                        .is_some_and(|rest| rest.starts_with(':'))
            });
            if !matched {
                continue;
            }
            for names in chapter.bosses.values() {
                for name in names {
                    let clean_raw = name.replace(['☆', '★', '*'], "");
                    let clean = js_trim(&clean_raw);
                    if !clean.is_empty() && seen.insert(clean.to_owned()) {
                        out.push(clean.to_owned());
                    }
                }
            }
        }

        for section in &self.walkthrough {
            if !keys.iter().any(|key| key == &section.title) {
                continue;
            }
            for line in section.text.split('\n') {
                if !BOSS_WORD_RE.is_match(line) {
                    continue;
                }
                for captures in BOSS_PAREN_RE.captures_iter(line) {
                    let name = js_trim(captures.get(1).map_or("", |m| m.as_str()));
                    if !name.is_empty() && seen.insert(name.to_owned()) {
                        out.push(name.to_owned());
                    }
                }
            }
        }

        out
    }

    /// Short things to know before going in: one-visit locations, missables, and the tips that
    /// tell to run or call something tough.
    pub fn warnings(&self, area: &str, limit: usize) -> Vec<String> {
        let keys = self.areas_for(area);
        let keys_lower: Vec<String> = keys.iter().map(|key| key.to_lowercase()).collect();
        let mut out = Vec::new();

        for section in &self.walkthrough {
            if !keys.iter().any(|key| key == &section.title) {
                continue;
            }
            for line in section.text.split('\n') {
                if line.starts_with("WARNING") || line.contains("one-visit") {
                    out.push(line.to_owned());
                }
            }
        }

        for chapter in &self.ludo {
            let title_lower = chapter.title.to_lowercase();
            if keys_lower
                .iter()
                .any(|key| title_lower.contains(key.as_str()))
            {
                for tip in &chapter.tips {
                    if TOUGH_RE.is_match(tip) {
                        out.push(tip.clone());
                    }
                }
            }
        }

        let mut deduped = dedupe_ordered(out);
        deduped.truncate(limit);
        deduped
    }

    /// One monster's line and the sentences about it, short. Keep only ludo's own row and
    /// sentences whose subject is this monster (10-27).
    ///
    /// 11-03: bosses are listed in a chapter's `bosses`, not its `monsters`; read both, and for a
    /// boss (marked with `☆` in the bestiary) also keep its sentences when a chapter has no row
    /// for it (one cached boss page never got a `"Bosses in"` section).
    pub fn monster_note(&self, book: i64, limit: usize) -> String {
        let Some(name) = self.bestiary.get(&book) else {
            return String::new();
        };
        let Some(word) = monster_name_pattern(name) else {
            return String::new();
        };
        let clean = monster_name(name);
        let Some(subject_re) = monster_subject_pattern(&clean) else {
            return String::new();
        };
        let name_len = code_point_len(name);
        let name_lower = name.to_lowercase();

        let mut notes: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut add = |value: &str| {
            let note = js_trim(value);
            if note.is_empty() || !seen.insert(note.to_owned()) {
                return;
            }
            notes.push(note.to_owned());
        };

        // Lazily compiled regexes for all other bestiary monsters, only built if needed.
        let mut other_patterns: Option<Vec<Regex>> = None;

        let boss = name.contains('☆');
        let mut row_added = false;
        for chapter in &self.ludo {
            let monster = chapter
                .monsters
                .iter()
                .find(|known| known.book == book || known.name.to_lowercase() == name_lower);
            let mut found = false;
            if let Some(found_monster) = monster {
                if !row_added {
                    add(&monster_row(found_monster));
                    row_added = true;
                }
                found = true;
            }
            for line in boss_rows(chapter, &word) {
                add(line);
                found = true;
            }
            if !found && !boss {
                continue;
            }
            for line in chapter.tips.iter().chain(chapter.steps.iter()) {
                if !word.is_match(line) {
                    continue;
                }
                for sentence in split_sentences(line) {
                    if is_about_monster(
                        sentence,
                        name_len,
                        &name_lower,
                        &word,
                        &subject_re,
                        &self.bestiary,
                        &mut other_patterns,
                        true,
                    ) {
                        add(sentence);
                    }
                }
            }
        }

        for section in &self.walkthrough {
            for line in section.text.split('\n') {
                if !word.is_match(line) {
                    continue;
                }
                for sentence in split_sentences(line) {
                    if is_about_monster(
                        sentence,
                        name_len,
                        &name_lower,
                        &word,
                        &subject_re,
                        &self.bestiary,
                        &mut other_patterns,
                        false,
                    ) {
                        add(sentence);
                    }
                }
            }
        }

        if notes.is_empty() {
            String::new()
        } else {
            let joined = notes.join(" / ");
            code_point_slice(&joined, 0, Some(limit)).to_owned()
        }
    }

    /// The walkthrough sections for an area: an exact title first, then titles that contain it
    /// (Tower of Test Town for Test Town comes last).
    pub fn sections_for(&self, query: &str) -> Vec<&SteamSection> {
        let keys = self.areas_for(query);
        let keys_lower: Vec<String> = keys.iter().map(|key| key.to_lowercase()).collect();
        let exact: Vec<&SteamSection> = self
            .walkthrough
            .iter()
            .filter(|section| keys.iter().any(|key| key == &section.title))
            .collect();
        let loose: Vec<&SteamSection> = self
            .walkthrough
            .iter()
            .filter(|section| {
                !keys.iter().any(|key| key == &section.title)
                    && keys_lower
                        .iter()
                        .any(|key| section.title.to_lowercase().contains(key.as_str()))
            })
            .collect();
        exact.into_iter().chain(loose).collect()
    }

    /// What the area's shops sell: the inn's price, items, weapons, armour, magic, with prices
    /// and what each does (English names; the game shows them in Chinese).
    pub fn shops(&self, query: &str, limit: usize) -> String {
        let mut out = Vec::new();
        if let Some(section) = self.sections_for(query).into_iter().next() {
            for shop in section.shops.as_deref().unwrap_or(&[]) {
                let goods: Vec<String> = shop
                    .goods
                    .iter()
                    .map(|good| {
                        let cost = match good.cost {
                            Some(value) => value.to_string(),
                            None => "?".to_owned(),
                        };
                        if good.note.is_empty() {
                            format!("{} {cost}", good.name)
                        } else {
                            format!("{} {cost}({})", good.name, good.note)
                        }
                    })
                    .collect();
                out.push(format!("{}({}):{}", shop.kind, shop.place, goods.join(";")));
            }
            if !out.is_empty() {
                out.insert(
                    0,
                    format!(
                        "【{}】的商店(攻略里的英文名,游戏里是中文名):",
                        section.title
                    ),
                );
            }
        }
        if out.is_empty() {
            String::new()
        } else {
            page(&out.join("\n"), limit, 1, self.walkthrough_source())
        }
    }

    /// The area's chests (`[n/225]`) and hidden items (`{n/46}`, pots, barrels, bushes), each with
    /// where it is and how the guide finds it.
    pub fn treasures(&self, query: &str, limit: usize) -> String {
        let mut out = Vec::new();
        if let Some(section) = self.sections_for(query).into_iter().next() {
            for treasure in section.treasures.as_deref().unwrap_or(&[]) {
                let mark = match treasure.kind {
                    TreasureKind::Chest => format!("宝箱 [{}/225]", treasure.n),
                    TreasureKind::Hidden => format!("拾取物 {{{}/46}}", treasure.n),
                };
                out.push(format!("{mark} {}:{}", treasure.place, treasure.text));
            }
            if !out.is_empty() {
                out.insert(0, format!("【{}】的宝箱和可拾取物品:", section.title));
            }
        }
        if out.is_empty() {
            String::new()
        } else {
            page(&out.join("\n"), limit, 1, self.walkthrough_source())
        }
    }

    /// An area, a monster (number or name) or anything else: the area's sections, the monster's
    /// mentions, or the walkthrough's lines that contain the words. `kind` `"shop"` or `"treasure"`
    /// gives only the area's shops or its chests and hidden items.
    pub fn lookup(&self, query: &str, part: usize, kind: &str) -> String {
        let q = js_trim(query);
        if q.is_empty() {
            return String::new();
        }
        if kind == "shop" {
            return self.shops(q, DEFAULT_SHOPS_LIMIT);
        }
        if kind == "treasure" {
            return self.treasures(q, DEFAULT_TREASURES_LIMIT);
        }
        if is_ascii_digits(q.trim_start_matches('#')) {
            return self.monster(q, DEFAULT_MONSTER_CONTEXT, DEFAULT_MONSTER_LIMIT);
        }
        let found = self.area(q, DEFAULT_AREA_LIMIT, part);
        if !found.is_empty() {
            return found;
        }
        let q_lower = q.to_lowercase();
        if self
            .bestiary
            .values()
            .any(|name| name.to_lowercase() == q_lower)
        {
            return self.monster(q, DEFAULT_MONSTER_CONTEXT, DEFAULT_MONSTER_LIMIT);
        }
        self.search(q, DEFAULT_SEARCH_LIMIT)
    }

    pub fn search(&self, query: &str, limit: usize) -> String {
        let word = query.to_lowercase();
        let mut out = Vec::new();
        for section in self.walkthrough.iter().chain(self.missables.iter()) {
            let lines: Vec<&str> = section.text.split('\n').collect();
            for (index, line) in lines.iter().enumerate() {
                if line.to_lowercase().contains(&word) {
                    let start = index.saturating_sub(2);
                    let end = index.saturating_add(6).min(lines.len());
                    out.push(format!(
                        "【{}】\n{}",
                        section.title,
                        lines[start..end].join("\n")
                    ));
                    break;
                }
            }
        }
        if out.is_empty() {
            String::new()
        } else {
            page(&out.join("\n\n"), limit, 1, self.walkthrough_source())
        }
    }
}

/// One `limit`-sized part of a long answer, numbered, with the source.
fn page(text: &str, limit: usize, part: usize, source: &str) -> String {
    let total = code_point_len(text);
    let parts = if limit == 0 {
        1
    } else {
        total.div_ceil(limit).max(1)
    };
    let current = part.clamp(1, parts);
    let start = (current - 1).saturating_mul(limit);
    let end = current.saturating_mul(limit);
    let body = code_point_slice(text, start, Some(end));
    let more = if current < parts {
        format!(
            "\n(第 {current}/{parts} 段;要看后面就带 part={} 再查)",
            current + 1
        )
    } else {
        String::new()
    };
    format!("{body}{more}\n出处:{source}")
}

fn read_sections(value: Option<&Value>) -> Vec<SteamSection> {
    records(value)
        .into_iter()
        .map(|raw| {
            let title = json_text(raw.get("title")).unwrap_or("").to_owned();
            let text = json_text(raw.get("text")).unwrap_or("").to_owned();
            let shops = raw
                .get("shops")
                .filter(|v| v.is_array())
                .map(|v| read_shop_tables(Some(v)));
            let treasures = raw
                .get("treasures")
                .filter(|v| v.is_array())
                .map(|v| read_treasures(Some(v)));
            SteamSection {
                title,
                text,
                shops,
                treasures,
            }
        })
        .collect()
}

fn read_shop_tables(value: Option<&Value>) -> Vec<ShopTable> {
    records(value)
        .into_iter()
        .map(|raw| ShopTable {
            place: json_text(raw.get("where")).unwrap_or("").to_owned(),
            kind: json_text(raw.get("kind")).unwrap_or("").to_owned(),
            goods: records(raw.get("goods"))
                .into_iter()
                .map(|good| ShopGood {
                    name: json_text(good.get("name")).unwrap_or("").to_owned(),
                    cost: json_int(good.get("cost")),
                    note: json_text(good.get("note")).unwrap_or("").to_owned(),
                })
                .collect(),
        })
        .collect()
}

fn read_treasures(value: Option<&Value>) -> Vec<Treasure> {
    records(value)
        .into_iter()
        .map(|raw| {
            let kind = match json_text(raw.get("kind")) {
                Some("chest") => TreasureKind::Chest,
                _ => TreasureKind::Hidden,
            };
            Treasure {
                kind,
                n: json_int(raw.get("n")).unwrap_or(0),
                place: json_text(raw.get("where")).unwrap_or("").to_owned(),
                text: json_text(raw.get("text")).unwrap_or("").to_owned(),
            }
        })
        .collect()
}

/// Replace each chapter's monsters with what its cached page parses to now. A missing `pages`
/// directory keeps the index's copy; an unreadable page is an error like any other guide read.
fn refresh_ludo_monsters(chapters: &mut [Chapter], home: &Path) -> Result<(), GuideError> {
    let directory = home.join("pages");
    let entries = match fs::read_dir(&directory) {
        Ok(dir) => dir,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(GuideError::ReadPagesDir {
                path: directory,
                source,
            });
        }
    };

    let mut pages: HashMap<String, String> = HashMap::new();
    for entry in entries {
        let entry = entry.map_err(|source| GuideError::ReadPagesDir {
            path: directory.clone(),
            source,
        })?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(slug) = name
            .strip_prefix("ludo-")
            .and_then(|rest| rest.strip_suffix(".html"))
        {
            pages.insert(slug.to_owned(), name);
        }
    }

    for chapter in chapters {
        let Some(page_name) = pages.get(&chapter.slug) else {
            continue;
        };
        let page_path = directory.join(page_name);
        let html = fs::read_to_string(&page_path).map_err(|source| GuideError::ReadLudoPage {
            path: page_path,
            source,
        })?;
        chapter.monsters = ludo::parse(&chapter.slug, &html).monsters;
    }
    Ok(())
}

fn read_chapters(value: Option<&Value>) -> Vec<Chapter> {
    records(value)
        .into_iter()
        .map(|raw| Chapter {
            slug: json_text(raw.get("slug")).unwrap_or("").to_owned(),
            title: json_text(raw.get("title")).unwrap_or("").to_owned(),
            url: json_text(raw.get("url")).unwrap_or("").to_owned(),
            summary: json_text(raw.get("summary")).unwrap_or("").to_owned(),
            prerequisites: string_list(raw.get("prerequisites")),
            steps: string_list(raw.get("steps")),
            tips: string_list(raw.get("tips")),
            monsters: records(raw.get("monsters"))
                .into_iter()
                .map(|monster| Monster {
                    book: json_int(monster.get("book")).unwrap_or(0),
                    name: json_text(monster.get("name")).unwrap_or("").to_owned(),
                    area: json_text(monster.get("area")).unwrap_or("").to_owned(),
                    level: json_int(monster.get("level")),
                    hp: json_int(monster.get("hp")),
                    weak: string_list(monster.get("weak")),
                    absorb: string_list(monster.get("absorb")),
                    immune: string_list(monster.get("immune")),
                    steal: json_text(monster.get("steal")).unwrap_or("").to_owned(),
                    drop: json_text(monster.get("drop")).unwrap_or("").to_owned(),
                    blue: json_text(monster.get("blue")).unwrap_or("").to_owned(),
                    notes: json_text(monster.get("notes")).unwrap_or("").to_owned(),
                    row: json_text(monster.get("row")).unwrap_or("").to_owned(),
                })
                .collect(),
            bosses: string_map(raw.get("bosses")),
            items: string_map(raw.get("items")),
            previous: json_text(raw.get("previous")).unwrap_or("").to_owned(),
            next: json_text(raw.get("next")).unwrap_or("").to_owned(),
        })
        .collect()
}

fn records(value: Option<&Value>) -> Vec<&Map<String, Value>> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

fn json_text(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str)
}

fn json_int(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    if let Some(i) = value.as_i64() {
        return Some(i);
    }
    if let Some(u) = value.as_u64() {
        return i64::try_from(u).ok();
    }
    value
        .as_f64()
        .filter(|f| f.is_finite() && f.fract() == 0.0)
        .map(|f| f as i64)
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn string_map(value: Option<&Value>) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    if let Some(object) = value.and_then(Value::as_object) {
        for (key, items) in object {
            out.insert(key.clone(), string_list(Some(items)));
        }
    }
    out
}

fn is_ascii_digits(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
}

/// Mirrors JavaScript `Number.parseInt(value, 10)` for finite integer keys.
fn js_parse_int_10(value: &str) -> Option<i64> {
    let trimmed = value.trim_start_matches(is_js_whitespace);
    let (neg, rest) = if let Some(r) = trimmed.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix('+') {
        (false, r)
    } else {
        (false, trimmed)
    };
    let digits_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len == 0 {
        return None;
    }
    let digits = &rest[..digits_len];
    if neg {
        format!("-{digits}").parse::<i64>().ok()
    } else {
        digits.parse::<i64>().ok()
    }
}

fn dedupe_ordered(items: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if seen.insert(item.clone()) {
            out.push(item);
        }
    }
    out
}

/// Compiles `new RegExp("\\b" + escapeRegExp(name) + "\\b", "i")` with JS ASCII `\b` semantics.
fn word_boundary_regex(name: &str) -> Option<Regex> {
    let pattern = format!(r"(?i)(?-u:\b){}(?-u:\b)", regex::escape(name));
    Regex::new(&pattern).ok()
}

/// The boss lines a chapter lists that name this monster (a line may name several bosses).
fn boss_rows<'a>(chapter: &'a Chapter, word: &Regex) -> Vec<&'a str> {
    chapter
        .bosses
        .values()
        .flat_map(|lines| lines.iter().map(String::as_str))
        .filter(|line| word.is_match(line))
        .collect()
}

/// ludo's own row for a monster, or one rebuilt from the parsed fields (old indexes have no row).
fn monster_row(monster: &Monster) -> String {
    if !monster.row.is_empty() {
        return monster.row.clone();
    }
    let number = if monster.book > 0 {
        format!("{:03} ", monster.book)
    } else {
        String::new()
    };
    let head = format!(
        "{number}{} (Level {}, HP {})",
        monster.name,
        python_option_int(monster.level),
        python_option_int(monster.hp),
    );
    let mut details: Vec<String> = Vec::new();
    if !monster.steal.is_empty() {
        details.push(format!("Steals {}", monster.steal));
    }
    if !monster.drop.is_empty() {
        details.push(format!("Drop: {}", monster.drop));
    }
    if !monster.blue.is_empty() {
        details.push(format!("Blue Magic: {}", monster.blue));
    }
    if !monster.weak.is_empty() {
        details.push(format!("Weak to {}", monster.weak.join(", ")));
    }
    if !monster.absorb.is_empty() {
        details.push(format!("Absorbs {}", monster.absorb.join(", ")));
    }
    if !monster.immune.is_empty() {
        details.push(format!("Immune to {}", monster.immune.join(", ")));
    }
    if !monster.notes.is_empty() {
        details.push(monster.notes.clone());
    }
    if details.is_empty() {
        head
    } else {
        format!("{head}: {}.", details.join(". "))
    }
}

/// Split a guide line into sentences; guide rows often share one line with prose.
///
/// Mirrors `line.split(/(?<=[.!?])\s+/).map(s => s.trim()).filter(s => s !== "")`.
fn split_sentences(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut seg_start = 0;
    let mut iter = line.char_indices().peekable();

    while let Some((idx, ch)) = iter.next() {
        if matches!(ch, '.' | '!' | '?')
            && let Some(&(ws_start, next_ch)) = iter.peek()
            && is_js_whitespace(next_ch)
        {
            let mut ws_end = ws_start;
            while let Some(&(pos, wch)) = iter.peek() {
                if !is_js_whitespace(wch) {
                    break;
                }
                ws_end = pos + wch.len_utf8();
                iter.next();
            }
            let part = js_trim(&line[seg_start..ws_start]);
            if !part.is_empty() {
                out.push(part);
            }
            seg_start = ws_end;
            let _ = idx;
        }
    }

    let tail = js_trim(&line[seg_start..]);
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

/// Whether a sentence is about this monster: it starts with the name, or (for ludo's advice)
/// names this monster and no other. Numbered bestiary rows are left to [`monster_row`].
#[allow(clippy::too_many_arguments)]
fn is_about_monster(
    sentence: &str,
    name_len: usize,
    name_lower: &str,
    own_pattern: &Regex,
    subject_pattern: &Regex,
    bestiary: &BTreeMap<i64, String>,
    other_patterns: &mut Option<Vec<Regex>>,
    allow_object: bool,
) -> bool {
    let trimmed = js_trim(sentence);
    if BOOK_PREFIX_RE.is_match(trimmed) {
        return false;
    }
    if code_point_len(trimmed) <= name_len {
        return false;
    }
    if !own_pattern.is_match(trimmed) {
        return false;
    }
    if subject_pattern.is_match(trimmed) {
        return true;
    }
    if !allow_object {
        return false;
    }
    let patterns = other_patterns.get_or_insert_with(|| {
        bestiary
            .values()
            .filter(|other| other.to_lowercase() != name_lower)
            .filter_map(|other| monster_name_pattern(other))
            .collect()
    });
    !patterns.iter().any(|pattern| pattern.is_match(trimmed))
}

/// A bestiary name without decoration such as Liquid Flame's trailing star.
fn monster_name(name: &str) -> String {
    let cleaned = MONSTER_NAME_CLEAN_RE.replace_all(name, "");
    js_trim(&cleaned).to_owned()
}

fn monster_name_pattern(name: &str) -> Option<Regex> {
    let clean = monster_name(name);
    if clean.is_empty() {
        None
    } else {
        word_boundary_regex(&clean)
    }
}

fn monster_subject_pattern(clean: &str) -> Option<Regex> {
    if clean.is_empty() {
        return None;
    }
    let pattern = format!(r"(?i)^\s*(?:the\s+)?{}(?-u:\b)", regex::escape(clean));
    Regex::new(&pattern).ok()
}

fn python_option_int(value: Option<i64>) -> String {
    match value {
        Some(n) => n.to_string(),
        None => "None".to_owned(),
    }
}

fn python_repr_str(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('\'', "\\'");
    format!("'{escaped}'")
}

fn python_repr_str_list(values: &[String]) -> String {
    let items: Vec<String> = values.iter().map(|v| python_repr_str(v)).collect();
    format!("[{}]", items.join(", "))
}

/// Mirrors `pythonRepr(monsterJson(monster))` in `src/planner/guide/kb.ts`:
/// exact field order, omitting empty `absorb` and `immune`.
fn monster_python_repr(monster: &Monster) -> String {
    let mut fields = vec![
        format!("'book': {}", monster.book),
        format!("'name': {}", python_repr_str(&monster.name)),
        format!("'area': {}", python_repr_str(&monster.area)),
        format!("'level': {}", python_option_int(monster.level)),
        format!("'hp': {}", python_option_int(monster.hp)),
        format!("'weak': {}", python_repr_str_list(&monster.weak)),
    ];
    if !monster.absorb.is_empty() {
        fields.push(format!(
            "'absorb': {}",
            python_repr_str_list(&monster.absorb)
        ));
    }
    if !monster.immune.is_empty() {
        fields.push(format!(
            "'immune': {}",
            python_repr_str_list(&monster.immune)
        ));
    }
    fields.push(format!("'steal': {}", python_repr_str(&monster.steal)));
    fields.push(format!("'drop': {}", python_repr_str(&monster.drop)));
    fields.push(format!("'blue': {}", python_repr_str(&monster.blue)));
    fields.push(format!("'notes': {}", python_repr_str(&monster.notes)));
    format!("{{{}}}", fields.join(", "))
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashSet};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{
        DEFAULT_MONSTER_LIMIT, DEFAULT_MONSTER_NOTE_LIMIT, DEFAULT_SEARCH_LIMIT,
        DEFAULT_WARNINGS_LIMIT, Guide, GuideAliasTable, guide_aliases_path, guide_index_path,
        load_guide, read_guide_aliases,
    };
    use crate::guide::ludo::{Chapter, parse};
    use crate::guide::steam::{SteamSection, bestiary, sections, shops, treasures};

    static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("ffpr-guide-test-{}-{id}", std::process::id()));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn fixture_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("planner")
            .join("guide")
    }

    fn fixture(parts: &[&str]) -> String {
        let mut path = fixture_dir();
        for part in parts {
            path.push(part);
        }
        fs::read_to_string(&path).expect("fixture file exists")
    }

    fn copy_dir_recursive(src: &Path, dst: &Path) {
        fs::create_dir_all(dst).expect("create dir");
        for entry in fs::read_dir(src).expect("read dir") {
            let entry = entry.expect("dir entry");
            let from = entry.path();
            let to = dst.join(entry.file_name());
            if from.is_dir() {
                copy_dir_recursive(&from, &to);
            } else {
                fs::copy(&from, &to).expect("copy file");
            }
        }
    }

    fn build_fixture_guide() -> Guide {
        let raw_walkthrough = sections(&fixture(&["steam", "walkthrough.html"]));
        let missables = sections(&fixture(&["steam", "missables.html"]));
        let names = bestiary(&fixture(&["steam", "bestiary.html"]));
        let skip: HashSet<String> = names.values().cloned().collect();
        let walkthrough: Vec<SteamSection> = raw_walkthrough
            .into_iter()
            .map(|mut section| {
                section.shops = Some(shops(&section, &skip));
                section.treasures = Some(treasures(&section, &skip));
                section
            })
            .collect();

        let village = parse("test-village", &fixture(&["ludo", "test-village.html"]));
        let cavern = parse("test-cavern", &fixture(&["ludo", "test-cavern.html"]));
        let tower = Chapter {
            slug: "tower-of-test-town".to_owned(),
            title: "Tower of Test Town".to_owned(),
            tips: vec!["The test guardian is tough; avoid it.".to_owned()],
            ..village.clone()
        };
        let alias_table: GuideAliasTable =
            serde_json::from_str(&fixture(&["aliases", "ff5.json"])).expect("valid aliases json");

        Guide::new(
            walkthrough,
            names,
            vec![village, cavern, tower],
            missables,
            BTreeMap::from([(
                "walkthrough".to_owned(),
                "https://example.test/walkthrough".to_owned(),
            )]),
            alias_table,
        )
    }

    #[test]
    fn lookup_finds_area_by_injected_chinese_japanese_aliases_and_room_suffix() {
        let guide = build_fixture_guide();
        let town = guide.lookup("测试镇", 1, "area");
        assert!(town.starts_with("【Test Town】"));
        assert!(town.contains("A Moss Pup watches the road."));
        assert!(town.contains("【Tower of Test Town】"));
        assert!(town.contains("ludo.guide 提示:"));
        assert!(town.contains("https://example.test/walkthrough"));
        assert!(
            guide
                .lookup("テストの町", 1, "area")
                .starts_with("【Test Town】")
        );
        assert!(
            guide
                .lookup("测试塔", 1, "area")
                .starts_with("【Tower of Test Town】")
        );
        assert!(
            guide
                .lookup("测试市场 旅店", 1, "area")
                .starts_with("【Test Market】")
        );
        assert!(
            guide
                .lookup("测试飞船 机房", 1, "area")
                .starts_with("【Test Skyship: Part I】")
        );
        assert_eq!(guide.lookup("没有这个地方", 1, "area"), "");
    }

    #[test]
    fn without_injected_aliases_only_english_section_titles_match() {
        let guide = build_fixture_guide();
        let plain = Guide::new(
            guide.walkthrough,
            guide.bestiary,
            vec![],
            vec![],
            BTreeMap::new(),
            BTreeMap::new(),
        );
        assert_eq!(plain.lookup("测试镇", 1, "area"), "");
        assert!(
            plain
                .lookup("Test Town", 1, "area")
                .starts_with("【Test Town】")
        );
        assert!(plain.areas_for("测试镇").is_empty());
    }

    #[test]
    fn short_generic_word_does_not_pull_in_longer_english_area_name() {
        let guide = build_fixture_guide();
        let wreck = guide.lookup("Test Wreck - Sunken Vessel", 1, "area");
        assert!(wreck.starts_with("【Test Wreck】"));
        assert!(!wreck.contains("Test Skyship"));
        let pub_area = guide.lookup("Test Town - Pub", 1, "area");
        assert!(pub_area.starts_with("【Test Town】"));
        assert!(pub_area.contains("【Tower of Test Town】"));
    }

    #[test]
    fn lookup_by_bestiary_number_hash_number_and_english_name() {
        let guide = build_fixture_guide();
        let pup = guide.lookup("1", 1, "area");
        assert!(pup.contains("图鉴 #001:Moss Pup"));
        assert!(pup.contains("A Moss Pup watches the road."));
        assert!(pup.contains("ludo.guide:{'book': 1, 'name': 'Moss Pup'"));
        assert!(
            guide
                .lookup("#2", 1, "area")
                .contains("图鉴 #002:Cave Wisp")
        );
        assert!(
            guide
                .lookup("Cave Wisp", 1, "area")
                .contains("怪物:Cave Wisp")
        );
        assert_eq!(guide.lookup("999", 1, "area"), "");
    }

    #[test]
    fn monster_notes_keep_row_and_sentences_about_that_monster() {
        let guide = build_fixture_guide();
        let pup = guide.monster_note(1, DEFAULT_MONSTER_NOTE_LIMIT);
        assert!(pup.starts_with("001 Moss Pup (Level 3, HP 24"));
        assert!(pup.contains("not dangerous"));
        assert!(!pup.contains("The left path"));
        assert!(!pup.contains("Cave Wisp"));

        let wisp = guide.monster_note(2, DEFAULT_MONSTER_NOTE_LIMIT);
        assert!(wisp.starts_with("002 Cave Wisp (Level 5, HP 40"));
        assert!(wisp.contains("RUN from the Cave Wisp."));
        assert!(!wisp.contains("The left path"));
        assert_eq!(guide.monster_note(999, DEFAULT_MONSTER_NOTE_LIMIT), "");
    }

    #[test]
    fn boss_with_no_monster_row_is_read_from_bosses_and_tips() {
        let guide = build_fixture_guide();
        let chief = guide.monster_note(90, DEFAULT_MONSTER_NOTE_LIMIT);
        assert!(chief.starts_with("Test Chieftain, Twin Sentinels"));
        assert!(chief.contains("waits for a challenger"));
    }

    #[test]
    fn monster_notes_stop_at_character_limit() {
        let name = "Test Ogre☆";
        let long_tip = format!("{name} {}long.", "very ".repeat(100));
        let mut empty = parse("empty", "<h1>Empty</h1>");
        empty.tips = vec![long_tip];
        let long_guide = Guide::new(
            vec![],
            BTreeMap::from([(500, name.to_owned())]),
            vec![empty],
            vec![],
            BTreeMap::new(),
            BTreeMap::new(),
        );
        let note = long_guide.monster_note(500, DEFAULT_MONSTER_NOTE_LIMIT);
        assert_eq!(note.chars().count(), 300);
    }

    #[test]
    fn warnings_combine_one_visit_text_and_ludo_tough_tips() {
        let guide = build_fixture_guide();
        assert_eq!(
            guide.warnings("测试塔", DEFAULT_WARNINGS_LIMIT),
            vec![
                "WARNING: This is a one-visit location.",
                "The test guardian is tough; avoid it.",
            ]
        );
        let town = guide.warnings("测试镇", DEFAULT_WARNINGS_LIMIT);
        assert!(town.iter().any(|warning| {
            warning
                == "Cave Wisps in the cellar are very tough; it is recommended to run from them."
        }));
        assert!(town.iter().any(|warning| {
            warning == "The Moss Pup is not dangerous unless it calls a friend."
        }));
        assert!(town.iter().all(|warning| !warning.starts_with("WARNING")));
    }

    #[test]
    fn boss_names_reads_ludo_boss_list_without_decoration() {
        let guide = build_fixture_guide();
        assert_eq!(
            guide.boss_names("测试塔"),
            vec!["Test Chieftain, Twin Sentinels"]
        );
        assert!(guide.boss_names("").is_empty());
    }

    #[test]
    fn lookup_with_kind_lists_only_shops_or_only_treasure() {
        let guide = build_fixture_guide();
        let shops_text = guide.lookup("测试镇", 1, "shop");
        assert!(shops_text.contains("【Test Town】的商店"));
        assert!(shops_text.contains("旅店(Test Town):Rest 12"));
        assert!(shops_text.contains("武器(Test Town - Armory):Test Blade 150(Attack +8)"));
        assert!(shops_text.contains("Test Guard ?(Defense +5)"));

        let treasure_text = guide.lookup("测试镇", 1, "treasure");
        assert!(
            treasure_text.contains("宝箱 [7/225] Test Tower - 2F:Open the chest for a Test Ring.")
        );
        assert!(
            treasure_text.contains("拾取物 {3/46} Test Town:Inspect the blue pot for a Test Herb.")
        );
        assert_eq!(guide.lookup("没有这个地方", 1, "shop"), "");
    }

    #[test]
    fn search_scans_walkthrough_and_missables_with_surrounding_lines() {
        let guide = build_fixture_guide();
        let pot = guide.search("blue pot", DEFAULT_SEARCH_LIMIT);
        assert!(pot.starts_with("【Test Town】"));
        assert!(pot.contains("Inspect the blue pot for a Test Herb."));
        assert!(
            guide
                .search("test elder", DEFAULT_SEARCH_LIMIT)
                .contains("【Test Village Missables】")
        );
        assert_eq!(guide.search("nothing here", DEFAULT_SEARCH_LIMIT), "");
        assert!(
            guide
                .lookup("blue pot", 1, "area")
                .contains("Inspect the blue pot for a Test Herb.")
        );
    }

    #[test]
    fn area_answers_are_paged_by_code_point_and_name_their_source() {
        let guide = build_fixture_guide();
        let first = guide.area("Test Town", 20, 1);
        assert!(first.contains("第 1/"));
        assert!(first.contains("段;要看后面就带 part=2 再查"));
        assert!(first.ends_with("出处:https://example.test/walkthrough"));
        let last = guide.area("Test Town", 20, 999);
        assert!(!last.contains("part="));
    }

    #[test]
    fn monster_shows_three_lines_before_first_mention_and_requested_context() {
        let section = SteamSection {
            title: "Test Town".to_owned(),
            text: ["a", "b", "c", "d", "Moss Pup appears.", "e", "f"].join("\n"),
            shops: None,
            treasures: None,
        };
        let short = Guide::new(
            vec![section],
            BTreeMap::from([(1, "Moss Pup".to_owned())]),
            vec![],
            vec![],
            BTreeMap::new(),
            BTreeMap::new(),
        );
        let text = short.monster("1", 2, DEFAULT_MONSTER_LIMIT);
        assert!(text.contains("b\nc\nd\nMoss Pup appears.\ne"));
        assert!(!text.contains("\na\nb"));
    }

    #[test]
    fn guide_load_reads_index_and_refreshes_ludo_monsters_from_cached_pages() {
        let path = fixture_dir().join("cache").join("guide.json");
        let loaded = Guide::load(&path, BTreeMap::new())
            .expect("load succeeds")
            .expect("guide exists");
        assert_eq!(
            loaded.bestiary.get(&1).map(String::as_str),
            Some("Moss Pup")
        );
        assert_eq!(loaded.walkthrough[0].title, "Test Town");
        assert_eq!(loaded.missables[0].title, "Test Cave Missables");
        assert_eq!(loaded.ludo[0].monsters[0].level, Some(8));
        assert_eq!(
            loaded.sources.get("walkthrough").map(String::as_str),
            Some("https://example.test/walkthrough")
        );
    }

    #[test]
    fn missing_pages_directory_keeps_index_ludo_monsters() {
        let dir = TempDir::new();
        let index = dir.path.join("guide.json");
        fs::copy(fixture_dir().join("cache").join("guide.json"), &index).expect("copy guide.json");
        let loaded = Guide::load(&index, BTreeMap::new())
            .expect("load succeeds")
            .expect("guide exists");
        assert_eq!(loaded.ludo[0].monsters[0].level, Some(3));
    }

    #[test]
    fn read_guide_aliases_reads_local_file_outside_knowledge_dir() {
        let root = TempDir::new();
        let directory = root.path.join("guide-aliases");
        fs::create_dir_all(&directory).expect("create dir");
        fs::copy(
            fixture_dir().join("aliases").join("ff5.json"),
            directory.join("ff5.json"),
        )
        .expect("copy aliases");

        let loaded = read_guide_aliases("ff5", Some(&root.path)).expect("read aliases");
        assert_eq!(loaded.message, "");
        assert_eq!(
            loaded.aliases.get("Test Town"),
            Some(&vec!["测试镇".to_owned(), "テストの町".to_owned()])
        );
        assert_eq!(
            guide_aliases_path("ff5", Some(&root.path)),
            root.path.join("guide-aliases").join("ff5.json")
        );
    }

    #[test]
    fn missing_alias_file_returns_empty_table_plus_chinese_hint() {
        let root = TempDir::new();
        let loaded = read_guide_aliases("ff5", Some(&root.path)).expect("missing is ok");
        assert!(loaded.aliases.is_empty());
        assert!(loaded.message.contains("攻略地名别名不存在"));
        assert!(
            loaded.message.contains(
                &guide_aliases_path("ff5", Some(&root.path))
                    .display()
                    .to_string()
            )
        );
    }

    #[test]
    fn load_guide_uses_knowledge_dir_and_injects_alias_file() {
        let root = TempDir::new();
        copy_dir_recursive(
            &fixture_dir().join("cache"),
            &root.path.join("knowledge").join("ff5"),
        );
        let alias_dir = root.path.join("guide-aliases");
        fs::create_dir_all(&alias_dir).expect("create alias dir");
        fs::copy(
            fixture_dir().join("aliases").join("ff5.json"),
            alias_dir.join("ff5.json"),
        )
        .expect("copy aliases");

        let loaded = load_guide("ff5", Some(&root.path)).expect("load_guide succeeds");
        assert_eq!(loaded.message, "");
        let guide = loaded.guide.expect("guide present");
        assert_eq!(
            guide.bestiary.get(&2).map(String::as_str),
            Some("Cave Wisp")
        );
        assert_eq!(guide.ludo[0].monsters[0].level, Some(8));
        assert!(
            guide
                .lookup("测试镇", 1, "area")
                .starts_with("【Test Town】")
        );
    }

    #[test]
    fn missing_cache_returns_no_guide_plus_chinese_hints_instead_of_erroring() {
        let root = TempDir::new();
        let loaded = load_guide("ff5", Some(&root.path)).expect("missing cache is ok");
        assert!(loaded.guide.is_none());
        assert!(loaded.message.contains("攻略缓存不存在"));
        assert!(loaded.message.contains("攻略地名别名不存在"));
        assert!(
            loaded.message.contains(
                &guide_index_path("ff5", Some(&root.path))
                    .display()
                    .to_string()
            )
        );
    }

    #[test]
    fn guide_load_returns_none_for_missing_index_and_reports_bad_json() {
        let dir = TempDir::new();
        assert!(
            Guide::load(&dir.path.join("absent.json"), BTreeMap::new())
                .expect("missing is none")
                .is_none()
        );

        let broken = dir.path.join("broken.json");
        fs::write(&broken, "{").expect("write broken");
        let err = Guide::load(&broken, BTreeMap::new()).expect_err("broken json fails");
        assert!(err.to_string().contains("读不懂攻略索引"));

        let array = dir.path.join("array.json");
        fs::write(&array, "[]").expect("write array");
        let err = Guide::load(&array, BTreeMap::new()).expect_err("array json fails");
        assert!(err.to_string().contains("不是 JSON 对象"));
    }

    #[test]
    fn code_point_slicing_counts_scalar_values_not_bytes_or_utf16() {
        // Each emoji is 4 UTF-8 bytes and 2 UTF-16 code units, but 1 Unicode code point.
        let section = SteamSection {
            title: "镇".to_owned(),
            text: "😀😀😀😀😀".to_owned(),
            shops: None,
            treasures: None,
        };
        let guide = Guide::new(
            vec![section],
            BTreeMap::new(),
            vec![],
            vec![],
            BTreeMap::from([("walkthrough".to_owned(), "src".to_owned())]),
            BTreeMap::new(),
        );
        // Body is "【镇】\n😀😀😀😀😀" = 9 code points (4 + 5). With limit=5: part 1 has 5, part 2 has 4.
        let p1 = guide.area("镇", 5, 1);
        assert_eq!(
            p1,
            "【镇】\n😀\n(第 1/2 段;要看后面就带 part=2 再查)\n出处:src"
        );
        let p2 = guide.area("镇", 5, 2);
        assert_eq!(p2, "😀😀😀😀\n出处:src");
    }

    #[test]
    fn serialized_json_shapes_match_ts_optional_and_null_conventions() {
        let bare = SteamSection {
            title: "Bare".to_owned(),
            text: "Line".to_owned(),
            shops: None,
            treasures: None,
        };
        let bare_json = serde_json::to_value(&bare).expect("serialize section");
        assert_eq!(
            bare_json,
            serde_json::json!({ "title": "Bare", "text": "Line" })
        );

        let good = crate::guide::steam::ShopGood {
            name: "Guard".to_owned(),
            cost: None,
            note: "Def +5".to_owned(),
        };
        let good_json = serde_json::to_value(&good).expect("serialize shop good");
        assert_eq!(
            good_json,
            serde_json::json!({ "name": "Guard", "cost": null, "note": "Def +5" })
        );

        let treasure = crate::guide::steam::Treasure {
            kind: crate::guide::steam::TreasureKind::Chest,
            n: 7,
            place: "Tower".to_owned(),
            text: "Ring".to_owned(),
        };
        let treasure_json = serde_json::to_value(&treasure).expect("serialize treasure");
        assert_eq!(
            treasure_json,
            serde_json::json!({ "kind": "chest", "n": 7, "where": "Tower", "text": "Ring" })
        );
    }
}
