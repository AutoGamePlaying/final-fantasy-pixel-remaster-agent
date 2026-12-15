//! Save-local bestiary. Won battles and enemy `battle.hit` pushes contribute numbers; snapshots
//! are keyed by the game's save count so loading a save can restore the matching set.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use super::types::{BattleRecord, BattleResult};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BestiarySnapshot {
    pub at: String,
    pub numbers: Vec<i64>,
}

#[derive(Debug, Serialize)]
struct SaveFile<'a> {
    game: &'a str,
    snapshots: BTreeMap<String, &'a BestiarySnapshot>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BestiaryBackfill {
    pub records: usize,
    pub numbers: usize,
}

#[derive(Debug, Error)]
pub enum BestiaryError {
    #[error("读不了本档图鉴 {path}:{source}")]
    Read {
        path: String,
        #[source]
        source: io::Error,
    },
    #[error("读不懂本档图鉴 {path}:{source}")]
    Parse {
        path: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("本档图鉴 {path} 不是 JSON 对象")]
    NotObject { path: String },
    #[error("写不了本档图鉴 {path}:{source}")]
    Write {
        path: String,
        #[source]
        source: io::Error,
    },
}

fn win(result: BattleResult) -> bool {
    matches!(result, BattleResult::Ok | BattleResult::Hard)
}

pub fn record_kills(battle: &BattleRecord, names: &HashMap<String, i64>) -> Vec<i64> {
    if !win(battle.result) {
        return Vec::new();
    }
    let mut numbers = Vec::new();
    for enemy in &battle.enemies {
        let book = match enemy.book {
            Some(Some(book)) => Some(book),
            Some(None) | None => names.get(&enemy.name).copied(),
        };
        if let Some(book) = book.filter(|book| *book > 0) {
            numbers.push(book);
        }
    }
    numbers
}

pub fn hit_kill(raw: &Value) -> Option<i64> {
    if raw.get("type").and_then(Value::as_str) != Some("battle.hit") {
        return None;
    }
    let target = raw.get("target").and_then(Value::as_object);
    if target
        .and_then(|target| target.get("side"))
        .and_then(Value::as_str)
        != Some("enemy")
    {
        return None;
    }
    let hp = target
        .and_then(|target| target.get("hp"))
        .and_then(Value::as_f64);
    let book = target
        .and_then(|target| target.get("book"))
        .and_then(Value::as_f64)
        .filter(|book| book.is_finite() && book.fract() == 0.0)
        .map(|book| book as i64);
    if hp == Some(0.0) {
        book.filter(|book| *book > 0)
    } else {
        None
    }
}

#[derive(Debug, Clone)]
pub struct BestiarySave {
    pub game: String,
    pub path: Option<PathBuf>,
    pub snapshots: BTreeMap<i64, BestiarySnapshot>,
    /// Set semantics with the same insertion order as JavaScript's `Set`.
    pub numbers: Vec<i64>,
    pub saves: Option<i64>,
    pub backfill: Option<BestiaryBackfill>,
}

impl BestiarySave {
    fn new(game: &str, path: Option<&Path>) -> Self {
        Self {
            game: game.to_owned(),
            path: path.map(Path::to_path_buf),
            snapshots: BTreeMap::new(),
            numbers: Vec::new(),
            saves: None,
            backfill: None,
        }
    }

    pub fn load(game: &str, path: Option<&Path>) -> Result<Self, BestiaryError> {
        let mut store = Self::new(game, path);
        let Some(path) = path else {
            return Ok(store);
        };
        let body = match fs::read_to_string(path) {
            Ok(body) => body,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(store),
            Err(source) => {
                return Err(BestiaryError::Read {
                    path: path.display().to_string(),
                    source,
                });
            }
        };
        let parsed: Value = serde_json::from_str(&body).map_err(|source| BestiaryError::Parse {
            path: path.display().to_string(),
            source,
        })?;
        let Some(root) = parsed.as_object() else {
            return Err(BestiaryError::NotObject {
                path: path.display().to_string(),
            });
        };
        let empty = serde_json::Map::new();
        let snapshots = root
            .get("snapshots")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        for (key, value) in snapshots {
            let Some(value) = value.as_object() else {
                continue;
            };
            let Ok(saves) = key.parse::<i64>() else {
                continue;
            };
            let at = value
                .get("at")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let numbers = value
                .get("numbers")
                .and_then(Value::as_array)
                .map(|numbers| {
                    numbers
                        .iter()
                        .filter_map(Value::as_f64)
                        .filter(|number| {
                            number.is_finite() && number.fract() == 0.0 && *number > 0.0
                        })
                        .map(|number| number as i64)
                        .collect()
                })
                .unwrap_or_default();
            store
                .snapshots
                .insert(saves, BestiarySnapshot { at, numbers });
        }
        Ok(store)
    }

