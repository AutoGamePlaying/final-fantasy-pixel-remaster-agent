//! Field menus of the offline fake game (`docs/migration-plan.md` §2 principle 1, §4 and §6 M4;
//! `docs/rust-plan.md` §2 R2).
//!
//! Corresponds to TypeScript `src/io/sim/menus.ts`. The command, equipment, item, magic and
//! save-list replies follow `GameState.Menus.cs`. The main commands are the real game's full list
//! (11-10 real-machine ids), including ones this fake does not drive yet: selecting those reports
//! `假游戏还没实现「X」` instead of hiding them. Saving is available only on a world map or a save
//! point, and the fake game may write slot 20 only. Items restore HP/MP from the item data and
//! spend one; magic spends MP and heals. An absent rule is an error, never a guessed result. The
//! job window remains unsupported; shops live in [`super::shop`]. A script-opened naming box
//! exposes its default text so the story skill can confirm it.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ffpr_data::{GameItemDetails, ItemKind, TrilingualNames, item_by_id};
use serde_json::{Map, Value, json};
use thiserror::Error;

use crate::types::Reply;

use super::repository::{GameRepository, SimRepositoryError};
use super::state::{GameState, PartyMemberPatch, SimStateError};
use super::types::{
    EQUIPMENT_SLOTS, EquipmentSlot, GameScene, GameStateSnapshot, PartyMemberState,
};

const SAVE_SLOTS: [i64; 22] = [
    21, 22, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
];
const SAVE_SLOT: i64 = 20;

/// 11-10 real field-menu ids and names, in the order the game draws them.
const COMMANDS: [(&str, &str); 11] = [
    ("Item", "道具"),
    ("Magic", "魔法"),
    ("Equipment", "装备"),
    ("Job", "职业"),
    ("Ability", "能力"),
    ("Status", "状态"),
    ("Sort", "队形"),
    ("Config", "设定"),
    ("Interruption", "中断"),
    ("Save", "保存"),
    ("Load", "读取"),
];

/// The magic window's command rows: the game's ability groups, in menu order.
const MAGIC_COMMANDS: [(&str, &str); 5] = [
    ("White", "白魔法"),
    ("Black", "黑魔法"),
    ("TimeMagic", "时空魔法"),
    ("Summon", "召唤"),
    ("BlueMagic", "青魔法"),
];

/// The item command window's three rows (`使用` Use / `整理` Sort / `贵重物品` Key Items).
const ITEM_COMMANDS: [&str; 3] = ["使用", "整理", "贵重物品"];

/// The item list is a two-column grid, so Down/Up move two entries.
const ITEM_COLUMNS: isize = 2;

/// Task 91 uses this yield to compare a healing spell with an item; the fake game needs a
/// deterministic amount and the magic table carries only the MP cost.
const HEAL_PER_MP: i64 = 12;

/// Errors returned by [`SimMenus`] operations.
///
/// Chinese error messages match `src/io/sim/menus.ts` verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct SimMenusError(pub String);

impl SimMenusError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl From<SimStateError> for SimMenusError {
    fn from(error: SimStateError) -> Self {
        Self(error.0)
    }
}

