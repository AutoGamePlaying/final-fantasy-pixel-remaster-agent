//! `query("battlemenu")`: whose turn it is, the command list and cursor, and any open magic or
//! item list (`bridge/README.md` `查询通道` battlemenu). State names are the game's own; a
//! window that no longer has the keys keeps its state, so callers check `menuState`,
//! `commandState`, `abilityState` and `itemState` before pressing.
//!
//! Corresponds to TypeScript `src/io/replies/battlemenu.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    ReplyError, boolean_or_false, boolean_or_null, int_or_null, list_or_empty, list_or_null,
    name_or_null, number_or_null, record_or_null, reply_member, string_or_null, strings_or_empty,
};
use super::sample::BattleUnit;

/// One row in the battle command menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleCommand {
    pub name: Option<String>,
    pub id: Option<i64>,
    /// False when the game greys the command out.
    pub enabled: bool,
}

/// Target selection cursor inside battle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleTarget {
    /// Target state (`Players`, `Enemys`, `EnemyAll`, `None` ...).
    pub state: Option<String>,
    /// Highlighted target row; `None` when the cursor cannot be read.
    pub cursor: Option<i64>,
}

/// One row in the battle item window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleMenuItem {
    pub id: Option<i64>,
    pub name: Option<String>,
    pub count: Option<i64>,
}

/// One ability slot in the battle magic/ability window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleAbility {
    pub name: Option<String>,
    pub id: Option<i64>,
    pub mp: Option<i64>,
}

/// One visibly drawn spell row in the battle magic window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleShownAbility {
    pub name: Option<String>,
    pub id: Option<i64>,
    pub mp: Option<i64>,
    /// True on the row the game draws as selected.
    pub focus: bool,
}

/// Reply payload of `query("battlemenu")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleMenu {
    /// True while a battle runs.
    pub battle: bool,
    /// Battle menu state (`Waiting`, `CommandSelecting`, ...); `None` when no menu is up.
    pub menu_state: Option<String>,
    /// Command-list state (`None` once a command was chosen).
    pub command_state: Option<String>,
    /// The character whose command is being chosen.
    pub actor: Option<String>,
    pub commands: Vec<BattleCommand>,
    /// Highlighted command row.
    pub cursor: Option<i64>,
    pub target: Option<BattleTarget>,
    /// Item-list state (`UseSelect` while it has the keys).
    pub item_state: Option<String>,
    pub items: Vec<BattleMenuItem>,
    pub item_cursor: Option<i64>,
    /// Every slot of the open magic type, learned or not.
    pub abilities: Vec<BattleAbility>,
    pub ability_cursor: Option<i64>,
    /// Magic-list state (`AbilitySelect` while it has the keys).
    pub ability_state: Option<String>,
    /// Name of the highlighted spell as drawn.
    pub ability: Option<String>,
    /// The spells actually drawn (blank slots keep old text and are filtered out by callers).
    pub shown: Vec<BattleShownAbility>,
    /// `None` when the list could not be read; empty `Vec` means the game has no such rows.
    pub players: Option<Vec<BattleUnit>>,
    /// `None` when the list could not be read; empty `Vec` means the game has no such rows.
    pub enemies: Option<Vec<BattleUnit>>,
    /// True when `MonsterParty.NotEscape` is set; `None` when it could not be read.
    pub not_escape: Option<bool>,
    /// True when any enemy has the master's boss flag; `None` when it could not be read.
    pub boss: Option<bool>,
}

const ACTION: &str = "查战斗菜单";

