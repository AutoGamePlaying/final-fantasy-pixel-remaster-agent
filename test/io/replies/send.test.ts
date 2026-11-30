import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { test } from "node:test";
import { parseCells } from "../../../src/io/replies/cells.ts";
import { parseCollision } from "../../../src/io/replies/collision.ts";
import { parseEntities } from "../../../src/io/replies/entities.ts";
import { parseActionResult, parseKeys } from "../../../src/io/replies/keys.ts";
import { parsePos } from "../../../src/io/replies/pos.ts";
import { parseRoute } from "../../../src/io/replies/route.ts";
import { parseStatus } from "../../../src/io/replies/status.ts";
import { parseStory } from "../../../src/io/replies/story.ts";
import { parseWalkResult } from "../../../src/io/replies/walkpath.ts";

interface SendFixture {
  readonly full: Readonly<Record<string, unknown>>;
  readonly missing: Readonly<Record<string, unknown>>;
}

const fixture = JSON.parse(
  await readFile(
    join(import.meta.dirname, "..", "..", "fixtures", "io", "replies", "send.json"),
    "utf8",
  ),
) as SendFixture;

function full(name: string): unknown {
  return fixture.full[name];
}

function missing(name: string): unknown {
  return fixture.missing[name];
}

void test("pos keeps the map, cell, flags and FF5 timer", () => {
  const pos = parsePos(full("pos"));
  assert.equal(pos.map, 101);
  assert.equal(pos.area, 7);
  assert.equal(pos.areaType, 1);
  assert.equal(pos.areaText, "测试村");
  assert.equal(pos.state, "Player");
  assert.deepEqual(pos.cell, [12, 8]);
  assert.equal(pos.dir, "Down");
  assert.equal(pos.moving, false);
  assert.equal(pos.dialog, false);
  assert.equal(pos.battle, false);
  assert.equal(pos.saves, 4);
  assert.deepEqual(pos.timer, { active: true, seconds: 71.5, paused: false });
});

void test("pos missing fields become null or false", () => {
  const pos = parsePos(missing("pos"));
  assert.equal(pos.map, null);
  assert.equal(pos.state, null);
  assert.equal(pos.cell, null);
  assert.equal(pos.timer, null);
  assert.equal(pos.moving, false);
  assert.equal(pos.saves, null);
});

void test("collision keeps every layer's rows and the search layer", () => {
  const collision = parseCollision(full("collision"));
  assert.equal(collision.name, "测试碰撞");
  assert.equal(collision.searchLayer, 1);
  assert.deepEqual(collision.playerCell, [12, 8]);
  assert.equal(collision.layers.length, 2);
  assert.deepEqual(collision.layers[0], { name: "Ground", rows: ["0000", "0110", "0000"] });
  const upper = collision.layers[1];
  assert.ok(upper);
  assert.deepEqual(upper.rows, ["3333", "3003", "3333"]);
});

void test("collision with no layers is empty, not an error", () => {
  const collision = parseCollision(missing("collision"));
  assert.deepEqual(collision.layers, []);
  assert.equal(collision.name, null);
  assert.equal(collision.playerCell, null);
});

void test("entities keep chest, event, layer and landing fields", () => {
  const entities = parseEntities(full("entities"));
  assert.equal(entities.total, 4);
  assert.equal(entities.entities.length, 4);
  const event = entities.entities[0];
  assert.ok(event);
  assert.equal(event.kind, "Event");
  assert.equal(event.script, 9);
  assert.equal(event.linkObjectId, 44);
  assert.equal(event.switchSeconds, 2.5);
  assert.deepEqual(event.gimmickArea, { x: 10, y: 7, width: 2, height: 1 });
  const chest = entities.entities[1];
  assert.ok(chest);
  assert.equal(chest.content, 77);
  assert.equal(chest.opened, false);
  assert.equal(chest.contentName, "测试剑");
  assert.equal(chest.hidden, false);
  const toLayer = entities.entities[2];
  assert.ok(toLayer);
  assert.equal(toLayer.layer, 2);
  const landing = entities.entities[3];
  assert.ok(landing);
  assert.deepEqual(landing.tile, [9, 9]);
});

void test("entities missing total/list are empty and an unreadable active stays null", () => {
  const entities = parseEntities(missing("entities"));
  assert.equal(entities.total, null);
  assert.deepEqual(entities.entities, []);
  const only = parseEntities({ ok: true, entities: { entities: [{ kind: "Npc" }] } });
  const npc = only.entities[0];
  assert.ok(npc);
  assert.equal(npc.active, null);
});

void test("cells keep the window centre and a null attribute as null", () => {
  const cells = parseCells(full("cells"));
  assert.deepEqual(cells.center, [12, 8]);
  assert.deepEqual(cells.at, [11, 8]);
  assert.deepEqual(cells.origin, [10, 7]);
  assert.deepEqual(cells.attr, [
    [0, 1, 2],
    [3, null, 5],
  ]);
});

