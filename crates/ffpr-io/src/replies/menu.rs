//! `query("menu")`: the field main menu and its magic, item, equipment and job windows
//! (`bridge/README.md` `查询通道` menu). Two cursor traps are kept from the old code:
//! `magic.abilityIndex` counts from the top of the whole list while `abilityCursor` counts from
//! the first visible row (they differ after scrolling); `item.listCursor` is the index in the
//! whole list, and the field item window is a two-column grid, so Up/Down move two entries.
//!
//! Corresponds to TypeScript `src/io/replies/menu.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    ReplyError, boolean_or_false, boolean_or_null, int_or_null, list_or_empty, name_or_null,
    nullable_numbers_or_empty, record_or_null, reply_member, string_or_null,
};

/// One entry in the main field menu command list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuCommand {
    /// Command id as text (`Item`, `Magic`, `Equipment`, `Job`, `Save` ...).
    pub id: Option<String>,
    pub name: Option<String>,
    pub enabled: bool,
}

/// One party-member target row in item/magic windows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuTarget {
    pub name: Option<String>,
    pub hp: Option<i64>,
    pub max_hp: Option<i64>,
    pub mp: Option<i64>,
}

/// One row in the item window or equipment candidate list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemWindowRow {
    pub name: Option<String>,
    pub count: Option<i64>,
}

/// Field item window state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemWindow {
    /// Window state (`CommandSelect`, `UseSelect`, ...).
    pub state: Option<String>,
    pub command_cursor: Option<i64>,
    /// The highlighted item's name.
    pub selected: Option<String>,
    pub rows: Vec<ItemWindowRow>,
    /// Index in the whole item list. 11-09 first read it as a visible-window row; 11-10's real
    /// machine check showed it is the whole-table index (`0..30`) on a two-column grid, so
    /// Down/Up move two entries and `listCursor` jumps by two. `selected` is the reliable
    /// position when the list has scrolled.
    pub list_cursor: Option<i64>,
    pub targets: Vec<MenuTarget>,
    pub target_cursor: Option<i64>,
    pub target_mode: Option<String>,
}

/// One magic-school command in the field magic window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MagicCommand {
    pub name: Option<String>,
    pub enabled: bool,
}

/// One spell row in the field magic window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MagicAbility {
    pub name: Option<String>,
    pub id: Option<i64>,
    pub mp: Option<i64>,
    /// False when the game greys the spell; `None` when the bridge does not say.
    pub usable: Option<bool>,
}

/// Field magic window state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MagicWindow {
    pub state: Option<String>,
    /// The character whose magic window is open.
    pub character: Option<String>,
    pub commands: Vec<MagicCommand>,
    pub command_cursor: Option<i64>,
    pub abilities: Vec<MagicAbility>,
    /// Selected index from the top of the whole list.
    pub ability_index: Option<i64>,
    /// Cursor index from the first visible row; differs from `abilityIndex` after the list
    /// scrolls (10-20: the old menu read the wrong row when it used one for the other).
    pub ability_cursor: Option<i64>,
    /// Ability id of every slot of the magic type, learned or not.
    pub slot_ids: Vec<Option<i64>>,
    /// Ability id drawn in every grid cell; blank cells keep their previous value.
    pub content_ids: Vec<Option<i64>>,
    /// The highlighted ability id.
    pub selected_id: Option<i64>,
    pub targets: Vec<MenuTarget>,
    pub target_cursor: Option<i64>,
    pub target_mode: Option<String>,
}

/// One equipment slot row in the field equipment window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EquipmentSlot {
    /// Slot name (`Weapon`, `Head`, ...).
    pub slot: Option<String>,
    /// Equipped item name; `None`/empty for an empty slot.
    pub item: Option<String>,
    /// FF4–FF6: whether the slot can be selected; `None` on FF1–FF3.
    pub enabled: Option<bool>,
}

/// Field equipment window state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EquipmentWindow {
    pub state: Option<String>,
    pub command_cursor: Option<i64>,
    pub slot: Option<String>,
    pub slots: Vec<EquipmentSlot>,
    pub slot_cursor: Option<i64>,
    pub candidates: Vec<ItemWindowRow>,
    pub candidate_cursor: Option<i64>,
}

