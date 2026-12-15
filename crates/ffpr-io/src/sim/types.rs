//! Shapes shared by the offline fake game (`docs/migration-plan.md` §2 principle 1, §6 M4;
//! `docs/rust-plan.md` §2 R2).
//!
//! Corresponds to TypeScript `src/io/sim/types.ts`. The fake game keeps exactly the facts a
//! chapter run can change: where the party is, what the game is showing, what the party owns,
//! and which game flags are set. Repository result types live in [`super::repository`] so this
//! module only holds the state contract.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};

pub use ffpr_data::{CellTuple, CharacterStats};

/// Deserializes a JSON field that distinguishes absent (`None`), explicit `null` (`Some(None)`),
/// and a present value (`Some(Some(T))`). Pair with
/// `#[serde(default, skip_serializing_if = "Option::is_none")]`.
fn deserialize_optional_nullable<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Cardinal facing direction of the party on the map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Facing {
    Up,
    Right,
    Down,
    Left,
}

/// Ordered list of facing directions matching `FACINGS` in `src/io/sim/types.ts`.
pub const FACINGS: [Facing; 4] = [Facing::Up, Facing::Right, Facing::Down, Facing::Left];

impl Facing {
    /// Parses a canonical wire string (`"Up"`, `"Right"`, `"Down"`, `"Left"`).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "Up" => Some(Self::Up),
            "Right" => Some(Self::Right),
            "Down" => Some(Self::Down),
            "Left" => Some(Self::Left),
            _ => None,
        }
    }

    /// Returns the canonical wire string matching TypeScript `Facing`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Up => "Up",
            Self::Right => "Right",
            Self::Down => "Down",
            Self::Left => "Left",
        }
    }
}

impl fmt::Display for Facing {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The coarse game screen state the executor can observe; dialog pages are not modeled yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GameScene {
    Free,
    Dialog,
    Choice,
    Battle,
    Menu,
    Shop,
    NameInput,
    GameOver,
}

/// Ordered list of game scenes matching `GAME_SCENES` in `src/io/sim/types.ts`.
pub const GAME_SCENES: [GameScene; 8] = [
    GameScene::Free,
    GameScene::Dialog,
    GameScene::Choice,
    GameScene::Battle,
    GameScene::Menu,
    GameScene::Shop,
    GameScene::NameInput,
    GameScene::GameOver,
];

impl GameScene {
    /// Parses a canonical wire string matching TypeScript `GameScene`.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "free" => Some(Self::Free),
            "dialog" => Some(Self::Dialog),
            "choice" => Some(Self::Choice),
            "battle" => Some(Self::Battle),
            "menu" => Some(Self::Menu),
            "shop" => Some(Self::Shop),
            "nameInput" => Some(Self::NameInput),
            "gameOver" => Some(Self::GameOver),
            _ => None,
        }
    }

    /// Returns the canonical wire string matching TypeScript `GameScene`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Free => "free",
            Self::Dialog => "dialog",
            Self::Choice => "choice",
            Self::Battle => "battle",
            Self::Menu => "menu",
            Self::Shop => "shop",
            Self::NameInput => "nameInput",
            Self::GameOver => "gameOver",
        }
    }
}

