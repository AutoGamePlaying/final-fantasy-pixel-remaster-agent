import assert from "node:assert/strict";
import test from "node:test";
import { parseJumps, type NamedJsonFile } from "../../../src/data/index.ts";
import { tileObject } from "./helpers.ts";

const ROWS = ["11111111111111111", "00011111101111100", "00011111101111100", "11111111111111111"];

function jumpScript(
  name: string,
  entry: number,
  moves: readonly (readonly [number, number])[],
  branch?: readonly number[],
): NamedJsonFile {
  const mnemonics: unknown[] =
    branch === undefined
      ? [
          { mnemonic: "Nop", operands: {} },
          { mnemonic: "SetPuppet", operands: { iValues: [0, -1001, entry] } },
          { mnemonic: "Return", operands: {} },
        ]
      : [
          { mnemonic: "Nop", operands: {} },
          { mnemonic: "BranchByPlayerDirection", operands: { iValues: branch } },
          { mnemonic: "SetPuppet", operands: { iValues: [0, -1001, entry] } },
          { mnemonic: "Exit", operands: {} },
        ];
  while (mnemonics.length < entry) mnemonics.push({ mnemonic: "Nop", operands: {} });
  mnemonics.push({ mnemonic: "Nop", operands: {} });
  for (const [direction, cells] of moves) {
    mnemonics.push({ mnemonic: "Move", operands: { iValues: [direction, cells] } });
  }
  mnemonics.push({ mnemonic: "Exit", operands: {} });
  return { file: `${name}.json`, value: { Mnemonics: mnemonics } };
}

function rawScript(
  name: string,
  instructions: readonly {
    mnemonic: string;
    iValues?: readonly number[];
    sValues?: readonly string[];
  }[],
): NamedJsonFile {
  return {
    file: `${name}.json`,
    value: {
      Mnemonics: instructions.map((instruction) => ({
        mnemonic: instruction.mnemonic,
        operands: { iValues: instruction.iValues ?? [], sValues: instruction.sValues ?? [] },
      })),
    },
  };
}

void test("step and touch jumps retain only standable cross-component landings", () => {
  const entity = {
    layers: [
      {
        objects: [
          tileObject("测试踏步", [2, 1], 2, { script_id: 1 }),
          tileObject("测试触发", [10, 1], 5, { script_id: 2 }),
          tileObject("测试墙外", [10, 2], 5, { script_id: 3 }),
        ],
      },
    ],
  };
  const parsed = parseJumps(
    entity,
    [
      jumpScript("sc_step_test", 3, [[1, 7]]),
      jumpScript("sc_touch_test", 3, [[1, 6]]),
      jumpScript("sc_wall_test", 3, [[1, 20]]),
    ],
    new Map([
      [1, "sc_step_test"],
      [2, "sc_touch_test"],
      [3, "sc_wall_test"],
    ]),
    [{ rows: ROWS }],
  );
  assert.deepEqual(
    parsed.jumps.map((jump) => [jump.cell, jump.kind, jump.facing, jump.land]),
    [
      [[2, 1], "step", "Up", [9, 1]],
      [[2, 1], "step", "Right", [9, 1]],
      [[10, 1], "touch", "Right", [15, 1]],
    ],
  );
  assert.equal(parsed.skipped.length, 1);
  assert.match(parsed.skipped[0]?.reason ?? "", /落点不可走|同一块/u);
});

void test("direction branches expose only facings with a usable stand", () => {
  const parsed = parseJumps(
    { layers: [{ objects: [tileObject("测试方向", [2, 1], 2, { script_id: 1 })] }] },
    [jumpScript("sc_direction_test", 6, [[1, 7]], [0, 5, 0, 0])],
    new Map([[1, "sc_direction_test"]]),
    [{ rows: ROWS }],
  );
  assert.deepEqual(
    parsed.jumps.map((jump) => [jump.facing, jump.land]),
    [["Right", [9, 1]]],
  );
});

