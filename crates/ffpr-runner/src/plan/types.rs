//! Chapter plan v2: the model writes one rule file for a whole chapter and the runner executes it
//! without another model call. Station targets are game-data references, never free-form cells or
//! display names; data queries resolve the cell, trigger conditions and connectivity later.
//!
//! Corresponds to `src/runner/plan/types.ts` (`docs/migration-plan.md` §2 principles 3–4, §4
//! chapter plan, and M6/M7; `docs/rust-plan.md` §2).

use std::fmt;
use std::marker::PhantomData;

use ffpr_data::shared::format_js_number;
use ffpr_skills::battle::rules::Strategy;
use serde::de::{self, Unexpected};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use serde_json::value::RawValue;

/// Two-element `[x, y]` grid coordinate used in chapter plans.
pub type PlanCell = [i64; 2];

/// Serializes an `f64` using ECMAScript `JSON.stringify` formatting (integers without `.0`,
/// `-0.0` as `0`, non-finite as `null`).
pub(crate) fn serialize_js_f64<S: Serializer>(
    value: &f64,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let number = *value;
    if !number.is_finite() {
        return serializer.serialize_none();
    }
    let formatted = format_js_number(number);
    match RawValue::from_string(formatted) {
        Ok(raw) => raw.serialize(serializer),
        Err(_) => serializer.serialize_f64(number),
    }
}

/// Serializes an `Option<f64>` using ECMAScript `JSON.stringify` formatting.
pub(crate) fn serialize_optional_js_f64<S: Serializer>(
    value: &Option<f64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match value {
        Some(number) => serialize_js_f64(number, serializer),
        None => serializer.serialize_none(),
    }
}

trait StaticTag {
    const NAME: &'static str;
}

struct KindTag<T: StaticTag>(PhantomData<T>);

impl<T: StaticTag> Default for KindTag<T> {
    fn default() -> Self {
        Self(PhantomData)
    }
}

impl<T: StaticTag> Serialize for KindTag<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(T::NAME)
    }
}

impl<'de, T: StaticTag> Deserialize<'de> for KindTag<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        if value == T::NAME {
            Ok(Self(PhantomData))
        } else {
            Err(de::Error::invalid_value(Unexpected::Str(&value), &T::NAME))
        }
    }
}

struct MapTag;
impl StaticTag for MapTag {
    const NAME: &'static str = "map";
}

struct EventTag;
impl StaticTag for EventTag {
    const NAME: &'static str = "event";
}

struct NpcTag;
impl StaticTag for NpcTag {
    const NAME: &'static str = "npc";
}

struct ChestTag;
impl StaticTag for ChestTag {
    const NAME: &'static str = "chest";
}

struct HiddenItemTag;
impl StaticTag for HiddenItemTag {
    const NAME: &'static str = "hiddenItem";
}

struct ShopTag;
impl StaticTag for ShopTag {
    const NAME: &'static str = "shop";
}

struct BossTag;
impl StaticTag for BossTag {
    const NAME: &'static str = "boss";
}

struct ExitTag;
impl StaticTag for ExitTag {
    const NAME: &'static str = "exit";
}

struct SavePointTag;
impl StaticTag for SavePointTag {
    const NAME: &'static str = "savePoint";
}

struct RestorePointTag;
impl StaticTag for RestorePointTag {
    const NAME: &'static str = "restorePoint";
}

/// Discriminant for [`StationTarget`] (`StationTarget["kind"]` in TypeScript).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReferenceKind {
    Map,
    Event,
    Npc,
    Chest,
    HiddenItem,
    Shop,
    Boss,
    Exit,
    SavePoint,
    RestorePoint,
}

