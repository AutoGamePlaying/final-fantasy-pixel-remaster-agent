import assert from "node:assert/strict";
import test from "node:test";
import {
  buildFlagGraph,
  evaluatePath,
  eventsSettingFlag,
  findEvents,
  queryEvents,
  triggerableEvents,
} from "../../../src/data/script/index.ts";
import { BINDING_SCRIPT_NAMES, bindingMaps, bindingScripts } from "./helpers.ts";

async function graph() {
  return buildFlagGraph(await bindingMaps(), await bindingScripts(), BINDING_SCRIPT_NAMES);
}

void test("写旗标与读条件的节点之间生成依赖边", async () => {
  const built = await graph();
  const writer = findEvents(built, { mapId: 90010, scriptName: "sc_e_first" })[0];
  const reader = findEvents(built, { mapId: 90010, scriptName: "sc_e_second" })[0];
  assert.ok(writer);
  assert.ok(reader);
  assert.deepEqual(
    writer.writes.map((write) => `${write.flag}[${write.index}]=${write.value}`),
    ["ScenarioFlag1[20]=true"],
  );
  assert.equal(evaluatePath(reader.availability, { "ScenarioFlag1[20]": 1 }), "true");
  const edge = built.edges.find(
    (candidate) => candidate.fromEventId === writer.id && candidate.toEventId === reader.id,
  );
  assert.ok(edge);
  assert.equal(edge.flag, "ScenarioFlag1");
  assert.equal(edge.index, 20);
  assert.equal(edge.readKind, "availability");
});

void test("战斗接续和 ChangeScript 链的效果归到发起事件", async () => {
  const built = await graph();
  const battle = findEvents(built, { mapId: 90010, scriptName: "sc_e_battle" })[0];
  const change = findEvents(built, { mapId: 90010, scriptName: "sc_e_change" })[0];
  assert.ok(battle);
  assert.ok(change);
  const battleWrite = battle.writes.find((write) => write.index === 22);
  assert.ok(battleWrite);
  assert.equal(battleWrite.flag, "ScenarioFlag1");
  assert.equal(battleWrite.afterBattle, true);
  assert.equal(
    change.writes.some((write) => write.index === 23),
    true,
  );
  assert.equal(change.objectKind, "exit");
});

void test("按当前旗标列出可触发事件，按目标旗标列出生产者", async () => {
  const built = await graph();
  const available = triggerableEvents(built, { "ScenarioFlag1[20]": 1 });
  assert.equal(
    available.some((result) => result.node.scriptName === "sc_e_second"),
    true,
  );
  assert.equal(
    triggerableEvents(built, { "ScenarioFlag1[20]": 0 }).some(
      (result) => result.node.scriptName === "sc_e_second",
    ),
    false,
  );
  const producers = eventsSettingFlag(built, "ScenarioFlag1", 22);
  assert.equal(producers.length, 1);
  assert.equal(producers[0]?.scriptName, "sc_e_battle");
  const result = queryEvents(built, { "ScenarioFlag1[20]": 1 }).find(
    (candidate) => candidate.node.scriptName === "sc_e_battle",
  );
  const write = result?.effects.find((effect) => effect.effect.kind === "flag-write");
  assert.equal(write?.reachable, "true");
});

void test("同名脚本歧义作为图问题保留，不生成假节点", async () => {
  const built = await graph();
  assert.equal(
    built.nodes.some((node) => node.mapId === 90020),
    false,
  );
  assert.equal(
    built.issues.some((issue) => issue.mapId === 90020 && issue.kind === "ambiguous-script"),
    true,
  );
});
