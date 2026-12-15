//! What each monster is weak to, absorbs, and is immune to (task 07): the prior knowledge a
//! planner or data layer injects, merged with what a battle taught us, kept in
//! `<runDir>/elements-<game>.json`. Enemy rows are keyed by the bestiary number (`book`) when
//! they have one, otherwise by name, because the game shows Chinese names in battle while a
//! guide may write them in English.
//!
//! Corresponds to `src/skills/battle/record/elements.ts` (`docs/migration-plan.md` §6 M5).

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};

use async_trait::async_trait;
use ffpr_data::shared::{list, num, text};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio::fs;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use crate::battle::rules::{Element, ElementKnowledge, EnemyResistances, OrderedMap, to_element};

/// One monster's known elements, supplied before any battle is fought.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElementPriorEntry {
    /// Bestiary number; when absent the name is the key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub book: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub weak: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub absorb: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub immune: Vec<String>,
}

/// Errors raised when reading or writing the per-game element knowledge file.
#[derive(Debug, Error)]
pub enum ElementsError {
    #[error("已取消属性知识读取")]
    Cancelled,
    #[error("读不了属性知识 {path}:{source}")]
    Read {
        path: String,
        #[source]
        source: io::Error,
    },
    #[error("读不懂属性知识 {path}:{source}")]
    Parse {
        path: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("属性知识 {path} 不是 JSON 对象")]
    NotObject { path: String },
    #[error("写不了属性知识 {path}:{source}")]
    Write {
        path: String,
        #[source]
        source: io::Error,
    },
}

/// Element knowledge that can also grow from a battle.
#[async_trait]
pub trait ElementLearner: ElementKnowledge + Send + Sync {
    async fn learn_absorb(
        &self,
        enemy: &Value,
        element: &str,
    ) -> Result<Option<String>, ElementsError>;
}

#[derive(Debug, Clone)]
struct Entry {
    key: String,
    name: String,
    book: Option<i64>,
    weak: Vec<Element>,
    absorb: Vec<Element>,
    immune: Vec<Element>,
    /// Absorb elements a battle taught us, in insertion order; only these are written back.
    learned: Vec<Element>,
}

#[derive(Debug, Serialize)]
struct SavedEntry {
    name: String,
    book: Option<i64>,
    absorb: Vec<Element>,
}

#[derive(Debug, Default)]
struct ElementsState {
    entries: Vec<Entry>,
    by_key: HashMap<String, usize>,
    by_book: HashMap<i64, usize>,
    by_name: HashMap<String, usize>,
}

impl ElementsState {
    fn ensure(&mut self, book: Option<i64>, name: &str) -> usize {
        let key = match book {
            Some(number) => number.to_string(),
            None => normalize_name(name),
        };
        let index = if let Some(&existing) = self.by_key.get(&key) {
            existing
        } else {
            let index = self.entries.len();
            self.entries.push(Entry {
                key: key.clone(),
                name: name.to_owned(),
                book,
                weak: Vec::new(),
                absorb: Vec::new(),
                immune: Vec::new(),
                learned: Vec::new(),
            });
            self.by_key.insert(key, index);
            index
        };
        if !name.is_empty() {
            if self.entries[index].name.is_empty() {
                self.entries[index].name = name.to_owned();
            }
            self.by_name.insert(normalize_name(name), index);
        }
        if let Some(number) = book {
            self.by_book.insert(number, index);
        }
        index
    }

    fn find_entry(&self, enemy: &Value) -> Option<usize> {
        let map = enemy.as_object()?;
        if let Some(book) = book_num(map.get("book"))
            && let Some(&index) = self.by_book.get(&book)
        {
            return Some(index);
        }
        if let Some(name) = map.get("name").and_then(text) {
            return self.by_name.get(&normalize_name(name)).copied();
        }
        None
    }