impl ReferenceKind {
    /// Wire string for this reference kind.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Map => "map",
            Self::Event => "event",
            Self::Npc => "npc",
            Self::Chest => "chest",
            Self::HiddenItem => "hiddenItem",
            Self::Shop => "shop",
            Self::Boss => "boss",
            Self::Exit => "exit",
            Self::SavePoint => "savePoint",
            Self::RestorePoint => "restorePoint",
        }
    }

    /// Parses a wire string into a [`ReferenceKind`].
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "map" => Some(Self::Map),
            "event" => Some(Self::Event),
            "npc" => Some(Self::Npc),
            "chest" => Some(Self::Chest),
            "hiddenItem" => Some(Self::HiddenItem),
            "shop" => Some(Self::Shop),
            "boss" => Some(Self::Boss),
            "exit" => Some(Self::Exit),
            "savePoint" => Some(Self::SavePoint),
            "restorePoint" => Some(Self::RestorePoint),
            _ => None,
        }
    }
}

impl fmt::Display for ReferenceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `static/maps.json` and `files/maps/<mapId>.json` both contain exactly one row for this id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapReference {
    pub map_id: i64,
    /// Human-readable label for panels and logs only. The runner never matches on this field.
    pub name: Option<String>,
}

impl Serialize for MapReference {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire<'a> {
            kind: KindTag<MapTag>,
            map_id: i64,
            #[serde(skip_serializing_if = "Option::is_none")]
            name: Option<&'a str>,
        }
        Wire {
            kind: KindTag::default(),
            map_id: self.map_id,
            name: self.name.as_deref(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for MapReference {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            #[allow(dead_code)]
            kind: KindTag<MapTag>,
            map_id: i64,
            #[serde(default)]
            name: Option<String>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            map_id: wire.map_id,
            name: wire.name,
        })
    }
}

/// One row in a map's `events` array. `file` is the event-layer filename including `.json`;
/// `(map_id, file, entity_id)` is unique because entity ids are scoped to one layer of one map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventReference {
    pub map_id: i64,
    pub file: String,
    pub entity_id: i64,
    /// Human-readable label for panels and logs only. The runner never matches on this field.
    pub name: Option<String>,
}

impl Serialize for EventReference {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire<'a> {
            kind: KindTag<EventTag>,
            map_id: i64,
            file: &'a str,
            entity_id: i64,
            #[serde(skip_serializing_if = "Option::is_none")]
            name: Option<&'a str>,
        }
        Wire {
            kind: KindTag::default(),
            map_id: self.map_id,
            file: &self.file,
            entity_id: self.entity_id,
            name: self.name.as_deref(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for EventReference {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            #[allow(dead_code)]
            kind: KindTag<EventTag>,
            map_id: i64,
            file: String,
            entity_id: i64,
            #[serde(default)]
            name: Option<String>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            map_id: wire.map_id,
            file: wire.file,
            entity_id: wire.entity_id,
            name: wire.name,
        })
    }
}

/// One row in a map's `npcs` array, keyed like an event but resolved in `npcs`, not `events`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NpcReference {
    pub map_id: i64,
    pub file: String,
    pub entity_id: i64,
    /// Human-readable label for panels and logs only. The runner never matches on this field.
    pub name: Option<String>,
}

impl Serialize for NpcReference {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire<'a> {
            kind: KindTag<NpcTag>,
            map_id: i64,
            file: &'a str,
            entity_id: i64,
            #[serde(skip_serializing_if = "Option::is_none")]
            name: Option<&'a str>,
        }
        Wire {
            kind: KindTag::default(),
            map_id: self.map_id,
            file: &self.file,
            entity_id: self.entity_id,
            name: self.name.as_deref(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for NpcReference {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            #[allow(dead_code)]
            kind: KindTag<NpcTag>,
            map_id: i64,
            file: String,
            entity_id: i64,
            #[serde(default)]
            name: Option<String>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            map_id: wire.map_id,
            file: wire.file,
            entity_id: wire.entity_id,
            name: wire.name,
        })
    }
}

/// A non-hidden row in `chests`; `(map_id, flag_id)` identifies its treasure flag and cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChestReference {
    pub map_id: i64,
    pub flag_id: i64,
    /// Human-readable label for panels and logs only. The runner never matches on this field.
    pub name: Option<String>,
}

