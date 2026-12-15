//! Exported game-file types and narrowing readers (`docs/migration-plan.md` §3 M2a,
//! `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/export/types.ts`. JSON from disk starts as [`serde_json::Value`];
//! malformed entries are omitted just as the TypeScript reference readers do.

use indexmap::{IndexMap, IndexSet};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::shared::{Json, list, num, records, text};

use super::csv::csv_integer_value;

/// Inclusive `[x, y]` grid coordinate tuple.
pub type CellTuple = crate::world::nav::Cell;

/// Category of an entry from `Data/Master/content.csv`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ItemKind {
    Item,
    Weapon,
    Armor,
    Magic,
    Command,
    Gil,
    Other,
}

const ITEM_KINDS: [(ItemKind, &str); 7] = [
    (ItemKind::Item, "item"),
    (ItemKind::Weapon, "weapon"),
    (ItemKind::Armor, "armor"),
    (ItemKind::Magic, "magic"),
    (ItemKind::Command, "command"),
    (ItemKind::Gil, "gil"),
    (ItemKind::Other, "other"),
];

impl ItemKind {
    /// Parses a wire string name (`"item"`, `"weapon"`, etc.), returning `None` if unknown.
    pub fn parse(raw: &str) -> Option<Self> {
        ITEM_KINDS
            .iter()
            .find_map(|&(kind, name)| (name == raw).then_some(kind))
    }

    /// Returns the canonical wire string matching TypeScript `ItemKind`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Item => "item",
            Self::Weapon => "weapon",
            Self::Armor => "armor",
            Self::Magic => "magic",
            Self::Command => "command",
            Self::Gil => "gil",
            Self::Other => "other",
        }
    }
}

/// Traversal mode on a world map with a passability grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorldMode {
    Walk,
    Chocobo,
    BlackChocobo,
    Ship,
    Drake,
    Airship,
    Submarine,
}

/// Ordered list of world traversal modes matching `WORLD_MODES` in `src/data/export/types.ts`.
pub const WORLD_MODES: [WorldMode; 7] = [
    WorldMode::Walk,
    WorldMode::Chocobo,
    WorldMode::BlackChocobo,
    WorldMode::Ship,
    WorldMode::Drake,
    WorldMode::Airship,
    WorldMode::Submarine,
];

impl WorldMode {
    /// Returns the canonical wire string matching TypeScript `WorldMode`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Walk => "walk",
            Self::Chocobo => "chocobo",
            Self::BlackChocobo => "blackChocobo",
            Self::Ship => "ship",
            Self::Drake => "drake",
            Self::Airship => "airship",
            Self::Submarine => "submarine",
        }
    }
}

/// A vehicle named by `TransportationType` rows in `transportation.csv`. `MagicalArmor` is kept
/// separate because it has no world-map terrain grid; all others match [`WorldMode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VehicleKind {
    Ship,
    Chocobo,
    BlackChocobo,
    Drake,
    Airship,
    Submarine,
    MagicalArmor,
}

/// Ordered list of all vehicle kinds matching `VEHICLE_KINDS` in `src/data/export/types.ts`.
pub const VEHICLE_KINDS: [VehicleKind; 7] = [
    VehicleKind::Ship,
    VehicleKind::Chocobo,
    VehicleKind::BlackChocobo,
    VehicleKind::Drake,
    VehicleKind::Airship,
    VehicleKind::Submarine,
    VehicleKind::MagicalArmor,
];

impl VehicleKind {
    /// Parses a wire string name (`"ship"`, `"blackChocobo"`, etc.), returning `None` if unknown.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "ship" => Some(Self::Ship),
            "chocobo" => Some(Self::Chocobo),
            "blackChocobo" => Some(Self::BlackChocobo),
            "drake" => Some(Self::Drake),
            "airship" => Some(Self::Airship),
            "submarine" => Some(Self::Submarine),
            "magicalArmor" => Some(Self::MagicalArmor),
            _ => None,
        }
    }

    /// Returns the canonical wire string matching TypeScript `VehicleKind`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ship => "ship",
            Self::Chocobo => "chocobo",
            Self::BlackChocobo => "blackChocobo",
            Self::Drake => "drake",
            Self::Airship => "airship",
            Self::Submarine => "submarine",
            Self::MagicalArmor => "magicalArmor",
        }
    }
}

/// Returns `true` when `value` is a valid [`VehicleKind`] string.
pub fn is_vehicle_kind(value: &str) -> bool {
    VehicleKind::parse(value).is_some()
}

/// Returns `true` when `value` is a JSON string matching a [`VehicleKind`].
pub fn is_vehicle_kind_value(value: &Value) -> bool {
    text(value).is_some_and(is_vehicle_kind)
}

/// One entry of an object's `target_transportation_ids`: a `transportation.csv` row type. `Walk`
/// is `TransportationType` 1; the rest are vehicle kinds. The game property is an allow-list, so
/// a `["walk", "chocobo"]` entrance accepts either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TransportKind {
    Walk,
    Ship,
    Chocobo,
    BlackChocobo,
    Drake,
    Airship,
    Submarine,
    MagicalArmor,
}

/// Ordered list of all transport kinds matching `TRANSPORT_KINDS` in `src/data/export/types.ts`.
pub const TRANSPORT_KINDS: [TransportKind; 8] = [
    TransportKind::Walk,
    TransportKind::Ship,
    TransportKind::Chocobo,
    TransportKind::BlackChocobo,
    TransportKind::Drake,
    TransportKind::Airship,
    TransportKind::Submarine,
    TransportKind::MagicalArmor,
];

impl TransportKind {
    /// Parses a wire string name (`"walk"`, `"ship"`, etc.), returning `None` if unknown.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "walk" => Some(Self::Walk),
            "ship" => Some(Self::Ship),
            "chocobo" => Some(Self::Chocobo),
            "blackChocobo" => Some(Self::BlackChocobo),
            "drake" => Some(Self::Drake),
            "airship" => Some(Self::Airship),
            "submarine" => Some(Self::Submarine),
            "magicalArmor" => Some(Self::MagicalArmor),
            _ => None,
        }
    }

    /// Returns the canonical wire string matching TypeScript `TransportKind`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Walk => "walk",
            Self::Ship => "ship",
            Self::Chocobo => "chocobo",
            Self::BlackChocobo => "blackChocobo",
            Self::Drake => "drake",
            Self::Airship => "airship",
            Self::Submarine => "submarine",
            Self::MagicalArmor => "magicalArmor",
        }
    }

    /// Returns the corresponding [`VehicleKind`], or `None` for [`TransportKind::Walk`].
    pub const fn as_vehicle_kind(self) -> Option<VehicleKind> {
        match self {
            Self::Walk => None,
            Self::Ship => Some(VehicleKind::Ship),
            Self::Chocobo => Some(VehicleKind::Chocobo),
            Self::BlackChocobo => Some(VehicleKind::BlackChocobo),
            Self::Drake => Some(VehicleKind::Drake),
            Self::Airship => Some(VehicleKind::Airship),
            Self::Submarine => Some(VehicleKind::Submarine),
            Self::MagicalArmor => Some(VehicleKind::MagicalArmor),
        }
    }
}

impl From<VehicleKind> for TransportKind {
    fn from(kind: VehicleKind) -> Self {
        match kind {
            VehicleKind::Ship => Self::Ship,
            VehicleKind::Chocobo => Self::Chocobo,
            VehicleKind::BlackChocobo => Self::BlackChocobo,
            VehicleKind::Drake => Self::Drake,
            VehicleKind::Airship => Self::Airship,
            VehicleKind::Submarine => Self::Submarine,
            VehicleKind::MagicalArmor => Self::MagicalArmor,
        }
    }
}

/// Returns `true` when `value` is a valid [`TransportKind`] string.
pub fn is_transport_kind(value: &str) -> bool {
    TransportKind::parse(value).is_some()
}

/// Returns `true` when `value` is a JSON string matching a [`TransportKind`].
pub fn is_transport_kind_value(value: &Value) -> bool {
    text(value).is_some_and(is_transport_kind)
}

/// Trigger mode of a [`MapJump`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JumpKind {
    Step,
    Touch,
}

impl JumpKind {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "step" => Some(Self::Step),
            "touch" => Some(Self::Touch),
            _ => None,
        }
    }
}

/// Facing direction required by a [`MapJump`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum JumpFacing {
    Up,
    Right,
    Down,
    Left,
}

impl JumpFacing {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "Up" => Some(Self::Up),
            "Right" => Some(Self::Right),
            "Down" => Some(Self::Down),
            "Left" => Some(Self::Left),
            _ => None,
        }
    }
}

/// Kind of map transition recorded on a [`MapExit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MapExitKind {
    Goto,
    World,
    Event,
}

impl MapExitKind {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "goto" => Some(Self::Goto),
            "world" => Some(Self::World),
            "event" => Some(Self::Event),
            _ => None,
        }
    }
}

/// Source of `vehicle_after_exit` on a [`MapExit`]; currently only `"script"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VehicleSource {
    Script,
}

/// Deserializes a JSON field that distinguishes absent (`None`), explicit `null` (`Some(None)`),
/// and a present value (`Some(Some(T))`). Pair with `#[serde(default, skip_serializing_if = "Option::is_none")]`.
pub(crate) fn deserialize_optional_nullable<'de, T, D>(
    deserializer: D,
) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Deserializes an optional arbitrary JSON value while preserving explicit `null` as
/// `Some(Value::Null)` vs missing key as `None`.
fn deserialize_optional_value<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
    D: Deserializer<'de>,
{
    Value::deserialize(deserializer).map(Some)
}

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

/// Localized Japanese, English, and Simplified Chinese names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrilingualNames {
    pub ja: Option<String>,
    pub en: Option<String>,
    pub zhc: Option<String>,
}

/// One row from `Data/Master/map.csv`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapResource {
    pub id: i64,
    pub name: String,
    pub asset_name: String,
    pub package_name: String,
    pub title_key: Option<String>,
    pub area_id: Option<i64>,
    pub save_available: Option<bool>,
    pub monster_set_id: Option<i64>,
    pub encount_area_grid_id: Option<i64>,
    /// `map.csv` encounter step range; `null` when an older export has no column.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub required_steps_min: Option<Option<i64>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub required_steps_max: Option<Option<i64>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub subtract_steps: Option<Option<i64>>,
}

/// One row from `Data/Master/content.csv`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentEntry {
    pub id: i64,
    pub name_key: Option<String>,
    pub type_id: Option<i64>,
    pub type_value: Option<i64>,
    pub kind: ItemKind,
}

/// Numeric or fractional HP/MP recovery; `full_hp`/`full_mp` mean "raise to maximum".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemRestores {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hp: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mp: Option<i64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_optional_js_f64"
    )]
    pub hp_percent: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_optional_js_f64"
    )]
    pub mp_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_hp: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_mp: Option<bool>,
}

