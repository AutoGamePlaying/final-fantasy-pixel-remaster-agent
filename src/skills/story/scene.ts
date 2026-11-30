/**
 * A typed reading of the current story scene. Map 0 and title/loading states are never exposed
 * as a playable map. Choices carry the visible question, but this module never selects an answer.
 * Corresponds to docs/game-split.md §1, §2.2 `storyScreen`/`planScene`, and §4.
 */

import {
  createGameClient,
  type BattleUnit,
  type Cell,
  type ChoiceWindow,
  type GameIO,
  type Sample,
  type SampleDialog,
} from "../../io/index.ts";
import { readOptionalTextInput } from "./screens.ts";

export interface DialogContent {
  readonly speaker: string | null;
  readonly lines: string[];
  readonly playing: boolean;
}

export interface StoryChoice {
  readonly kind: "select" | "multiple";
  readonly options: string[];
  /** Zero-based highlighted/default option; null when the bridge cannot read it. */
  readonly defaultIndex: number | null;
  /** The dialog still visible above the choice, including its actual question. */
  readonly question: DialogContent | null;
}

interface SceneBase {
  readonly state: string | null;
  /** A positive map id; title, loading and map 0 are null. */
  readonly map: number | null;
}

export interface FreeScene extends SceneBase {
  readonly kind: "free";
  readonly map: number;
  readonly cell: Cell | null;
}

export interface DialogScene extends SceneBase {
  readonly kind: "dialog";
  readonly dialog: DialogContent;
}

export interface ChoiceScene extends SceneBase {
  readonly kind: "choice";
  readonly choice: StoryChoice;
}

export interface BattleScene extends SceneBase {
  readonly kind: "battle";
  readonly boss: boolean;
  readonly notEscape: boolean;
  readonly enemies: BattleUnit[];
}

export interface MenuScene extends SceneBase {
  readonly kind: "menu";
}

export interface ShopScene extends SceneBase {
  readonly kind: "shop";
}

export interface NamingScene extends SceneBase {
  readonly kind: "naming";
  /** Existing default text; null when state is ChangeName but no focused field is readable. */
  readonly name: string | null;
}

export interface GameoverScene extends SceneBase {
  readonly kind: "gameover";
}

export interface TitleScene extends SceneBase {
  readonly kind: "title";
}

export interface LoadingScene extends SceneBase {
  readonly kind: "loading";
  readonly sceneName: string | null;
}

export type StoryScene =
  | FreeScene
  | DialogScene
  | ChoiceScene
  | BattleScene
  | MenuScene
  | ShopScene
  | NamingScene
  | GameoverScene
  | TitleScene
  | LoadingScene;

export function dialogContent(dialog: SampleDialog | null): DialogContent | null {
  if (dialog === null || (!dialog.open && !dialog.playing)) return null;
  return {
    speaker: dialog.speaker,
    lines: dialog.lines.filter((line) => line.trim() !== ""),
    playing: dialog.playing,
  };
}

export function choiceFromSample(sample: Sample): StoryChoice | null {
  const windows: readonly (readonly ["select" | "multiple", ChoiceWindow | null])[] = [
    ["select", sample.choice?.select ?? null],
    ["multiple", sample.choice?.multiple ?? null],
  ];
  for (const [kind, window] of windows) {
    if (window?.open !== true) continue;
    return {
      kind,
      options: window.options.length > 0 ? [...window.options] : [...window.labels],
      defaultIndex: window.cursor,
      question: dialogContent(sample.dialog),
    };
  }
  return null;
}

/** Read position, snapshot and naming focus without retaining any scene state between calls. */
export async function readScene(io: GameIO): Promise<StoryScene> {
  const client = createGameClient(io);
  const [pos, sample, input] = await Promise.all([
    client.pos(),
    client.sample(),
    readOptionalTextInput(client),
  ]);
  const state = pos.state ?? sample.scene?.state ?? null;
  // 11-09 (task 78): Title has map 0 and no playable scene; never report it as a field map.
  const map = pos.map !== null && pos.map > 0 ? pos.map : null;
  const base = { state, map };
  if (sample.gameover?.open === true) return { ...base, kind: "gameover" };
  if (sample.scene?.name === "Title" || state === "Title" || state === "GotoTitle") {
    return { ...base, kind: "title" };
  }
  const focused = input?.open === true ? input.fields.find((field) => field.focused) : undefined;
  if (focused !== undefined || state === "ChangeName") {
    const name = focused
      ? (focused.text ?? "").trim() || (focused.name ?? "").trim() || "角色"
      : null;
    return { ...base, kind: "naming", name };
  }
  const choice = choiceFromSample(sample);
  if (choice !== null) return { ...base, kind: "choice", choice };
  const battle = sample.battle;
  if (
    pos.battle ||
    state === "Battle" ||
    battle?.active === true ||
    battle?.boss === true ||
    (battle?.enemies?.length ?? 0) > 0
  ) {
    return {
      ...base,
      kind: "battle",
      boss: battle?.boss === true,
      notEscape: battle?.notEscape !== false,
      enemies: battle?.enemies ?? [],
    };
  }
  if (state === "Shop") return { ...base, kind: "shop" };
  if (state === "Menu") return { ...base, kind: "menu" };
  const dialog = dialogContent(sample.dialog);
  if (dialog !== null || state === "Message" || state === "FieldHelp") {
    return {
      ...base,
      kind: "dialog",
      dialog: dialog ?? { speaker: null, lines: [], playing: false },
    };
  }
  if (state === "Player" && map !== null) {
    return { ...base, kind: "free", map, cell: pos.cell ?? sample.field?.cell ?? null };
  }
  return { ...base, kind: "loading", sceneName: sample.scene?.name ?? null };
}
