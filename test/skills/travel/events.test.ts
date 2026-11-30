import assert from "node:assert/strict";
import test from "node:test";
import type { EntityConditions, GameData, MapEvent } from "../../../src/data/index.ts";
import type { NavigateInterrupted } from "../../../src/skills/move/index.ts";
import { travelToMap, type TravelWalk } from "../../../src/skills/travel/index.ts";
import { attributeCellEvents } from "../../../src/skills/travel/events.ts";
import { travelGameData } from "../../fixtures/skills/travel/maps.ts";
import { travelPilot } from "../../fixtures/skills/travel/fake-world.ts";

const CELL: readonly [number, number] = [0, 0];

function cellEvent(
  name: string,
  file: string,
  entityId: number,
  condition: EntityConditions,
): MapEvent {
  return {
    mapId: 30,
    file,
    name,
    cell: [...CELL],
    rect: { x1: CELL[0], y1: CELL[1], x2: CELL[0], y2: CELL[1] },
    scriptId: 1,
    objectType: 2,
    entityId,
    solid: null,
    encounterGroupId: null,
    monsterIds: null,
    layer: file,
    condition,
    inline: false,
  };
}

const OFF = cellEvent("sc_e_a:甲", "ev_a.json", 8, [{ flag: "ScenarioFlag1", index: 7, value: 0 }]);
const ON = cellEvent("sc_e_b:乙", "ev_b.json", 7, [{ flag: "ScenarioFlag1", index: 7, value: 1 }]);
const OTHER = cellEvent("sc_e_c:丙", "ev_c.json", 14, [
  { flag: "ScenarioFlag1", index: 8, value: 1 },
]);
const UNREADABLE = cellEvent("sc_e_d:丁", "ev_d.json", 17, [
  { flag: "ScenarioFlag1", index: 99, value: 1 },
]);

function dataWith(events: readonly MapEvent[]): GameData {
  const base = travelGameData();
  return { ...base, events: [...base.events, ...events] };
}

function interrupted(cell: readonly [number, number] = CELL): NavigateInterrupted {
  return {
    kind: "interrupted",
    goal: [...CELL],
    mapId: 30,
    cell: [...cell],
    detail: "剧情打断",
    stop: "story",
    tally: { plans: 1, turns: 1, elapsedMs: 0, carries: 0, storyStops: 1 },
    events: [{ kind: "story", cell: [...cell], stop: "story" }],
  };
}

function interruptedWalk(): TravelWalk {
  return () => Promise.resolve(interrupted());
}

function scenarioFlags(flags: Record<string, number>): {
  ok: true;
  scenarioflags: { ready: true; flags: Record<string, number>; total: number };
} {
  return {
    ok: true,
    scenarioflags: { ready: true, flags, total: Object.keys(flags).length },
  };
}

void test("event attribution keeps only the event whose live condition holds", () => {
  const attribution = attributeCellEvents([OFF, ON, OTHER], {
    "ScenarioFlag1[7]": 1,
    "ScenarioFlag1[8]": 0,
  });
  assert.equal(attribution.candidates.length, 1);
  assert.equal(attribution.candidates[0]?.event.name, "sc_e_b:乙");
  assert.equal(attribution.excluded, 2);
  assert.match(attribution.text ?? "", /触发了事件 sc_e_b:乙/u);
  assert.doesNotMatch(attribution.text ?? "", /sc_e_a|sc_e_c/u);
});

void test("event attribution lists a definitely-true event before an unreadable one", () => {
  const attribution = attributeCellEvents([UNREADABLE, OFF, ON], { "ScenarioFlag1[7]": 1 });
  assert.deepEqual(
    attribution.candidates.map((candidate) => [candidate.event.name, candidate.truth]),
    [
      ["sc_e_b:乙", "true"],
      ["sc_e_d:丁", "unknown"],
    ],
  );
  assert.match(attribution.text ?? "", /2 个候选事件/u);
  assert.ok(
    (attribution.text ?? "").indexOf("sc_e_b:乙") < (attribution.text ?? "").indexOf("sc_e_d:丁"),
  );
});

void test("event attribution lists every event whose live condition holds", () => {
  const attribution = attributeCellEvents([ON, OTHER], {
    "ScenarioFlag1[7]": 1,
    "ScenarioFlag1[8]": 1,
  });
  assert.equal(attribution.candidates.length, 2);
  assert.match(attribution.text ?? "", /有 2 个事件条件都成立/u);
  assert.match(attribution.text ?? "", /sc_e_b:乙/u);
  assert.match(attribution.text ?? "", /sc_e_c:丙/u);
});

void test("event attribution calls a single unreadable candidate possible, not fired", () => {
  const attribution = attributeCellEvents([UNREADABLE], {});
  assert.equal(attribution.candidates.length, 1);
  assert.match(attribution.text ?? "", /可能是事件 sc_e_d:丁/u);
  assert.match(attribution.text ?? "", /条件读不到/u);
});

void test("event attribution reports no candidate when every live condition is false", () => {
  const attribution = attributeCellEvents([OFF, OTHER], {
    "ScenarioFlag1[7]": 1,
    "ScenarioFlag1[8]": 0,
  });
  assert.deepEqual(attribution.candidates, []);
  assert.equal(attribution.text, null);
  assert.equal(attribution.excluded, 2);
});

void test("travel names the one event whose live condition holds on a multi-event cell", async () => {
  const script = travelPilot(
    { map: 30, cell: [0, 0], moveState: "", ready: true, vehicles: [] },
    new Map(),
  );
  script.pilot.onQuery(
    "scenarioflags",
    scenarioFlags({ "ScenarioFlag1[7]": 1, "ScenarioFlag1[8]": 0 }),
  );

  const result = await travelToMap(script.pilot, 31, {
    data: dataWith([OFF, ON, OTHER]),
    walk: interruptedWalk(),
  });

  assert.equal(result.kind, "blocked");
  assert.match(result.detail, /路上 \(0, 0\) 触发了事件 sc_e_b:乙/u);
  assert.doesNotMatch(result.detail, /sc_e_a|sc_e_c/u);
});

void test("travel lists the cell's events when live flags cannot be read", async () => {
  const script = travelPilot(
    { map: 30, cell: [0, 0], moveState: "", ready: true, vehicles: [] },
    new Map(),
  );
  script.pilot.onQuery("scenarioflags", { ok: false, error: "旧版桥插件不支持" });

  const result = await travelToMap(script.pilot, 31, {
    data: dataWith([OFF, ON]),
    walk: interruptedWalk(),
  });

  assert.equal(result.kind, "blocked");
  assert.match(result.detail, /2 个候选事件/u);
  assert.match(result.detail, /条件读不到/u);
  assert.match(result.detail, /读 scenarioflags 失败/u);
});

void test("travel says the cell's event conditions all fail instead of naming one", async () => {
  const script = travelPilot(
    { map: 30, cell: [0, 0], moveState: "", ready: true, vehicles: [] },
    new Map(),
  );
  script.pilot.onQuery(
    "scenarioflags",
    scenarioFlags({ "ScenarioFlag1[7]": 1, "ScenarioFlag1[8]": 0 }),
  );

  const result = await travelToMap(script.pilot, 31, {
    data: dataWith([OFF, OTHER]),
    walk: interruptedWalk(),
  });

  assert.equal(result.kind, "blocked");
  assert.match(result.detail, /\(0, 0\) 这一格的事件条件都不成立，可能是别的原因打断/u);
  assert.doesNotMatch(result.detail, /sc_e_a|sc_e_c/u);
});