/// One cell in the job-selection grid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobCell {
    /// Cell index in the drawn grid.
    pub index: Option<i64>,
    pub row: Option<i64>,
    pub col: Option<i64>,
    pub name: Option<String>,
    /// False when the job has not been unlocked.
    pub enabled: bool,
    pub active: bool,
    pub id: Option<i64>,
}

/// One command inside the job confirmation popup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobPopupCommand {
    pub name: Option<String>,
    pub enabled: bool,
}

/// Confirmation popup inside the job window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobPopup {
    pub open: bool,
    pub job: Option<String>,
    pub confirm: Option<String>,
    pub cursor: Option<i64>,
    pub commands: Vec<JobPopupCommand>,
}

/// Grid cursor row/column inside the job window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobGridCursor {
    pub row: Option<i64>,
    pub col: Option<i64>,
}

/// Field job window state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobWindow {
    pub state: Option<String>,
    pub character: Option<String>,
    pub target_cursor: Option<i64>,
    pub job_cursor: Option<i64>,
    /// Grid cursor's row/column; the base controller spells column `"Colm"`.
    pub grid_cursor: JobGridCursor,
    pub max_column_count: Option<i64>,
    pub max_row_count: Option<i64>,
    pub targets: Vec<String>,
    pub jobs: Vec<JobCell>,
    pub popup: Option<JobPopup>,
}

/// Reply payload of `query("menu")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Menu {
    pub open: bool,
    pub state: Option<String>,
    pub commands: Vec<MenuCommand>,
    pub cursor: Option<i64>,
    pub party_cursor: Option<i64>,
    pub item: Option<ItemWindow>,
    pub magic: Option<MagicWindow>,
    pub equipment: Option<EquipmentWindow>,
    pub job: Option<JobWindow>,
}

const ACTION: &str = "查菜单";

/// Parses a `query("menu")` reply.
pub fn parse_menu(reply: &Value) -> Result<Menu, ReplyError> {
    let member = reply_member(reply, "menu", ACTION)?;
    let Some(body) = record_or_null(member, "menu", ACTION)? else {
        return Ok(empty_menu());
    };
    Ok(Menu {
        open: boolean_or_false(body.get("open"), "menu.open", ACTION)?,
        state: string_or_null(body.get("state"), "menu.state", ACTION)?,
        commands: parse_commands(body.get("commands"), "menu.commands")?,
        cursor: int_or_null(body.get("cursor"), "menu.cursor", ACTION)?,
        party_cursor: int_or_null(body.get("partyCursor"), "menu.partyCursor", ACTION)?,
        item: parse_item_window(body.get("item"))?,
        magic: parse_magic_window(body.get("magic"))?,
        equipment: parse_equipment_window(body.get("equipment"))?,
        job: parse_job_window(body.get("job"))?,
    })
}

fn empty_menu() -> Menu {
    Menu {
        open: false,
        state: None,
        commands: Vec::new(),
        cursor: None,
        party_cursor: None,
        item: None,
        magic: None,
        equipment: None,
        job: None,
    }
}

fn parse_commands(value: Option<&Value>, path: &str) -> Result<Vec<MenuCommand>, ReplyError> {
    let raw = list_or_empty(value, path, ACTION)?;
    let mut out = Vec::with_capacity(raw.len());
    for (index, item) in raw.iter().enumerate() {
        let item_path = format!("{path}[{index}]");
        let Some(row) = record_or_null(Some(item), &item_path, ACTION)? else {
            return Err(ReplyError::new(format!(
                "{ACTION}失败:{item_path} 不是对象"
            )));
        };
        out.push(MenuCommand {
            id: string_or_null(row.get("id"), &format!("{item_path}.id"), ACTION)?,
            name: name_or_null(row.get("name"), &format!("{item_path}.name"), ACTION)?,
            enabled: boolean_or_null(row.get("enabled"), &format!("{item_path}.enabled"), ACTION)?
                != Some(false),
        });
    }
    Ok(out)
}

