import assert from "node:assert/strict";
import test from "node:test";
import {
  parsePuppetProgram,
  parseScript,
  summarizeScript,
  type PuppetMove,
} from "../../../src/data/script/index.ts";
import { fixtureScript } from "./helpers.ts";

void test("SetPuppet 解析队伍/NPC 绑定和子程序移动", async () => {
  const summary = summarizeScript(await fixtureScript("puppets"));
  assert.equal(summary.complete, true);

  const bindings = summary.effects.filter(
    (effect) => effect.kind === "state-change" && effect.puppet?.kind === "bind",
  );
  assert.equal(bindings.length, 2);

  const player = bindings[0];
  assert.ok(player);
  assert.ok(player.kind === "state-change");
  assert.ok(player.puppet?.kind === "bind");
  assert.deepEqual(player.puppet.entity, { kind: "player" });
  assert.equal(player.puppet.entryPoint, 5);
  assert.deepEqual(
    player.puppet.program.moves.map((move) => move.kind),
    ["set-pos", "move", "look-at"],
  );
  const setPos = player.puppet.program.moves[0];
  assert.ok(setPos);
  assert.ok(setPos.kind === "set-pos");
  assert.deepEqual(setPos.position, { kind: "cell", cell: [2, 3] });

  const npc = bindings[1];
  assert.ok(npc);
  assert.ok(npc.kind === "state-change");
  assert.ok(npc.puppet?.kind === "bind");
  assert.deepEqual(npc.puppet.entity, { kind: "entity", entityId: 42 });
  assert.deepEqual(
    npc.puppet.program.moves.map((move) => move.kind),
    ["move-to", "move-to", "orient"],
  );
  const axes = npc.puppet.program.moves
    .filter((move): move is Extract<PuppetMove, { kind: "move-to" }> => move.kind === "move-to")
    .map((move) => [move.axis, move.target.kind]);
  assert.deepEqual(axes, [
    ["x", "direct"],
    ["y", "entity"],
  ]);
});

void test("ExecPuppet 保留 async，FinishPuppet 是独立操作", async () => {
  const summary = summarizeScript(await fixtureScript("puppets"));
  const exec = summary.effects.find(
    (effect) => effect.kind === "state-change" && effect.puppet?.kind === "exec",
  );
  assert.ok(exec);
  assert.ok(exec.kind === "state-change");
  assert.deepEqual(exec.puppet, { kind: "exec", async: false });
  const finish = summary.effects.find(
    (effect) => effect.kind === "state-change" && effect.puppet?.kind === "finish",
  );
  assert.ok(finish);
});

void test("Route 按目标格解析，AssignMoveRoute 仍标未知", async () => {
  const base = await fixtureScript("puppets");
  const routeInstruction = base.instructions[5];
  assert.ok(routeInstruction);
  const route = parsePuppetProgram(
    {
      ...base,
      instructions: base.instructions.with(5, {
        ...routeInstruction,
        mnemonic: "Route",
        operands: { iValues: [4, 5, 0, 2], rValues: [], sValues: [] },
      }),
    },
    5,
  );
  assert.equal(route.issue, null);
  assert.deepEqual(route.moves[0], {
    kind: "route",
    instructionIndex: 5,
    cell: [4, 5],
    layer: 0,
    speed: 2,
  });
});

void test("木偶子程序里的分支和 AssignMoveRoute 标为未知而不猜落下点", async () => {
  const base = await fixtureScript("puppets");
  const branch = parseScript({
    Name: "sc_spec_puppet_unknown",
    Segments: [{ Label: "Puppet_0000", EntryPoint: 0, Count: 3 }],
    Mnemonics: [
      {
        mnemonic: "Branch",
        type: 2,
        operands: { iValues: [1, 1, 2], rValues: [], sValues: ["ScenarioFlag1", "＝", "imm"] },
      },
      {
        mnemonic: "AssignMoveRoute",
        type: 2,
        operands: { iValues: [4], rValues: [], sValues: [] },
      },
      { mnemonic: "Exit", type: 2, operands: { iValues: [], rValues: [], sValues: [] } },
    ],
  });
  const program = parsePuppetProgram(branch, 0);
  assert.match(program.issue ?? "", /Branch/);
  assert.deepEqual(program.moves, []);

  const baseInstruction = base.instructions[5];
  assert.ok(baseInstruction);
  const route = parsePuppetProgram(
    {
      ...base,
      instructions: base.instructions.with(5, {
        ...baseInstruction,
        mnemonic: "AssignMoveRoute",
        operands: { iValues: [4], rValues: [], sValues: [] },
      }),
    },
    5,
  );
  assert.equal(route.issue, null);
  assert.equal(route.moves[0]?.kind, "unknown");
});