    /// The row's entry, created on first sight when it has a number or a name.
    fn entry_for(&mut self, enemy: &Value) -> Option<usize> {
        if let Some(known) = self.find_entry(enemy) {
            return Some(known);
        }
        let map = enemy.as_object()?;
        let book = book_num(map.get("book"));
        let name = map.get("name").and_then(text).unwrap_or("");
        if book.is_none() && name.is_empty() {
            return None;
        }
        Some(self.ensure(book, name))
    }
}

#[derive(Debug)]
struct ElementsInner {
    path: Option<PathBuf>,
    state: StdMutex<ElementsState>,
    write_lock: AsyncMutex<()>,
}

/// Enemy element knowledge. [`Elements::load`] merges the injected prior lists with the file of
/// what battles learned; [`Elements::from_prior`] builds the prior half alone, for tests and
/// callers that already have the knowledge in memory.
#[derive(Debug, Clone)]
pub struct Elements {
    inner: Arc<ElementsInner>,
}

impl Elements {
    pub fn new(path: Option<&Path>) -> Self {
        Self {
            inner: Arc::new(ElementsInner {
                path: path.map(Path::to_path_buf),
                state: StdMutex::new(ElementsState::default()),
                write_lock: AsyncMutex::new(()),
            }),
        }
    }

    pub fn from_prior(prior: &[ElementPriorEntry], path: Option<&Path>) -> Self {
        let elements = Self::new(path);
        for entry in prior {
            elements.add_prior(entry);
        }
        elements
    }

    pub async fn load(
        path: Option<&Path>,
        prior: &[ElementPriorEntry],
        cancel: &CancellationToken,
    ) -> Result<Self, ElementsError> {
        let elements = Self::from_prior(prior, path);
        elements.read(cancel).await?;
        Ok(elements)
    }

    pub fn path(&self) -> Option<&Path> {
        self.inner.path.as_deref()
    }

    /// Merge one prior row; unknown element spellings are ignored, as the guide reader did.
    pub fn add_prior(&self, prior: &ElementPriorEntry) {
        let book = prior.book;
        let name = prior.name.as_deref().unwrap_or("").trim();
        if book.is_none() && name.is_empty() {
            return;
        }
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let index = state.ensure(book, name);
        let entry = &mut state.entries[index];
        add_unique(&mut entry.weak, &elements_of(&prior.weak));
        add_unique(&mut entry.absorb, &elements_of(&prior.absorb));
        add_unique(&mut entry.immune, &elements_of(&prior.immune));
        // A learned absorb beats the prior's weakness, even when the prior is merged after it.
        entry.weak.retain(|element| !entry.absorb.contains(element));
    }

    pub fn lookup(&self, enemy: &Value) -> Option<EnemyResistances> {
        let state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let index = state.find_entry(enemy)?;
        let entry = &state.entries[index];
        Some(EnemyResistances {
            weak: entry.weak.clone(),
            absorb: entry.absorb.clone(),
            immune: entry.immune.clone(),
        })
    }

    /// Record an element the enemy absorbed (its HP rose after the hit) and save. Returns what
    /// to tell the player, or `None` when it was already known.
    pub async fn learn_absorb(
        &self,
        enemy: &Value,
        element: &str,
    ) -> Result<Option<String>, ElementsError> {
        let learned_note = {
            let wanted = to_element(element);
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let entry_index = state.entry_for(enemy);
            let (Some(wanted), Some(index)) = (wanted, entry_index) else {
                return Ok(None);
            };
            let entry = &mut state.entries[index];
            if entry.absorb.contains(&wanted) {
                return Ok(None);
            }
            entry.absorb.push(wanted);
            add_unique(&mut entry.learned, &[wanted]);
            entry.weak.retain(|known| *known != wanted);
            entry.immune.retain(|known| *known != wanted);
            let name = enemy
                .as_object()
                .and_then(|map| map.get("name"))
                .and_then(text)
                .unwrap_or(&entry.name);
            format!("{name} 吸收{wanted},以后不对它用{wanted}")
        };
        self.save().await?;
        Ok(Some(learned_note))
    }