fn parse_targets(value: Option<&Value>, path: &str) -> Result<Vec<MenuTarget>, ReplyError> {
    let raw = list_or_empty(value, path, ACTION)?;
    let mut out = Vec::with_capacity(raw.len());
    for (index, item) in raw.iter().enumerate() {
        let item_path = format!("{path}[{index}]");
        let Some(row) = record_or_null(Some(item), &item_path, ACTION)? else {
            return Err(ReplyError::new(format!(
                "{ACTION}失败:{item_path} 不是对象"
            )));
        };
        out.push(MenuTarget {
            name: name_or_null(row.get("name"), &format!("{item_path}.name"), ACTION)?,
            hp: int_or_null(row.get("hp"), &format!("{item_path}.hp"), ACTION)?,
            max_hp: int_or_null(row.get("maxHp"), &format!("{item_path}.maxHp"), ACTION)?,
            mp: int_or_null(row.get("mp"), &format!("{item_path}.mp"), ACTION)?,
        });
    }
    Ok(out)
}

fn parse_item_window(value: Option<&Value>) -> Result<Option<ItemWindow>, ReplyError> {
    let Some(body) = record_or_null(value, "menu.item", ACTION)? else {
        return Ok(None);
    };
    Ok(Some(ItemWindow {
        state: string_or_null(body.get("state"), "menu.item.state", ACTION)?,
        command_cursor: int_or_null(body.get("commandCursor"), "menu.item.commandCursor", ACTION)?,
        selected: name_or_null(body.get("selected"), "menu.item.selected", ACTION)?,
        rows: parse_rows(body.get("rows"), "menu.item.rows")?,
        list_cursor: int_or_null(body.get("listCursor"), "menu.item.listCursor", ACTION)?,
        targets: parse_targets(body.get("targets"), "menu.item.targets")?,
        target_cursor: int_or_null(body.get("targetCursor"), "menu.item.targetCursor", ACTION)?,
        target_mode: string_or_null(body.get("targetMode"), "menu.item.targetMode", ACTION)?,
    }))
}

fn parse_rows(value: Option<&Value>, path: &str) -> Result<Vec<ItemWindowRow>, ReplyError> {
    let raw = list_or_empty(value, path, ACTION)?;
    let mut out = Vec::with_capacity(raw.len());
    for (index, item) in raw.iter().enumerate() {
        let item_path = format!("{path}[{index}]");
        let Some(row) = record_or_null(Some(item), &item_path, ACTION)? else {
            return Err(ReplyError::new(format!(
                "{ACTION}失败:{item_path} 不是对象"
            )));
        };
        out.push(ItemWindowRow {
            name: name_or_null(row.get("name"), &format!("{item_path}.name"), ACTION)?,
            count: int_or_null(row.get("count"), &format!("{item_path}.count"), ACTION)?,
        });
    }
    Ok(out)
}

fn parse_magic_window(value: Option<&Value>) -> Result<Option<MagicWindow>, ReplyError> {
    let Some(body) = record_or_null(value, "menu.magic", ACTION)? else {
        return Ok(None);
    };
    Ok(Some(MagicWindow {
        state: string_or_null(body.get("state"), "menu.magic.state", ACTION)?,
        character: name_or_null(body.get("character"), "menu.magic.character", ACTION)?,
        commands: parse_magic_commands(body.get("commands"), "menu.magic.commands")?,
        command_cursor: int_or_null(
            body.get("commandCursor"),
            "menu.magic.commandCursor",
            ACTION,
        )?,
        abilities: parse_magic_abilities(body.get("abilities"), "menu.magic.abilities")?,
        ability_index: int_or_null(body.get("abilityIndex"), "menu.magic.abilityIndex", ACTION)?,
        ability_cursor: int_or_null(
            body.get("abilityCursor"),
            "menu.magic.abilityCursor",
            ACTION,
        )?,
        slot_ids: nullable_numbers_or_empty(body.get("slotIds"), "menu.magic.slotIds", ACTION)?,
        content_ids: nullable_numbers_or_empty(
            body.get("contentIds"),
            "menu.magic.contentIds",
            ACTION,
        )?,
        selected_id: int_or_null(body.get("selectedId"), "menu.magic.selectedId", ACTION)?,
        targets: parse_targets(body.get("targets"), "menu.magic.targets")?,
        target_cursor: int_or_null(body.get("targetCursor"), "menu.magic.targetCursor", ACTION)?,
        target_mode: string_or_null(body.get("targetMode"), "menu.magic.targetMode", ACTION)?,
    }))
}

