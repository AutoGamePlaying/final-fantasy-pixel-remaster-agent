//! Load one title's complete offline export and bridge tables (`docs/migration-plan.md` §3 M2c,
//! `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/query/load.ts`. Missing or malformed input is an error, never a
//! partially empty repository. Successful loads and concurrent in-flight loads are cached by
//! `(game, resolved knowledge_dir, resolved game_files_dir)` for the lifetime of this process.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use indexmap::IndexMap;
use serde_json::Value;
use thiserror::Error;

use crate::export::characters::{CharacterExport, EMPTY_CHARACTER_EXPORT, parse_character_export};
use crate::export::csv::f64_as_i64_if_integer;
use crate::export::manifest::{ManifestError, verify_game_export};
use crate::export::monsters::{merge_party_rewards, parse_monster_parties, parse_monster_rewards};
use crate::export::types::{
    GameItem, GameMapFile, MonsterReward, WorldEncounters, parse_game_items, parse_game_map_file,
};
use crate::export::world_encounters::{
    WorldEncounterParseError, empty_world_encounters, parse_world_encounters,
};
use crate::script::npc_doors::{NpcDoorError, load_npc_door_openers_for_maps};
use crate::shared::{Env, format_js_number, game_files_dir, is_record, knowledge_dir, num, text};

use super::indexes::{BuildIndexesExtras, ExportInput, build_indexes};
use super::static_data::{
    StaticTable, StaticTables, parse_static_encounters, parse_static_items, parse_static_magic,
    parse_static_maps, parse_static_monsters, parse_static_shops, parse_static_treasures,
};
use super::types::{GameData, GameDataSummary};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceKind {
    Export,
    Static,
}

impl SourceKind {
    const fn missing_remedy(self) -> &'static str {
        match self {
            Self::Export => "没有导出，先跑 export-game-files",
            Self::Static => "没有桥插件静态表，先用 export 查询生成 static 表",
        }
    }
}

