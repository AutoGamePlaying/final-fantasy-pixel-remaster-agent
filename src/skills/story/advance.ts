/**
 * Page story through the io `story` composite in short slices. FieldHelp and default naming are
 * handled between slices; choices, shops and battles are returned for runner to handle. No answer
 * is inferred from dialog text. Corresponds to docs/game-split.md §2.2 and §4 (`skills/story`).
 */

import { createGameClient, type GameIO } from "../../io/index.ts";
import {
  readScene,
  type BattleScene,
  type ChoiceScene,
  type FreeScene,
  type GameoverScene,
  type MenuScene,
  type NamingScene,
  type ShopScene,
  type StoryChoice,
  type StoryScene,
  type TitleScene,
} from "./scene.ts";
import { confirmDefaultName, dismissFieldHelp, FIELD_HELP_STUCK } from "./screens.ts";

const DEFAULT_PAGE_MS = 3_000;
const DEFAULT_TIMEOUT_MS = 600_000;
/** The user's default; a wait must not sit on a frozen screen for ten minutes. */
const DEFAULT_STUCK_MS = 60_000;
/** 11-02: short slices expose naming, game over and frozen Event screens within a few seconds. */
const STORY_SLICE_MS = 5_000;

export interface AdvanceStoryOptions {
  readonly pageMs?: number;
  readonly timeoutMs?: number;
  /** Stop after this long with no change of scene, map, dialog or options. */
  readonly stuckMs?: number;
}

interface StoryProgress {
  readonly pages: number;
  readonly notes: string[];
  readonly scene: StoryScene;
}

export type StoryOutcome =
  | (StoryProgress & { readonly stop: "free"; readonly scene: FreeScene })
  | (StoryProgress & {
      readonly stop: "choice";
      readonly scene: ChoiceScene;
      readonly choice: StoryChoice;
    })
  | (StoryProgress & { readonly stop: "battle"; readonly scene: BattleScene })
  | (StoryProgress & { readonly stop: "shop"; readonly scene: ShopScene })
  | (StoryProgress & { readonly stop: "menu"; readonly scene: MenuScene })
  | (StoryProgress & { readonly stop: "naming"; readonly scene: NamingScene })
  | (StoryProgress & { readonly stop: "gameover"; readonly scene: GameoverScene })
  | (StoryProgress & { readonly stop: "title"; readonly scene: TitleScene })
  | (StoryProgress & { readonly stop: "stuck" | "timeout"; readonly detail: string })
  | (StoryProgress & { readonly stop: "fieldHelp"; readonly detail: string });

function sceneDetail(scene: StoryScene): string {
  const parts = [`状态 ${scene.state ?? "None"}`, `地图 ${scene.map ?? "None"}`];
  if (scene.kind === "dialog") parts.push(`对话「${scene.dialog.lines.join(" / ")}」`);
  if (scene.kind === "choice") parts.push(`选项:${scene.choice.options.join(" / ")}`);
  return parts.join(" · ");
}

/**
 * Keep paging until the player is free or a structured decision point appears. A cutscene with
 * no dialog is allowed to advance itself; a frozen one returns `stuck` instead of blind Enter.
 */
export async function advanceStory(
  io: GameIO,
  options: AdvanceStoryOptions = {},
): Promise<StoryOutcome> {
  const client = createGameClient(io);
  const pageMs = options.pageMs ?? DEFAULT_PAGE_MS;
  const stuckMs = options.stuckMs ?? DEFAULT_STUCK_MS;
  const deadline = io.now() + (options.timeoutMs ?? DEFAULT_TIMEOUT_MS);
  const notes: string[] = [];
  let pages = 0;
  let previousKey: string | null = null;
  let previousAt = io.now();
  for (;;) {
    const scene = await readScene(io);
    const progress = { pages, notes, scene };
    if (io.now() >= deadline) {
      return { ...progress, stop: "timeout", detail: `等待剧情结束超时;${sceneDetail(scene)}` };
    }
    if (scene.kind === "naming" && scene.name !== null) {
      // 10-29 and 11-02: naming interrupts story op, including while the main state is Event.
      notes.push(await confirmDefaultName(io, scene.name));
      await io.sleep(400);
      continue;
    }
    if (scene.state === "FieldHelp") {
      // 10-29: the first-visit controls overlay ignores Enter and must be closed before paging.
      const help = await dismissFieldHelp(io);
      if (help === "stuck") {
        return { ...progress, stop: "fieldHelp", detail: FIELD_HELP_STUCK };
      }
      if (help === "closed") notes.push("关掉了操作提示");
      continue;
    }
    if (scene.kind === "gameover") {
      // 11-10: stop even in Event; game-over recovery follows `否` → `是` → Title → slot 20.
      return { ...progress, stop: "gameover", scene };
    }
    switch (scene.kind) {
      case "free":
        return { ...progress, stop: "free", scene };
      case "battle":
        return { ...progress, stop: "battle", scene };
      case "shop":
        return { ...progress, stop: "shop", scene };
      case "menu":
        return { ...progress, stop: "menu", scene };
      case "naming":
        return { ...progress, stop: "naming", scene };
      case "title":
        return { ...progress, stop: "title", scene };
      case "choice":
        return { ...progress, stop: "choice", scene, choice: scene.choice };
      default:
        break;
    }
    const key = JSON.stringify(scene);
    if (key !== previousKey) {
      previousKey = key;
      previousAt = io.now();
    } else if (io.now() - previousAt >= stuckMs) {
      return {
        ...progress,
        stop: "stuck",
        detail: `画面 ${Math.round(stuckMs / 1000)} 秒没有变化;${sceneDetail(scene)}`,
      };
    }
    const remaining = Math.max(1, deadline - io.now());
    const result = await client.story({
      pageMs,
      timeout: Math.min(STORY_SLICE_MS, remaining),
    });
    pages += result.pages;
    if (!result.ok && result.error !== "timeout") {
      throw new Error(`翻剧情失败:${result.error ?? "桥插件没有说明原因"};${sceneDetail(scene)}`);
    }
  }
}
