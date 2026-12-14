import assert from "node:assert/strict";
import test from "node:test";
import { buildControlFlow } from "../../../src/data/script/index.ts";
import { fixtureScript } from "./helpers.ts";

void test("CFG 保留 Branch 真假边和右旗标比较", async () => {
  const flow = buildControlFlow(await fixtureScript("branches"));
  const first = flow.edges.filter((edge) => edge.from === 1 && edge.kind === "branch");
  assert.deepEqual(
    first.map((edge) => edge.to),
    [4, 2],
  );
  assert.equal(first[0]?.condition?.kind, "atom");
  assert.equal(first[1]?.condition?.kind, "not");
  const second = flow.edges.find((edge) => edge.from === 4 && edge.to === 6);
  assert.equal(second?.condition?.kind, "atom");
  if (second.condition.condition.kind === "comparison") {
    assert.equal(second.condition.condition.right.kind, "state");
  } else {
    assert.fail("第二条 Branch 应生成比较条件");
  }
});

void test("CFG 的 Call 带返回位置且战斗和计时器使用外部边", async () => {
  const flow = buildControlFlow(await fixtureScript("calls"));
  assert.deepEqual(
    flow.edges.find((edge) => edge.kind === "call"),
    {
      from: 1,
      kind: "call",
      to: 5,
      returnTo: 2,
    },
  );
  assert.equal(
    flow.edges.find((edge) => edge.kind === "battle-continuation")?.script,
    "sc_spec_after",
  );
  const linear = buildControlFlow(await fixtureScript("linear"));
  assert.deepEqual(
    linear.edges.find((edge) => edge.kind === "timer"),
    {
      from: 12,
      kind: "timer",
      script: "sc_spec_timeout",
      asynchronous: true,
    },
  );
});

void test("朝向分支的零目标表示顺序下一条而不是跳到入口", async () => {
  const flow = buildControlFlow(await fixtureScript("special-branches"));
  const directions = flow.edges.filter((edge) => edge.from === 1 && edge.kind === "branch");
  assert.deepEqual(
    directions.map((edge) => edge.to),
    [2, 3, 2, 3],
  );
  assert.equal(flow.issues.length, 0);
});

void test("ChangeMap 紧跟分支目标时视作结束，不落入另一分支的 ChangeMap", async () => {
  const base = await fixtureScript("linear");
  const inst = (
    index: number,
    mnemonic: string,
    iValues: readonly number[] = [],
    sValues: readonly string[] = [],
    label = "",
  ) => ({
    index,
    label,
    mnemonic,
    type: 1 as const,
    comment: "",
    operands: { iValues, rValues: [], sValues },
  });
  const flow = buildControlFlow({
    ...base,
    name: "sc_branch_map",
    segments: [{ label: "Main", entryPoint: 0, count: 5 }],
    instructions: [
      inst(0, "Branch", [125, 1, 2], ["ScenarioFlag1", "＝", "imm"]),
      inst(1, "ChangeMap", [1, 8]),
      inst(2, "Nop", [], [], "e_125"),
      inst(3, "ChangeMap", [19, 9]),
      inst(4, "Exit"),
    ],
  });
  assert.deepEqual(
    flow.edges.filter((edge) => edge.from === 1),
    [{ from: 1, kind: "exit" }],
  );
});
