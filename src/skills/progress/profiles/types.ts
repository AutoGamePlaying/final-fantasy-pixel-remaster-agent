/**
 * The shape of one title's profile: the Steam achievement list, the one-time chest places, the
 * bestiary entries that can be missed, the area goals (FF5: the sealed weapons) and the element
 * names the game's weak-row sentences leave out. The data itself lives in
 * <deps>/profiles/<ffN>.json and is never committed; see docs/migration-plan.md §2 principle 6
 * and §6 M5.
 */

export interface AchievementInfo {
  readonly api: string;
  readonly name: string;
  readonly description: string;
  readonly hidden: boolean;
}

export interface OneTimePlace {
  readonly area: number;
  /** Until when its boxes can still be taken, for the warning. */
  readonly until: string;
  /** The first story achievement certainly after the deadline; without one the row only warns. */
  readonly past?: string;
}

export interface MissableRule {
  readonly numbers: readonly number[];
  readonly areas: readonly number[];
  readonly until: string;
  /** The first story achievement certainly after the deadline, when one is known. */
  readonly past?: string;
}

/** All-in-one-place goal: e.g. FF5's sealed weapons are the 12 hidden items of `封印之间` (Sealed Castle Kuza). */
export interface AreaGoal {
  readonly api: string;
  readonly area: number;
  readonly kind: "chest" | "hidden";
}

export interface GameProfile {
  /** "ff6" */
  readonly key: string;
  /**
   * API of the achievement that counts every hidden item, when the title has one. The progress
   * view shows the hidden-item column only for a profile that names it; never guess from an API
   * name, because "hidden" also appears in unrelated achievements (FF5's hidden job, FF4's
   * hidden summons).
   */
  readonly hiddenItemAchievement?: string;
  /** API of the 100%-chest achievement, used to name the missed-chest warning. */
  readonly chestCompletionAchievement?: string;
  /** The Steam achievement list, in the public page's order. */
  readonly achievements: readonly AchievementInfo[];
  /** Chests lost for good after a story point, by area. */
  readonly oneTimePlaces: readonly OneTimePlace[];
  /** Bestiary numbers lost for good after a story point. */
  readonly bestiaryMissables: readonly MissableRule[];
  /** Achievements counted over one place's treasure of one kind. */
  readonly areaGoals: readonly AreaGoal[];
  /**
   * Element names for ids the game's weak-row sentences leave out. The ids differ by game
   * (10-28 dumps: FF3's 5 is wind, FF4's 6 is thrown weapons), so FF5's table is FF5's only.
   */
  readonly elements: Readonly<Record<number, string>>;
}
