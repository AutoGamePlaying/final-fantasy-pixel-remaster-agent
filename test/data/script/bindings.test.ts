import assert from "node:assert/strict";
import test from "node:test";
import { bindMapScripts, evaluatePath, type MapBinding } from "../../../src/data/script/index.ts";
import { BINDING_SCRIPT_NAMES, bindingMaps, bindingScripts } from "./helpers.ts";

async function bindings(): Promise<readonly MapBinding[]> {
  return bindMapScripts(await bindingMaps(), await bindingScripts(), BINDING_SCRIPT_NAMES).maps;
}

function mapBinding(maps: readonly MapBinding[], id: number): MapBinding {
  const binding = maps.find((candidate) => candidate.map.id === id);
  if (!binding) throw new Error(`测试地图 ${id} 未绑定`);
  return binding;
}

void test("同名脚本按对象所在的地图包和子图解析", async () => {
  const maps = await bindings();
  const first = mapBinding(maps, 90010);
  const second = mapBinding(maps, 90011);
  const eventA = first.objects.find(
    (object) => object.objectKind === "event" && object.scriptId === 5,
  );
  const eventB = second.objects.find((object) => object.scriptId === 5);
  assert.equal(eventA?.resolved.file.location, "Res/Map/Map_90010/Map_90010/sc_e_dup.json");
  assert.equal(eventB?.resolved.file.location, "Res/Map/Map_90010/Map_90010_1/sc_e_dup.json");
});

void test("同一子图内同名脚本有歧义时报告问题且不猜第一份", async () => {
  const reports = await bindings();
  const ambiguous = mapBinding(reports, 90020);
  assert.equal(ambiguous.objects.length, 0);
  const issue = ambiguous.issues.find((candidate) => candidate.kind === "ambiguous-script");
  assert.ok(issue);
  assert.equal(issue.scriptName, "sc_e_dup");
  assert.equal(issue.candidates.length, 2);
});

void test("事件层与对象条件合成为可触发条件，事件出口标成出口对象", async () => {
  const report = mapBinding(await bindings(), 90010);
  assert.ok(report.mainScript);
  const layer = report.layers.find((candidate) => candidate.layer === "ev_spec");
  assert.ok(layer);
  assert.equal(evaluatePath(layer.path, { "ScenarioFlag1[10]": 0 }), "true");
  assert.equal(evaluatePath(layer.path, { "ScenarioFlag1[10]": 1 }), "false");
  const layered = report.objects.find((object) => object.scriptName === "sc_e_layer");
  assert.ok(layered);
  assert.equal(layered.objectKind, "npc");
  assert.equal(report.objects.filter((object) => object.scriptName === "sc_e_layer").length, 1);
  assert.equal(evaluatePath(layered.availability, { "ScenarioFlag1[10]": 0 }), "true");
  assert.equal(evaluatePath(layered.availability, { "ScenarioFlag1[10]": 1 }), "false");
  const conditioned = report.objects.find((object) => object.scriptName === "sc_e_second");
  assert.ok(conditioned);
  assert.equal(evaluatePath(conditioned.availability, { "ScenarioFlag1[20]": 1 }), "true");
  assert.equal(evaluatePath(conditioned.availability, { "ScenarioFlag1[20]": 0 }), "false");
  const exit = report.objects.find((object) => object.scriptName === "sc_e_change");
  assert.equal(exit?.objectKind, "exit");
});

void test("NPC 与同一格子上的事件分别绑定，不互相吞掉", async () => {
  const report = mapBinding(await bindings(), 90010);
  const npc = report.objects.find(
    (object) => object.objectKind === "npc" && object.scriptName === "sc_e_dup",
  );
  assert.ok(npc);
  assert.deepEqual(npc.cell, [7, 7]);
  assert.equal(npc.scriptName, "sc_e_dup");
  assert.equal(npc.resolved.file.location, "Res/Map/Map_90010/Map_90010/sc_e_dup.json");
});