    pub async fn save(&self) -> Result<(), ElementsError> {
        let Some(path) = self.inner.path.as_deref() else {
            return Ok(());
        };
        let _guard = self.inner.write_lock.lock().await;
        // Only what battles learned belongs in this file; the prior half is rebuilt from the
        // injected knowledge on every load, so an updated prior is never overridden by stale saves.
        let data = {
            let state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let mut map: OrderedMap<SavedEntry> = OrderedMap::new();
            for entry in &state.entries {
                if entry.learned.is_empty() {
                    continue;
                }
                map.insert(
                    entry.key.clone(),
                    SavedEntry {
                        name: entry.name.clone(),
                        book: entry.book,
                        absorb: entry.learned.clone(),
                    },
                );
            }
            map
        };
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)
                .await
                .map_err(|source| ElementsError::Write {
                    path: path.display().to_string(),
                    source,
                })?;
        }
        let mut output = Vec::new();
        let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
        let mut serializer = serde_json::Serializer::with_formatter(&mut output, formatter);
        data.serialize(&mut serializer)
            .map_err(|error| ElementsError::Write {
                path: path.display().to_string(),
                source: io::Error::other(error),
            })?;
        fs::write(path, output)
            .await
            .map_err(|source| ElementsError::Write {
                path: path.display().to_string(),
                source,
            })
    }

    async fn read(&self, cancel: &CancellationToken) -> Result<(), ElementsError> {
        let Some(path) = self.inner.path.as_deref() else {
            return Ok(());
        };
        if cancel.is_cancelled() {
            return Err(ElementsError::Cancelled);
        }
        let body = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ElementsError::Cancelled),
            res = fs::read_to_string(path) => match res {
                Ok(text) => text,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(source) => {
                    if cancel.is_cancelled() {
                        return Err(ElementsError::Cancelled);
                    }
                    return Err(ElementsError::Read {
                        path: path.display().to_string(),
                        source,
                    });
                }
            }
        };
        let parsed: Value = serde_json::from_str(&body).map_err(|source| ElementsError::Parse {
            path: path.display().to_string(),
            source,
        })?;
        let Some(root) = parsed.as_object() else {
            return Err(ElementsError::NotObject {
                path: path.display().to_string(),
            });
        };
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for (key, raw_value) in root {
            let Some(raw) = raw_value.as_object() else {
                continue;
            };
            let name = raw.get("name").and_then(text).unwrap_or(key);
            let stored = book_num(raw.get("book"));
            let book = stored.or_else(|| {
                if !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_digit()) {
                    key.parse::<i64>().ok()
                } else {
                    None
                }
            });
            let index = state.ensure(book, name);
            let weak = elements_of(&string_list(raw.get("weak")));
            let absorbed = elements_of(&string_list(raw.get("absorb")));
            let immune = elements_of(&string_list(raw.get("immune")));
            let entry = &mut state.entries[index];
            add_unique(&mut entry.weak, &weak);
            add_unique(&mut entry.absorb, &absorbed);
            add_unique(&mut entry.learned, &absorbed);
            add_unique(&mut entry.immune, &immune);
            // The file's absorb was learned in battle; it overrides the prior's weakness.
            entry.weak.retain(|element| !entry.absorb.contains(element));
            entry
                .immune
                .retain(|element| !entry.absorb.contains(element));
        }
        Ok(())
    }
}

impl ElementKnowledge for Elements {
    fn lookup(&self, enemy: &Value) -> Option<EnemyResistances> {
        Elements::lookup(self, enemy)
    }
}

#[async_trait]
impl ElementLearner for Elements {
    async fn learn_absorb(
        &self,
        enemy: &Value,
        element: &str,
    ) -> Result<Option<String>, ElementsError> {
        Elements::learn_absorb(self, enemy, element).await
    }
}

fn is_js_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{FEFF}'
}

