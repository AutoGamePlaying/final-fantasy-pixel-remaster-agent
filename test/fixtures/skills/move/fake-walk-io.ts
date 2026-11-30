/**
 * A stateful, self-authored GameIO for walking execution tests. It answers `pos`, `cells`,
 * `collision`, `entities`, `walkpath`, `wait` and `keys`, and builds the `sample` story needs.
 * Every reply is invented test data; no game text or map is copied.
 */

import type { Fields, GameIO, Reply } from "../../../../src/io/index.ts";

export interface FakeWalkReply {
  readonly ok?: boolean;
  readonly reason?: string | null;
  readonly error?: string | null;
  readonly index?: number | null;
  readonly next?: readonly [number, number] | null;
}

export type WalkHandler = (
  path: readonly (readonly [number, number])[],
  io: FakeWalkIO,
) => FakeWalkReply | undefined;

export interface FakeCollisionLayer {
  readonly name: string;
  readonly rows: string[];
}

export interface FakeWorldWindow {
  readonly origin: readonly [number, number];
  readonly attr: readonly (readonly (number | null)[])[];
}

export interface FakeWalkCall {
  readonly op: string;
  readonly fields: Fields;
}

export class FakeWalkIO implements GameIO {
  mapId = 100;
  cell: [number, number] = [0, 0];
  state: string | null = "Player";
  moving = false;
  dialog = false;
  battle = false;
  searchLayer = 1;
  layers: FakeCollisionLayer[] = [{ name: "GroundCollision", rows: ["00000", "00000", "00000"] }];
  entities: Record<string, unknown>[] = [];
  world: FakeWorldWindow | null = null;
  dialogLines: string[] = [];
  dialogSpeaker: string | null = null;
  choiceOpen = false;
  choiceKind: "select" | "multiple" = "select";
  choiceOptions: string[] = [];
  choiceCursor: number | null = 0;
  onWalk: WalkHandler | null = null;
  onKeys: ((keys: readonly string[], io: FakeWalkIO) => void) | null = null;
  /** Called when `pos` is read, before the reply is built (state transitions in a test). */
  onPos: ((io: FakeWalkIO) => void) | null = null;
  readonly calls: FakeWalkCall[] = [];
  private clock = 0;

  send(op: string, fields: Fields = {}): Promise<Reply> {
    this.calls.push({ op, fields });
    try {
      return Promise.resolve(this.reply(op, fields));
    } catch (error) {
      return Promise.reject(error instanceof Error ? error : new Error(String(error)));
    }
  }

  query(query: string, fields: Fields = {}): Promise<Reply> {
    this.calls.push({ op: `query:${query}`, fields });
    try {
      if (query === "sample") return Promise.resolve({ sample: this.sample() });
      if (query === "textinput") {
        return Promise.resolve({ textinput: { open: false, fields: [] } });
      }
      if (query === "items") {
        return Promise.resolve({ items: { normal: [], important: [] } });
      }
      if (query === "battlemenu") {
        return Promise.resolve({ battlemenu: { battle: false } });
      }
      throw new Error(`假走路没有 query「${query}」`);
    } catch (error) {
      return Promise.reject(error instanceof Error ? error : new Error(String(error)));
    }
  }

  runPs(): Promise<string> {
    return Promise.reject(new Error("离线不可用"));
  }

  sleep(ms: number): Promise<void> {
    this.clock += ms;
    return Promise.resolve();
  }

  now(): number {
    return this.clock;
  }

  advance(ms: number): void {
    this.clock += ms;
  }

  walkCalls(): { path: [number, number][]; fields: Fields }[] {
    return this.calls
      .filter((call) => call.op === "walkpath")
      .map((call) => ({
        path: Array.isArray(call.fields.path)
          ? call.fields.path.flatMap((cell) =>
              Array.isArray(cell) && typeof cell[0] === "number" && typeof cell[1] === "number"
                ? ([[cell[0], cell[1]]] as [number, number][])
                : [],
            )
          : [],
        fields: call.fields,
      }));
  }

