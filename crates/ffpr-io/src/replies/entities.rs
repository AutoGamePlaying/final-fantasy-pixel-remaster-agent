//! `send("entities")`: active map entities (entrances, chests, NPCs, events and the gimmicks
//! `kind:"All"` adds), from `bridge/README.md` `查询通道` entities. Field meanings follow
//! bridge 0.13.4–0.13.6: `layer` is a `ToLayer`'s target floor (`0` bottom, `1` ground, `2` upper),
//! `myLayer` the entity's own floor, `switchSeconds` the time-switch interval in seconds.
//!
//! Corresponds to TypeScript `src/io/replies/entities.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    Cell, Point, ReplyError, boolean_or_false, boolean_or_null, cell_or_null, int_or_null,
    list_or_empty, name_or_null, number_or_null, point_or_null, record_or_null, reply_member,
    serialize_option_js_f64, serialize_option_js_point, string_or_null,
};

/// Gimmick area rectangle in cells.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GimmickArea {
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub x: Option<f64>,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub y: Option<f64>,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub width: Option<f64>,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub height: Option<f64>,
}

/// One active map entity reported by the bridge.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameEntity {
    /// Property class without the `Property` prefix (`GotoMap`, `TresureBox`, `Npc`, `Event` ...).
    pub kind: Option<String>,
    /// The full property class name, present on `kind:"All"` rows.
    pub class: Option<String>,
    /// The entity's display name as the game stores it (often Japanese).
    pub name: Option<String>,
    /// Cell (`x` right, `y` down); `None` when its transform cannot be converted.
    pub cell: Option<Cell>,
    /// `Some(false)` only when the game marks the object inactive; `None` when unreadable.
    pub active: Option<bool>,
    /// Tiled position in cells; only the first two `(x, y)` are kept, `z` is ignored.
    #[serde(serialize_with = "serialize_option_js_point")]
    pub tile: Option<Point>,
    /// Property position in cells; only the first two `(x, y)` are kept, `z` is ignored.
    #[serde(serialize_with = "serialize_option_js_point")]
    pub pos: Option<Point>,
    /// Entity id from the map property.
    pub id: Option<i64>,
    /// `ToLayer` target layer: `0` bottom, `1` ground, `2` upper.
    pub layer: Option<i64>,
    /// The entity's own layer, used to tell two floors of the same cell apart.
    pub my_layer: Option<i64>,
    /// Id of the linked `TileAnimRegion` / `PointIn` object.
    pub link_object_id: Option<i64>,
    /// Event script id (`0` when the event has none).
    pub script: Option<i64>,
    /// `OpenTrigger`: already walked into once in this save.
    pub is_already_hit: bool,
    /// `TileAnimRegion`: its animation is playing now.
    pub is_playing: bool,
    /// Time-switching floor: seconds between switches.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub switch_seconds: Option<f64>,
    /// Gimmick area rectangle in cells; used to list every cell a fall/switch covers.
    pub gimmick_area: Option<GimmickArea>,
    /// `GotoMap`'s destination map id.
    pub to_map: Option<i64>,
    /// NPC id behind an NPC property.
    pub npc: Option<i64>,
    /// Chest content id (item/weapon/armour content row).
    pub content: Option<i64>,
    /// Chest content count.
    pub num: Option<i64>,
    /// `TreasureBox` save flag id.
    pub flag: Option<i64>,
    /// True for a hidden item (`TreasureType == 2`); `None` when the master did not answer.
    pub hidden: Option<bool>,
    /// `TreasureType` from the master: `1` chest, `2` hidden item; `None` when master is not loaded.
    pub treasure_type: Option<i64>,
    /// Save flag: this chest/hidden item has been opened; `None` when the read threw.
    pub opened: Option<bool>,
    /// The content's display name from the game's content master.
    pub content_name: Option<String>,
}

/// Reply payload of `send("entities")`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entities {
    /// Entities on the map before filtering; `None` when the bridge could not read the list.
    pub total: Option<i64>,
    /// Filtered entity rows.
    pub entities: Vec<GameEntity>,
}

const ACTION: &str = "查实体";

