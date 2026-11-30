/**
 * Grinding primitives (docs/game-split.md §3.3 `skills/grind.ts`, §4 `skills/grind` and §5
 * task I): snapshots and budgets, nearby walk targets, target progress/availability and the
 * grind loop. Other skills and the runner import this index only.
 */

export * from "./state.ts";
export * from "./walk.ts";
export * from "./targets.ts";
export * from "./loop.ts";
