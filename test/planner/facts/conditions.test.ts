import assert from "node:assert/strict";
import test from "node:test";
import {
  atom,
  evaluatePath,
  type FlagState,
  type PathCondition,
  type ValueOperand,
} from "../../../src/data/index.ts";
import { formatPathShort, simplifyPath } from "../../../src/planner/facts/conditions.ts";

const flag = (index: number): ValueOperand => ({
  kind: "state",
  stateKind: "flag",
  name: "ScenarioFlag1",
  index,
});

const equals = (index: number, value: number): PathCondition =>
  atom({
    kind: "comparison",
    left: flag(index),
    operator: "＝",
    right: { kind: "immediate", value },
  });

const notEquals = (index: number, value: number): PathCondition =>
  atom({
    kind: "comparison",
    left: flag(index),
    operator: "≠",
    right: { kind: "immediate", value },
  });

const not = (value: PathCondition): PathCondition => ({ kind: "not", value });

const STATES: readonly FlagState[] = [
  { "ScenarioFlag1[24]": 0 },
  { "ScenarioFlag1[24]": 1 },
  { "ScenarioFlag1[24]": 2 },
];

void test("同一旗标的 =0 和 非(=1) 去重，化简前后在 0/1/2 上都等价", () => {
  const original: PathCondition = {
    kind: "all",
    values: [equals(24, 0), not(equals(24, 1)), notEquals(24, 1)],
  };
  const simplified = simplifyPath(original);
  assert.equal(simplified.kind, "atom");
  for (const flags of STATES) {
    assert.equal(evaluatePath(simplified, flags), evaluatePath(original, flags));
  }
  assert.ok(formatPathShort(simplified).length < formatPathShort(original).length);
});

void test("=1 和 ≠0 合并成同一项", () => {
  const original: PathCondition = {
    kind: "any",
    values: [equals(24, 1), notEquals(24, 0), equals(24, 1)],
  };
  const simplified = simplifyPath(original);
  assert.equal(simplified.kind, "atom");
  for (const flags of STATES) {
    assert.equal(evaluatePath(simplified, flags), evaluatePath(original, flags));
  }
});

void test("嵌套的 all/any 展平，双重否定去掉，求值不变", () => {
  const original: PathCondition = {
    kind: "all",
    values: [
      { kind: "all", values: [equals(1, 1), not(not(equals(2, 1)))] },
      { kind: "any", values: [equals(1, 1), equals(3, 1)] },
    ],
  };
  const simplified = simplifyPath(original);
  const samples: readonly FlagState[] = [
    { "ScenarioFlag1[1]": 1, "ScenarioFlag1[2]": 1, "ScenarioFlag1[3]": 0 },
    { "ScenarioFlag1[1]": 1, "ScenarioFlag1[2]": 0, "ScenarioFlag1[3]": 1 },
    { "ScenarioFlag1[1]": 0, "ScenarioFlag1[2]": 1, "ScenarioFlag1[3]": 1 },
  ];
  for (const flags of samples) {
    assert.equal(evaluatePath(simplified, flags), evaluatePath(original, flags));
  }
});

void test("短文本去掉运算符空格，只保留必要的括号", () => {
  const path: PathCondition = {
    kind: "all",
    values: [equals(24, 0), { kind: "any", values: [equals(1, 1), equals(2, 1)] }],
  };
  assert.equal(
    formatPathShort(path),
    "ScenarioFlag1[24]＝0 且 （ScenarioFlag1[1]＝1 或 ScenarioFlag1[2]＝1）",
  );
});
