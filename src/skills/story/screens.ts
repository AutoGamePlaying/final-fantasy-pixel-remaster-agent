/**
 * Screens that interrupt story paging: the first-visit FieldHelp overlay and the naming box.
 * They are handled here, once, rather than by menu code or by the io story composite.
 * Corresponds to docs/game-split.md §2.2 and §4 (`skills/story`).
 */

import { createGameClient, type GameClient, type GameIO, type TextInput } from "../../io/index.ts";

export const FIELD_HELP_STUCK = "关不掉操作提示:按了 3 次 PadStart 还在 FieldHelp,先手动关掉再试";

export type FieldHelpResult = "absent" | "closed" | "stuck";

async function press(client: GameClient, keys: readonly string[]): Promise<void> {
  const result = await client.keys(keys, { gap: 250, via: "game" });
  if (!result.ok) throw new Error(`剧情按键失败:${result.error ?? "桥插件没有说明原因"}`);
}

/**
 * Close the first-visit operation hints with PadStart. Confirm and cancel do not close it
 * (10-28, FF3); three presses that leave `state` at FieldHelp mean it is not that overlay, so
 * the caller stops rather than pressing on.
 */
export async function dismissFieldHelp(io: GameIO): Promise<FieldHelpResult> {
  const client = createGameClient(io);
  let pressed = 0;
  for (;;) {
    const state = (await client.pos()).state ?? "";
    if (state !== "FieldHelp") return pressed === 0 ? "absent" : "closed";
    if (pressed >= 3) return "stuck";
    await press(client, ["PadStart"]);
    pressed += 1;
    await io.sleep(400);
  }
}

/**
 * An older bridge answers unknown_op for textinput. That means "no readable focused field",
 * not that every read error can be ignored.
 */
export async function readOptionalTextInput(client: GameClient): Promise<TextInput | null> {
  try {
    return await client.textinput();
  } catch (error) {
    if (error instanceof Error && /unknown_op|未知|不认识|不支持/u.test(error.message)) {
      return null;
    }
    throw error;
  }
}

/** Keep the focused field's existing text, then accept the confirmation whose default is yes. */
export async function confirmDefaultName(io: GameIO, defaultName: string): Promise<string> {
  const client = createGameClient(io);
  const name = defaultName.trim() || "角色";
  await press(client, ["TextEnter"]);
  await io.sleep(300);
  await press(client, ["Enter"]);
  return `给 ${name} 起名(默认名)`;
}

/** Confirm a focused naming box, or return null when no editable field has focus. */
export async function nameFocusedField(io: GameIO): Promise<string | null> {
  const client = createGameClient(io);
  const input = await readOptionalTextInput(client);
  if (input?.open !== true) return null;
  const field = input.fields.find((item) => item.focused);
  if (field === undefined) return null;
  const name = (field.text ?? "").trim() || (field.name ?? "").trim() || "角色";
  return await confirmDefaultName(io, name);
}