impl Serialize for ChestReference {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire<'a> {
            kind: KindTag<ChestTag>,
            map_id: i64,
            flag_id: i64,
            #[serde(skip_serializing_if = "Option::is_none")]
            name: Option<&'a str>,
        }
        Wire {
            kind: KindTag::default(),
            map_id: self.map_id,
            flag_id: self.flag_id,
            name: self.name.as_deref(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ChestReference {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            #[allow(dead_code)]
            kind: KindTag<ChestTag>,
            map_id: i64,
            flag_id: i64,
            #[serde(default)]
            name: Option<String>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            map_id: wire.map_id,
            flag_id: wire.flag_id,
            name: wire.name,
        })
    }
}

/// One row in `hiddenItems`. Flagged rows resolve by `(map_id, flag_id)`; the twelve unflagged
/// FF5 rows resolve by `(map_id, cell)`, adding `content_id` only when several rewards share that
/// cell. Array indexes are deliberately excluded: reordering an export must not silently change a
/// plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenItemReference {
    pub map_id: i64,
    pub flag_id: Option<i64>,
    pub cell: Option<PlanCell>,
    pub content_id: Option<i64>,
    /// Human-readable label for panels and logs only. The runner never matches on this field.
    pub name: Option<String>,
}

impl Serialize for HiddenItemReference {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire<'a> {
            kind: KindTag<HiddenItemTag>,
            map_id: i64,
            #[serde(skip_serializing_if = "Option::is_none")]
            flag_id: Option<i64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            cell: Option<PlanCell>,
            #[serde(skip_serializing_if = "Option::is_none")]
            content_id: Option<i64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            name: Option<&'a str>,
        }
        Wire {
            kind: KindTag::default(),
            map_id: self.map_id,
            flag_id: self.flag_id,
            cell: self.cell,
            content_id: self.content_id,
            name: self.name.as_deref(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for HiddenItemReference {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            #[allow(dead_code)]
            kind: KindTag<HiddenItemTag>,
            map_id: i64,
            #[serde(default)]
            flag_id: Option<i64>,
            #[serde(default)]
            cell: Option<PlanCell>,
            #[serde(default)]
            content_id: Option<i64>,
            #[serde(default)]
            name: Option<String>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            map_id: wire.map_id,
            flag_id: wire.flag_id,
            cell: wire.cell,
            content_id: wire.content_id,
            name: wire.name,
        })
    }
}

/// One row in `static/shops.json`; `shop_id` also joins clerks to their stock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShopReference {
    pub shop_id: i64,
    /// Human-readable label for panels and logs only. The runner never matches on this field.
    pub name: Option<String>,
}

impl Serialize for ShopReference {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire<'a> {
            kind: KindTag<ShopTag>,
            shop_id: i64,
            #[serde(skip_serializing_if = "Option::is_none")]
            name: Option<&'a str>,
        }
        Wire {
            kind: KindTag::default(),
            shop_id: self.shop_id,
            name: self.name.as_deref(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ShopReference {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            #[allow(dead_code)]
            kind: KindTag<ShopTag>,
            shop_id: i64,
            #[serde(default)]
            name: Option<String>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            shop_id: wire.shop_id,
            name: wire.name,
        })
    }
}

/// One encounter group in `static/encounters.json`. Repeated area/weight rows are one logical
/// group; `group_id` uniquely determines `monster_ids`. Script queries find where it is triggered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BossReference {
    pub group_id: i64,
    /// Human-readable label for panels and logs only. The runner never matches on this field.
    pub name: Option<String>,
}

impl Serialize for BossReference {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire<'a> {
            kind: KindTag<BossTag>,
            group_id: i64,
            #[serde(skip_serializing_if = "Option::is_none")]
            name: Option<&'a str>,
        }
        Wire {
            kind: KindTag::default(),
            group_id: self.group_id,
            name: self.name.as_deref(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for BossReference {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            #[allow(dead_code)]
            kind: KindTag<BossTag>,
            group_id: i64,
            #[serde(default)]
            name: Option<String>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            group_id: wire.group_id,
            name: wire.name,
        })
    }
}

