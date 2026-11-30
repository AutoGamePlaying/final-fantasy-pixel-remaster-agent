import assert from "node:assert/strict";
import test from "node:test";
import type { PathCondition } from "../../../src/data/index.ts";
import { evaluateEventPath } from "../../../src/io/sim/effects.ts";

function leaderPath(leaderId: number): PathCondition {
  return { kind: "atom", condition: { kind: "leader", leaderId } };
}

void test("BranchByLeader compares the first party slot's character id", () => {
  assert.equal(evaluateEventPath(leaderPath(1), {}, undefined, {}, null, 1), "true");
  assert.equal(evaluateEventPath(leaderPath(1), {}, undefined, {}, null, 2), "false");
  assert.equal(evaluateEventPath(leaderPath(4), {}, undefined, {}, null, 4), "true");
});

void test("a leader branch is unknown when the party has no character id", () => {
  assert.equal(evaluateEventPath(leaderPath(1), {}, undefined, {}, null, null), "unknown");
  assert.equal(evaluateEventPath(leaderPath(1), {}, undefined, {}, null, undefined), "unknown");
});