impl fmt::Display for GameScene {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Vehicles that can appear on the world map. `walk` is the absence of a vehicle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VehicleKind {
    Chocobo,
    BlackChocobo,
    Ship,
    Drake,
    Airship,
    Submarine,
}

/// Ordered list of world-map vehicles matching `VEHICLE_KINDS` in `src/io/sim/types.ts`.
pub const VEHICLE_KINDS: [VehicleKind; 6] = [
    VehicleKind::Chocobo,
    VehicleKind::BlackChocobo,
    VehicleKind::Ship,
    VehicleKind::Drake,
    VehicleKind::Airship,
    VehicleKind::Submarine,
];

impl VehicleKind {
    /// Parses a canonical wire string matching TypeScript `sim/types.ts`'s `VehicleKind`.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "chocobo" => Some(Self::Chocobo),
            "blackChocobo" => Some(Self::BlackChocobo),
            "ship" => Some(Self::Ship),
            "drake" => Some(Self::Drake),
            "airship" => Some(Self::Airship),
            "submarine" => Some(Self::Submarine),
            _ => None,
        }
    }

    /// Returns the canonical wire string matching TypeScript `VehicleKind`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chocobo => "chocobo",
            Self::BlackChocobo => "blackChocobo",
            Self::Ship => "ship",
            Self::Drake => "drake",
            Self::Airship => "airship",
            Self::Submarine => "submarine",
        }
    }

    /// Converts to `ffpr_data`'s [`ffpr_data::WorldMode`].
    pub const fn to_world_mode(self) -> ffpr_data::WorldMode {
        match self {
            Self::Chocobo => ffpr_data::WorldMode::Chocobo,
            Self::BlackChocobo => ffpr_data::WorldMode::BlackChocobo,
            Self::Ship => ffpr_data::WorldMode::Ship,
            Self::Drake => ffpr_data::WorldMode::Drake,
            Self::Airship => ffpr_data::WorldMode::Airship,
            Self::Submarine => ffpr_data::WorldMode::Submarine,
        }
    }

    /// Converts to `ffpr_data`'s [`ffpr_data::VehicleKind`].
    pub const fn to_data_vehicle_kind(self) -> ffpr_data::VehicleKind {
        match self {
            Self::Chocobo => ffpr_data::VehicleKind::Chocobo,
            Self::BlackChocobo => ffpr_data::VehicleKind::BlackChocobo,
            Self::Ship => ffpr_data::VehicleKind::Ship,
            Self::Drake => ffpr_data::VehicleKind::Drake,
            Self::Airship => ffpr_data::VehicleKind::Airship,
            Self::Submarine => ffpr_data::VehicleKind::Submarine,
        }
    }

    /// Converts from `ffpr_data`'s [`ffpr_data::VehicleKind`]; `MagicalArmor` has no world grid
    /// and yields `None`.
    pub const fn from_data_vehicle_kind(kind: ffpr_data::VehicleKind) -> Option<Self> {
        match kind {
            ffpr_data::VehicleKind::Chocobo => Some(Self::Chocobo),
            ffpr_data::VehicleKind::BlackChocobo => Some(Self::BlackChocobo),
            ffpr_data::VehicleKind::Ship => Some(Self::Ship),
            ffpr_data::VehicleKind::Drake => Some(Self::Drake),
            ffpr_data::VehicleKind::Airship => Some(Self::Airship),
            ffpr_data::VehicleKind::Submarine => Some(Self::Submarine),
            ffpr_data::VehicleKind::MagicalArmor => None,
        }
    }
}

impl fmt::Display for VehicleKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A world-map travel mode, matching `data/export`'s [`ffpr_data::WorldMode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TravelMode {
    Walk,
    Chocobo,
    BlackChocobo,
    Ship,
    Drake,
    Airship,
    Submarine,
}

/// Ordered list of travel modes matching `TRAVEL_MODES` in `src/io/sim/types.ts`.
pub const TRAVEL_MODES: [TravelMode; 7] = [
    TravelMode::Walk,
    TravelMode::Chocobo,
    TravelMode::BlackChocobo,
    TravelMode::Ship,
    TravelMode::Drake,
    TravelMode::Airship,
    TravelMode::Submarine,
];