    pub fn reload(&mut self) -> Result<(), BestiaryError> {
        let fresh = Self::load(&self.game, self.path.as_deref())?;
        self.snapshots = fresh.snapshots;
        self.numbers.clear();
        self.saves = None;
        self.backfill = None;
        Ok(())
    }

    pub fn snapshot_for(&self, saves: Option<i64>) -> Option<&BestiarySnapshot> {
        saves.and_then(|saves| self.snapshots.get(&saves))
    }

    pub fn restore(
        &mut self,
        saves: Option<i64>,
        records: &[BattleRecord],
        names: &HashMap<String, i64>,
    ) {
        if saves == self.saves {
            return;
        }
        let snapshot = self.snapshot_for(saves).cloned();
        self.numbers.clear();
        if let Some(snapshot) = &snapshot {
            for number in &snapshot.numbers {
                self.insert_number(*number);
            }
        }
        let after: Vec<&BattleRecord> = match &snapshot {
            Some(snapshot) => records
                .iter()
                .filter(|record| record.started_at > snapshot.at)
                .collect(),
            None => records.iter().collect(),
        };
        let backfill = snapshot.is_none() && saves.is_some() && !records.is_empty();
        let mut added = 0;
        for battle in after.iter().copied() {
            for number in record_kills(battle, names) {
                if !self.numbers.contains(&number) {
                    added += 1;
                }
                self.insert_number(number);
            }
        }
        if backfill {
            self.backfill = Some(BestiaryBackfill {
                records: after.len(),
                numbers: added,
            });
        }
        self.saves = saves;
    }

    pub fn observe_hit(&mut self, raw: &Value) {
        if let Some(number) = hit_kill(raw) {
            self.insert_number(number);
        }
    }

    pub fn observe_records(&mut self, records: &[BattleRecord], names: &HashMap<String, i64>) {
        for battle in records {
            for number in record_kills(battle, names) {
                self.insert_number(number);
            }
        }
    }

    fn insert_number(&mut self, number: i64) {
        if !self.numbers.contains(&number) {
            self.numbers.push(number);
        }
    }

    pub fn has(&self, number: Option<i64>) -> bool {
        number.is_some_and(|number| self.numbers.contains(&number))
    }

    pub fn snapshot(&mut self, saves: i64, at: &str) -> Result<(), BestiaryError> {
        let mut numbers = self.numbers.clone();
        numbers.sort_unstable();
        self.snapshots.insert(
            saves,
            BestiarySnapshot {
                at: at.to_owned(),
                numbers,
            },
        );
        self.saves = Some(saves);
        self.backfill = None;
        self.save()
    }

