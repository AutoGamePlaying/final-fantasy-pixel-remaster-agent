/**
 * A stateful, self-authored GameIO for interaction tests. It answers the walk, entity, bag,
 * treasure-flag, scene and story ops that `skills/interact` reads, and lets a test change the
 * world when Enter is pressed. All entities, items, flags and text are invented.
 */

import type { Cell, Fields, GameIO, Reply } from "../../../../src/io/index.ts";

export interface FakeInteractEntity {
  id?: number | null;
  kind?: string | null;
  class?: string | null;
  name?: string | null;
  cell?: Cell | null;
  active?: boolean | null;
  opened?: boolean | null;
  script?: number | null;
  isAlreadyHit?: boolean;
  pos?: Cell | null;
  content?: number | null;
  flag?: number | null;
}

export interface FakeInteractItem {
  name: string | null;
  count: number | null;
  important?: boolean;
}

export interface FakeWalkReply {
  readonly ok?: boolean;
  readonly reason?: string | null;
  readonly error?: string | null;
  readonly index?: number | null;
  readonly next?: Cell | null;
}

export interface FakeInteractCall {
  readonly op: string;
  readonly fields: Fields;
}

export type FakeWalkHandler = (
  path: readonly Cell[],
  io: FakeInteractIO,
) => FakeWalkReply | undefined;

export type FakeKeyHandler = (keys: readonly string[], io: FakeInteractIO) => void;

export class FakeInteractIO implements GameIO {
  mapId = 100;
  cell: Cell = [0, 0];
  dir: string | null = "Down";
  state: string | null = "Player";
  moving = false;
  dialog = false;
  battle = false;
  sceneName = "Field";
  speaker: string | null = null;
  dialogLines: string[] = [];
  choiceOpen = false;
  choiceKind: "select" | "multiple" = "select";
  choiceOptions: string[] = [];
  choiceCursor: number | null = 0;
  battleBoss = false;
  battleEnemies: string[] = [];
  layers: { name: string; rows: string[] }[] = [
    { name: "GroundCollision", rows: ["00000", "00000", "00000", "00000", "00000"] },
  ];
  entities: FakeInteractEntity[] = [];
  items: FakeInteractItem[] = [];
  flags = new Map<number, boolean | null>();
  flagsReady = true;
  flagsUnsupported = false;
  storyError: string | null = null;
  storyPages = 0;
  onWalk: FakeWalkHandler | null = null;
  onKeys: FakeKeyHandler | null = null;
  readonly calls: FakeInteractCall[] = [];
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
      if (query === "items") return Promise.resolve(this.itemReply());
      if (query === "textinput") {
        return Promise.resolve({ textinput: { open: false, fields: [] } });
      }
      if (query === "treasureflags") {
        if (this.flagsUnsupported) throw new Error("unknown_op:treasureflags");
        if (!this.flagsReady) {
          return Promise.resolve({
            ok: true,
            treasureflags: { ready: false, flags: {}, total: 0 },
          });
        }
        const flags: Record<string, boolean | null> = {};
        for (const [id, value] of this.flags) flags[String(id)] = value;
        return Promise.resolve({
          ok: true,
          treasureflags: { ready: true, flags, total: this.flags.size },
        });
      }
      throw new Error(`假交互没有 query「${query}」`);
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

