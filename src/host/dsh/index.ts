/**
 * The dsh plugin entry (M8): the loader imports this module and calls `apply` with the preset's
 * Config. The planning half is one FF5 player preset today; the Config and tool code accept all
 * six games, so adding another preset is a patch row, not a code change. The background chapter
 * executor lives in `chapter-runner.ts` and plugs into `planning.ts`'s `ChapterHandoff`; the web
 * panel finds the same runner through the global table and the authenticated connection routes.
 */

import type { Context } from "@deepseek-ai/cordis";
import type { Config as ConfigValue } from "./config.ts";
import { installDshPlugin } from "./player.ts";

export { Config } from "./config.ts";

/** Loader identity. */
export const name = "ffpr";

/** Services that must exist before apply(): the tool registry and prompt assembly. */
export const inject = ["tools", "systemPrompt"];

export function apply(ctx: Context, config: ConfigValue): void {
  const logger = ctx.logger("ffpr");
  installDshPlugin(ctx, config, { logger });
}