/// Resolve in `exits` by `(map_id, cell)`. Add `to_map` when one cell leads to several maps, then
/// `to_point` when those rows also share `to_map`. No array index: export reordering must be
/// harmless.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitReference {
    pub map_id: i64,
    pub cell: PlanCell,
    pub to_map: Option<i64>,
    pub to_point: Option<i64>,
    /// Human-readable label for panels and logs only. The runner never matches on this field.
    pub name: Option<String>,
}

impl Serialize for ExitReference {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire<'a> {
            kind: KindTag<ExitTag>,
            map_id: i64,
            cell: PlanCell,
            // `convert.ts`, the only TS code that builds an exit reference, spreads `name` before
            // `toMap`/`toPoint`.
            #[serde(skip_serializing_if = "Option::is_none")]
            name: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            to_map: Option<i64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            to_point: Option<i64>,
        }
        Wire {
            kind: KindTag::default(),
            map_id: self.map_id,
            cell: self.cell,
            to_map: self.to_map,
            to_point: self.to_point,
            name: self.name.as_deref(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ExitReference {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            #[allow(dead_code)]
            kind: KindTag<ExitTag>,
            map_id: i64,
            cell: PlanCell,
            #[serde(default)]
            to_map: Option<i64>,
            #[serde(default)]
            to_point: Option<i64>,
            #[serde(default)]
            name: Option<String>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            map_id: wire.map_id,
            cell: wire.cell,
            to_map: wire.to_map,
            to_point: wire.to_point,
            name: wire.name,
        })
    }
}

/// Resolve in `savePoints` by `(map_id, cell)`, unique throughout FF5; no export-order index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavePointReference {
    pub map_id: i64,
    pub cell: PlanCell,
    /// Human-readable label for panels and logs only. The runner never matches on this field.
    pub name: Option<String>,
}

impl Serialize for SavePointReference {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire<'a> {
            kind: KindTag<SavePointTag>,
            map_id: i64,
            cell: PlanCell,
            #[serde(skip_serializing_if = "Option::is_none")]
            name: Option<&'a str>,
        }
        Wire {
            kind: KindTag::default(),
            map_id: self.map_id,
            cell: self.cell,
            name: self.name.as_deref(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SavePointReference {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            #[allow(dead_code)]
            kind: KindTag<SavePointTag>,
            map_id: i64,
            cell: PlanCell,
            #[serde(default)]
            name: Option<String>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            map_id: wire.map_id,
            cell: wire.cell,
            name: wire.name,
        })
    }
}

/// Resolve in `restorePoints` by `(map_id, cell)`, unique throughout FF5; no objectType is needed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestorePointReference {
    pub map_id: i64,
    pub cell: PlanCell,
    /// Human-readable label for panels and logs only. The runner never matches on this field.
    pub name: Option<String>,
}

impl Serialize for RestorePointReference {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire<'a> {
            kind: KindTag<RestorePointTag>,
            map_id: i64,
            cell: PlanCell,
            #[serde(skip_serializing_if = "Option::is_none")]
            name: Option<&'a str>,
        }
        Wire {
            kind: KindTag::default(),
            map_id: self.map_id,
            cell: self.cell,
            name: self.name.as_deref(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for RestorePointReference {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            #[allow(dead_code)]
            kind: KindTag<RestorePointTag>,
            map_id: i64,
            cell: PlanCell,
            #[serde(default)]
            name: Option<String>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            map_id: wire.map_id,
            cell: wire.cell,
            name: wire.name,
        })
    }
}

/// Tagged union of every game-data reference a plan station can target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StationTarget {
    Map(MapReference),
    Event(EventReference),
    Npc(NpcReference),
    Chest(ChestReference),
    HiddenItem(HiddenItemReference),
    Shop(ShopReference),
    Boss(BossReference),
    Exit(ExitReference),
    SavePoint(SavePointReference),
    RestorePoint(RestorePointReference),
}

