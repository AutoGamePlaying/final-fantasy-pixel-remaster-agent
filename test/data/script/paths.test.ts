import assert from "node:assert/strict";
import test from "node:test";
import { analyzeVisibility, evaluatePath, parseScript } from "../../../src/data/script/index.ts";
import { fixtureScript } from "./helpers.ts";

void test("SetEntities 的条件按反向分支收集，不枚举全部路径", async () => {
  const analysis = analyzeVisibility(await fixtureScript("visibility"));
  assert.deepEqual(analysis.issues, []);
  const a = analysis.layers.find((layer) => layer.layer === "ev_spec_a");
  const b = analysis.layers.find((layer) => layer.layer === "ev_spec_b");
  assert.ok(a);
  assert.ok(b);
  assert.equal(evaluatePath(a.path, { "ScenarioFlag1[5]": 0 }), "true");
  assert.equal(evaluatePath(a.path, { "ScenarioFlag1[5]": 1 }), "false");
  assert.equal(evaluatePath(b.path, { "ScenarioFlag1[5]": 1 }), "true");
  assert.equal(evaluatePath(b.path, { "ScenarioFlag1[5]": 0 }), "false");
});

void test("Call 与 SetPuppet 子入口把调用条件传给 Show/Hide", async () => {
  const analysis = analyzeVisibility(await fixtureScript("visibility"));
  const hides = analysis.puppets.filter((puppet) => !puppet.visible);
  const shows = analysis.puppets.filter((puppet) => puppet.visible);
  assert.equal(hides.length, 2);
  assert.equal(shows.length, 1);
  for (const puppet of [...hides, ...shows]) {
    assert.equal(evaluatePath(puppet.path, { "ScenarioFlag1[6]": 1 }), "true");
    assert.equal(evaluatePath(puppet.path, { "ScenarioFlag1[6]": 0 }), "false");
  }
  assert.deepEqual(
    hides.map((puppet) => puppet.entryPoint),
    [12, 15],
  );
});

void test("超长直线脚本不再因为 4096 条路径被标成分析不完整", () => {
  const instructions: unknown[] = Array.from({ length: 5000 }, () => ({
    label: "",
    mnemonic: "Nop",
    type: 1 as const,
    comment: "",
    operands: { iValues: [], rValues: [], sValues: [] },
  }));
  instructions.push({
    label: "",
    mnemonic: "SetEntities",
    type: 1,
    comment: "",
    operands: { iValues: [], rValues: [], sValues: ["ev_long"] },
  });
  const script = parseScript({
    Name: "sc_spec_long",
    Segments: [{ Label: "Main", EntryPoint: 0, Count: instructions.length }],
    Mnemonics: instructions,
  });
  const analysis = analyzeVisibility(script);
  assert.deepEqual(analysis.issues, []);
  assert.equal(analysis.layers.length, 1);
  assert.deepEqual(analysis.layers[0]?.path, { kind: "always" });
});
