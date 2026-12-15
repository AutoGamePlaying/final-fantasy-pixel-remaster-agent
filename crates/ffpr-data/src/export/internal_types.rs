//! Shared export types re-exported to mirror `src/data/export/internal-types.ts`, plus
//! [`MapBounds`] and [`MessageTables`].

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

pub use super::types::{
    CellRect, CellTuple, ContentEntry, EntityCondition, EntityConditions, EntityParse,
    EventTrigger, GameHiddenItem, GameItem, GameMapChest, GameMapFile, GameMapNpc, GameMapPoint,
    GameMapPointEntry, InlineEventLayer, InlineScript, ItemKind, JumpFacing, JumpKind, JumpSkip,
    MapExit, MapFileSet, MapJump, MapResource, Marker, MoveArea, NamedJsonFile, Npc, ParsedMap,
    ToLayer, TrilingualNames, UnresolvedObject, ValueLayer, VehicleKind, WorldArrival, WorldExit,
    WorldMapData, WorldMode,
};

/// Tile dimensions of a map derived from its first sized Tiled layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapBounds {
    pub width: i64,
    pub height: i64,
}

/// Localized system message lookup tables keyed by message id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageTables {
    pub ja: IndexMap<String, String>,
    pub en: IndexMap<String, String>,
    pub zhc: IndexMap<String, String>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{MapBounds, MessageTables};

    #[test]
    fn map_bounds_and_message_tables_round_trip_ts_json() {
        let bounds_json = json!({ "width": 32, "height": 24 });
        let bounds: MapBounds =
            serde_json::from_value(bounds_json.clone()).expect("deserialize MapBounds");
        assert_eq!(
            serde_json::to_value(bounds).expect("serialize"),
            bounds_json
        );

        let messages_raw = r#"{"ja":{"ITEM_2":"エーテル","ITEM_1":"ポーション"},"en":{"ITEM_2":"Ether","ITEM_1":"Potion"},"zhc":{"ITEM_2":"以太","ITEM_1":"治疗剂"}}"#;
        let tables: MessageTables =
            serde_json::from_str(messages_raw).expect("deserialize MessageTables");
        let keys: Vec<&str> = tables.zhc.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["ITEM_2", "ITEM_1"]);
        assert_eq!(
            serde_json::to_string(&tables).expect("serialize"),
            messages_raw
        );
    }
}
