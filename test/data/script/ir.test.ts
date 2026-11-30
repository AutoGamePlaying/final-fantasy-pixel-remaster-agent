import assert from "node:assert/strict";
import test from "node:test";
import { parseScript } from "../../../src/data/script/index.ts";
import { fixtureScript } from "./helpers.ts";

void test("IR 收窄段、指令和三类操作数", async () => {
  const script = await fixtureScript("linear");
  assert.equal(script.name, "sc_spec_linear");
  assert.equal(script.segments[0]?.count, 14);
  assert.equal(script.instructions[1]?.mnemonic, "SetFlag");
  assert.deepEqual(script.instructions[3]?.operands.sValues, ["MapLocalVariable", "←", "imm"]);
});

void test("IR 错误指出脚本和指令下标", () => {
  const invalid = {
    Name: "sc_spec_bad",
    Segments: [],
    Mnemonics: [
      {
        mnemonic: "Branch",
        type: 1,
        operands: { iValues: ["not-a-number"], rValues: [], sValues: [] },
      },
    ],
  };
  assert.throws(() => parseScript(invalid), /脚本 sc_spec_bad 的第 0 条指令.*operands\.iValues/);
});

void test("IR 接受真实数据中无操作数脚本的空值变体", () => {
  const script = parseScript({
    Name: "sc_spec_empty_operands",
    Segments: null,
    Mnemonics: null,
  });
  assert.deepEqual(script.segments, []);
  assert.deepEqual(script.instructions, []);
  const exit = parseScript({
    Name: "sc_spec_null_operands",
    Segments: [{ Label: "Main", EntryPoint: 0, Count: 1 }],
    Mnemonics: [{ mnemonic: "Exit", type: 1, operands: null }],
  });
  assert.deepEqual(exit.instructions[0]?.operands, { iValues: [], rValues: [], sValues: [] });
});

void test("IR 拒绝越过指令数组的段", () => {
  const invalid = {
    Name: "sc_spec_bad_segment",
    Segments: [{ Label: "Main", EntryPoint: 0, Count: 2 }],
    Mnemonics: [],
  };
  assert.throws(() => parseScript(invalid), /脚本 sc_spec_bad_segment 段 Main.*超出 0 条指令/);
});