/// Parses a `query("battlemenu")` reply.
pub fn parse_battle_menu(reply: &Value) -> Result<BattleMenu, ReplyError> {
    let member = reply_member(reply, "battlemenu", ACTION)?;
    let Some(body) = record_or_null(member, "battlemenu", ACTION)? else {
        return Ok(empty_battle_menu());
    };
    Ok(BattleMenu {
        battle: boolean_or_false(body.get("battle"), "battlemenu.battle", ACTION)?,
        menu_state: string_or_null(body.get("menuState"), "battlemenu.menuState", ACTION)?,
        command_state: string_or_null(body.get("commandState"), "battlemenu.commandState", ACTION)?,
        actor: name_or_null(body.get("actor"), "battlemenu.actor", ACTION)?,
        commands: parse_commands(body.get("commands"), "battlemenu.commands")?,
        cursor: int_or_null(body.get("cursor"), "battlemenu.cursor", ACTION)?,
        target: parse_target(body.get("target"))?,
        item_state: string_or_null(body.get("itemState"), "battlemenu.itemState", ACTION)?,
        items: parse_items(body.get("items"), "battlemenu.items")?,
        item_cursor: int_or_null(body.get("itemCursor"), "battlemenu.itemCursor", ACTION)?,
        abilities: parse_abilities(body.get("abilities"), "battlemenu.abilities")?,
        ability_cursor: int_or_null(
            body.get("abilityCursor"),
            "battlemenu.abilityCursor",
            ACTION,
        )?,
        ability_state: string_or_null(body.get("abilityState"), "battlemenu.abilityState", ACTION)?,
        ability: name_or_null(body.get("ability"), "battlemenu.ability", ACTION)?,
        shown: parse_shown(body.get("shown"), "battlemenu.shown")?,
        players: parse_units(body.get("players"), "battlemenu.players")?,
        enemies: parse_units(body.get("enemies"), "battlemenu.enemies")?,
        not_escape: boolean_or_null(body.get("notEscape"), "battlemenu.notEscape", ACTION)?,
        boss: boolean_or_null(body.get("boss"), "battlemenu.boss", ACTION)?,
    })
}

fn empty_battle_menu() -> BattleMenu {
    BattleMenu {
        battle: false,
        menu_state: None,
        command_state: None,
        actor: None,
        commands: Vec::new(),
        cursor: None,
        target: None,
        item_state: None,
        items: Vec::new(),
        item_cursor: None,
        abilities: Vec::new(),
        ability_cursor: None,
        ability_state: None,
        ability: None,
        shown: Vec::new(),
        players: None,
        enemies: None,
        not_escape: None,
        boss: None,
    }
}

fn parse_commands(value: Option<&Value>, path: &str) -> Result<Vec<BattleCommand>, ReplyError> {
    let raw = list_or_empty(value, path, ACTION)?;
    let mut out = Vec::with_capacity(raw.len());
    for (index, item) in raw.iter().enumerate() {
        let item_path = format!("{path}[{index}]");
        let Some(row) = record_or_null(Some(item), &item_path, ACTION)? else {
            return Err(ReplyError::new(format!(
                "{ACTION}失败:{item_path} 不是对象"
            )));
        };
        out.push(BattleCommand {
            name: name_or_null(row.get("name"), &format!("{item_path}.name"), ACTION)?,
            id: int_or_null(row.get("id"), &format!("{item_path}.id"), ACTION)?,
            enabled: boolean_or_null(row.get("enabled"), &format!("{item_path}.enabled"), ACTION)?
                != Some(false),
        });
    }
    Ok(out)
}

fn parse_target(value: Option<&Value>) -> Result<Option<BattleTarget>, ReplyError> {
    let Some(row) = record_or_null(value, "battlemenu.target", ACTION)? else {
        return Ok(None);
    };
    Ok(Some(BattleTarget {
        state: string_or_null(row.get("state"), "battlemenu.target.state", ACTION)?,
        cursor: int_or_null(row.get("cursor"), "battlemenu.target.cursor", ACTION)?,
    }))
}

fn parse_items(value: Option<&Value>, path: &str) -> Result<Vec<BattleMenuItem>, ReplyError> {
    let raw = list_or_empty(value, path, ACTION)?;
    let mut out = Vec::with_capacity(raw.len());
    for (index, item) in raw.iter().enumerate() {
        let item_path = format!("{path}[{index}]");
        let Some(row) = record_or_null(Some(item), &item_path, ACTION)? else {
            return Err(ReplyError::new(format!(
                "{ACTION}失败:{item_path} 不是对象"
            )));
        };
        out.push(BattleMenuItem {
            id: int_or_null(row.get("id"), &format!("{item_path}.id"), ACTION)?,
            name: name_or_null(row.get("name"), &format!("{item_path}.name"), ACTION)?,
            count: int_or_null(row.get("count"), &format!("{item_path}.count"), ACTION)?,
        });
    }
    Ok(out)
}