impl StationTarget {
    /// Returns the reference's discriminant kind.
    pub const fn kind(&self) -> ReferenceKind {
        match self {
            Self::Map(_) => ReferenceKind::Map,
            Self::Event(_) => ReferenceKind::Event,
            Self::Npc(_) => ReferenceKind::Npc,
            Self::Chest(_) => ReferenceKind::Chest,
            Self::HiddenItem(_) => ReferenceKind::HiddenItem,
            Self::Shop(_) => ReferenceKind::Shop,
            Self::Boss(_) => ReferenceKind::Boss,
            Self::Exit(_) => ReferenceKind::Exit,
            Self::SavePoint(_) => ReferenceKind::SavePoint,
            Self::RestorePoint(_) => ReferenceKind::RestorePoint,
        }
    }

    /// Returns the optional human-readable display name, if any.
    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Map(r) => r.name.as_deref(),
            Self::Event(r) => r.name.as_deref(),
            Self::Npc(r) => r.name.as_deref(),
            Self::Chest(r) => r.name.as_deref(),
            Self::HiddenItem(r) => r.name.as_deref(),
            Self::Shop(r) => r.name.as_deref(),
            Self::Boss(r) => r.name.as_deref(),
            Self::Exit(r) => r.name.as_deref(),
            Self::SavePoint(r) => r.name.as_deref(),
            Self::RestorePoint(r) => r.name.as_deref(),
        }
    }
}

impl Serialize for StationTarget {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Map(r) => r.serialize(serializer),
            Self::Event(r) => r.serialize(serializer),
            Self::Npc(r) => r.serialize(serializer),
            Self::Chest(r) => r.serialize(serializer),
            Self::HiddenItem(r) => r.serialize(serializer),
            Self::Shop(r) => r.serialize(serializer),
            Self::Boss(r) => r.serialize(serializer),
            Self::Exit(r) => r.serialize(serializer),
            Self::SavePoint(r) => r.serialize(serializer),
            Self::RestorePoint(r) => r.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for StationTarget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        let kind = value
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| de::Error::missing_field("kind"))?;
        match kind {
            "map" => serde_json::from_value(value)
                .map(Self::Map)
                .map_err(de::Error::custom),
            "event" => serde_json::from_value(value)
                .map(Self::Event)
                .map_err(de::Error::custom),
            "npc" => serde_json::from_value(value)
                .map(Self::Npc)
                .map_err(de::Error::custom),
            "chest" => serde_json::from_value(value)
                .map(Self::Chest)
                .map_err(de::Error::custom),
            "hiddenItem" => serde_json::from_value(value)
                .map(Self::HiddenItem)
                .map_err(de::Error::custom),
            "shop" => serde_json::from_value(value)
                .map(Self::Shop)
                .map_err(de::Error::custom),
            "boss" => serde_json::from_value(value)
                .map(Self::Boss)
                .map_err(de::Error::custom),
            "exit" => serde_json::from_value(value)
                .map(Self::Exit)
                .map_err(de::Error::custom),
            "savePoint" => serde_json::from_value(value)
                .map(Self::SavePoint)
                .map_err(de::Error::custom),
            "restorePoint" => serde_json::from_value(value)
                .map(Self::RestorePoint)
                .map_err(de::Error::custom),
            other => Err(de::Error::unknown_variant(
                other,
                &[
                    "map",
                    "event",
                    "npc",
                    "chest",
                    "hiddenItem",
                    "shop",
                    "boss",
                    "exit",
                    "savePoint",
                    "restorePoint",
                ],
            )),
        }
    }
}

impl From<MapReference> for StationTarget {
    fn from(value: MapReference) -> Self {
        Self::Map(value)
    }
}

impl From<EventReference> for StationTarget {
    fn from(value: EventReference) -> Self {
        Self::Event(value)
    }
}

impl From<NpcReference> for StationTarget {
    fn from(value: NpcReference) -> Self {
        Self::Npc(value)
    }
}