impl TravelMode {
    /// Parses a canonical wire string matching TypeScript `TravelMode`.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "walk" => Some(Self::Walk),
            "chocobo" => Some(Self::Chocobo),
            "blackChocobo" => Some(Self::BlackChocobo),
            "ship" => Some(Self::Ship),
            "drake" => Some(Self::Drake),
            "airship" => Some(Self::Airship),
            "submarine" => Some(Self::Submarine),
            _ => None,
        }
    }

    /// Returns the canonical wire string matching TypeScript `TravelMode`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Walk => "walk",
            Self::Chocobo => "chocobo",
            Self::BlackChocobo => "blackChocobo",
            Self::Ship => "ship",
            Self::Drake => "drake",
            Self::Airship => "airship",
            Self::Submarine => "submarine",
        }
    }

    /// Converts to `ffpr_data`'s [`ffpr_data::WorldMode`].
    pub const fn to_world_mode(self) -> ffpr_data::WorldMode {
        match self {
            Self::Walk => ffpr_data::WorldMode::Walk,
            Self::Chocobo => ffpr_data::WorldMode::Chocobo,
            Self::BlackChocobo => ffpr_data::WorldMode::BlackChocobo,
            Self::Ship => ffpr_data::WorldMode::Ship,
            Self::Drake => ffpr_data::WorldMode::Drake,
            Self::Airship => ffpr_data::WorldMode::Airship,
            Self::Submarine => ffpr_data::WorldMode::Submarine,
        }
    }

    /// Converts from `ffpr_data`'s [`ffpr_data::WorldMode`].
    pub const fn from_world_mode(mode: ffpr_data::WorldMode) -> Self {
        match mode {
            ffpr_data::WorldMode::Walk => Self::Walk,
            ffpr_data::WorldMode::Chocobo => Self::Chocobo,
            ffpr_data::WorldMode::BlackChocobo => Self::BlackChocobo,
            ffpr_data::WorldMode::Ship => Self::Ship,
            ffpr_data::WorldMode::Drake => Self::Drake,
            ffpr_data::WorldMode::Airship => Self::Airship,
            ffpr_data::WorldMode::Submarine => Self::Submarine,
        }
    }
}

impl From<VehicleKind> for TravelMode {
    fn from(kind: VehicleKind) -> Self {
        match kind {
            VehicleKind::Chocobo => Self::Chocobo,
            VehicleKind::BlackChocobo => Self::BlackChocobo,
            VehicleKind::Ship => Self::Ship,
            VehicleKind::Drake => Self::Drake,
            VehicleKind::Airship => Self::Airship,
            VehicleKind::Submarine => Self::Submarine,
        }
    }
}

impl fmt::Display for TravelMode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Party map, grid cell, floor layer, and facing direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PositionState {
    pub map_id: i64,
    pub cell: CellTuple,
    /// 0 bottom, 1 ground, 2 upper; `None` (`null`) when the map has no layers.
    pub layer: Option<i64>,
    pub facing: Facing,
}

/// Active or parked vehicle tracked by the fake game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VehicleState {
    pub kind: VehicleKind,
    /// `-1` while the vehicle is disabled off-map, matching the live bridge.
    pub map_id: i64,
    pub cell: CellTuple,
    /// `true` while the party is riding this vehicle.
    pub riding: bool,
    /// Script-controlled entity availability; absent means the initial enabled state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// `transportation.csv` row id when a script (`SetVehicle`) created it; `Some(None)` (`null`)
    /// when unknown; `None` when absent.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub transportation_id: Option<Option<i64>>,
}

/// A map entity moved or hidden by a puppet program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntityRuntimeState {
    pub map_id: i64,
    pub entity_id: i64,
    pub cell: CellTuple,
    pub active: bool,
}

/// Equipment slot names matching `parts_group.csv` `equip1..equip5` order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EquipmentSlot {
    Weapon,
    Shield,
    Head,
    Body,
    Accessory,
}

/// Ordered list of equipment slots matching `EQUIPMENT_SLOTS` in `src/io/sim/types.ts`.
pub const EQUIPMENT_SLOTS: [EquipmentSlot; 5] = [
    EquipmentSlot::Weapon,
    EquipmentSlot::Shield,
    EquipmentSlot::Head,
    EquipmentSlot::Body,
    EquipmentSlot::Accessory,
];

impl EquipmentSlot {
    /// Parses a canonical wire string matching TypeScript `EquipmentSlot`.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "Weapon" => Some(Self::Weapon),
            "Shield" => Some(Self::Shield),
            "Head" => Some(Self::Head),
            "Body" => Some(Self::Body),
            "Accessory" => Some(Self::Accessory),
            _ => None,
        }
    }

    /// Returns the canonical wire string matching TypeScript `EquipmentSlot`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Weapon => "Weapon",
            Self::Shield => "Shield",
            Self::Head => "Head",
            Self::Body => "Body",
            Self::Accessory => "Accessory",
        }
    }
}

