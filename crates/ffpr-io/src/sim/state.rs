//! The single mutable game state of the offline fake game (`docs/migration-plan.md` §2 principle 1,
//! §6 M4; `docs/rust-plan.md` §2 R2).
//!
//! Corresponds to TypeScript `src/io/sim/state.ts`. Every operation only changes stored state;
//! walking rules, story conditions, and battle outcomes belong to sibling `sim` modules.
//! [`GameState::snapshot`] returns an owned, deep copy so tests and logs can keep a value that
//! later mutations cannot change.
//!
//! # Shared Mutable State Convention for `sim` (R2)
//!
//! Every downstream `sim` module (`field`, `vehicles`, `queries`, `battle`, `menus`, `shop`,
//! `effects`, `events`, `jumps`, `interactions`, `puppets`, `story`, `game_io`) shares mutable
//! state using the **`#[derive(Clone)]` + `Arc<std::sync::Mutex<Inner>>` handle pattern**:
//!
//! - **Why `Arc<std::sync::Mutex<_>>` (and not `Rc<RefCell<_>>` or `tokio::sync::Mutex`)**:
//!   [`crate::GameIO`] requires `Send + Sync`, and [`crate::GameIO::now`] is synchronous (`&self`),
//!   so `Rc<RefCell<_>>` cannot be stored inside `SimGameIO` and `tokio::sync::Mutex` cannot be
//!   locked inside `now()`. All runtime `sim` operations after `repository.prepare()` are purely
//!   synchronous in-memory work; no `std::sync::Mutex` guard is ever held across `.await`.
//! - **Handle API**: [`GameState`] wraps `Arc<Mutex<GameStateInner>>` and exposes `&self` methods
//!   that acquire the mutex, perform the in-memory update or snapshot, and drop the guard before
//!   returning. Callers such as `create_sim_game_io`, `SimBattle`, `SimMenus`, `SimShop`, and
//!   `SimStory` clone the [`GameState`] handle freely and observe each other's updates, matching
//!   TypeScript's shared class instance references.
//! - **Repository handle**: [`super::GameRepository`] uses the same `Arc<Inner>` handle pattern,
//!   with one-time async `prepare()` serialized by a `tokio::sync::Mutex` and published into a
//!   lock-free `std::sync::OnceLock` so synchronous queries never block.
//! - **Deadlock and poisoning discipline**:
//!   1. Acquire locks via `.lock().unwrap_or_else(PoisonError::into_inner)` — never `.unwrap()` or
//!      `.expect()`.
//!   2. [`GameState`] is a leaf: its methods never invoke external callbacks or other `sim`
//!      components while holding its lock, so re-entrant deadlock is impossible.
//!   3. Stateful sibling components (`SimBattle`, `SimMenus`, `SimShop`, `SimStory`,
//!      `EventLayers`) should follow the same `#[derive(Clone)]` + `Arc<Mutex<Inner>>` handle
//!      pattern and always drop their own mutex guard before invoking any cross-component callback
//!      (for example, `SimShop` releases its lock before calling `on_close` -> `SimStory::after_shop`).

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ffpr_data::{GameData, character_level_at, character_level_for_experience};
use indexmap::IndexMap;
use thiserror::Error;

use super::types::{
    CellTuple, CharacterStats, ChestFlag, EntityRuntimeState, EquipmentSlot, EquippedItem, Facing,
    FlagEntry, GameScene, GameStateInit, GameStateSnapshot, ItemStack, PartyMemberState,
    PositionState, SavedGame, SavedStateSnapshot, ScriptOverride, SimDialog, TimerEntry,
    VariableEntry, VehicleState,
};

/// Errors returned by [`GameState`] validation and mutation methods.
///
/// Chinese error messages match `src/io/sim/state.ts` verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct SimStateError(pub String);

impl SimStateError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// Party member lookup key matching TypeScript `number | string` (`characterId` or `name`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartyMemberRef<'a> {
    CharacterId(i64),
    Name(&'a str),
}

impl From<i64> for PartyMemberRef<'_> {
    fn from(character_id: i64) -> Self {
        Self::CharacterId(character_id)
    }
}

impl<'a> From<&'a str> for PartyMemberRef<'a> {
    fn from(name: &'a str) -> Self {
        Self::Name(name)
    }
}

impl fmt::Display for PartyMemberRef<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CharacterId(id) => write!(formatter, "{id}"),
            Self::Name(name) => formatter.write_str(name),
        }
    }
}

/// Partial update applied by [`GameState::update_party_member`].
///
/// Mirrors `Partial<Omit<PartyMemberState, "name" | "characterId">>` in `src/io/sim/state.ts`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartyMemberPatch {
    pub job_id: Option<i64>,
    pub job: Option<String>,
    pub level: Option<i64>,
    pub hp: Option<i64>,
    pub max_hp: Option<i64>,
    pub mp: Option<i64>,
    pub max_mp: Option<i64>,
    pub statuses: Option<Vec<String>>,
    pub skills: Option<Vec<String>>,
    pub equipment: Option<Vec<EquippedItem>>,
    pub experience: Option<i64>,
    pub stats: Option<CharacterStats>,
}

/// Matches ECMAScript `String.prototype.trim()` whitespace (WhiteSpace + LineTerminator).
pub(crate) fn is_js_whitespace(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{0085}') || ch == '\u{FEFF}'
}

/// Primary collation order for printable ASCII under `en-US` UCA (`String.prototype.localeCompare`).
const ASCII_PRIMARY_ORDER: &[u8] =
    b" _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$0123456789abcdefghijklmnopqrstuvwxyz";

const fn build_primary_table() -> [u16; 128] {
    let mut table = [0u16; 128];
    let mut index = 0;
    while index < ASCII_PRIMARY_ORDER.len() {
        let byte = ASCII_PRIMARY_ORDER[index];
        let weight = (index as u16) + 1;
        table[byte as usize] = weight;
        if byte >= b'a' && byte <= b'z' {
            table[(byte - b'a' + b'A') as usize] = weight;
        }
        index += 1;
    }
    table
}

const ASCII_PRIMARY_WEIGHT: [u16; 128] = build_primary_table();

fn char_primary_weight(ch: char) -> u32 {
    let code = ch as u32;
    if code < 128 {
        u32::from(ASCII_PRIMARY_WEIGHT[code as usize])
    } else {
        1_000 + code
    }
}

/// Compares two strings matching ECMAScript `en-US` `String.prototype.localeCompare` for ASCII
/// flag kinds, script names, and event ids.
fn locale_compare(left: &str, right: &str) -> Ordering {
    let mut left_chars = left.chars();
    let mut right_chars = right.chars();
    loop {
        match (left_chars.next(), right_chars.next()) {
            (Some(a), Some(b)) => {
                let cmp = char_primary_weight(a).cmp(&char_primary_weight(b));
                if cmp != Ordering::Equal {
                    return cmp;
                }
            }
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (None, None) => break,
        }
    }
    for (a, b) in left.chars().zip(right.chars()) {
        if a != b {
            let a_upper = a.is_ascii_uppercase();
            let b_upper = b.is_ascii_uppercase();
            if a_upper != b_upper {
                return a_upper.cmp(&b_upper);
            }
            return a.cmp(&b);
        }
    }
    Ordering::Equal
}

