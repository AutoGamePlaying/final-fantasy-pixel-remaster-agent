//! Battle record shapes: one JSON line per battle under the run directory, the live battle view,
//! and summaries. These types mirror the TypeScript JSON format, including omitted optional fields
//! and explicit `null` values.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser::SerializeMap};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleUnit {
    pub name: String,
    pub id: Option<i64>,
    /// Bestiary number. The outer option distinguishes an absent field from an explicit `null`.
    #[serde(
        default,
        deserialize_with = "deserialize_optional_nullable_i64",
        skip_serializing_if = "Option::is_none"
    )]
    pub book: Option<Option<i64>>,
    pub max_hp: i64,
    pub hp: i64,
    pub mp: Option<i64>,
    pub status: Vec<String>,
    pub boss: bool,
}

fn deserialize_optional_nullable_i64<'de, D>(
    deserializer: D,
) -> Result<Option<Option<i64>>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    if value.is_null() {
        return Ok(Some(None));
    }
    i64::deserialize(value)
        .map(|number| Some(Some(number)))
        .map_err(de::Error::custom)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BattleResult {
    Ok,
    Hard,
    Wipe,
    Timeout,
}

impl BattleResult {
    pub fn text(self) -> &'static str {
        match self {
            Self::Ok => "赢",
            Self::Hard => "吃力",
            Self::Wipe => "全灭",
            Self::Timeout => "超时",
        }
    }
}

