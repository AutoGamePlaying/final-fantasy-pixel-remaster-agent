//! Game-data-only query types (`docs/migration-plan.md` §2 principles 2 and 4,
//! `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/query/types.ts`. No walkthrough, save progress, atlas, or live
//! observation is part of this module.

use std::borrow::Borrow;
use std::ops::Deref;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize, Serializer};

use crate::export::characters::{CharacterExperienceRow, CharacterGrowthRow, GameCharacter};
use crate::export::types::{
    EventTrigger, GameHiddenItem, GameMapChest, GameMapFile, GameMapPointEntry, ItemKind, MapExit,
    Marker, MonsterReward, Npc, deserialize_optional_nullable,
};
use crate::script::npc_doors::NpcDoorOpener;
use crate::script::triggers::TriggerMode;

pub use crate::export::types::{
    CellTuple, ItemRestores, ItemRevive, TrilingualNames, WorldEncounterGroup, WorldEncounters,
};

/// Serializes an `Option<f64>` matching JS `JSON.stringify`: `None` becomes `null`, whole numbers
/// in safe-integer range emit without `.0`, and `-0.0` emits as `0`.
pub(crate) fn serialize_optional_js_f64<S>(
    value: &Option<f64>,
    serializer: S,
) -> Result<S::Ok, S::Error>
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

/// Result of a unique-key game-data lookup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResult<T> {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<T>,
    /// `None` (`null`) on a unique hit; otherwise a Chinese missing or ambiguous-key explanation.
    pub reason: Option<String>,
}

/// Result of a list-valued game-data lookup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryList<T> {
    pub values: Vec<T>,
    /// `None` (`null`) when non-empty; an empty result always explains which key had no rows.
    pub reason: Option<String>,
}

/// One row from the bridge `maps` static table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaticMapRow {
    pub id: i64,
    pub name: Option<String>,
    pub area_id: Option<i64>,
    pub area_name: Option<String>,
    pub area_type: Option<String>,
}

/// One drop or steal slot on a [`MonsterRow`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonsterDropRow {
    pub item_id: Option<i64>,
    pub name: Option<String>,
    #[serde(serialize_with = "serialize_optional_js_f64")]
    pub rate: Option<f64>,
}

/// One AI script move entry on a [`MonsterRow`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonsterMoveRow {
    pub ability_id: Option<i64>,
    pub name: Option<String>,
    pub blue_magic: Option<bool>,
    pub conditions: Vec<String>,
    #[serde(serialize_with = "serialize_optional_js_f64")]
    pub rate: Option<f64>,
}

/// One row from the bridge `monsters` static table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonsterRow {
    pub id: i64,
    pub name: Option<String>,
    pub book_id: Option<i64>,
    pub level: Option<i64>,
    pub hp: Option<i64>,
    pub mp: Option<i64>,
    pub weak: Vec<String>,
    pub absorb: Vec<String>,
    pub nullify: Vec<String>,
    pub status_immune: Vec<String>,
    pub drops: Vec<MonsterDropRow>,
    pub steal: Vec<MonsterDropRow>,
    pub boss: Option<bool>,
    pub script_id: Option<String>,
    pub moves: Option<Vec<MonsterMoveRow>>,
}

/// Scope of an [`EncounterRow`]: `"map"` is `map.csv`'s `monster_set_id`; `"area"` is a world-map
/// grid cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EncounterScope {
    Map,
    Area,
}

/// One row from the bridge `encounters` static table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EncounterRow {
    /// `"map"` is `map.csv`'s own `monster_set_id`; `"area"` is a world-map grid cell.
    pub scope: Option<EncounterScope>,
    pub map_id: Option<i64>,
    /// For `"map"` rows this is `map.csv`'s area id; for `"area"` rows it is `encount_area.csv`'s id.
    pub area_id: Option<i64>,
    pub group_id: i64,
    pub weight: Option<i64>,
    pub monster_ids: Vec<i64>,
}

/// One world-map cell's encounter source: grid -> area -> foot column -> weighted parties.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldCellEncounter {
    pub map_id: i64,
    pub cell: CellTuple,
    pub grid_id: i64,
    pub grid_number: i64,
    pub area_id: i64,
    /// Foot/terrain attribute id `1..=32` from the cell's attribute value.
    pub foot: i64,
    pub monster_set_id: i64,
    pub groups: Vec<WorldEncounterGroup>,
}