/// Guide names carry a ☆ for bosses and may differ in case from the bestiary.
fn normalize_name(name: &str) -> String {
    let mut collapsed = String::with_capacity(name.len());
    let mut in_space = false;
    for ch in name.chars() {
        if matches!(ch, '☆' | '★' | '*') {
            continue;
        }
        if is_js_whitespace(ch) {
            if !in_space {
                collapsed.push(' ');
                in_space = true;
            }
        } else {
            in_space = false;
            collapsed.push(ch);
        }
    }
    collapsed.trim().to_lowercase()
}

fn add_unique(target: &mut Vec<Element>, items: &[Element]) {
    for &item in items {
        if !target.contains(&item) {
            target.push(item);
        }
    }
}

fn elements_of(names: &[String]) -> Vec<Element> {
    let mut out = Vec::new();
    for name in names {
        if let Some(element) = to_element(name)
            && !out.contains(&element)
        {
            out.push(element);
        }
    }
    out
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    let Some(value) = value else {
        return Vec::new();
    };
    list(value)
        .iter()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn book_num(value: Option<&Value>) -> Option<i64> {
    let number = num(value?)?;
    if number.fract() == 0.0 && number >= i64::MIN as f64 && number < 9_223_372_036_854_775_808.0 {
        Some(number as i64)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use ffpr_data::shared::Env;
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use super::{ElementLearner, ElementPriorEntry, Elements, ElementsError};
    use crate::battle::record::paths::elements_path;
    use crate::battle::record::tests::TempDir;
    use crate::battle::rules::{Element, ElementKnowledge, EnemyResistances};

    fn prior_fixture() -> Vec<ElementPriorEntry> {
        vec![
            ElementPriorEntry {
                book: Some(9001),
                name: Some("测试小怪☆".to_owned()),
                weak: vec!["冰".to_owned(), "Lightning".to_owned()],
                absorb: vec!["fire".to_owned()],
                immune: vec!["圣".to_owned()],
            },
            ElementPriorEntry {
                book: None,
                name: Some("测试史莱姆".to_owned()),
                weak: vec!["water".to_owned()],
                absorb: Vec::new(),
                immune: Vec::new(),
            },
        ]
    }

    #[test]
    fn injected_prior_knowledge_is_looked_up_by_bestiary_number_or_by_name() {
        let elements = Elements::from_prior(&prior_fixture(), None);
        let knowledge: &dyn ElementKnowledge = &elements;
        assert_eq!(
            knowledge.lookup(&json!({ "book": 9001 })),
            Some(EnemyResistances {
                weak: vec![Element::Ice, Element::Lightning],
                absorb: vec![Element::Fire],
                immune: vec![Element::Holy],
            })
        );
        assert_eq!(
            elements.lookup(&json!({ "name": "测试小怪" })),
            Some(EnemyResistances {
                weak: vec![Element::Ice, Element::Lightning],
                absorb: vec![Element::Fire],
                immune: vec![Element::Holy],
            })
        );
        assert_eq!(
            elements
                .lookup(&json!({ "name": "测试史莱姆" }))
                .map(|info| info.weak),
            Some(vec![Element::Water])
        );
        assert_eq!(elements.lookup(&json!({ "book": 9002 })), None);
        assert_eq!(elements.lookup(&Value::Null), None);
    }

    #[tokio::test]
    async fn learned_absorb_is_saved_and_read_back_and_overrides_prior_weakness()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = TempDir::new("elements-save")?;
        let env = Env::from_pairs([("FFPR_DEPS", directory.path().to_string_lossy())]);
        let path = elements_path("ff5", &env);
        assert_eq!(path, directory.path().join("run/elements-ff5.json"));

        let prior = vec![ElementPriorEntry {
            book: Some(9001),
            name: Some("测试小怪".to_owned()),
            weak: vec!["冰".to_owned(), "水".to_owned()],
            absorb: vec!["火".to_owned()],
            immune: Vec::new(),
        }];
        let cancel = CancellationToken::new();
        let elements = Elements::load(Some(&path), &prior, &cancel).await?;
        let learner: &dyn ElementLearner = &elements;
        let enemy = json!({ "book": 9001, "name": "测试小怪" });

        let first = learner.learn_absorb(&enemy, "冰").await?;
        assert_eq!(first.as_deref(), Some("测试小怪 吸收冰,以后不对它用冰"));
        assert_eq!(learner.learn_absorb(&enemy, "冰").await?, None);
        assert_eq!(
            elements.lookup(&json!({ "book": 9001 })).map(|i| i.weak),
            Some(vec![Element::Water])
        );
        assert_eq!(
            elements.lookup(&json!({ "book": 9001 })).map(|i| i.absorb),
            Some(vec![Element::Fire, Element::Ice])
        );

        // The prior's fire is not persisted; only what this battle learned is,
        // and the file matches `JSON.stringify(data, null, 1)` without a trailing newline.
        let raw = fs::read_to_string(&path)?;
        assert_eq!(
            raw,
            "{\n \"9001\": {\n  \"name\": \"测试小怪\",\n  \"book\": 9001,\n  \"absorb\": [\n   \"冰\"\n  ]\n }\n}"
        );
        let saved: Value = serde_json::from_str(&raw)?;
        assert_eq!(saved["9001"]["absorb"], json!(["冰"]));

        let reloaded = Elements::load(Some(&path), &prior, &cancel).await?;
        assert_eq!(
            reloaded.lookup(&json!({ "book": 9001 })).map(|i| i.absorb),
            Some(vec![Element::Fire, Element::Ice])
        );
        assert_eq!(
            reloaded.lookup(&json!({ "book": 9001 })).map(|i| i.weak),
            Some(vec![Element::Water])
        );
        Ok(())
    }

    #[test]
    fn later_prior_weakness_cannot_contradict_earlier_absorbed_element() {
        let elements = Elements::from_prior(
            &[ElementPriorEntry {
                book: Some(9001),
                name: Some("测试小怪".to_owned()),
                weak: Vec::new(),
                absorb: vec!["火".to_owned()],
                immune: Vec::new(),
            }],
            None,
        );
        elements.add_prior(&ElementPriorEntry {
            book: Some(9001),
            name: Some("测试小怪".to_owned()),
            weak: vec!["火".to_owned(), "冰".to_owned()],
            absorb: Vec::new(),
            immune: Vec::new(),
        });
        assert_eq!(
            elements.lookup(&json!({ "book": 9001 })),
            Some(EnemyResistances {
                weak: vec![Element::Ice],
                absorb: vec![Element::Fire],
                immune: Vec::new(),
            })
        );
    }

    #[tokio::test]
    async fn saved_file_without_book_falls_back_to_numeric_key_and_merges_weaknesses()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = TempDir::new("elements-numeric")?;
        let path = directory.path().join("elements-ff5.json");
        fs::write(
            &path,
            serde_json::to_string(&json!({
                "9002": { "name": "测试幽灵", "weak": ["Ice"], "immune": ["Holy"] },
                "测试水母": { "name": "测试水母", "absorb": ["Water"] }
            }))?,
        )?;
        let cancel = CancellationToken::new();
        let elements = Elements::load(Some(&path), &[], &cancel).await?;
        assert_eq!(
            elements.lookup(&json!({ "book": 9002 })).map(|i| i.weak),
            Some(vec![Element::Ice])
        );
        assert_eq!(
            elements.lookup(&json!({ "book": 9002 })).map(|i| i.immune),
            Some(vec![Element::Holy])
        );
        assert_eq!(
            elements
                .lookup(&json!({ "name": "测试水母" }))
                .map(|i| i.absorb),
            Some(vec![Element::Water])
        );
        Ok(())
    }

    #[tokio::test]
    async fn unknown_element_or_unidentifiable_enemy_teaches_nothing()
    -> Result<(), Box<dyn std::error::Error>> {
        let elements = Elements::from_prior(
            &[ElementPriorEntry {
                book: Some(9001),
                name: Some("测试小怪".to_owned()),
                weak: vec!["冰".to_owned()],
                absorb: Vec::new(),
                immune: vec!["冰".to_owned()],
            }],
            None,
        );
        assert_eq!(
            elements
                .learn_absorb(&json!({ "book": 9001, "name": "测试小怪" }), "木")
                .await?,
            None
        );
        assert_eq!(elements.learn_absorb(&Value::Null, "冰").await?, None);
        assert_eq!(
            elements.lookup(&json!({ "book": 9001 })).map(|i| i.weak),
            Some(vec![Element::Ice])
        );
        Ok(())
    }

    #[tokio::test]
    async fn malformed_element_file_reports_what_could_not_be_read()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = TempDir::new("elements-malformed")?;
        let path = directory.path().join("elements-ff5.json");
        let cancel = CancellationToken::new();

        fs::write(&path, "{not json")?;
        let parse_err = Elements::load(Some(&path), &[], &cancel)
            .await
            .expect_err("invalid json should fail");
        assert!(matches!(parse_err, ElementsError::Parse { .. }));
        assert!(parse_err.to_string().contains("读不懂属性知识"));

        fs::write(&path, "[]")?;
        let shape_err = Elements::load(Some(&path), &[], &cancel)
            .await
            .expect_err("array root should fail");
        assert!(matches!(shape_err, ElementsError::NotObject { .. }));
        assert!(shape_err.to_string().contains("不是 JSON 对象"));
        Ok(())
    }

    #[tokio::test]
    async fn save_orders_numeric_keys_before_names_and_clears_immune_on_learn()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = TempDir::new("elements-order")?;
        let path = directory.path().join("elements-ff5.json");
        let elements = Elements::from_prior(
            &[ElementPriorEntry {
                book: Some(9001),
                name: Some("测试小怪".to_owned()),
                weak: vec!["冰".to_owned()],
                absorb: Vec::new(),
                immune: vec!["冰".to_owned(), "圣".to_owned()],
            }],
            Some(&path),
        );
        elements
            .learn_absorb(&json!({ "name": "测试水母" }), "水")
            .await?;
        elements
            .learn_absorb(&json!({ "book": 9002, "name": "测试幽灵" }), "雷")
            .await?;
        let note = elements
            .learn_absorb(&json!({ "book": 9001 }), "冰")
            .await?;
        assert_eq!(note.as_deref(), Some("测试小怪 吸收冰,以后不对它用冰"));
        assert_eq!(
            elements.lookup(&json!({ "book": 9001 })),
            Some(EnemyResistances {
                weak: Vec::new(),
                absorb: vec![Element::Ice],
                immune: vec![Element::Holy],
            })
        );
        let raw = fs::read_to_string(&path)?;
        let pos_9001 = raw.find("\"9001\"").expect("9001 key present");
        let pos_9002 = raw.find("\"9002\"").expect("9002 key present");
        let pos_name = raw.find("\"测试水母\"").expect("name key present");
        assert!(pos_9001 < pos_9002 && pos_9002 < pos_name, "got:\n{raw}");

        let learner: &dyn ElementLearner = &elements;
        let knowledge: &dyn ElementKnowledge = learner;
        assert!(knowledge.lookup(&json!({ "book": 9002 })).is_some());
        Ok(())
    }

    #[tokio::test]
    async fn cancelled_load_returns_cancelled_error() -> Result<(), Box<dyn std::error::Error>> {
        let directory = TempDir::new("elements-cancel")?;
        let path = directory.path().join("elements-ff5.json");
        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = Elements::load(Some(&path), &[], &cancel)
            .await
            .expect_err("cancelled load should fail");
        assert!(matches!(err, ElementsError::Cancelled));
        Ok(())
    }
}