  keys(): string[][] {
    return this.calls
      .filter((call) => call.op === "keys")
      .map((call) =>
        Array.isArray(call.fields.keys)
          ? call.fields.keys.filter((key): key is string => typeof key === "string")
          : [],
      );
  }

  private reply(op: string, fields: Fields): Reply {
    switch (op) {
      case "pos":
        this.onPos?.(this);
        return { ok: true, pos: this.position() };
      case "cells":
        return { ok: true, cells: this.cells() };
      case "collision":
        return {
          ok: true,
          collision: {
            name: "TestCollision",
            searchLayer: this.searchLayer,
            playerCell: [...this.cell],
            layers: this.layers.map((layer) => ({ name: layer.name, rows: [...layer.rows] })),
          },
        };
      case "entities":
        return {
          ok: true,
          entities: {
            total: this.entities.length,
            entities: this.entities.map((entity) => ({ ...entity })),
          },
        };
      case "walkpath": {
        const path = Array.isArray(fields.path)
          ? fields.path.flatMap((cell) =>
              Array.isArray(cell) && typeof cell[0] === "number" && typeof cell[1] === "number"
                ? ([[cell[0], cell[1]]] as [number, number][])
                : [],
            )
          : [];
        const reply = this.onWalk?.(path, this) ?? {};
        if (this.onWalk === null) {
          const last = path[path.length - 1];
          if (last !== undefined) this.cell = [last[0], last[1]];
        }
        return {
          ok: reply.ok ?? true,
          reason: reply.reason === undefined ? "arrived" : reply.reason,
          error: reply.error ?? null,
          index: reply.index ?? path.length - 1,
          steps: path.length - 1,
          next: reply.next === undefined || reply.next === null ? null : [...reply.next],
          pos: this.position(),
        };
      }
      case "wait":
        this.clock += typeof fields.timeout === "number" ? fields.timeout : 0;
        return { ok: true, pos: this.position() };
      case "keys": {
        const keys = Array.isArray(fields.keys)
          ? fields.keys.filter((key): key is string => typeof key === "string")
          : [];
        this.onKeys?.(keys, this);
        return { ok: true, sent: keys.length, via: "game" };
      }
      case "story":
        this.clock += typeof fields.timeout === "number" ? fields.timeout : 0;
        this.dialog = false;
        return { ok: true, pages: 1, stop: "free" };
      default:
        throw new Error(`假走路没有 op「${op}」`);
    }
  }

  private position(): Record<string, unknown> {
    return {
      map: this.mapId,
      cell: [...this.cell],
      state: this.state,
      moving: this.moving,
      dialog: this.dialog,
      battle: this.battle,
      dir: "Down",
      area: 1,
      areaType: 1,
      areaText: "测试地区",
      saves: 1,
      timer: null,
    };
  }

  private cells(): Record<string, unknown> {
    if (this.world !== null) {
      return {
        center: [...this.cell],
        at: [...this.cell],
        origin: [...this.world.origin],
        attr: this.world.attr.map((row) => [...row]),
      };
    }
    const rows = this.layers[0]?.rows ?? ["000"];
    return {
      center: [...this.cell],
      at: [...this.cell],
      origin: [0, 0],
      attr: rows.map((row) => Array.from({ length: row.length }, () => 0)),
    };
  }

  private sample(): Record<string, unknown> {
    const choice = {
      open: this.choiceOpen,
      options: [...this.choiceOptions],
      labels: [...this.choiceOptions],
      cursor: this.choiceCursor,
    };
    return {
      scene: { name: "Field", state: this.state },
      user: { mapId: this.mapId, areaText: "测试地区", locationText: "" },
      field: { cell: [...this.cell], moveState: null },
      dialog: {
        open: this.dialog,
        playing: false,
        speaker: this.dialogSpeaker,
        lines: [...this.dialogLines],
      },
      choice: {
        select: this.choiceKind === "select" ? choice : null,
        multiple: this.choiceKind === "multiple" ? choice : null,
      },
      battle: {
        active: this.battle,
        atb: null,
        enemies: [],
        players: [],
        notEscape: false,
        boss: false,
      },
      gameover: { open: false, prompt: null, cursor: null },
      party: [],
      timer: null,
    };
  }
}