/// One row from the bridge `treasures` static table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreasureRow {
    pub id: Option<i64>,
    pub area_id: Option<i64>,
    pub map_id: Option<i64>,
    pub cell: Option<CellTuple>,
    pub hidden: Option<bool>,
    pub content_id: Option<i64>,
    pub content_name: Option<String>,
    pub count: Option<i64>,
    pub flag: Option<String>,
}

/// One product entry inside a [`ShopRow`] or [`ShopDetails`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShopProductRow {
    pub item_id: Option<i64>,
    pub name: Option<String>,
    pub price: Option<i64>,
}

/// One row from the bridge `shops` static table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShopRow {
    pub id: i64,
    pub map_id: Option<i64>,
    pub area_name: Option<String>,
    pub kind: Option<String>,
    pub products: Vec<ShopProductRow>,
}

/// One row from the bridge `items` static table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaticItemRow {
    pub id: i64,
    pub name: Option<String>,
    pub kind: Option<String>,
    pub price: Option<i64>,
    pub cures: Vec<String>,
    pub restores: Option<ItemRestores>,
    pub revive: Option<ItemRevive>,
}

/// One row from the bridge `magic` static table (possibly with name filled from exported items).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MagicRow {
    pub id: i64,
    pub name: Option<String>,
    pub school: Option<String>,
    pub mp: Option<i64>,
    pub cures: Vec<String>,
}

/// Exported map enriched with `areaName` and `areaType` from the unique matching [`StaticMapRow`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameMap {
    #[serde(flatten)]
    pub file: GameMapFile,
    pub area_name: Option<String>,
    pub area_type: Option<String>,
}

impl Deref for GameMap {
    type Target = GameMapFile;

    fn deref(&self) -> &Self::Target {
        &self.file
    }
}

impl AsRef<GameMapFile> for GameMap {
    fn as_ref(&self) -> &GameMapFile {
        &self.file
    }
}

impl Borrow<GameMapFile> for GameMap {
    fn borrow(&self) -> &GameMapFile {
        &self.file
    }
}

/// Exported item merged with bridge static price, cures, restores, and revive details.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameItemDetails {
    pub id: i64,
    pub kind: ItemKind,
    pub type_id: Option<i64>,
    pub type_value: Option<i64>,
    pub name_key: Option<String>,
    pub names: TrilingualNames,
    pub restores: Option<ItemRestores>,
    #[serde(default)]
    pub revive: Option<ItemRevive>,
    pub cures: Vec<String>,
    pub price: Option<i64>,
}

/// Event trigger annotated with its owning `map_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapEvent {
    pub map_id: i64,
    #[serde(flatten)]
    pub event: EventTrigger,
}

impl Deref for MapEvent {
    type Target = EventTrigger;

    fn deref(&self) -> &Self::Target {
        &self.event
    }
}

impl AsRef<EventTrigger> for MapEvent {
    fn as_ref(&self) -> &EventTrigger {
        &self.event
    }
}

impl Borrow<EventTrigger> for MapEvent {
    fn borrow(&self) -> &EventTrigger {
        &self.event
    }
}

/// Exported NPC annotated with its owning `map_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapNpc {
    pub map_id: i64,
    #[serde(flatten)]
    pub npc: Npc,
}

impl Deref for MapNpc {
    type Target = Npc;

    fn deref(&self) -> &Self::Target {
        &self.npc
    }
}

impl AsRef<Npc> for MapNpc {
    fn as_ref(&self) -> &Npc {
        &self.npc
    }
}

impl Borrow<Npc> for MapNpc {
    fn borrow(&self) -> &Npc {
        &self.npc
    }
}

/// Exported chest annotated with its owning `map_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapChest {
    pub map_id: i64,
    #[serde(flatten)]
    pub chest: GameMapChest,
}

impl Deref for MapChest {
    type Target = GameMapChest;

    fn deref(&self) -> &Self::Target {
        &self.chest
    }
}

impl AsRef<GameMapChest> for MapChest {
    fn as_ref(&self) -> &GameMapChest {
        &self.chest
    }
}

