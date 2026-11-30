import assert from "node:assert/strict";
import test from "node:test";
import { summarizeScript } from "../../../src/data/script/index.ts";
import { fixtureScript } from "./helpers.ts";

void test("直线摘要包含各类效果且不伪造成条件效果", async () => {
  const summary = summarizeScript(await fixtureScript("linear"));
  assert.equal(summary.complete, true);
  assert.ok(summary.effects.length >= 11);
  assert.ok(summary.effects.every((effect) => effect.occurrence === "unconditional"));
  assert.deepEqual(
    summary.effects.find((effect) => effect.kind === "map-change"),
    {
      instructionIndex: 10,
      entryPoint: 0,
      segment: "Main",
      path: { kind: "always" },
      occurrence: "unconditional",
      kind: "map-change",
      mapId: 880,
      arrivalPoint: 4,
      continuation: "sc_spec_arrival",
    },
  );
  const layer = summary.effects.find(
    (effect) => effect.kind === "entity" && effect.operation === "activate-layer",
  );
  assert.equal(layer?.kind, "entity");
  assert.deepEqual(layer.target, { kind: "layer", name: "ev_spec_gate" });
  const timer = summary.effects.find((effect) => effect.kind === "timer");
  assert.equal(timer?.kind, "timer");
  assert.equal(timer.seconds, 2.5);
  assert.equal(timer.script, "sc_spec_timeout");
});

void test("SetRandomValue 保留目标变量和包含两端的整数范围", async () => {
  const fixture = await fixtureScript("linear");
  const first = fixture.instructions[0];
  assert.ok(first);
  const summary = summarizeScript({
    ...fixture,
    segments: [{ label: "Main", entryPoint: 0, count: 1 }],
    instructions: [
      {
        ...first,
        mnemonic: "SetRandomValue",
        operands: { iValues: [1, 5, 0], rValues: [], sValues: ["AreaLocalVariable"] },
      },
    ],
  });
  const effect = summary.effects[0];
  assert.ok(effect?.kind === "variable-write");
  assert.deepEqual(effect.randomRange, { minimum: 0, maximum: 5 });
});

void test("地形变化后的海设置是表现调用而不是未知指令", async () => {
  const fixture = await fixtureScript("linear");
  const first = fixture.instructions[0];
  assert.ok(first);
  const summary = summarizeScript({
    ...fixture,
    segments: [{ label: "Main", entryPoint: 0, count: 1 }],
    instructions: [
      {
        ...first,
        mnemonic: "SysCall",
        operands: { iValues: [], rValues: [], sValues: ["海設定：地形変化後"] },
      },
    ],
  });
  assert.deepEqual(summary.effects[0]?.kind, "sys-call");
  assert.equal(summary.complete, true);
});

void test("分支效果保留真假路径和右操作数旗标", async () => {
  const summary = summarizeScript(await fixtureScript("branches"));
  assert.equal(summary.complete, true);
  const write = summary.effects.find((effect) => effect.kind === "flag-write");
  assert.equal(write?.occurrence, "conditional");
  assert.equal(write.path.kind, "not");
  const item = summary.effects.find((effect) => effect.kind === "item");
  assert.equal(item?.path.kind, "all");
  const second = summary.conditions.find((condition) => condition.instructionIndex === 4);
  assert.equal(second?.condition.kind, "atom");
  if (second.condition.condition.kind === "comparison") {
    assert.deepEqual(second.condition.condition.right, {
      kind: "state",
      stateKind: "flag",
      name: "ScenarioFlag2",
      index: 7,
    });
  } else {
    assert.fail("第二条 Branch 应保留右旗标");
  }
});

void test("Call 沿子程序提取效果并保留返回后的战斗接续", async () => {
  const summary = summarizeScript(await fixtureScript("calls"));
  assert.equal(summary.complete, true);
  const writes = summary.effects.filter((effect) => effect.kind === "flag-write");
  assert.equal(writes.length, 2);
  assert.deepEqual(writes.map((effect) => effect.segment).sort(), ["Main", "Sub"]);
  const battle = summary.effects.find((effect) => effect.kind === "battle");
  assert.equal(battle?.kind, "battle");
  assert.equal(battle.group, 920);
  assert.equal(battle.boss, true);
  assert.equal(battle.continuation, "sc_spec_after");
  assert.ok(
    summary.continuations.some(
      (continuation) =>
        continuation.kind === "battle-continuation" && continuation.script === "sc_spec_after",
    ),
  );
  assert.equal(
    summary.effects.some(
      (effect) => effect.kind === "flag-write" && effect.occurrence === "conditional",
    ),
    false,
  );
});

void test("选项分支把结果比较挂到对应 SysCall 效果", async () => {
  const summary = summarizeScript(await fixtureScript("choices"));
  const choice = summary.effects.find((effect) => effect.kind === "choice");
  assert.equal(choice?.occurrence, "unconditional");
  const calls = summary.effects.filter((effect) => effect.kind === "sys-call");
  assert.equal(calls.length, 2);
  assert.ok(calls.every((effect) => effect.occurrence === "conditional"));
  const comparison = summary.conditions[0]?.condition;
  assert.equal(comparison?.kind, "atom");
  if (comparison.condition.kind === "comparison") {
    assert.equal(comparison.condition.left.kind, "state");
    assert.equal(comparison.condition.left.stateKind, "selection");
  } else {
    assert.fail("选项分支应生成 MessageSelection 比较");
  }
});

void test("朝向、实体、队长和音频分支均保留条件", async () => {
  const summary = summarizeScript(await fixtureScript("special-branches"));
  assert.equal(summary.complete, true);
  assert.equal(summary.conditions.length, 4);
  const direction = summary.conditions.find((condition) => condition.instructionIndex === 1);
  assert.equal(direction?.condition.kind, "any");
  assert.ok(
    summary.effects
      .filter((effect) => effect.kind === "flag-write")
      .every((effect) => effect.occurrence === "conditional"),
  );
});

void test("未知指令和循环不会被当成已完整分析", async () => {
  const summary = summarizeScript(await fixtureScript("unknown-loop"));
  assert.equal(summary.complete, false);
  assert.ok(summary.issues.some((issue) => issue.kind === "unknown-instruction"));
  assert.ok(summary.issues.some((issue) => issue.kind === "loop"));
  assert.ok(
    summary.effects.some((effect) => effect.kind === "unknown" && effect.mnemonic === "FutureSpin"),
  );
});

void test("未知 SysCall 保留名字并显式记为未知", async () => {
  const script = await fixtureScript("choices");
  const instruction = script.instructions[3];
  assert.ok(instruction);
  const unknownScript = {
    ...script,
    instructions: script.instructions.with(3, {
      ...instruction,
      operands: { ...instruction.operands, sValues: ["未登録の試験操作"] },
    }),
  };
  const summary = summarizeScript(unknownScript);
  assert.equal(summary.complete, false);
  assert.ok(summary.issues.some((issue) => issue.kind === "unknown-sys-call"));
  assert.ok(
    summary.effects.some(
      (effect) => effect.kind === "sys-call" && effect.meaning.kind === "unknown",
    ),
  );
});