/// Compares two strings in ECMAScript default `Array.prototype.sort()` UTF-16 code unit order.
fn utf16_compare(left: &str, right: &str) -> Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

fn require_positive(value: i64, label: &str) -> Result<i64, SimStateError> {
    if value <= 0 {
        return Err(SimStateError::new(format!(
            "{label} 必须大于 0，实际是 {value}"
        )));
    }
    Ok(value)
}

fn require_non_negative(value: i64, label: &str) -> Result<i64, SimStateError> {
    if value < 0 {
        return Err(SimStateError::new(format!(
            "{label} 不能为负数，实际是 {value}"
        )));
    }
    Ok(value)
}

fn clone_member(member: &PartyMemberState) -> PartyMemberState {
    PartyMemberState {
        character_id: member.character_id,
        name: member.name.clone(),
        job_id: member.job_id,
        job: member.job.clone(),
        level: member.level,
        hp: member.hp,
        max_hp: member.max_hp,
        mp: member.mp,
        max_mp: member.max_mp,
        statuses: member.statuses.clone(),
        skills: member.skills.clone(),
        equipment: Some(member.equipment.clone().unwrap_or_default()),
        experience: Some(member.experience.unwrap_or(0)),
        stats: member.stats,
    }
}

#[derive(Debug)]
struct GameStateInner {
    position: PositionState,
    scene: GameScene,
    vehicle: Option<VehicleState>,
    party: Vec<PartyMemberState>,
    items: HashMap<i64, i64>,
    money: i64,
    opened_chests: HashSet<(i64, i64)>,
    bestiary: HashSet<i64>,
    flags: HashMap<String, HashMap<i64, i64>>,
    triggered_events: HashSet<String>,
    variables: HashMap<(String, i64), VariableEntry>,
    unlocked_jobs: HashSet<String>,
    /// Preserves insertion order so `expire_timers` emits expired scripts in JS `Map` order.
    timers: IndexMap<String, TimerEntry>,
    script_overrides: HashMap<String, String>,
    entities: HashMap<(i64, i64), EntityRuntimeState>,
    debug_notes: HashSet<String>,
    name_input_text: Option<String>,
    dialog: Option<SimDialog>,
    clock_ms: i64,
    saves: i64,
    saved_game: Option<SavedGame>,
}

impl GameStateInner {
    fn new(init: GameStateInit) -> Result<Self, SimStateError> {
        let layer = match init.position.layer {
            None => None,
            Some(value) => Some(require_non_negative(value, "初始位置的层")?),
        };
        let position = PositionState {
            map_id: init.position.map_id,
            cell: init.position.cell,
            layer,
            facing: init.position.facing,
        };
        let money = require_non_negative(init.money.unwrap_or(0), "初始金钱")?;
        let clock_ms = require_non_negative(init.clock_ms.unwrap_or(0), "初始假时钟")?;
        let mut inner = Self {
            position,
            scene: init.scene.unwrap_or(GameScene::Free),
            vehicle: init.vehicle,
            party: init
                .party
                .unwrap_or_default()
                .iter()
                .map(clone_member)
                .collect(),
            items: HashMap::new(),
            money,
            opened_chests: HashSet::new(),
            bestiary: init.bestiary.unwrap_or_default().into_iter().collect(),
            flags: HashMap::new(),
            triggered_events: init
                .triggered_events
                .unwrap_or_default()
                .into_iter()
                .collect(),
            variables: HashMap::new(),
            unlocked_jobs: init.unlocked_jobs.unwrap_or_default().into_iter().collect(),
            timers: IndexMap::new(),
            script_overrides: init
                .script_overrides
                .unwrap_or_default()
                .into_iter()
                .map(|entry| (entry.event_id, entry.script))
                .collect(),
            entities: init
                .entities
                .unwrap_or_default()
                .into_iter()
                .map(|entity| ((entity.map_id, entity.entity_id), entity))
                .collect(),
            debug_notes: init.debug.unwrap_or_default().into_iter().collect(),
            name_input_text: None,
            dialog: None,
            clock_ms,
            saves: 0,
            saved_game: None,
        };
        for item in init.items.unwrap_or_default() {
            inner.add_item(item.item_id, item.count)?;
        }
        for chest in init.opened_chests.unwrap_or_default() {
            inner.opened_chests.insert((chest.map_id, chest.flag_id));
        }
        for flag in init.flags.unwrap_or_default() {
            inner.set_flag(flag.kind, flag.index, flag.value);
        }
        for variable in init.variables.unwrap_or_default() {
            inner.set_variable(variable.kind, variable.index, variable.value);
        }
        for timer in init.timers.unwrap_or_default() {
            inner.timers.insert(timer.script.clone(), timer);
        }
        Ok(inner)
    }

    fn party_member_index(&self, reference: PartyMemberRef<'_>) -> Option<usize> {
        self.party.iter().position(|member| match reference {
            PartyMemberRef::CharacterId(id) => member.character_id == Some(id),
            PartyMemberRef::Name(name) => member.name == name,
        })
    }

    fn update_party_member(
        &mut self,
        reference: PartyMemberRef<'_>,
        patch: PartyMemberPatch,
    ) -> Result<(), SimStateError> {
        let Some(index) = self.party_member_index(reference) else {
            return Err(SimStateError::new(format!(
                "队伍里没有「{reference}」，不能修改"
            )));
        };
        let current = &self.party[index];
        let updated = PartyMemberState {
            character_id: current.character_id,
            name: current.name.clone(),
            job_id: patch.job_id.or(current.job_id),
            job: patch.job.unwrap_or_else(|| current.job.clone()),
            level: patch.level.unwrap_or(current.level),
            hp: patch.hp.unwrap_or(current.hp),
            max_hp: patch.max_hp.unwrap_or(current.max_hp),
            mp: patch.mp.unwrap_or(current.mp),
            max_mp: patch.max_mp.unwrap_or(current.max_mp),
            statuses: patch.statuses.unwrap_or_else(|| current.statuses.clone()),
            skills: patch.skills.unwrap_or_else(|| current.skills.clone()),
            equipment: match patch.equipment {
                Some(equipment) => Some(equipment),
                None => current.equipment.clone(),
            },
            experience: Some(patch.experience.or(current.experience).unwrap_or(0)),
            stats: patch.stats.or(current.stats),
        };
        self.party[index] = updated;
        Ok(())
    }