impl Borrow<GameMapChest> for MapChest {
    fn borrow(&self) -> &GameMapChest {
        &self.chest
    }
}

/// Exported hidden item annotated with its owning `map_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapHiddenItem {
    pub map_id: i64,
    #[serde(flatten)]
    pub item: GameHiddenItem,
}

impl Deref for MapHiddenItem {
    type Target = GameHiddenItem;

    fn deref(&self) -> &Self::Target {
        &self.item
    }
}

impl AsRef<GameHiddenItem> for MapHiddenItem {
    fn as_ref(&self) -> &GameHiddenItem {
        &self.item
    }
}

impl Borrow<GameHiddenItem> for MapHiddenItem {
    fn borrow(&self) -> &GameHiddenItem {
        &self.item
    }
}

/// Exported map exit annotated with its owning `map_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocatedExit {
    pub map_id: i64,
    #[serde(flatten)]
    pub exit: MapExit,
}

impl Deref for LocatedExit {
    type Target = MapExit;

    fn deref(&self) -> &Self::Target {
        &self.exit
    }
}

impl AsRef<MapExit> for LocatedExit {
    fn as_ref(&self) -> &MapExit {
        &self.exit
    }
}

impl Borrow<MapExit> for LocatedExit {
    fn borrow(&self) -> &MapExit {
        &self.exit
    }
}

/// Whether a [`LocatedPoint`] is a save point or a restore point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PointKind {
    Save,
    Restore,
}

/// Save or restore marker annotated with `map_id`, `kind`, and same-cell trigger semantics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocatedPoint {
    pub map_id: i64,
    pub kind: PointKind,
    /// From the same-cell event object; `Unknown` when no unique event matches the marker.
    pub trigger_mode: TriggerMode,
    pub trigger_basis: String,
    #[serde(flatten)]
    pub marker: Marker,
}

impl Deref for LocatedPoint {
    type Target = Marker;

    fn deref(&self) -> &Self::Target {
        &self.marker
    }
}

impl AsRef<Marker> for LocatedPoint {
    fn as_ref(&self) -> &Marker {
        &self.marker
    }
}

impl Borrow<Marker> for LocatedPoint {
    fn borrow(&self) -> &Marker {
        &self.marker
    }
}

/// `PointIn` arrival marker annotated with its owning `map_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapPoint {
    pub map_id: i64,
    #[serde(flatten)]
    pub point: GameMapPointEntry,
}

impl Deref for MapPoint {
    type Target = GameMapPointEntry;

    fn deref(&self) -> &Self::Target {
        &self.point
    }
}

impl AsRef<GameMapPointEntry> for MapPoint {
    fn as_ref(&self) -> &GameMapPointEntry {
        &self.point
    }
}

impl Borrow<GameMapPointEntry> for MapPoint {
    fn borrow(&self) -> &GameMapPointEntry {
        &self.point
    }
}

/// One clerk NPC bound to a [`ShopDetails`] product group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShopClerk {
    pub map_id: i64,
    pub cell: CellTuple,
    pub file: String,
    pub entity_id: Option<i64>,
    pub name: String,
    /// `accept_action_direction` of the clerk NPC; absent when the source did not set it.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub accept_action_direction: Option<Option<i64>>,
}

/// Static shop product group joined with every clerk NPC carrying that `shop_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShopDetails {
    pub shop_id: i64,
    /// The static product group's area, which can name another town; use `clerks` for location.
    pub area_name: Option<String>,
    pub kind: Option<String>,
    pub products: Vec<ShopProductRow>,
    /// Every clerk is retained; callers choose when several clerks share one product group.
    pub clerks: Vec<ShopClerk>,
}

/// Where one encounter group is used: terrain rows and/or a scripted event battle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum EncounterGroupOrigin {
    #[serde(rename_all = "camelCase")]
    Random {
        /// Terrain rows never mark a boss by themselves (`false`).
        boss: bool,
        rows: Vec<EncounterRow>,
    },
    #[serde(rename_all = "camelCase")]
    Event {
        /// True only for `EncountBoss`; a story `Encount` stays false.
        boss: bool,
        map_id: i64,
        event_id: String,
        object_name: String,
        script_name: String,
    },
}

