/**
 * One chapter's fact sheet, built from game data and only supplemented by the walkthrough.
 * Every row the model may use as a station target carries the exact runner/plan v2 reference
 * object, so the model copies ids instead of writing cells or display names. Corresponds to
 * docs/migration-plan.md §1 root cause 2, §2 principles 2–4, §4 chapter plan, and M7.
 */

import type { PathCondition, TriggerMode } from "../../data/index.ts";
import type {
  BossReference,
  ChestReference,
  EventReference,
  HiddenItemReference,
  MapReference,
  NpcReference,
  RestorePointReference,
  SavePointReference,
  ShopReference,
} from "../../runner/index.ts";

/** One chapter's inclusive, 1-based walkthrough section range, as `planner/chapters.ts` defines it. */
export interface ChapterFactsRange {
  readonly chapter: number;
  readonly from: number;
  readonly to: number;
}

/**
 * The `ScenarioFlag1` window that belongs to a chapter. `start` is the first story flag of the
 * chapter and `endExclusive` is the first story flag of the next chapter; both come from the
 * flag graph with the guide used only to locate the chapter's first and last sections.
 */
export interface ChapterFlagRange {
  readonly start: number;
  readonly endExclusive: number;
}

export interface ChestFact {
  readonly reference: ChestReference;
  readonly contentName: string | null;
  readonly count: number | null;
  /** Caller-supplied treasure flags; null means no progress was passed in. */
  readonly opened: boolean | null;
  /**
   * Whether the chest's area is a one-time place in the title profile. Null means the profile
   * was not read, so the sheet cannot say.
   */
  readonly missable: boolean | null;
}

export interface HiddenItemFact {
  readonly reference: HiddenItemReference;
  readonly contentName: string | null;
  readonly count: number | null;
  /** Caller-supplied treasure flags; an unflagged hidden item is always null (unknown). */
  readonly opened: boolean | null;
  readonly script: string | null;
}

export interface ShopProductFact {
  readonly itemId: number | null;
  readonly name: string;
  readonly price: number | null;
}

export interface ShopClerkFact {
  readonly mapId: number;
  readonly cell: readonly [number, number];
  readonly name: string;
  /** Exact NPC reference to write as `prep.buy[i].clerk`; null when the export has no entity id. */
  readonly reference: NpcReference | null;
}

export interface ShopFact {
  readonly reference: ShopReference;
  /** The map file's own sign ("旅店", "防具店"); falls back to the export's shop kind. */
  readonly kind: string;
  readonly inn: boolean;
  readonly clerks: readonly ShopClerkFact[];
  readonly products: readonly ShopProductFact[];
}

export interface SavePointFact {
  readonly reference: SavePointReference;
  readonly name: string;
}

export interface RestorePointFact {
  readonly reference: RestorePointReference;
  readonly name: string;
}

/** An NPC script that opens a dynamic door collision, derived from `data/script/npc-doors.ts`. */
export interface DoorNpcOpenerFact {
  readonly npc: NpcReference;
  readonly npcName: string;
  readonly npcCell: readonly [number, number];
  readonly scriptName: string;
  /** Zero-based `MessageSelection` index that opens the door; null means talking alone opens it. */
  readonly choiceIndex: number | null;
  readonly choiceCount: number | null;
  /** Localized option text from the message table when known; null otherwise. */
  readonly choiceText: string | null;
}

/** A scripted door collision and the one switch event or NPC the data proves opens it. */
export interface DoorSwitchFact {
  readonly door: {
    readonly entityId: number | null;
    readonly cell: readonly [number, number];
    readonly name: string;
  };
  /** Null when the export names no unique switch or NPC opener; callers must not guess. */
  readonly switch: EventReference | NpcReference | null;
  readonly switchName: string | null;
  readonly switchCell: readonly [number, number] | null;
  /** Scripts that hide this door collision. */
  readonly scripts: readonly string[];
  /** True when the door's own script hides it (the door is examined directly). */
  readonly self: boolean;
  /** Present when the door is opened by a unique same-map NPC script (task 107/108). */
  readonly npcOpener?: DoorNpcOpenerFact;
}

export interface ChapterMapFacts {
  readonly reference: MapReference;
  /** Chinese display name: area name plus the room title when the game gives one. */
  readonly name: string;
  readonly areaName: string | null;
  readonly roomTitle: string | null;
  readonly chests: readonly ChestFact[];
  readonly hiddenItems: readonly HiddenItemFact[];
  readonly shops: readonly ShopFact[];
  readonly savePoints: readonly SavePointFact[];
  readonly restorePoints: readonly RestorePointFact[];
  readonly doors: readonly DoorSwitchFact[];
}

