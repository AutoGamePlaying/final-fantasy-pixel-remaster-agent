/**
 * `query("title")`: the title-screen menu (bridge/README.md `查询通道` title,
 * bridge/src/GameState.Menus.cs `Title`). Commands are the menu entries as drawn; `defaultColor`
 * false is how the game greys a command out (10-28: the other five games had no other way to
 * tell, minimized, whether Continue was there to pick). The game-over recovery uses this to
 * move onto LoadGame instead of pressing blindly.
 */

import {
  booleanOrFalse,
  booleanOrNull,
  listOrEmpty,
  nameOrNull,
  numberOrNull,
  recordOrNull,
  replyMember,
  stringOrNull,
} from "./common.ts";

export interface TitleCommand {
  /** Command id as text (`NewGame`, `Continue`, `LoadGame`, ...). */
  readonly id: string | null;
  readonly name: string | null;
  /** False when the game draws the command greyed out. */
  readonly defaultColor: boolean | null;
}

export interface Title {
  readonly open: boolean;
  readonly commands: TitleCommand[];
  readonly cursor: number | null;
}

const ACTION = "查标题";

export function parseTitle(reply: unknown): Title {
  const body = recordOrNull(replyMember(reply, "title", ACTION), "title", ACTION);
  if (body === null) return { open: false, commands: [], cursor: null };
  return {
    open: booleanOrFalse(body.open, "title.open", ACTION),
    commands: listOrEmpty(body.commands, "title.commands", ACTION).map((item, index) => {
      const row = recordOrNull(item, `title.commands[${index}]`, ACTION);
      if (row === null) throw new Error(`${ACTION}失败:title.commands[${index}] 不是对象`);
      return {
        id: stringOrNull(row.id, `title.commands[${index}].id`, ACTION),
        name: nameOrNull(row.name, `title.commands[${index}].name`, ACTION),
        defaultColor: booleanOrNull(
          row.defaultColor,
          `title.commands[${index}].defaultColor`,
          ACTION,
        ),
      };
    }),
    cursor: numberOrNull(body.cursor, "title.cursor", ACTION),
  };
}
