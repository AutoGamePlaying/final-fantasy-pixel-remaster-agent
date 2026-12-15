//! A battle the tests can fight with keys (task 14). It is a small state machine shaped like
//! the bridge's `battlemenu` (command list -> magic/item list -> target cursor), with party HP,
//! MP, statuses, the bag and the battle's item list. It implements `GameIO`, so the tests drive
//! the real typed client and the real fight loop; data is self-authored.
//!
//! The menu keeps `menuState` at `CommandSelecting` while a magic/item list is open, exactly as
//! the bridge does; `command_ready` in the fight loop is what notices the open list.
//!
//! Corresponds to TypeScript `test/fixtures/skills/battle/fight/fake-battle.ts`.

use std::collections::HashSet;
use std::sync::Mutex;

use async_trait::async_trait;
use ffpr_io::replies::BattleUnit as IoBattleUnit;
use ffpr_io::types::{Fields, GameIO, GameIoError, Reply};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::battle::record::{BattleUnit as RecordBattleUnit, battle_units};
use crate::battle::rules::element_of;

use super::menu_io::{FakeCall, expand_keys, key_list, reply_object};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeAbility {
    pub name: String,
    pub mp: Option<i64>,
    pub r#type: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FakeMember {
    pub name: String,
    pub hp: i64,
    pub max_hp: i64,
    pub mp: i64,
    pub max_mp: Option<i64>,
    pub status: Vec<String>,
    pub job_name: Option<String>,
    pub abilities: Option<Vec<FakeAbility>>,
    /// The spells the battle magic list draws, in slot order.
    pub spells: Vec<String>,
    /// The command that opens the magic list (`白魔法`, `黑魔法`, `召唤`, ...).
    pub magic_command: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FakeEnemy {
    pub name: String,
    pub id: i64,
    pub hp: i64,
    pub max_hp: i64,
    pub book: Option<i64>,
    pub boss: bool,
    /// Elements whose hit raises this enemy's HP instead of lowering it.
    pub absorb: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeAction {
    pub actor: String,
    pub command: String,
    pub ability: String,
    pub target: String,
    pub item: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeBagItem {
    pub name: String,
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeHold {
    pub key: String,
    pub down: bool,
}

#[derive(Debug, Clone)]
pub struct FakeBattleOptions {
    pub party: Vec<FakeMember>,
    pub enemies: Vec<FakeEnemy>,
    pub items: Vec<FakeBagItem>,
    pub max_turns: usize,
    /// The first N item commands lose their Enter, as the game's list `inputWait` can (task 41).
    pub item_open_failures: usize,
    /// Keep the target down after a phoenix down, to model a command still queued in the ATB.
    pub revive_on_use: bool,
    /// 11-05: `MonsterParty.NotEscape`, visible as `notEscape` in the battle menu.
    pub not_escape: bool,
    /// 11-05: L1+R1 ends the battle after this many fake milliseconds; 0 never escapes.
    pub flee_after_ms: u64,
    /// Task 104: `sample.timer.active`; false models a sample that does not report a timer.
    pub timer_active: bool,
    pub timer_seconds: f64,
    /// True when the battle magic list is the `EnemyAll` target window.
    pub target_all: bool,
}

impl Default for FakeBattleOptions {
    fn default() -> Self {
        Self {
            party: Vec::new(),
            enemies: Vec::new(),
            items: Vec::new(),
            max_turns: 6,
            item_open_failures: 0,
            revive_on_use: true,
            not_escape: false,
            flee_after_ms: 0,
            timer_active: false,
            timer_seconds: 0.0,
            target_all: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Command,
    Items,
    Ability,
    Enemy,
    Ally,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingKind {
    Item,
    Spell,
}

const CURES: [(&str, &str); 6] = [
    ("毒", "解毒药"),
    ("黑暗", "眼药"),
    ("石化", "金针"),
    ("青蛙", "少女之吻"),
    ("迷你", "木槌"),
    ("沉默", "回音草"),
];

struct BattleState {
    calls: Vec<FakeCall>,
    party: Vec<FakeMember>,
    enemies: Vec<FakeEnemy>,
    actions: Vec<FakeAction>,
    bag: Vec<FakeBagItem>,
    holds: Vec<FakeHold>,
    item_opens: usize,
    item_open_failures: usize,
    clock: f64,
    flee_started_at: Option<f64>,
    flee_held: HashSet<String>,
    phase: Phase,
    actor_index: usize,
    cursor: usize,
    item_cursor: usize,
    ability_cursor: usize,
    target_cursor: usize,
    waiting: bool,
    ended: bool,
    defence: bool,
    row_change: bool,
    pending: Option<PendingKind>,
}

pub struct FakeBattle {
    max_turns: usize,
    revive_on_use: bool,
    pub not_escape: bool,
    flee_after_ms: u64,
    timer_active: bool,
    timer_seconds: f64,
    target_all: bool,
    state: Mutex<BattleState>,
}

impl FakeBattle {
    pub fn new(options: FakeBattleOptions) -> Self {
        Self {
            max_turns: options.max_turns,
            revive_on_use: options.revive_on_use,
            not_escape: options.not_escape,
            flee_after_ms: options.flee_after_ms,
            timer_active: options.timer_active,
            timer_seconds: options.timer_seconds,
            target_all: options.target_all,
            state: Mutex::new(BattleState {
                calls: Vec::new(),
                party: options.party,
                enemies: options.enemies,
                actions: Vec::new(),
                bag: options.items,
                holds: Vec::new(),
                item_opens: 0,
                item_open_failures: options.item_open_failures,
                clock: 0.0,
                flee_started_at: None,
                flee_held: HashSet::new(),
                phase: Phase::Command,
                actor_index: 0,
                cursor: 0,
                item_cursor: 0,
                ability_cursor: 0,
                target_cursor: 0,
                waiting: false,
                ended: false,
                defence: false,
                row_change: false,
                pending: None,
            }),
        }
    }

    pub fn calls(&self) -> Vec<FakeCall> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .calls
            .clone()
    }

    pub fn party(&self) -> Vec<FakeMember> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .party
            .clone()
    }

    pub fn enemies(&self) -> Vec<FakeEnemy> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .enemies
            .clone()
    }

    pub fn actions(&self) -> Vec<FakeAction> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .actions
            .clone()
    }

    pub fn holds(&self) -> Vec<FakeHold> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .holds
            .clone()
    }

    pub fn item_opens(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .item_opens
    }

    /// Every key sequence sent, in order.
    pub fn keys(&self) -> Vec<Vec<String>> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for call in &state.calls {
            if let FakeCall::Send { op, fields } = call
                && op == "keys"
            {
                out.push(key_list(fields));
            }
        }
        out
    }

    /// Every key, flattened.
    pub fn all_keys(&self) -> Vec<String> {
        self.keys().into_iter().flatten().collect()
    }

    pub fn item_count(&self, name: &str) -> i64 {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .bag
            .iter()
            .find(|item| item.name == name)
            .map(|item| item.count)
            .unwrap_or(0)
    }

    /// Party rows serialized as JSON values, for building a default rule table in tests.
    pub fn party_values(&self) -> Vec<Value> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.party.iter().map(member_to_sample_json).collect()
    }

    fn ended_now(&self, state: &BattleState) -> bool {
        state.ended || state.actions.len() >= self.max_turns
    }

    fn next_actor(state: &mut BattleState) {
        let len = state.party.len();
        for step in 1..=len {
            let index = (state.actor_index + step) % len;
            if state.party.get(index).is_some_and(|member| member.hp > 0) {
                state.actor_index = index;
                return;
            }
        }
        state.ended = true;
    }

    fn position(state: &BattleState) -> Value {
        if state.ended {
            json!({ "state": "Player", "map": 1, "cell": [1, 1], "battle": false })
        } else {
            json!({ "state": "Battle", "map": 1, "cell": [1, 1], "battle": true })
        }
    }

    fn sample(&self, state: &BattleState) -> Value {
        let party: Vec<Value> = state.party.iter().map(member_to_sample_json).collect();
        let enemies: Vec<Value> = state
            .enemies
            .iter()
            .map(|enemy| {
                json!({
                    "name": enemy.name,
                    "id": enemy.id,
                    "book": enemy.book,
                    "hp": enemy.hp,
                    "maxHp": enemy.max_hp,
                    "mp": 0,
                    "status": [],
                    "boss": enemy.boss,
                })
            })
            .collect();
        let players: Vec<Value> = state
            .party
            .iter()
            .map(|member| {
                json!({
                    "name": member.name,
                    "hp": member.hp,
                    "maxHp": member.max_hp,
                    "mp": member.mp,
                    "status": member.status,
                })
            })
            .collect();
        let mut out = json!({
            "scene": { "name": "Field", "state": if state.ended { "Player" } else { "Battle" } },
            "user": { "mapId": 1, "areaText": "测试原野", "locationText": "" },
            "party": party,
            "battle": {
                "active": !state.ended,
                "atb": Value::Null,
                "enemies": enemies,
                "players": players,
                "notEscape": self.not_escape,
                "boss": state.enemies.iter().any(|enemy| enemy.boss),
            },
        });
        if self.timer_active
            && let Some(obj) = out.as_object_mut()
        {
            obj.insert(
                "timer".to_owned(),
                json!({ "active": true, "seconds": self.timer_seconds }),
            );
        }
        out
    }

    fn commands(state: &BattleState) -> Vec<Value> {
        if state.defence {
            return vec![json!({ "name": "防御", "enabled": true })];
        }
        if state.row_change {
            return vec![json!({ "name": "换列", "enabled": true })];
        }
        let spells = state
            .party
            .get(state.actor_index)
            .map(|m| m.spells.as_slice())
            .unwrap_or(&[]);
        let mut list = vec![
            json!({ "name": "攻击", "enabled": true }),
            json!({ "name": "道具", "enabled": true }),
        ];
        if !spells.is_empty() {
            list.push(json!({ "name": Self::magic_command(state), "enabled": true }));
        }
        list
    }

    fn magic_command(state: &BattleState) -> String {
        state
            .party
            .get(state.actor_index)
            .and_then(|m| m.magic_command.clone())
            .unwrap_or_else(|| "白魔法".to_owned())
    }

    fn spell_cost(state: &BattleState, name: &str) -> i64 {
        state
            .party
            .get(state.actor_index)
            .and_then(|m| m.abilities.as_ref())
            .and_then(|abilities| abilities.iter().find(|entry| entry.name == name))
            .and_then(|entry| entry.mp)
            .unwrap_or(0)
    }

    fn menu(&self, state: &mut BattleState) -> Value {
        if self.ended_now(state) {
            return json!({ "battle": false });
        }
        if self.flee_after_ms > 0
            && !self.not_escape
            && !state.enemies.iter().any(|enemy| enemy.boss)
            && let Some(started_at) = state.flee_started_at
            && state.clock - started_at >= self.flee_after_ms as f64
        {
            state.ended = true;
            return json!({ "battle": false });
        }
        let players: Vec<Value> = state
            .party
            .iter()
            .map(|member| {
                json!({
                    "name": member.name,
                    "hp": member.hp,
                    "maxHp": member.max_hp,
                    "mp": member.mp,
                    "status": member.status,
                })
            })
            .collect();
        let enemies: Vec<Value> = state
            .enemies
            .iter()
            .map(|enemy| {
                json!({
                    "name": enemy.name,
                    "id": enemy.id,
                    "book": enemy.book,
                    "hp": enemy.hp,
                    "maxHp": enemy.max_hp,
                    "boss": enemy.boss,
                })
            })
            .collect();
        if state.waiting {
            // One reading without the command list: the game is between turns / animating.
            state.waiting = false;
            return json!({
                "battle": true,
                "menuState": "Waiting",
                "actor": Value::Null,
                "players": players,
                "enemies": enemies,
            });
        }
        let command_state = if state.defence {
            "Defence"
        } else if state.row_change {
            "Change"
        } else {
            "CommandSelecting"
        };
        let mut common = json!({
            "battle": true,
            "actor": state.party.get(state.actor_index).map(|m| m.name.as_str()).unwrap_or(""),
            "commands": Self::commands(state),
            "cursor": state.cursor,
            "players": players,
            "enemies": enemies,
            "boss": state.enemies.iter().any(|enemy| enemy.boss),
            "notEscape": self.not_escape,
            "menuState": "CommandSelecting",
            "commandState": command_state,
        });
        if let Some(obj) = common.as_object_mut() {
            match state.phase {
                Phase::Command => {}
                Phase::Items => {
                    let items: Vec<Value> = state
                        .bag
                        .iter()
                        .map(|item| json!({ "name": item.name, "count": item.count }))
                        .collect();
                    obj.insert("itemState".to_owned(), json!("UseSelect"));
                    obj.insert("items".to_owned(), Value::Array(items));
                    obj.insert("itemCursor".to_owned(), json!(state.item_cursor));
                }
                Phase::Ability => {
                    let spells: Vec<String> = state
                        .party
                        .get(state.actor_index)
                        .map(|m| m.spells.clone())
                        .unwrap_or_default();
                    let abilities: Vec<Value> = spells
                        .iter()
                        .enumerate()
                        .map(|(index, name)| {
                            json!({
                                "id": index + 1,
                                "name": name,
                                "mp": Self::spell_cost(state, name),
                            })
                        })
                        .collect();
                    obj.insert("abilityState".to_owned(), json!("AbilitySelecting"));
                    obj.insert("abilities".to_owned(), Value::Array(abilities.clone()));
                    obj.insert("shown".to_owned(), Value::Array(abilities));
                    obj.insert("abilityCursor".to_owned(), json!(state.ability_cursor));
                }
                Phase::Enemy => {
                    let target_state =
                        if self.target_all && state.pending == Some(PendingKind::Spell) {
                            "EnemyAll"
                        } else {
                            "Enemys"
                        };
                    obj.insert(
                        "target".to_owned(),
                        json!({ "state": target_state, "cursor": state.target_cursor }),
                    );
                }
                Phase::Ally => {
                    obj.insert(
                        "target".to_owned(),
                        json!({ "state": "Players", "cursor": state.target_cursor }),
                    );
                }
            }
        }
        common
    }

    fn hold(state: &mut BattleState, fields: &Fields) {
        let Some(key) = fields.get("key").and_then(Value::as_str) else {
            return;
        };
        if key.is_empty() {
            return;
        }
        let down = fields.get("down").and_then(Value::as_bool) != Some(false);
        state.holds.push(FakeHold {
            key: key.to_owned(),
            down,
        });
        if !down {
            state.flee_held.remove(key);
            return;
        }
        state.flee_held.insert(key.to_owned());
        if state.flee_held.contains("PadL1") && state.flee_held.contains("PadR1") {
            state.flee_started_at.get_or_insert(state.clock);
        }
    }

    fn press(&self, state: &mut BattleState, key: &str) {
        if self.ended_now(state) {
            return;
        }
        if state.phase == Phase::Command {
            self.press_command(state, key);
            return;
        }
        if key == "Backspace" {
            state.phase = Phase::Command;
            state.target_cursor = 0;
            state.pending = None;
            return;
        }
        match state.phase {
            Phase::Items => self.press_items(state, key),
            Phase::Ability => self.press_ability(state, key),
            Phase::Enemy | Phase::Ally => self.press_target(state, key),
            Phase::Command => {}
        }
    }

    fn press_command(&self, state: &mut BattleState, key: &str) {
        let commands = Self::commands(state);
        // `防御` (Defend) sits behind Right on the command list (bridge commandState Defence), 10-20.
        if key == "Right" && !state.defence {
            state.defence = true;
            state.cursor = 0;
            return;
        }
        if key == "Left" && !state.row_change {
            state.row_change = true;
            state.cursor = 0;
            return;
        }
        if key == "Down" || key == "Right" {
            state.cursor = commands.len().saturating_sub(1).min(state.cursor + 1);
            return;
        }
        if key == "Up" || key == "Left" {
            state.cursor = state.cursor.saturating_sub(1);
            return;
        }
        if key != "Enter" {
            return;
        }
        let command = commands
            .get(state.cursor)
            .and_then(|row| row.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let magic = Self::magic_command(state);
        if command == "攻击" {
            state.phase = Phase::Enemy;
            state.target_cursor = 0;
        } else if command == "道具" {
            state.item_opens += 1;
            if state.item_open_failures > 0 {
                state.item_open_failures -= 1;
                return;
            }
            state.phase = Phase::Items;
            state.item_cursor = 0;
        } else if command == magic {
            state.phase = Phase::Ability;
            state.ability_cursor = 0;
        } else if command == "防御" || command == "换列" {
            let actor = state
                .party
                .get(state.actor_index)
                .map(|m| m.name.clone())
                .unwrap_or_default();
            Self::finish(state, command, "", &actor);
        }
    }

    fn press_items(&self, state: &mut BattleState, key: &str) {
        if key == "Down" || key == "Right" {
            state.item_cursor = state.bag.len().saturating_sub(1).min(state.item_cursor + 1);
            return;
        }
        if key == "Up" || key == "Left" {
            state.item_cursor = state.item_cursor.saturating_sub(1);
            return;
        }
        if key != "Enter" {
            return;
        }
        if state
            .bag
            .get(state.item_cursor)
            .is_none_or(|item| item.count <= 0)
        {
            return;
        }
        state.phase = Phase::Ally;
        state.pending = Some(PendingKind::Item);
        state.target_cursor = state.actor_index;
    }

    fn press_ability(&self, state: &mut BattleState, key: &str) {
        let spells_len = state
            .party
            .get(state.actor_index)
            .map(|m| m.spells.len())
            .unwrap_or(0);
        if key == "Down" || key == "Right" {
            state.ability_cursor = spells_len.saturating_sub(1).min(state.ability_cursor + 1);
            return;
        }
        if key == "Up" || key == "Left" {
            state.ability_cursor = state.ability_cursor.saturating_sub(1);
            return;
        }
        if key != "Enter" {
            return;
        }
        let spell = Self::current_spell(state);
        state.phase = if Self::spell_side(&spell) == "enemy" {
            Phase::Enemy
        } else {
            Phase::Ally
        };
        state.pending = Some(PendingKind::Spell);
        state.target_cursor = 0;
    }

    fn press_target(&self, state: &mut BattleState, key: &str) {
        if state.phase == Phase::Enemy
            && self.target_all
            && state.pending == Some(PendingKind::Spell)
        {
            if key != "Enter" {
                return;
            }
            let spell = Self::current_spell(state);
            for enemy in &mut state.enemies {
                if enemy.hp > 0 {
                    Self::damage_enemy(enemy, &spell);
                }
            }
            let magic = Self::magic_command(state);
            Self::finish(state, &magic, &spell, "全体敌人");
            return;
        }
        let count = if state.phase == Phase::Enemy {
            state.enemies.len()
        } else {
            state.party.len()
        };
        if key == "Down" || key == "Right" {
            state.target_cursor = count.saturating_sub(1).min(state.target_cursor + 1);
            return;
        }
        if key == "Up" || key == "Left" {
            state.target_cursor = state.target_cursor.saturating_sub(1);
            return;
        }
        if key != "Enter" {
            return;
        }
        if state.phase == Phase::Enemy {
            let idx = state.target_cursor;
            if idx < state.enemies.len() && state.pending.is_none() {
                state.enemies[idx].hp = 0.max(state.enemies[idx].hp - 10);
                let name = state.enemies[idx].name.clone();
                Self::finish(state, "攻击", "", &name);
                return;
            }
            if idx < state.enemies.len() {
                let spell = Self::current_spell(state);
                Self::damage_enemy(&mut state.enemies[idx], &spell);
                let name = state.enemies[idx].name.clone();
                let magic = Self::magic_command(state);
                Self::finish(state, &magic, &spell, &name);
            }
            return;
        }
        if state.pending == Some(PendingKind::Item) {
            self.use_item(state);
            return;
        }
        Self::cast_ally(state);
    }

    fn current_spell(state: &BattleState) -> String {
        state
            .party
            .get(state.actor_index)
            .and_then(|m| m.spells.get(state.ability_cursor))
            .cloned()
            .unwrap_or_default()
    }

    fn spell_side(spell: &str) -> &'static str {
        if ["治疗", "救疗", "回复", "复活", "护盾"]
            .iter()
            .any(|word| spell.contains(word))
        {
            "ally"
        } else {
            "enemy"
        }
    }

    fn damage_enemy(enemy: &mut FakeEnemy, spell: &str) {
        if let Some(element) = element_of(spell)
            && enemy.absorb.iter().any(|entry| entry == element.as_str())
        {
            enemy.hp = enemy.max_hp.min(enemy.hp + 10);
            return;
        }
        enemy.hp = 0.max(enemy.hp - 10);
    }

    fn cast_ally(state: &mut BattleState) {
        let spell = Self::current_spell(state);
        let idx = state.target_cursor;
        if idx >= state.party.len() {
            return;
        }
        if spell.contains("复活") {
            let target = &mut state.party[idx];
            target.hp = 1.max(target.max_hp / 4);
            target.status.retain(|status| !status.contains("战斗不能"));
        } else if spell.contains("护盾") {
            let target = &mut state.party[idx];
            if !target.status.iter().any(|s| s == "魔法护盾") {
                target.status.push("魔法护盾".to_owned());
            }
        } else {
            let target = &mut state.party[idx];
            target.hp = target.max_hp.min(target.hp + 30);
        }
        let target_name = state.party[idx].name.clone();
        let magic = Self::magic_command(state);
        Self::finish(state, &magic, &spell, &target_name);
    }

    fn use_item(&self, state: &mut BattleState) {
        let item_idx = state.item_cursor;
        let target_idx = state.target_cursor;
        if item_idx >= state.bag.len() || target_idx >= state.party.len() {
            return;
        }
        if state.bag[item_idx].count <= 0 {
            return;
        }
        state.bag[item_idx].count -= 1;
        let item_name = state.bag[item_idx].name.clone();
        let target = &mut state.party[target_idx];
        if item_name.contains("不死鸟") || item_name.contains("凤凰") {
            if target.hp <= 0 && self.revive_on_use {
                target.hp = 1.max(target.max_hp / 4);
                target.status.retain(|status| !status.contains("战斗不能"));
            }
        } else if item_name.contains("恢复药") {
            target.hp = target.max_hp.min(target.hp + 50);
        } else {
            for (ailment, cure) in CURES {
                if !cure.is_empty()
                    && (item_name.contains(cure) || cure.contains(item_name.as_str()))
                {
                    target.status.retain(|status| !status.contains(ailment));
                }
            }
        }
        let target_name = target.name.clone();
        Self::finish(state, "道具", &item_name, &target_name);
    }

    fn finish(state: &mut BattleState, command: &str, ability: &str, target: &str) {
        let actor = state
            .party
            .get(state.actor_index)
            .map(|m| m.name.clone())
            .unwrap_or_default();
        state.actions.push(FakeAction {
            actor,
            command: command.to_owned(),
            ability: ability.to_owned(),
            target: target.to_owned(),
            item: if command == "道具" {
                ability.to_owned()
            } else {
                String::new()
            },
        });
        state.phase = Phase::Command;
        state.cursor = 0;
        state.target_cursor = 0;
        state.pending = None;
        state.defence = false;
        state.row_change = false;
        state.waiting = true;
        Self::next_actor(state);
    }
}

