//! `query("encounters")`: what can attack at the player's cell and every formation the loaded
//! map (or world-map region) can roll. Rates are per mille from `MonsterSetNRate`; bridge
//! 0.13.7 adds `enabled`, `vehicle` and the whole-map union, 0.13.8 the grid numbers.
//!
//! Corresponds to TypeScript `src/io/replies/encounters.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    Cell, ReplyError, boolean_or_false, boolean_or_null, cell_or_null, int_or_null, list_or_empty,
    name_or_null, number_as_i64, record_or_null, reply_member, string_or_null,
};

/// One monster in an encounter party.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EncounterMonster {
    /// The monster's display name; `None` when its master row is missing.
    pub name: Option<String>,
    /// Bestiary number (`PictureBookGroup.Group`); `None` when the book has no entry.
    pub book: Option<i64>,
}

/// One rollable encounter formation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EncounterParty {
    /// `MonsterParty` id.
    pub id: Option<i64>,
    /// Roll weight in per mille (`0`–`1000`); a formation with rate `0` never appears.
    pub rate: i64,
    /// `MonsterParty.NotEscape`: the party cannot flee this fight.
    pub not_escape: bool,
    pub monsters: Vec<EncounterMonster>,
}

/// One world-map encounter area.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EncounterRegion {
    /// Encounter grid number (`EncountGridData`).
    pub grid: Option<i64>,
    /// Area bounds in cells; both `None` when the world map reports `0/0/0/0`.
    pub start: Option<Cell>,
    pub end: Option<Cell>,
    /// True for the region under the player.
    pub current: bool,
    pub parties: Vec<EncounterParty>,
}

/// Active vehicle encounter flag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EncounterVehicle {
    pub id: Option<i64>,
    /// `TransportationInfo.EncountFlag`: this vehicle can roll encounters.
    pub encounter: Option<bool>,
}

/// Scope of the whole-map encounter union.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EncounterScope {
    Map,
    Area,
}

/// Union of encounters across the whole map or current world-map region.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EncounterMap {
    /// `map`: scanned the whole map; `area`: only the current world-map region.
    pub scope: Option<EncounterScope>,
    /// Encounter grid numbers the map/region carries.
    pub grids: Vec<i64>,
    /// Parties the whole map can roll, deduplicated by party id.
    pub parties: Vec<EncounterParty>,
    /// `MonsterSet` ids behind the union (`map.debug.setIds`).
    pub set_ids: Vec<i64>,
    /// Why the whole-map union failed; `None` when it read correctly.
    pub error: Option<String>,
}

/// Reply payload of `query("encounters")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EncounterTable {
    /// The `MonsterSet` under the player.
    pub monster_set: Option<i64>,
    pub parties: Vec<EncounterParty>,
    /// The world-map area at the player, when the map has areas.
    pub region: Option<EncounterRegion>,
    /// Every area the loaded map model carries.
    pub regions: Vec<EncounterRegion>,
    /// False when a story script turned encounters off; `None` when unreadable.
    pub enabled: Option<bool>,
    /// The vehicle the player is on, or `None` on foot / when unreadable.
    pub vehicle: Option<EncounterVehicle>,
    /// The whole map's union; `None` for an older bridge.
    pub map: Option<EncounterMap>,
}

const ACTION: &str = "查遇敌";

/// Parses a `query("encounters")` reply.
pub fn parse_encounters(reply: &Value) -> Result<EncounterTable, ReplyError> {
    let member = reply_member(reply, "encounters", ACTION)?;
    let Some(body) = record_or_null(member, "encounters", ACTION)? else {
        return Ok(EncounterTable {
            monster_set: None,
            parties: Vec::new(),
            region: None,
            regions: Vec::new(),
            enabled: None,
            vehicle: None,
            map: None,
        });
    };
    let vehicle = record_or_null(body.get("vehicle"), "encounters.vehicle", ACTION)?;
    let raw_regions = list_or_empty(body.get("regions"), "encounters.regions", ACTION)?;
    let mut regions = Vec::with_capacity(raw_regions.len());
    for (index, item) in raw_regions.iter().enumerate() {
        if let Some(region) = parse_region(Some(item), &format!("encounters.regions[{index}]"))? {
            regions.push(region);
        }
    }
    Ok(EncounterTable {
        monster_set: int_or_null(body.get("monsterSet"), "encounters.monsterSet", ACTION)?,
        parties: parse_parties(body.get("parties"), "encounters.parties", false)?,
        region: parse_region(body.get("region"), "encounters.region")?,
        regions,
        enabled: boolean_or_null(body.get("enabled"), "encounters.enabled", ACTION)?,
        vehicle: match vehicle {
            None => None,
            Some(map) => Some(EncounterVehicle {
                id: int_or_null(map.get("id"), "encounters.vehicle.id", ACTION)?,
                encounter: boolean_or_null(
                    map.get("encounter"),
                    "encounters.vehicle.encounter",
                    ACTION,
                )?,
            }),
        },
        map: parse_map(body.get("map"))?,
    })
}