impl From<ChestReference> for StationTarget {
    fn from(value: ChestReference) -> Self {
        Self::Chest(value)
    }
}

impl From<HiddenItemReference> for StationTarget {
    fn from(value: HiddenItemReference) -> Self {
        Self::HiddenItem(value)
    }
}

impl From<ShopReference> for StationTarget {
    fn from(value: ShopReference) -> Self {
        Self::Shop(value)
    }
}

impl From<BossReference> for StationTarget {
    fn from(value: BossReference) -> Self {
        Self::Boss(value)
    }
}

impl From<ExitReference> for StationTarget {
    fn from(value: ExitReference) -> Self {
        Self::Exit(value)
    }
}

impl From<SavePointReference> for StationTarget {
    fn from(value: SavePointReference) -> Self {
        Self::SavePoint(value)
    }
}

impl From<RestorePointReference> for StationTarget {
    fn from(value: RestorePointReference) -> Self {
        Self::RestorePoint(value)
    }
}

/// Allowed station actions in a v2 chapter plan (`PlanStation["do"]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlanStationAction {
    Story,
    Open,
    Move,
    Grind,
    Heal,
    Save,
    Talk,
    Buy,
    Choose,
    Boss,
}

impl PlanStationAction {
    /// Wire string for this station action.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Story => "story",
            Self::Open => "open",
            Self::Move => "move",
            Self::Grind => "grind",
            Self::Heal => "heal",
            Self::Save => "save",
            Self::Talk => "talk",
            Self::Buy => "buy",
            Self::Choose => "choose",
            Self::Boss => "boss",
        }
    }

    /// Parses a wire string into a [`PlanStationAction`].
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "story" => Some(Self::Story),
            "open" => Some(Self::Open),
            "move" => Some(Self::Move),
            "grind" => Some(Self::Grind),
            "heal" => Some(Self::Heal),
            "save" => Some(Self::Save),
            "talk" => Some(Self::Talk),
            "buy" => Some(Self::Buy),
            "choose" => Some(Self::Choose),
            "boss" => Some(Self::Boss),
            _ => None,
        }
    }
}

impl fmt::Display for PlanStationAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Stop condition for a `grind` station.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrindUntil {
    /// Bestiary book ids shown by the facts sheet and old chapter-plan format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bestiary: Option<Vec<i64>>,
    /// Magic content ids from `static/magic.json`, not localized names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blue_magic: Option<Vec<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battles: Option<i64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_optional_js_f64"
    )]
    pub minutes: Option<f64>,
}

/// One line bought inside an already-resolved shop station; the station target is the shop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanPurchase {
    pub item: String,
    pub count: i64,
}

/// One departure purchase: the item, its count and the shop that sells it. The optional clerk
/// is the exact NPC to walk to when the shop has several; without it any clerk of the shop is
/// acceptable. The converter fills both only when the old plan or game data makes it unique.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanPrepPurchase {
    pub item: String,
    pub count: i64,
    pub shop: ShopReference,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clerk: Option<NpcReference>,
}

/// `choose` payload: a zero-based option index or its exact text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PlanChoose {
    Index(i64),
    Text(String),
}

/// Optional walkthrough provenance link on a [`PlanStation`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanStationBook {
    pub section: String,
    pub index: i64,
}

/// One ordered station inside a [`SegmentPlan`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanStation {
    /// Zero-based and contiguous within the segment.
    pub index: i64,
    pub target: StationTarget,
    #[serde(rename = "do")]
    pub do_action: PlanStationAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// `choose`: a zero-based option index or its exact text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choose: Option<PlanChoose>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<GrindUntil>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<PlanPurchase>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optional: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub book: Option<PlanStationBook>,
}

/// One party member's job and optional equipped abilities in [`PlanPrep`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanPrepJob {
    pub member: String,
    pub job: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abilities: Option<Vec<String>>,
}

/// Equipment strategy before departing on a segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlanEquipMode {
    Optimize,
    Keep,
}

