//! Strategy language 2.0 (battle strategy plan §6): the snapshot expressions read and the
//! shaped JSON the parser returns. Pure data only; no I/O and no battle execution.
//!
//! Field orders match the actual object literals constructed in TypeScript (`snapshot.ts`,
//! `strategy.ts`, `legacy.ts`, `execute.ts`) so direct JSON serialization preserves key order.
//!
//! Corresponds to `src/skills/battle/rules/types.ts` (`docs/migration-plan.md` §6 M5).

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser::SerializeMap};

use super::catalog::BattleCatalog;

/// Which side of the battle a unit or set belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Ally,
    Enemy,
}

impl Side {
    /// Returns the wire/expression keyword `"ally"` or `"enemy"`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ally => "ally",
            Self::Enemy => "enemy",
        }
    }
}

/// String-keyed map preserving JavaScript object key ordering (array-index keys ascending, then
/// all other keys in insertion order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderedMap<V>(Vec<(String, V)>);

impl<V> Default for OrderedMap<V> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<V> OrderedMap<V> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, key: impl Into<String>, value: V) -> Option<V> {
        let key = key.into();
        if let Some((_, existing)) = self.0.iter_mut().find(|(k, _)| *k == key) {
            return Some(std::mem::replace(existing, value));
        }
        self.0.push((key, value));
        None
    }

    pub fn get(&self, key: &str) -> Option<&V> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        self.0.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.0.iter().any(|(k, _)| k == key)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Entries ordered per ECMAScript `OwnPropertyKeys`: canonical array-index strings ascending,
    /// followed by all remaining keys in insertion order.
    pub fn entries(&self) -> Vec<(&str, &V)> {
        let mut indexed = Vec::new();
        let mut named = Vec::new();
        for (key, value) in &self.0 {
            if let Some(index) = js_array_index(key) {
                indexed.push((index, key.as_str(), value));
            } else {
                named.push((key.as_str(), value));
            }
        }
        indexed.sort_by_key(|(index, _, _)| *index);
        indexed
            .into_iter()
            .map(|(_, key, value)| (key, value))
            .chain(named)
            .collect()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &V)> {
        self.entries().into_iter()
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries().into_iter().map(|(k, _)| k)
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.entries().into_iter().map(|(_, v)| v)
    }
}

impl<K: Into<String>, V> FromIterator<(K, V)> for OrderedMap<V> {
    fn from_iter<T: IntoIterator<Item = (K, V)>>(iter: T) -> Self {
        let mut map = Self::new();
        for (k, v) in iter {
            map.insert(k, v);
        }
        map
    }
}

fn js_array_index(text: &str) -> Option<u32> {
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

impl<V: Serialize> Serialize for OrderedMap<V> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let entries = self.entries();
        let mut map = serializer.serialize_map(Some(entries.len()))?;
        for (key, value) in entries {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

impl<'de, V: Deserialize<'de>> Deserialize<'de> for OrderedMap<V> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct OrderedMapVisitor<V>(std::marker::PhantomData<V>);

        impl<'de, V: Deserialize<'de>> de::Visitor<'de> for OrderedMapVisitor<V> {
            type Value = OrderedMap<V>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: de::MapAccess<'de>,
            {
                let mut out = OrderedMap::new();
                while let Some((key, value)) = map.next_entry::<String, V>()? {
                    out.insert(key, value);
                }
                Ok(out)
            }
        }

        deserializer.deserialize_map(OrderedMapVisitor(std::marker::PhantomData))
    }
}

/// Character -> free-text role mapping (`Strategy.roles`), preserving insertion order.
pub type StrategyRoles = OrderedMap<String>;

/// Serializes an `Option<f64>` matching JS `JSON.stringify`: whole numbers in safe-integer range
/// emit without `.0` and `-0.0` emits as `0`.
fn serialize_optional_js_f64<S>(value: &Option<f64>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match *value {
        None => serializer.serialize_none(),
        Some(number) => {
            if number == 0.0 {
                serializer.serialize_i64(0)
            } else if number.is_finite()
                && number.fract() == 0.0
                && number.abs() <= 9_007_199_254_740_991.0
            {
                serializer.serialize_i64(number as i64)
            } else {
                serializer.serialize_f64(number)
            }
        }
    }
}