void test("cells missing all fields is an empty window", () => {
  const cells = parseCells(missing("cells"));
  assert.equal(cells.center, null);
  assert.deepEqual(cells.attr, []);
});

void test("walkpath keeps the stop reason, index, next cell and position", () => {
  const result = parseWalkResult(full("walkpath"));
  assert.equal(result.ok, false);
  assert.equal(result.reason, "blocked");
  assert.equal(result.index, 2);
  assert.equal(result.steps, 1);
  assert.deepEqual(result.next, [13, 8]);
  assert.ok(result.pos);
  assert.equal(result.pos.map, 101);
  assert.deepEqual(result.pos.cell, [12, 8]);
});

void test("walk and wait share the walk result type", () => {
  const walk = parseWalkResult(full("walk"));
  assert.equal(walk.ok, true);
  assert.equal(walk.steps, 3);
  assert.ok(walk.pos);
  assert.equal(walk.pos.state, "Player");
  const wait = parseWalkResult(full("wait"));
  assert.equal(wait.ok, true);
  assert.ok(wait.pos);
  assert.equal(wait.pos.dialog, true);
  assert.equal(wait.reason, null);
});

void test("walkpath missing fields become null and pos defaults", () => {
  const result = parseWalkResult(missing("walkpath"));
  assert.equal(result.ok, false);
  assert.equal(result.reason, null);
  assert.equal(result.index, null);
  assert.equal(result.pos, null);
});

void test("keys keeps sent and via; hold and stop only ok", () => {
  assert.deepEqual(parseKeys(full("keys")), {
    ok: true,
    sent: 3,
    via: "game",
    error: null,
  });
  assert.deepEqual(parseActionResult(full("hold"), "按住按键"), { ok: true, error: null });
  assert.deepEqual(parseActionResult(full("stop"), "停止按键"), { ok: true, error: null });
  assert.deepEqual(parseKeys(missing("keys")), { ok: false, sent: null, via: null, error: null });
});

void test("story keeps pages and the choice that stopped it", () => {
  const story = parseStory(full("story"));
  assert.equal(story.ok, true);
  assert.equal(story.stop, "choice");
  assert.equal(story.kind, "select");
  assert.deepEqual(story.options, ["是", "否"]);
  assert.equal(story.pages, 5);
  assert.equal(story.map, 101);
  assert.deepEqual(story.cell, [12, 8]);
  assert.equal(parseStory(missing("story")).pages, 0);
});

void test("route keeps the cells and which search was used", () => {
  const route = parseRoute(full("route"));
  assert.deepEqual(route.from, [12, 8]);
  assert.deepEqual(route.cells, [
    [12, 8],
    [12, 9],
    [13, 9],
  ]);
  assert.equal(route.tries.used, "theirs");
  const empty = parseRoute(missing("route"));
  assert.deepEqual(empty.cells, []);
  assert.equal(empty.tries.used, null);
});

void test("status says whether keys can reach the game", () => {
  const status = parseStatus(full("status"));
  assert.equal(status.ok, true);
  assert.equal(status.focused, true);
  assert.equal(status.locked, false);
  assert.equal(status.gameButtons, true);
  assert.equal(status.foreground, "测试窗口");
  assert.equal(parseStatus(missing("status")).gameButtons, false);
});

void test("a bridge error is thrown with its Chinese reason", () => {
  assert.throws(() => parsePos({ ok: false, error: "桥插件忙" }), /查位置失败:桥插件忙/);
});

void test("a wrong field type names the call and the field", () => {
  assert.throws(() => parsePos({ ok: true, pos: { map: {} } }), /查位置失败:pos\.map 不是数字/);
  assert.throws(
    () => parseCollision({ ok: true, collision: { layers: "x" } }),
    /查碰撞失败:collision\.layers 不是数组/,
  );
  assert.throws(
    () => parseEntities({ ok: true, entities: { total: "x" } }),
    /查实体失败:entities\.total 不是数字/,
  );
  assert.throws(
    () => parseCells({ ok: true, cells: { attr: "x" } }),
    /查地形失败:cells\.attr 不是数组/,
  );
  assert.throws(() => parseWalkResult({ ok: true, steps: {} }), /走路失败:steps 不是数字/);
  assert.throws(() => parseWalkResult({ ok: "yes" }), /走路失败:ok 不是布尔值/);
  assert.throws(() => parseKeys({ ok: true, sent: {} }), /按键失败:sent 不是数字/);
  assert.throws(() => parseActionResult({ ok: "yes" }, "按住按键"), /按住按键失败:ok 不是布尔值/);
  assert.throws(() => parseStory({ ok: true, pages: {} }), /翻剧情失败:pages 不是数字/);
  assert.throws(
    () => parseRoute({ ok: true, route: { cells: "x" } }),
    /查路线失败:route\.cells 不是数组/,
  );
  assert.throws(
    () => parseStatus({ ok: true, focused: "yes" }),
    /查按键状态失败:focused 不是布尔值/,
  );
});