/// Errors returned by [`load_game_data`].
///
/// Chinese diagnostic messages mirror `src/data/query/load.ts` verbatim.
#[derive(Debug, Error)]
pub enum LoadGameDataError {
    #[error("{game} 缺少游戏数据 {path}；{remedy}。")]
    MissingGameData {
        game: String,
        path: String,
        remedy: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("读不了 {game} 的游戏数据 {path}：{source}")]
    ReadGameData {
        game: String,
        path: String,
        #[source]
        source: io::Error,
    },
    #[error("读不懂 {game} 的游戏数据 {path}：{source}")]
    ParseGameData {
        game: String,
        path: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("{game} 的导出摘要 {path} 缺少正确的 game 或 maps。")]
    InvalidSummary { game: String, path: String },
    #[error(
        "{game} 的导出摘要有 {expected} 张地图，实际读到 {actual} 张；请重新跑 export-game-files。"
    )]
    MapCountMismatch {
        game: String,
        expected: String,
        actual: usize,
    },
    #[error("{game} 没有地图导出 {maps_dir}；没有导出，先跑 export-game-files。")]
    MissingMapsDir {
        game: String,
        maps_dir: String,
        #[source]
        source: io::Error,
    },
    #[error("读不了 {game} 的地图导出目录 {maps_dir}：{source}")]
    ReadMapsDir {
        game: String,
        maps_dir: String,
        #[source]
        source: io::Error,
    },
    #[error("{game} 的地图导出目录 {maps_dir} 没有 JSON 文件；先跑 export-game-files。")]
    EmptyMapsDir { game: String, maps_dir: String },
    #[error("{game} 的地图导出 {path} 不是有效的地图对象。")]
    InvalidMapObject { game: String, path: String },
    #[error("{game} 的道具导出 {path} 不是以 id 为键的 JSON 对象。")]
    InvalidItemsObject { game: String, path: String },
    #[error("{game} 的世界地图遇敌导出 world-encounters.json 读不懂：{source}")]
    InvalidWorldEncounters {
        game: String,
        #[source]
        source: WorldEncounterParseError,
    },
    #[error("{game} 的静态表 {path} 不是带 rows 数组的 JSON 对象。")]
    InvalidStaticRows { game: String, path: String },
    #[error("{game} 的静态表 {path} 的 table 字段不是 {table}。")]
    WrongStaticTable {
        game: String,
        path: String,
        table: &'static str,
    },
    #[error("{game} 的静态表 {path} 实际属于 {actual_game}。")]
    WrongStaticGame {
        game: String,
        path: String,
        actual_game: String,
    },
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error(
        "{game} 缺少怪物奖励表 {path}；请用导出工具 ffpr-export build-db --keep-json 重新导出，或检查 FFPR_GAME_EXPORT。"
    )]
    MissingMonsterRewards {
        game: String,
        path: String,
        #[source]
        source: io::Error,
    },
    #[error("读不了 {game} 的怪物奖励表 {path}：{source}")]
    ReadMonsterRewards {
        game: String,
        path: String,
        #[source]
        source: io::Error,
    },
    #[error("读不了{label} {path}：{source}")]
    ReadOptionalText {
        label: String,
        path: String,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    NpcDoors(#[from] NpcDoorError),
}

struct ReadExportResult {
    maps: Vec<GameMapFile>,
    items: Vec<GameItem>,
    characters: CharacterExport,
    summary: GameDataSummary,
    world_encounters: WorldEncounters,
}

struct MonsterTables {
    rewards: IndexMap<i64, MonsterReward>,
    /// Party id -> monster ids; empty when `monster_party.csv` is absent.
    parties: IndexMap<i64, Vec<i64>>,
}

fn read_json(path: &Path, game: &str, source_kind: SourceKind) -> Result<Value, LoadGameDataError> {
    let path_str = path.to_string_lossy().into_owned();
    let body = match fs::read_to_string(path) {
        Ok(body) => body,
        Err(source) if source.kind() == io::ErrorKind::NotFound => {
            return Err(LoadGameDataError::MissingGameData {
                game: game.to_owned(),
                path: path_str,
                remedy: source_kind.missing_remedy(),
                source,
            });
        }
        Err(source) => {
            return Err(LoadGameDataError::ReadGameData {
                game: game.to_owned(),
                path: path_str,
                source,
            });
        }
    };
    serde_json::from_str(&body).map_err(|source| LoadGameDataError::ParseGameData {
        game: game.to_owned(),
        path: path_str,
        source,
    })
}

fn read_optional_json(path: &Path, game: &str) -> Result<Option<Value>, LoadGameDataError> {
    match read_json(path, game, SourceKind::Export) {
        Ok(value) => Ok(Some(value)),
        Err(LoadGameDataError::MissingGameData { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_optional_text(path: &Path, label: &str) -> Result<Option<String>, LoadGameDataError> {
    match fs::read_to_string(path) {
        Ok(body) => Ok(Some(body)),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(LoadGameDataError::ReadOptionalText {
            label: label.to_owned(),
            path: path.to_string_lossy().into_owned(),
            source,
        }),
    }
}

fn parse_summary_map_count(
    value: &Value,
    game: &str,
    path: &Path,
) -> Result<f64, LoadGameDataError> {
    let Some(obj) = value.as_object() else {
        return Err(LoadGameDataError::InvalidSummary {
            game: game.to_owned(),
            path: path.to_string_lossy().into_owned(),
        });
    };
    let game_matches = obj.get("game").and_then(text) == Some(game);
    let maps = obj.get("maps").and_then(num);
    match (game_matches, maps) {
        (true, Some(count)) => Ok(count),
        _ => Err(LoadGameDataError::InvalidSummary {
            game: game.to_owned(),
            path: path.to_string_lossy().into_owned(),
        }),
    }
}

/// Primary collation order for printable ASCII under `en-US` UCA (`String.prototype.localeCompare`).
const ASCII_PRIMARY_ORDER: &[u8] =
    b" _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$0123456789abcdefghijklmnopqrstuvwxyz";

const fn build_primary_table() -> [u16; 128] {
    let mut table = [0u16; 128];
    let mut i = 0;
    while i < ASCII_PRIMARY_ORDER.len() {
        let byte = ASCII_PRIMARY_ORDER[i];
        let weight = (i as u16) + 1;
        table[byte as usize] = weight;
        if byte >= b'a' && byte <= b'z' {
            table[(byte - b'a' + b'A') as usize] = weight;
        }
        i += 1;
    }
    table
}

const ASCII_PRIMARY_WEIGHT: [u16; 128] = build_primary_table();

fn char_primary_weight(ch: char) -> u32 {
    let code = ch as u32;
    if code < 128 {
        u32::from(ASCII_PRIMARY_WEIGHT[code as usize])
    } else {
        1_000 + code
    }
}

fn digit_run_end(s: &str, start: usize) -> usize {
    let bytes = s.as_bytes();
    let mut end = start;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    end
}

fn compare_numeric_runs(left: &str, right: &str) -> Ordering {
    let a = left.trim_start_matches('0');
    let b = right.trim_start_matches('0');
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// Matches ECMAScript `left.localeCompare(right, undefined, { numeric: true })` for map filenames.
fn locale_compare_numeric(left: &str, right: &str) -> Ordering {
    // Primary pass: compare numeric runs by integer value and non-digit characters by UCA primary
    // weight (case-insensitive for ASCII letters).
    let mut li = 0;
    let mut ri = 0;
    while li < left.len() && ri < right.len() {
        let (Some(lc), Some(rc)) = (left[li..].chars().next(), right[ri..].chars().next()) else {
            break;
        };
        if lc.is_ascii_digit() && rc.is_ascii_digit() {
            let l_end = digit_run_end(left, li);
            let r_end = digit_run_end(right, ri);
            let cmp = compare_numeric_runs(&left[li..l_end], &right[ri..r_end]);
            if cmp != Ordering::Equal {
                return cmp;
            }
            li = l_end;
            ri = r_end;
        } else {
            let cmp = char_primary_weight(lc).cmp(&char_primary_weight(rc));
            if cmp != Ordering::Equal {
                return cmp;
            }
            li += lc.len_utf8();
            ri += rc.len_utf8();
        }
    }
    if li < left.len() {
        return Ordering::Greater;
    }
    if ri < right.len() {
        return Ordering::Less;
    }

    // Secondary/tertiary pass: break case ties (lowercase before uppercase, matching en-US UCA)
    // while keeping numerically equal leading-zero runs equal.
    let mut li = 0;
    let mut ri = 0;
    while li < left.len() && ri < right.len() {
        let (Some(lc), Some(rc)) = (left[li..].chars().next(), right[ri..].chars().next()) else {
            break;
        };
        if lc.is_ascii_digit() && rc.is_ascii_digit() {
            li = digit_run_end(left, li);
            ri = digit_run_end(right, ri);
            continue;
        }
        if lc != rc {
            let l_upper = lc.is_ascii_uppercase();
            let r_upper = rc.is_ascii_uppercase();
            if l_upper != r_upper {
                return l_upper.cmp(&r_upper);
            }
            return lc.cmp(&rc);
        }
        li += lc.len_utf8();
        ri += rc.len_utf8();
    }
    Ordering::Equal
}

fn read_exported_maps(files_dir: &Path, game: &str) -> Result<Vec<GameMapFile>, LoadGameDataError> {
    let maps_dir = files_dir.join("maps");
    let maps_dir_str = maps_dir.to_string_lossy().into_owned();
    let entries = match fs::read_dir(&maps_dir) {
        Ok(entries) => entries,
        Err(source) if source.kind() == io::ErrorKind::NotFound => {
            return Err(LoadGameDataError::MissingMapsDir {
                game: game.to_owned(),
                maps_dir: maps_dir_str,
                source,
            });
        }
        Err(source) => {
            return Err(LoadGameDataError::ReadMapsDir {
                game: game.to_owned(),
                maps_dir: maps_dir_str,
                source,
            });
        }
    };
    let mut files = Vec::new();
    for entry_result in entries {
        let entry = entry_result.map_err(|source| LoadGameDataError::ReadMapsDir {
            game: game.to_owned(),
            maps_dir: maps_dir_str.clone(),
            source,
        })?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".json") {
            files.push(name);
        }
    }
    files.sort_by(|left, right| locale_compare_numeric(left, right));
    if files.is_empty() {
        return Err(LoadGameDataError::EmptyMapsDir {
            game: game.to_owned(),
            maps_dir: maps_dir_str,
        });
    }
    let mut maps = Vec::with_capacity(files.len());
    for name in files {
        let path = maps_dir.join(&name);
        let value = read_json(&path, game, SourceKind::Export)?;
        let Some(map) = parse_game_map_file(&value) else {
            return Err(LoadGameDataError::InvalidMapObject {
                game: game.to_owned(),
                path: path.to_string_lossy().into_owned(),
            });
        };
        maps.push(map);
    }
    Ok(maps)
}

fn read_export(home: &Path, game: &str) -> Result<ReadExportResult, LoadGameDataError> {
    let files_dir = home.join("files");
    let summary_path = files_dir.join("summary.json");
    let items_path = files_dir.join("items.json");

    let summary_value = read_json(&summary_path, game, SourceKind::Export)?;
    let items_value = read_json(&items_path, game, SourceKind::Export)?;
    let characters_value = read_optional_json(&files_dir.join("characters.json"), game)?;
    let maps = read_exported_maps(&files_dir, game)?;
    let world_value = read_optional_json(&files_dir.join("world-encounters.json"), game)?;

    let raw_map_count = parse_summary_map_count(&summary_value, game, &summary_path)?;
    let expected_maps = f64_as_i64_if_integer(raw_map_count);
    let actual_maps = i64::try_from(maps.len()).ok();
    if expected_maps.is_none() || expected_maps != actual_maps {
        return Err(LoadGameDataError::MapCountMismatch {
            game: game.to_owned(),
            expected: format_js_number(raw_map_count),
            actual: maps.len(),
        });
    }
    let summary = GameDataSummary {
        game: game.to_owned(),
        maps: expected_maps.unwrap_or(0),
    };

    if !is_record(&items_value) {
        return Err(LoadGameDataError::InvalidItemsObject {
            game: game.to_owned(),
            path: items_path.to_string_lossy().into_owned(),
        });
    }

    let world_encounters = match world_value {
        None => empty_world_encounters(),
        Some(value) => parse_world_encounters(&value, Some(game)).map_err(|source| {
            LoadGameDataError::InvalidWorldEncounters {
                game: game.to_owned(),
                source,
            }
        })?,
    };

    let items = parse_game_items(&items_value);
    let characters = match characters_value {
        None => EMPTY_CHARACTER_EXPORT,
        Some(value) => parse_character_export(&value),
    };

    Ok(ReadExportResult {
        maps,
        items,
        characters,
        summary,
        world_encounters,
    })
}

fn read_static_rows(
    static_dir: &Path,
    game: &str,
    table: StaticTable,
) -> Result<Value, LoadGameDataError> {
    let table_name = table.as_str();
    let path = static_dir.join(format!("{table_name}.json"));
    let path_str = path.to_string_lossy().into_owned();
    let value = read_json(&path, game, SourceKind::Static)?;
    let Some(obj) = value.as_object() else {
        return Err(LoadGameDataError::InvalidStaticRows {
            game: game.to_owned(),
            path: path_str,
        });
    };
    let Some(rows) = obj.get("rows").filter(|rows| rows.is_array()) else {
        return Err(LoadGameDataError::InvalidStaticRows {
            game: game.to_owned(),
            path: path_str,
        });
    };
    if obj.get("table").and_then(text) != Some(table_name) {
        return Err(LoadGameDataError::WrongStaticTable {
            game: game.to_owned(),
            path: path_str,
            table: table_name,
        });
    }
    if let Some(file_game) = obj.get("game").and_then(text)
        && file_game != game
    {
        return Err(LoadGameDataError::WrongStaticGame {
            game: game.to_owned(),
            path: path_str,
            actual_game: file_game.to_owned(),
        });
    }
    Ok(rows.clone())
}

fn read_static(home: &Path, game: &str) -> Result<StaticTables, LoadGameDataError> {
    let static_dir = home.join("static");
    let encounters = read_static_rows(&static_dir, game, StaticTable::Encounters)?;
    let items = read_static_rows(&static_dir, game, StaticTable::Items)?;
    let magic = read_static_rows(&static_dir, game, StaticTable::Magic)?;
    let maps = read_static_rows(&static_dir, game, StaticTable::Maps)?;
    let monsters = read_static_rows(&static_dir, game, StaticTable::Monsters)?;
    let shops = read_static_rows(&static_dir, game, StaticTable::Shops)?;
    let treasures = read_static_rows(&static_dir, game, StaticTable::Treasures)?;

    Ok(StaticTables {
        encounters: parse_static_encounters(&encounters),
        items: parse_static_items(&items),
        magic: parse_static_magic(&magic),
        maps: parse_static_maps(&maps),
        monsters: parse_static_monsters(&monsters),
        shops: parse_static_shops(&shops),
        treasures: parse_static_treasures(&treasures),
    })
}

/// `Data/Master/monster.csv` supplies exp/gil/ABP; `monster_party.csv`'s `get_ap` fills ABP
/// when the monster row has none (one battle with a party grants it) and its monster columns
/// supply script-only encounter groups. A missing `monster.csv` is an error, never an empty table.
fn read_monster_tables(game: &str, export_dir: &Path) -> Result<MonsterTables, LoadGameDataError> {
    let master = export_dir.join("Data").join("Master");
    let path = master.join("monster.csv");
    let path_str = path.to_string_lossy().into_owned();
    let body = match fs::read_to_string(&path) {
        Ok(body) => body,
        Err(source) if source.kind() == io::ErrorKind::NotFound => {
            return Err(LoadGameDataError::MissingMonsterRewards {
                game: game.to_owned(),
                path: path_str,
                source,
            });
        }
        Err(source) => {
            return Err(LoadGameDataError::ReadMonsterRewards {
                game: game.to_owned(),
                path: path_str,
                source,
            });
        }
    };
    let rewards = parse_monster_rewards(&body);
    let parties_label = format!("{game} 的怪物编组表");
    let Some(parties_text) = read_optional_text(&master.join("monster_party.csv"), &parties_label)?
    else {
        return Ok(MonsterTables {
            rewards,
            parties: IndexMap::new(),
        });
    };
    let parties = parse_monster_parties(&parties_text);
    let merged_rewards = merge_party_rewards(&rewards, &parties);
    let party_map = parties
        .into_iter()
        .map(|party| (party.id, party.monster_ids))
        .collect();
    Ok(MonsterTables {
        rewards: merged_rewards,
        parties: party_map,
    })
}

fn load_uncached(game: &str, env: &Env) -> Result<Arc<GameData>, LoadGameDataError> {
    let home = knowledge_dir(game, env);
    // Read the export first: a missing export is the most common setup error and its message must
    // not lose a race with a missing static table.
    let exported = read_export(&home, game)?;
    let static_tables = read_static(&home, game)?;
    let verified = verify_game_export(game, env)?;
    let export_dir = Path::new(&verified.directory);
    let monster_tables = read_monster_tables(game, export_dir)?;
    let npc_door_openers = load_npc_door_openers_for_maps(&exported.maps, export_dir)?;
    let data = build_indexes(
        game,
        ExportInput {
            maps: exported.maps,
            items: exported.items,
            characters: Some(exported.characters),
            summary: exported.summary,
        },
        static_tables,
        BuildIndexesExtras {
            monster_rewards: monster_tables.rewards,
            monster_parties: monster_tables.parties,
            world_encounters: exported.world_encounters,
            npc_door_openers,
        },
    );
    Ok(Arc::new(data))
}

/// Lexically resolves `path` against the current working directory without requiring it to exist,
/// matching Node's `path.resolve(path)` for per-process cache keys.
fn resolve_path(path: &Path) -> PathBuf {
    let base = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in base.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

type CacheSlot = Arc<Mutex<Option<Arc<GameData>>>>;

fn game_data_cache() -> &'static Mutex<HashMap<String, CacheSlot>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CacheSlot>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Loads one title's complete offline export, bridge static tables, master monster tables, and
/// NPC-opened door links. Successful loads are cached per process by game and resolved directories;
/// failed loads are never cached.
pub fn load_game_data(game: &str, env: &Env) -> Result<Arc<GameData>, LoadGameDataError> {
    let cache_key = format!(
        "{game}\0{}\0{}",
        resolve_path(&knowledge_dir(game, env)).to_string_lossy(),
        resolve_path(&game_files_dir(game, env)).to_string_lossy(),
    );
    let slot = {
        let mut cache = game_data_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(
            cache
                .entry(cache_key)
                .or_insert_with(|| Arc::new(Mutex::new(None))),
        )
    };
    let mut guard = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(cached) = guard.as_ref() {
        return Ok(Arc::clone(cached));
    }
    let loaded = load_uncached(game, env)?;
    *guard = Some(Arc::clone(&loaded));
    Ok(loaded)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use serde_json::json;

    use crate::shared::Env;

    use super::{load_game_data, locale_compare_numeric};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn fixture_deps() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("data")
            .join("query")
    }

    fn fixture_env() -> Env {
        let root = fixture_deps().to_string_lossy().into_owned();
        Env::from_pairs([
            ("FFPR_DEPS", root.as_str()),
            ("FFPR_GAME_EXPORT", root.as_str()),
        ])
    }

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ffpr-query-load-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn env(&self) -> Env {
            let root = self.path.to_string_lossy().into_owned();
            Env::from_pairs([
                ("FFPR_DEPS", root.as_str()),
                ("FFPR_GAME_EXPORT", root.as_str()),
            ])
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn copy_dir_recursive(src: &Path, dst: &Path) {
        fs::create_dir_all(dst).expect("create dst dir");
        for entry in fs::read_dir(src).expect("read src dir") {
            let entry = entry.expect("dir entry");
            let file_type = entry.file_type().expect("file type");
            let target = dst.join(entry.file_name());
            if file_type.is_dir() {
                copy_dir_recursive(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), target).expect("copy file");
            }
        }
    }

    /// Ported from `test/data/query/loading/load.test.ts`.
    #[test]
    fn load_game_data_caches_one_parsed_repository_per_game() {
        let env = fixture_env();
        let first = load_game_data("ff1", &env).expect("first load succeeds");
        let second = load_game_data("ff1", &env).expect("second load hits cache");
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(first.summary.game, "ff1");
        assert_eq!(first.maps.len(), 3);
        assert_eq!(first.static_maps.len(), 3);
    }

    /// Ported from `test/data/query/loading/load.test.ts`.
    #[test]
    fn missing_export_explains_which_command_generates_it() {
        let env = fixture_env();
        let err = load_game_data("ff9", &env).expect_err("missing ff9 export must error");
        let msg = err.to_string();
        assert!(msg.contains("没有导出，先跑 export-game-files"), "{msg}");
    }

    /// Ported from `test/data/query/loading/monster-rewards.test.ts`.
    #[test]
    fn missing_monster_csv_is_a_chinese_error_not_an_empty_reward_table() {
        let temp = TempDir::new("rewards");
        copy_dir_recursive(
            &fixture_deps().join("knowledge"),
            &temp.path().join("knowledge"),
        );
        let export_dir = temp.path().join("ff1").join("export");
        fs::create_dir_all(&export_dir).expect("create export dir");
        let manifest = json!({
            "tool": "ffpr-export",
            "toolVersion": "0.0.0-test",
            "command": "export",
            "status": "completed",
            "game": { "id": "ff1" },
            "steamBuildId": "test-build-1",
            "failures": [],
        });
        fs::write(
            export_dir.join("manifest.json"),
            format!(
                "{}\n",
                serde_json::to_string_pretty(&manifest).expect("format manifest")
            ),
        )
        .expect("write manifest");

        let env = temp.env();
        let err = load_game_data("ff1", &env).expect_err("missing monster.csv must fail");
        let msg = err.to_string();
        assert!(msg.contains("缺少怪物奖励表"), "{msg}");
        assert!(msg.contains("monster.csv"), "{msg}");

        // Failed loads must not be cached: copying Data/Master makes the retry succeed.
        copy_dir_recursive(
            &fixture_deps().join("ff1").join("export").join("Data"),
            &export_dir.join("Data"),
        );
        let loaded = load_game_data("ff1", &env).expect("retry after adding monster.csv succeeds");
        assert_eq!(loaded.maps.len(), 3);
    }

    #[test]
    fn numeric_filename_sort_matches_js_locale_compare_numeric() {
        let mut names = vec!["100.json", "2.json", "12.json", "1.json", "10.json"];
        names.sort_by(|left, right| locale_compare_numeric(left, right));
        assert_eq!(
            names,
            vec!["1.json", "2.json", "10.json", "12.json", "100.json"]
        );

        let mut mixed = vec!["Map_10.json", "map_2.json", "map_10.json", "map_1.json"];
        mixed.sort_by(|left, right| locale_compare_numeric(left, right));
        assert_eq!(
            mixed,
            vec!["map_1.json", "map_2.json", "map_10.json", "Map_10.json"]
        );
    }

    #[test]
    fn malformed_summary_static_table_and_world_encounters_report_chinese_errors() {
        let temp = TempDir::new("errors");
        copy_dir_recursive(&fixture_deps(), temp.path());
        let env = temp.env();

        // Wrong summary map count.
        let summary_path = temp.path().join("knowledge/ff1/files/summary.json");
        let orig_summary = fs::read_to_string(&summary_path).expect("read summary");
        fs::write(&summary_path, r#"{"game":"ff1","maps":99}"#).expect("write bad summary");
        let err = load_game_data("ff1", &env).expect_err("map count mismatch must fail");
        assert!(
            err.to_string()
                .contains("ff1 的导出摘要有 99 张地图，实际读到 3 张"),
            "{err}"
        );
        fs::write(&summary_path, orig_summary).expect("restore summary");

        // Wrong static table `game` field.
        let maps_static_path = temp.path().join("knowledge/ff1/static/maps.json");
        let orig_maps_static = fs::read_to_string(&maps_static_path).expect("read static maps");
        fs::write(
            &maps_static_path,
            r#"{"game":"ff5","table":"maps","rows":[]}"#,
        )
        .expect("write wrong game static");
        let err_game = load_game_data("ff1", &env).expect_err("wrong static game must fail");
        assert!(err_game.to_string().contains("实际属于 ff5"), "{err_game}");

        // Wrong static table `table` field.
        fs::write(
            &maps_static_path,
            r#"{"game":"ff1","table":"shops","rows":[]}"#,
        )
        .expect("write wrong table static");
        let err_table = load_game_data("ff1", &env).expect_err("wrong static table must fail");
        assert!(
            err_table.to_string().contains("table 字段不是 maps"),
            "{err_table}"
        );
        fs::write(&maps_static_path, orig_maps_static).expect("restore static maps");

        // Missing static table reports bridge export remedy.
        let magic_static_path = temp.path().join("knowledge/ff1/static/magic.json");
        let orig_magic = fs::read_to_string(&magic_static_path).expect("read magic");
        fs::remove_file(&magic_static_path).expect("remove magic");
        let err_missing_static =
            load_game_data("ff1", &env).expect_err("missing static table must fail");
        assert!(
            err_missing_static
                .to_string()
                .contains("没有桥插件静态表，先用 export 查询生成 static 表"),
            "{err_missing_static}"
        );
        fs::write(&magic_static_path, orig_magic).expect("restore magic");

        // Invalid world-encounters.json wraps WorldEncounterParseError.
        let world_path = temp
            .path()
            .join("knowledge/ff1/files/world-encounters.json");
        fs::write(&world_path, "[]").expect("write bad world-encounters");
        let err_world = load_game_data("ff1", &env).expect_err("bad world-encounters must fail");
        assert!(
            err_world
                .to_string()
                .contains("ff1 的世界地图遇敌导出 world-encounters.json 读不懂"),
            "{err_world}"
        );
    }
}
