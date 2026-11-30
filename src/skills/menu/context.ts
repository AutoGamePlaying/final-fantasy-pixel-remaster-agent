/**
 * The two pieces every menu skill needs: the typed client for reading game state and the
 * GameIO for the clock. `createGameClient` is the only way these modules read a reply
 * (docs/migration-plan.md §3, task M5); no skill narrows a bridge reply itself.
 */

import { createGameClient, type GameClient, type GameIO } from "../../io/index.ts";
import type { KeysOptions } from "../../io/index.ts";

export interface MenuContext {
  readonly io: GameIO;
  readonly client: GameClient;
}

export function menuContext(io: GameIO): MenuContext {
  return { io, client: createGameClient(io) };
}

/** Press a key sequence and throw when the bridge says it did not happen. */
export async function press(
  context: MenuContext,
  keys: readonly string[],
  options: KeysOptions = {},
): Promise<void> {
  const reply = await context.client.keys(keys, options);
  if (!reply.ok) throw new Error(`按键失败:${reply.error ?? "桥插件没有说明原因"}`);
}