fn parse_magic_commands(
    value: Option<&Value>,
    path: &str,
) -> Result<Vec<MagicCommand>, ReplyError> {
    let raw = list_or_empty(value, path, ACTION)?;
    let mut out = Vec::with_capacity(raw.len());
    for (index, item) in raw.iter().enumerate() {
        let item_path = format!("{path}[{index}]");
        let Some(row) = record_or_null(Some(item), &item_path, ACTION)? else {
            return Err(ReplyError::new(format!(
                "{ACTION}失败:{item_path} 不是对象"
            )));
        };
        out.push(MagicCommand {
            name: name_or_null(row.get("name"), &format!("{item_path}.name"), ACTION)?,
            enabled: boolean_or_null(row.get("enabled"), &format!("{item_path}.enabled"), ACTION)?
                != Some(false),
        });
    }
    Ok(out)
}

fn parse_magic_abilities(
    value: Option<&Value>,
    path: &str,
) -> Result<Vec<MagicAbility>, ReplyError> {
    let raw = list_or_empty(value, path, ACTION)?;
    let mut out = Vec::with_capacity(raw.len());
    for (index, item) in raw.iter().enumerate() {
        let item_path = format!("{path}[{index}]");
        let Some(row) = record_or_null(Some(item), &item_path, ACTION)? else {
            return Err(ReplyError::new(format!(
                "{ACTION}失败:{item_path} 不是对象"
            )));
        };
        out.push(MagicAbility {
            name: name_or_null(row.get("name"), &format!("{item_path}.name"), ACTION)?,
            id: int_or_null(row.get("id"), &format!("{item_path}.id"), ACTION)?,
            mp: int_or_null(row.get("mp"), &format!("{item_path}.mp"), ACTION)?,
            usable: boolean_or_null(row.get("usable"), &format!("{item_path}.usable"), ACTION)?,
        });
    }
    Ok(out)
}

fn parse_equipment_window(value: Option<&Value>) -> Result<Option<EquipmentWindow>, ReplyError> {
    let Some(body) = record_or_null(value, "menu.equipment", ACTION)? else {
        return Ok(None);
    };
    let raw_slots = list_or_empty(body.get("slots"), "menu.equipment.slots", ACTION)?;
    let mut slots = Vec::with_capacity(raw_slots.len());
    for (index, item) in raw_slots.iter().enumerate() {
        let path = format!("menu.equipment.slots[{index}]");
        let Some(row) = record_or_null(Some(item), &path, ACTION)? else {
            return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
        };
        slots.push(EquipmentSlot {
            slot: name_or_null(row.get("slot"), &format!("{path}.slot"), ACTION)?,
            item: name_or_null(row.get("item"), &format!("{path}.item"), ACTION)?,
            enabled: boolean_or_null(row.get("enabled"), &format!("{path}.enabled"), ACTION)?,
        });
    }
    Ok(Some(EquipmentWindow {
        state: string_or_null(body.get("state"), "menu.equipment.state", ACTION)?,
        command_cursor: int_or_null(
            body.get("commandCursor"),
            "menu.equipment.commandCursor",
            ACTION,
        )?,
        slot: name_or_null(body.get("slot"), "menu.equipment.slot", ACTION)?,
        slots,
        slot_cursor: int_or_null(body.get("slotCursor"), "menu.equipment.slotCursor", ACTION)?,
        candidates: parse_rows(body.get("candidates"), "menu.equipment.candidates")?,
        candidate_cursor: int_or_null(
            body.get("candidateCursor"),
            "menu.equipment.candidateCursor",
            ACTION,
        )?,
    }))
}