    fn add_item(&mut self, item_id: i64, count: i64) -> Result<(), SimStateError> {
        require_positive(count, "道具数量")?;
        let held = self.items.get(&item_id).copied().unwrap_or(0);
        self.items.insert(item_id, held + count);
        Ok(())
    }

    fn remove_item(&mut self, item_id: i64, count: i64) -> Result<(), SimStateError> {
        require_positive(count, "道具数量")?;
        let held = self.items.get(&item_id).copied().unwrap_or(0);
        if count > held {
            return Err(SimStateError::new(format!(
                "道具 {item_id} 只有 {held} 个，不能减 {count} 个"
            )));
        }
        let left = held - count;
        if left == 0 {
            self.items.remove(&item_id);
        } else {
            self.items.insert(item_id, left);
        }
        Ok(())
    }

    fn set_flag(&mut self, kind: String, index: i64, value: i64) {
        self.flags.entry(kind).or_default().insert(index, value);
    }

    fn set_variable(&mut self, kind: String, index: i64, value: i64) {
        self.variables
            .insert((kind.clone(), index), VariableEntry { kind, index, value });
    }

    fn expire_timers(&mut self, milliseconds: i64) -> Vec<String> {
        let mut expired = Vec::new();
        self.timers.retain(|script, timer| {
            let remaining = timer.remaining_ms - milliseconds;
            if remaining > 0 {
                timer.remaining_ms = remaining;
                return true;
            }
            expired.push(script.clone());
            if timer.repeating {
                timer.remaining_ms = timer.milliseconds;
                true
            } else {
                false
            }
        });
        expired
    }

    fn snapshot_body(&self) -> SavedStateSnapshot {
        let mut items: Vec<ItemStack> = self
            .items
            .iter()
            .map(|(&item_id, &count)| ItemStack { item_id, count })
            .collect();
        items.sort_by_key(|item| item.item_id);

        let mut opened_chests: Vec<ChestFlag> = self
            .opened_chests
            .iter()
            .map(|&(map_id, flag_id)| ChestFlag { map_id, flag_id })
            .collect();
        opened_chests.sort_by_key(|chest| (chest.map_id, chest.flag_id));

        let mut flags: Vec<FlagEntry> = self
            .flags
            .iter()
            .flat_map(|(kind, table)| {
                table.iter().map(move |(&index, &value)| FlagEntry {
                    kind: kind.clone(),
                    index,
                    value,
                })
            })
            .collect();
        flags.sort_by(|left, right| {
            locale_compare(&left.kind, &right.kind).then_with(|| left.index.cmp(&right.index))
        });

        let mut variables: Vec<VariableEntry> = self.variables.values().cloned().collect();
        variables.sort_by(|left, right| {
            locale_compare(&left.kind, &right.kind).then_with(|| left.index.cmp(&right.index))
        });

        let mut timers: Vec<TimerEntry> = self.timers.values().cloned().collect();
        timers.sort_by(|left, right| locale_compare(&left.script, &right.script));

        let mut script_overrides: Vec<ScriptOverride> = self
            .script_overrides
            .iter()
            .map(|(event_id, script)| ScriptOverride {
                event_id: event_id.clone(),
                script: script.clone(),
            })
            .collect();
        script_overrides.sort_by(|left, right| locale_compare(&left.event_id, &right.event_id));

        let mut entities: Vec<EntityRuntimeState> = self.entities.values().copied().collect();
        entities.sort_by_key(|entity| (entity.map_id, entity.entity_id));

        let mut bestiary: Vec<i64> = self.bestiary.iter().copied().collect();
        bestiary.sort_unstable();

        let mut triggered_events: Vec<String> = self.triggered_events.iter().cloned().collect();
        triggered_events.sort_by(|left, right| utf16_compare(left, right));

        let mut unlocked_jobs: Vec<String> = self.unlocked_jobs.iter().cloned().collect();
        unlocked_jobs.sort_by(|left, right| utf16_compare(left, right));

        let mut debug: Vec<String> = self.debug_notes.iter().cloned().collect();
        debug.sort_by(|left, right| utf16_compare(left, right));

        SavedStateSnapshot {
            position: self.position,
            scene: self.scene,
            dialog: self.dialog.clone(),
            vehicle: self.vehicle.clone(),
            party: self.party.iter().map(clone_member).collect(),
            items,
            money: self.money,
            opened_chests,
            bestiary,
            flags,
            triggered_events,
            variables,
            unlocked_jobs,
            timers,
            script_overrides,
            entities,
            name_input: self.name_input_text.clone(),
            debug,
            clock_ms: self.clock_ms,
        }
    }
}

/// Thread-safe handle to the single mutable state of one offline fake game.
///
/// Cloning a [`GameState`] shares the underlying mutable state (via `Arc<Mutex<_>>`), matching
/// TypeScript's shared `GameState` instance across `field`, `battle`, `menus`, `shop`, `story`,
/// and `create_sim_game_io`.
#[derive(Debug, Clone)]
pub struct GameState {
    inner: Arc<Mutex<GameStateInner>>,
}

impl GameState {
    /// Creates a new fake game state from `init`, validating numeric invariants.
    pub fn new(init: GameStateInit) -> Result<Self, SimStateError> {
        Ok(Self {
            inner: Arc::new(Mutex::new(GameStateInner::new(init)?)),
        })
    }

    fn lock(&self) -> MutexGuard<'_, GameStateInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Move on the current map, keeping the party's current floor layer.
    pub fn move_to(&self, cell: CellTuple) {
        let mut inner = self.lock();
        inner.position.cell = cell;
    }

    /// Move on the current map and update the floor layer (a jump or `ToLayer` tile may land on
    /// another floor of the same map).
    pub fn move_to_layer(&self, cell: CellTuple, layer: Option<i64>) -> Result<(), SimStateError> {
        let layer = match layer {
            None => None,
            Some(value) => Some(require_non_negative(value, "移动到的层")?),
        };
        let mut inner = self.lock();
        inner.position.cell = cell;
        inner.position.layer = layer;
        Ok(())
    }

    /// Move the party to another map, preserving its current facing direction.
    pub fn change_map(
        &self,
        map_id: i64,
        cell: CellTuple,
        layer: Option<i64>,
    ) -> Result<(), SimStateError> {
        let layer = match layer {
            None => None,
            Some(value) => Some(require_non_negative(value, "换图的层")?),
        };
        let mut inner = self.lock();
        inner.position = PositionState {
            map_id,
            cell,
            layer,
            facing: inner.position.facing,
        };
        Ok(())
    }

    pub fn set_facing(&self, facing: Facing) {
        self.lock().position.facing = facing;
    }

    pub fn set_scene(&self, scene: GameScene) {
        let mut inner = self.lock();
        inner.scene = scene;
        if scene != GameScene::NameInput {
            inner.name_input_text = None;
        }
    }

