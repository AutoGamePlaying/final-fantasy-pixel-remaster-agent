import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import test from "node:test";
import {
  KeyEvents,
  Watcher,
  describe,
  shorten,
  version,
  WINDOWS,
} from "../../src/io/live/events.ts";
import { Builder } from "../../src/io/live/keylog.ts";
import type { KeyEntry } from "../../src/io/live/keylog.ts";
import type { Json } from "../../src/shared/values.ts";

interface FixtureRecord {
  readonly seq: number;
  readonly t: string;
  readonly type: string;
  readonly map?: number;
  readonly area?: string;
  readonly party?: readonly string[];
  readonly levels?: readonly number[];
  readonly hp?: number;
  readonly chests?: number;
  readonly gil?: number;
  readonly wins?: number;
  readonly escapes?: number;
  readonly battle?: Json;
  readonly [key: string]: unknown;
}

interface EventsFixture {
  readonly description: string;
  readonly records: readonly FixtureRecord[];
}

const fixture = JSON.parse(
  await readFile(join(import.meta.dirname, "..", "fixtures", "io", "events", "runs.json"), "utf8"),
) as EventsFixture;

/** Turn the fixture's compact sample shorthand into the record the bridge would send. */
function fixtureRecord(item: FixtureRecord): Json {
  const { map, area, party, levels, hp, chests, gil, wins, escapes, battle, ...record } = item;
  if (item.type !== "sample" || party === undefined) return record;
  return {
    ...record,
    user: {
      mapId: map ?? null,
      areaText: area ?? null,
      chests: chests ?? 0,
      gil: gil ?? 100,
      wins,
      escapes,
    },
    party: party.map((name, index) => ({
      name,
      lv: levels?.[index] ?? 7,
      hp: hp ?? 50,
    })),
    battle: battle ?? { active: false },
  };
}

function texts(events: KeyEvents, type: string): string[] {
  return events.entries.filter((entry) => entry.type === type).map((entry) => entry.text);
}

void test("the fixture covers the record types the events layer handles", () => {
  const events = new KeyEvents(() => at(30));
  for (const item of fixture.records) events.feed(fixtureRecord(item), false);

  assert.deepEqual(texts(events, "run"), ["开始:测试作品 1.0.0,桥插件 1.2.3"]);
  assert.deepEqual(texts(events, "place"), [
    "首次到达「测试村」",
    "首次到达「测试洞窟」",
    "首次到达「测试平原」",
  ]);
  assert.deepEqual(texts(events, "party"), ["角色丁 离队", "角色丁 入队"]);
  assert.deepEqual(texts(events, "story"), ["角色甲:台词一 …… 角色乙:台词二", "角色丙:新台词"]);
  assert.deepEqual(texts(events, "chest"), ["地图 12:测试道具"]);
  assert.deepEqual(texts(events, "bossfight"), ["开始:「测试首领」", "开始:「测试首领」"]);
  assert.deepEqual(texts(events, "level"), ["角色甲 7→8、角色乙 7→8"]);
  assert.deepEqual(texts(events, "boss"), ["击败「测试首领」"]);
  assert.deepEqual(texts(events, "defeat"), ["全灭:「测试首领」"]);
  assert.deepEqual(texts(events, "save"), ["存档到 20 号位"]);
  assert.deepEqual(texts(events, "bestiary"), ["新增怪物 #3"]);
  assert.deepEqual(events.enemies.get(12), new Set(["测试首领"]));
  assert.deepEqual(events.books, new Map([["测试首领", 7]]));
});

type Body = Record<string, unknown>;

function rec(seq: number, sec: number, type: string, body: Body = {}): Json {
  const minute = Math.floor(sec / 60);
  const second = sec % 60;
  return {
    seq,
    t: `2026-10-20T12:${String(minute).padStart(2, "0")}:${String(second).padStart(2, "0")}Z`,
    type,
    ...body,
  };
}

function sample(
  seq: number,
  sec: number,
  options: {
    names?: readonly string[];
    hp?: number;
    battle?: Json;
    mapId?: number;
    wins?: number;
    escapes?: number;
  } = {},
): Json {
  const names = options.names ?? ["角色甲", "角色乙", "角色丙", "角色丁"];
  const party = names.map((name) => ({ name, lv: 7, hp: options.hp ?? 50 }));
  const user = {
    mapId: options.mapId ?? 101,
    areaText: "测试村",
    gil: 100,
    wins: options.wins,
    escapes: options.escapes,
  };
  return rec(seq, sec, "sample", {
    user,
    party,
    battle: options.battle ?? { active: false },
  });
}