impl PlanEquipMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Optimize => "optimize",
            Self::Keep => "keep",
        }
    }
}

impl fmt::Display for PlanEquipMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Front or back battle row in [`PlanPrep`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlanRowMode {
    Front,
    Back,
}

impl PlanRowMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Front => "front",
            Self::Back => "back",
        }
    }
}

impl fmt::Display for PlanRowMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One party member's row assignment in [`PlanPrep`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanPrepRow {
    pub member: String,
    pub row: PlanRowMode,
}

/// Pre-segment preparation: jobs, equipment, departure purchases, and battle rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanPrep {
    pub jobs: Vec<PlanPrepJob>,
    pub equip: PlanEquipMode,
    pub buy: Vec<PlanPrepPurchase>,
    pub rows: Vec<PlanPrepRow>,
}

/// Regular-encounter strategy tables for one map set inside a segment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanBattle {
    /// Empty means every map in the segment.
    pub maps: Vec<i64>,
    /// One to three strategy 2.0 tables, tried in order.
    pub tables: Vec<Strategy>,
}

/// Preparation and strategy tables for one boss encounter in a segment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanBoss {
    pub target: BossReference,
    pub heal_first: bool,
    /// The exact save point to use before the fight, or `None` (`null`) when the plan does not
    /// save first. The executor never picks a nearby point on its own.
    pub save_first: Option<SavePointReference>,
    pub tables: Vec<Strategy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// Turn-back outcome in v2; a chapter never calls the model again, so v2 has no `replan` outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlanTurnBackThen {
    #[serde(rename = "heal-and-continue")]
    HealAndContinue,
}

impl PlanTurnBackThen {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HealAndContinue => "heal-and-continue",
        }
    }
}

impl fmt::Display for PlanTurnBackThen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One turn-back healing threshold inside a segment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanTurnBack {
    pub when: String,
    /// A chapter never calls the model again, so v2 has no `replan` outcome.
    pub then: PlanTurnBackThen,
}

/// A station deliberately dropped from a segment with a Chinese explanation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanDroppedStation {
    pub target: StationTarget,
    #[serde(rename = "do")]
    pub do_action: PlanStationAction,
    pub why: String,
}

/// One contiguous segment inside a [`ChapterPlan`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentPlan {
    pub version: i64,
    /// Zero-based and contiguous within the chapter; growth and progress use the same index.
    pub index: i64,
    pub section: String,
    pub goal: String,
    pub prep: PlanPrep,
    pub stations: Vec<PlanStation>,
    pub battle: Vec<PlanBattle>,
    pub bosses: Vec<PlanBoss>,
    pub turn_back: Vec<PlanTurnBack>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped: Option<Vec<PlanDroppedStation>>,
}

/// One pre-segment grinding target at the chapter level.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterGrowthTarget {
    /// Zero-based segment index before which code grinds until the targets hold.
    pub before: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gil: Option<i64>,
    #[serde(rename = "where")]
    pub where_map: MapReference,
    pub why: String,
    #[serde(serialize_with = "serialize_js_f64")]
    pub max_minutes: f64,
}

/// Boss-loss recovery parameters inside [`ChapterFallback`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterBossLostFallback {
    pub levels: i64,
    #[serde(rename = "where")]
    pub where_map: Option<MapReference>,
    pub tries: i64,
}

/// Chapter-level fallback budgets and healing threshold.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterFallback {
    pub retries: i64,
    pub boss_lost: ChapterBossLostFallback,
    pub skip_optional: bool,
    #[serde(serialize_with = "serialize_js_f64")]
    pub heal_below_pct: f64,
}

/// Discriminant for [`ChapterSkipped`] (`ChapterSkipped["kind"]` in TypeScript).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChapterSkippedKind {
    Bestiary,
    BlueMagic,
    Hidden,
    Chest,
    Shop,
    Boss,
}

impl ChapterSkippedKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bestiary => "bestiary",
            Self::BlueMagic => "blueMagic",
            Self::Hidden => "hidden",
            Self::Chest => "chest",
            Self::Shop => "shop",
            Self::Boss => "boss",
        }
    }
}