impl fmt::Display for EquipmentSlot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One equipped content id bound to an equipment slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EquippedItem {
    pub slot: EquipmentSlot,
    pub item_id: i64,
}

/// Mutable state of one party member.
///
/// Field order matches `cloneMember` in `src/io/sim/state.ts` so snapshots serialize identically
/// to TypeScript. Inside [`super::GameState`] and [`GameStateSnapshot`], `equipment` is always
/// `Some(...)` (default empty vec) and `experience` is always `Some(...)` (default `0`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartyMemberState {
    /// `character_status.csv` id; script names are resolved to this before party operations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character_id: Option<i64>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<i64>,
    pub job: String,
    pub level: i64,
    pub hp: i64,
    pub max_hp: i64,
    pub mp: i64,
    pub max_mp: i64,
    /// Abnormal status names, e.g. `毒` (poison), `石化` (petrify).
    pub statuses: Vec<String>,
    /// Learned skills/spells that the party can use now.
    pub skills: Vec<String>,
    /// Equipped content ids by equipment slot; absent means every slot is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equipment: Option<Vec<EquippedItem>>,
    /// Experience earned in this fake game. Optional so start files and older fixtures keep
    /// working; state reports `0` when it was never set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experience: Option<i64>,
    /// Natural stats from character/job/growth data, excluding equipment and temporary effects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<CharacterStats>,
}

/// One inventory stack; state keeps counts in a map internally.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemStack {
    pub item_id: i64,
    pub count: i64,
}

/// A chest or hidden-item flag, scoped by map like `data/query`'s chest key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChestFlag {
    pub map_id: i64,
    pub flag_id: i64,
}

/// One story flag bit; `kind` is the game's flag table name, e.g. `ScenarioFlag1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlagEntry {
    pub kind: String,
    pub index: i64,
    pub value: i64,
}

/// One script variable bit; `kind` is the game's variable table name, e.g. `MapLocalVariable`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VariableEntry {
    pub kind: String,
    pub index: i64,
    pub value: i64,
}

/// One running fake-clock timer, keyed by the script the game would run when it expires.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimerEntry {
    pub script: String,
    pub milliseconds: i64,
    pub remaining_ms: i64,
    pub repeating: bool,
}

/// A runtime script change, keyed by the event object whose script it replaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptOverride {
    pub event_id: String,
    pub script: String,
}

/// Initial values passed into [`super::GameState::new`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameStateInit {
    pub position: PositionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene: Option<GameScene>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle: Option<VehicleState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub party: Option<Vec<PartyMemberState>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<ItemStack>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub money: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_chests: Option<Vec<ChestFlag>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bestiary: Option<Vec<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flags: Option<Vec<FlagEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triggered_events: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variables: Option<Vec<VariableEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlocked_jobs: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timers: Option<Vec<TimerEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_overrides: Option<Vec<ScriptOverride>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entities: Option<Vec<EntityRuntimeState>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock_ms: Option<i64>,
}

impl GameStateInit {
    /// Creates an initializer with only `position` set; all optional fields stay `None`.
    pub fn new(position: PositionState) -> Self {
        Self {
            position,
            scene: None,
            vehicle: None,
            party: None,
            items: None,
            money: None,
            opened_chests: None,
            bestiary: None,
            flags: None,
            triggered_events: None,
            variables: None,
            unlocked_jobs: None,
            timers: None,
            script_overrides: None,
            entities: None,
            debug: None,
            clock_ms: None,
        }
    }
}

/// Open script message box state stored inside [`GameStateSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimDialog {
    pub open: bool,
    pub playing: bool,
    pub speaker: Option<String>,
    pub lines: Vec<String>,
}

