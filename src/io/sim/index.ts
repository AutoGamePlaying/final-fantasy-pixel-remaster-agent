/**
 * Offline fake game (docs/migration-plan.md §2 principle 1, §6 M4). Task 24 provides the data
 * repository and the single mutable game state; field, queries, direct-win battles and field
 * menus are added by later tasks. host imports this module directly; io/index.ts does not
 * re-export it.
 */

export * from "./types.ts";
export * from "./repository.ts";
export * from "./state.ts";
export * from "./start.ts";
export * from "./field.ts";
export * from "./vehicles.ts";
export * from "./queries.ts";
export * from "./battle.ts";
export * from "./menus.ts";
export * from "./shop.ts";
export * from "./effects.ts";
export * from "./events.ts";
export * from "./jumps.ts";
export * from "./interactions.ts";
export * from "./puppets.ts";
export * from "./story.ts";
export * from "./game-io.ts";
