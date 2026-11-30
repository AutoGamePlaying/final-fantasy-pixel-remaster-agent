/**
 * Cross-map travel and vehicles (docs/game-split.md §3.2 `skills/travel.ts`, §4
 * `skills/travel` and §5 task H): the map graph, live vehicle state, lifts, `travelToMap`,
 * `travelToCell` and same-map detours. Static connectivity is data only; per-trip failures
 * and observed landings stay in the trip result.
 */

export * from "./types.ts";
export * from "./graph.ts";
export * from "./vehicles.ts";
export * from "./gimmicks.ts";
export * from "./travel.ts";
export * from "./detour.ts";
export * from "./diagnostics.ts";
