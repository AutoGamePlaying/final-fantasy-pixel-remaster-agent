//! Real-data parity tests comparing Rust `ffpr_planner::guide` against TypeScript outputs
//! dumped to `.deps/parity/guide/ff5.json` by `.deps/run/dump-guide-parity.ts`.
//!
//! Skips cleanly with an explanation when `.deps/knowledge/ff5/guide.json` or the TS parity
//! fixture is absent.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use ffpr_planner::guide::{
    Chapter, DEFAULT_MONSTER_NOTE_LIMIT, DEFAULT_WARNINGS_LIMIT, SteamAreaTable, SteamSection,
    bestiary, load_guide, parse_ludo, sections, shops, slugs, steam_area_tables, treasures,
};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ParityFixture {
    load_message: String,
    walkthrough_count: usize,
    bestiary_count: usize,
    ludo_count: usize,
    missables_count: usize,
    lookups: Vec<LookupCase>,
    area_pages: Vec<AreaPageCase>,
    read_guide_sections: Vec<ReadGuideSectionCase>,
    warnings: Vec<StringListCase>,
    boss_names: Vec<StringListCase>,
    monster_notes: Vec<MonsterNoteCase>,
    area_tables: Vec<SteamAreaTable>,
    ludo_slugs: Vec<String>,
    ludo_pages: Vec<LudoPageCase>,
    steam_bestiary: Vec<(i64, String)>,
    steam_walkthrough_sections: Vec<SteamSection>,
    steam_missables_sections: Vec<SteamSection>,
}

#[derive(Deserialize)]
struct LookupCase {
    query: String,
    part: usize,
    kind: String,
    result: String,
}

#[derive(Deserialize)]
struct AreaPageCase {
    query: String,
    limit: usize,
    part: usize,
    result: String,
}

#[derive(Deserialize)]
struct ReadGuideSectionCase {
    wanted: String,
    titles: Vec<String>,
}

#[derive(Deserialize)]
struct StringListCase {
    area: String,
    result: Vec<String>,
}

#[derive(Deserialize)]
struct MonsterNoteCase {
    book: i64,
    result: String,
}

#[derive(Deserialize)]
struct LudoPageCase {
    slug: String,
    chapter: Chapter,
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives two levels below repo root")
        .to_path_buf()
}

fn load_parity_inputs() -> Option<(PathBuf, ParityFixture)> {
    let root = repo_root();
    let deps = root.join(".deps");
    let index_path = deps.join("knowledge").join("ff5").join("guide.json");
    if !index_path.exists() {
        eprintln!(
            "跳过 guide_parity：缺少真实攻略缓存 {}（仅在有本地 .deps 数据时运行）。",
            index_path.display()
        );
        return None;
    }
    let parity_path = deps.join("parity").join("guide").join("ff5.json");
    if !parity_path.exists() {
        eprintln!(
            "跳过 guide_parity：缺少 TS 对拍期望文件 {}；请先运行 `flock /tmp/ffpr-heavy.lock node .deps/run/dump-guide-parity.ts`。",
            parity_path.display()
        );
        return None;
    }
    let body = fs::read_to_string(&parity_path).expect("read parity fixture");
    let expected: ParityFixture = serde_json::from_str(&body).expect("parse parity fixture");
    Some((deps, expected))
}

#[test]
fn ff5_guide_queries_and_pagination_match_ts_verbatim() {
    let Some((deps, expected)) = load_parity_inputs() else {
        return;
    };

    let loaded = load_guide("ff5", Some(&deps)).expect("load_guide succeeds");
    assert_eq!(loaded.message, expected.load_message);
    let guide = loaded.guide.expect("FF5 guide is present");
    assert_eq!(guide.walkthrough.len(), expected.walkthrough_count);
    assert_eq!(guide.bestiary.len(), expected.bestiary_count);
    assert_eq!(guide.ludo.len(), expected.ludo_count);
    assert_eq!(guide.missables.len(), expected.missables_count);

    for case in &expected.lookups {
        let actual = guide.lookup(&case.query, case.part, &case.kind);
        assert_eq!(
            actual, case.result,
            "lookup mismatch for query={:?}, part={}, kind={:?}",
            case.query, case.part, case.kind
        );
    }

    for case in &expected.area_pages {
        let actual = guide.area(&case.query, case.limit, case.part);
        assert_eq!(
            actual, case.result,
            "area page mismatch for query={:?}, limit={}, part={}",
            case.query, case.limit, case.part
        );
    }

    for case in &expected.read_guide_sections {
        let actual: Vec<String> = guide
            .sections_for(&case.wanted)
            .into_iter()
            .map(|section| section.title.clone())
            .collect();
        assert_eq!(
            actual, case.titles,
            "sections_for mismatch for wanted={:?}",
            case.wanted
        );
    }

    for case in &expected.warnings {
        let actual = guide.warnings(&case.area, DEFAULT_WARNINGS_LIMIT);
        assert_eq!(
            actual, case.result,
            "warnings mismatch for area={:?}",
            case.area
        );
    }

    for case in &expected.boss_names {
        let actual = guide.boss_names(&case.area);
        assert_eq!(
            actual, case.result,
            "boss_names mismatch for area={:?}",
            case.area
        );
    }
}

