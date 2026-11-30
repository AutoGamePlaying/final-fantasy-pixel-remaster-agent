/**
 * FF5's game-over prompts, shared by `sample.gameover` and the `gameover` query (bridge
 * 0.14.3/0.14.4). `pos.state` stays `Event` while one is open, so callers must read this
 * object instead of dialog/title/saveui (bridge/README.md `倒计时和游戏结束`).
 */

import {
  booleanOrFalse,
  nameOrNull,
  numberOrNull,
  recordOrNull,
  replyMember,
  stringOrNull,
} from "./common.ts";

export interface GameoverAutosave {
  /** The autosave row's map text as shown, floor included (e.g. "卡纳克城 1 层"). */
  readonly map: string | null;
  /** The slot label as shown ("自动保存"). */
  readonly label: string | null;
  /** The save timestamp as shown; this is the save's time, not the play time. */
  readonly time: string | null;
}

export interface Gameover {
  /** True while either prompt is open. */
  readonly open: boolean;
  /** `continue` is the "load the latest save?" box; `to-title` asks to return to the title. */
  readonly prompt: "continue" | "to-title" | null;
  /** The game's popup state name (`SaveLoadPopup`, `BackTitlePopup`, `CommandSelect` ...). */
  readonly state: string | null;
  /** 0 is `是` (Yes) and 1 is `否` (No); null when the cursor cannot be read. */
  readonly cursor: number | null;
  /** The autosave row in the continue box; null in the title box or when not drawn. */
  readonly autosave: GameoverAutosave | null;
}

export function parseGameoverValue(value: unknown, path: string, action: string): Gameover | null {
  const body = recordOrNull(value, path, action);
  if (body === null) return null;
  const prompt = stringOrNull(body.prompt, `${path}.prompt`, action);
  return {
    open: booleanOrFalse(body.open, `${path}.open`, action),
    prompt: prompt === "continue" || prompt === "to-title" ? prompt : null,
    state: stringOrNull(body.state, `${path}.state`, action),
    cursor: numberOrNull(body.cursor, `${path}.cursor`, action),
    autosave: parseAutosave(body.autosave, `${path}.autosave`, action),
  };
}

export function parseGameover(reply: unknown): Gameover {
  return (
    parseGameoverValue(replyMember(reply, "gameover", "查游戏结束"), "gameover", "查游戏结束") ?? {
      open: false,
      prompt: null,
      state: null,
      cursor: null,
      autosave: null,
    }
  );
}

function parseAutosave(value: unknown, path: string, action: string): GameoverAutosave | null {
  const body = recordOrNull(value, path, action);
  if (body === null) return null;
  return {
    map: nameOrNull(body.map, `${path}.map`, action),
    label: nameOrNull(body.label, `${path}.label`, action),
    time: stringOrNull(body.time, `${path}.time`, action),
  };
}