fn parse_parties(
    value: Option<&Value>,
    path: &str,
    drop_empty: bool,
) -> Result<Vec<EncounterParty>, ReplyError> {
    let raw = list_or_empty(value, path, ACTION)?;
    let mut parties = Vec::with_capacity(raw.len());
    for (index, item) in raw.iter().enumerate() {
        let party = parse_party(item, &format!("{path}[{index}]"))?;
        if !drop_empty || !party.monsters.is_empty() {
            parties.push(party);
        }
    }
    Ok(parties)
}

fn parse_party(value: &Value, path: &str) -> Result<EncounterParty, ReplyError> {
    let Some(body) = record_or_null(Some(value), path, ACTION)? else {
        return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
    };
    let raw_monsters = list_or_empty(body.get("monsters"), &format!("{path}.monsters"), ACTION)?;
    let mut monsters = Vec::with_capacity(raw_monsters.len());
    for (index, item) in raw_monsters.iter().enumerate() {
        let monster_path = format!("{path}.monsters[{index}]");
        let Some(monster) = record_or_null(Some(item), &monster_path, ACTION)? else {
            return Err(ReplyError::new(format!(
                "{ACTION}失败:{monster_path} 不是对象"
            )));
        };
        monsters.push(EncounterMonster {
            name: name_or_null(monster.get("name"), &format!("{monster_path}.name"), ACTION)?,
            book: int_or_null(monster.get("book"), &format!("{monster_path}.book"), ACTION)?,
        });
    }
    Ok(EncounterParty {
        id: int_or_null(body.get("id"), &format!("{path}.id"), ACTION)?,
        rate: int_or_null(body.get("rate"), &format!("{path}.rate"), ACTION)?.unwrap_or(0),
        not_escape: boolean_or_false(body.get("notEscape"), &format!("{path}.notEscape"), ACTION)?,
        monsters,
    })
}

fn parse_region(value: Option<&Value>, path: &str) -> Result<Option<EncounterRegion>, ReplyError> {
    let Some(body) = record_or_null(value, path, ACTION)? else {
        return Ok(None);
    };
    let parties = parse_parties(body.get("parties"), &format!("{path}.parties"), true)?;
    Ok(Some(EncounterRegion {
        grid: int_or_null(body.get("grid"), &format!("{path}.grid"), ACTION)?,
        start: cell_or_null(body.get("start"), &format!("{path}.start"), ACTION)?,
        end: cell_or_null(body.get("end"), &format!("{path}.end"), ACTION)?,
        current: boolean_or_false(body.get("current"), &format!("{path}.current"), ACTION)?,
        parties,
    }))
}

fn parse_map(value: Option<&Value>) -> Result<Option<EncounterMap>, ReplyError> {
    let Some(body) = record_or_null(value, "encounters.map", ACTION)? else {
        return Ok(None);
    };
    let scope_raw = string_or_null(body.get("scope"), "encounters.map.scope", ACTION)?;
    let scope = match scope_raw.as_deref() {
        Some("map") => Some(EncounterScope::Map),
        Some("area") => Some(EncounterScope::Area),
        _ => None,
    };
    let debug = record_or_null(body.get("debug"), "encounters.map.debug", ACTION)?;
    Ok(Some(EncounterMap {
        scope,
        grids: numbers(body.get("grids"), "encounters.map.grids")?,
        parties: parse_parties(body.get("parties"), "encounters.map.parties", true)?,
        set_ids: numbers(
            debug.and_then(|map| map.get("setIds")),
            "encounters.map.debug.setIds",
        )?,
        error: string_or_null(body.get("error"), "encounters.map.error", ACTION)?,
    }))
}

fn numbers(value: Option<&Value>, path: &str) -> Result<Vec<i64>, ReplyError> {
    let items = list_or_empty(value, path, ACTION)?;
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let Some(integer) = item.as_number().and_then(number_as_i64) else {
            return Err(ReplyError::new(format!(
                "{ACTION}失败:{path}[{index}] 不是数字"
            )));
        };
        out.push(integer);
    }
    Ok(out)
}