/** One world-map area where a chapter monster can also be met, with a cell to walk to. */
export interface WorldEncounterSiteFact {
  readonly mapId: number;
  readonly areaId: number;
  readonly gridNumber: number;
  readonly foot: number;
  readonly cell: readonly [number, number];
}

/** One monster seen in the chapter's maps, with the data that is actually present. */
export interface MonsterFact {
  readonly monsterId: number;
  /** Bestiary number; null when the export has none. */
  readonly bookId: number | null;
  readonly name: string;
  readonly maps: readonly number[];
  readonly groupIds: readonly number[];
  /** Data move rows are often absent; a guide "BM:" line is the only supplement and is marked. */
  readonly blueMagic: {
    readonly names: readonly string[];
    readonly source: "data" | "guide";
  } | null;
  /**
   * Read from the title profile's `bestiaryMissables` rules (book number plus area). Null means
   * no profile was read, so the sheet does not invent an answer.
   */
  readonly missable: boolean | null;
  readonly boss: boolean | null;
  /** World-map areas that can roll this monster; empty when it is not on the world map. */
  readonly worldEncounters: readonly WorldEncounterSiteFact[];
}

export interface BossFact {
  readonly reference: BossReference;
  readonly mapId: number;
  readonly event: EventReference | NpcReference | null;
  readonly eventName: string;
  readonly monsterIds: readonly number[];
  readonly monsterNames: readonly string[];
  readonly availability: PathCondition;
  readonly trigger: PathCondition;
  /**
   * Save points the plan may put in `bosses[i].saveFirst`: the boss map's own points, or the
   * nearest earlier chapter map's points when the boss map has none.
   */
  readonly nearbySavePoints: readonly SavePointFact[];
  readonly guideNote: string | null;
  readonly guideSource: string | null;
}

export interface StoryFlagWriteFact {
  readonly flag: string;
  readonly index: number;
  readonly value: boolean;
}

export interface ChoiceQuestionFact {
  /** Zero-based question round: max referenced `MessageSelection` index + 1, or 0 if none. */
  readonly round: number;
  readonly questionKey: string | null;
  readonly question: string | null;
  /** Expected number of options from `Select` (mode 0/omitted is the 2-option yes/no prompt). */
  readonly optionCount: number;
  /** Localized option texts from the message table (same lookup as task 108); empty when unknown. */
  readonly options: readonly string[];
}

export interface ChoiceEventFact {
  readonly reference: EventReference | NpcReference | null;
  readonly mapId: number;
  readonly scriptName: string;
  readonly eventName: string;
  readonly trigger: "step" | "confirm";
  readonly questions: readonly ChoiceQuestionFact[];
}

export interface StoryEventFact {
  readonly reference: EventReference | NpcReference | null;
  readonly mapId: number;
  readonly eventName: string;
  readonly objectKind: "event" | "npc" | "exit";
  readonly trigger: TriggerMode;
  /** Story writes (ScenarioFlag1) that fall inside the chapter's flag window. */
  readonly flags: readonly StoryFlagWriteFact[];
  readonly allWrites: readonly StoryFlagWriteFact[];
  readonly prerequisites: readonly PathCondition[];
  readonly effects: readonly string[];
}

export interface ChapterFacts {
  readonly game: string;
  readonly chapter: number;
  readonly from: number;
  readonly to: number;
  readonly title: string;
  /** False when no cached walkthrough was available; the sheet still renders. */
  readonly guideAvailable: boolean;
  /**
   * Null when the guide could not locate the chapter's sections, so the story window is unknown.
   * Maps from the flag graph are then omitted rather than guessed.
   */
  readonly flagRange: ChapterFlagRange | null;
  readonly maps: readonly ChapterMapFacts[];
  readonly story: readonly StoryEventFact[];
  /** Step/confirm events with a Select, including events that write no main-story flag. */
  readonly choices: readonly ChoiceEventFact[];
  /** Main-story event references from which the plan's `endEvent` must be selected. */
  readonly completionCandidates: readonly StoryEventFact[];
  readonly bosses: readonly BossFact[];
  readonly monsters: readonly MonsterFact[];
  readonly notes: readonly string[];
}