  walkCalls(): Cell[][] {
    return this.calls
      .filter((call) => call.op === "walkpath")
      .map((call) =>
        Array.isArray(call.fields.path)
          ? call.fields.path.flatMap((cell) =>
              Array.isArray(cell) && typeof cell[0] === "number" && typeof cell[1] === "number"
                ? ([[cell[0], cell[1]]] as Cell[])
                : [],
            )
          : [],
      );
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

  flatKeys(): string[] {
    return this.keys().flat();
  }

  enterPresses(): number {
    return this.flatKeys().filter((key) => key === "Enter").length;
  }

  private reply(op: string, fields: Fields): Reply {
    switch (op) {
      case "pos":
        return { ok: true, pos: this.position() };
      case "cells":
        return { ok: true, cells: this.cells() };
      case "collision":
        return {
          ok: true,
          collision: {
            name: "TestCollision",
            searchLayer: 1,
            playerCell: [...this.cell],
            layers: this.layers.map((layer) => ({ name: layer.name, rows: [...layer.rows] })),
          },
        };
      case "entities":
        return this.entityReply(fields);
      case "walkpath":
        return this.walkReply(fields);
      case "wait":
        this.clock += typeof fields.timeout === "number" ? fields.timeout : 0;
        return { ok: true, pos: this.position() };
      case "keys":
        return this.keyReply(fields);
      case "story":
        return this.storyReply(fields);
      default:
        throw new Error(`假交互没有 op「${op}」`);
    }
  }

  private position(): Record<string, unknown> {
    return {
      map: this.mapId,
      area: 1,
      areaType: 1,
      areaText: "测试地区",
      state: this.state,
      cell: [...this.cell],
      dir: this.dir,
      moving: this.moving,
      dialog: this.dialog,
      battle: this.battle,
      saves: 1,
      timer: null,
    };
  }

  private cells(): Record<string, unknown> {
    const rows = this.layers[0]?.rows ?? ["0"];
    return {
      center: [...this.cell],
      at: [...this.cell],
      origin: [0, 0],
      attr: rows.map((row) => Array.from({ length: row.length }, () => 0)),
    };
  }

  private entityReply(fields: Fields): Reply {
    const kind = typeof fields.kind === "string" ? fields.kind : "All";
    const max = typeof fields.max === "number" ? fields.max : 200;
    const list =
      kind === "All"
        ? this.entities
        : this.entities.filter(
            (entity) =>
              (entity.kind ?? "").replace(/Property$/u, "").toLowerCase() === kind.toLowerCase(),
          );
    return {
      ok: true,
      entities: {
        total: list.length,
        entities: list.slice(0, max).map((entity) => ({
          kind: entity.kind ?? null,
          class: entity.class ?? null,
          name: entity.name ?? null,
          cell: entity.cell === undefined || entity.cell === null ? null : [...entity.cell],
          active: entity.active === undefined ? true : entity.active,
          id: entity.id ?? null,
          script: entity.script ?? null,
          isAlreadyHit: entity.isAlreadyHit ?? false,
          opened: entity.opened ?? null,
          pos: entity.pos === undefined || entity.pos === null ? null : [...entity.pos],
          content: entity.content ?? null,
          flag: entity.flag ?? null,
        })),
      },
    };
  }

  private walkReply(fields: Fields): Reply {
    const path = Array.isArray(fields.path)
      ? fields.path.flatMap((cell) =>
          Array.isArray(cell) && typeof cell[0] === "number" && typeof cell[1] === "number"
            ? ([[cell[0], cell[1]]] as Cell[])
            : [],
        )
      : [];
    const reply = this.onWalk?.(path, this);
    const last = path[path.length - 1];
    if (reply === undefined && last !== undefined) this.cell = [last[0], last[1]];
    return {
      ok: reply?.ok ?? true,
      reason: reply?.reason === undefined ? "arrived" : reply.reason,
      error: reply?.error ?? null,
      index: reply?.index ?? path.length - 1,
      steps: path.length - 1,
      next: reply?.next === undefined || reply.next === null ? null : [...reply.next],
      pos: this.position(),
    };
  }

  private keyReply(fields: Fields): Reply {
    const keys = Array.isArray(fields.keys)
      ? fields.keys.filter((key): key is string => typeof key === "string")
      : [];
    for (const key of keys) {
      const direction = /^(Up|Down|Left|Right)(?::\d+)?$/u.exec(key)?.[1];
      if (direction !== undefined) this.dir = direction;
    }
    this.onKeys?.(keys, this);
    return { ok: true, sent: keys.length, via: "game" };
  }

  private storyReply(fields: Fields): Reply {
    const timeout = typeof fields.timeout === "number" ? fields.timeout : 5_000;
    this.clock += timeout;
    if (this.storyError !== null) return { ok: false, error: this.storyError, pages: 0 };
    if (!this.dialog) return { ok: true, pages: 0, stop: "free" };
    this.dialog = false;
    if (this.state === "Event" || this.state === "Message") this.state = "Player";
    this.storyPages += 1;
    return { ok: true, pages: 1, stop: "free" };
  }

  private sample(): Record<string, unknown> {
    const open = {
      open: this.choiceOpen,
      options: [...this.choiceOptions],
      labels: [...this.choiceOptions],
      cursor: this.choiceCursor,
    };
    return {
      scene: { name: this.sceneName, state: this.state },
      user: {
        mapId: this.mapId,
        areaId: 1,
        area: "MSG_MAP_NAME_TEST",
        areaType: 1,
        areaText: "测试地区",
      },
      field: { cell: [...this.cell], moveState: null },
      party: [],
      dialog: {
        open: this.dialog,
        playing: false,
        speaker: this.speaker,
        lines: [...this.dialogLines],
      },
      choice: {
        select: this.choiceKind === "select" ? open : null,
        multiple: this.choiceKind === "multiple" ? open : null,
      },
      battle: {
        active: this.battle,
        atb: null,
        enemies: this.battleEnemies.map((name) => ({
          name,
          id: null,
          book: null,
          hp: null,
          maxHp: null,
          mp: null,
          status: [],
          boss: this.battleBoss,
        })),
        players: [],
        notEscape: this.battleBoss,
        boss: this.battleBoss,
      },
      gameover: { open: false, prompt: null, cursor: null },
      timer: null,
    };
  }

  private itemReply(): Reply {
    const normal: FakeInteractItem[] = [];
    const important: FakeInteractItem[] = [];
    for (const item of this.items) (item.important === true ? important : normal).push(item);
    return {
      ok: true,
      items: {
        normal: normal.map((item) => ({ name: item.name, count: item.count })),
        important: important.map((item) => ({ name: item.name, count: item.count })),
      },
    };
  }
}