function line(seq: number, sec: number, scene: string, speaker: string, text: string): Json {
  return rec(seq, sec, "dialog.play", {
    ids: [`${scene}_a_01`],
    speaker,
    lines: [text],
  });
}

function entries(records: readonly Json[]): [string, string, string][] {
  const builder = new Builder("r");
  for (const record of records) builder.feed(record);
  return builder.entries.map((entry) => [entry.type, entry.text, entry.progress]);
}

function at(minute: number): Date {
  return new Date(`2026-10-20T20:${String(minute).padStart(2, "0")}:00+08:00`);
}

void test("who leaves and joins the party", () => {
  const got = entries([
    sample(1, 0, { names: [] }), // title screen: no party yet, no entry
    sample(2, 1),
    sample(3, 2, { names: ["角色甲", "角色乙", "角色丙"] }), // 10-20: a member left on entering a town
    sample(4, 3, { names: [] }), // loading a save: not a change
    sample(5, 4),
  ]);
  assert.deepEqual(
    got.filter((entry) => entry[0] === "party"),
    [
      ["party", "角色丁 离队", "队伍 3 人"],
      ["party", "角色丁 入队", "队伍 4 人"],
    ],
  );
});

void test("story lines gather into one entry per scene", () => {
  const got = entries([
    line(1, 0, "E9001_00_001", "角色乙", "台词一"),
    line(2, 3, "E9001_00_001", "测试王", "角色乙，你要保护城堡。"),
    line(3, 6, "E9001_00_001", "", "台词三"),
    line(4, 9, "E9002_00_001", "角色甲", "另一句"),
    line(5, 300, "E9002_00_001", "角色甲", "另一句"), // the scene again, minutes later
    rec(6, 301, "dialog.play", {
      ids: ["N9001_a_01"],
      speaker: "路人",
      lines: ["问候"],
    }),
  ]);
  assert.deepEqual(got, [
    ["story", "角色乙:台词一 …… 台词三", "3 句"],
    ["story", "角色甲:另一句", "1 句"],
    ["story", "角色甲:另一句", "1 句"],
  ]);
});

void test("boss start win and defeat from the game counters", () => {
  const fight = { active: true, boss: true, enemies: [{ name: "测试首领" }] };
  const goblin = { active: true, enemies: [{ name: "测试小怪" }] };
  const got = entries([
    sample(1, 0, { wins: 20, escapes: 0 }),
    sample(2, 1, { battle: fight, wins: 20, escapes: 0 }),
    sample(3, 2, { battle: fight, wins: 20, escapes: 0 }),
    sample(4, 3, { wins: 21, escapes: 0 }), // won
    sample(5, 4, { battle: fight, wins: 21, escapes: 0 }),
    sample(6, 5, { hp: 0, wins: 21, escapes: 0 }), // everyone down: lost
    sample(7, 6, { battle: goblin, wins: 21, escapes: 0 }),
    sample(8, 7, { wins: 21, escapes: 1 }), // fled a regular battle: no entry
  ]);
  assert.deepEqual(
    got
      .filter((entry) => ["bossfight", "boss", "defeat"].includes(entry[0]))
      .map((entry) => entry.slice(0, 2)),
    [
      ["bossfight", "开始:「测试首领」"],
      ["boss", "击败「测试首领」"],
      ["bossfight", "开始:「测试首领」"],
      ["defeat", "全灭:「测试首领」"],
    ],
  );
});

void test("shorten keeps the first and last lines", () => {
  const lines = [
    "甲".repeat(10),
    "乙".repeat(10),
    "丙".repeat(10),
    "丁".repeat(10),
    "戊".repeat(10),
  ];
  assert.equal(shorten(lines, 100), lines.join(" / "));
  assert.equal(
    shorten(lines, 30),
    `${"甲".repeat(10)} / ${"乙".repeat(10)} / …… / ${"戊".repeat(10)}`,
  );
  assert.equal(shorten(["长".repeat(50)], 20), `${"长".repeat(20)} / ……`);
});

