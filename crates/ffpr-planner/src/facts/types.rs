//! One chapter's fact sheet, built from game data and only supplemented by the walkthrough.
//!
//! Corresponds to `src/planner/facts/types.ts` (`docs/migration-plan.md` §1 root cause 2, §2
//! principles 2-4, §4 chapter plan, and M7; `docs/rust-plan.md` §2). Every row the model may use
//! as a station target carries the exact `runner::plan` v2 reference object, so the model copies
//! ids instead of writing cells or display names.

use ffpr_data::{BoundObjectKind, CellTuple, PathCondition, TriggerMode};
use ffpr_runner::plan::{
    BossReference, ChestReference, EventReference, HiddenItemReference, MapReference, NpcReference,
    RestorePointReference, SavePointReference, ShopReference, StationTarget,
};
use serde::{Deserialize, Serialize};

use crate::chapters::ChapterRange;

/// One chapter's inclusive, 1-based walkthrough section range, as `planner::chapters` defines it.
pub type ChapterFactsRange = ChapterRange;

/// Either an event or an NPC reference (`EventReference | NpcReference` in TypeScript).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EventOrNpcReference {
    Event(EventReference),
    Npc(NpcReference),
}

impl EventOrNpcReference {
    /// Returns `true` when this reference is an [`EventReference`].
    pub const fn is_event(&self) -> bool {
        matches!(self, Self::Event(_))
    }

    /// Converts this reference into a [`StationTarget`].
    pub fn into_station_target(self) -> StationTarget {
        match self {
            Self::Event(reference) => StationTarget::Event(reference),
            Self::Npc(reference) => StationTarget::Npc(reference),
        }
    }
}

impl From<EventReference> for EventOrNpcReference {
    fn from(reference: EventReference) -> Self {
        Self::Event(reference)
    }
}

impl From<NpcReference> for EventOrNpcReference {
    fn from(reference: NpcReference) -> Self {
        Self::Npc(reference)
    }
}

/// The `ScenarioFlag1` window that belongs to a chapter. `start` is the first story flag of the
/// chapter and `end_exclusive` is the first story flag of the next chapter; both come from the
/// flag graph with the guide used only to locate the chapter's first and last sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterFlagRange {
    pub start: i64,
    pub end_exclusive: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChestFact {
    pub reference: ChestReference,
    pub content_name: Option<String>,
    pub count: Option<i64>,
    /// Caller-supplied treasure flags; `None` (`null`) means no progress was passed in.
    pub opened: Option<bool>,
    /// Whether the chest's area is a one-time place in the title profile. `None` (`null`) means
    /// the profile was not read, so the sheet cannot say.
    pub missable: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HiddenItemFact {
    pub reference: HiddenItemReference,
    pub content_name: Option<String>,
    pub count: Option<i64>,
    /// Caller-supplied treasure flags; an unflagged hidden item is always `None` (unknown).
    pub opened: Option<bool>,
    pub script: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShopProductFact {
    pub item_id: Option<i64>,
    pub name: String,
    pub price: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShopClerkFact {
    pub map_id: i64,
    pub cell: CellTuple,
    pub name: String,
    /// Exact NPC reference to write as `prep.buy[i].clerk`; `None` when the export has no entity id.
    pub reference: Option<NpcReference>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShopFact {
    pub reference: ShopReference,
    /// The map file's own sign ("旅店", "防具店"); falls back to the export's shop kind.
    pub kind: String,
    pub inn: bool,
    pub clerks: Vec<ShopClerkFact>,
    pub products: Vec<ShopProductFact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavePointFact {
    pub reference: SavePointReference,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestorePointFact {
    pub reference: RestorePointReference,
    pub name: String,
}

/// An NPC script that opens a dynamic door collision, derived from `data::script::npc_doors`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoorNpcOpenerFact {
    pub npc: NpcReference,
    pub npc_name: String,
    pub npc_cell: CellTuple,
    pub script_name: String,
    /// Zero-based `MessageSelection` index that opens the door; `None` means talking alone opens it.
    pub choice_index: Option<i64>,
    pub choice_count: Option<i64>,
    /// Localized option text from the message table when known; `None` otherwise.
    pub choice_text: Option<String>,
}

/// Target door metadata inside [`DoorSwitchFact`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoorTargetFact {
    pub entity_id: Option<i64>,
    pub cell: CellTuple,
    pub name: String,
}

/// A scripted door collision and the one switch event or NPC the data proves opens it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoorSwitchFact {
    pub door: DoorTargetFact,
    /// `None` (`null`) when the export names no unique switch or NPC opener; callers must not guess.
    pub switch: Option<EventOrNpcReference>,
    pub switch_name: Option<String>,
    pub switch_cell: Option<CellTuple>,
    /// Scripts that hide this door collision.
    pub scripts: Vec<String>,
    /// True when the door's own script hides it (the door is examined directly).
    #[serde(rename = "self")]
    pub is_self: bool,
    /// Present when the door is opened by a unique same-map NPC script (task 107/108).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub npc_opener: Option<DoorNpcOpenerFact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterMapFacts {
    pub reference: MapReference,
    /// Chinese display name: area name plus the room title when the game gives one.
    pub name: String,
    pub area_name: Option<String>,
    pub room_title: Option<String>,
    pub chests: Vec<ChestFact>,
    pub hidden_items: Vec<HiddenItemFact>,
    pub shops: Vec<ShopFact>,
    pub save_points: Vec<SavePointFact>,
    pub restore_points: Vec<RestorePointFact>,
    pub doors: Vec<DoorSwitchFact>,
}

/// One world-map area where a chapter monster can also be met, with a cell to walk to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldEncounterSiteFact {
    pub map_id: i64,
    pub area_id: i64,
    pub grid_number: i64,
    pub foot: i64,
    pub cell: CellTuple,
}

/// Source of a monster's blue-magic list (`"data"` or `"guide"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BlueMagicSource {
    Data,
    Guide,
}

/// Data move rows are often absent; a guide `"BM:"` line is the only supplement and is marked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonsterBlueMagicFact {
    pub names: Vec<String>,
    pub source: BlueMagicSource,
}

