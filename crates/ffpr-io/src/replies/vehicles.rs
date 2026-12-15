//! `query("vehicles")`: where every owned vehicle is parked (bridge 0.14.9, FF5 only). The cell
//! is `SaveTransportationData.position` in cell coordinates; `typeName` is the game's
//! `MapConstants.TransportationType` name (`Ship`, `YellowChocobo` ...), which the old code maps
//! to a world-map terrain mode. A field the bridge could not read is `None`.
//!
//! Corresponds to TypeScript `src/io/replies/vehicles.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    Cell, ReplyError, boolean_or_false, boolean_or_null, cell_or_null, int_or_null, list_or_empty,
    name_or_null, record_or_null, reply_member,
};

/// One owned vehicle entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Vehicle {
    /// Vehicle id in the owned list.
    pub id: Option<i64>,
    /// `Transportation.TypeId` from the master.
    #[serde(rename = "type")]
    pub r#type: Option<i64>,
    /// `MapConstants.TransportationType` name, e.g. `Ship` / `YellowChocobo`; `None` when unknown.
    pub type_name: Option<String>,
    /// Map the vehicle is parked on.
    pub map: Option<i64>,
    /// Cell (`x` right, `y` down) the vehicle is parked at.
    pub cell: Option<Cell>,
    /// Layer from the saved position `z`.
    pub layer: Option<i64>,
    /// Saved facing value (`SaveEntityData.direction`).
    pub direction: Option<i64>,
    /// `SaveEntityData.enable`: the vehicle is usable in this save. 11-12 live: before the first
    /// save this stays false even though the ship is parked next to Tule; a vehicle whose `map`
    /// matches the current world map still counts as usable.
    pub enabled: Option<bool>,
    /// True for the vehicle the party is riding now.
    pub riding: Option<bool>,
}

/// Reply payload of `query("vehicles")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Vehicles {
    /// False at the title screen or while a save is loading; `list` is then empty.
    pub ready: bool,
    pub list: Vec<Vehicle>,
}

const ACTION: &str = "查交通工具";

/// Parses a `query("vehicles")` reply.
pub fn parse_vehicles(reply: &Value) -> Result<Vehicles, ReplyError> {
    let member = reply_member(reply, "vehicles", ACTION)?;
    let Some(body) = record_or_null(member, "vehicles", ACTION)? else {
        return Ok(Vehicles {
            ready: false,
            list: Vec::new(),
        });
    };
    let raw_list = list_or_empty(body.get("list"), "vehicles.list", ACTION)?;
    let mut list = Vec::with_capacity(raw_list.len());
    for (index, item) in raw_list.iter().enumerate() {
        list.push(parse_vehicle(item, &format!("vehicles.list[{index}]"))?);
    }
    Ok(Vehicles {
        ready: boolean_or_false(body.get("ready"), "vehicles.ready", ACTION)?,
        list,
    })
}

fn parse_vehicle(value: &Value, path: &str) -> Result<Vehicle, ReplyError> {
    let Some(body) = record_or_null(Some(value), path, ACTION)? else {
        return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
    };
    Ok(Vehicle {
        id: int_or_null(body.get("id"), &format!("{path}.id"), ACTION)?,
        r#type: int_or_null(body.get("type"), &format!("{path}.type"), ACTION)?,
        type_name: name_or_null(body.get("typeName"), &format!("{path}.typeName"), ACTION)?,
        map: int_or_null(body.get("map"), &format!("{path}.map"), ACTION)?,
        cell: cell_or_null(body.get("cell"), &format!("{path}.cell"), ACTION)?,
        layer: int_or_null(body.get("layer"), &format!("{path}.layer"), ACTION)?,
        direction: int_or_null(body.get("direction"), &format!("{path}.direction"), ACTION)?,
        enabled: boolean_or_null(body.get("enabled"), &format!("{path}.enabled"), ACTION)?,
        riding: boolean_or_null(body.get("riding"), &format!("{path}.riding"), ACTION)?,
    })
}
