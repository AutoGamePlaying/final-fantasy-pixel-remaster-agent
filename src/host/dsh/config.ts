/**
 * dsh plugin configuration (M8): the title this preset plans for and the few numeric limits the
 * planning tools need. Everything else is a deployment fact already owned by shared/paths.ts and
 * runner/plan's stores. An unknown game fails here, at load time, instead of at the first tool.
 */

import Schema from "@deepseek-ai/schemastery";
import { byKey } from "../../shared/index.ts";
import { CHAPTER_FACTS_TEXT_LIMIT, DEFAULT_PREFLIGHT_TIMEOUT_MS } from "../../planner/index.ts";

/** Cap for one guide section; the cached sections are far shorter than this in practice. */
const DEFAULT_GUIDE_TEXT_LIMIT = 20_000;
/** A fact sheet or status read is offline file work, not a game action. */
const DEFAULT_TOOL_TIMEOUT_MS = 120_000;
/** A submission loads game data, the flag graph and runs the whole gate, so it gets more room. */
const DEFAULT_SUBMIT_TIMEOUT_MS = 300_000;

/**
 * How an accepted chapter plan is executed. `none` keeps an offline planning session offline:
 * the plan is saved and the next chapter can be planned, but no executor starts. `sim` runs the
 * chapter on the fake game in the background and refreshes its end snapshot; `live` is the only
 * mode that connects to the game host.
 */
export const EXECUTE_MODES = ["none", "sim", "live"] as const;
export type ExecuteMode = (typeof EXECUTE_MODES)[number];

const RawConfig = Schema.object({
  /**
   * Which title this preset plans for. The schema is shared by all six games; the patch mounts
   * FF5 first (11-11: one player preset per game, as in the old plugin).
   */
  game: Schema.string().default("ff5"),
  /** Execution switch; the safe default never touches the game host. */
  execute: Schema.union(EXECUTE_MODES).default("none"),
  /** Character cap for read_chapter_facts; the planner's own cap is the default. */
  factsLimit: Schema.number().default(CHAPTER_FACTS_TEXT_LIMIT),
  /** Character cap for one read_guide answer. */
  guideLimit: Schema.number().default(DEFAULT_GUIDE_TEXT_LIMIT),
  /** Cooperative timeout for read_chapter_facts, read_guide and chapter_status. */
  toolTimeoutMs: Schema.number().default(DEFAULT_TOOL_TIMEOUT_MS),
  /** Cooperative timeout for submit_chapter_plan (structural check, data gate and save). */
  submitTimeoutMs: Schema.number().default(DEFAULT_SUBMIT_TIMEOUT_MS),
  /** Wall-clock cap for the fake-game pre-run that runs after the static gate. */
  preflightTimeoutMs: Schema.number().default(DEFAULT_PREFLIGHT_TIMEOUT_MS),
});

/**
 * The schema dsh reads. The transform normalizes the game key, so a preset that writes `FF5`
 * still gets `ff5` and an unknown title fails before any tool can be registered.
 */
export const Config = Schema.transform(RawConfig, (config) => {
  const game = byKey(config.game ?? "ff5");
  return {
    game: game.key,
    execute: config.execute ?? "none",
    factsLimit: config.factsLimit ?? CHAPTER_FACTS_TEXT_LIMIT,
    guideLimit: config.guideLimit ?? DEFAULT_GUIDE_TEXT_LIMIT,
    toolTimeoutMs: config.toolTimeoutMs ?? DEFAULT_TOOL_TIMEOUT_MS,
    submitTimeoutMs: config.submitTimeoutMs ?? DEFAULT_SUBMIT_TIMEOUT_MS,
    preflightTimeoutMs: config.preflightTimeoutMs ?? DEFAULT_PREFLIGHT_TIMEOUT_MS,
  };
});

export type Config = ReturnType<typeof Config>;