/// Revive recovery; `hp_percent` is the share of max HP, floored by the caller.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemRevive {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hp: Option<i64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_optional_js_f64"
    )]
    pub hp_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_hp: Option<bool>,
}

/// Exported item record (from `items.json` or master tables).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameItem {
    pub id: i64,
    pub kind: ItemKind,
    pub type_id: Option<i64>,
    pub type_value: Option<i64>,
    pub name_key: Option<String>,
    pub names: TrilingualNames,
    /// `Data/Master/item.csv` plus the matching `ability.csv` row; `null` when there is no effect.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub restores: Option<Option<ItemRestores>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub revive: Option<Option<ItemRevive>>,
    /// Status names cured by the item's `RecoveryCondition` function group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cures: Option<Vec<String>>,
}

/// Exported treasure chest on a map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameMapChest {
    pub cell: CellTuple,
    pub name: String,
    pub content_id: i64,
    pub content_num: Option<i64>,
    pub flag_id: Option<i64>,
    pub hidden: bool,
    /// `accept_action_direction`; absent when the object did not set it, `null` when unknown.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub accept_action_direction: Option<Option<i64>>,
}

/// Exported hidden item (hidden chest or scripted item pickup) on a map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameHiddenItem {
    pub cell: CellTuple,
    pub content_id: i64,
    pub content_num: Option<i64>,
    pub flag_id: Option<i64>,
    pub script: Option<String>,
    /// Only a hidden chest carries the source object's direction mask.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub accept_action_direction: Option<Option<i64>>,
}

/// Compact map NPC summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameMapNpc {
    pub cell: CellTuple,
    pub name: String,
    pub shop_id: Option<i64>,
}

/// Compact named point on a map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameMapPoint {
    pub cell: CellTuple,
    pub name: String,
}

/// Inclusive cell rectangle (`x1..=x2`, `y1..=y2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CellRect {
    pub x1: i64,
    pub y1: i64,
    pub x2: i64,
    pub y2: i64,
}

/// One map object that sets `collision: true` and has an entity id (a door/switch object).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapSolid {
    pub entity_id: Option<i64>,
    pub cell: CellTuple,
    pub name: String,
    pub object_type: Option<i64>,
    pub script_id: Option<i64>,
    /// `entity_default.json` or the event-layer file the object came from.
    pub file: String,
    pub layer: Option<String>,
    /// The opening condition of the event layer that carries this object, when it has one.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub condition: Option<EntityConditions>,
    /// `accept_action_direction`; absent when the object did not set it, `null` when unknown.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub accept_action_direction: Option<Option<i64>>,
}

/// A map object a script can hide; the switch event that runs the hiding script is separate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapSolidReference {
    pub entity_id: Option<i64>,
    pub cell: CellTuple,
    pub name: String,
}

/// The on-map event whose script hides a door collision object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapSwitchReference {
    pub entity_id: i64,
    pub file: String,
    pub cell: CellTuple,
    pub name: String,
}

/// One script-derived door link: the solid object whose collision disappears and the event whose
/// script hides it. `switch` is `None` (`null`) when the export cannot name one event
/// unambiguously; callers must treat that as unknown rather than guessing a nearby object
/// (task 89).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapDoorSwitch {
    pub door: MapSolidReference,
    pub switch: Option<MapSwitchReference>,
    pub script_id: i64,
    pub script_name: String,
    /// True when the hidden object is the script event itself (the door is examined directly).
    #[serde(rename = "self")]
    pub is_self: bool,
}

/// One collision tile layer exported as strings per row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollisionLayer {
    pub name: String,
    pub width: i64,
    pub height: i64,
    pub rows: Vec<String>,
}

/// Sparse non-zero tile value layer (damage or hidden passage).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValueLayer {
    pub name: String,
    pub width: i64,
    pub height: i64,
    pub cells: Vec<[i64; 3]>,
}

/// One numbered arrival point on a world map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldArrival {
    pub point: i64,
    pub cell: CellTuple,
    pub name: String,
}

/// Exported passability grids, terrain codes, and arrival points for a world map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldMapData {
    pub width: i64,
    pub height: i64,
    /// The bridge's `cells.attr` values: the map's own `attribute.json` terrain code per cell,
    /// comma separated. This is what the real bridge returns for every ride, so the fake game
    /// reports it too instead of inventing per-mode 0/1/16/19 codes (11-23, task 82).
    pub terrain: Vec<String>,
    pub modes: IndexMap<WorldMode, Vec<String>>,
    pub points: Vec<WorldArrival>,
}

/// Scripted transition from a submap back to a world map arrival point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldExit {
    pub to: i64,
    pub point: i64,
}

/// One flag requirement guarding an event layer.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntityCondition {
    pub flag: String,
    pub index: i64,
    pub value: i64,
}

/// `None` (`null`) means the opening flow was unreadable; an empty list means unconditional.
pub type EntityConditions = Option<Vec<EntityCondition>>;

/// One map exit (GotoMap, world return, or event-scripted transition).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapExit {
    pub cell: CellTuple,
    pub name: String,
    pub to_map: i64,
    pub to_point: Option<i64>,
    pub kind: MapExitKind,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub layer: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub condition: Option<EntityConditions>,
    /// The exit object's `target_transportation_ids` allow-list, preserving `walk`. Non-empty
    /// list: the current transportation type must be one of these. A list containing `walk`
    /// never means "must ride". Absent means the object set no list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_transport: Option<Vec<TransportKind>>,
    /// Entrance condition, only when the object's allow-list excludes `walk` and names one
    /// vehicle kind. `vehicle_after_exit` is different: it is an effect after the exit, never a
    /// condition. Exit names are never consulted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_vehicle: Option<VehicleKind>,
    /// Vehicle the exit script puts the party on before `ChangeMap` (11-24: the old code treated
    /// this as `requiresVehicle` and wrongly blocked walking entrances, 54 of them airship exits).
    /// This is the ride after using the exit, not a requirement for entering it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle_after_exit: Option<VehicleKind>,
    /// Where `vehicle_after_exit` came from; currently only a script.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle_source: Option<VehicleSource>,
}

/// One event trigger object on a map or event layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventTrigger {
    pub file: String,
    pub name: String,
    pub cell: Option<CellTuple>,
    pub rect: Option<CellRect>,
    pub script_id: Option<i64>,
    pub object_type: Option<i64>,
    pub entity_id: Option<i64>,
    /// The map object's own `collision` property. `null` means the object did not set it, which is
    /// normal for stepped event regions (`object_type` 2); the baked collision layer is a different
    /// thing and must not be used to guess an object's solidity.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub solid: Option<Option<bool>>,
    pub encounter_group_id: Option<i64>,
    pub monster_ids: Option<Vec<i64>>,
    pub layer: Option<String>,
    pub condition: EntityConditions,
    pub inline: bool,
    /// The trigger object's own `target_transportation_ids` allow-list, as on [`MapExit`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_transport: Option<Vec<TransportKind>>,
    /// Set only when the trigger object's list excludes `walk` and names one vehicle kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_vehicle: Option<VehicleKind>,
    /// `accept_action_direction`; absent when the object did not set it, `null` when unknown.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub accept_action_direction: Option<Option<i64>>,
}

/// Exported NPC or shop clerk on a map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Npc {
    /// Plan/interaction cell; an off-screen actor's unique scripted on-map anchor when known.
    pub cell: CellTuple,
    /// Original Tiled cell when `cell` came from the NPC's puppet script.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn_cell: Option<CellTuple>,
    pub name: String,
    pub object_type: i64,
    pub file: String,
    pub entity_id: Option<i64>,
    pub message_key: Option<String>,
    pub script_id: Option<i64>,
    pub shop_id: Option<i64>,
    /// `accept_action_direction`; absent when the object did not set it, `null` when unknown.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub accept_action_direction: Option<Option<i64>>,
}

/// Save point or restore point marker on a map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Marker {
    pub cell: CellTuple,
    pub name: String,
    pub object_type: Option<i64>,
    /// `accept_action_direction`; absent when the object did not set it, `null` when unknown.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub accept_action_direction: Option<Option<i64>>,
}

/// Named movement boundary rectangle on a map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveArea {
    pub cell: CellTuple,
    pub rect: CellRect,
    pub name: String,
}

/// Map object that could not be classified cleanly during export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnresolvedObject {
    pub file: String,
    pub object_type: Option<i64>,
    pub name: String,
    pub reason: String,
}

/// Bridge/stairs tile that changes the player's collision layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToLayer {
    pub cell: CellTuple,
    pub layer: Option<i64>,
}

/// One stepping-stone / scripted jump edge on a map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapJump {
    pub cell: CellTuple,
    pub kind: JumpKind,
    pub facing: JumpFacing,
    pub land: CellTuple,
    pub script: String,
}

/// Candidate jump object skipped during export with the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JumpSkip {
    pub cell: CellTuple,
    pub name: String,
    pub script_id: Option<i64>,
    pub reason: String,
}

/// A `PointIn` arrival marker; `id` is the number `GotoMap.point_id` names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameMapPointEntry {
    pub id: i64,
    pub cell: CellTuple,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<i64>,
}

/// Complete on-disk exported JSON shape for one map (`maps/<id>.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameMapFile {
    pub id: i64,
    pub name: String,
    pub title: Option<TrilingualNames>,
    pub package_name: String,
    pub asset_name: String,
    pub title_key: Option<String>,
    pub area_id: Option<i64>,
    pub save_available: Option<bool>,
    /// `map.csv` encounter step range; absent in exports before task 71.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub required_steps_min: Option<Option<i64>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub required_steps_max: Option<Option<i64>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub subtract_steps: Option<Option<i64>>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub chests: Vec<GameMapChest>,
    pub exits: Vec<MapExit>,
    pub events: Vec<EventTrigger>,
    pub jumps: Vec<MapJump>,
    pub npcs: Vec<Npc>,
    pub hidden_items: Vec<GameHiddenItem>,
    pub hidden_item_skipped: i64,
    pub save_points: Vec<Marker>,
    pub restore_points: Vec<Marker>,
    pub move_areas: Vec<MoveArea>,
    pub collision: Vec<CollisionLayer>,
    pub damage: Vec<ValueLayer>,
    pub hidden_passages: Vec<ValueLayer>,
    pub to_layers: Vec<ToLayer>,
    pub unresolved: Vec<UnresolvedObject>,
    /// Every scripted solid object with an entity id; a door collision is one of these.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solids: Option<Vec<MapSolid>>,
    /// Script-derived door -> switch links; absent when the map has no such script.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doors: Option<Vec<MapDoorSwitch>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world: Option<WorldMapData>,
    pub world_exits: Vec<WorldExit>,
    /// `PointIn` arrival markers keyed by `id`, checked before the reverse-exit rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<Vec<GameMapPointEntry>>,
}