void test("landing on another step stone follows the chain and exports its trigger edge", () => {
  const rows = ["1111111111111111", "0011111011100000", "1111111111111111"];
  const entity = {
    layers: [
      {
        objects: [
          tileObject("测试连锁入口", [2, 1], 5, { script_id: 1 }),
          tileObject("测试连锁踏步", [7, 1], 2, { script_id: 2 }),
        ],
      },
    ],
  };
  const parsed = parseJumps(
    entity,
    [jumpScript("sc_chain_touch", 3, [[1, 6]]), jumpScript("sc_chain_step", 3, [[1, 6]])],
    new Map([
      [1, "sc_chain_touch"],
      [2, "sc_chain_step"],
    ]),
    [{ rows }],
  );
  assert.deepEqual(
    parsed.jumps.map((jump) => [jump.cell, jump.kind, jump.land]),
    [
      [[2, 1], "touch", [13, 1]],
      [[7, 1], "step", [13, 1]],
    ],
  );
});

void test("ChangeScript appends every later player Move exactly once", () => {
  const entity = { layers: [{ objects: [tileObject("测试脚本链", [1, 1], 5, { script_id: 1 })] }] };
  const scripts = [
    rawScript("sc_chain_a", [
      { mnemonic: "SetPuppet", iValues: [0, -1001, 3] },
      { mnemonic: "ChangeScript", sValues: ["sc_chain_b"] },
      { mnemonic: "Return" },
      { mnemonic: "Move", iValues: [1, 2] },
      { mnemonic: "Exit" },
    ]),
    rawScript("sc_chain_b", [
      { mnemonic: "SetPuppet", iValues: [0, -1001, 2] },
      { mnemonic: "ChangeScript", sValues: ["sc_chain_c"] },
      { mnemonic: "Move", iValues: [1, 3] },
      { mnemonic: "Exit" },
    ]),
    rawScript("sc_chain_c", [
      { mnemonic: "SetPuppet", iValues: [0, -1001, 1] },
      { mnemonic: "Move", iValues: [1, 3] },
      { mnemonic: "Exit" },
    ]),
  ];
  const parsed = parseJumps(entity, scripts, new Map([[1, "sc_chain_a"]]), [
    { rows: ["111111111111111", "011111100011000", "111111111111111"] },
  ]);
  assert.deepEqual(
    parsed.jumps.map((jump) => jump.land),
    [[8, 1]],
  );
});

void test("timer relocation follows the relocated script", () => {
  const entity = {
    layers: [{ objects: [tileObject("测试计时踏步", [2, 1], 2, { script_id: 1 })] }],
  };
  const parsed = parseJumps(
    entity,
    [
      rawScript("sc_timer_test", [
        { mnemonic: "SetTimer", sValues: ["sc_relocation"] },
        { mnemonic: "Exit" },
      ]),
      rawScript("sc_relocation", [
        { mnemonic: "ChangeScript", sValues: ["sc_timer_jump"] },
        { mnemonic: "Exit" },
      ]),
      rawScript("sc_timer_jump", [
        { mnemonic: "SetPuppet", iValues: [0, -1001, 1] },
        { mnemonic: "Move", iValues: [1, 7] },
        { mnemonic: "Exit" },
      ]),
    ],
    new Map([[1, "sc_timer_test"]]),
    [{ rows: ROWS }],
  );
  assert.deepEqual(
    parsed.jumps.map((jump) => [jump.cell, jump.land]),
    [
      [
        [2, 1],
        [9, 1],
      ],
    ],
  );
});

void test("a step with no stand remains available when another jump lands on it", () => {
  const rows = ["1111111111111111", "0011111011100000", "1111111111111111"];
  const entity = { layers: [{ objects: [tileObject("测试无站位", [7, 1], 2, { script_id: 2 })] }] };
  const parsed = parseJumps(
    entity,
    [jumpScript("sc_no_stand", 3, [[1, 6]])],
    new Map([[2, "sc_no_stand"]]),
    [{ rows }],
  );
  assert.deepEqual(
    parsed.jumps.map((jump) => [jump.cell, jump.land]),
    [
      [
        [7, 1],
        [13, 1],
      ],
    ],
  );
});