#[test]
fn ff5_all_monster_notes_and_area_tables_match_ts_verbatim() {
    let Some((deps, expected)) = load_parity_inputs() else {
        return;
    };

    let loaded = load_guide("ff5", Some(&deps)).expect("load_guide succeeds");
    let guide = loaded.guide.expect("FF5 guide is present");

    for case in &expected.monster_notes {
        let actual = guide.monster_note(case.book, DEFAULT_MONSTER_NOTE_LIMIT);
        assert_eq!(
            actual, case.result,
            "monster_note mismatch for book={}",
            case.book
        );
    }

    let actual_tables = steam_area_tables(Some(&guide));
    assert_eq!(actual_tables, expected.area_tables);

    // Verify serialized JSON shape matches TS (camelCase `blueMagic`, `ref`, no extra/missing keys).
    let raw_fixture: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(deps.join("parity").join("guide").join("ff5.json"))
            .expect("read raw parity fixture"),
    )
    .expect("parse raw parity fixture");
    assert_eq!(
        serde_json::to_value(&actual_tables).expect("serialize area_tables"),
        raw_fixture["areaTables"]
    );
}

#[test]
fn ff5_cached_html_parsers_match_ts_verbatim() {
    let Some((deps, expected)) = load_parity_inputs() else {
        return;
    };
    let pages_dir = deps.join("knowledge").join("ff5").join("pages");
    if !pages_dir.exists() {
        eprintln!(
            "跳过 HTML 解析对拍：缺少缓存页面目录 {}。",
            pages_dir.display()
        );
        return;
    }

    let ludo_index = fs::read_to_string(pages_dir.join("ludo-index.html")).expect("read index");
    assert_eq!(slugs(&ludo_index), expected.ludo_slugs);

    for case in &expected.ludo_pages {
        let html = fs::read_to_string(pages_dir.join(format!("ludo-{}.html", case.slug)))
            .expect("read ludo page");
        let actual = parse_ludo(&case.slug, &html);
        assert_eq!(
            actual, case.chapter,
            "ludo::parse mismatch for slug={:?}",
            case.slug
        );
    }

    let steam_bestiary_html =
        fs::read_to_string(pages_dir.join("steam-bestiary.html")).expect("read steam bestiary");
    let bestiary_map = bestiary(&steam_bestiary_html);
    let actual_bestiary: Vec<(i64, String)> = bestiary_map.clone().into_iter().collect();
    assert_eq!(actual_bestiary, expected.steam_bestiary);

    let skip: HashSet<String> = bestiary_map.into_values().collect();
    let steam_walkthrough_html = fs::read_to_string(pages_dir.join("steam-walkthrough.html"))
        .expect("read steam walkthrough");
    let actual_walkthrough: Vec<SteamSection> = sections(&steam_walkthrough_html)
        .into_iter()
        .map(|mut section| {
            section.shops = Some(shops(&section, &skip));
            section.treasures = Some(treasures(&section, &skip));
            section
        })
        .collect();
    assert_eq!(actual_walkthrough, expected.steam_walkthrough_sections);

    let steam_missables_html =
        fs::read_to_string(pages_dir.join("steam-missables.html")).expect("read steam missables");
    let actual_missables = sections(&steam_missables_html);
    assert_eq!(actual_missables, expected.steam_missables_sections);

    // Verify exact serialized JSON shapes (optional `shops`/`treasures` omitted on missables,
    // `null` costs/levels/hp preserved, `where` keys renamed).
    let raw_fixture: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(deps.join("parity").join("guide").join("ff5.json"))
            .expect("read raw parity fixture"),
    )
    .expect("parse raw parity fixture");
    assert_eq!(
        serde_json::to_value(&actual_walkthrough).expect("serialize walkthrough"),
        raw_fixture["steamWalkthroughSections"]
    );
    assert_eq!(
        serde_json::to_value(&actual_missables).expect("serialize missables"),
        raw_fixture["steamMissablesSections"]
    );
}
