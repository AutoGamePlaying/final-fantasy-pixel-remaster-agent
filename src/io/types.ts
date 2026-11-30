/**
 * The one way the engine reaches the game: the seam between the live link (LAN bridge first,
 * pilot agent over SSH otherwise) and everything above it. Corresponds to the old `Pilot`
 * interface and docs/migration-plan.md §3 and §4. Skills, the runner and the planner take a
 * GameIO, never a machine or a socket, so tests drive them with a scripted fake or io/sim.
 *
 * An implementation is bound to one tool call: its calls, sleeps and waits all end when that
 * call is cancelled, so skills need not pass a signal through every function.
 *
 * Contract for implementations:
 * - `runPs` is live-only; the offline implementation always throws "离线不可用".
 * - An op the implementation does not know throws an error; it never returns a default success.
 */

export type Fields = Record<string, unknown>;

/** A game result. Shapes vary by op, so callers narrow what they read. */
export type Reply = Record<string, unknown>;

export interface GameIO {
  /**
   * One op (Python pilot.send): answered over the LAN link when it can be (pos, cells,
   * entities, collision, route, bridge, keys, status), else by the pilot agent. The result has
   * the same shape either way. `waitMs` is how long the agent may take (Python `_wait`, 30 s).
   */
  send(op: string, fields?: Fields, waitMs?: number): Promise<Reply>;
  /**
   * One bridge query (Python pilot.query): the bridge's reply, {} when there is none. An old
   * plugin that does not know the op (e.g. `scenarioflags`) also yields {}, never a success.
   */
  query(query: string, fields?: Fields): Promise<Reply>;
  /** Run a PowerShell script on the game host over SSH (captured). */
  runPs(script: string): Promise<string>;
  /** Python's time.sleep in polling loops; rejects when the tool call is cancelled. */
  sleep(ms: number): Promise<void>;
  /** Python's time.monotonic, in milliseconds, for deadlines in polling loops. */
  now(): number;
}