fn member_to_sample_json(member: &FakeMember) -> Value {
    let mut out = json!({
        "name": member.name,
        "hp": member.hp,
        "maxHp": member.max_hp,
        "mp": member.mp,
        "maxMp": member.max_mp.unwrap_or(member.mp),
        "jobName": member.job_name,
        "status": member.status,
    });
    if let Some(abilities) = &member.abilities
        && let Some(obj) = out.as_object_mut()
    {
        let list: Vec<Value> = abilities
            .iter()
            .map(|ability| {
                json!({
                    "name": ability.name,
                    "mp": ability.mp,
                    "type": ability.r#type,
                })
            })
            .collect();
        obj.insert("abilities".to_owned(), Value::Array(list));
    }
    out
}

#[async_trait]
impl GameIO for FakeBattle {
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
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.calls.push(FakeCall::Send {
            op: op.to_owned(),
            fields: fields.clone(),
        });
        match op {
            "keys" => {
                for key in expand_keys(&fields) {
                    self.press(&mut state, &key);
                }
                Ok(reply_object(json!({ "ok": true })))
            }
            "hold" => {
                Self::hold(&mut state, &fields);
                Ok(reply_object(json!({ "ok": true })))
            }
            "stop" => {
                state.flee_held.clear();
                Ok(reply_object(json!({ "ok": true })))
            }
            "pos" => Ok(reply_object(json!({ "pos": Self::position(&state) }))),
            "wait" => Ok(reply_object(
                json!({ "ok": true, "pos": Self::position(&state) }),
            )),
            "leave" => Ok(reply_object(
                json!({ "ok": true, "presses": 1, "pos": { "state": "Player" } }),
            )),
            _ => Err(GameIoError::new(format!("假战斗没有 op「{op}」"))),
        }
    }

    async fn query(
        &self,
        query: &str,
        _fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.calls.push(FakeCall::Query {
            q: query.to_owned(),
            fields: Fields::new(),
        });
        match query {
            "battlemenu" => Ok(reply_object(json!({ "battlemenu": self.menu(&mut state) }))),
            "sample" => Ok(reply_object(json!({ "sample": self.sample(&state) }))),
            "items" => {
                let normal: Vec<Value> = state
                    .bag
                    .iter()
                    .map(|item| json!({ "name": item.name, "count": item.count }))
                    .collect();
                Ok(reply_object(
                    json!({ "items": { "normal": normal, "important": [] } }),
                ))
            }
            _ => Err(GameIoError::new(format!("假战斗没有 query「{query}」"))),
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
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.clock += ms as f64;
        Ok(())
    }

    fn now(&self) -> f64 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clock
    }
}

/// The rows `battle::record` expects, for building a session around a [`FakeBattle`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartRows {
    pub party: Vec<RecordBattleUnit>,
    pub enemies: Vec<RecordBattleUnit>,
}

pub fn start_rows(battle: &FakeBattle) -> StartRows {
    let players: Vec<IoBattleUnit> = battle
        .party()
        .into_iter()
        .map(|member| IoBattleUnit {
            name: Some(member.name),
            id: None,
            book: None,
            hp: Some(member.hp),
            max_hp: Some(member.max_hp),
            mp: Some(member.mp),
            status: member.status,
            boss: false,
        })
        .collect();
    let enemies: Vec<IoBattleUnit> = battle
        .enemies()
        .into_iter()
        .map(|enemy| IoBattleUnit {
            name: Some(enemy.name),
            id: Some(enemy.id),
            book: enemy.book,
            hp: Some(enemy.hp),
            max_hp: Some(enemy.max_hp),
            mp: Some(0),
            status: Vec::new(),
            boss: enemy.boss,
        })
        .collect();
    StartRows {
        party: battle_units(&players),
        enemies: battle_units(&enemies),
    }
}
