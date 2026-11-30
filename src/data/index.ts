/**
 * L1 game data: pure, offline functions that turn unpacked game files into a structured world
 * (maps, collision, exits, events, treasure, shops, monsters, encounters) and answer queries.
 * It corresponds to docs/migration-plan.md §3 and task M2. This layer may depend on shared.
 */

export * from "./export/index.ts";
export * from "./script/index.ts";
export * from "./query/index.ts";
export * from "./world/index.ts";