/// Resolved encounter group combining terrain rows, monster names, and optional event origins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EncounterGroup {
    pub group_id: i64,
    pub monster_ids: Vec<i64>,
    /// Names aligned with `monster_ids`; `None` (`null`) when the monster row has no name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monster_names: Option<Vec<Option<String>>>,
    pub rows: Vec<EncounterRow>,
    /// Every place the group appears. Optional so older callers keep their plain shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origins: Option<Vec<EncounterGroupOrigin>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boss: Option<bool>,
}

/// Every object located on one exact `(map_id, cell)` coordinate, grouped by kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CellObjects {
    pub map_id: i64,
    pub cell: CellTuple,
    pub events: Vec<MapEvent>,
    pub npcs: Vec<MapNpc>,
    /// Visible chests only; a hidden chest is listed in `hidden_items` so it appears once.
    pub chests: Vec<MapChest>,
    pub hidden_items: Vec<MapHiddenItem>,
    pub exits: Vec<LocatedExit>,
    pub save_points: Vec<LocatedPoint>,
    pub restore_points: Vec<LocatedPoint>,
}

/// Summary header validated from `files/summary.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameDataSummary {
    pub game: String,
    pub maps: i64,
}

/// Pre-built reference-key and reverse-cell indexes inside [`GameData`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameDataIndexes {
    pub maps: IndexMap<i64, Vec<GameMap>>,
    pub events: IndexMap<String, Vec<MapEvent>>,
    pub npcs: IndexMap<String, Vec<MapNpc>>,
    /// Non-hidden chests keyed by `(map_id, flag_id)`, like runner's `ChestReference`.
    pub chests: IndexMap<String, Vec<MapChest>>,
    pub hidden_items_by_flag: IndexMap<String, Vec<MapHiddenItem>>,
    pub hidden_items_by_cell: IndexMap<String, Vec<MapHiddenItem>>,
    pub exits: IndexMap<String, Vec<LocatedExit>>,
    pub points: IndexMap<String, Vec<MapPoint>>,
    pub save_points: IndexMap<String, Vec<LocatedPoint>>,
    pub restore_points: IndexMap<String, Vec<LocatedPoint>>,
    pub objects: IndexMap<String, CellObjects>,
    pub shops: IndexMap<i64, Vec<ShopDetails>>,
    pub monsters: IndexMap<i64, Vec<MonsterRow>>,
    pub monsters_by_book_id: IndexMap<i64, Vec<MonsterRow>>,
    pub encounter_groups: IndexMap<i64, Vec<EncounterRow>>,
    pub items: IndexMap<i64, Vec<GameItemDetails>>,
    pub characters: IndexMap<i64, Vec<GameCharacter>>,
    /// `Data/Master/monster.csv` id -> battle reward; an absent row means "unknown".
    pub monster_rewards: IndexMap<i64, MonsterReward>,
    /// `monster_party.csv` party id -> monster ids, including groups used only by scripts.
    #[serde(default)]
    pub monster_parties: IndexMap<i64, Vec<i64>>,
}