void test("seed then stream without doubles and a restart starts a new run", () => {
  const hello = rec(1, 0, "hello", {
    product: "测试作品",
    gameVersion: "1.0.0",
    plugin: "0.5.2",
  });
  const events = new KeyEvents(() => at(30));
  for (const record of [
    hello,
    sample(2, 1),
    sample(3, 2, { names: ["角色甲", "角色乙", "角色丙"] }),
  ]) {
    events.feed(record, false);
  }
  // The stream resends the hello and may overlap what the file held.
  for (const record of [
    hello,
    sample(3, 2, { names: ["角色甲", "角色乙", "角色丙"] }),
    sample(4, 3),
  ]) {
    events.feed(record);
  }
  assert.deepEqual(
    events.entries.filter((entry) => entry.type === "party").map((entry) => entry.text),
    ["角色丁 离队", "角色丁 入队"],
  );
  const restarted = rec(1, 600, "hello", {
    product: "测试作品",
    gameVersion: "1.0.0",
    plugin: "0.5.2",
  });
  events.feed(restarted);
  events.feed(sample(2, 601)); // seq starts again at 1 in the new run
  assert.equal(events.entries.filter((entry) => entry.type === "run").length, 2);
  assert.notEqual(events.liveSample(), null);
});

void test("windows per layer and news since the last read", () => {
  let now = at(30);
  const events = new KeyEvents(() => now);
  events.feed(
    rec(1, 0, "hello", {
      product: "测试作品",
      gameVersion: "1.0.0",
      plugin: "0.5.2",
    }),
  );
  events.feed(rec(2, 0, "save.write", { slot: 20, result: "Success" })); // 20:00 local
  events.feed(sample(3, 1500)); // 20:25
  events.feed(sample(4, 1501, { names: ["角色甲", "角色乙", "角色丙"] }));
  const strategy = events.window(1);
  const tactics = events.window(2);
  assert.ok(strategy.includes("存档到 20 号位") && strategy.includes("角色丁 离队"));
  assert.ok(!tactics.includes("存档") && tactics.includes("角色丁 离队"));
  assert.equal(events.news(), ""); // the window was read: nothing new
  events.feed(line(5, 1502, "E9003_00_001", "角色甲", "角色丁去哪了？"));
  assert.equal(events.news(), "20:25 剧情 角色甲:角色丁去哪了？(1 句)");
  events.feed(line(6, 1503, "E9003_00_001", "角色丙", "去商店看看。"));
  assert.ok(events.news().includes("去商店看看")); // the scene grew
  assert.equal(events.news(), "");
  now = at(59);
  assert.equal(events.window(2), "");
});

void test("minutes since the last save", () => {
  const events = new KeyEvents(() => at(30));
  events.feed(
    rec(1, 0, "hello", {
      product: "测试作品",
      gameVersion: "1.0.0",
      plugin: "0.6.4",
    }),
  );
  assert.equal(events.lastSaveMinutes(), null);
  events.feed(rec(2, 600, "save.write", { slot: 20, result: "Success" })); // 20:10 local
  assert.equal(events.lastSaveMinutes(), 20);
});

void test("purchases told by the tools stay in the windows", () => {
  const events = new KeyEvents(() => at(30));
  events.note("buy", "买了「测试魔法」×1,花了 300");
  assert.ok(events.window(1).includes("20:30 购买 买了「测试魔法」×1,花了 300"));
  assert.ok(events.window(2).includes("购买"));
  events.note("buy", "买了「<IC_BMGC>测试冰」×1");
  assert.ok(events.window(1).includes("买了「测试冰」×1"));
});

void test("monsters met are kept per map", () => {
  const events = new KeyEvents(() => at(30));
  events.feed(
    rec(1, 0, "hello", {
      product: "测试作品",
      gameVersion: "1.0.0",
      plugin: "0.6.8",
    }),
  );
  const fight = { active: true, enemies: [{ name: "测试魔物" }] };
  events.feed(sample(2, 1, { battle: fight, mapId: 102 }));
  assert.deepEqual(events.enemies.get(102), new Set(["测试魔物"]));
});

void test("bestiary numbers only from bridges that send the shown ones", () => {
  const events = new KeyEvents(() => at(30));
  const fight: Json = {
    active: true,
    enemies: [{ name: "测试士兵", book: 7 }],
  };
  events.feed(
    rec(1, 0, "hello", {
      product: "测试作品",
      gameVersion: "1.0.0",
      plugin: "0.6.9",
    }),
    false,
  );
  events.feed(sample(2, 1, { battle: fight, mapId: 103 }), false);
  assert.equal(events.books.size, 0); // an entry id from an old bridge
  events.feed(
    rec(1, 60, "hello", {
      product: "测试作品",
      gameVersion: "1.0.0",
      plugin: "0.7.2",
    }),
  );
  const enemies = fight.enemies as { book: number }[];
  const first = enemies[0];
  if (first) first.book = 8;
  events.feed(sample(2, 61, { battle: fight, mapId: 103 }));
  assert.deepEqual(events.books, new Map([["测试士兵", 8]]));
});