    /// Open the naming box with the script's default text; `set_scene(GameScene::NameInput)` alone
    /// has none.
    pub fn set_name_input(&self, text: impl Into<String>) -> Result<(), SimStateError> {
        let text = text.into();
        if text.trim_matches(is_js_whitespace).is_empty() {
            return Err(SimStateError::new("命名框的默认文字不能为空"));
        }
        let mut inner = self.lock();
        inner.name_input_text = Some(text);
        inner.scene = GameScene::NameInput;
        Ok(())
    }

    /// Accumulate one script message page; the box stays open until `story` pages it.
    pub fn open_dialog(&self, line: impl Into<String>) {
        let mut inner = self.lock();
        let mut lines = inner
            .dialog
            .as_ref()
            .map_or_else(Vec::new, |current| current.lines.clone());
        lines.push(line.into());
        inner.dialog = Some(SimDialog {
            open: true,
            playing: false,
            speaker: None,
            lines,
        });
        inner.scene = GameScene::Dialog;
    }

    /// Close the front dialog page; when no pages remain, clear the dialog and return to `Free`.
    pub fn close_dialog_page(&self) {
        let mut inner = self.lock();
        let Some(current) = inner.dialog.take() else {
            return;
        };
        if current.lines.len() <= 1 {
            inner.dialog = None;
            inner.scene = GameScene::Free;
        } else {
            inner.dialog = Some(SimDialog {
                lines: current.lines[1..].to_vec(),
                ..current
            });
        }
    }

    pub fn has_dialog(&self) -> bool {
        self.lock().dialog.is_some()
    }

    pub fn set_vehicle(&self, vehicle: Option<VehicleState>) {
        self.lock().vehicle = vehicle;
    }

    pub fn set_riding(&self, riding: bool) -> Result<(), SimStateError> {
        let mut inner = self.lock();
        let Some(vehicle) = inner.vehicle.as_mut() else {
            return Err(SimStateError::new("没有交通工具可骑乘，先 setVehicle"));
        };
        vehicle.riding = riding;
        Ok(())
    }

    pub fn add_party_member(&self, member: PartyMemberState) -> Result<(), SimStateError> {
        let mut inner = self.lock();
        let duplicate = inner.party.iter().any(|current| match member.character_id {
            None => current.name == member.name,
            Some(id) => current.character_id == Some(id),
        });
        if duplicate {
            return Err(SimStateError::new(format!(
                "队伍里已经有「{}」，不能重复加入",
                member.name
            )));
        }
        inner.party.push(clone_member(&member));
        Ok(())
    }