/// Complete offline static game-data repository for one title.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameData {
    pub game: String,
    pub summary: GameDataSummary,
    pub maps: Vec<GameMap>,
    pub static_maps: Vec<StaticMapRow>,
    pub events: Vec<MapEvent>,
    pub npcs: Vec<MapNpc>,
    /// Every exported chest, including hidden ones; `indexes.chests` holds visible ones only.
    pub chests: Vec<MapChest>,
    pub hidden_items: Vec<MapHiddenItem>,
    pub exits: Vec<LocatedExit>,
    pub points: Vec<MapPoint>,
    pub save_points: Vec<LocatedPoint>,
    pub restore_points: Vec<LocatedPoint>,
    pub shops: Vec<ShopDetails>,
    pub monsters: Vec<MonsterRow>,
    pub encounters: Vec<EncounterRow>,
    /// World-map grids joined with their foot columns; empty when `world-encounters.json` is absent.
    #[serde(default)]
    pub world_encounters: WorldEncounters,
    pub items: Vec<GameItemDetails>,
    pub magic: Vec<MagicRow>,
    pub treasures: Vec<TreasureRow>,
    pub characters: Vec<GameCharacter>,
    pub character_growth: Vec<CharacterGrowthRow>,
    pub character_experience: Vec<CharacterExperienceRow>,
    /// Doors opened by a unique same-map NPC script, derived at load time from map scripts.
    #[serde(default)]
    pub npc_door_openers: Vec<NpcDoorOpener>,
    pub indexes: GameDataIndexes,
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::export::types::{
        EventTrigger, GameHiddenItem, GameMapChest, GameMapPointEntry, ItemKind, MapExit,
        MapExitKind, Marker, Npc, TrilingualNames,
    };
    use crate::script::triggers::TriggerMode;

    use super::{
        EncounterGroup, EncounterGroupOrigin, EncounterRow, EncounterScope, GameItemDetails,
        LocatedExit, LocatedPoint, MapChest, MapEvent, MapHiddenItem, MapNpc, MapPoint,
        MonsterDropRow, MonsterMoveRow, PointKind, QueryResult, ShopClerk,
    };

    #[test]
    fn flattened_wrapper_types_preserve_optional_nullable_fields_on_round_trip() {
        let npc = MapNpc {
            map_id: 1,
            npc: Npc {
                cell: [5, 5],
                spawn_cell: None,
                name: "店员".to_owned(),
                object_type: 17,
                file: "entity_default.json".to_owned(),
                entity_id: Some(20),
                message_key: None,
                script_id: None,
                shop_id: Some(100),
                accept_action_direction: Some(None),
            },
        };
        let encoded = serde_json::to_value(&npc).expect("serialize MapNpc");
        assert_eq!(encoded["mapId"], 1);
        assert!(
            encoded
                .as_object()
                .expect("MapNpc object")
                .contains_key("acceptActionDirection")
        );
        assert_eq!(encoded["acceptActionDirection"], Value::Null);
        let decoded: MapNpc = serde_json::from_value(encoded).expect("deserialize MapNpc");
        assert_eq!(decoded, npc);

        let npc_absent = MapNpc {
            map_id: 1,
            npc: Npc {
                accept_action_direction: None,
                ..npc.npc.clone()
            },
        };
        let encoded_absent = serde_json::to_value(&npc_absent).expect("serialize MapNpc absent");
        assert!(
            !encoded_absent
                .as_object()
                .expect("MapNpc absent object")
                .contains_key("acceptActionDirection")
        );
        let decoded_absent: MapNpc =
            serde_json::from_value(encoded_absent).expect("deserialize MapNpc absent");
        assert_eq!(decoded_absent, npc_absent);

        let point = LocatedPoint {
            map_id: 1,
            kind: PointKind::Save,
            trigger_mode: TriggerMode::Confirm,
            trigger_basis: "原因".to_owned(),
            marker: Marker {
                cell: [7, 7],
                name: "存档点".to_owned(),
                object_type: Some(5),
                accept_action_direction: Some(Some(15)),
            },
        };
        let encoded_point = serde_json::to_value(&point).expect("serialize LocatedPoint");
        let keys: Vec<&str> = encoded_point
            .as_object()
            .expect("LocatedPoint object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            vec![
                "mapId",
                "kind",
                "triggerMode",
                "triggerBasis",
                "cell",
                "name",
                "objectType",
                "acceptActionDirection",
            ]
        );
        let decoded_point: LocatedPoint =
            serde_json::from_value(encoded_point).expect("deserialize LocatedPoint");
        assert_eq!(decoded_point, point);

        let event = MapEvent {
            map_id: 2,
            event: EventTrigger {
                file: "ev.json".to_owned(),
                name: "ev".to_owned(),
                cell: Some([1, 2]),
                rect: None,
                script_id: Some(3),
                object_type: Some(2),
                entity_id: Some(4),
                solid: Some(Some(true)),
                encounter_group_id: None,
                monster_ids: None,
                layer: None,
                condition: Some(Vec::new()),
                inline: false,
                allowed_transport: None,
                requires_vehicle: None,
                accept_action_direction: None,
            },
        };
        assert_eq!(event.entity_id, Some(4));
        let chest = MapChest {
            map_id: 2,
            chest: GameMapChest {
                cell: [1, 1],
                name: "c".to_owned(),
                content_id: 10,
                content_num: Some(1),
                flag_id: Some(2),
                hidden: false,
                accept_action_direction: None,
            },
        };
        assert_eq!(chest.content_id, 10);
        let hidden = MapHiddenItem {
            map_id: 2,
            item: GameHiddenItem {
                cell: [2, 2],
                content_id: 11,
                content_num: Some(1),
                flag_id: None,
                script: None,
                accept_action_direction: None,
            },
        };
        assert_eq!(hidden.content_id, 11);
        let exit = LocatedExit {
            map_id: 2,
            exit: MapExit {
                cell: [3, 3],
                name: "e".to_owned(),
                to_map: 1,
                to_point: Some(1),
                kind: MapExitKind::Goto,
                layer: None,
                condition: None,
                allowed_transport: None,
                requires_vehicle: None,
                vehicle_after_exit: None,
                vehicle_source: None,
            },
        };
        assert_eq!(exit.to_map, 1);
        let map_point = MapPoint {
            map_id: 2,
            point: GameMapPointEntry {
                id: 1,
                cell: [4, 4],
                layer: Some(0),
                direction: None,
            },
        };
        assert_eq!(map_point.id, 1);
    }

    #[test]
    fn js_f64_rates_and_query_result_match_ts_json_shape() {
        let drop_row = MonsterDropRow {
            item_id: Some(10),
            name: Some("药水".to_owned()),
            rate: Some(30.0),
        };
        assert_eq!(
            serde_json::to_string(&drop_row).expect("serialize drop"),
            r#"{"itemId":10,"name":"药水","rate":30}"#
        );

        let move_row = MonsterMoveRow {
            ability_id: Some(9),
            name: Some("吐息".to_owned()),
            blue_magic: Some(true),
            conditions: vec!["中毒".to_owned()],
            rate: Some(33.333),
        };
        assert_eq!(
            serde_json::to_string(&move_row).expect("serialize move"),
            r#"{"abilityId":9,"name":"吐息","blueMagic":true,"conditions":["中毒"],"rate":33.333}"#
        );

        let missing: QueryResult<i64> = QueryResult {
            value: None,
            reason: Some("没有找到。".to_owned()),
        };
        assert_eq!(
            serde_json::to_value(&missing).expect("serialize QueryResult"),
            json!({ "reason": "没有找到。" })
        );

        let clerk = ShopClerk {
            map_id: 1,
            cell: [5, 5],
            file: "entity_default.json".to_owned(),
            entity_id: Some(20),
            name: "店员".to_owned(),
            accept_action_direction: None,
        };
        assert!(
            !serde_json::to_value(&clerk)
                .expect("serialize ShopClerk")
                .as_object()
                .expect("ShopClerk object")
                .contains_key("acceptActionDirection")
        );

        let item = GameItemDetails {
            id: 10,
            kind: ItemKind::Item,
            type_id: Some(1),
            type_value: Some(1),
            name_key: None,
            names: TrilingualNames {
                ja: None,
                en: None,
                zhc: Some("药水".to_owned()),
            },
            restores: None,
            revive: None,
            cures: Vec::new(),
            price: Some(30),
        };
        let item_val = serde_json::to_value(&item).expect("serialize GameItemDetails");
        assert!(
            item_val
                .as_object()
                .expect("GameItemDetails object")
                .contains_key("revive")
        );
        assert_eq!(item_val["revive"], Value::Null);

        let group = EncounterGroup {
            group_id: 700,
            monster_ids: vec![50],
            monster_names: Some(vec![Some("怪".to_owned())]),
            rows: vec![EncounterRow {
                scope: Some(EncounterScope::Map),
                map_id: Some(1),
                area_id: None,
                group_id: 700,
                weight: Some(100),
                monster_ids: vec![50],
            }],
            origins: Some(vec![EncounterGroupOrigin::Random {
                boss: false,
                rows: Vec::new(),
            }]),
            boss: Some(false),
        };
        let encoded_group = serde_json::to_value(&group).expect("serialize EncounterGroup");
        assert_eq!(encoded_group["origins"][0]["kind"], "random");
        assert_eq!(encoded_group["origins"][0]["boss"], false);
    }
}