pub const RESULT_TEXT: [(&str, &str); 4] = [
    ("ok", "赢"),
    ("hard", "吃力"),
    ("wipe", "全灭"),
    ("timeout", "超时"),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum BattleTable {
    #[serde(rename_all = "camelCase")]
    Map {
        map_id: Option<i64>,
        table: Option<i64>,
    },
    #[serde(rename_all = "camelCase")]
    Default { map_id: Option<i64> },
    #[serde(rename_all = "camelCase")]
    Boss { map_id: Option<i64> },
    #[serde(rename_all = "camelCase")]
    Manual { map_id: Option<i64> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BattleSkipped {
    pub rule: i64,
    pub condition: String,
    pub why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleTurnInput {
    pub actor: String,
    pub rule: i64,
    pub condition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub skipped: Vec<BattleSkipped>,
    pub command: String,
    pub ability: String,
    pub target_name: String,
    pub done: String,
    pub item: Option<String>,
    pub before_enemies: Vec<BattleUnit>,
    pub after_enemies: Vec<BattleUnit>,
    pub before_players: Vec<BattleUnit>,
    pub after_players: Vec<BattleUnit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UnitSide {
    Party,
    Enemy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NumberChange {
    pub from: i64,
    pub to: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusChange {
    pub from: Vec<String>,
    pub to: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitChange {
    pub side: UnitSide,
    pub name: String,
    pub id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hp: Option<NumberChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mp: Option<NumberChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<StatusChange>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BattleTurnRecord {
    #[serde(serialize_with = "serialize_js_number")]
    pub at: f64,
    pub actor: String,
    pub rule: i64,
    pub condition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub action: String,
    pub target: String,
    pub item: Option<String>,
    pub done: String,
    pub skipped: Vec<BattleSkipped>,
    pub changes: Vec<UnitChange>,
}

fn serialize_js_number<S>(value: &f64, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    if *value == 0.0 {
        return serializer.serialize_i64(0);
    }
    if value.is_finite()
        && value.fract() == 0.0
        && *value >= i64::MIN as f64
        && *value <= i64::MAX as f64
    {
        return serializer.serialize_i64(*value as i64);
    }
    serializer.serialize_f64(*value)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BattleRuleHit {
    pub actor: String,
    pub rule: i64,
    pub count: i64,
}

/// String-keyed item counts with JavaScript object's integer-key ordering and insertion order for
/// all other names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemCounts(Vec<(String, i64)>);

impl ItemCounts {
    pub fn increment(&mut self, name: &str) {
        if let Some((_, count)) = self.0.iter_mut().find(|(item, _)| item == name) {
            *count += 1;
        } else {
            self.0.push((name.to_owned(), 1));
        }
    }

    pub fn get(&self, name: &str) -> Option<i64> {
        self.0
            .iter()
            .find(|(item, _)| item == name)
            .map(|(_, count)| *count)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn entries(&self) -> Vec<(&str, i64)> {
        let mut indexed = Vec::new();
        let mut named = Vec::new();
        for (name, count) in &self.0 {
            if let Some(index) = array_index(name) {
                indexed.push((index, name.as_str(), *count));
            } else {
                named.push((name.as_str(), *count));
            }
        }
        indexed.sort_by_key(|(index, _, _)| *index);
        indexed
            .into_iter()
            .map(|(_, name, count)| (name, count))
            .chain(named)
            .collect()
    }
}

fn array_index(text: &str) -> Option<u32> {
    if text.is_empty() || (text.len() > 1 && text.starts_with('0')) {
        return None;
    }
    let index = text.parse::<u32>().ok()?;
    if index == u32::MAX || index.to_string() != text {
        None
    } else {
        Some(index)
    }
}

impl Serialize for ItemCounts {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let entries = self.entries();
        let mut map = serializer.serialize_map(Some(entries.len()))?;
        for (name, count) in entries {
            map.serialize_entry(name, &count)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for ItemCounts {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct ItemCountsVisitor;

        impl<'de> de::Visitor<'de> for ItemCountsVisitor {
            type Value = ItemCounts;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an object of item counts")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: de::MapAccess<'de>,
            {
                let mut counts = ItemCounts::default();
                while let Some((name, count)) = map.next_entry::<String, i64>()? {
                    if let Some((_, old_count)) =
                        counts.0.iter_mut().find(|(old_name, _)| *old_name == name)
                    {
                        *old_count = count;
                    } else {
                        counts.0.push((name, count));
                    }
                }
                Ok(counts)
            }
        }

        deserializer.deserialize_map(ItemCountsVisitor)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleSummary {
    pub rules: Vec<BattleRuleHit>,
    pub items: ItemCounts,
    pub damage_taken: i64,
    pub damage_dealt: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gaps: Option<Vec<BattleGap>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BattleRecordEventKind {
    #[serde(rename = "battle.act")]
    Act,
    #[serde(rename = "battle.hit")]
    Hit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BattleRecordEvent {
    #[serde(serialize_with = "serialize_js_number")]
    pub at: f64,
    pub kind: BattleRecordEventKind,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub counter: bool,
    pub value: Option<i64>,
    pub heal: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub magic: Option<bool>,
    /// Hit type / conditions. Serialized last: `events.ts` spreads it after `magic`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BattleGap {
    pub item: String,
    pub held: i64,
    pub basis: String,
    pub skips: i64,
    /// Not declared on the TS `BattleGap`, but `fight.ts` passes `StrategyGap` objects through
    /// unchanged, so a broken-rule gap carries its `error` into the record JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BattleRewrite {
    pub reason: String,
    pub ok: bool,
    pub summary: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BattleKind {
    Regular,
    Boss,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleRecord {
    pub id: i64,
    pub game: String,
    pub started_at: String,
    pub ended_at: String,
    pub map_id: Option<i64>,
    pub map_name: String,
    pub kind: BattleKind,
    pub enemies: Vec<BattleUnit>,
    pub table: BattleTable,
    #[serde(default)]
    pub rewrites: Vec<BattleRewrite>,
    pub result: BattleResult,
    pub detail: String,
    pub seconds: i64,
    pub turns: Vec<BattleTurnRecord>,
    pub summary: BattleSummary,
    #[serde(default)]
    pub events: Vec<BattleRecordEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleStart {
    pub map_id: Option<i64>,
    pub map_name: String,
    pub boss: bool,
    pub enemies: Vec<BattleUnit>,
    pub party: Vec<BattleUnit>,
    pub table: BattleTable,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleUnitView {
    pub name: String,
    pub id_text: String,
    pub hp: i64,
    pub max_hp: i64,
    pub hp_text: String,
    pub mp_text: String,
    pub status_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleTurnView {
    pub at_text: String,
    pub line: String,
    pub basis: String,
    pub skipped_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleEventView {
    pub at_text: String,
    pub line: String,
    pub counter: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BattleLiveView {
    pub id: i64,
    pub title: String,
    pub enemies: Vec<BattleUnitView>,
    pub party: Vec<BattleUnitView>,
    pub turns: Vec<BattleTurnView>,
    pub events: Vec<BattleEventView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleSummaryView {
    pub id: i64,
    pub at_text: String,
    pub line: String,
    pub result: BattleResult,
    pub result_text: String,
    pub seconds: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleRecordView {
    pub id: i64,
    pub title: String,
    pub result: BattleResult,
    pub result_text: String,
    pub table_text: String,
    pub summary_text: String,
    pub turns: Vec<BattleTurnView>,
    pub events: Vec<BattleEventView>,
    pub hits: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleSkip {
    pub why: String,
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleStat {
    pub hits: i64,
    pub skips: Vec<RuleSkip>,
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io;
    use std::path::PathBuf;

    use super::{BattleRecord, BattleUnit};

    #[test]
    fn optional_book_distinguishes_an_absent_field_from_null()
    -> Result<(), Box<dyn std::error::Error>> {
        let missing =
            r#"{"name":"测试小怪","id":1,"maxHp":10,"hp":0,"mp":null,"status":[],"boss":false}"#;
        let null = r#"{"name":"测试小怪","id":1,"book":null,"maxHp":10,"hp":0,"mp":null,"status":[],"boss":false}"#;
        let missing_unit: BattleUnit = serde_json::from_str(missing)?;
        let null_unit: BattleUnit = serde_json::from_str(null)?;
        assert_eq!(missing_unit.book, None);
        assert_eq!(null_unit.book, Some(None));
        assert_eq!(serde_json::to_string(&missing_unit)?, missing);
        assert_eq!(serde_json::to_string(&null_unit)?, null);
        Ok(())
    }

    #[test]
    fn existing_development_battle_records_round_trip_without_changes()
    -> Result<(), Box<dyn std::error::Error>> {
        let run = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.deps/run");
        let entries = match fs::read_dir(run) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                eprintln!("no development run directory; skipping real battle record round trip");
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        };
        let mut checked = 0;
        for entry in entries {
            let path = entry?.path();
            let is_battle_log = path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("battles-") && name.ends_with(".jsonl"));
            if !is_battle_log {
                continue;
            }
            for (index, line) in fs::read_to_string(&path)?.lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                let record: BattleRecord = serde_json::from_str(line)?;
                assert_eq!(
                    serde_json::to_string(&record)?,
                    line,
                    "round trip changed {}:{}",
                    path.display(),
                    index + 1
                );
                checked += 1;
            }
        }
        if checked == 0 {
            eprintln!("no development battle records; skipping real battle record round trip");
        }
        Ok(())
    }
}