/// Parses a `send("entities")` reply.
pub fn parse_entities(reply: &Value) -> Result<Entities, ReplyError> {
    let member = reply_member(reply, "entities", ACTION)?;
    let Some(body) = record_or_null(member, "entities", ACTION)? else {
        return Ok(Entities {
            total: None,
            entities: Vec::new(),
        });
    };
    let raw_entities = list_or_empty(body.get("entities"), "entities.entities", ACTION)?;
    let mut entities = Vec::with_capacity(raw_entities.len());
    for (index, item) in raw_entities.iter().enumerate() {
        entities.push(parse_entity(item, &format!("entities.entities[{index}]"))?);
    }
    Ok(Entities {
        total: int_or_null(body.get("total"), "entities.total", ACTION)?,
        entities,
    })
}

fn parse_entity(value: &Value, path: &str) -> Result<GameEntity, ReplyError> {
    let Some(entity) = record_or_null(Some(value), path, ACTION)? else {
        return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
    };
    Ok(GameEntity {
        kind: string_or_null(entity.get("kind"), &format!("{path}.kind"), ACTION)?,
        class: string_or_null(entity.get("class"), &format!("{path}.class"), ACTION)?,
        name: name_or_null(entity.get("name"), &format!("{path}.name"), ACTION)?,
        cell: cell_or_null(entity.get("cell"), &format!("{path}.cell"), ACTION)?,
        active: boolean_or_null(entity.get("active"), &format!("{path}.active"), ACTION)?,
        tile: point_or_null(entity.get("tile"), &format!("{path}.tile"), ACTION)?,
        pos: point_or_null(entity.get("pos"), &format!("{path}.pos"), ACTION)?,
        id: int_or_null(entity.get("id"), &format!("{path}.id"), ACTION)?,
        layer: int_or_null(entity.get("layer"), &format!("{path}.layer"), ACTION)?,
        my_layer: int_or_null(entity.get("myLayer"), &format!("{path}.myLayer"), ACTION)?,
        link_object_id: int_or_null(
            entity.get("linkObjectId"),
            &format!("{path}.linkObjectId"),
            ACTION,
        )?,
        script: int_or_null(entity.get("script"), &format!("{path}.script"), ACTION)?,
        is_already_hit: boolean_or_false(
            entity.get("isAlreadyHit"),
            &format!("{path}.isAlreadyHit"),
            ACTION,
        )?,
        is_playing: boolean_or_false(
            entity.get("isPlaying"),
            &format!("{path}.isPlaying"),
            ACTION,
        )?,
        switch_seconds: number_or_null(
            entity.get("switchSeconds"),
            &format!("{path}.switchSeconds"),
            ACTION,
        )?,
        gimmick_area: parse_area(entity.get("gimmickArea"), &format!("{path}.gimmickArea"))?,
        to_map: int_or_null(entity.get("toMap"), &format!("{path}.toMap"), ACTION)?,
        npc: int_or_null(entity.get("npc"), &format!("{path}.npc"), ACTION)?,
        content: int_or_null(entity.get("content"), &format!("{path}.content"), ACTION)?,
        num: int_or_null(entity.get("num"), &format!("{path}.num"), ACTION)?,
        flag: int_or_null(entity.get("flag"), &format!("{path}.flag"), ACTION)?,
        hidden: boolean_or_null(entity.get("hidden"), &format!("{path}.hidden"), ACTION)?,
        treasure_type: int_or_null(
            entity.get("treasureType"),
            &format!("{path}.treasureType"),
            ACTION,
        )?,
        opened: boolean_or_null(entity.get("opened"), &format!("{path}.opened"), ACTION)?,
        content_name: name_or_null(
            entity.get("contentName"),
            &format!("{path}.contentName"),
            ACTION,
        )?,
    })
}

fn parse_area(value: Option<&Value>, path: &str) -> Result<Option<GimmickArea>, ReplyError> {
    let Some(area) = record_or_null(value, path, ACTION)? else {
        return Ok(None);
    };
    Ok(Some(GimmickArea {
        x: number_or_null(area.get("x"), &format!("{path}.x"), ACTION)?,
        y: number_or_null(area.get("y"), &format!("{path}.y"), ACTION)?,
        width: number_or_null(area.get("width"), &format!("{path}.width"), ACTION)?,
        height: number_or_null(area.get("height"), &format!("{path}.height"), ACTION)?,
    }))
}
