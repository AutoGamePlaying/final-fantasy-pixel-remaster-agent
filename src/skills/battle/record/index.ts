/**
 * L3 battle bookkeeping (task 11): the per-game battle log and live session, element knowledge
 * injected into the rule engine, and the save-local bestiary. Everything writes under
 * shared/paths.ts runDir(); the battle loop owns the keys and calls these classes.
 * Corresponds to docs/migration-plan.md §6 M5; migrated from the old repository's
 * engine/battle-record.ts, engine/elements.ts and engine/bestiary-save.ts.
 */

export * from "./types.ts";
export * from "./units.ts";
export * from "./summary.ts";
export * from "./events.ts";
export * from "./views.ts";
export * from "./session.ts";
export * from "./paths.ts";
export * from "./elements.ts";
export * from "./bestiary.ts";