impl From<SimRepositoryError> for SimMenusError {
    fn from(error: SimRepositoryError) -> Self {
        Self(error.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuStage {
    Closed,
    Top,
    EquipmentParty,
    EquipmentCommand,
    EquipmentSlots,
    EquipmentCandidates,
    ItemCommand,
    ItemList,
    ItemTarget,
    MagicParty,
    MagicCommand,
    MagicList,
    MagicTarget,
    SaveList,
    SaveConfirm,
}

struct Candidate {
    item_id: i64,
    name: String,
    count: i64,
}

struct ItemRow {
    item_id: i64,
    name: String,
    count: i64,
}

struct SpellRow {
    id: Option<i64>,
    name: String,
    mp: Option<i64>,
    cures: Vec<String>,
}

struct MagicCommandRow {
    name: &'static str,
    enabled: bool,
}

struct SimMenusInner {
    state: GameState,
    repository: GameRepository,
    stage: MenuStage,
    main_cursor: usize,
    party_cursor: usize,
    command_cursor: usize,
    slot_cursor: usize,
    candidate_cursor: usize,
    save_cursor: usize,
    confirm_yes: bool,
    item_command_cursor: usize,
    item_cursor: usize,
    item_target_cursor: usize,
    magic_command_cursor: usize,
    magic_ability_cursor: usize,
    magic_target_cursor: usize,
}

impl SimMenusInner {
    fn keys_reply<S: AsRef<str>>(&mut self, keys: &[S]) -> Result<Option<Reply>, SimMenusError> {
        let expanded = expand_keys(keys)?;
        if self.stage == MenuStage::Closed {
            if !expanded.iter().any(|key| is_open_key(key)) {
                return Ok(None);
            }
            for key in &expanded {
                self.key(key)?;
            }
            return Ok(Some(make_object([
                ("ok", json!(true)),
                ("sent", json!(keys.len())),
                ("via", json!("game")),
                ("error", Value::Null),
            ])));
        }
        for key in &expanded {
            self.key(key)?;
        }
        Ok(Some(make_object([
            ("ok", json!(true)),
            ("sent", json!(keys.len())),
            ("via", json!("game")),
            ("error", Value::Null),
        ])))
    }

    fn menu_reply(&self) -> Result<Reply, SimMenusError> {
        if self.stage == MenuStage::Closed {
            return Ok(closed_menu());
        }
        let mut commands = Vec::with_capacity(COMMANDS.len());
        for &(id, name) in &COMMANDS {
            commands.push(Value::Object(make_object([
                ("id", json!(id)),
                ("name", json!(name)),
                ("enabled", json!(self.command_enabled(id)?)),
            ])));
        }
        let party_cursor = if self.is_equipment() || self.is_magic() {
            json!(self.party_cursor)
        } else {
            Value::Null
        };
        let item = self.item_window()?;
        let magic = self.magic_window()?;
        let equipment = if self.is_equipment() {
            self.equipment_window()?
        } else {
            Value::Null
        };
        let menu = Value::Object(make_object([
            ("open", json!(true)),
            ("state", json!(self.menu_state())),
            ("commands", Value::Array(commands)),
            ("cursor", json!(self.main_cursor)),
            ("partyCursor", party_cursor),
            ("item", item),
            ("magic", magic),
            ("equipment", equipment),
            ("job", Value::Null),
        ]));
        Ok(make_object([("ok", json!(true)), ("menu", menu)]))
    }

    fn save_ui_reply(&self) -> Reply {
        let open = matches!(self.stage, MenuStage::SaveList | MenuStage::SaveConfirm);
        let current = if open {
            SAVE_SLOTS
                .get(self.save_cursor)
                .copied()
                .map_or(Value::Null, |slot| json!(slot))
        } else {
            Value::Null
        };
        let cursor = if open {
            json!(self.save_cursor)
        } else {
            Value::Null
        };
        let slots = if open { json!(SAVE_SLOTS) } else { json!([]) };
        let saveui = Value::Object(make_object([
            ("open", json!(open)),
            ("current", current),
            ("cursor", cursor),
            ("slots", slots),
        ]));
        make_object([("ok", json!(true)), ("saveui", saveui)])
    }

    fn leave_reply(&mut self) -> Option<Reply> {
        if self.stage == MenuStage::Closed {
            return None;
        }
        self.close();
        Some(make_object([
            ("ok", json!(true)),
            ("presses", json!(1)),
            ("error", Value::Null),
        ]))
    }

    fn key(&mut self, key: &str) -> Result<(), SimMenusError> {
        if is_open_key(key) {
            if self.stage == MenuStage::Closed && self.state.snapshot().scene == GameScene::Free {
                self.stage = MenuStage::Top;
                self.main_cursor = 0;
                self.state.set_scene(GameScene::Menu);
            } else if self.stage != MenuStage::Closed {
                self.close();
            }
            return Ok(());
        }
        if self.stage == MenuStage::Closed {
            return Ok(());
        }
        if is_cancel_key(key) {
            self.back();
            return Ok(());
        }
        if is_direction_key(key) {
            self.direction(key)?;
            return Ok(());
        }
        if is_confirm_key(key) {
            self.confirm()?;
            return Ok(());
        }
        Err(SimMenusError::new(format!("假游戏菜单还不支持按键 {key}")))
    }

    fn direction(&mut self, key: &str) -> Result<(), SimMenusError> {
        let delta: isize = if key == "Down" || key == "Right" {
            1
        } else if key == "Up" || key == "Left" {
            -1
        } else {
            0
        };
        match self.stage {
            MenuStage::Top => {
                self.main_cursor = move_cursor(self.main_cursor, delta, COMMANDS.len());
            }
            MenuStage::EquipmentParty | MenuStage::MagicParty => {
                let len = self.state.snapshot().party.len();
                self.party_cursor = move_cursor(self.party_cursor, delta, len);
            }
            MenuStage::EquipmentCommand => {
                self.command_cursor = move_cursor(self.command_cursor, delta, 3);
            }
            MenuStage::EquipmentSlots => {
                self.slot_cursor = move_cursor(self.slot_cursor, delta, EQUIPMENT_SLOTS.len());
            }
            MenuStage::EquipmentCandidates => {
                let len = self.candidates(None, None)?.len();
                self.candidate_cursor = move_cursor(self.candidate_cursor, delta, len);
            }
            MenuStage::ItemCommand => {
                self.item_command_cursor =
                    move_cursor(self.item_command_cursor, delta, ITEM_COMMANDS.len());
            }
            MenuStage::ItemList => {
                self.move_item_cursor(key)?;
            }
            MenuStage::ItemTarget => {
                let len = self.state.snapshot().party.len();
                self.item_target_cursor = move_cursor(self.item_target_cursor, delta, len);
            }
            MenuStage::MagicCommand => {
                self.magic_command_cursor =
                    move_cursor(self.magic_command_cursor, delta, MAGIC_COMMANDS.len());
            }
            MenuStage::MagicList => {
                let member = self.require_party_member(None)?;
                let len = self
                    .magic_abilities(&member, self.current_magic_school())
                    .len();
                self.magic_ability_cursor = move_cursor(self.magic_ability_cursor, delta, len);
            }
            MenuStage::MagicTarget => {
                let len = self.state.snapshot().party.len();
                self.magic_target_cursor = move_cursor(self.magic_target_cursor, delta, len);
            }
            MenuStage::SaveList => {
                self.save_cursor = move_cursor(self.save_cursor, delta, SAVE_SLOTS.len());
            }
            MenuStage::SaveConfirm => {
                if key == "Left" || key == "Right" {
                    self.confirm_yes = key == "Left";
                }
            }
            MenuStage::Closed => {}
        }
        Ok(())
    }

    fn move_item_cursor(&mut self, key: &str) -> Result<(), SimMenusError> {
        let length = self.item_rows()?.len();
        let delta = match key {
            "Down" => ITEM_COLUMNS,
            "Up" => -ITEM_COLUMNS,
            "Right" => 1,
            _ => -1,
        };
        self.item_cursor = move_cursor(self.item_cursor, delta, length);
        Ok(())
    }

    fn confirm(&mut self) -> Result<(), SimMenusError> {
        match self.stage {
            MenuStage::Top => self.confirm_top(),
            MenuStage::EquipmentParty => {
                self.require_party_member(None)?;
                self.command_cursor = 0;
                self.stage = MenuStage::EquipmentCommand;
                Ok(())
            }
            MenuStage::EquipmentCommand => self.confirm_equipment_command(),
            MenuStage::EquipmentSlots => {
                self.candidate_cursor = 0;
                self.stage = MenuStage::EquipmentCandidates;
                Ok(())
            }
            MenuStage::EquipmentCandidates => {
                let candidates = self.candidates(None, None)?;
                let Some(candidate) = candidates.get(self.candidate_cursor) else {
                    return Ok(());
                };
                let member = self.require_party_member(None)?;
                self.state.equip_item(
                    &member.name,
                    self.current_slot(),
                    Some(candidate.item_id),
                )?;
                self.stage = MenuStage::EquipmentSlots;
                Ok(())
            }
            MenuStage::ItemCommand => self.confirm_item_command(),
            MenuStage::ItemList => {
                self.item_target_cursor = 0;
                self.stage = MenuStage::ItemTarget;
                Ok(())
            }
            MenuStage::ItemTarget => self.use_item_on_target(),
            MenuStage::MagicParty => {
                self.require_party_member(None)?;
                self.magic_command_cursor = 0;
                self.stage = MenuStage::MagicCommand;
                Ok(())
            }
            MenuStage::MagicCommand => {
                let member = self.require_party_member(None)?;
                let commands = self.magic_commands(&member);
                if commands
                    .get(self.magic_command_cursor)
                    .is_none_or(|command| !command.enabled)
                {
                    return Ok(());
                }
                self.magic_ability_cursor = 0;
                self.stage = MenuStage::MagicList;
                Ok(())
            }
            MenuStage::MagicList => {
                self.magic_target_cursor = 0;
                self.stage = MenuStage::MagicTarget;
                Ok(())
            }
            MenuStage::MagicTarget => self.cast_on_target(),
            MenuStage::SaveList => self.confirm_save_slot(),
            MenuStage::SaveConfirm => {
                if self.confirm_yes {
                    self.write_save()?;
                } else {
                    self.stage = MenuStage::SaveList;
                }
                Ok(())
            }
            MenuStage::Closed => Ok(()),
        }
    }

    fn command_enabled(&self, id: &str) -> Result<bool, SimMenusError> {
        let snapshot = self.state.snapshot();
        match id {
            "Job" => Ok(!snapshot.unlocked_jobs.is_empty()),
            "Ability" => Ok(snapshot
                .party
                .iter()
                .any(|member| !member.skills.is_empty())),
            "Save" => self.can_save(),
            "Load" => Ok(true),
            _ => Ok(true),
        }
    }

    fn confirm_top(&mut self) -> Result<(), SimMenusError> {
        let Some(&(id, name)) = COMMANDS.get(self.main_cursor) else {
            return Err(SimMenusError::new("假游戏主菜单光标越界"));
        };
        match id {
            "Item" => {
                self.item_command_cursor = 0;
                self.stage = MenuStage::ItemCommand;
                Ok(())
            }
            "Magic" => {
                self.party_cursor = 0;
                self.stage = MenuStage::MagicParty;
                Ok(())
            }
            "Equipment" => {
                self.party_cursor = 0;
                self.stage = MenuStage::EquipmentParty;
                Ok(())
            }
            "Save" => {
                if !self.can_save()? {
                    return Ok(());
                }
                self.save_cursor = 0;
                self.stage = MenuStage::SaveList;
                Ok(())
            }
            _ => Err(SimMenusError::new(format!("假游戏还没实现「{name}」"))),
        }
    }

    fn confirm_item_command(&mut self) -> Result<(), SimMenusError> {
        let command = ITEM_COMMANDS.get(self.item_command_cursor).copied();
        if command == Some("使用") {
            self.item_cursor = 0;
            self.stage = MenuStage::ItemList;
            return Ok(());
        }
        Err(SimMenusError::new(format!(
            "假游戏还没实现「{}」",
            command.unwrap_or("道具命令")
        )))
    }

    fn confirm_equipment_command(&mut self) -> Result<(), SimMenusError> {
        let member = self.require_party_member(None)?;
        if self.command_cursor == 0 {
            self.slot_cursor = 0;
            self.stage = MenuStage::EquipmentSlots;
            return Ok(());
        }
        if self.command_cursor == 1 {
            return self.strongest(&member.name);
        }
        if self.command_cursor == 2 {
            for item in member.equipment.as_deref().unwrap_or(&[]) {
                self.state.equip_item(&member.name, item.slot, None)?;
            }
        }
        Ok(())
    }

    fn confirm_save_slot(&mut self) -> Result<(), SimMenusError> {
        let slot = SAVE_SLOTS.get(self.save_cursor).copied();
        if slot != Some(SAVE_SLOT) {
            let slot_text = slot.map_or_else(|| "undefined".to_owned(), |value| value.to_string());
            return Err(SimMenusError::new(format!(
                "假游戏只能写 20 号位，光标在 {slot_text} 号位，拒绝确认"
            )));
        }
        if self.state.snapshot().saved_game.is_some() {
            self.confirm_yes = false;
            self.stage = MenuStage::SaveConfirm;
            return Ok(());
        }
        self.write_save()
    }

    fn write_save(&mut self) -> Result<(), SimMenusError> {
        if SAVE_SLOTS.get(self.save_cursor).copied() != Some(SAVE_SLOT) {
            return Err(SimMenusError::new("假游戏存档前光标不在 20 号位，拒绝写入"));
        }
        self.close();
        self.state.record_save(SAVE_SLOT)?;
        Ok(())
    }

    fn back(&mut self) {
        match self.stage {
            MenuStage::Top | MenuStage::Closed => self.close(),
            MenuStage::EquipmentParty
            | MenuStage::SaveList
            | MenuStage::ItemCommand
            | MenuStage::MagicParty => {
                self.stage = MenuStage::Top;
            }
            MenuStage::EquipmentCommand => self.stage = MenuStage::EquipmentParty,
            MenuStage::EquipmentSlots => self.stage = MenuStage::EquipmentCommand,
            MenuStage::EquipmentCandidates => self.stage = MenuStage::EquipmentSlots,
            MenuStage::ItemList => self.stage = MenuStage::ItemCommand,
            MenuStage::ItemTarget => self.stage = MenuStage::ItemList,
            MenuStage::MagicCommand => self.stage = MenuStage::MagicParty,
            MenuStage::MagicList => self.stage = MenuStage::MagicCommand,
            MenuStage::MagicTarget => self.stage = MenuStage::MagicList,
            MenuStage::SaveConfirm => self.stage = MenuStage::SaveList,
        }
    }

    fn close(&mut self) {
        self.stage = MenuStage::Closed;
        if self.state.snapshot().scene == GameScene::Menu {
            self.state.set_scene(GameScene::Free);
        }
    }

    fn can_save(&self) -> Result<bool, SimMenusError> {
        let snapshot = self.state.snapshot();
        let Some(map) = self.repository.map(snapshot.position.map_id) else {
            return Err(SimMenusError::new(format!(
                "假游戏找不到地图 {}，不能判断存档",
                snapshot.position.map_id
            )));
        };
        if map.save_available == Some(true) || map.world.is_some() {
            return Ok(true);
        }
        if !self
            .repository
            .objects_on(map.id, snapshot.position.cell, None)
            .save_points
            .is_empty()
        {
            return Ok(true);
        }
        if map.save_available.is_none() {
            return Err(SimMenusError::new(format!(
                "地图 {} 的 saveAvailable 未知，不能判断是否可以存档",
                map.id
            )));
        }
        Ok(false)
    }

    fn item_rows(&self) -> Result<Vec<ItemRow>, SimMenusError> {
        let mut out = Vec::new();
        let data = self.repository.game_data();
        for stack in &self.state.snapshot().items {
            let Some(item) = item_by_id(data, stack.item_id).value else {
                return Err(SimMenusError::new(format!(
                    "假游戏找不到道具 {}",
                    stack.item_id
                )));
            };
            if matches!(item.kind, ItemKind::Other | ItemKind::Gil) {
                continue;
            }
            out.push(ItemRow {
                item_id: stack.item_id,
                name: item_name(&item.names),
                count: stack.count,
            });
        }
        Ok(out)
    }

    fn item_window(&self) -> Result<Value, SimMenusError> {
        if !self.is_item() {
            return Ok(Value::Null);
        }
        let rows = self.item_rows()?;
        let current = rows.get(self.item_cursor);
        let target = self.is_item_target();
        let state_label = match self.stage {
            MenuStage::ItemCommand => "CommandSelect",
            MenuStage::ItemTarget => "TargetSelect",
            _ => "UseSelect",
        };
        let command_cursor = if self.stage == MenuStage::ItemCommand {
            self.item_command_cursor
        } else {
            0
        };
        let selected = if self.stage == MenuStage::ItemCommand {
            Value::Null
        } else {
            current.map_or(Value::Null, |row| json!(row.name))
        };
        let rendered_rows = if self.stage == MenuStage::ItemCommand {
            Vec::new()
        } else {
            rows.iter()
                .map(|row| {
                    Value::Object(make_object([
                        ("name", json!(row.name)),
                        ("count", json!(row.count)),
                    ]))
                })
                .collect()
        };
        let list_cursor = if self.stage == MenuStage::ItemCommand {
            Value::Null
        } else {
            json!(self.item_cursor)
        };
        Ok(Value::Object(make_object([
            ("state", json!(state_label)),
            ("commandCursor", json!(command_cursor)),
            ("selected", selected),
            ("rows", Value::Array(rendered_rows)),
            ("listCursor", list_cursor),
            (
                "targets",
                Value::Array(if target { self.targets() } else { Vec::new() }),
            ),
            (
                "targetCursor",
                if target {
                    json!(self.item_target_cursor)
                } else {
                    Value::Null
                },
            ),
            (
                "targetMode",
                if target { json!("Single") } else { Value::Null },
            ),
        ])))
    }

    fn magic_window(&self) -> Result<Value, SimMenusError> {
        if !self.is_magic() || self.stage == MenuStage::MagicParty {
            return Ok(Value::Null);
        }
        let member = self.require_party_member(None)?;
        let is_list = self.is_magic_list();
        let is_target = self.is_magic_target();
        let abilities = if is_list {
            self.magic_abilities(&member, self.current_magic_school())
        } else {
            Vec::new()
        };
        let selected = abilities.get(self.magic_ability_cursor);
        let state_label = match self.stage {
            MenuStage::MagicCommand => "Command",
            MenuStage::MagicTarget => "UseTarget",
            _ => "MagicList",
        };
        let commands: Vec<Value> = self
            .magic_commands(&member)
            .into_iter()
            .map(|row| {
                Value::Object(make_object([
                    ("name", json!(row.name)),
                    ("enabled", json!(row.enabled)),
                ]))
            })
            .collect();
        let rendered_abilities: Vec<Value> = abilities
            .iter()
            .map(|spell| {
                let usable = spell.mp.is_none_or(|cost| member.mp >= cost);
                Value::Object(make_object([
                    ("name", json!(spell.name)),
                    ("id", option_i64_value(spell.id)),
                    ("mp", option_i64_value(spell.mp)),
                    ("usable", json!(usable)),
                ]))
            })
            .collect();
        let ids = |list: &[SpellRow]| -> Vec<Value> {
            list.iter()
                .map(|spell| option_i64_value(spell.id))
                .collect()
        };
        Ok(Value::Object(make_object([
            ("state", json!(state_label)),
            ("character", json!(member.name)),
            ("commands", Value::Array(commands)),
            ("commandCursor", json!(self.magic_command_cursor)),
            ("abilities", Value::Array(rendered_abilities)),
            (
                "abilityIndex",
                if is_list {
                    json!(self.magic_ability_cursor)
                } else {
                    Value::Null
                },
            ),
            (
                "abilityCursor",
                if is_list {
                    json!(self.magic_ability_cursor)
                } else {
                    Value::Null
                },
            ),
            (
                "slotIds",
                Value::Array(if is_list { ids(&abilities) } else { Vec::new() }),
            ),
            (
                "contentIds",
                Value::Array(if is_list { ids(&abilities) } else { Vec::new() }),
            ),
            (
                "selectedId",
                if is_list {
                    option_i64_value(selected.and_then(|spell| spell.id))
                } else {
                    Value::Null
                },
            ),
            (
                "targets",
                Value::Array(if is_target {
                    self.targets()
                } else {
                    Vec::new()
                }),
            ),
            (
                "targetCursor",
                if is_target {
                    json!(self.magic_target_cursor)
                } else {
                    Value::Null
                },
            ),
            (
                "targetMode",
                if is_target {
                    json!("Single")
                } else {
                    Value::Null
                },
            ),
        ])))
    }

    fn targets(&self) -> Vec<Value> {
        self.state
            .snapshot()
            .party
            .iter()
            .map(|member| {
                Value::Object(make_object([
                    ("name", json!(member.name)),
                    ("hp", json!(member.hp)),
                    ("maxHp", json!(member.max_hp)),
                    ("mp", json!(member.mp)),
                ]))
            })
            .collect()
    }

    fn magic_commands(&self, member: &PartyMemberState) -> Vec<MagicCommandRow> {
        MAGIC_COMMANDS
            .iter()
            .map(|&(school, name)| MagicCommandRow {
                name,
                enabled: !self.magic_abilities(member, school).is_empty(),
            })
            .collect()
    }

    fn magic_abilities(&self, member: &PartyMemberState, school: &str) -> Vec<SpellRow> {
        let data = self.repository.game_data();
        let mut out = Vec::new();
        for skill in &member.skills {
            let Some(row) = data
                .magic
                .iter()
                .find(|candidate| candidate.name.as_deref() == Some(skill.as_str()))
            else {
                continue;
            };
            if magic_school_key(row.school.as_deref()) != Some(school) {
                continue;
            }
            out.push(SpellRow {
                id: Some(row.id),
                name: row.name.clone().unwrap_or_else(|| skill.clone()),
                mp: row.mp,
                cures: row.cures.clone(),
            });
        }
        out
    }

    fn current_magic_school(&self) -> &'static str {
        MAGIC_COMMANDS
            .get(self.magic_command_cursor)
            .map_or("White", |&(school, _)| school)
    }

    fn use_item_on_target(&mut self) -> Result<(), SimMenusError> {
        let rows = self.item_rows()?;
        let Some(row) = rows.get(self.item_cursor) else {
            return Ok(());
        };
        let Some(item) = item_by_id(self.repository.game_data(), row.item_id).value else {
            return Err(SimMenusError::new(format!(
                "假游戏找不到道具 {}",
                row.item_id
            )));
        };
        let snapshot = self.state.snapshot();
        let Some(target) = snapshot.party.get(self.item_target_cursor) else {
            return Err(SimMenusError::new(format!(
                "假游戏道具菜单读不到第 {} 名队员",
                self.item_target_cursor
            )));
        };
        let name = item_name(&item.names);
        if is_revive_item(&item, &name) {
            if target.hp > 0 {
                return Err(SimMenusError::new(format!("「{name}」只能对倒下的人用")));
            }
            let amount = revive_amount(&item, target.max_hp);
            self.state.update_party_member(
                target.name.as_str(),
                PartyMemberPatch {
                    hp: Some(amount.min(target.max_hp).max(1)),
                    ..PartyMemberPatch::default()
                },
            )?;
        } else {
            if target.hp <= 0 {
                return Err(SimMenusError::new(format!(
                    "「{name}」不能对倒下的人用，要用不死鸟之尾"
                )));
            }
            let hp = restore_amount(&item, target.max_hp, target.hp, RestoreKind::Hp);
            let mp = restore_amount(&item, target.max_mp, target.mp, RestoreKind::Mp);
            let full_hp = item
                .restores
                .as_ref()
                .is_some_and(|restores| restores.full_hp == Some(true));
            let full_mp = item
                .restores
                .as_ref()
                .is_some_and(|restores| restores.full_mp == Some(true));
            if full_hp || full_mp || hp > 0 || mp > 0 {
                self.state.update_party_member(
                    target.name.as_str(),
                    PartyMemberPatch {
                        hp: Some((target.hp + hp).min(target.max_hp)),
                        mp: Some((target.mp + mp).min(target.max_mp)),
                        ..PartyMemberPatch::default()
                    },
                )?;
            } else if !item.cures.is_empty() {
                let statuses = target
                    .statuses
                    .iter()
                    .filter(|status| !item.cures.iter().any(|cure| cures_status(cure, status)))
                    .cloned()
                    .collect();
                self.state.update_party_member(
                    target.name.as_str(),
                    PartyMemberPatch {
                        statuses: Some(statuses),
                        ..PartyMemberPatch::default()
                    },
                )?;
            } else {
                return Err(SimMenusError::new(format!(
                    "假游戏的数据里没有「{name}」的效果，不能使用"
                )));
            }
        }
        self.state.remove_item(row.item_id, 1)?;
        let remaining = self.item_rows()?.len();
        self.item_cursor = self.item_cursor.min(remaining.saturating_sub(1));
        self.stage = MenuStage::ItemList;
        Ok(())
    }

    fn cast_on_target(&mut self) -> Result<(), SimMenusError> {
        let caster = self.require_party_member(None)?;
        let spells = self.magic_abilities(&caster, self.current_magic_school());
        let Some(spell) = spells.get(self.magic_ability_cursor) else {
            return Ok(());
        };
        let snapshot = self.state.snapshot();
        let Some(target) = snapshot.party.get(self.magic_target_cursor) else {
            return Err(SimMenusError::new(format!(
                "假游戏魔法菜单读不到第 {} 名队员",
                self.magic_target_cursor
            )));
        };
        let cost = spell.mp.unwrap_or(0);
        if caster.mp < cost {
            return Err(SimMenusError::new(format!(
                "假游戏：{} MP 不够放「{}」",
                caster.name, spell.name
            )));
        }
        let revive = is_revive_name(&spell.name);
        if revive && target.hp > 0 {
            return Err(SimMenusError::new(format!(
                "「{}」只能对倒下的人用",
                spell.name
            )));
        }
        if !revive && target.hp <= 0 {
            return Err(SimMenusError::new(format!(
                "「{}」不能对倒下的人用",
                spell.name
            )));
        }
        if cost > 0 {
            self.state.update_party_member(
                caster.name.as_str(),
                PartyMemberPatch {
                    mp: Some(caster.mp - cost),
                    ..PartyMemberPatch::default()
                },
            )?;
        }
        if revive {
            self.state.update_party_member(
                target.name.as_str(),
                PartyMemberPatch {
                    hp: Some((cost * HEAL_PER_MP).min(target.max_hp).max(1)),
                    ..PartyMemberPatch::default()
                },
            )?;
        } else if !spell.cures.is_empty() {
            let statuses = target
                .statuses
                .iter()
                .filter(|status| !spell.cures.iter().any(|cure| cures_status(cure, status)))
                .cloned()
                .collect();
            self.state.update_party_member(
                target.name.as_str(),
                PartyMemberPatch {
                    statuses: Some(statuses),
                    ..PartyMemberPatch::default()
                },
            )?;
        } else {
            self.state.update_party_member(
                target.name.as_str(),
                PartyMemberPatch {
                    hp: Some((target.hp + (cost * HEAL_PER_MP).max(1)).min(target.max_hp)),
                    ..PartyMemberPatch::default()
                },
            )?;
        }
        self.stage = MenuStage::MagicList;
        Ok(())
    }

    fn strongest(&self, member_name: &str) -> Result<(), SimMenusError> {
        for slot in EQUIPMENT_SLOTS {
            let member = self.require_party_member(Some(member_name))?;
            let current_id = member
                .equipment
                .as_deref()
                .and_then(|equipment| equipment.iter().find(|item| item.slot == slot))
                .map(|item| item.item_id);
            let current = match current_id {
                None => None,
                Some(id) => Some(self.repository.equipment_definition(id)?),
            };
            let mut best = current;
            let mut best_id = current_id;
            for candidate in self.candidates(Some(&member), Some(slot))? {
                let definition = self.repository.equipment_definition(candidate.item_id)?;
                if let Some(current_best) = &best
                    && definition.power <= current_best.power
                {
                    continue;
                }
                best = Some(definition);
                best_id = Some(candidate.item_id);
            }
            if best_id != current_id {
                self.state.equip_item(member_name, slot, best_id)?;
            }
        }
        Ok(())
    }

    fn candidates(
        &self,
        member: Option<&PartyMemberState>,
        slot: Option<EquipmentSlot>,
    ) -> Result<Vec<Candidate>, SimMenusError> {
        let owned_member;
        let member = match member {
            Some(member) => member,
            None => {
                owned_member = self.require_party_member(None)?;
                &owned_member
            }
        };
        let slot = slot.unwrap_or_else(|| self.current_slot());
        let mut out = Vec::new();
        for stack in &self.state.snapshot().items {
            let Some(item) = item_by_id(self.repository.game_data(), stack.item_id).value else {
                continue;
            };
            if !matches!(item.kind, ItemKind::Weapon | ItemKind::Armor) {
                continue;
            }
            let definition = self.repository.equipment_definition(stack.item_id)?;
            if !definition.slots.contains(&slot) {
                continue;
            }
            if definition.kind == super::repository::EquipmentKind::Weapon
                && slot != EquipmentSlot::Weapon
            {
                continue;
            }
            if !self.repository.can_equip(member, &definition)? {
                continue;
            }
            out.push(Candidate {
                item_id: stack.item_id,
                name: definition.name,
                count: stack.count,
            });
        }
        Ok(out)
    }

    fn equipment_window(&self) -> Result<Value, SimMenusError> {
        let member = self.require_party_member(None)?;
        let candidates = if self.stage == MenuStage::EquipmentCandidates {
            self.candidates(None, None)?
        } else {
            Vec::new()
        };
        let state_label = match self.stage {
            MenuStage::EquipmentCommand => "Command",
            MenuStage::EquipmentSlots => "Slot",
            MenuStage::EquipmentCandidates => "Item",
            _ => "Select",
        };
        let mut slots = Vec::with_capacity(EQUIPMENT_SLOTS.len());
        for slot in EQUIPMENT_SLOTS {
            let equipped = self.equipped_name(&member, slot)?;
            slots.push(Value::Object(make_object([
                ("slot", json!(slot.as_str())),
                ("item", equipped.map_or(Value::Null, |name| json!(name))),
                ("enabled", json!(true)),
            ])));
        }
        let rendered_candidates: Vec<Value> = candidates
            .into_iter()
            .map(|candidate| {
                Value::Object(make_object([
                    ("name", json!(candidate.name)),
                    ("count", json!(candidate.count)),
                ]))
            })
            .collect();
        Ok(Value::Object(make_object([
            ("state", json!(state_label)),
            (
                "commandCursor",
                if self.stage == MenuStage::EquipmentCommand {
                    json!(self.command_cursor)
                } else {
                    Value::Null
                },
            ),
            ("slot", json!(self.current_slot().as_str())),
            ("slots", Value::Array(slots)),
            (
                "slotCursor",
                if matches!(
                    self.stage,
                    MenuStage::EquipmentSlots | MenuStage::EquipmentCandidates
                ) {
                    json!(self.slot_cursor)
                } else {
                    Value::Null
                },
            ),
            ("candidates", Value::Array(rendered_candidates)),
            (
                "candidateCursor",
                if self.stage == MenuStage::EquipmentCandidates {
                    json!(self.candidate_cursor)
                } else {
                    Value::Null
                },
            ),
        ])))
    }

    fn equipped_name(
        &self,
        member: &PartyMemberState,
        slot: EquipmentSlot,
    ) -> Result<Option<String>, SimMenusError> {
        let Some(item_id) = member
            .equipment
            .as_deref()
            .and_then(|equipment| equipment.iter().find(|item| item.slot == slot))
            .map(|item| item.item_id)
        else {
            return Ok(None);
        };
        Ok(Some(self.repository.equipment_definition(item_id)?.name))
    }

    fn require_party_member(&self, name: Option<&str>) -> Result<PartyMemberState, SimMenusError> {
        let party = self.state.snapshot().party;
        let found = match name {
            None => party.get(self.party_cursor).cloned(),
            Some(wanted) => party.into_iter().find(|row| row.name == wanted),
        };
        found.ok_or_else(|| match name {
            Some(wanted) => SimMenusError::new(format!("假游戏装备菜单读不到队员 {wanted}")),
            None => SimMenusError::new(format!("假游戏装备菜单读不到队员 {}", self.party_cursor)),
        })
    }

    fn current_slot(&self) -> EquipmentSlot {
        EQUIPMENT_SLOTS
            .get(self.slot_cursor)
            .copied()
            .unwrap_or(EquipmentSlot::Weapon)
    }

    fn is_equipment(&self) -> bool {
        matches!(
            self.stage,
            MenuStage::EquipmentParty
                | MenuStage::EquipmentCommand
                | MenuStage::EquipmentSlots
                | MenuStage::EquipmentCandidates
        )
    }

    fn is_item(&self) -> bool {
        matches!(
            self.stage,
            MenuStage::ItemCommand | MenuStage::ItemList | MenuStage::ItemTarget
        )
    }

    fn is_item_target(&self) -> bool {
        self.stage == MenuStage::ItemTarget
    }

    fn is_magic(&self) -> bool {
        matches!(
            self.stage,
            MenuStage::MagicParty
                | MenuStage::MagicCommand
                | MenuStage::MagicList
                | MenuStage::MagicTarget
        )
    }

    fn is_magic_list(&self) -> bool {
        matches!(self.stage, MenuStage::MagicList | MenuStage::MagicTarget)
    }

    fn is_magic_target(&self) -> bool {
        self.stage == MenuStage::MagicTarget
    }

    fn menu_state(&self) -> &'static str {
        if self.is_equipment() {
            return "Equipment";
        }
        if self.is_item() {
            return "Item";
        }
        if self.is_magic() {
            return "Magic";
        }
        if matches!(self.stage, MenuStage::SaveList | MenuStage::SaveConfirm) {
            return "Save";
        }
        "Main"
    }
}

/// Thread-safe handle to the offline field menu state machine.
///
/// Cloning shares the underlying mutable cursors and menu stage (via `Arc<Mutex<_>>`), matching
/// TypeScript's shared `SimMenus` instance inside `createSimGameIO`.
#[derive(Clone)]
pub struct SimMenus {
    inner: Arc<Mutex<SimMenusInner>>,
}

impl std::fmt::Debug for SimMenus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.lock();
        formatter
            .debug_struct("SimMenus")
            .field("stage", &inner.stage)
            .field("main_cursor", &inner.main_cursor)
            .finish()
    }
}