fn parse_job_window(value: Option<&Value>) -> Result<Option<JobWindow>, ReplyError> {
    let Some(body) = record_or_null(value, "menu.job", ACTION)? else {
        return Ok(None);
    };
    let grid = record_or_null(body.get("gridCursor"), "menu.job.gridCursor", ACTION)?;
    let grid_cursor = JobGridCursor {
        row: match grid {
            None => None,
            Some(map) => int_or_null(map.get("row"), "menu.job.gridCursor.row", ACTION)?,
        },
        col: match grid {
            None => None,
            Some(map) => int_or_null(map.get("col"), "menu.job.gridCursor.col", ACTION)?,
        },
    };
    // The bridge can write a null target row; it carries no name.
    let raw_targets = list_or_empty(body.get("targets"), "menu.job.targets", ACTION)?;
    let mut targets = Vec::with_capacity(raw_targets.len());
    for (index, item) in raw_targets.iter().enumerate() {
        if item.is_null() {
            continue;
        }
        if let Some(name) = name_or_null(Some(item), &format!("menu.job.targets[{index}]"), ACTION)?
        {
            targets.push(name);
        }
    }
    let raw_jobs = list_or_empty(body.get("jobs"), "menu.job.jobs", ACTION)?;
    let mut jobs = Vec::with_capacity(raw_jobs.len());
    for (index, item) in raw_jobs.iter().enumerate() {
        let path = format!("menu.job.jobs[{index}]");
        let Some(row) = record_or_null(Some(item), &path, ACTION)? else {
            return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
        };
        jobs.push(JobCell {
            index: int_or_null(row.get("index"), &format!("{path}.index"), ACTION)?,
            row: int_or_null(row.get("row"), &format!("{path}.row"), ACTION)?,
            col: int_or_null(row.get("col"), &format!("{path}.col"), ACTION)?,
            name: name_or_null(row.get("name"), &format!("{path}.name"), ACTION)?,
            enabled: boolean_or_null(row.get("enabled"), &format!("{path}.enabled"), ACTION)?
                != Some(false),
            active: boolean_or_false(row.get("active"), &format!("{path}.active"), ACTION)?,
            id: int_or_null(row.get("id"), &format!("{path}.id"), ACTION)?,
        });
    }
    Ok(Some(JobWindow {
        state: string_or_null(body.get("state"), "menu.job.state", ACTION)?,
        character: name_or_null(body.get("character"), "menu.job.character", ACTION)?,
        target_cursor: int_or_null(body.get("targetCursor"), "menu.job.targetCursor", ACTION)?,
        job_cursor: int_or_null(body.get("jobCursor"), "menu.job.jobCursor", ACTION)?,
        grid_cursor,
        max_column_count: int_or_null(
            body.get("maxColumnCount"),
            "menu.job.maxColumnCount",
            ACTION,
        )?,
        max_row_count: int_or_null(body.get("maxRowCount"), "menu.job.maxRowCount", ACTION)?,
        targets,
        jobs,
        popup: parse_job_popup(body.get("popup"))?,
    }))
}

fn parse_job_popup(value: Option<&Value>) -> Result<Option<JobPopup>, ReplyError> {
    let Some(body) = record_or_null(value, "menu.job.popup", ACTION)? else {
        return Ok(None);
    };
    let raw_commands = list_or_empty(body.get("commands"), "menu.job.popup.commands", ACTION)?;
    let mut commands = Vec::with_capacity(raw_commands.len());
    for (index, item) in raw_commands.iter().enumerate() {
        let path = format!("menu.job.popup.commands[{index}]");
        let Some(row) = record_or_null(Some(item), &path, ACTION)? else {
            return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
        };
        commands.push(JobPopupCommand {
            name: name_or_null(row.get("name"), &format!("{path}.name"), ACTION)?,
            enabled: boolean_or_null(row.get("enabled"), &format!("{path}.enabled"), ACTION)?
                != Some(false),
        });
    }
    Ok(Some(JobPopup {
        open: boolean_or_false(body.get("open"), "menu.job.popup.open", ACTION)?,
        job: name_or_null(body.get("job"), "menu.job.popup.job", ACTION)?,
        confirm: name_or_null(body.get("confirm"), "menu.job.popup.confirm", ACTION)?,
        cursor: int_or_null(body.get("cursor"), "menu.job.popup.cursor", ACTION)?,
        commands,
    }))
}