/// Parsed objects from `entity_default.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntityParse {
    pub chests: Vec<GameMapChest>,
    pub exits: Vec<MapExit>,
    pub points: Vec<GameMapPointEntry>,
    pub to_layers: Vec<ToLayer>,
    pub npcs: Vec<Npc>,
    pub save_points: Vec<Marker>,
    pub restore_points: Vec<Marker>,
    pub move_areas: Vec<MoveArea>,
    pub unresolved: Vec<UnresolvedObject>,
}

/// Complete offline parse result for one submap (flat mirror of `ParsedMap extends EntityParse`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedMap {
    pub map: MapResource,
    pub chests: Vec<GameMapChest>,
    pub exits: Vec<MapExit>,
    pub points: Vec<GameMapPointEntry>,
    pub to_layers: Vec<ToLayer>,
    pub npcs: Vec<Npc>,
    pub save_points: Vec<Marker>,
    pub restore_points: Vec<Marker>,
    pub move_areas: Vec<MoveArea>,
    pub unresolved: Vec<UnresolvedObject>,
    pub events: Vec<EventTrigger>,
    pub hidden_items: Vec<GameHiddenItem>,
    pub hidden_item_skipped: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
    pub jumps: Vec<MapJump>,
    pub jump_skipped: Vec<JumpSkip>,
    pub collision: Vec<CollisionLayer>,
    pub damage: Vec<ValueLayer>,
    pub hidden_passages: Vec<ValueLayer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solids: Option<Vec<MapSolid>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doors: Option<Vec<MapDoorSwitch>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world: Option<WorldMapData>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world_exits: Option<Vec<WorldExit>>,
}

/// Inline base64-decoded JSON script or event layer embedded in `package.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InlineScript {
    pub name: String,
    pub value: Value,
}

/// Alias matching `InlineEventLayer = InlineScript` in `src/data/export/types.ts`.
pub type InlineEventLayer = InlineScript;

/// Raw JSON document paired with its filename.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NamedJsonFile {
    pub file: String,
    pub value: Value,
}

/// Bundle of raw exported files and master-table lookups fed to submap parsing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapFileSet {
    pub map: MapResource,
    pub entity: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub treasure_types: Option<IndexMap<i64, i64>>,
    pub collision: Value,
    pub damage: Value,
    pub hidden_passage: Value,
    pub events: Vec<NamedJsonFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_events: Option<Vec<InlineEventLayer>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_value"
    )]
    pub attribute: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scripts: Option<Vec<NamedJsonFile>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jump_scripts: Option<Vec<NamedJsonFile>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_names: Option<IndexMap<i64, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monster_parties: Option<IndexMap<i64, Vec<i64>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_scripts: Option<Vec<InlineScript>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transportation_groups: Option<IndexMap<i64, IndexSet<i64>>>,
    /// `transportation.csv` row id -> transport kind, from `parseTransportationModes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transportation_kinds: Option<IndexMap<i64, TransportKind>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world_ids: Option<IndexSet<i64>>,
}

/// One weighted encounter slot inside `monster_set.csv`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonsterSetSlot {
    pub party_id: i64,
    pub rate: Option<i64>,
}

/// One row from `Data/Master/monster_set.csv`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonsterSetResource {
    pub id: i64,
    pub slots: Vec<MonsterSetSlot>,
}

/// One row from `Data/Master/monster_party.csv`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonsterPartyResource {
    pub id: i64,
    pub monster_ids: Vec<i64>,
    pub get_ap: Option<i64>,
}

/// One row from `Data/Master/monster.csv`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonsterResource {
    pub id: i64,
    pub name_key: Option<String>,
    pub boss: bool,
}

/// EXP, Gil, and ABP rewards for one monster.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonsterReward {
    pub exp: Option<i64>,
    pub gil: Option<i64>,
    pub abp: Option<i64>,
}

/// One `footNN_monster_set` column: `foot` is the terrain/foot attribute id, not a rate slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EncounterAreaFootResource {
    pub foot: i64,
    pub monster_set_id: i64,
}

/// One row from `Data/Master/encount_area.csv`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EncounterAreaResource {
    pub id: i64,
    pub grid_number: i64,
    /// All 32 columns in `foot` order; a zero set id means that foot has no encounter table.
    pub feet: Vec<EncounterAreaFootResource>,
}

/// One row from `Data/Master/encount_area_grid.csv`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EncounterAreaGridResource {
    pub id: i64,
    pub width: i64,
    pub height: i64,
    pub base_number: i64,
    pub x_start_point: i64,
    pub y_start_point: i64,
}

/// One party of a `monster_set.csv` row, with the rate that `EncountTable` uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldEncounterGroup {
    pub party_id: i64,
    pub weight: i64,
    pub monster_ids: Vec<i64>,
}

/// One foot/terrain column of a world-map encounter area.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldEncounterFoot {
    pub foot: i64,
    pub monster_set_id: i64,
    pub groups: Vec<WorldEncounterGroup>,
}

/// Indexed world-map encounter area entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldEncounterArea {
    pub id: i64,
    pub grid_number: i64,
    pub feet: Vec<WorldEncounterFoot>,
}

/// `encount_grid.json` as indexed: `cells[y * width + x]` is the grid number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldEncounterGrid {
    pub id: i64,
    pub width: i64,
    pub height: i64,
    pub cells: Vec<i64>,
}

/// A map that uses one world encounter grid. `feet[y * width + x]` is the normalized foot
/// attribute id (`1..=32`, `0` means no encounter) taken from the map's attribute layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldEncounterMap {
    pub map_id: i64,
    pub grid_id: i64,
    pub width: i64,
    pub height: i64,
    pub feet: Vec<i64>,
    /// Inclusive cells where the story/map object turns encounters off (`object_type` 23).
    pub non_encount_areas: Vec<CellRect>,
}

/// Indexed view loaded from the export's `world-encounters.json`. `areas` is keyed by grid number.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldEncounters {
    pub maps: IndexMap<i64, WorldEncounterMap>,
    pub grids: IndexMap<i64, WorldEncounterGrid>,
    pub areas: IndexMap<i64, WorldEncounterArea>,
}

/// The JSON shape written by `export-game-files` before the index is built.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldEncounterGridResource {
    pub id: i64,
    pub width: i64,
    pub height: i64,
    /// One row per `y`; each row is comma-separated grid numbers.
    pub rows: Vec<String>,
}

/// On-disk world encounter map entry inside `world-encounters.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldEncounterMapResource {
    pub map_id: i64,
    pub grid_id: i64,
    pub width: i64,
    pub height: i64,
    /// One row per `y`; each row is comma-separated normalized foot ids.
    pub feet: Vec<String>,
    pub non_encount_areas: Vec<CellRect>,
}

/// On-disk world encounter area entry inside `world-encounters.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldEncounterAreaResource {
    pub id: i64,
    pub grid_number: i64,
    pub feet: Vec<WorldEncounterFoot>,
}

/// Top-level JSON shape of `world-encounters.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldEncounterExport {
    pub game: String,
    pub grids: Vec<WorldEncounterGridResource>,
    pub maps: Vec<WorldEncounterMapResource>,
    pub areas: Vec<WorldEncounterAreaResource>,
}

fn integer(value: Option<&Value>) -> Option<i64> {
    value.and_then(csv_integer_value)
}

/// A missing field stays absent; an exported `null` or an out-of-range value stays unknown.
fn json_action_direction(value: &Value) -> Option<i64> {
    let parsed = csv_integer_value(value)?;
    (1..=15).contains(&parsed).then_some(parsed)
}

fn json_action_direction_field(entry: &Json) -> Option<Option<i64>> {
    entry
        .get("acceptActionDirection")
        .map(json_action_direction)
}

fn nullable_text(value: Option<&Value>) -> Option<String> {
    value.and_then(text).map(str::to_owned)
}

fn json_boolean(value: &Value) -> Option<bool> {
    value.as_bool()
}

fn json_cell(value: Option<&Value>) -> Option<CellTuple> {
    let items = value?.as_array()?;
    let x = integer(items.first())?;
    let y = integer(items.get(1))?;
    Some([x, y])
}

fn json_rect(value: Option<&Value>) -> Option<CellRect> {
    let obj = value?.as_object()?;
    let x1 = integer(obj.get("x1"))?;
    let y1 = integer(obj.get("y1"))?;
    let x2 = integer(obj.get("x2"))?;
    let y2 = integer(obj.get("y2"))?;
    Some(CellRect { x1, y1, x2, y2 })
}

fn json_title(value: Option<&Value>) -> Option<TrilingualNames> {
    let obj = value?.as_object()?;
    Some(TrilingualNames {
        ja: nullable_text(obj.get("ja")),
        en: nullable_text(obj.get("en")),
        zhc: nullable_text(obj.get("zhc")),
    })
}

fn json_conditions(value: Option<&Value>) -> EntityConditions {
    let val = value?;
    if val.is_null() || !val.is_array() {
        return None;
    }
    let mut conditions = Vec::new();
    // Mirrors TS `for (const entry of records(value))`: non-object entries are skipped while
    // malformed object entries invalidate the whole list to `None` (`null`).
    for entry in records(val) {
        let flag = entry.get("flag").and_then(text)?;
        let index = integer(entry.get("index"))?;
        let condition_value = integer(entry.get("value"))?;
        conditions.push(EntityCondition {
            flag: flag.to_owned(),
            index,
            value: condition_value,
        });
    }
    Some(conditions)
}

fn json_chests(value: Option<&Value>) -> Vec<GameMapChest> {
    let Some(val) = value else {
        return Vec::new();
    };
    records(val)
        .into_iter()
        .filter_map(|entry| {
            let cell = json_cell(entry.get("cell"))?;
            let content_id = integer(entry.get("contentId"))?;
            Some(GameMapChest {
                cell,
                name: entry
                    .get("name")
                    .and_then(text)
                    .unwrap_or_default()
                    .to_owned(),
                content_id,
                content_num: integer(entry.get("contentNum")),
                flag_id: integer(entry.get("flagId")),
                hidden: entry.get("hidden") == Some(&Value::Bool(true)),
                accept_action_direction: json_action_direction_field(entry),
            })
        })
        .collect()
}