void test("version compares like a tuple", () => {
  assert.deepEqual(version("0.7.2"), [0, 7, 2]);
  assert.deepEqual(version("bad"), [0]);
  assert.deepEqual(WINDOWS[1].minutes, 240);
});

void test("watcher reconnects after a dropped stream until the signal aborts", async () => {
  const hello = rec(1, 0, "hello", {
    product: "测试作品",
    gameVersion: "1.0.0",
    plugin: "0.7.2",
  });
  const events = new KeyEvents(() => at(30));
  const controller = new AbortController();
  let attempts = 0;
  const stream = async function* (signal: AbortSignal): AsyncIterable<Json> {
    await Promise.resolve();
    attempts += 1;
    if (attempts === 1) {
      yield hello;
      throw new Error("连接断开");
    }
    yield sample(2, 61);
    controller.abort(signal.reason);
  };
  const watcher = new Watcher(stream, events, 0.01);
  await watcher.run(controller.signal);
  assert.equal(attempts, 2);
  assert.equal(events.entries.filter((entry) => entry.type === "run").length, 1);
  assert.equal(events.entries.filter((entry) => entry.type === "place").length, 1);
});

void test("describe keeps story lines short and progress in parentheses", () => {
  const entries_: KeyEntry[] = [
    {
      ts: "2026-10-20T20:25:00+08:00",
      run: "",
      seq: null,
      key: true,
      type: "story",
      text: "x",
      progress: "1 句",
      data: { scene: "E1", lines: ["甲".repeat(20), "乙".repeat(20)] },
    },
  ];
  assert.equal(
    describe(entries_, 20),
    "20:25 剧情 甲甲甲甲甲甲甲甲甲甲甲甲甲甲甲甲甲甲甲甲 / ……(1 句)",
  );
});

void test("the activity listener sees new and grown entries without changing news()", () => {
  const plain = new KeyEvents(() => at(30));
  const listened = new KeyEvents(() => at(30));
  const seen: string[] = [];
  listened.onEntry((entry) => seen.push(`${entry.type}:${entry.text}`));
  const records: Json[] = [
    rec(1, 0, "hello", {
      product: "测试作品",
      gameVersion: "1.0.0",
      plugin: "0.7.2",
    }),
    sample(2, 1),
    sample(3, 2, { names: ["角色甲", "角色乙", "角色丙"] }),
    line(4, 1502, "E9003_00_001", "角色甲", "角色丁去哪了？"),
    line(5, 1503, "E9003_00_001", "角色丙", "去商店看看。"),
  ];
  const plainNews: string[] = [];
  const listenedNews: string[] = [];
  for (const record of records) {
    plain.feed(record);
    listened.feed(record);
    plainNews.push(plain.news());
    listenedNews.push(listened.news());
  }
  assert.deepEqual(listenedNews, plainNews);
  assert.ok(seen.includes("party:角色丁 离队"));
  assert.ok(seen.some((entry) => entry.startsWith("story:角色甲:角色丁去哪了？")));
  assert.ok(seen.some((entry) => entry.includes("去商店看看。")));
});

void test("the watcher reports a link change once and never twice for the same state", async () => {
  const hello = rec(1, 0, "hello", {
    product: "测试作品",
    gameVersion: "1.0.0",
    plugin: "0.7.2",
  });
  const events = new KeyEvents(() => at(30));
  const controller = new AbortController();
  const statuses: boolean[] = [];
  let attempts = 0;
  const stream = async function* (signal: AbortSignal): AsyncIterable<Json> {
    await Promise.resolve();
    attempts += 1;
    if (attempts === 1) {
      yield hello;
      throw new Error("连接断开");
    }
    if (attempts === 2) throw new Error("还是断开");
    controller.abort(signal.reason);
  };
  const watcher = new Watcher(stream, events, 0.01, (status) => statuses.push(status.up));
  await watcher.run(controller.signal);
  assert.deepEqual(statuses, [true, false]);
  assert.equal(watcher.connected, false);
  assert.equal(watcher.error, "还是断开");
});