/// One learned spell, as the sample party reports it (name, MP cost, command type).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotAbility {
    pub name: String,
    /// The ability id the battle menu reports for this slot, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mp: Option<i64>,
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub r#type: Option<i64>,
}

/// One battle unit; `hp <= 0` means fallen. Names and statuses are the game's Chinese words.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotUnit {
    pub name: String,
    /// The battle form's number (`enemy(282)`), when the bridge knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    pub hp: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_hp: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mp: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_mp: Option<i64>,
    /// Ailments and buffs the unit has, in Chinese; `has()` reads both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Vec<String>>,
    /// Positive buffs kept apart from ailments by the bridge; `has()` reads both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffs: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weak: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absorbs: Option<Vec<String>>,
    /// Elements and statuses the unit is immune to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub immune: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boss: Option<bool>,
    /// Current job and learned spells, from the sample party (task 104); absent on old bridges.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abilities: Option<Vec<SnapshotAbility>>,
}

/// What a unit did, oldest first. `used()` reads the unit's latest action (all events sharing its
/// timestamp, so a spell and its counter count as one action); with a seconds window it reads any
/// matching event in that window instead.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleEvent {
    /// Battle seconds; events without a time still count as the latest action.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_optional_js_f64"
    )]
    pub at: Option<f64>,
    pub actor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub ability: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub magic: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub countered: Option<bool>,
}

/// One reading of the battle. Built from the battle menu and bridge events by `snapshot.rs`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleSnapshot {
    pub allies: Vec<SnapshotUnit>,
    pub enemies: Vec<SnapshotUnit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<BTreeMap<String, i64>>,
    /// The ally whose turn it is; `self` resolves to this unit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// How many times the actor has acted, from 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<i64>,
    /// Seconds since the battle started.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_optional_js_f64"
    )]
    pub seconds: Option<f64>,
    /// Whether this is a boss battle; `battle.boss` falls back to an enemy's boss flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boss: Option<bool>,
    /// The game's `MonsterParty.NotEscape`: the party cannot run from this encounter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_escape: Option<bool>,
    /// Bridge 0.14.3's `sample.timer.active`; false/absent on older bridges (task 104).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timer_active: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<Vec<BattleEvent>>,
    /// Item and spell ids, when the caller loaded game data (task 66).
    #[serde(skip)]
    pub catalog: Option<BattleCatalog>,
}

/// One strategy 2.0 rule.
///
/// Field order matches `parseRule` (`strategy.ts`) and `fromLegacy` (`legacy.ts`): `who`, `do`,
/// then optional `if`, `to`, `once`, `note`, `itemId`, `magicId`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StrategyRule {
    pub who: String,
    #[serde(rename = "do")]
    pub do_action: String,
    #[serde(rename = "if", default, skip_serializing_if = "Option::is_none")]
    pub if_cond: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub once: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Item content id behind a `道具:` action, so execution never matches its display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<i64>,
    /// Magic ability id behind a spell action, so execution never matches its display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub magic_id: Option<i64>,
}

/// A reaction is a rule plus `on`; `on` is checked before the phase's `if`.
///
/// Field order matches `parseReaction` (`{ ...rule, on }` in `strategy.ts`): `on` comes last.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StrategyReaction {
    #[serde(flatten)]
    pub rule: StrategyRule,
    pub on: String,
}

/// One strategy phase.
///
/// Field order matches `parsePhase` (`strategy.ts`): `name`, `rules`, then optional `when`, `note`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StrategyPhase {
    pub name: String,
    pub rules: Vec<StrategyRule>,
    /// Absent means always.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// A parsed strategy 2.0 table.
///
/// Field order matches `parseStrategy` (`strategy.ts`) and `fromLegacy` (`legacy.ts`): `version`,
/// optional `summary`, `roles`, `reactions`, `phases`, `rules`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Strategy {
    pub version: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Character -> free-text role. Rules may use a role's text as `who`.
    #[serde(default)]
    pub roles: StrategyRoles,
    #[serde(default)]
    pub reactions: Vec<StrategyReaction>,
    /// `phases` and `rules` are exclusive; whichever is unused stays empty.
    #[serde(default)]
    pub phases: Vec<StrategyPhase>,
    #[serde(default)]
    pub rules: Vec<StrategyRule>,
}

