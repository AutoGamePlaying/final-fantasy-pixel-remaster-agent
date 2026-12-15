//! A scripted field menu and party for the recovery tests. It implements [`GameIO`], so
//! `heal_party` drives the real menu primitives (`use_item`, `cast`) against the same reply
//! shapes the bridge sends: command -> item/magic list -> target. Items and spells have explicit
//! effects, which lets a test separate "used but nothing changed" (evidence insufficient) from
//! "no item held".
//!
//! Corresponds to TypeScript `test/fixtures/skills/recovery/fake-recovery.ts`.

use std::collections::HashSet;
use std::sync::Mutex;

use async_trait::async_trait;
use ffpr_io::types::{Fields, GameIO, GameIoError, Reply};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::item_menu::move_grid_cursor;
use super::menu_io::{FakeCall, MenuIoRecorder, expand_keys, reply_object};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeRecoveryAbility {
    pub name: String,
    pub mp: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeRecoveryEffect {
    Heal { amount: i64 },
    Revive { amount: i64 },
    Cure { ailment: String },
    Ether { amount: i64 },
    Elixir,
    Tent,
    None,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FakeRecoveryTargetMode {
    #[default]
    Single,
    All,
}

impl FakeRecoveryTargetMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Single => "Single",
            Self::All => "All",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeRecoveryItem {
    pub name: String,
    pub count: i64,
    pub effect: FakeRecoveryEffect,
    pub target_mode: FakeRecoveryTargetMode,
    /// Count decreases and the menu reports success, but no effect is applied.
    pub silent: bool,
}

impl FakeRecoveryItem {
    pub fn new(name: impl Into<String>, count: i64, effect: FakeRecoveryEffect) -> Self {
        Self {
            name: name.into(),
            count,
            effect,
            target_mode: FakeRecoveryTargetMode::Single,
            silent: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeRecoveryMember {
    pub name: String,
    pub hp: i64,
    pub max_hp: i64,
    pub mp: Option<i64>,
    pub max_mp: Option<i64>,
    pub job_name: Option<String>,
    pub status: Vec<String>,
    /// `None` models a `null` ability list (older bridge); `Some(vec![])` means nothing learned.
    pub abilities: Option<Vec<FakeRecoveryAbility>>,
}

impl FakeRecoveryMember {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            hp: 100,
            max_hp: 100,
            mp: None,
            max_mp: None,
            job_name: None,
            status: Vec::new(),
            abilities: Some(Vec::new()),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct FakeRecoveryOptions {
    pub members: Vec<FakeRecoveryMember>,
    pub items: Vec<FakeRecoveryItem>,
    /// The sample query fails, as an unreadable party does.
    pub unreadable_party: bool,
    /// The items query fails, as an unreadable bag does.
    pub unreadable_bag: bool,
    /// Spells whose MP is spent but whose effect is not applied.
    pub silent_spells: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Closed,
    Top,
    Command,
    ItemList,
    ItemTarget,
    ItemDone,
    MagicTypes,
    MagicList,
    MagicTarget,
    MagicDone,
}

struct RecoveryWorldState {
    members: Vec<FakeRecoveryMember>,
    items: Vec<FakeRecoveryItem>,
    unreadable_party: bool,
    unreadable_bag: bool,
    stage: Stage,
    top_cursor: usize,
    command_cursor: usize,
    item_cursor: usize,
    target_cursor: usize,
    magic_command_cursor: usize,
    ability_cursor: usize,
}

pub struct FakeRecoveryWorld {
    recorder: MenuIoRecorder,
    silent_spells: HashSet<String>,
    state: Mutex<RecoveryWorldState>,
}

impl FakeRecoveryWorld {
    pub fn new(options: FakeRecoveryOptions) -> Self {
        Self {
            recorder: MenuIoRecorder::new(),
            silent_spells: options.silent_spells.into_iter().collect(),
            state: Mutex::new(RecoveryWorldState {
                members: options.members,
                items: options.items,
                unreadable_party: options.unreadable_party,
                unreadable_bag: options.unreadable_bag,
                stage: Stage::Closed,
                top_cursor: 0,
                command_cursor: 0,
                item_cursor: 0,
                target_cursor: 0,
                magic_command_cursor: 0,
                ability_cursor: 0,
            }),
        }
    }

    pub fn calls(&self) -> Vec<FakeCall> {
        self.recorder.calls()
    }

    pub fn keys(&self) -> Vec<Vec<String>> {
        self.recorder.keys()
    }

    pub fn all_keys(&self) -> Vec<String> {
        self.recorder.all_keys()
    }

    pub fn members(&self) -> Vec<FakeRecoveryMember> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .members
            .clone()
    }

    pub fn items(&self) -> Vec<FakeRecoveryItem> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .items
            .clone()
    }

    pub fn set_unreadable_party(&self, unreadable: bool) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unreadable_party = unreadable;
    }

    pub fn set_unreadable_bag(&self, unreadable: bool) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unreadable_bag = unreadable;
    }

    fn party_row(member: &FakeRecoveryMember) -> Value {
        let abilities = match &member.abilities {
            None => Value::Null,
            Some(list) => Value::Array(
                list.iter()
                    .map(|ability| {
                        json!({
                            "name": ability.name,
                            "mp": ability.mp,
                        })
                    })
                    .collect(),
            ),
        };
        json!({
            "name": member.name,
            "jobName": member.job_name,
            "hp": member.hp,
            "maxHp": member.max_hp,
            "mp": member.mp.unwrap_or(0),
            "maxMp": member.max_mp.unwrap_or(0),
            "status": member.status,
            "abilities": abilities,
        })
    }

    fn step(&self, state: &mut RecoveryWorldState, key: &str) {
        if key == "Tab" {
            state.stage = Stage::Top;
            return;
        }
        if key == "Backspace" {
            state.stage = Self::back(state.stage);
            return;
        }
        match state.stage {
            Stage::Top => Self::step_top(state, key),
            Stage::Command => Self::step_command(state, key),
            Stage::ItemList => Self::step_item_list(state, key),
            Stage::ItemTarget => self.step_item_target(state, key),
            Stage::MagicTypes => Self::step_magic_types(state, key),
            Stage::MagicList => Self::step_magic_list(state, key),
            Stage::MagicTarget => self.step_magic_target(state, key),
            Stage::Closed | Stage::ItemDone | Stage::MagicDone => {}
        }
    }

    fn back(stage: Stage) -> Stage {
        match stage {
            Stage::Command => Stage::Top,
            Stage::ItemList => Stage::Command,
            Stage::ItemTarget | Stage::ItemDone => Stage::ItemList,
            Stage::MagicTypes => Stage::Top,
            Stage::MagicList => Stage::MagicTypes,
            Stage::MagicTarget | Stage::MagicDone => Stage::MagicList,
            Stage::Closed | Stage::Top => Stage::Closed,
        }
    }

    fn step_top(state: &mut RecoveryWorldState, key: &str) {
        if key == "Down" {
            state.top_cursor = 1.min(state.top_cursor + 1);
        }
        if key == "Up" {
            state.top_cursor = state.top_cursor.saturating_sub(1);
        }
        if key != "Enter" {
            return;
        }
        if state.top_cursor == 0 {
            state.stage = Stage::MagicTypes;
        }
        if state.top_cursor == 1 {
            state.command_cursor = 0;
            state.stage = Stage::Command;
        }
    }

    fn step_command(state: &mut RecoveryWorldState, key: &str) {
        if key == "Down" {
            state.command_cursor = 2.min(state.command_cursor + 1);
        }
        if key == "Up" {
            state.command_cursor = state.command_cursor.saturating_sub(1);
        }
        if key == "Enter" && state.command_cursor == 0 {
            state.stage = Stage::ItemList;
        }
    }

    fn step_item_list(state: &mut RecoveryWorldState, key: &str) {
        state.item_cursor = move_grid_cursor(state.item_cursor, key, state.items.len(), 2);
        if key == "Enter" {
            state.target_cursor = 0;
            state.stage = Stage::ItemTarget;
        }
    }

    fn step_item_target(&self, state: &mut RecoveryWorldState, key: &str) {
        let last = state.members.len().saturating_sub(1);
        if key == "Down" {
            state.target_cursor = last.min(state.target_cursor + 1);
        }
        if key == "Up" {
            state.target_cursor = state.target_cursor.saturating_sub(1);
        }
        if key == "Enter" {
            Self::consume_item(state);
            state.stage = Stage::ItemDone;
        }
    }

    fn step_magic_types(state: &mut RecoveryWorldState, key: &str) {
        if key == "Down" {
            state.magic_command_cursor = 1.min(state.magic_command_cursor + 1);
        }
        if key == "Up" {
            state.magic_command_cursor = state.magic_command_cursor.saturating_sub(1);
        }
        if key == "Enter" {
            state.ability_cursor = 0;
            state.stage = Stage::MagicList;
        }
    }

    fn step_magic_list(state: &mut RecoveryWorldState, key: &str) {
        let count = Self::caster_abilities(state).len();
        if count == 0 {
            return;
        }
        if key == "Down" {
            state.ability_cursor = (count - 1).min(state.ability_cursor + 2);
        }
        if key == "Up" {
            state.ability_cursor = state.ability_cursor.saturating_sub(2);
        }
        if key == "Right" {
            state.ability_cursor = (count - 1).min(state.ability_cursor + 1);
        }
        if key == "Left" {
            state.ability_cursor = state.ability_cursor.saturating_sub(1);
        }
        if key == "Enter" {
            state.target_cursor = 0;
            state.stage = Stage::MagicTarget;
        }
    }

    fn step_magic_target(&self, state: &mut RecoveryWorldState, key: &str) {
        let last = state.members.len().saturating_sub(1);
        if key == "Down" {
            state.target_cursor = last.min(state.target_cursor + 1);
        }
        if key == "Up" {
            state.target_cursor = state.target_cursor.saturating_sub(1);
        }
        if key == "Enter" {
            self.consume_spell(state);
            state.stage = Stage::MagicDone;
        }
    }

    fn consume_item(state: &mut RecoveryWorldState) {
        let Some(item) = state.items.get_mut(state.item_cursor) else {
            return;
        };
        if item.count <= 0 {
            return;
        }
        item.count -= 1;
        if item.silent {
            return;
        }
        let target_mode = item.target_mode;
        let effect = item.effect.clone();
        match target_mode {
            FakeRecoveryTargetMode::All => {
                for member in &mut state.members {
                    Self::apply_item_effect(member, &effect);
                }
            }
            FakeRecoveryTargetMode::Single => {
                if let Some(member) = state.members.get_mut(state.target_cursor) {
                    Self::apply_item_effect(member, &effect);
                }
            }
        }
    }

    fn apply_item_effect(member: &mut FakeRecoveryMember, effect: &FakeRecoveryEffect) {
        match effect {
            FakeRecoveryEffect::Heal { amount } => {
                member.hp = member.max_hp.min(member.hp + amount);
            }
            FakeRecoveryEffect::Revive { amount } => {
                if member.hp <= 0 {
                    member.hp = member.max_hp.min(*amount);
                }
            }
            FakeRecoveryEffect::Cure { ailment } => {
                member
                    .status
                    .retain(|status| !status.contains(ailment.as_str()));
            }
            FakeRecoveryEffect::Ether { amount } => {
                member.mp = Some(
                    member
                        .max_mp
                        .unwrap_or(0)
                        .min(member.mp.unwrap_or(0) + amount),
                );
            }
            FakeRecoveryEffect::Elixir | FakeRecoveryEffect::Tent => {
                member.hp = member.max_hp;
                member.mp = Some(member.max_mp.or(member.mp).unwrap_or(0));
            }
            FakeRecoveryEffect::None => {}
        }
    }

    fn consume_spell(&self, state: &mut RecoveryWorldState) {
        let Some(caster_idx) = Self::caster_index(state) else {
            return;
        };
        let Some(ability) = Self::abilities_of(&state.members[caster_idx])
            .get(state.ability_cursor)
            .cloned()
        else {
            return;
        };
        {
            let caster = &mut state.members[caster_idx];
            caster.mp = Some((caster.mp.unwrap_or(0) - ability.mp).max(0));
        }
        if self.silent_spells.contains(&ability.name) {
            return;
        }
        let Some(target) = state.members.get_mut(state.target_cursor) else {
            return;
        };
        if ability.name == "复活" {
            if target.hp <= 0 {
                let restored = 1.max(((target.max_hp as f64) * 0.3).floor() as i64);
                target.hp = target.max_hp.min(restored);
            }
            return;
        }
        if ability.name == "解毒" {
            target.status.retain(|status| !status.contains("毒"));
            return;
        }
        if matches!(ability.name.as_str(), "治疗" | "救疗" | "回复") {
            let amount = match ability.name.as_str() {
                "救疗" => 60,
                "回复" => 40,
                _ => 30,
            };
            target.hp = target.max_hp.min(target.hp + amount);
        }
    }

    fn caster_index(state: &RecoveryWorldState) -> Option<usize> {
        state
            .members
            .iter()
            .position(|member| !Self::abilities_of(member).is_empty())
    }

    fn caster_abilities(state: &RecoveryWorldState) -> &[FakeRecoveryAbility] {
        match Self::caster_index(state) {
            Some(index) => Self::abilities_of(&state.members[index]),
            None => &[],
        }
    }

    fn abilities_of(member: &FakeRecoveryMember) -> &[FakeRecoveryAbility] {
        member.abilities.as_deref().unwrap_or(&[])
    }

    fn magic_character(state: &RecoveryWorldState) -> &str {
        Self::caster_index(state).map_or("", |index| state.members[index].name.as_str())
    }

    fn item_rows(state: &RecoveryWorldState) -> Vec<Value> {
        state
            .items
            .iter()
            .map(|item| {
                json!({
                    "name": format!("<IC_ITEM>{}", item.name),
                    "count": item.count,
                })
            })
            .collect()
    }

    fn selected_item(state: &RecoveryWorldState) -> &str {
        state
            .items
            .get(state.item_cursor)
            .map_or("", |item| item.name.as_str())
    }

    fn target_rows(state: &RecoveryWorldState) -> Vec<Value> {
        state
            .members
            .iter()
            .map(|member| {
                json!({
                    "name": member.name,
                    "hp": member.hp,
                    "maxHp": member.max_hp,
                    "mp": member.mp.unwrap_or(0),
                })
            })
            .collect()
    }

    fn menu(state: &RecoveryWorldState) -> Value {
        let commands = json!([
            { "id": "Magic", "name": "魔法" },
            { "id": "Item", "name": "道具" },
        ]);
        if state.stage == Stage::Closed {
            return json!({ "open": false });
        }
        let mut base = Map::new();
        base.insert("open".to_owned(), json!(true));
        base.insert("commands".to_owned(), commands);
        base.insert("cursor".to_owned(), json!(state.top_cursor));
        base.insert("partyCursor".to_owned(), json!(0));
        match state.stage {
            Stage::Closed => json!({ "open": false }),
            Stage::Top => {
                base.insert("state".to_owned(), json!("Command"));
                Value::Object(base)
            }
            Stage::Command => {
                base.insert("state".to_owned(), json!("Command"));
                base.insert(
                    "item".to_owned(),
                    json!({
                        "state": "CommandSelect",
                        "commandCursor": state.command_cursor,
                        "rows": [],
                    }),
                );
                Value::Object(base)
            }
            Stage::ItemList => {
                base.insert("state".to_owned(), json!("Item"));
                base.insert(
                    "item".to_owned(),
                    json!({
                        "state": "UseSelect",
                        "commandCursor": state.command_cursor,
                        "rows": Self::item_rows(state),
                        "listCursor": state.item_cursor,
                        "selected": Self::selected_item(state),
                    }),
                );
                Value::Object(base)
            }
            Stage::ItemTarget | Stage::ItemDone => {
                let target_mode = state
                    .items
                    .get(state.item_cursor)
                    .map_or(FakeRecoveryTargetMode::Single, |item| item.target_mode);
                base.insert("state".to_owned(), json!("Item"));
                base.insert(
                    "item".to_owned(),
                    json!({
                        "state": "TargetSelect",
                        "commandCursor": state.command_cursor,
                        "rows": Self::item_rows(state),
                        "listCursor": state.item_cursor,
                        "selected": Self::selected_item(state),
                        "targets": Self::target_rows(state),
                        "targetCursor": state.target_cursor,
                        "targetMode": target_mode.as_str(),
                    }),
                );
                Value::Object(base)
            }
            Stage::MagicTypes => {
                base.insert("state".to_owned(), json!("Magic"));
                base.insert(
                    "magic".to_owned(),
                    json!({
                        "character": Self::magic_character(state),
                        "commands": [{ "name": "测试白魔法", "enabled": true }],
                        "commandCursor": state.magic_command_cursor,
                    }),
                );
                Value::Object(base)
            }
            Stage::MagicList | Stage::MagicTarget | Stage::MagicDone => {
                let abilities = Self::caster_abilities(state);
                let ability_rows: Vec<Value> = abilities
                    .iter()
                    .enumerate()
                    .map(|(index, ability)| {
                        json!({
                            "name": format!("<IC_WM>{}", ability.name),
                            "id": 100 + index as i64,
                            "mp": ability.mp,
                            "usable": true,
                        })
                    })
                    .collect();
                let content_ids: Vec<i64> = (0..abilities.len())
                    .map(|index| 100 + index as i64)
                    .collect();
                let mut magic = Map::new();
                magic.insert("character".to_owned(), json!(Self::magic_character(state)));
                magic.insert(
                    "commands".to_owned(),
                    json!([{ "name": "测试白魔法", "enabled": true }]),
                );
                magic.insert(
                    "commandCursor".to_owned(),
                    json!(state.magic_command_cursor),
                );
                magic.insert("state".to_owned(), json!("MagicList"));
                magic.insert("abilities".to_owned(), Value::Array(ability_rows));
                magic.insert("contentIds".to_owned(), json!(content_ids));
                magic.insert("abilityCursor".to_owned(), json!(state.ability_cursor));
                if matches!(state.stage, Stage::MagicTarget | Stage::MagicDone) {
                    magic.insert("targets".to_owned(), Value::Array(Self::target_rows(state)));
                    magic.insert("targetCursor".to_owned(), json!(state.target_cursor));
                    magic.insert("targetMode".to_owned(), json!("Single"));
                }
                base.insert("state".to_owned(), json!("Magic"));
                base.insert("magic".to_owned(), Value::Object(magic));
                Value::Object(base)
            }
        }
    }
}

#[async_trait]
impl GameIO for FakeRecoveryWorld {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        _wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        let fields = fields.unwrap_or_default();
        self.recorder.record_send(op, &fields);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match op {
            "leave" => {
                state.stage = Stage::Closed;
                Ok(reply_object(
                    json!({ "ok": true, "presses": 1, "pos": { "state": "Player" } }),
                ))
            }
            "wait" => Ok(reply_object(json!({ "ok": true }))),
            "pos" => Ok(reply_object(json!({
                "pos": { "state": if state.stage == Stage::Closed { "Player" } else { "Menu" } }
            }))),
            "keys" => {
                for key in expand_keys(&fields) {
                    self.step(&mut state, &key);
                }
                Ok(reply_object(json!({ "ok": true })))
            }
            _ => Err(GameIoError::new(format!("假回复菜单没有 op「{op}」"))),
        }
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        let fields = fields.unwrap_or_default();
        self.recorder.record_query(query, &fields);
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match query {
            "sample" => {
                if state.unreadable_party {
                    return Err(GameIoError::new("测试:读不到队伍"));
                }
                let party: Vec<Value> = state.members.iter().map(Self::party_row).collect();
                Ok(reply_object(json!({ "sample": { "party": party } })))
            }
            "items" => {
                if state.unreadable_bag {
                    return Err(GameIoError::new("测试:读不到背包"));
                }
                let normal: Vec<Value> = state
                    .items
                    .iter()
                    .map(|item| {
                        json!({
                            "name": format!("<IC_ITEM>{}", item.name),
                            "count": item.count,
                        })
                    })
                    .collect();
                Ok(reply_object(json!({
                    "items": { "normal": normal, "important": [] }
                })))
            }
            "menu" => Ok(reply_object(json!({ "menu": Self::menu(&state) }))),
            "textinput" => Ok(reply_object(
                json!({ "textinput": { "open": false, "fields": [] } }),
            )),
            _ => Err(GameIoError::new(format!("假回复菜单没有 query「{query}」"))),
        }
    }

    async fn run_ps(
        &self,
        _script: &str,
        _cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        Err(GameIoError::new("离线不可用"))
    }

    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        self.recorder.sleep(ms);
        Ok(())
    }

    fn now(&self) -> f64 {
        self.recorder.now()
    }
}
