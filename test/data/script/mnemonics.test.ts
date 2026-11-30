import assert from "node:assert/strict";
import test from "node:test";
import {
  KNOWN_MNEMONICS,
  MNEMONIC_CATEGORIES,
  classifyMnemonic,
} from "../../../src/data/script/index.ts";

void test("FF5 的 106 种已知指令全部分类且没有重复", () => {
  assert.equal(KNOWN_MNEMONICS.size, 106);
  for (const name of KNOWN_MNEMONICS.keys()) {
    assert.notEqual(classifyMnemonic(name), "unknown", name);
  }
  assert.ok(MNEMONIC_CATEGORIES.includes("presentation"));
});

void test("新指令明确属于未知而不是表现类", () => {
  assert.equal(classifyMnemonic("FutureSpin"), "unknown");
});