impl Default for Strategy {
    fn default() -> Self {
        Self {
            version: 2,
            summary: None,
            roles: StrategyRoles::new(),
            reactions: Vec::new(),
            phases: Vec::new(),
            rules: Vec::new(),
        }
    }
}

/// A malformed strategy or an expression that cannot be evaluated. The message is Chinese.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct StrategyError {
    pub message: String,
    /// Optional 1-based character position when raised from an expression parse error.
    pub position: Option<usize>,
}

impl StrategyError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            position: None,
        }
    }

    pub fn with_position(message: impl Into<String>, position: usize) -> Self {
        Self {
            message: message.into(),
            position: Some(position),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BattleEvent, BattleSnapshot, SnapshotAbility, SnapshotUnit, Strategy, StrategyPhase,
        StrategyReaction, StrategyRoles, StrategyRule,
    };

    #[test]
    fn strategy_json_matches_ts_key_order_and_omits_optional_fields()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut roles = StrategyRoles::new();
        roles.insert("角色乙", "输出".to_owned());
        roles.insert("角色甲", "治疗".to_owned());
        let strategy = Strategy {
            version: 2,
            summary: Some("测试策略".to_owned()),
            roles,
            reactions: vec![StrategyReaction {
                rule: StrategyRule {
                    who: "all".to_owned(),
                    do_action: "道具:不死鸟之尾".to_owned(),
                    if_cond: Some("item(4) > 0".to_owned()),
                    to: Some("ally.first(not alive)".to_owned()),
                    once: None,
                    note: None,
                    item_id: Some(4),
                    magic_id: None,
                },
                on: "ally.any(not alive)".to_owned(),
            }],
            phases: vec![StrategyPhase {
                name: "阶段一".to_owned(),
                rules: vec![StrategyRule {
                    who: "治疗".to_owned(),
                    do_action: "白魔法:治疗".to_owned(),
                    if_cond: Some("ally.any(hp_pct < 50)".to_owned()),
                    to: Some("ally.lowest(hp_pct)".to_owned()),
                    once: Some(false),
                    note: Some("回血".to_owned()),
                    item_id: None,
                    magic_id: Some(108),
                }],
                when: Some("enemy.boss.alive".to_owned()),
                note: Some("首领还在".to_owned()),
            }],
            rules: vec![],
        };
        let serialized = serde_json::to_string(&strategy)?;
        assert_eq!(
            serialized,
            r#"{"version":2,"summary":"测试策略","roles":{"角色乙":"输出","角色甲":"治疗"},"reactions":[{"who":"all","do":"道具:不死鸟之尾","if":"item(4) > 0","to":"ally.first(not alive)","itemId":4,"on":"ally.any(not alive)"}],"phases":[{"name":"阶段一","rules":[{"who":"治疗","do":"白魔法:治疗","if":"ally.any(hp_pct < 50)","to":"ally.lowest(hp_pct)","once":false,"note":"回血","magicId":108}],"when":"enemy.boss.alive","note":"首领还在"}],"rules":[]}"#
        );
        let round_tripped: Strategy = serde_json::from_str(&serialized)?;
        assert_eq!(round_tripped, strategy);
        Ok(())
    }

    #[test]
    fn snapshot_and_event_numbers_serialize_without_trailing_dot_zero()
    -> Result<(), Box<dyn std::error::Error>> {
        let snap = BattleSnapshot {
            allies: vec![SnapshotUnit {
                name: "角色甲".to_owned(),
                hp: 40,
                abilities: Some(vec![SnapshotAbility {
                    name: "治疗".to_owned(),
                    id: None,
                    mp: Some(4),
                    r#type: Some(1),
                }]),
                ..SnapshotUnit::default()
            }],
            enemies: vec![],
            seconds: Some(100.0),
            events: Some(vec![BattleEvent {
                at: Some(90.0),
                actor: "角色甲".to_owned(),
                target: None,
                ability: "治疗".to_owned(),
                magic: Some(true),
                countered: None,
            }]),
            ..BattleSnapshot::default()
        };
        let serialized = serde_json::to_string(&snap)?;
        assert_eq!(
            serialized,
            r#"{"allies":[{"name":"角色甲","hp":40,"abilities":[{"name":"治疗","mp":4,"type":1}]}],"enemies":[],"seconds":100,"events":[{"at":90,"actor":"角色甲","ability":"治疗","magic":true}]}"#
        );
        Ok(())
    }
}
