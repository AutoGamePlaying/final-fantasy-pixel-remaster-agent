/**
 * L2 game interface: the GameIO contract. The live implementation (io/live) and the offline
 * simulation (io/sim) are chosen and imported by host, not re-exported here; upper layers import
 * only this index or types.ts. It corresponds to docs/migration-plan.md §3 and §4.
 */

export * from "./types.ts";

export * from "./replies/index.ts";
export * from "./stream/index.ts";
export * from "./client.ts";