    pub fn remove_party_member<'a>(
        &self,
        reference: impl Into<PartyMemberRef<'a>>,
    ) -> Result<(), SimStateError> {
        let reference = reference.into();
        let mut inner = self.lock();
        let Some(index) = inner.party_member_index(reference) else {
            return Err(SimStateError::new(format!(
                "队伍里没有「{reference}」，不能移除"
            )));
        };
        inner.party.remove(index);
        Ok(())
    }

    pub fn update_party_member<'a>(
        &self,
        reference: impl Into<PartyMemberRef<'a>>,
        patch: PartyMemberPatch,
    ) -> Result<(), SimStateError> {
        self.lock().update_party_member(reference.into(), patch)
    }

    /// FF5 `BattleResultProvider.Genelate` distributes `floor(total / living count)` to living
    /// members; dead members receive none. Level-up changes maxima and natural stats but does not
    /// heal current HP/MP (`StatusUpProvider.Execution` and
    /// `GrowthCurveUtility.SetDefaultParameterByInsertType3`).
    pub fn add_experience(&self, amount: i64, data: &GameData) -> Result<(), SimStateError> {
        require_non_negative(amount, "经验值")?;
        if amount == 0 {
            return Ok(());
        }
        let mut inner = self.lock();
        let living = inner.party.iter().filter(|member| member.hp > 0).count();
        if living == 0 {
            return Err(SimStateError::new("假游戏不能在全员倒下时分配战斗经验"));
        }
        let share = amount / (living as i64);
        if share == 0 {
            return Ok(());
        }
        let mut next_party = Vec::with_capacity(inner.party.len());
        for member in &inner.party {
            if member.hp <= 0 {
                next_party.push(member.clone());
                continue;
            }
            let Some(character_id) = member.character_id else {
                return Err(SimStateError::new(format!(
                    "队员「{}」缺少 characterId，不能按游戏数据升级",
                    member.name
                )));
            };
            let experience = member.experience.unwrap_or(0) + share;
            let level = character_level_for_experience(data, character_id, experience);
            let Some(level_value) = level.value else {
                return Err(SimStateError::new(format!(
                    "假游戏升级失败：{}",
                    level.reason.as_deref().unwrap_or("经验表没有等级")
                )));
            };
            let grown = character_level_at(data, character_id, level_value);
            let Some(grown_value) = grown.value else {
                return Err(SimStateError::new(format!(
                    "假游戏升级失败：{}",
                    grown.reason.as_deref().unwrap_or("成长表没有该等级")
                )));
            };
            let mut updated = member.clone();
            updated.level = level_value;
            updated.experience = Some(experience);
            updated.hp = member.hp.min(grown_value.max_hp);
            updated.max_hp = grown_value.max_hp;
            updated.mp = member.mp.min(grown_value.max_mp);
            updated.max_mp = grown_value.max_mp;
            updated.stats = Some(grown_value.stats);
            next_party.push(updated);
        }
        inner.party = next_party;
        Ok(())
    }

    pub fn add_item(&self, item_id: i64, count: i64) -> Result<(), SimStateError> {
        self.lock().add_item(item_id, count)
    }

    pub fn remove_item(&self, item_id: i64, count: i64) -> Result<(), SimStateError> {
        self.lock().remove_item(item_id, count)
    }

    pub fn equip_item(
        &self,
        member_name: &str,
        slot: EquipmentSlot,
        item_id: Option<i64>,
    ) -> Result<(), SimStateError> {
        if let Some(id) = item_id {
            require_positive(id, "装备道具 id")?;
        }
        let mut inner = self.lock();
        let Some(member) = inner
            .party
            .iter()
            .find(|current| current.name == member_name)
        else {
            return Err(SimStateError::new(format!(
                "队伍里没有「{member_name}」，不能换装"
            )));
        };
        let mut equipment = member.equipment.clone().unwrap_or_default();
        let index = equipment.iter().position(|item| item.slot == slot);
        let previous = index.map(|idx| equipment[idx].item_id);
        if previous == item_id {
            return Ok(());
        }
        if let Some(id) = item_id {
            inner.remove_item(id, 1)?;
        }
        if let Some(prev) = previous {
            inner.add_item(prev, 1)?;
        }
        if let Some(idx) = index {
            equipment.remove(idx);
        }
        if let Some(id) = item_id {
            equipment.push(EquippedItem { slot, item_id: id });
        }
        inner.update_party_member(
            PartyMemberRef::Name(member_name),
            PartyMemberPatch {
                equipment: Some(equipment),
                ..PartyMemberPatch::default()
            },
        )
    }

    pub fn record_save(&self, slot: i64) -> Result<(), SimStateError> {
        if slot != 20 {
            return Err(SimStateError::new(format!(
                "假游戏只能写 20 号位，拒绝写 {slot} 号位"
            )));
        }
        let mut inner = self.lock();
        inner.saves += 1;
        let state = inner.snapshot_body();
        inner.saved_game = Some(SavedGame { slot: 20, state });
        Ok(())
    }

    pub fn add_money(&self, amount: i64) -> Result<(), SimStateError> {
        require_non_negative(amount, "加钱的金额")?;
        self.lock().money += amount;
        Ok(())
    }

    pub fn remove_money(&self, amount: i64) -> Result<(), SimStateError> {
        require_non_negative(amount, "减钱的金额")?;
        let mut inner = self.lock();
        if amount > inner.money {
            return Err(SimStateError::new(format!(
                "只有 {} 金币，不能减 {amount} 金币",
                inner.money
            )));
        }
        inner.money -= amount;
        Ok(())
    }

    /// Returns `true` only for the first opening; a repeated call adds nothing.
    pub fn open_chest(
        &self,
        map_id: i64,
        flag_id: i64,
        reward: Option<ItemStack>,
    ) -> Result<bool, SimStateError> {
        let mut inner = self.lock();
        let key = (map_id, flag_id);
        if inner.opened_chests.contains(&key) {
            return Ok(false);
        }
        if let Some(reward) = reward {
            inner.add_item(reward.item_id, reward.count)?;
        }
        inner.opened_chests.insert(key);
        Ok(true)
    }

    pub fn is_chest_open(&self, map_id: i64, flag_id: i64) -> bool {
        self.lock().opened_chests.contains(&(map_id, flag_id))
    }

    pub fn set_flag(&self, kind: impl Into<String>, index: i64, value: i64) {
        self.lock().set_flag(kind.into(), index, value);
    }

    pub fn clear_flag(&self, kind: &str, index: i64) {
        let mut inner = self.lock();
        let remove_kind = if let Some(table) = inner.flags.get_mut(kind) {
            table.remove(&index);
            table.is_empty()
        } else {
            false
        };
        if remove_kind {
            inner.flags.remove(kind);
        }
    }

    pub fn flag_value(&self, kind: &str, index: i64) -> Option<i64> {
        self.lock()
            .flags
            .get(kind)
            .and_then(|table| table.get(&index))
            .copied()
    }

    /// Returns `true` only the first time this one-off event is recorded.
    pub fn trigger_event(&self, event_key: impl Into<String>) -> bool {
        self.lock().triggered_events.insert(event_key.into())
    }

    pub fn register_bestiary(&self, book_id: i64) -> bool {
        self.lock().bestiary.insert(book_id)
    }

    pub fn set_variable(&self, kind: impl Into<String>, index: i64, value: i64) {
        self.lock().set_variable(kind.into(), index, value);
    }

    pub fn clear_variable(&self, kind: &str, index: i64) {
        let mut inner = self.lock();
        inner.variables.remove(&(kind.to_owned(), index));
    }

    pub fn variable_value(&self, kind: &str, index: i64) -> Option<i64> {
        self.lock()
            .variables
            .get(&(kind.to_owned(), index))
            .map(|entry| entry.value)
    }

    pub fn unlock_job(&self, job: impl Into<String>) -> Result<bool, SimStateError> {
        let job = job.into();
        if job.is_empty() {
            return Err(SimStateError::new("假游戏不能开放空名字的职业"));
        }
        Ok(self.lock().unlocked_jobs.insert(job))
    }

    pub fn start_timer(
        &self,
        script: impl Into<String>,
        milliseconds: i64,
        repeating: bool,
    ) -> Result<(), SimStateError> {
        let script = script.into();
        if script.is_empty() {
            return Err(SimStateError::new("假游戏的计时器缺少脚本名"));
        }
        require_non_negative(milliseconds, "计时器毫秒数")?;
        self.lock().timers.insert(
            script.clone(),
            TimerEntry {
                script,
                milliseconds,
                remaining_ms: milliseconds,
                repeating,
            },
        );
        Ok(())
    }

    pub fn finish_timer(&self, script: Option<&str>) {
        let mut inner = self.lock();
        match script {
            None => inner.timers.clear(),
            Some(script) => {
                inner.timers.shift_remove(script);
            }
        }
    }

    pub fn reset_timer(&self, script: Option<&str>) {
        let mut inner = self.lock();
        for (key, timer) in &mut inner.timers {
            if script.is_some_and(|wanted| wanted != key.as_str()) {
                continue;
            }
            timer.remaining_ms = timer.milliseconds;
        }
    }

    pub fn set_script_override(
        &self,
        event_id: impl Into<String>,
        script: impl Into<String>,
    ) -> Result<(), SimStateError> {
        let event_id = event_id.into();
        let script = script.into();
        if event_id.is_empty() {
            return Err(SimStateError::new("假游戏的换脚本缺少事件对象 id"));
        }
        if script.is_empty() {
            return Err(SimStateError::new("假游戏的换脚本目标为空"));
        }
        self.lock().script_overrides.insert(event_id, script);
        Ok(())
    }

    pub fn script_override(&self, event_id: &str) -> Option<String> {
        self.lock().script_overrides.get(event_id).cloned()
    }

    pub fn set_entity_position(&self, map_id: i64, entity_id: i64, cell: CellTuple) {
        let mut inner = self.lock();
        let key = (map_id, entity_id);
        let active = inner.entities.get(&key).is_none_or(|entity| entity.active);
        inner.entities.insert(
            key,
            EntityRuntimeState {
                map_id,
                entity_id,
                cell,
                active,
            },
        );
    }

    pub fn set_entity_active(
        &self,
        map_id: i64,
        entity_id: i64,
        active: bool,
    ) -> Result<(), SimStateError> {
        let mut inner = self.lock();
        let Some(current) = inner.entities.get_mut(&(map_id, entity_id)) else {
            return Err(SimStateError::new(format!(
                "实体 {map_id}:{entity_id} 还没有位置，不能改显隐"
            )));
        };
        current.active = active;
        Ok(())
    }

    pub fn entity_state(&self, map_id: i64, entity_id: i64) -> Option<EntityRuntimeState> {
        self.lock().entities.get(&(map_id, entity_id)).copied()
    }

    pub fn note(&self, message: impl Into<String>) {
        let message = message.into();
        if !message.is_empty() {
            self.lock().debug_notes.insert(message);
        }
    }

    /// Advance the fake clock; returns the scripts of timers that expired during this step.
    pub fn advance_clock(&self, milliseconds: i64) -> Result<Vec<String>, SimStateError> {
        require_non_negative(milliseconds, "假时钟增量")?;
        let mut inner = self.lock();
        inner.clock_ms += milliseconds;
        Ok(inner.expire_timers(milliseconds))
    }

    /// Returns a deep, immutable snapshot of the current state.
    pub fn snapshot(&self) -> GameStateSnapshot {
        let inner = self.lock();
        let body = inner.snapshot_body();
        GameStateSnapshot {
            position: body.position,
            scene: body.scene,
            dialog: body.dialog,
            vehicle: body.vehicle,
            party: body.party,
            items: body.items,
            money: body.money,
            opened_chests: body.opened_chests,
            bestiary: body.bestiary,
            flags: body.flags,
            triggered_events: body.triggered_events,
            variables: body.variables,
            unlocked_jobs: body.unlocked_jobs,
            timers: body.timers,
            script_overrides: body.script_overrides,
            entities: body.entities,
            name_input: body.name_input,
            debug: body.debug,
            clock_ms: body.clock_ms,
            saves: inner.saves,
            saved_game: inner.saved_game.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use ffpr_data::query::{BuildIndexesExtras, ExportInput, StaticTables, build_indexes};
    use ffpr_data::{
        CharacterExperienceRow, CharacterExport, CharacterGrowthRow, CharacterStats, GameCharacter,
        GameData, GameDataSummary, TrilingualNames,
    };

    use super::{GameState, PartyMemberPatch};
    use crate::sim::types::{
        ChestFlag, EquipmentSlot, EquippedItem, Facing, FlagEntry, GameScene, GameStateInit,
        ItemStack, PartyMemberState, PositionState, VehicleKind, VehicleState,
    };

    fn initial_state() -> GameState {
        let mut init = GameStateInit::new(PositionState {
            map_id: 2,
            cell: [1, 1],
            layer: Some(1),
            facing: Facing::Down,
        });
        init.party = Some(vec![PartyMemberState {
            character_id: None,
            name: "测试勇者".to_owned(),
            job_id: None,
            job: "自由人".to_owned(),
            level: 1,
            hp: 30,
            max_hp: 30,
            mp: 5,
            max_mp: 5,
            statuses: Vec::new(),
            skills: Vec::new(),
            equipment: None,
            experience: None,
            stats: None,
        }]);
        init.items = Some(vec![ItemStack {
            item_id: 10,
            count: 1,
        }]);
        init.money = Some(100);
        GameState::new(init).expect("initial state")
    }

    // --- Ported from test/io/sim/state.test.ts ---

    #[test]
    fn position_facing_scene_and_vehicle_changes_appear_in_the_snapshot() {
        let state = initial_state();
        state.move_to([2, 2]);
        state.set_facing(Facing::Left);
        state.set_scene(GameScene::Dialog);
        state.set_vehicle(Some(VehicleState {
            kind: VehicleKind::Chocobo,
            map_id: 2,
            cell: [2, 2],
            riding: false,
            enabled: None,
            transportation_id: None,
        }));
        state.set_riding(true).expect("set_riding");
        state.change_map(3, [2, 2], Some(1)).expect("change_map");

        let snapshot = state.snapshot();
        assert_eq!(
            snapshot.position,
            PositionState {
                map_id: 3,
                cell: [2, 2],
                layer: Some(1),
                facing: Facing::Left,
            }
        );
        assert_eq!(snapshot.scene, GameScene::Dialog);
        assert_eq!(
            snapshot.vehicle,
            Some(VehicleState {
                kind: VehicleKind::Chocobo,
                map_id: 2,
                cell: [2, 2],
                riding: true,
                enabled: None,
                transportation_id: None,
            })
        );
    }

    #[test]
    fn setting_and_clearing_one_flag_keeps_other_bits_and_kinds_independent() {
        let state = initial_state();
        state.set_flag("ScenarioFlag1", 0, 1);
        state.set_flag("ScenarioFlag1", 3, 2);
        state.set_flag("ScenarioFlag2", 0, 1);
        assert_eq!(state.flag_value("ScenarioFlag1", 0), Some(1));
        assert_eq!(state.flag_value("ScenarioFlag1", 3), Some(2));

        state.clear_flag("ScenarioFlag1", 0);
        assert_eq!(state.flag_value("ScenarioFlag1", 0), None);
        assert_eq!(state.flag_value("ScenarioFlag1", 3), Some(2));
        assert_eq!(
            state.snapshot().flags,
            vec![
                FlagEntry {
                    kind: "ScenarioFlag1".to_owned(),
                    index: 3,
                    value: 2,
                },
                FlagEntry {
                    kind: "ScenarioFlag2".to_owned(),
                    index: 0,
                    value: 1,
                },
            ]
        );
    }

    #[test]
    fn opening_the_same_chest_twice_adds_the_reward_only_once() {
        let state = initial_state();
        let reward = Some(ItemStack {
            item_id: 10,
            count: 2,
        });
        assert!(state.open_chest(2, 11, reward).expect("first open"));
        assert!(!state.open_chest(2, 11, reward).expect("second open"));

        let snapshot = state.snapshot();
        assert_eq!(
            snapshot.items,
            vec![ItemStack {
                item_id: 10,
                count: 3,
            }]
        );
        assert_eq!(
            snapshot.opened_chests,
            vec![ChestFlag {
                map_id: 2,
                flag_id: 11,
            }]
        );
        assert!(state.is_chest_open(2, 11));
        assert!(!state.is_chest_open(2, 12));
    }

    #[test]
    fn items_and_money_add_remove_and_reject_spending_more_than_held() {
        let state = initial_state();
        state.add_item(20, 2).expect("add 20");
        state.add_item(10, 1).expect("add 10");
        state.remove_item(10, 2).expect("remove 10");
        state.add_money(50).expect("add money");
        state.remove_money(120).expect("remove money");
        assert_eq!(
            state.snapshot().items,
            vec![ItemStack {
                item_id: 20,
                count: 2,
            }]
        );
        assert_eq!(state.snapshot().money, 30);

        let item_err = state.remove_item(20, 3).expect_err("over-spend item");
        assert!(item_err.to_string().contains("只有 2 个"), "{item_err}");
        let money_err = state.remove_money(31).expect_err("over-spend money");
        assert!(
            money_err.to_string().contains("只有 30 金币"),
            "{money_err}"
        );
    }

    #[test]
    fn party_members_can_join_change_status_learn_skills_and_leave() {
        let state = initial_state();
        state
            .add_party_member(PartyMemberState {
                character_id: None,
                name: "测试法师".to_owned(),
                job_id: None,
                job: "白魔导士".to_owned(),
                level: 1,
                hp: 20,
                max_hp: 20,
                mp: 12,
                max_mp: 12,
                statuses: Vec::new(),
                skills: Vec::new(),
                equipment: None,
                experience: None,
                stats: None,
            })
            .expect("join mage");
        state
            .update_party_member(
                "测试勇者",
                PartyMemberPatch {
                    hp: Some(12),
                    statuses: Some(vec!["中毒".to_owned()]),
                    skills: Some(vec!["治疗".to_owned()]),
                    ..PartyMemberPatch::default()
                },
            )
            .expect("update hero");
        state
            .update_party_member(
                "测试法师",
                PartyMemberPatch {
                    level: Some(2),
                    mp: Some(20),
                    max_mp: Some(24),
                    ..PartyMemberPatch::default()
                },
            )
            .expect("update mage");
        state.remove_party_member("测试勇者").expect("remove hero");

        let party = state.snapshot().party;
        assert_eq!(party.len(), 1);
        assert_eq!(party[0].name, "测试法师");
        assert_eq!(party[0].level, 2);

        let dup_err = state
            .add_party_member(PartyMemberState {
                character_id: None,
                name: "测试法师".to_owned(),
                job_id: None,
                job: "白魔导士".to_owned(),
                level: 2,
                hp: 20,
                max_hp: 20,
                mp: 20,
                max_mp: 24,
                statuses: Vec::new(),
                skills: Vec::new(),
                equipment: None,
                experience: None,
                stats: None,
            })
            .expect_err("duplicate join");
        assert!(dup_err.to_string().contains("已经有"), "{dup_err}");
    }

    #[test]
    fn bestiary_one_off_events_and_the_fake_clock_only_move_forward() {
        let state = initial_state();
        assert!(state.register_bestiary(500));
        assert!(!state.register_bestiary(500));
        assert!(state.trigger_event("2:ev_test.json:7"));
        assert!(!state.trigger_event("2:ev_test.json:7"));
        state.advance_clock(250).expect("clock 250");
        state.advance_clock(500).expect("clock 500");

        let snapshot = state.snapshot();
        assert_eq!(snapshot.bestiary, vec![500]);
        assert_eq!(snapshot.triggered_events, vec!["2:ev_test.json:7"]);
        assert_eq!(snapshot.clock_ms, 750);

        let clock_err = state.advance_clock(-1).expect_err("negative clock");
        assert!(clock_err.to_string().contains("不能为负数"), "{clock_err}");
    }

    #[test]
    fn a_snapshot_is_a_frozen_copy_unaffected_by_later_state_changes() {
        let state = initial_state();
        let snapshot = state.snapshot();
        state.add_item(20, 1).expect("add item");
        state.add_money(50).expect("add money");
        state.set_flag("ScenarioFlag1", 0, 1);
        state
            .update_party_member(
                "测试勇者",
                PartyMemberPatch {
                    hp: Some(1),
                    statuses: Some(vec!["石化".to_owned()]),
                    ..PartyMemberPatch::default()
                },
            )
            .expect("update hero");
        state.advance_clock(100).expect("advance clock");

        assert_eq!(
            snapshot.items,
            vec![ItemStack {
                item_id: 10,
                count: 1,
            }]
        );
        assert_eq!(snapshot.money, 100);
        assert!(snapshot.flags.is_empty());
        assert_eq!(snapshot.party[0].hp, 30);
        assert!(snapshot.party[0].statuses.is_empty());
        assert_eq!(snapshot.clock_ms, 0);
    }

    // --- Ported from test/io/sim/growth.test.ts ---

    const STATS: CharacterStats = CharacterStats {
        strength: 26,
        vitality: 25,
        agility: 27,
        intelligence: 0,
        spirit: 0,
        magic: 28,
        luck: 0,
    };

    fn test_character(id: i64) -> GameCharacter {
        GameCharacter {
            id,
            names: TrilingualNames {
                ja: Some(format!("テスト{id}")),
                en: Some(format!("Test {id}")),
                zhc: Some(format!("测试{id}")),
            },
            initial_job_id: 3,
            initial_job_names: TrilingualNames {
                ja: Some("テスト職".to_owned()),
                en: Some("Test Job".to_owned()),
                zhc: Some("测试职".to_owned()),
            },
            initial_level: 1,
            initial_experience: 0,
            initial_hp: 35,
            initial_mp: 5,
            initial_stats: STATS,
            growth_curve_group_id: 5,
            experience_table_group_id: 1,
            base_hp: 0,
            base_mp: 0,
            base_stats: CharacterStats {
                strength: 2,
                vitality: 1,
                agility: 3,
                intelligence: 0,
                spirit: 0,
                magic: 4,
                luck: 0,
            },
            job_stats: CharacterStats {
                strength: 24,
                vitality: 24,
                agility: 24,
                intelligence: 0,
                spirit: 0,
                magic: 24,
                luck: 0,
            },
        }
    }

    fn test_growth(level: i64, hp: i64, mp: i64, strength: i64) -> CharacterGrowthRow {
        CharacterGrowthRow {
            group_id: 5,
            level,
            hp,
            mp,
            stats: CharacterStats {
                strength,
                vitality: 0,
                agility: 0,
                intelligence: 0,
                spirit: 0,
                magic: 0,
                luck: 0,
            },
        }
    }

    fn growth_data() -> GameData {
        let characters = CharacterExport {
            characters: vec![test_character(1), test_character(2), test_character(3)],
            growth: vec![
                test_growth(1, 20, 3, 0),
                test_growth(2, 25, 5, 1),
                test_growth(3, 30, 8, 1),
            ],
            experience: vec![
                CharacterExperienceRow {
                    group_id: 1,
                    level: 1,
                    total_experience: 0,
                },
                CharacterExperienceRow {
                    group_id: 1,
                    level: 2,
                    total_experience: 10,
                },
                CharacterExperienceRow {
                    group_id: 1,
                    level: 3,
                    total_experience: 33,
                },
            ],
        };
        build_indexes(
            "ff1",
            ExportInput {
                maps: Vec::new(),
                items: Vec::new(),
                characters: Some(characters),
                summary: GameDataSummary {
                    game: "ff1".to_owned(),
                    maps: 0,
                },
            },
            StaticTables::default(),
            BuildIndexesExtras::default(),
        )
    }

    fn growth_member(character_id: Option<i64>, hp: i64) -> PartyMemberState {
        PartyMemberState {
            character_id,
            name: character_id.map_or_else(|| "无编号".to_owned(), |id| format!("测试{id}")),
            job_id: Some(3),
            job: "测试职".to_owned(),
            level: 1,
            hp,
            max_hp: 35,
            mp: 5,
            max_mp: 5,
            statuses: Vec::new(),
            skills: Vec::new(),
            equipment: None,
            experience: Some(0),
            stats: Some(STATS),
        }
    }

    fn growth_state(party: Vec<PartyMemberState>) -> GameState {
        let mut init = GameStateInit::new(PositionState {
            map_id: 1,
            cell: [0, 0],
            layer: None,
            facing: Facing::Down,
        });
        init.party = Some(party);
        GameState::new(init).expect("growth state")
    }

    #[test]
    fn battle_experience_is_floored_and_split_among_living_members_only() {
        let game = growth_state(vec![
            growth_member(Some(1), 30),
            growth_member(Some(2), 10),
            growth_member(Some(3), 0),
        ]);
        game.add_experience(25, &growth_data()).expect("add exp");

        let party = game.snapshot().party;
        assert_eq!(party[0].experience, Some(12));
        assert_eq!(party[1].experience, Some(12));
        assert_eq!(party[2].experience, Some(0));
        assert_eq!(party[0].level, 2);
        assert_eq!(party[0].max_hp, 44);
        assert_eq!(party[0].max_mp, 9);
        assert_eq!(party[0].hp, 30);
        assert_eq!(party[0].mp, 5);
        assert_eq!(party[2].level, 1);
        assert_eq!(party[2].max_hp, 35);
    }

    #[test]
    fn one_reward_can_cross_several_levels_and_raises_maxima_without_healing() {
        let game = growth_state(vec![growth_member(Some(1), 17)]);
        game.update_party_member(
            1,
            PartyMemberPatch {
                mp: Some(2),
                ..PartyMemberPatch::default()
            },
        )
        .expect("set mp");
        game.add_experience(50, &growth_data()).expect("add exp");

        let grown = &game.snapshot().party[0];
        assert_eq!(grown.level, 3);
        assert_eq!(grown.experience, Some(50));
        assert_eq!(grown.hp, 17);
        assert_eq!(grown.max_hp, 53);
        assert_eq!(grown.mp, 2);
        assert_eq!(grown.max_mp, 15);
        assert_eq!(grown.stats.map(|stats| stats.strength), Some(27));
    }

    #[test]
    fn growth_rejects_members_or_master_rows_that_have_no_character_id() {
        let missing_id = growth_state(vec![growth_member(None, 30)])
            .add_experience(10, &growth_data())
            .expect_err("missing characterId");
        assert!(
            missing_id.to_string().contains("缺少 characterId"),
            "{missing_id}"
        );

        let unknown_char = growth_state(vec![growth_member(Some(99), 30)])
            .add_experience(10, &growth_data())
            .expect_err("unknown character");
        assert!(
            unknown_char.to_string().contains("没有找到角色 99"),
            "{unknown_char}"
        );
    }

    // --- Additional Rust contract & JSON parity tests ---

    #[test]
    fn cloned_handle_shares_mutable_state_and_snapshot_json_key_order_matches_ts() {
        let state = initial_state();
        let shared = state.clone();
        shared.add_item(21, 1).expect("add sword");
        shared
            .equip_item("测试勇者", EquipmentSlot::Weapon, Some(21))
            .expect("equip");
        shared.record_save(20).expect("save slot 20");
        assert!(
            shared
                .record_save(1)
                .expect_err("slot 1 rejected")
                .to_string()
                .contains("拒绝写 1 号位")
        );

        let snapshot = state.snapshot();
        assert_eq!(
            snapshot.party[0].equipment,
            Some(vec![EquippedItem {
                slot: EquipmentSlot::Weapon,
                item_id: 21,
            }])
        );
        assert_eq!(snapshot.saves, 1);
        assert_eq!(snapshot.saved_game.as_ref().map(|save| save.slot), Some(20));

        let encoded = serde_json::to_value(&snapshot).expect("serialize snapshot");
        let keys: Vec<&str> = encoded
            .as_object()
            .expect("snapshot object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            vec![
                "position",
                "scene",
                "dialog",
                "vehicle",
                "party",
                "items",
                "money",
                "openedChests",
                "bestiary",
                "flags",
                "triggeredEvents",
                "variables",
                "unlockedJobs",
                "timers",
                "scriptOverrides",
                "entities",
                "nameInput",
                "debug",
                "clockMs",
                "saves",
                "savedGame",
            ]
        );
        let member_keys: Vec<&str> = encoded["party"][0]
            .as_object()
            .expect("member object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            member_keys,
            vec![
                "name",
                "job",
                "level",
                "hp",
                "maxHp",
                "mp",
                "maxMp",
                "statuses",
                "skills",
                "equipment",
                "experience",
            ]
        );
    }

    #[test]
    fn timers_dialog_name_input_and_entities_follow_ts_semantics() {
        let state = initial_state();
        state.start_timer("sc_second", 300, false).expect("timer 1");
        state.start_timer("sc_first", 200, true).expect("timer 2");
        assert_eq!(
            state.advance_clock(200).expect("tick 200"),
            vec!["sc_first"]
        );
        assert_eq!(
            state
                .snapshot()
                .timers
                .iter()
                .map(|t| t.script.as_str())
                .collect::<Vec<_>>(),
            vec!["sc_first", "sc_second"]
        );
        // Repeating timer reset to 200ms; non-repeating sc_second has 100ms left.
        assert_eq!(
            state.advance_clock(100).expect("tick 100"),
            vec!["sc_second"]
        );
        assert_eq!(state.snapshot().timers.len(), 1);
        state.reset_timer(None);
        assert_eq!(state.snapshot().timers[0].remaining_ms, 200);
        state.finish_timer(Some("sc_first"));
        assert!(state.snapshot().timers.is_empty());

        state.open_dialog("第一页");
        state.open_dialog("第二页");
        assert!(state.has_dialog());
        assert_eq!(state.snapshot().scene, GameScene::Dialog);
        state.close_dialog_page();
        assert!(state.has_dialog());
        assert_eq!(
            state.snapshot().dialog.as_ref().map(|d| d.lines.clone()),
            Some(vec!["第二页".to_owned()])
        );
        state.close_dialog_page();
        assert!(!state.has_dialog());
        assert_eq!(state.snapshot().scene, GameScene::Free);

        assert!(
            state
                .set_name_input("   ")
                .expect_err("blank name")
                .to_string()
                .contains("不能为空")
        );
        state.set_name_input("巴兹").expect("name input");
        assert_eq!(state.snapshot().name_input.as_deref(), Some("巴兹"));
        assert_eq!(state.snapshot().scene, GameScene::NameInput);
        state.set_scene(GameScene::Free);
        assert_eq!(state.snapshot().name_input, None);

        assert!(
            state
                .set_entity_active(2, 7, false)
                .expect_err("entity without position")
                .to_string()
                .contains("还没有位置")
        );
        state.set_entity_position(2, 7, [4, 5]);
        state.set_entity_active(2, 7, false).expect("hide entity");
        assert_eq!(
            state
                .entity_state(2, 7)
                .map(|entity| (entity.cell, entity.active)),
            Some(([4, 5], false))
        );
    }
}
