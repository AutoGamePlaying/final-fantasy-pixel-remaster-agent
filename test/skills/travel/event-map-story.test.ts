import assert from "node:assert/strict";
import test from "node:test";
import type { GameData } from "../../../src/data/index.ts";
import { buildIndexes } from "../../../src/data/query/indexes.ts";
import type { StaticTables } from "../../../src/data/query/static.ts";
import type { Fields, GameIO, Reply } from "../../../src/io/index.ts";
import type { NavigateResult } from "../../../src/skills/move/index.ts";
import { travelToCell, travelToMap } from "../../../src/skills/travel/index.ts";
import { makeMap } from "../../fixtures/skills/travel/maps.ts";

const EMPTY_TABLES: StaticTables = {
  encounters: [],
  items: [],
  magic: [],
  maps: [],
  monsters: [],
  shops: [],
  treasures: [],
};

/** Self-authored test data: world map 1 -> cave 191, plus exit-less event map 578. */
function eventMapGameData(): GameData {
  const maps = [
    makeMap(1, {
      world: {
        width: 6,
        height: 1,
        terrain: ["3,3,3,3,3,4"],
        modes: { walk: ["111111"] },
        points: [{ point: 1, cell: [0, 0], name: "world start" }],
      },
      exits: [{ cell: [5, 0], name: "洞窟入口", toMap: 191, toPoint: 1, kind: "goto" }],
    }),
    makeMap(191, {
      collision: [{ name: "GroundCollision", width: 3, height: 1, rows: ["000"] }],
      points: [{ id: 1, cell: [1, 0], layer: 1 }],
    }),
    // Mirrors an event map like Map_40002: has worldExits only, no static exits.
    makeMap(578, {
      collision: [{ name: "GroundCollision", width: 3, height: 1, rows: ["000"] }],
      exits: [],
      worldExits: [{ to: 1, point: 1 }],
    }),
  ];
  return buildIndexes(
    "travel-event-map-fixture",
    { maps, items: [], summary: { game: "travel-event-map-fixture", maps: maps.length } },
    EMPTY_TABLES,
  );
}

interface FakeWalkReply {
  readonly ok?: boolean;
  readonly reason?: string | null;
  readonly index?: number | null;
}

/** Stateful fake GameIO supporting world walks, event-map cutscenes, battles, choices and clock. */
class EventMapIO implements GameIO {
  mapId = 1;
  cell: [number, number] = [0, 0];
  state: string | null = "Player";
  dialog = false;
  dialogLines: string[] = [];
  battle = false;
  choiceOpen = false;
  choiceOptions: string[] = [];
  onWalk: ((path: readonly (readonly [number, number])[], io: EventMapIO) => FakeWalkReply) | null =
    null;
  onStory: ((io: EventMapIO) => void) | null = null;
  onPos: ((io: EventMapIO) => void) | null = null;
  storyCalls = 0;
  walkCalls = 0;
  readonly sentKeys: string[][] = [];
  private clock = 0;

  send(op: string, fields: Fields = {}): Promise<Reply> {
    switch (op) {
      case "pos":
        this.onPos?.(this);
        return Promise.resolve({ ok: true, pos: this.position() });
      case "cells":
        return Promise.resolve({
          ok: true,
          cells: {
            center: [...this.cell],
            at: [...this.cell],
            origin: [0, 0],
            attr: [[3, 3, 3, 3, 3, 4]],
          },
        });
      case "collision":
        return Promise.resolve({
          ok: true,
          collision: {
            name: "GroundCollision",
            searchLayer: 1,
            playerCell: [...this.cell],
            layers: [{ name: "GroundCollision", rows: ["000"] }],
          },
        });
      case "entities":
        return Promise.resolve({ ok: true, entities: { total: 0, entities: [] } });
      case "wait":
        this.clock += 100;
        return Promise.resolve({ ok: true, pos: this.position() });
      case "keys": {
        const keys = Array.isArray(fields.keys)
          ? fields.keys.filter((key): key is string => typeof key === "string")
          : [];
        this.sentKeys.push(keys);
        return Promise.resolve({ ok: true, sent: keys.length, via: "game" });
      }
      case "story":
        this.storyCalls += 1;
        this.onStory?.(this);
        return Promise.resolve({ ok: true, pages: 1, stop: "free" });
      case "walkpath": {
        this.walkCalls += 1;
        const path = Array.isArray(fields.path)
          ? fields.path.flatMap((entry) =>
              Array.isArray(entry) && typeof entry[0] === "number" && typeof entry[1] === "number"
                ? ([[entry[0], entry[1]]] as [number, number][])
                : [],
            )
          : [];
        const reply = this.onWalk?.(path, this) ?? { ok: true, reason: "arrived" };
        return Promise.resolve({
          ok: reply.ok ?? true,
          reason: reply.reason === undefined ? "arrived" : reply.reason,
          error: null,
          index: reply.index ?? Math.max(0, path.length - 1),
          steps: Math.max(0, path.length - 1),
          next: null,
          pos: this.position(),
        });
      }
      default:
        return Promise.reject(new Error(`测试 IO 没有 op「${op}」`));
    }
  }