/// One monster seen in the chapter's maps, with the data that is actually present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonsterFact {
    pub monster_id: i64,
    /// Bestiary number; `None` (`null`) when the export has none.
    pub book_id: Option<i64>,
    pub name: String,
    pub maps: Vec<i64>,
    pub group_ids: Vec<i64>,
    pub blue_magic: Option<MonsterBlueMagicFact>,
    /// Read from the title profile's `bestiaryMissables` rules (book number plus area). `None`
    /// means no profile was read, so the sheet does not invent an answer.
    pub missable: Option<bool>,
    pub boss: Option<bool>,
    /// World-map areas that can roll this monster; empty when it is not on the world map.
    pub world_encounters: Vec<WorldEncounterSiteFact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BossFact {
    pub reference: BossReference,
    pub map_id: i64,
    pub event: Option<EventOrNpcReference>,
    pub event_name: String,
    pub monster_ids: Vec<i64>,
    pub monster_names: Vec<String>,
    pub availability: PathCondition,
    pub trigger: PathCondition,
    /// Save points the plan may put in `bosses[i].saveFirst`: the boss map's own points, or the
    /// nearest earlier chapter map's points when the boss map has none.
    pub nearby_save_points: Vec<SavePointFact>,
    pub guide_note: Option<String>,
    pub guide_source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryFlagWriteFact {
    pub flag: String,
    pub index: i64,
    pub value: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChoiceQuestionFact {
    /// Zero-based question round: max referenced `MessageSelection` index + 1, or 0 if none.
    pub round: i64,
    pub question_key: Option<String>,
    pub question: Option<String>,
    /// Expected number of options from `Select` (mode 0/omitted is the 2-option yes/no prompt).
    pub option_count: i64,
    /// Localized option texts from the message table (same lookup as task 108); empty when unknown.
    pub options: Vec<String>,
}

/// Trigger mode of a [`ChoiceEventFact`] (`"step"` or `"confirm"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChoiceTrigger {
    Step,
    Confirm,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChoiceEventFact {
    pub reference: Option<EventOrNpcReference>,
    pub map_id: i64,
    pub script_name: String,
    pub event_name: String,
    pub trigger: ChoiceTrigger,
    pub questions: Vec<ChoiceQuestionFact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryEventFact {
    pub reference: Option<EventOrNpcReference>,
    pub map_id: i64,
    pub event_name: String,
    pub object_kind: BoundObjectKind,
    pub trigger: TriggerMode,
    /// Story writes (`ScenarioFlag1`) that fall inside the chapter's flag window.
    pub flags: Vec<StoryFlagWriteFact>,
    pub all_writes: Vec<StoryFlagWriteFact>,
    pub prerequisites: Vec<PathCondition>,
    pub effects: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterFacts {
    pub game: String,
    pub chapter: i64,
    pub from: i64,
    pub to: i64,
    pub title: String,
    /// False when no cached walkthrough was available; the sheet still renders.
    pub guide_available: bool,
    /// `None` (`null`) when the guide could not locate the chapter's sections, so the story window
    /// is unknown. Maps from the flag graph are then omitted rather than guessed.
    pub flag_range: Option<ChapterFlagRange>,
    pub maps: Vec<ChapterMapFacts>,
    pub story: Vec<StoryEventFact>,
    /// Step/confirm events with a `Select`, including events that write no main-story flag.
    pub choices: Vec<ChoiceEventFact>,
    /// Main-story event references from which the plan's `endEvent` must be selected.
    pub completion_candidates: Vec<StoryEventFact>,
    pub bosses: Vec<BossFact>,
    pub monsters: Vec<MonsterFact>,
    pub notes: Vec<String>,
}