impl fmt::Display for ChapterSkippedKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An item/monster/spell/shop/boss intentionally skipped in a [`ChapterPlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ChapterSkipped {
    #[serde(rename_all = "camelCase")]
    Bestiary {
        monster_id: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        why: String,
    },
    #[serde(rename_all = "camelCase")]
    BlueMagic {
        content_id: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        why: String,
    },
    #[serde(rename_all = "camelCase")]
    Hidden {
        target: HiddenItemReference,
        why: String,
    },
    #[serde(rename_all = "camelCase")]
    Chest { target: ChestReference, why: String },
    #[serde(rename_all = "camelCase")]
    Shop { target: ShopReference, why: String },
    #[serde(rename_all = "camelCase")]
    Boss { target: BossReference, why: String },
}

/// Complete v2 chapter plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterPlan {
    pub version: i64,
    pub chapter: i64,
    pub goal: String,
    /// The main-story event whose flag writes prove this chapter's goal. Required for execution;
    /// optional in the struct shape only so the v1 converter can report an old plan's omission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_event: Option<EventReference>,
    pub segments: Vec<SegmentPlan>,
    pub growth: Vec<ChapterGrowthTarget>,
    pub fallback: ChapterFallback,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<Vec<ChapterSkipped>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// Category of the last recorded exception in [`ChapterProgress`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlanExceptionKind {
    Unreachable,
    BossLost,
    Gameover,
    StoryChoice,
    Stuck,
    TurnBack,
    Invalid,
    Other,
}

impl PlanExceptionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unreachable => "unreachable",
            Self::BossLost => "boss-lost",
            Self::Gameover => "gameover",
            Self::StoryChoice => "story-choice",
            Self::Stuck => "stuck",
            Self::TurnBack => "turn-back",
            Self::Invalid => "invalid",
            Self::Other => "other",
        }
    }
}

impl fmt::Display for PlanExceptionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Execution state of one station inside [`ChapterProgress`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChapterStationStatus {
    Pending,
    Current,
    Done,
    Failed,
    Skipped,
}

impl ChapterStationStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Current => "current",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }
}

impl fmt::Display for ChapterStationStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Overall execution state of a chapter run in [`ChapterProgress`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChapterProgressStatus {
    Running,
    Done,
    Exception,
    Blocked,
    Aborted,
}

impl ChapterProgressStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Done => "done",
            Self::Exception => "exception",
            Self::Blocked => "blocked",
            Self::Aborted => "aborted",
        }
    }
}

impl fmt::Display for ChapterProgressStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One station row inside [`ChapterProgressSegment`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterProgressStation {
    pub index: i64,
    /// Resume pairs stations by `target`+`do` in order, using each old station once. A revised
    /// station count must not make an unrelated completed station look finished.
    pub target: StationTarget,
    #[serde(rename = "do")]
    pub do_action: PlanStationAction,
    pub status: ChapterStationStatus,
    /// 11-11: blanket done notes and empty notes are not trusted when resuming after a crash.
    pub note: String,
}

/// One segment row inside [`ChapterProgress`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterProgressSegment {
    pub section: String,
    pub stations: Vec<ChapterProgressStation>,
}

/// Recorded exception detail inside [`ChapterProgress`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterProgressException {
    pub kind: PlanExceptionKind,
    pub detail: String,
}

/// Persisted per-game execution progress for one chapter run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterProgress {
    pub game: String,
    pub chapter: i64,
    /// Distinguishes the executed plan from a newer submitted revision of the same chapter.
    pub goal: String,
    pub revision: i64,
    pub started_at: String,
    pub updated_at: String,
    pub finished_at: Option<String>,
    pub status: ChapterProgressStatus,
    pub segment: i64,
    pub segments: Vec<ChapterProgressSegment>,
    pub fallbacks: Vec<String>,
    pub previous_exception: Option<ChapterProgressException>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_text: Option<String>,
}