  query(query: string): Promise<Reply> {
    switch (query) {
      case "sample":
        return Promise.resolve({
          ok: true,
          sample: {
            scene: { name: "Field", state: this.state },
            user: { mapId: this.mapId, areaText: "测试地图", locationText: "" },
            field: { cell: [...this.cell], moveState: "" },
            dialog: {
              open: this.dialog,
              playing: false,
              speaker: this.dialog ? "角色甲" : null,
              lines: [...this.dialogLines],
            },
            choice: {
              select: this.choiceOpen
                ? {
                    open: true,
                    options: [...this.choiceOptions],
                    labels: [...this.choiceOptions],
                    cursor: 0,
                  }
                : null,
              multiple: null,
            },
            battle: {
              active: this.battle,
              atb: null,
              enemies: this.battle ? [{ name: "测试怪", id: 1, hp: 10, maxHp: 10 }] : [],
              players: [],
              notEscape: true,
              boss: false,
            },
            gameover: { open: false, prompt: null, cursor: null },
            party: [],
            timer: null,
          },
        });
      case "vehicles":
        return Promise.resolve({ ok: true, vehicles: { ready: true, list: [] } });
      case "textinput":
        return Promise.resolve({ ok: true, textinput: { open: false, fields: [] } });
      default:
        return Promise.reject(new Error(`测试 IO 没有 query「${query}」`));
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

  private position(): Record<string, unknown> {
    return {
      map: this.mapId,
      cell: [...this.cell],
      state: this.state,
      moving: false,
      dialog: this.dialog,
      battle: this.battle,
      dir: "Right",
      area: 1,
      areaType: this.mapId === 1 ? 0 : 1,
      areaText: "测试地图",
      saves: 1,
      timer: null,
    };
  }
}

const data = eventMapGameData();

void test("走到一半换到事件地图并开对话，翻完回到原世界地图后继续到达", async () => {
  const io = new EventMapIO();
  io.onWalk = (path) => {
    if (io.walkCalls === 1) {
      io.mapId = 578;
      io.cell = [1, 0];
      io.state = "Event";
      io.dialog = true;
      io.dialogLines = ["夜营过场第一页"];
      return { ok: false, reason: "map_changed", index: 2 };
    }
    const last = path[path.length - 1];
    if (last?.[0] === 5 && last[1] === 0) {
      io.mapId = 191;
      io.cell = [1, 0];
      return { ok: false, reason: "map_changed", index: path.length - 1 };
    }
    return { ok: true, reason: "arrived" };
  };
  io.onStory = () => {
    if (io.storyCalls === 1) {
      io.dialogLines = ["夜营过场第二页"];
      return;
    }
    io.mapId = 1;
    io.cell = [2, 0];
    io.state = "Player";
    io.dialog = false;
    io.dialogLines = [];
  };

  const result = await travelToMap(io, 191, { data });

  assert.equal(result.kind, "arrived", result.detail);
  assert.equal(result.reached, true);
  assert.equal(result.mapId, 191);
  assert.equal(io.storyCalls, 2);
  assert.equal(io.walkCalls, 2);
  assert.equal(result.blocked.length, 0);
});

void test("自定义 walk 桩返回事件地图换图时，travelToMap 先翻完剧情再重新规划到达", async () => {
  const io = new EventMapIO();
  let calls = 0;
  io.onStory = () => {
    io.mapId = 1;
    io.cell = [2, 0];
    io.state = "Player";
    io.dialog = false;
    io.dialogLines = [];
  };

  const result = await travelToMap(io, 191, {
    data,
    walk: (_inner, goal): Promise<NavigateResult> => {
      calls += 1;
      if (calls === 1) {
        io.mapId = 578;
        io.cell = [1, 0];
        io.state = "Event";
        io.dialog = true;
        io.dialogLines = ["事件地图对话"];
        return Promise.resolve({
          kind: "map-changed",
          goal,
          mapId: 578,
          cell: [1, 0],
          fromMapId: 1,
          fromCell: [2, 0],
          byEntrance: false,
          detail: "中途换到地图 578",
          tally: { plans: 1, turns: 1, elapsedMs: 0, carries: 0, storyStops: 0 },
          events: [],
        });
      }
      io.mapId = 191;
      io.cell = [1, 0];
      return Promise.resolve({
        kind: "arrived",
        goal,
        mapId: 191,
        cell: [1, 0],
        enteredMap: true,
        detail: "进入地图 191",
        tally: { plans: 1, turns: 1, elapsedMs: 0, carries: 0, storyStops: 0 },
        events: [],
      });
    },
  });

  assert.equal(result.kind, "arrived", result.detail);
  assert.equal(result.mapId, 191);
  assert.equal(io.storyCalls, 1);
  assert.equal(calls, 2);
  assert.equal(result.blocked.length, 0);
});

void test("事件地图翻完后进入战斗，打完并翻完剩余剧情后继续到达", async () => {
  const io = new EventMapIO();
  let fights = 0;
  io.onWalk = (path) => {
    if (io.walkCalls === 1) {
      io.mapId = 578;
      io.cell = [1, 0];
      io.state = "Event";
      io.dialog = true;
      io.dialogLines = ["战前对话"];
      return { ok: false, reason: "map_changed", index: 1 };
    }
    const last = path[path.length - 1];
    if (last?.[0] === 5 && last[1] === 0) {
      io.mapId = 191;
      io.cell = [1, 0];
      return { ok: false, reason: "map_changed", index: path.length - 1 };
    }
    return { ok: true, reason: "arrived" };
  };
  io.onStory = () => {
    if (io.storyCalls === 1) {
      io.dialog = false;
      io.dialogLines = [];
      io.state = "Battle";
      io.battle = true;
      return;
    }
    io.mapId = 1;
    io.cell = [3, 0];
    io.state = "Player";
    io.dialog = false;
    io.dialogLines = [];
  };

  const result = await travelToMap(io, 191, {
    data,
    fight: () => {
      fights += 1;
      io.battle = false;
      io.state = "Event";
      io.dialog = true;
      io.dialogLines = ["战后收尾对话"];
      return Promise.resolve({ ok: true, detail: "测试事件战打赢" });
    },
  });

  assert.equal(result.kind, "arrived", result.detail);
  assert.equal(result.mapId, 191);
  assert.equal(fights, 1);
  assert.equal(io.storyCalls, 2);
  assert.equal(io.walkCalls, 2);
});

void test("事件地图剧情翻完后仍停在事件地图（free 且无出口数据），照常报没有路线", async () => {
  const io = new EventMapIO();
  io.onWalk = () => {
    io.mapId = 578;
    io.cell = [1, 0];
    io.state = "Event";
    io.dialog = true;
    io.dialogLines = ["留在事件地图的对话"];
    return { ok: false, reason: "map_changed", index: 1 };
  };
  io.onStory = () => {
    // Story ends free, but party remains on event map 578 which has no exits.
    io.state = "Player";
    io.dialog = false;
    io.dialogLines = [];
  };

  const result = await travelToMap(io, 191, { data });

  assert.equal(result.kind, "blocked");
  assert.equal(result.stop.kind, "no-path");
  assert.equal(result.mapId, 578);
  assert.equal(io.storyCalls, 1);
  assert.match(result.detail, /没有从 578 到 191 的出口路线/u);
});

void test("事件地图剧情出现选项时照规则交还，不代选", async () => {
  const io = new EventMapIO();
  io.onWalk = () => {
    io.mapId = 578;
    io.cell = [1, 0];
    io.state = "Event";
    io.dialog = true;
    io.dialogLines = ["要留在营地吗？"];
    io.choiceOpen = true;
    io.choiceOptions = ["继续", "休息"];
    return { ok: false, reason: "map_changed", index: 1 };
  };

  const result = await travelToMap(io, 191, { data });

  assert.equal(result.kind, "blocked");
  if (result.stop.kind !== "story") assert.fail("期望 story 停止");
  assert.equal(result.stop.state, "choice");
  assert.deepEqual(result.stop.choice?.options, ["继续", "休息"]);
  assert.deepEqual(io.sentKeys, []);
});

void test("事件地图先经过载入再开对话时，等完载入再翻剧情并继续到达", async () => {
  const io = new EventMapIO();
  let loadingPolls = 0;
  io.onWalk = (path) => {
    if (io.walkCalls === 1) {
      io.mapId = 578;
      io.cell = [1, 0];
      io.state = "ChangeMap";
      io.dialog = false;
      return { ok: false, reason: "map_changed", index: 1 };
    }
    const last = path[path.length - 1];
    if (last?.[0] === 5 && last[1] === 0) {
      io.mapId = 191;
      io.cell = [1, 0];
      return { ok: false, reason: "map_changed", index: path.length - 1 };
    }
    return { ok: true, reason: "arrived" };
  };
  io.onPos = () => {
    if (io.state === "ChangeMap") {
      loadingPolls += 1;
      if (loadingPolls >= 3) {
        io.state = "Event";
        io.dialog = true;
        io.dialogLines = ["载入后的对话"];
      }
    }
  };
  io.onStory = () => {
    io.mapId = 1;
    io.cell = [2, 0];
    io.state = "Player";
    io.dialog = false;
    io.dialogLines = [];
  };

  const result = await travelToMap(io, 191, { data });

  assert.equal(result.kind, "arrived", result.detail);
  assert.equal(result.mapId, 191);
  assert.ok(loadingPolls >= 3);
  assert.equal(io.storyCalls, 1);
});

void test("走路途中被剧情换图超过上限（3 次）时停止并报清楚原因", async () => {
  const io = new EventMapIO();
  io.onWalk = () => {
    io.mapId = 578;
    io.cell = [1, 0];
    io.state = "Event";
    io.dialog = true;
    io.dialogLines = ["反复拉走"];
    return { ok: false, reason: "map_changed", index: 1 };
  };
  io.onStory = () => {
    io.mapId = 1;
    io.cell = [1, 0];
    io.state = "Player";
    io.dialog = false;
    io.dialogLines = [];
  };

  const result = await travelToMap(io, 191, { data });

  assert.equal(result.kind, "blocked");
  if (result.stop.kind !== "story") assert.fail("期望 story 停止");
  assert.equal(result.stop.state, "story-map-limit");
  assert.equal(io.storyCalls, 3);
  assert.equal(io.walkCalls, 4);
  assert.match(result.detail, /3 次.*上限/u);
});

void test("事件地图剧情时间不计入走路上限（navigate 和 travelToMap 均不超限）", async () => {
  const io = new EventMapIO();
  io.onWalk = (path) => {
    if (io.walkCalls === 1) {
      io.advance(20_000);
      io.mapId = 578;
      io.cell = [1, 0];
      io.state = "Event";
      io.dialog = true;
      io.dialogLines = ["超长夜营过场"];
      return { ok: false, reason: "map_changed", index: 2 };
    }
    io.advance(10_000);
    const last = path[path.length - 1];
    if (last?.[0] === 5 && last[1] === 0) {
      io.mapId = 191;
      io.cell = [1, 0];
      return { ok: false, reason: "map_changed", index: path.length - 1 };
    }
    return { ok: true, reason: "arrived" };
  };
  io.onStory = () => {
    // 250s exceeds both navigate's 240s world walk budget and travelToMap's 1-minute limit.
    io.advance(250_000);
    io.mapId = 1;
    io.cell = [2, 0];
    io.state = "Player";
    io.dialog = false;
    io.dialogLines = [];
  };

  const result = await travelToMap(io, 191, {
    data,
    limits: { maxMinutes: 1 },
  });

  assert.equal(result.kind, "arrived", result.detail);
  assert.equal(result.mapId, 191);
  assert.ok(io.now() >= 280_000);
});

void test("travelToCell 同图走路途中被剧情拉进事件地图，翻完回原图继续到达，仍在事件地图则报没有路线", async () => {
  const back = new EventMapIO();
  back.onWalk = (path) => {
    if (back.walkCalls === 1) {
      back.mapId = 578;
      back.cell = [1, 0];
      back.state = "Event";
      back.dialog = true;
      back.dialogLines = ["同图出行时的事件地图过场"];
      return { ok: false, reason: "map_changed", index: 1 };
    }
    const last = path[path.length - 1];
    if (last !== undefined) back.cell = [last[0], last[1]];
    return { ok: true, reason: "arrived" };
  };
  back.onStory = () => {
    back.mapId = 1;
    back.cell = [2, 0];
    back.state = "Player";
    back.dialog = false;
    back.dialogLines = [];
  };

  const arrived = await travelToCell(back, [4, 0], { data, mapId: 1 });
  assert.equal(arrived.kind, "arrived", arrived.detail);
  assert.equal(arrived.mapId, 1);
  assert.deepEqual(arrived.cell, [4, 0]);

  const stuck = new EventMapIO();
  stuck.onWalk = () => {
    stuck.mapId = 578;
    stuck.cell = [1, 0];
    stuck.state = "Event";
    stuck.dialog = true;
    stuck.dialogLines = ["留在事件地图"];
    return { ok: false, reason: "map_changed", index: 1 };
  };
  stuck.onStory = () => {
    stuck.state = "Player";
    stuck.dialog = false;
    stuck.dialogLines = [];
  };

  const blocked = await travelToCell(stuck, [4, 0], { data, mapId: 1 });
  assert.equal(blocked.kind, "blocked");
  assert.equal(blocked.stop.kind, "no-path");
  assert.match(blocked.detail, /没有从 578 到 1 的出口路线/u);
});

void test("途中遇敌打完后被拉进事件地图并开对话，翻完回到世界地图后继续到达", async () => {
  const io = new EventMapIO();
  let fights = 0;
  io.onWalk = (path) => {
    if (io.walkCalls === 1) {
      io.cell = [2, 0];
      io.state = "Battle";
      io.battle = true;
      return { ok: false, reason: "battle", index: 2 };
    }
    const last = path[path.length - 1];
    if (last?.[0] === 5 && last[1] === 0) {
      io.mapId = 191;
      io.cell = [1, 0];
      return { ok: false, reason: "map_changed", index: path.length - 1 };
    }
    return { ok: true, reason: "arrived" };
  };
  io.onStory = () => {
    io.mapId = 1;
    io.cell = [2, 0];
    io.state = "Player";
    io.dialog = false;
    io.dialogLines = [];
  };

  const result = await travelToMap(io, 191, {
    data,
    fight: () => {
      fights += 1;
      io.battle = false;
      io.mapId = 578;
      io.cell = [1, 0];
      io.state = "Event";
      io.dialog = true;
      io.dialogLines = ["战后触发夜营过场"];
      return Promise.resolve({ ok: true, detail: "测试遇敌打赢" });
    },
  });

  assert.equal(result.kind, "arrived", result.detail);
  assert.equal(result.mapId, 191);
  assert.equal(fights, 1);
  assert.equal(io.storyCalls, 1);
});

void test("事件地图剧情中的战斗打输时报 battle-failed", async () => {
  const io = new EventMapIO();
  io.onWalk = () => {
    io.mapId = 578;
    io.cell = [1, 0];
    io.state = "Event";
    io.dialog = true;
    io.dialogLines = ["战前对话"];
    return { ok: false, reason: "map_changed", index: 1 };
  };
  io.onStory = () => {
    io.dialog = false;
    io.dialogLines = [];
    io.state = "Battle";
    io.battle = true;
  };

  const result = await travelToMap(io, 191, {
    data,
    fight: () => Promise.resolve({ ok: false, detail: "测试事件战全灭" }),
  });

  assert.equal(result.kind, "blocked");
  assert.equal(result.stop.kind, "battle-failed");
  assert.match(result.detail, /测试事件战全灭/u);
});

void test("事件地图载入超过 30 秒未结束时报 loading 停止", async () => {
  const io = new EventMapIO();
  io.onWalk = () => {
    io.mapId = 578;
    io.cell = [1, 0];
    io.state = "ChangeMap";
    io.dialog = false;
    return { ok: false, reason: "map_changed", index: 1 };
  };

  const result = await travelToMap(io, 191, { data });

  assert.equal(result.kind, "blocked");
  if (result.stop.kind !== "story") assert.fail("期望 story 停止");
  assert.equal(result.stop.state, "loading");
  assert.match(result.detail, /载入超过 30 秒/u);
  assert.ok(io.now() >= 30_000);
});