/// Snapshot payload stored inside [`SavedGame`] (all snapshot fields except `saves`/`savedGame`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedStateSnapshot {
    pub position: PositionState,
    pub scene: GameScene,
    pub dialog: Option<SimDialog>,
    pub vehicle: Option<VehicleState>,
    pub party: Vec<PartyMemberState>,
    pub items: Vec<ItemStack>,
    pub money: i64,
    pub opened_chests: Vec<ChestFlag>,
    pub bestiary: Vec<i64>,
    pub flags: Vec<FlagEntry>,
    pub triggered_events: Vec<String>,
    pub variables: Vec<VariableEntry>,
    pub unlocked_jobs: Vec<String>,
    pub timers: Vec<TimerEntry>,
    pub script_overrides: Vec<ScriptOverride>,
    pub entities: Vec<EntityRuntimeState>,
    /// Default text of the open naming box; `None` (`null`) when no naming box is open.
    pub name_input: Option<String>,
    /// Debug notes, e.g. map objects whose trigger mode is unknown. Sorted and deduplicated.
    pub debug: Vec<String>,
    pub clock_ms: i64,
}

/// The only fake save this project may write, always slot 20.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedGame {
    pub slot: i64,
    pub state: SavedStateSnapshot,
}

/// A deep, immutable copy of [`super::GameState`] for tests and logs.
///
/// Field order matches `GameState.snapshot()` in `src/io/sim/state.ts` so serialized JSON matches
/// TypeScript key-for-key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameStateSnapshot {
    pub position: PositionState,
    pub scene: GameScene,
    pub dialog: Option<SimDialog>,
    pub vehicle: Option<VehicleState>,
    pub party: Vec<PartyMemberState>,
    pub items: Vec<ItemStack>,
    pub money: i64,
    pub opened_chests: Vec<ChestFlag>,
    pub bestiary: Vec<i64>,
    pub flags: Vec<FlagEntry>,
    pub triggered_events: Vec<String>,
    pub variables: Vec<VariableEntry>,
    pub unlocked_jobs: Vec<String>,
    pub timers: Vec<TimerEntry>,
    pub script_overrides: Vec<ScriptOverride>,
    pub entities: Vec<EntityRuntimeState>,
    /// Default text of the open naming box; `None` (`null`) when no naming box is open.
    pub name_input: Option<String>,
    /// Debug notes, e.g. map objects whose trigger mode is unknown. Sorted and deduplicated.
    pub debug: Vec<String>,
    pub clock_ms: i64,
    pub saves: i64,
    /// The only fake save this project may write, always slot 20.
    pub saved_game: Option<SavedGame>,
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{VehicleKind, VehicleState};

    #[test]
    fn vehicle_state_preserves_absent_null_and_present_transportation_id() {
        let absent = VehicleState {
            kind: VehicleKind::Chocobo,
            map_id: 1,
            cell: [2, 2],
            riding: true,
            enabled: None,
            transportation_id: None,
        };
        let encoded_absent = serde_json::to_value(&absent).expect("serialize absent");
        let absent_obj = encoded_absent.as_object().expect("vehicle object");
        assert!(!absent_obj.contains_key("enabled"));
        assert!(!absent_obj.contains_key("transportationId"));
        assert_eq!(
            serde_json::from_value::<VehicleState>(encoded_absent).expect("decode absent"),
            absent
        );

        let explicit_null = VehicleState {
            kind: VehicleKind::Ship,
            map_id: -1,
            cell: [0, 0],
            riding: false,
            enabled: Some(false),
            transportation_id: Some(None),
        };
        let encoded_null = serde_json::to_value(&explicit_null).expect("serialize null");
        assert_eq!(encoded_null["enabled"], json!(false));
        assert_eq!(encoded_null["transportationId"], Value::Null);
        assert_eq!(
            serde_json::from_value::<VehicleState>(encoded_null).expect("decode null"),
            explicit_null
        );

        let present = VehicleState {
            kind: VehicleKind::Airship,
            map_id: 1,
            cell: [4, 5],
            riding: true,
            enabled: Some(true),
            transportation_id: Some(Some(14)),
        };
        let encoded_present = serde_json::to_value(&present).expect("serialize present");
        assert_eq!(encoded_present["transportationId"], json!(14));
        assert_eq!(
            serde_json::from_value::<VehicleState>(encoded_present).expect("decode present"),
            present
        );
    }
}