fn parse_abilities(value: Option<&Value>, path: &str) -> Result<Vec<BattleAbility>, ReplyError> {
    let raw = list_or_empty(value, path, ACTION)?;
    let mut out = Vec::with_capacity(raw.len());
    for (index, item) in raw.iter().enumerate() {
        let item_path = format!("{path}[{index}]");
        let Some(row) = record_or_null(Some(item), &item_path, ACTION)? else {
            return Err(ReplyError::new(format!(
                "{ACTION}失败:{item_path} 不是对象"
            )));
        };
        out.push(BattleAbility {
            name: name_or_null(row.get("name"), &format!("{item_path}.name"), ACTION)?,
            id: int_or_null(row.get("id"), &format!("{item_path}.id"), ACTION)?,
            mp: int_or_null(row.get("mp"), &format!("{item_path}.mp"), ACTION)?,
        });
    }
    Ok(out)
}

fn parse_shown(value: Option<&Value>, path: &str) -> Result<Vec<BattleShownAbility>, ReplyError> {
    let raw = list_or_empty(value, path, ACTION)?;
    let mut out = Vec::with_capacity(raw.len());
    for (index, item) in raw.iter().enumerate() {
        let item_path = format!("{path}[{index}]");
        let Some(row) = record_or_null(Some(item), &item_path, ACTION)? else {
            return Err(ReplyError::new(format!(
                "{ACTION}失败:{item_path} 不是对象"
            )));
        };
        out.push(BattleShownAbility {
            name: name_or_null(row.get("name"), &format!("{item_path}.name"), ACTION)?,
            id: int_or_null(row.get("id"), &format!("{item_path}.id"), ACTION)?,
            mp: int_or_null(row.get("mp"), &format!("{item_path}.mp"), ACTION)?,
            focus: boolean_or_false(row.get("focus"), &format!("{item_path}.focus"), ACTION)?,
        });
    }
    Ok(out)
}

fn parse_units(value: Option<&Value>, path: &str) -> Result<Option<Vec<BattleUnit>>, ReplyError> {
    let Some(rows) = list_or_null(value, path, ACTION)? else {
        return Ok(None);
    };
    let mut out = Vec::with_capacity(rows.len());
    for (index, item) in rows.iter().enumerate() {
        let item_path = format!("{path}[{index}]");
        let Some(row) = record_or_null(Some(item), &item_path, ACTION)? else {
            return Err(ReplyError::new(format!(
                "{ACTION}失败:{item_path} 不是对象"
            )));
        };
        // 11-24 live: enemy rows carry the monster master's Boss column (an int), not a boolean.
        let boss = match row.get("boss") {
            Some(Value::Bool(flag)) => *flag,
            other => {
                number_or_null(other, &format!("{item_path}.boss"), ACTION)?.unwrap_or(0.0) != 0.0
            }
        };
        out.push(BattleUnit {
            name: name_or_null(row.get("name"), &format!("{item_path}.name"), ACTION)?,
            id: int_or_null(row.get("id"), &format!("{item_path}.id"), ACTION)?,
            book: int_or_null(row.get("book"), &format!("{item_path}.book"), ACTION)?,
            hp: int_or_null(row.get("hp"), &format!("{item_path}.hp"), ACTION)?,
            max_hp: int_or_null(row.get("maxHp"), &format!("{item_path}.maxHp"), ACTION)?,
            mp: int_or_null(row.get("mp"), &format!("{item_path}.mp"), ACTION)?,
            status: strings_or_empty(row.get("status"), &format!("{item_path}.status"), ACTION)?,
            boss,
        });
    }
    Ok(Some(out))
}