fn json_hidden_items(value: Option<&Value>) -> Vec<GameHiddenItem> {
    let Some(val) = value else {
        return Vec::new();
    };
    records(val)
        .into_iter()
        .filter_map(|entry| {
            let cell = json_cell(entry.get("cell"))?;
            let content_id = integer(entry.get("contentId"))?;
            Some(GameHiddenItem {
                cell,
                content_id,
                content_num: integer(entry.get("contentNum")),
                flag_id: integer(entry.get("flagId")),
                script: nullable_text(entry.get("script")),
                accept_action_direction: json_action_direction_field(entry),
            })
        })
        .collect()
}

fn json_markers(value: Option<&Value>) -> Vec<Marker> {
    let Some(val) = value else {
        return Vec::new();
    };
    records(val)
        .into_iter()
        .filter_map(|entry| {
            let cell = json_cell(entry.get("cell"))?;
            Some(Marker {
                cell,
                name: entry
                    .get("name")
                    .and_then(text)
                    .unwrap_or_default()
                    .to_owned(),
                object_type: integer(entry.get("objectType")),
                accept_action_direction: json_action_direction_field(entry),
            })
        })
        .collect()
}

fn json_npcs(value: Option<&Value>) -> Vec<Npc> {
    let Some(val) = value else {
        return Vec::new();
    };
    records(val)
        .into_iter()
        .filter_map(|entry| {
            let cell = json_cell(entry.get("cell"))?;
            let object_type = integer(entry.get("objectType"))?;
            let spawn_cell = json_cell(entry.get("spawnCell"));
            Some(Npc {
                cell,
                spawn_cell,
                name: entry
                    .get("name")
                    .and_then(text)
                    .unwrap_or_default()
                    .to_owned(),
                object_type,
                file: entry
                    .get("file")
                    .and_then(text)
                    .unwrap_or_default()
                    .to_owned(),
                entity_id: integer(entry.get("entityId")),
                message_key: nullable_text(entry.get("messageKey")),
                script_id: integer(entry.get("scriptId")),
                shop_id: integer(entry.get("shopId")),
                accept_action_direction: json_action_direction_field(entry),
            })
        })
        .collect()
}

fn json_allowed_transport(value: Option<&Value>) -> Option<Vec<TransportKind>> {
    let items = value?.as_array()?;
    let modes: Vec<TransportKind> = items
        .iter()
        .filter_map(|item| text(item).and_then(TransportKind::parse))
        .collect();
    (!modes.is_empty()).then_some(modes)
}

fn json_transport_fields(entry: &Json) -> (Option<Vec<TransportKind>>, Option<VehicleKind>) {
    let allowed_transport = json_allowed_transport(entry.get("allowedTransport"));
    let requires_vehicle = entry
        .get("requiresVehicle")
        .and_then(text)
        .and_then(VehicleKind::parse);
    (allowed_transport, requires_vehicle)
}

fn json_exits(value: Option<&Value>) -> Vec<MapExit> {
    let Some(val) = value else {
        return Vec::new();
    };
    records(val)
        .into_iter()
        .filter_map(|entry| {
            let cell = json_cell(entry.get("cell"))?;
            let to_map = integer(entry.get("toMap"))?;
            let kind = entry
                .get("kind")
                .and_then(text)
                .and_then(MapExitKind::parse)?;
            let (allowed_transport, requires_vehicle) = json_transport_fields(entry);
            let vehicle_after_exit = entry
                .get("vehicleAfterExit")
                .and_then(text)
                .and_then(VehicleKind::parse);
            let vehicle_source = (entry.get("vehicleSource").and_then(text) == Some("script"))
                .then_some(VehicleSource::Script);
            Some(MapExit {
                cell,
                name: entry
                    .get("name")
                    .and_then(text)
                    .unwrap_or_default()
                    .to_owned(),
                to_map,
                to_point: integer(entry.get("toPoint")),
                kind,
                layer: entry.get("layer").map(|v| text(v).map(str::to_owned)),
                condition: entry.get("condition").map(|v| json_conditions(Some(v))),
                allowed_transport,
                requires_vehicle,
                vehicle_after_exit,
                vehicle_source,
            })
        })
        .collect()
}

fn json_events(value: Option<&Value>) -> Vec<EventTrigger> {
    let Some(val) = value else {
        return Vec::new();
    };
    records(val)
        .into_iter()
        .map(|entry| {
            let monster_ids = entry
                .get("monsterIds")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(csv_integer_value)
                        .collect::<Vec<i64>>()
                });
            let (allowed_transport, requires_vehicle) = json_transport_fields(entry);
            EventTrigger {
                file: entry
                    .get("file")
                    .and_then(text)
                    .unwrap_or_default()
                    .to_owned(),
                name: entry
                    .get("name")
                    .and_then(text)
                    .unwrap_or_default()
                    .to_owned(),
                cell: json_cell(entry.get("cell")),
                rect: json_rect(entry.get("rect")),
                script_id: integer(entry.get("scriptId")),
                object_type: integer(entry.get("objectType")),
                entity_id: integer(entry.get("entityId")),
                solid: entry.get("solid").map(json_boolean),
                encounter_group_id: integer(entry.get("encounterGroupId")),
                monster_ids,
                layer: nullable_text(entry.get("layer")),
                condition: json_conditions(entry.get("condition")),
                inline: entry.get("inline") == Some(&Value::Bool(true)),
                allowed_transport,
                requires_vehicle,
                accept_action_direction: json_action_direction_field(entry),
            }
        })
        .collect()
}

fn json_jumps(value: Option<&Value>) -> Vec<MapJump> {
    let Some(val) = value else {
        return Vec::new();
    };
    records(val)
        .into_iter()
        .filter_map(|entry| {
            let cell = json_cell(entry.get("cell"))?;
            let land = json_cell(entry.get("land"))?;
            let kind = entry.get("kind").and_then(text).and_then(JumpKind::parse)?;
            let facing = entry
                .get("facing")
                .and_then(text)
                .and_then(JumpFacing::parse)?;
            Some(MapJump {
                cell,
                kind,
                facing,
                land,
                script: entry
                    .get("script")
                    .and_then(text)
                    .unwrap_or_default()
                    .to_owned(),
            })
        })
        .collect()
}

fn json_move_areas(value: Option<&Value>) -> Vec<MoveArea> {
    let Some(val) = value else {
        return Vec::new();
    };
    records(val)
        .into_iter()
        .filter_map(|entry| {
            let cell = json_cell(entry.get("cell"))?;
            let rect = json_rect(entry.get("rect"))?;
            Some(MoveArea {
                cell,
                rect,
                name: entry
                    .get("name")
                    .and_then(text)
                    .unwrap_or_default()
                    .to_owned(),
            })
        })
        .collect()
}

fn json_collision(value: Option<&Value>) -> Vec<CollisionLayer> {
    let Some(val) = value else {
        return Vec::new();
    };
    records(val)
        .into_iter()
        .filter_map(|entry| {
            let width = integer(entry.get("width"))?;
            let height = integer(entry.get("height"))?;
            let raw_rows = entry.get("rows")?.as_array()?;
            let rows = raw_rows
                .iter()
                .filter_map(text)
                .map(str::to_owned)
                .collect();
            Some(CollisionLayer {
                name: entry
                    .get("name")
                    .and_then(text)
                    .unwrap_or_default()
                    .to_owned(),
                width,
                height,
                rows,
            })
        })
        .collect()
}

fn json_value_layers(value: Option<&Value>) -> Vec<ValueLayer> {
    let Some(val) = value else {
        return Vec::new();
    };
    records(val)
        .into_iter()
        .filter_map(|entry| {
            let width = integer(entry.get("width"))?;
            let height = integer(entry.get("height"))?;
            let cells = entry
                .get("cells")
                .map_or(&[] as &[Value], list)
                .iter()
                .filter_map(|item| {
                    let tuple = item.as_array()?;
                    let x = integer(tuple.first())?;
                    let y = integer(tuple.get(1))?;
                    let cell_value = integer(tuple.get(2))?;
                    Some([x, y, cell_value])
                })
                .collect();
            Some(ValueLayer {
                name: entry
                    .get("name")
                    .and_then(text)
                    .unwrap_or_default()
                    .to_owned(),
                width,
                height,
                cells,
            })
        })
        .collect()
}

fn json_to_layers(value: Option<&Value>) -> Vec<ToLayer> {
    let Some(val) = value else {
        return Vec::new();
    };
    records(val)
        .into_iter()
        .filter_map(|entry| {
            let cell = json_cell(entry.get("cell"))?;
            Some(ToLayer {
                cell,
                layer: integer(entry.get("layer")),
            })
        })
        .collect()
}

fn json_unresolved(value: Option<&Value>) -> Vec<UnresolvedObject> {
    let Some(val) = value else {
        return Vec::new();
    };
    records(val)
        .into_iter()
        .map(|entry| UnresolvedObject {
            file: entry
                .get("file")
                .and_then(text)
                .unwrap_or_default()
                .to_owned(),
            object_type: integer(entry.get("objectType")),
            name: entry
                .get("name")
                .and_then(text)
                .unwrap_or_default()
                .to_owned(),
            reason: entry
                .get("reason")
                .and_then(text)
                .unwrap_or_default()
                .to_owned(),
        })
        .collect()
}

fn json_world(value: Option<&Value>) -> Option<WorldMapData> {
    let obj = value?.as_object()?;
    let width = integer(obj.get("width"))?;
    let height = integer(obj.get("height"))?;
    let mut modes = IndexMap::new();
    if let Some(raw_modes) = obj.get("modes").and_then(Value::as_object) {
        for mode in WORLD_MODES {
            let Some(rows) = raw_modes.get(mode.as_str()).and_then(Value::as_array) else {
                continue;
            };
            let strings: Vec<String> = rows.iter().filter_map(text).map(str::to_owned).collect();
            let height_matches = i64::try_from(strings.len()).ok() == Some(height);
            let width_matches = strings
                .iter()
                .all(|row| i64::try_from(row.encode_utf16().count()).ok() == Some(width));
            if !height_matches || !width_matches {
                continue;
            }
            modes.insert(mode, strings);
        }
    }
    let points = obj
        .get("points")
        .map(records)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|entry| {
            let point = integer(entry.get("point"))?;
            let cell = json_cell(entry.get("cell"))?;
            Some(WorldArrival {
                point,
                cell,
                name: entry
                    .get("name")
                    .and_then(text)
                    .unwrap_or_default()
                    .to_owned(),
            })
        })
        .collect();
    // Old exports have no terrain layer. Keep the world map usable for route data, but give the
    // fake game an explicit empty grid so `cells` reports the missing data instead of guessing.
    let terrain_rows: Vec<String> = obj
        .get("terrain")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().filter_map(text).map(str::to_owned).collect())
        .unwrap_or_default();
    let terrain = if i64::try_from(terrain_rows.len()).ok() == Some(height)
        && terrain_rows
            .iter()
            .all(|row| i64::try_from(row.split(',').count()).ok() == Some(width))
    {
        terrain_rows
    } else {
        Vec::new()
    };
    Some(WorldMapData {
        width,
        height,
        terrain,
        modes,
        points,
    })
}