    pub fn save(&self) -> Result<(), BestiaryError> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent).map_err(|source| BestiaryError::Write {
                path: path.display().to_string(),
                source,
            })?;
        }
        let snapshots: BTreeMap<String, &BestiarySnapshot> = self
            .snapshots
            .iter()
            .map(|(saves, snapshot)| (saves.to_string(), snapshot))
            .collect();
        let data = SaveFile {
            game: &self.game,
            snapshots,
        };
        let mut output = Vec::new();
        let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
        let mut serializer = serde_json::Serializer::with_formatter(&mut output, formatter);
        data.serialize(&mut serializer)
            .map_err(|error| BestiaryError::Write {
                path: path.display().to_string(),
                source: io::Error::other(error),
            })?;
        output.push(b'\n');
        fs::write(path, output).map_err(|source| BestiaryError::Write {
            path: path.display().to_string(),
            source,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::fs;

    use serde_json::{Value, json};

    use super::{BestiaryError, BestiarySave, hit_kill, record_kills};
    use crate::battle::record::paths::bestiary_save_path;
    use crate::battle::record::tests::{TempDir, battle, unit};
    use crate::battle::record::types::{BattleResult, BattleUnit};
    use ffpr_data::shared::Env;

    fn enemy(book: Option<i64>) -> BattleUnit {
        enemy_named(book, "测试小怪")
    }

    fn enemy_named(book: Option<i64>, name: &str) -> BattleUnit {
        unit(Some(book), name)
    }

    #[test]
    fn a_won_battle_counts_enemy_bestiary_numbers_and_a_lost_one_counts_nothing() {
        let names = HashMap::new();
        let mut won = battle();
        won.enemies = vec![enemy(Some(9001)), enemy(Some(9002))];
        assert_eq!(record_kills(&won, &names), [9001, 9002]);
        won.result = BattleResult::Wipe;
        assert!(record_kills(&won, &names).is_empty());
        won.result = BattleResult::Timeout;
        assert!(record_kills(&won, &names).is_empty());
        won.result = BattleResult::Hard;
        won.enemies = vec![enemy(None)];
        assert!(record_kills(&won, &names).is_empty());
    }

    #[test]
    fn old_records_without_a_book_are_counted_through_a_monster_name_map() {
        let mut old = battle();
        old.enemies = vec![enemy_named(None, "测试小怪"), enemy_named(None, "测试幽灵")];
        let names = HashMap::from([("测试小怪".to_owned(), 9001)]);
        assert_eq!(record_kills(&old, &names), [9001]);
    }

    #[test]
    fn a_battle_hit_that_leaves_an_enemy_at_zero_hp_is_a_kill() {
        assert_eq!(
            hit_kill(&json!({"type":"battle.hit","target":{"side":"enemy","hp":0,"book":9001}})),
            Some(9001)
        );
        assert_eq!(
            hit_kill(&json!({"type":"battle.hit","target":{"side":"enemy","hp":3,"book":9001}})),
            None
        );
        assert_eq!(
            hit_kill(&json!({"type":"battle.hit","target":{"side":"player","hp":0,"book":9001}})),
            None
        );
        assert_eq!(
            hit_kill(&json!({"type":"battle.act","target":{"side":"enemy","hp":0,"book":9001}})),
            None
        );
        assert_eq!(
            hit_kill(&json!({"type":"battle.hit","target":{"side":"enemy","hp":0,"book":0}})),
            None
        );
        assert_eq!(hit_kill(&json!({"type":"battle.hit"})), None);
    }

    #[test]
    fn bestiary_restores_save_count_snapshot_and_adds_later_wins()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = TempDir::new("bestiary-restore")?;
        let env = Env::from_pairs([("FFPR_DEPS", directory.path().to_string_lossy())]);
        let path = bestiary_save_path("ff5", &env);
        assert_eq!(path, directory.path().join("run/bestiary-save-ff5.json"));
        let mut store = BestiarySave::load("ff5", Some(&path))?;
        store.observe_hit(
            &json!({"type":"battle.hit","target":{"side":"enemy","hp":0,"book":9001}}),
        );
        let mut won = battle();
        won.enemies = vec![enemy(Some(9002))];
        store.observe_records(&[won], &HashMap::new());
        assert!(store.has(Some(9001)));
        assert!(store.has(Some(9002)));

        store.snapshot(3, "2026-11-04T00:00:00.000Z")?;
        let mut reloaded = BestiarySave::load("ff5", Some(&path))?;
        let snapshot = reloaded.snapshot_for(Some(3));
        assert_eq!(
            snapshot.map(|snapshot| snapshot.at.as_str()),
            Some("2026-11-04T00:00:00.000Z")
        );
        assert_eq!(
            snapshot.map(|snapshot| snapshot.numbers.as_slice()),
            Some(&[9001, 9002][..])
        );
        let mut before = battle();
        before.started_at = "2026-11-03T23:00:00.000Z".to_owned();
        before.enemies = vec![enemy(Some(9003))];
        let mut after = battle();
        after.started_at = "2026-11-04T01:00:00.000Z".to_owned();
        after.enemies = vec![enemy(Some(9004))];
        reloaded.restore(Some(3), &[before, after], &HashMap::new());
        let mut numbers = reloaded.numbers.clone();
        numbers.sort_unstable();
        assert_eq!(numbers, [9001, 9002, 9004]);
        assert!(!reloaded.has(Some(9003)));
        assert_eq!(reloaded.backfill, None);

        let file: Value = serde_json::from_str(&fs::read_to_string(path)?)?;
        assert_eq!(file.get("game").and_then(Value::as_str), Some("ff5"));
        assert!(
            file.get("snapshots")
                .and_then(|value| value.get("3"))
                .is_some()
        );
        Ok(())
    }

    #[test]
    fn no_snapshot_means_a_one_time_backfill_from_all_battle_records()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut store = BestiarySave::load("ff5", None)?;
        let mut first = battle();
        first.enemies = vec![enemy(Some(9001))];
        let mut second = battle();
        second.started_at = "2026-11-03T11:00:00.000Z".to_owned();
        second.enemies = vec![enemy(Some(9002)), enemy(Some(9001))];
        store.restore(Some(1), &[first, second], &HashMap::new());
        let mut numbers = store.numbers.clone();
        numbers.sort_unstable();
        assert_eq!(numbers, [9001, 9002]);
        assert_eq!(store.backfill.map(|backfill| backfill.records), Some(2));
        assert_eq!(store.backfill.map(|backfill| backfill.numbers), Some(2));
        store.restore(Some(1), &[], &HashMap::new());
        assert_eq!(store.numbers.len(), 2);
        Ok(())
    }

    #[test]
    fn observing_records_folds_old_records_without_book_by_name()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut store = BestiarySave::load("ff5", None)?;
        let mut old = battle();
        old.enemies = vec![enemy_named(None, "测试小怪")];
        let mut lost = battle();
        lost.result = BattleResult::Wipe;
        let names = HashMap::from([("测试小怪".to_owned(), 9001)]);
        store.observe_records(&[old, lost], &names);
        assert_eq!(store.numbers, [9001]);
        assert!(!store.has(None));
        Ok(())
    }

    #[test]
    fn reload_rereads_file_and_clears_live_set_for_restore()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = TempDir::new("bestiary-reload")?;
        let path = directory.path().join("bestiary-save-ff5.json");
        let mut store = BestiarySave::load("ff5", Some(&path))?;
        store.observe_hit(
            &json!({"type":"battle.hit","target":{"side":"enemy","hp":0,"book":9001}}),
        );
        store.snapshot(1, "2026-11-04T00:00:00.000Z")?;
        fs::write(
            &path,
            serde_json::to_string(&json!({
                "game":"ff5",
                "snapshots":{"2":{"at":"2026-11-05T00:00:00.000Z","numbers":[9002]}}
            }))?,
        )?;
        store.reload()?;
        assert!(store.numbers.is_empty());
        assert_eq!(store.saves, None);
        assert_eq!(store.backfill, None);
        assert_eq!(
            store
                .snapshot_for(Some(2))
                .map(|snapshot| snapshot.numbers.as_slice()),
            Some(&[9002][..])
        );
        store.restore(Some(2), &[], &HashMap::new());
        assert_eq!(store.numbers, [9002]);
        Ok(())
    }

    #[test]
    fn malformed_bestiary_file_reports_what_could_not_be_read()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = TempDir::new("bestiary-malformed")?;
        let path = directory.path().join("bestiary-save-ff5.json");
        fs::write(&path, "{not json")?;
        assert!(matches!(
            BestiarySave::load("ff5", Some(&path)),
            Err(BestiaryError::Parse { .. })
        ));
        fs::write(&path, "[]")?;
        assert!(matches!(
            BestiarySave::load("ff5", Some(&path)),
            Err(BestiaryError::NotObject { .. })
        ));
        Ok(())
    }
}