impl SimMenus {
    /// Creates a closed field menu bound to `state` and `repository`.
    pub fn new(state: GameState, repository: GameRepository) -> Self {
        Self {
            inner: Arc::new(Mutex::new(SimMenusInner {
                state,
                repository,
                stage: MenuStage::Closed,
                main_cursor: 0,
                party_cursor: 0,
                command_cursor: 0,
                slot_cursor: 0,
                candidate_cursor: 0,
                save_cursor: 0,
                confirm_yes: false,
                item_command_cursor: 0,
                item_cursor: 0,
                item_target_cursor: 0,
                magic_command_cursor: 0,
                magic_ability_cursor: 0,
                magic_target_cursor: 0,
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, SimMenusInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Processes key specs when the menu is open or an open key is included; returns `Ok(None)`
    /// otherwise.
    pub fn keys_reply<S: AsRef<str>>(&self, keys: &[S]) -> Result<Option<Reply>, SimMenusError> {
        self.lock().keys_reply(keys)
    }

    /// Builds the `query("menu")` reply payload matching `bridge/src/GameState.Menus.cs`.
    pub fn menu_reply(&self) -> Result<Reply, SimMenusError> {
        self.lock().menu_reply()
    }

    /// Builds the `query("saveui")` reply payload.
    pub fn save_ui_reply(&self) -> Reply {
        self.lock().save_ui_reply()
    }

    /// Closes the field menu when open; returns `None` while closed.
    pub fn leave_reply(&self) -> Option<Reply> {
        self.lock().leave_reply()
    }
}

#[derive(Clone, Copy)]
enum RestoreKind {
    Hp,
    Mp,
}

fn is_confirm_key(key: &str) -> bool {
    matches!(key, "Enter" | "TextEnter")
}

fn is_cancel_key(key: &str) -> bool {
    matches!(key, "Backspace" | "Escape" | "Cancel")
}

fn is_open_key(key: &str) -> bool {
    matches!(key, "Tab" | "PadStart" | "PadWest")
}

fn is_direction_key(key: &str) -> bool {
    matches!(key, "Up" | "Down" | "Left" | "Right")
}

/// The bridge sends condition ids in English; the party status list uses the game's words.
fn status_name(cure: &str) -> Option<&'static str> {
    match cure {
        "Poison" => Some("毒"),
        "Silence" => Some("沉默"),
        "Sleep" => Some("睡眠"),
        "Paralysis" => Some("麻痹"),
        "Blind" => Some("黑暗"),
        "Mineralization" => Some("石化"),
        "SlowlyMineralization" => Some("渐渐石化"),
        "Confusion" => Some("混乱"),
        "Slow" => Some("减速"),
        "Stop" => Some("停止"),
        "Zombie" => Some("僵尸"),
        "Frog" => Some("青蛙"),
        "Child" => Some("迷你"),
        "Pig" => Some("猪"),
        "Aging" => Some("老化"),
        "Bersak" => Some("狂暴"),
        "Curse" => Some("诅咒"),
        "UnableFight" => Some("战斗不能"),
        "Dying" => Some("濒死"),
        _ => None,
    }
}

fn item_name(names: &TrilingualNames) -> String {
    names
        .zhc
        .as_deref()
        .or(names.en.as_deref())
        .or(names.ja.as_deref())
        .unwrap_or("未知道具")
        .to_owned()
}

fn is_revive_item(item: &GameItemDetails, name: &str) -> bool {
    item.revive.is_some() || item.type_value == Some(3) || is_revive_name(name)
}

/// `0` means "no recovery of this kind"; full/percent values are resolved against the target.
fn restore_amount(item: &GameItemDetails, max: i64, current: i64, kind: RestoreKind) -> i64 {
    let Some(restores) = &item.restores else {
        return 0;
    };
    let full = match kind {
        RestoreKind::Hp => restores.full_hp,
        RestoreKind::Mp => restores.full_mp,
    };
    if full == Some(true) {
        return (max - current).max(0);
    }
    let fixed = match kind {
        RestoreKind::Hp => restores.hp,
        RestoreKind::Mp => restores.mp,
    };
    if let Some(amount) = fixed
        && amount > 0
    {
        return amount;
    }
    let percent = match kind {
        RestoreKind::Hp => restores.hp_percent,
        RestoreKind::Mp => restores.mp_percent,
    };
    match percent {
        None => 0,
        Some(pct) => (((max as f64) * pct) / 100.0).floor() as i64,
    }
}

fn revive_amount(item: &GameItemDetails, max_hp: i64) -> i64 {
    let fallback = || {
        item.restores
            .as_ref()
            .and_then(|restores| restores.hp)
            .unwrap_or(1)
    };
    let Some(revive) = &item.revive else {
        return fallback();
    };
    if revive.full_hp == Some(true) {
        return max_hp;
    }
    if let Some(hp) = revive.hp
        && hp > 0
    {
        return hp;
    }
    if let Some(hp_percent) = revive.hp_percent {
        return ((((max_hp as f64) * hp_percent) / 100.0).floor() as i64).max(1);
    }
    fallback()
}

fn is_revive_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("不死鸟")
        || lower.contains("凤凰")
        || lower.contains("phoenix")
        || lower.contains("raise")
        || lower.contains("arise")
        || lower.contains("复活")
}

fn cures_status(cure: &str, status: &str) -> bool {
    let wanted = status_name(cure).unwrap_or(cure);
    status == wanted || status.contains(wanted) || wanted.contains(status)
}

fn magic_school_key(school: Option<&str>) -> Option<&'static str> {
    let text = school.unwrap_or("").to_lowercase();
    if text.contains("white") || text.contains('白') {
        return Some("White");
    }
    if text.contains("black") || text.contains('黑') {
        return Some("Black");
    }
    if text.contains("time") || text.contains('时') {
        return Some("TimeMagic");
    }
    if text.contains("summon") || text.contains("召唤") {
        return Some("Summon");
    }
    if text.contains("blue") || text.contains('青') {
        return Some("BlueMagic");
    }
    None
}

fn expand_keys<S: AsRef<str>>(keys: &[S]) -> Result<Vec<String>, SimMenusError> {
    let mut expanded = Vec::new();
    for raw in keys {
        let spec = raw.as_ref();
        let (name, count) = parse_key_spec(spec)?;
        for _ in 0..count {
            expanded.push(name.to_owned());
        }
    }
    Ok(expanded)
}

/// Mirrors `/^([^:*]+)(?::\d+)?(?:\*(\d+))?$/` from `src/io/sim/menus.ts`.
fn parse_key_spec(spec: &str) -> Result<(&str, usize), SimMenusError> {
    let bad_format = || SimMenusError::new(format!("假游戏菜单读不懂按键 {spec}"));
    let split_at = spec.find([':', '*']).unwrap_or(spec.len());
    let name = &spec[..split_at];
    if name.is_empty() {
        return Err(bad_format());
    }
    let mut rest = &spec[split_at..];
    if let Some(after_colon) = rest.strip_prefix(':') {
        let digits = after_colon.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return Err(bad_format());
        }
        rest = &after_colon[digits..];
    }
    let count = if let Some(after_star) = rest.strip_prefix('*') {
        let digits = after_star.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || digits != after_star.len() {
            return Err(bad_format());
        }
        let parsed = after_star
            .parse::<usize>()
            .map_err(|_| SimMenusError::new(format!("假游戏菜单按键次数不对：{spec}")))?;
        if parsed < 1 {
            return Err(SimMenusError::new(format!(
                "假游戏菜单按键次数不对：{spec}"
            )));
        }
        parsed
    } else if !rest.is_empty() {
        return Err(bad_format());
    } else {
        1
    };
    Ok((name, count))
}

fn move_cursor(current: usize, delta: isize, length: usize) -> usize {
    if length == 0 {
        return current;
    }
    let next = (current as isize + delta).clamp(0, (length - 1) as isize);
    next as usize
}

fn option_i64_value(value: Option<i64>) -> Value {
    match value {
        None => Value::Null,
        Some(number) => json!(number),
    }
}

fn make_object<const N: usize>(entries: [(&'static str, Value); N]) -> Map<String, Value> {
    let mut map = Map::with_capacity(N);
    for (key, value) in entries {
        map.insert(key.to_owned(), value);
    }
    map
}

fn closed_menu() -> Reply {
    let menu = Value::Object(make_object([
        ("open", json!(false)),
        ("state", Value::Null),
        ("commands", json!([])),
        ("cursor", Value::Null),
        ("partyCursor", Value::Null),
        ("item", Value::Null),
        ("magic", Value::Null),
        ("equipment", Value::Null),
        ("job", Value::Null),
    ]));
    make_object([("ok", json!(true)), ("menu", menu)])
}

/// Builds the `query("textinput")` reply payload for a script-opened naming box.
pub fn text_input_reply(snapshot: &GameStateSnapshot) -> Reply {
    if snapshot.scene != GameScene::NameInput {
        let textinput = Value::Object(make_object([("open", json!(false)), ("fields", json!([]))]));
        return make_object([("ok", json!(true)), ("textinput", textinput)]);
    }
    let Some(name_input) = &snapshot.name_input else {
        let textinput = Value::Object(make_object([("open", json!(false)), ("fields", json!([]))]));
        return make_object([("ok", json!(true)), ("textinput", textinput)]);
    };
    let field = Value::Object(make_object([
        ("name", json!(name_input)),
        ("text", json!(name_input)),
        ("focused", json!(true)),
    ]));
    let textinput = Value::Object(make_object([
        ("open", json!(true)),
        ("fields", Value::Array(vec![field])),
    ]));
    make_object([("ok", json!(true)), ("textinput", textinput)])
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use ffpr_data::shared::Env;
    use ffpr_data::{GameData, GameItemDetails, ItemRevive, TrilingualNames};
    use serde_json::{Value, json};

    use crate::replies::{parse_menu, parse_save_ui, parse_text_input};
    use crate::sim::repository::GameRepository;
    use crate::sim::state::GameState;
    use crate::sim::testing::{FieldStateOptions, repository_and_data, state_at, test_party};
    use crate::sim::types::{
        EquipmentSlot, EquippedItem, Facing, GameScene, GameStateInit, ItemStack, PartyMemberState,
        PositionState,
    };

    use super::{SimMenus, text_input_reply};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempExportRoot {
        path: PathBuf,
    }

    impl TempExportRoot {
        fn new(label: &str) -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ffpr-sim-menus-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        fn env(&self) -> Env {
            let root = self.path.to_string_lossy().into_owned();
            Env::from_pairs([
                ("FFPR_DEPS", root.as_str()),
                ("FFPR_GAME_EXPORT", root.as_str()),
            ])
        }
    }

    impl Drop for TempExportRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn member_with_overrides(
        hp: i64,
        max_hp: i64,
        mp: i64,
        max_mp: i64,
        skills: Vec<String>,
    ) -> PartyMemberState {
        let mut base = test_party().into_iter().next().expect("test hero");
        base.hp = hp;
        base.max_hp = max_hp;
        base.mp = mp;
        base.max_mp = max_mp;
        base.skills = skills;
        base
    }

    fn state_with(party: Vec<PartyMemberState>, items: Vec<ItemStack>) -> GameState {
        let mut init = GameStateInit::new(PositionState {
            map_id: 5,
            cell: [1, 1],
            layer: Some(1),
            facing: Facing::Right,
        });
        init.party = Some(party);
        init.items = Some(items);
        GameState::new(init).expect("menu test state")
    }

    fn data_with_item(data: &GameData, item: GameItemDetails) -> GameData {
        let mut updated = data.clone();
        updated.indexes.items.insert(item.id, vec![item.clone()]);
        updated.items.push(item);
        updated
    }

    // --- Ported from test/io/sim/menus.test.ts (SimMenus unit portion) ---

    #[test]
    fn closed_menu_saveui_and_textinput_report_their_real_closed_shapes() {
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let menus = SimMenus::new(state.clone(), repository);

        let menu_raw = menus.menu_reply().expect("closed menu");
        let save_raw = menus.save_ui_reply();
        let input_raw = text_input_reply(&state.snapshot());

        assert!(
            !parse_menu(&Value::Object(menu_raw))
                .expect("parse menu")
                .open
        );
        assert!(
            !parse_save_ui(&Value::Object(save_raw))
                .expect("parse saveui")
                .open
        );
        assert!(
            !parse_text_input(&Value::Object(input_raw))
                .expect("parse textinput")
                .open
        );

        state.set_name_input("巴兹").expect("open naming box");
        let opened = parse_text_input(&Value::Object(text_input_reply(&state.snapshot())))
            .expect("parse open textinput");
        assert!(opened.open);
        assert_eq!(opened.fields.len(), 1);
        assert_eq!(opened.fields[0].name.as_deref(), Some("巴兹"));
        assert_eq!(opened.fields[0].text.as_deref(), Some("巴兹"));
        assert!(opened.fields[0].focused);
    }

    #[test]
    fn the_field_menu_lists_the_real_games_full_command_bar() {
        let (repository, _) = repository_and_data();
        let state = state_at(4, [1, 1], FieldStateOptions::default());
        let menus = SimMenus::new(state, repository);

        menus.keys_reply(&["Tab"]).expect("open menu");
        let parsed =
            parse_menu(&Value::Object(menus.menu_reply().expect("menu reply"))).expect("parse");
        let rows: Vec<(&str, &str, bool)> = parsed
            .commands
            .iter()
            .map(|command| {
                (
                    command.id.as_deref().unwrap_or(""),
                    command.name.as_deref().unwrap_or(""),
                    command.enabled,
                )
            })
            .collect();
        assert_eq!(
            rows,
            vec![
                ("Item", "道具", true),
                ("Magic", "魔法", true),
                ("Equipment", "装备", true),
                ("Job", "职业", false),
                ("Ability", "能力", false),
                ("Status", "状态", true),
                ("Sort", "队形", true),
                ("Config", "设定", true),
                ("Interruption", "中断", true),
                ("Save", "保存", false),
                ("Load", "读取", true),
            ]
        );
    }

    #[test]
    fn save_is_grey_where_neither_free_saving_nor_a_save_point_is_available() {
        let (repository, _) = repository_and_data();
        let state = state_at(4, [1, 1], FieldStateOptions::default());
        let menus = SimMenus::new(state.clone(), repository);

        menus.keys_reply(&["Tab"]).expect("open menu");
        let parsed =
            parse_menu(&Value::Object(menus.menu_reply().expect("menu reply"))).expect("parse");
        assert_eq!(
            parsed
                .commands
                .iter()
                .find(|command| command.id.as_deref() == Some("Save"))
                .map(|command| command.enabled),
            Some(false)
        );
        // Confirming Save on a non-saveable map does not enter saveList.
        menus.keys_reply(&["Down*9", "Enter"]).expect("try save");
        assert!(
            !parse_save_ui(&Value::Object(menus.save_ui_reply()))
                .expect("saveui")
                .open
        );
        assert_eq!(state.snapshot().saved_game, None);
        menus.leave_reply().expect("leave menu");
        assert_eq!(state.snapshot().scene, GameScene::Free);
    }

    #[test]
    fn saving_writes_slot_20_on_a_save_point_without_free_map_saving_and_rejects_other_slots() {
        let (_, data) = repository_and_data();
        let mut modified = (*data).clone();
        for map in &mut modified.maps {
            if map.id == 2 {
                map.file.save_available = Some(false);
            }
        }
        if let Some(rows) = modified.indexes.maps.get_mut(&2) {
            for row in rows {
                row.file.save_available = Some(false);
            }
        }
        let repository = GameRepository::new(modified, None);
        let state = state_at(2, [3, 3], FieldStateOptions::default());
        state.add_item(20, 1).expect("add item");
        let menus = SimMenus::new(state.clone(), repository);

        // Open save list -> cursor starts at slot 21; confirming non-20 slot fails.
        menus
            .keys_reply(&["Tab", "Down*9", "Enter"])
            .expect("open save list");
        let saveui = parse_save_ui(&Value::Object(menus.save_ui_reply())).expect("saveui");
        assert!(saveui.open);
        assert_eq!(saveui.current, Some(21));
        let err = menus
            .keys_reply(&["Enter"])
            .expect_err("slot 21 must be rejected");
        assert!(err.to_string().contains("拒绝确认"), "{err}");
        assert_eq!(state.snapshot().saves, 0);

        // Move 21 steps down to slot 20 and confirm -> closes menu before recording save.
        menus
            .keys_reply(&["Down*21", "Enter"])
            .expect("save slot 20");
        let snapshot = state.snapshot();
        assert_eq!(snapshot.saves, 1);
        let saved = snapshot.saved_game.expect("saved game");
        assert_eq!(saved.slot, 20);
        assert_eq!(saved.state.scene, GameScene::Free);
        assert_eq!(saved.state.position.cell, [3, 3]);
        assert_eq!(
            saved.state.items,
            vec![ItemStack {
                item_id: 20,
                count: 1
            }]
        );

        // Second save opens overwrite confirmation; default is No, Left selects Yes.
        menus
            .keys_reply(&[
                "Tab", "Down*9", "Enter", "Down*21", "Enter", "Left", "Enter",
            ])
            .expect("overwrite slot 20");
        assert_eq!(state.snapshot().saves, 2);
    }

    #[test]
    fn choosing_a_command_the_fake_game_has_not_implemented_reports_it_by_name() {
        let (repository, _) = repository_and_data();
        let state = state_at(4, [1, 1], FieldStateOptions::default());
        let menus = SimMenus::new(state, repository);

        let err = menus
            .keys_reply(&["Tab", "Down*3", "Enter"])
            .expect_err("Job unimplemented");
        assert!(err.to_string().contains("假游戏还没实现「职业」"), "{err}");
    }

    // --- Ported from test/io/sim/field-items.test.ts & field-menus.test.ts (SimMenus unit) ---

    #[test]
    fn using_recovery_potion_phoenix_down_and_white_magic_updates_party_and_bag() {
        let (repository, data) = repository_and_data();

        // 1. Recovery potion raises HP by data value (100) and spends one.
        let potion_state = state_with(
            vec![member_with_overrides(30, 200, 5, 5, Vec::new())],
            vec![ItemStack {
                item_id: 10,
                count: 2,
            }],
        );
        let potion_menus = SimMenus::new(potion_state.clone(), repository);
        potion_menus
            .keys_reply(&["Tab", "Enter", "Enter", "Enter", "Enter"])
            .expect("use potion");
        let after_potion = potion_state.snapshot();
        assert_eq!(after_potion.party[0].hp, 130);
        assert_eq!(
            after_potion.items,
            vec![ItemStack {
                item_id: 10,
                count: 1
            }]
        );

        // 2. Phoenix Down revives a fallen member to 25% of max HP and removes item.
        let base_potion = data
            .items
            .iter()
            .find(|item| item.id == 10)
            .cloned()
            .expect("fixture potion");
        let phoenix = GameItemDetails {
            id: 55,
            type_value: Some(3),
            names: TrilingualNames {
                ja: Some("フェニックスの尾".to_owned()),
                en: Some("Phoenix Down".to_owned()),
                zhc: Some("不死鸟之尾".to_owned()),
            },
            cures: Vec::new(),
            restores: None,
            revive: Some(ItemRevive {
                hp: None,
                hp_percent: Some(25.0),
                full_hp: None,
            }),
            ..base_potion
        };
        let phoenix_repo = GameRepository::new(data_with_item(&data, phoenix), None);
        let phoenix_state = state_with(
            vec![member_with_overrides(0, 100, 5, 5, Vec::new())],
            vec![ItemStack {
                item_id: 55,
                count: 1,
            }],
        );
        let phoenix_menus = SimMenus::new(phoenix_state.clone(), phoenix_repo);
        phoenix_menus
            .keys_reply(&["Tab", "Enter", "Enter", "Enter", "Enter"])
            .expect("use phoenix down");
        let after_phoenix = phoenix_state.snapshot();
        assert_eq!(after_phoenix.party[0].hp, 25);
        assert!(after_phoenix.items.is_empty());

        // 3. White healing magic spends MP and heals 12 HP per MP (4 * 12 = 48).
        let mut magic_data = (*data).clone();
        let mut cure = magic_data.magic[0].clone();
        cure.id = 902;
        cure.name = Some("治疗".to_owned());
        cure.school = Some("White".to_owned());
        cure.mp = Some(4);
        cure.cures.clear();
        magic_data.magic.push(cure);
        let magic_repo = GameRepository::new(magic_data, None);
        let magic_state = state_with(
            vec![member_with_overrides(
                50,
                100,
                10,
                10,
                vec!["治疗".to_owned()],
            )],
            Vec::new(),
        );
        let magic_menus = SimMenus::new(magic_state.clone(), magic_repo);
        magic_menus
            .keys_reply(&["Tab", "Down", "Enter", "Enter", "Enter", "Enter", "Enter"])
            .expect("cast cure");
        let healed = &magic_state.snapshot().party[0];
        assert_eq!(healed.hp, 98);
        assert_eq!(healed.mp, 6);
    }

    #[tokio::test]
    async fn equipment_strongest_and_manual_selection_respect_job_rules() {
        let (_, data) = repository_and_data();
        let temp = TempExportRoot::new("equip");
        let export_dir = temp.path.join("ff1").join("export");
        let master = export_dir.join("Data").join("Master");
        fs::create_dir_all(&master).expect("mkdir master");
        fs::write(
            export_dir.join("manifest.json"),
            serde_json::to_string_pretty(&json!({
                "tool": "ffpr-export",
                "toolVersion": "0.0.0-test",
                "command": "export",
                "status": "completed",
                "game": { "id": "ff1" },
                "steamBuildId": "test-build-1",
                "failures": []
            }))
            .expect("manifest"),
        )
        .expect("write manifest");
        fs::write(
            master.join("weapon.csv"),
            "id,equip_job_group_id,parts_group_id,attack\n1,1,1,5\n2,1,1,10\n3,2,1,20\n",
        )
        .expect("weapon.csv");
        fs::write(
            master.join("armor.csv"),
            "id,equip_job_group_id,parts_group_id,defense\n",
        )
        .expect("armor.csv");
        fs::write(master.join("job.csv"), "id,mes_id_name\n1,自由人\n").expect("job.csv");
        fs::write(master.join("job_group.csv"), "id,job1_accept\n1,1\n2,0\n")
            .expect("job_group.csv");
        fs::write(
            master.join("parts_group.csv"),
            "id,equip1_possible,equip2_possible,equip3_possible,equip4_possible,equip5_possible\n1,1,1,0,0,0\n",
        )
        .expect("parts_group.csv");

        let original = data
            .items
            .iter()
            .find(|item| item.id == 20)
            .cloned()
            .expect("sword 20");
        let stronger = GameItemDetails {
            id: 21,
            type_value: Some(2),
            names: TrilingualNames {
                ja: Some("测试强剑".to_owned()),
                en: Some("测试强剑".to_owned()),
                zhc: Some("测试强剑".to_owned()),
            },
            ..original.clone()
        };
        let prohibited = GameItemDetails {
            id: 22,
            type_value: Some(3),
            names: TrilingualNames {
                ja: Some("测试禁剑".to_owned()),
                en: Some("测试禁剑".to_owned()),
                zhc: Some("测试禁剑".to_owned()),
            },
            ..original
        };
        let mut equip_data = data_with_item(&data, stronger);
        equip_data = data_with_item(&equip_data, prohibited);

        let repository = GameRepository::new(equip_data, Some(temp.env()));
        repository.prepare(None).await.expect("prepare rules");

        let mut hero = test_party().into_iter().next().expect("hero");
        hero.equipment = Some(vec![EquippedItem {
            slot: EquipmentSlot::Weapon,
            item_id: 20,
        }]);
        let state = state_with(
            vec![hero],
            vec![
                ItemStack {
                    item_id: 21,
                    count: 1,
                },
                ItemStack {
                    item_id: 22,
                    count: 1,
                },
            ],
        );
        let menus = SimMenus::new(state.clone(), repository);

        // Equipment -> Party[0] -> Command[1] (Strongest) equips 21 and leaves prohibited 22.
        menus
            .keys_reply(&["Tab", "Down*2", "Enter", "Enter", "Down", "Enter"])
            .expect("strongest equip");
        assert_eq!(
            state.snapshot().party[0].equipment,
            Some(vec![EquippedItem {
                slot: EquipmentSlot::Weapon,
                item_id: 21,
            }])
        );
        assert_eq!(
            state.snapshot().items,
            vec![
                ItemStack {
                    item_id: 20,
                    count: 1
                },
                ItemStack {
                    item_id: 22,
                    count: 1
                },
            ]
        );

        // Command[2] removes all equipment; manual selection re-equips 20 (first sorted bag item).
        menus
            .keys_reply(&["Down", "Enter", "Up*2", "Enter", "Enter", "Enter"])
            .expect("remove and manual equip");
        assert_eq!(
            state.snapshot().party[0].equipment,
            Some(vec![EquippedItem {
                slot: EquipmentSlot::Weapon,
                item_id: 20,
            }])
        );
    }

    #[test]
    fn menu_item_magic_and_saveui_replies_preserve_ts_key_orders_and_cure_statuses() {
        let (_, data) = repository_and_data();
        let base_potion = data
            .items
            .iter()
            .find(|item| item.id == 10)
            .cloned()
            .expect("potion");
        let antidote = GameItemDetails {
            id: 56,
            names: TrilingualNames {
                ja: Some("どくけし".to_owned()),
                en: Some("Antidote".to_owned()),
                zhc: Some("解毒药".to_owned()),
            },
            restores: None,
            revive: None,
            cures: vec!["Poison".to_owned()],
            ..base_potion
        };
        let mut modified = data_with_item(&data, antidote);
        let mut esuna = modified.magic[0].clone();
        esuna.id = 903;
        esuna.name = Some("康复".to_owned());
        esuna.school = Some("White".to_owned());
        esuna.mp = Some(3);
        esuna.cures = vec!["Silence".to_owned()];
        modified.magic.push(esuna);
        let repository = GameRepository::new(modified, None);

        let mut hero = member_with_overrides(30, 100, 10, 10, vec!["康复".to_owned()]);
        hero.statuses = vec!["毒".to_owned(), "沉默".to_owned()];
        let state = state_with(
            vec![hero],
            vec![ItemStack {
                item_id: 56,
                count: 1,
            }],
        );
        let menus = SimMenus::new(state.clone(), repository);

        // Open item window and verify key order, then cure poison.
        menus
            .keys_reply(&["Tab", "Enter", "Enter"])
            .expect("open item list");
        let item_reply = menus.menu_reply().expect("item menu reply");
        let menu_keys: Vec<&str> = item_reply["menu"]
            .as_object()
            .expect("menu obj")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            menu_keys,
            vec![
                "open",
                "state",
                "commands",
                "cursor",
                "partyCursor",
                "item",
                "magic",
                "equipment",
                "job",
            ]
        );
        let item_keys: Vec<&str> = item_reply["menu"]["item"]
            .as_object()
            .expect("item obj")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            item_keys,
            vec![
                "state",
                "commandCursor",
                "selected",
                "rows",
                "listCursor",
                "targets",
                "targetCursor",
                "targetMode",
            ]
        );
        menus.keys_reply(&["Enter", "Enter"]).expect("use antidote");
        assert_eq!(state.snapshot().party[0].statuses, vec!["沉默"]);

        // Back out to top, open magic window, check key order, and cure silence.
        menus
            .keys_reply(&["Cancel", "Cancel", "Down", "Enter", "Enter", "Enter"])
            .expect("open magic list");
        let magic_reply = menus.menu_reply().expect("magic menu reply");
        let magic_keys: Vec<&str> = magic_reply["menu"]["magic"]
            .as_object()
            .expect("magic obj")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            magic_keys,
            vec![
                "state",
                "character",
                "commands",
                "commandCursor",
                "abilities",
                "abilityIndex",
                "abilityCursor",
                "slotIds",
                "contentIds",
                "selectedId",
                "targets",
                "targetCursor",
                "targetMode",
            ]
        );
        menus.keys_reply(&["Enter", "Enter"]).expect("cast esuna");
        assert!(state.snapshot().party[0].statuses.is_empty());
        assert_eq!(state.snapshot().party[0].mp, 7);
    }
}