fn json_world_exits(value: Option<&Value>) -> Vec<WorldExit> {
    let Some(val) = value else {
        return Vec::new();
    };
    records(val)
        .into_iter()
        .filter_map(|entry| {
            let to = integer(entry.get("to"))?;
            let point = integer(entry.get("point"))?;
            Some(WorldExit { to, point })
        })
        .collect()
}

fn json_points(value: &Value) -> Vec<GameMapPointEntry> {
    records(value)
        .into_iter()
        .filter_map(|entry| {
            let id = integer(entry.get("id")).or_else(|| integer(entry.get("point")))?;
            let cell = json_cell(entry.get("cell"))?;
            let layer = integer(entry.get("layer"));
            let direction = integer(entry.get("direction"));
            Some(GameMapPointEntry {
                id,
                cell,
                layer,
                direction,
            })
        })
        .collect()
}

fn json_solids(value: &Value) -> Vec<MapSolid> {
    records(value)
        .into_iter()
        .filter_map(|entry| {
            let cell = json_cell(entry.get("cell"))?;
            let name = entry.get("name").and_then(text)?.to_owned();
            let object_type = integer(entry.get("objectType"));
            // Mirrors TS `...(condition === null ? {} : { condition })`: null condition is omitted.
            let condition = json_conditions(entry.get("condition")).map(Some);
            Some(MapSolid {
                entity_id: integer(entry.get("entityId")),
                cell,
                name,
                object_type,
                script_id: integer(entry.get("scriptId")),
                file: entry
                    .get("file")
                    .and_then(text)
                    .unwrap_or_default()
                    .to_owned(),
                layer: nullable_text(entry.get("layer")),
                condition,
                accept_action_direction: json_action_direction_field(entry),
            })
        })
        .collect()
}

fn json_switch_reference(value: Option<&Value>) -> Option<MapSwitchReference> {
    let obj = value?.as_object()?;
    let entity_id = integer(obj.get("entityId"))?;
    let cell = json_cell(obj.get("cell"))?;
    let file = obj.get("file").and_then(text)?.to_owned();
    Some(MapSwitchReference {
        entity_id,
        file,
        cell,
        name: obj
            .get("name")
            .and_then(text)
            .unwrap_or_default()
            .to_owned(),
    })
}

fn json_door_switches(value: &Value) -> Vec<MapDoorSwitch> {
    records(value)
        .into_iter()
        .filter_map(|entry| {
            let door_obj = entry.get("door")?.as_object()?;
            let door_cell = json_cell(door_obj.get("cell"))?;
            let door_name = door_obj.get("name").and_then(text)?.to_owned();
            let script_id = integer(entry.get("scriptId"))?;
            let script_name = entry.get("scriptName").and_then(text)?.to_owned();
            Some(MapDoorSwitch {
                door: MapSolidReference {
                    entity_id: integer(door_obj.get("entityId")),
                    cell: door_cell,
                    name: door_name,
                },
                switch: json_switch_reference(entry.get("switch")),
                script_id,
                script_name,
                is_self: entry.get("self") == Some(&Value::Bool(true)),
            })
        })
        .collect()
}

/// Narrows an untyped JSON document into a [`GameMapFile`], matching `parseGameMapFile` in
/// `src/data/export/types.ts`.
pub fn parse_game_map_file(value: &Value) -> Option<GameMapFile> {
    let obj = value.as_object()?;
    let id = integer(obj.get("id"))?;
    if id <= 0 {
        return None;
    }
    let world = json_world(obj.get("world"));
    Some(GameMapFile {
        id,
        name: obj
            .get("name")
            .and_then(text)
            .unwrap_or_default()
            .to_owned(),
        title: json_title(obj.get("title")),
        package_name: obj
            .get("packageName")
            .and_then(text)
            .unwrap_or_default()
            .to_owned(),
        asset_name: obj
            .get("assetName")
            .and_then(text)
            .unwrap_or_default()
            .to_owned(),
        title_key: nullable_text(obj.get("titleKey")),
        area_id: integer(obj.get("areaId")),
        save_available: obj.get("saveAvailable").and_then(Value::as_bool),
        required_steps_min: Some(integer(obj.get("requiredStepsMin"))),
        required_steps_max: Some(integer(obj.get("requiredStepsMax"))),
        subtract_steps: Some(integer(obj.get("subtractSteps"))),
        width: integer(obj.get("width")),
        height: integer(obj.get("height")),
        chests: json_chests(obj.get("chests")),
        exits: json_exits(obj.get("exits")),
        events: json_events(obj.get("events")),
        jumps: json_jumps(obj.get("jumps")),
        npcs: json_npcs(obj.get("npcs")),
        hidden_items: json_hidden_items(obj.get("hiddenItems")),
        hidden_item_skipped: integer(obj.get("hiddenItemSkipped")).unwrap_or(0),
        save_points: json_markers(obj.get("savePoints")),
        restore_points: json_markers(obj.get("restorePoints")),
        move_areas: json_move_areas(obj.get("moveAreas")),
        collision: json_collision(obj.get("collision")),
        damage: json_value_layers(obj.get("damage")),
        hidden_passages: json_value_layers(obj.get("hiddenPassages")),
        to_layers: json_to_layers(obj.get("toLayers")),
        unresolved: json_unresolved(obj.get("unresolved")),
        solids: obj.get("solids").filter(|v| v.is_array()).map(json_solids),
        doors: obj
            .get("doors")
            .filter(|v| v.is_array())
            .map(json_door_switches),
        world,
        world_exits: json_world_exits(obj.get("worldExits")),
        points: obj.get("points").filter(|v| v.is_array()).map(json_points),
    })
}

fn json_restores(value: Option<&Value>) -> Option<ItemRestores> {
    let obj = value?.as_object()?;
    let hp = integer(obj.get("hp"));
    let mp = integer(obj.get("mp"));
    let hp_percent = obj.get("hpPercent").and_then(num);
    let mp_percent = obj.get("mpPercent").and_then(num);
    let full_hp = (obj.get("fullHp") == Some(&Value::Bool(true))).then_some(true);
    let full_mp = (obj.get("fullMp") == Some(&Value::Bool(true))).then_some(true);
    if hp.is_none()
        && mp.is_none()
        && hp_percent.is_none()
        && mp_percent.is_none()
        && full_hp.is_none()
        && full_mp.is_none()
    {
        return None;
    }
    Some(ItemRestores {
        hp,
        mp,
        hp_percent,
        mp_percent,
        full_hp,
        full_mp,
    })
}

fn json_revive(value: Option<&Value>) -> Option<ItemRevive> {
    let obj = value?.as_object()?;
    let hp = integer(obj.get("hp"));
    let hp_percent = obj.get("hpPercent").and_then(num);
    let full_hp = (obj.get("fullHp") == Some(&Value::Bool(true))).then_some(true);
    if hp.is_none() && hp_percent.is_none() && full_hp.is_none() {
        return None;
    }
    Some(ItemRevive {
        hp,
        hp_percent,
        full_hp,
    })
}

fn string_array(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(text).map(str::to_owned).collect())
        .unwrap_or_default()
}

fn json_item(value: &Value, fallback_id: i64) -> Option<GameItem> {
    let obj = value.as_object()?;
    let id = integer(obj.get("id")).unwrap_or(fallback_id);
    if id <= 0 {
        return None;
    }
    let raw_kind = obj.get("kind").and_then(text).unwrap_or("other");
    let kind = ItemKind::parse(raw_kind).unwrap_or(ItemKind::Other);
    Some(GameItem {
        id,
        kind,
        type_id: integer(obj.get("typeId")),
        type_value: integer(obj.get("typeValue")),
        name_key: nullable_text(obj.get("nameKey")),
        names: json_title(obj.get("names")).unwrap_or(TrilingualNames {
            ja: None,
            en: None,
            zhc: None,
        }),
        restores: Some(json_restores(obj.get("restores"))),
        revive: Some(json_revive(obj.get("revive"))),
        cures: Some(string_array(obj.get("cures"))),
    })
}

/// Returns `Some(n)` when `key` is an ECMAScript array index (`0 <= n < 2^32 - 1` in canonical
/// decimal form without leading zeros), matching ECMA-262 `OrdinaryOwnPropertyKeys` ordering.
fn js_array_index(key: &str) -> Option<u32> {
    let parsed = key.parse::<u32>().ok()?;
    if parsed == u32::MAX {
        return None;
    }
    (parsed.to_string() == key).then_some(parsed)
}

/// Narrows an untyped `items.json` object into [`GameItem`] entries, matching `parseGameItems`
/// in `src/data/export/types.ts` (including JS numeric-index key ordering).
pub fn parse_game_items(value: &Value) -> Vec<GameItem> {
    let Some(obj) = value.as_object() else {
        return Vec::new();
    };
    let mut numeric_entries: Vec<(u32, &str, &Value)> = Vec::new();
    let mut other_entries: Vec<(&str, &Value)> = Vec::new();
    for (key, entry) in obj {
        if let Some(index) = js_array_index(key) {
            numeric_entries.push((index, key.as_str(), entry));
        } else {
            other_entries.push((key.as_str(), entry));
        }
    }
    numeric_entries.sort_by_key(|&(index, _, _)| index);

    let mut items = Vec::with_capacity(obj.len());
    for (_, key, entry) in numeric_entries {
        let fallback_id = super::csv::csv_integer_str(key).unwrap_or(0);
        if let Some(item) = json_item(entry, fallback_id) {
            items.push(item);
        }
    }
    for (key, entry) in other_entries {
        let fallback_id = super::csv::csv_integer_str(key).unwrap_or(0);
        if let Some(item) = json_item(entry, fallback_id) {
            items.push(item);
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use std::fmt::Debug;
    use std::fs;
    use std::path::PathBuf;

    use serde::Serialize;
    use serde::de::DeserializeOwned;
    use serde_json::{Value, json};

    use super::{
        CellRect, CollisionLayer, ContentEntry, EncounterAreaFootResource,
        EncounterAreaGridResource, EncounterAreaResource, EntityCondition, EntityParse,
        EventTrigger, GameHiddenItem, GameItem, GameMapChest, GameMapFile, GameMapNpc,
        GameMapPoint, GameMapPointEntry, InlineEventLayer, InlineScript, ItemKind, ItemRestores,
        ItemRevive, JumpFacing, JumpKind, JumpSkip, MapDoorSwitch, MapExit, MapExitKind,
        MapFileSet, MapJump, MapResource, MapSolid, MapSolidReference, MapSwitchReference, Marker,
        MonsterPartyResource, MonsterResource, MonsterReward, MonsterSetResource, MonsterSetSlot,
        MoveArea, NamedJsonFile, Npc, ParsedMap, TRANSPORT_KINDS, ToLayer, TransportKind,
        TrilingualNames, UnresolvedObject, VEHICLE_KINDS, ValueLayer, VehicleKind, VehicleSource,
        WorldArrival, WorldEncounterArea, WorldEncounterAreaResource, WorldEncounterExport,
        WorldEncounterFoot, WorldEncounterGrid, WorldEncounterGridResource, WorldEncounterGroup,
        WorldEncounterMap, WorldEncounterMapResource, WorldEncounters, WorldExit, WorldMapData,
        WorldMode, is_transport_kind, is_transport_kind_value, is_vehicle_kind,
        is_vehicle_kind_value, parse_game_items, parse_game_map_file,
    };

    fn assert_json_round_trip<T>(sample: Value) -> T
    where
        T: Serialize + DeserializeOwned + PartialEq + Debug,
    {
        let decoded: T =
            serde_json::from_value(sample.clone()).expect("TS-style JSON must deserialize cleanly");
        let encoded = serde_json::to_value(&decoded).expect("Rust value must serialize cleanly");
        assert_eq!(encoded, sample);
        let redecoded: T =
            serde_json::from_value(encoded).expect("re-serialized JSON must deserialize");
        assert_eq!(redecoded, decoded);
        decoded
    }

    fn query_fixture_path(relative: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("data")
            .join("query")
            .join("knowledge")
            .join("ff1")
            .join("files")
            .join(relative)
    }

    #[test]
    fn enum_variants_and_type_guards_match_ts_wire_values() {
        for (variant, wire) in [
            (ItemKind::Item, "item"),
            (ItemKind::Weapon, "weapon"),
            (ItemKind::Armor, "armor"),
            (ItemKind::Magic, "magic"),
            (ItemKind::Command, "command"),
            (ItemKind::Gil, "gil"),
            (ItemKind::Other, "other"),
        ] {
            assert_eq!(assert_json_round_trip::<ItemKind>(json!(wire)), variant);
            assert_eq!(ItemKind::parse(wire), Some(variant));
            assert_eq!(variant.as_str(), wire);
        }

        for (variant, wire) in [
            (WorldMode::Walk, "walk"),
            (WorldMode::Chocobo, "chocobo"),
            (WorldMode::BlackChocobo, "blackChocobo"),
            (WorldMode::Ship, "ship"),
            (WorldMode::Drake, "drake"),
            (WorldMode::Airship, "airship"),
            (WorldMode::Submarine, "submarine"),
        ] {
            assert_eq!(assert_json_round_trip::<WorldMode>(json!(wire)), variant);
            assert_eq!(variant.as_str(), wire);
        }

        assert_eq!(VEHICLE_KINDS.len(), 7);
        for variant in VEHICLE_KINDS {
            let wire = variant.as_str();
            assert_eq!(assert_json_round_trip::<VehicleKind>(json!(wire)), variant);
            assert!(is_vehicle_kind(wire));
            assert!(is_vehicle_kind_value(&json!(wire)));
            let as_transport: TransportKind = variant.into();
            assert_eq!(as_transport.as_vehicle_kind(), Some(variant));
        }
        assert!(!is_vehicle_kind("walk"));
        assert!(!is_vehicle_kind_value(&json!(1)));

        assert_eq!(TRANSPORT_KINDS.len(), 8);
        assert_eq!(TransportKind::Walk.as_vehicle_kind(), None);
        for variant in TRANSPORT_KINDS {
            let wire = variant.as_str();
            assert_eq!(
                assert_json_round_trip::<TransportKind>(json!(wire)),
                variant
            );
            assert!(is_transport_kind(wire));
            assert!(is_transport_kind_value(&json!(wire)));
        }
        assert!(!is_transport_kind("boat"));
        assert!(!is_transport_kind_value(&json!(null)));

        assert_eq!(
            assert_json_round_trip::<JumpKind>(json!("step")),
            JumpKind::Step
        );
        assert_eq!(
            assert_json_round_trip::<JumpKind>(json!("touch")),
            JumpKind::Touch
        );

        for (facing, wire) in [
            (JumpFacing::Up, "Up"),
            (JumpFacing::Right, "Right"),
            (JumpFacing::Down, "Down"),
            (JumpFacing::Left, "Left"),
        ] {
            assert_eq!(assert_json_round_trip::<JumpFacing>(json!(wire)), facing);
        }

        assert_eq!(
            assert_json_round_trip::<MapExitKind>(json!("goto")),
            MapExitKind::Goto
        );
        assert_eq!(
            assert_json_round_trip::<MapExitKind>(json!("world")),
            MapExitKind::World
        );
        assert_eq!(
            assert_json_round_trip::<MapExitKind>(json!("event")),
            MapExitKind::Event
        );
        assert_eq!(
            assert_json_round_trip::<VehicleSource>(json!("script")),
            VehicleSource::Script
        );
    }

    #[test]
    fn basic_and_item_types_round_trip_ts_json() {
        assert_json_round_trip::<TrilingualNames>(json!({
            "ja": "テスト剣",
            "en": "Test Sword",
            "zhc": null
        }));

        assert_json_round_trip::<MapResource>(json!({
            "id": 7,
            "name": "Map_70001",
            "assetName": "map_70001",
            "packageName": "Map_70001",
            "titleKey": "MAP_TEST",
            "areaId": 3,
            "saveAvailable": true,
            "monsterSetId": null,
            "encountAreaGridId": 0,
            "requiredStepsMin": null,
            "requiredStepsMax": 150,
            "subtractSteps": 5
        }));
        assert_json_round_trip::<MapResource>(json!({
            "id": 8,
            "name": "Map_Legacy",
            "assetName": "map_legacy",
            "packageName": "Map_Legacy",
            "titleKey": null,
            "areaId": null,
            "saveAvailable": null,
            "monsterSetId": null,
            "encountAreaGridId": null
        }));

        assert_json_round_trip::<ContentEntry>(json!({
            "id": 101,
            "nameKey": "ITEM_TEST_SWORD",
            "typeId": 2,
            "typeValue": 12,
            "kind": "weapon"
        }));

        let restores: ItemRestores = assert_json_round_trip(json!({
            "hp": 50,
            "hpPercent": 25,
            "mpPercent": 6.25,
            "fullMp": true
        }));
        // Whole floats must serialize without `.0` matching JS JSON.stringify.
        assert_eq!(
            serde_json::to_string(&restores).expect("serialize"),
            r#"{"hp":50,"hpPercent":25,"mpPercent":6.25,"fullMp":true}"#
        );

        let revive: ItemRevive = assert_json_round_trip(json!({
            "hpPercent": 12.5,
            "fullHp": true
        }));
        assert_eq!(revive.hp, None);

        // Old item JSON without optional restores/revive/cures.
        assert_json_round_trip::<GameItem>(json!({
            "id": 10,
            "kind": "item",
            "typeId": 1,
            "typeValue": 1,
            "nameKey": "MSG_TEST_ITEM_10",
            "names": { "ja": "ポーション", "en": "Potion", "zhc": "治疗剂" }
        }));
        // New item JSON with explicit nulls and cures array.
        assert_json_round_trip::<GameItem>(json!({
            "id": 11,
            "kind": "item",
            "typeId": 1,
            "typeValue": 2,
            "nameKey": "MSG_TEST_ITEM_11",
            "names": { "ja": "万能薬", "en": "Remedy", "zhc": "万能药" },
            "restores": { "hp": 100 },
            "revive": null,
            "cures": ["毒", "失明"]
        }));
    }

    #[test]
    fn map_entity_door_layer_and_world_types_round_trip_ts_json() {
        assert_json_round_trip::<GameMapChest>(json!({
            "cell": [2, 2],
            "name": "测试宝箱",
            "contentId": 101,
            "contentNum": 1,
            "flagId": 500,
            "hidden": false,
            "acceptActionDirection": 2
        }));
        assert_json_round_trip::<GameMapChest>(json!({
            "cell": [3, 2],
            "name": "无方向宝箱",
            "contentId": 102,
            "contentNum": null,
            "flagId": null,
            "hidden": true
        }));
        assert_json_round_trip::<GameMapChest>(json!({
            "cell": [4, 2],
            "name": "未知方向宝箱",
            "contentId": 103,
            "contentNum": 1,
            "flagId": 501,
            "hidden": false,
            "acceptActionDirection": null
        }));

        assert_json_round_trip::<GameHiddenItem>(json!({
            "cell": [3, 1],
            "contentId": 102,
            "contentNum": 2,
            "flagId": null,
            "script": "sc_test_item",
            "acceptActionDirection": 4
        }));
        assert_json_round_trip::<GameMapNpc>(json!({
            "cell": [5, 5],
            "name": "测试店员",
            "shopId": 100
        }));
        assert_json_round_trip::<GameMapPoint>(json!({
            "cell": [1, 1],
            "name": "入口"
        }));
        assert_json_round_trip::<CellRect>(json!({
            "x1": 1,
            "y1": 2,
            "x2": 3,
            "y2": 4
        }));

        assert_json_round_trip::<EntityCondition>(json!({
            "flag": "ScenarioFlag1",
            "index": 2,
            "value": 1
        }));
        assert_json_round_trip::<MapSolid>(json!({
            "entityId": 11,
            "cell": [6, 4],
            "name": "铁门",
            "objectType": 5,
            "scriptId": 88,
            "file": "entity_default.json",
            "layer": null,
            "condition": [{ "flag": "ScenarioFlag1", "index": 1, "value": 0 }],
            "acceptActionDirection": 4
        }));
        assert_json_round_trip::<MapSolid>(json!({
            "entityId": null,
            "cell": [6, 5],
            "name": "旧门",
            "objectType": null,
            "scriptId": null,
            "file": "ev_e_01.json",
            "layer": "ev_e_01",
            "condition": null
        }));
        assert_json_round_trip::<MapSolidReference>(json!({
            "entityId": 11,
            "cell": [6, 4],
            "name": "铁门"
        }));
        assert_json_round_trip::<MapSwitchReference>(json!({
            "entityId": 12,
            "file": "entity_default.json",
            "cell": [5, 4],
            "name": "拉杆"
        }));
        let door: MapDoorSwitch = assert_json_round_trip(json!({
            "door": { "entityId": 11, "cell": [6, 4], "name": "铁门" },
            "switch": { "entityId": 12, "file": "entity_default.json", "cell": [5, 4], "name": "拉杆" },
            "scriptId": 88,
            "scriptName": "sc_open_door",
            "self": false
        }));
        assert!(!door.is_self);
        assert_json_round_trip::<MapDoorSwitch>(json!({
            "door": { "entityId": 11, "cell": [6, 4], "name": "铁门" },
            "switch": null,
            "scriptId": 89,
            "scriptName": "sc_ambiguous",
            "self": true
        }));

        assert_json_round_trip::<CollisionLayer>(json!({
            "name": "GroundCollision",
            "width": 3,
            "height": 2,
            "rows": ["000", "010"]
        }));
        assert_json_round_trip::<ValueLayer>(json!({
            "name": "Damage",
            "width": 10,
            "height": 5,
            "cells": [[2, 3, 2]]
        }));
        assert_json_round_trip::<WorldArrival>(json!({
            "point": 5,
            "cell": [1, 1],
            "name": "5:测试落脚点"
        }));
        let world_raw = r#"{"width":3,"height":2,"terrain":["5,17,6","6,5,17"],"modes":{"walk":["101","110"],"blackChocobo":["111","111"],"ship":["010","001"]},"points":[{"point":5,"cell":[1,1],"name":"5:测试落脚点"}]}"#;
        let world: WorldMapData =
            serde_json::from_str(world_raw).expect("deserialize WorldMapData from JSON string");
        let mode_keys: Vec<WorldMode> = world.modes.keys().copied().collect();
        assert_eq!(
            mode_keys,
            vec![WorldMode::Walk, WorldMode::BlackChocobo, WorldMode::Ship]
        );
        assert_eq!(serde_json::to_string(&world).expect("serialize"), world_raw);
        assert_json_round_trip::<WorldMapData>(
            serde_json::from_str(world_raw).expect("valid JSON value"),
        );
        assert_json_round_trip::<WorldExit>(json!({ "to": 1, "point": 5 }));

        assert_json_round_trip::<MapExit>(json!({
            "cell": [5, 2],
            "name": "测试出口",
            "toMap": 12,
            "toPoint": null,
            "kind": "event",
            "layer": "ev_e_9101",
            "condition": null,
            "allowedTransport": ["walk", "chocobo"],
            "requiresVehicle": "ship",
            "vehicleAfterExit": "airship",
            "vehicleSource": "script"
        }));
        assert_json_round_trip::<MapExit>(json!({
            "cell": [5, 2],
            "name": "普通门",
            "toMap": 2,
            "toPoint": 7,
            "kind": "goto"
        }));

        assert_json_round_trip::<EventTrigger>(json!({
            "file": "ev_e_9001.json",
            "name": "sc_test:Boss",
            "cell": [4, 2],
            "rect": { "x1": 4, "y1": 2, "x2": 4, "y2": 2 },
            "scriptId": 33,
            "objectType": 10,
            "entityId": 3,
            "solid": true,
            "encounterGroupId": 800,
            "monsterIds": [71, 72],
            "layer": "ev_e_9001",
            "condition": [{ "flag": "ScenarioFlagTest", "index": 4, "value": 1 }],
            "inline": false,
            "allowedTransport": ["ship"],
            "requiresVehicle": "ship",
            "acceptActionDirection": 1
        }));
        assert_json_round_trip::<EventTrigger>(json!({
            "file": "ev_e_9002.json",
            "name": "sc_test:踩格",
            "cell": null,
            "rect": null,
            "scriptId": null,
            "objectType": 2,
            "entityId": null,
            "solid": null,
            "encounterGroupId": null,
            "monsterIds": null,
            "layer": null,
            "condition": null,
            "inline": true
        }));

        assert_json_round_trip::<Npc>(json!({
            "cell": [4, 5],
            "spawnCell": [-2, 2],
            "name": "测试坐骑",
            "objectType": 6,
            "file": "ev_test.json",
            "entityId": 12,
            "messageKey": null,
            "scriptId": 14,
            "shopId": null,
            "acceptActionDirection": 15
        }));
        assert_json_round_trip::<Marker>(json!({
            "cell": [0, 1],
            "name": "存档点",
            "objectType": 14,
            "acceptActionDirection": null
        }));
        assert_json_round_trip::<MoveArea>(json!({
            "cell": [6, 2],
            "rect": { "x1": 6, "y1": 2, "x2": 7, "y2": 3 },
            "name": "移动区"
        }));
        assert_json_round_trip::<UnresolvedObject>(json!({
            "file": "entity_default.json",
            "objectType": null,
            "name": "未知物件",
            "reason": "缺少 object_type"
        }));
        assert_json_round_trip::<ToLayer>(json!({ "cell": [6, 1], "layer": 2 }));
        assert_json_round_trip::<MapJump>(json!({
            "cell": [2, 3],
            "kind": "step",
            "facing": "Right",
            "land": [4, 3],
            "script": "sc_jump_1"
        }));
        assert_json_round_trip::<JumpSkip>(json!({
            "cell": [2, 3],
            "name": "跳过跳石",
            "scriptId": 99,
            "reason": "落点不明"
        }));
        assert_json_round_trip::<GameMapPointEntry>(json!({
            "id": 3,
            "cell": [4, 5],
            "layer": 1,
            "direction": 4
        }));
        assert_json_round_trip::<GameMapPointEntry>(json!({
            "id": 4,
            "cell": [1, 2]
        }));
    }

    #[test]
    fn aggregate_map_and_encounter_types_round_trip_ts_json() {
        assert_json_round_trip::<EntityParse>(json!({
            "chests": [],
            "exits": [],
            "points": [{ "id": 1, "cell": [2, 2] }],
            "toLayers": [{ "cell": [3, 3], "layer": 1 }],
            "npcs": [],
            "savePoints": [],
            "restorePoints": [],
            "moveAreas": [],
            "unresolved": []
        }));

        assert_json_round_trip::<ParsedMap>(json!({
            "map": {
                "id": 7,
                "name": "Map_70001",
                "assetName": "map_70001",
                "packageName": "Map_70001",
                "titleKey": "MAP_TEST",
                "areaId": 3,
                "saveAvailable": true,
                "monsterSetId": null,
                "encountAreaGridId": null,
                "requiredStepsMin": null,
                "requiredStepsMax": null,
                "subtractSteps": null
            },
            "chests": [],
            "exits": [],
            "points": [],
            "toLayers": [],
            "npcs": [],
            "savePoints": [],
            "restorePoints": [],
            "moveAreas": [],
            "unresolved": [],
            "events": [],
            "hiddenItems": [],
            "hiddenItemSkipped": 0,
            "width": 10,
            "height": 5,
            "jumps": [],
            "jumpSkipped": [],
            "collision": [],
            "damage": [],
            "hiddenPassages": [],
            "worldExits": [{ "to": 1, "point": 5 }]
        }));

        assert_json_round_trip::<InlineScript>(json!({
            "name": "sc_inline",
            "value": { "Mnemonics": [] }
        }));
        assert_json_round_trip::<InlineEventLayer>(json!({
            "name": "ev_inline",
            "value": { "layers": [] }
        }));
        assert_json_round_trip::<NamedJsonFile>(json!({
            "file": "sc_test.json",
            "value": { "ok": true }
        }));

        let file_set: MapFileSet = assert_json_round_trip(json!({
            "map": {
                "id": 1,
                "name": "Map_10090",
                "assetName": "map_10090",
                "packageName": "Map_10090",
                "titleKey": null,
                "areaId": 0,
                "saveAvailable": true,
                "monsterSetId": null,
                "encountAreaGridId": 1
            },
            "entity": { "layers": [] },
            "treasureTypes": { "500": 1, "501": 2 },
            "collision": null,
            "damage": null,
            "hiddenPassage": null,
            "events": [{ "file": "ev_e_1.json", "value": {} }],
            "inlineEvents": [{ "name": "ev_inline", "value": {} }],
            "attribute": null,
            "scripts": [],
            "jumpScripts": [],
            "scriptNames": { "901": "sc_test_item" },
            "monsterParties": { "800": [71, 72] },
            "packageScripts": [{ "name": "sc_pkg", "value": {} }],
            "transportationGroups": { "1": [5, 6], "2": [17] },
            "transportationKinds": { "1": "walk", "2": "ship" },
            "worldIds": [1, 2]
        }));
        assert_eq!(file_set.attribute, Some(Value::Null));

        assert_json_round_trip::<MonsterSetSlot>(json!({ "partyId": 40, "rate": 5 }));
        assert_json_round_trip::<MonsterSetResource>(json!({
            "id": 3,
            "slots": [
                { "partyId": 40, "rate": 5 },
                { "partyId": 41, "rate": null }
            ]
        }));
        assert_json_round_trip::<MonsterPartyResource>(json!({
            "id": 800,
            "monsterIds": [71, 72],
            "getAp": 4
        }));
        assert_json_round_trip::<MonsterResource>(json!({
            "id": 72,
            "nameKey": "MONSTER_TEST_B",
            "boss": true
        }));
        assert_json_round_trip::<MonsterReward>(json!({
            "exp": 12,
            "gil": 8,
            "abp": null
        }));
        assert_json_round_trip::<EncounterAreaFootResource>(json!({
            "foot": 1,
            "monsterSetId": 30
        }));
        assert_json_round_trip::<EncounterAreaResource>(json!({
            "id": 9,
            "gridNumber": 4,
            "feet": [{ "foot": 1, "monsterSetId": 30 }]
        }));
        assert_json_round_trip::<EncounterAreaGridResource>(json!({
            "id": 4,
            "width": 8,
            "height": 6,
            "baseNumber": 100,
            "xStartPoint": 2,
            "yStartPoint": 3
        }));

        assert_json_round_trip::<WorldEncounterGroup>(json!({
            "partyId": 40,
            "weight": 5,
            "monsterIds": [71, 72]
        }));
        assert_json_round_trip::<WorldEncounterFoot>(json!({
            "foot": 1,
            "monsterSetId": 30,
            "groups": [{ "partyId": 40, "weight": 5, "monsterIds": [71, 72] }]
        }));
        assert_json_round_trip::<WorldEncounterArea>(json!({
            "id": 9,
            "gridNumber": 4,
            "feet": [{
                "foot": 1,
                "monsterSetId": 30,
                "groups": [{ "partyId": 40, "weight": 5, "monsterIds": [71, 72] }]
            }]
        }));
        assert_json_round_trip::<WorldEncounterGrid>(json!({
            "id": 1,
            "width": 2,
            "height": 2,
            "cells": [4, 4, 5, 5]
        }));
        assert_json_round_trip::<WorldEncounterMap>(json!({
            "mapId": 1,
            "gridId": 1,
            "width": 2,
            "height": 2,
            "feet": [1, 2, 0, 3],
            "nonEncountAreas": [{ "x1": 0, "y1": 0, "x2": 1, "y2": 0 }]
        }));
        assert_json_round_trip::<WorldEncounters>(json!({
            "maps": {
                "1": {
                    "mapId": 1,
                    "gridId": 1,
                    "width": 2,
                    "height": 1,
                    "feet": [1, 0],
                    "nonEncountAreas": []
                }
            },
            "grids": {
                "1": { "id": 1, "width": 2, "height": 1, "cells": [4, 4] }
            },
            "areas": {
                "4": { "id": 9, "gridNumber": 4, "feet": [] }
            }
        }));
        assert_json_round_trip::<WorldEncounterGridResource>(json!({
            "id": 1,
            "width": 2,
            "height": 2,
            "rows": ["4,4", "5,5"]
        }));
        assert_json_round_trip::<WorldEncounterMapResource>(json!({
            "mapId": 1,
            "gridId": 1,
            "width": 2,
            "height": 2,
            "feet": ["1,2", "0,3"],
            "nonEncountAreas": [{ "x1": 0, "y1": 0, "x2": 1, "y2": 0 }]
        }));
        assert_json_round_trip::<WorldEncounterAreaResource>(json!({
            "id": 9,
            "gridNumber": 4,
            "feet": []
        }));
        assert_json_round_trip::<WorldEncounterExport>(json!({
            "game": "ff5",
            "grids": [{ "id": 1, "width": 2, "height": 1, "rows": ["4,4"] }],
            "maps": [{
                "mapId": 1,
                "gridId": 1,
                "width": 2,
                "height": 1,
                "feet": ["1,0"],
                "nonEncountAreas": []
            }],
            "areas": [{ "id": 9, "gridNumber": 4, "feet": [] }]
        }));
    }

    #[test]
    fn exported_map_json_reader_keeps_known_action_direction_and_null_for_unknown() {
        let map = parse_game_map_file(&json!({
            "id": 10,
            "name": "Map_Test",
            "events": [
                {
                    "file": "ev_e_test.json",
                    "name": "sc_test:事件",
                    "cell": [2, 2],
                    "scriptId": 33,
                    "objectType": 5,
                    "entityId": 1,
                    "acceptActionDirection": 4,
                    "encounterGroupId": null,
                    "monsterIds": null,
                    "layer": null,
                    "condition": null,
                    "inline": false
                },
                {
                    "file": "ev_e_test.json",
                    "name": "sc_test:未知",
                    "cell": [3, 2],
                    "scriptId": 34,
                    "objectType": 5,
                    "entityId": 2,
                    "acceptActionDirection": 0,
                    "encounterGroupId": null,
                    "monsterIds": null,
                    "layer": null,
                    "condition": null,
                    "inline": false
                }
            ],
            "chests": [],
            "exits": [],
            "jumps": [],
            "npcs": [
                {
                    "cell": [4, 2],
                    "name": "店员",
                    "objectType": 17,
                    "entityId": 3,
                    "acceptActionDirection": 8
                }
            ],
            "hiddenItems": [],
            "savePoints": [],
            "restorePoints": [],
            "moveAreas": [],
            "collision": [],
            "damage": [],
            "hiddenPassages": [],
            "toLayers": [],
            "unresolved": [],
            "worldExits": []
        }))
        .expect("map should parse");

        assert_eq!(map.events[0].accept_action_direction, Some(Some(4)));
        assert_eq!(map.events[1].accept_action_direction, Some(None));
        assert_eq!(map.npcs[0].accept_action_direction, Some(Some(8)));
    }

    #[test]
    fn unknown_map_reader_preserves_complete_export_and_rejects_invalid_id() {
        let map = parse_game_map_file(&json!({
            "id": 7,
            "name": "Map_70001",
            "title": null,
            "packageName": "Map_70001",
            "assetName": "map_70001",
            "titleKey": "MAP_TEST",
            "areaId": 3,
            "saveAvailable": true,
            "width": 10,
            "height": 5,
            "chests": [],
            "exits": [],
            "events": [],
            "jumps": [],
            "npcs": [],
            "hiddenItems": [],
            "hiddenItemSkipped": 0,
            "savePoints": [],
            "restorePoints": [],
            "moveAreas": [],
            "collision": [{
                "name": "GroundCollision",
                "width": 10,
                "height": 5,
                "rows": [
                    "0000000000",
                    "0000000000",
                    "0000000000",
                    "0000000000",
                    "0000000000"
                ]
            }],
            "damage": [],
            "hiddenPassages": [],
            "toLayers": [{ "cell": [6, 1], "layer": 2 }],
            "unresolved": []
        }))
        .expect("valid map must parse");

        assert_eq!(map.id, 7);
        assert_eq!(map.to_layers[0].layer, Some(2));
        assert_eq!(map.collision[0].rows.len(), 5);
        assert_eq!(map.required_steps_min, Some(None));
        assert_eq!(map.solids, None);
        assert_eq!(map.doors, None);
        assert_eq!(map.points, None);

        assert_eq!(parse_game_map_file(&json!({ "id": "bad" })), None);
        assert_eq!(parse_game_map_file(&json!({ "id": 0 })), None);
        assert_eq!(parse_game_map_file(&json!(null)), None);
    }

    #[test]
    fn parse_game_map_file_matches_ts_edge_cases_and_quirks() {
        let raw = json!({
            "id": "12",
            "name": "Map_Edge",
            "exits": [
                {
                    "cell": [1, 2],
                    "name": "有层无条件",
                    "toMap": 3,
                    "toPoint": null,
                    "kind": "event",
                    "layer": null,
                    "condition": [123, { "flag": "F", "index": 1, "value": 1 }],
                    "allowedTransport": ["walk", "invalid"],
                    "vehicleAfterExit": "airship",
                    "vehicleSource": "script"
                },
                {
                    "cell": [2, 2],
                    "name": "坏类型",
                    "toMap": 3,
                    "kind": "unknown"
                }
            ],
            "solids": [
                {
                    "entityId": 10,
                    "cell": [3, 3],
                    "name": "门",
                    "objectType": 5,
                    "scriptId": 1,
                    "file": "entity_default.json",
                    "layer": null,
                    "condition": null
                }
            ],
            "doors": [
                {
                    "door": { "entityId": 10, "cell": [3, 3], "name": "门" },
                    "switch": null,
                    "scriptId": 1,
                    "scriptName": "sc_door",
                    "self": true
                }
            ],
            "points": [
                { "point": 9, "cell": [5, 6] }
            ],
            "world": {
                "width": 2,
                "height": 1,
                "terrain": ["1,2"],
                "modes": {
                    "ship": ["01"],
                    "walk": ["10"],
                    "airship": ["too_long"]
                },
                "points": [{ "point": 1, "cell": [0, 0], "name": "起点" }]
            }
        });
        let map = parse_game_map_file(&raw).expect("edge map parses");
        assert_eq!(map.id, 12);
        assert_eq!(map.exits.len(), 1);
        assert_eq!(map.exits[0].layer, Some(None));
        assert_eq!(
            map.exits[0].condition,
            Some(Some(vec![EntityCondition {
                flag: "F".to_owned(),
                index: 1,
                value: 1
            }]))
        );
        assert_eq!(
            map.exits[0].allowed_transport,
            Some(vec![TransportKind::Walk])
        );
        assert_eq!(map.exits[0].vehicle_after_exit, Some(VehicleKind::Airship));
        assert_eq!(map.exits[0].vehicle_source, Some(VehicleSource::Script));

        // `jsonSolids` omits `condition` when `jsonConditions` returns null.
        let solids = map.solids.as_ref().expect("solids present");
        assert_eq!(solids[0].condition, None);

        // `jsonPoints` falls back to `entry.point` when `entry.id` is absent.
        let points = map.points.as_ref().expect("points present");
        assert_eq!(points[0].id, 9);

        // `jsonWorld` preserves WORLD_MODES order (`walk` before `ship`) and drops mismatched width.
        let world = map.world.as_ref().expect("world present");
        let mode_keys: Vec<WorldMode> = world.modes.keys().copied().collect();
        assert_eq!(mode_keys, vec![WorldMode::Walk, WorldMode::Ship]);
    }

    #[test]
    fn parse_game_items_follows_js_key_order_and_narrowing() {
        let raw = json!({
            "10": {
                "id": 10,
                "kind": "item",
                "typeId": 1,
                "typeValue": 1,
                "nameKey": "ITEM_10",
                "names": { "ja": "ポーション", "en": "Potion", "zhc": "治疗剂" },
                "restores": { "hp": 50, "fullHp": false },
                "revive": { "hpPercent": 6.25 },
                "cures": ["毒", 123]
            },
            "2": {
                "kind": "unknown_kind",
                "names": { "ja": null, "en": "Two", "zhc": null }
            },
            "0": { "kind": "item" },
            "bad": { "id": 100, "kind": "weapon" }
        });
        let items = parse_game_items(&raw);
        let ids: Vec<i64> = items.iter().map(|item| item.id).collect();
        // JS Object.entries puts array indices ascending ("2", "10") before non-index keys ("bad").
        assert_eq!(ids, vec![2, 10, 100]);
        assert_eq!(items[0].kind, ItemKind::Other);
        assert_eq!(items[0].restores, Some(None));
        assert_eq!(items[0].cures, Some(vec![]));
        assert_eq!(
            items[1].restores,
            Some(Some(ItemRestores {
                hp: Some(50),
                mp: None,
                hp_percent: None,
                mp_percent: None,
                full_hp: None,
                full_mp: None,
            }))
        );
        assert_eq!(
            items[1].revive,
            Some(Some(ItemRevive {
                hp: None,
                hp_percent: Some(6.25),
                full_hp: None,
            }))
        );
        assert_eq!(items[1].cures, Some(vec!["毒".to_owned()]));
        assert_eq!(items[2].kind, ItemKind::Weapon);
    }

    #[test]
    fn fixture_maps_and_items_round_trip_and_parse_cleanly() {
        for map_file in ["maps/1.json", "maps/2.json", "maps/3.json"] {
            let body =
                fs::read_to_string(query_fixture_path(map_file)).expect("fixture map must exist");
            let raw: Value = serde_json::from_str(&body).expect("fixture map must parse as JSON");
            let map: GameMapFile = assert_json_round_trip(raw.clone());
            let parsed = parse_game_map_file(&raw).expect("parse_game_map_file must succeed");
            assert_eq!(parsed, map);
        }

        let items_body =
            fs::read_to_string(query_fixture_path("items.json")).expect("items.json must exist");
        let items_raw: Value = serde_json::from_str(&items_body).expect("items.json valid JSON");
        // Verify direct serde round-trip preserves omitted vs null restores/revive/cures.
        for entry in items_raw
            .as_object()
            .expect("items.json is object")
            .values()
        {
            assert_json_round_trip::<GameItem>(entry.clone());
        }
        let items = parse_game_items(&items_raw);
        let ids: Vec<i64> = items.iter().map(|item| item.id).collect();
        assert_eq!(ids, vec![10, 20, 30]);
    }
}
