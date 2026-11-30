import assert from "node:assert/strict";
import test from "node:test";
import { moveStateOfWorldMode, worldModeOfMoveState } from "../../../src/data/index.ts";

void test("真实 MoveState 名字和世界出行模式一一对应", () => {
  assert.equal(worldModeOfMoveState("Walk"), "walk");
  assert.equal(worldModeOfMoveState("Dush"), "walk");
  assert.equal(worldModeOfMoveState("Chocobo"), "chocobo");
  assert.equal(worldModeOfMoveState("Ship"), "ship");
  assert.equal(worldModeOfMoveState("LowFlying"), "drake");
  assert.equal(worldModeOfMoveState("AirShip"), "airship");
  assert.equal(worldModeOfMoveState("Gimmick"), null);
  assert.equal(worldModeOfMoveState("Unique"), null);
  assert.equal(worldModeOfMoveState("YellowChocobo"), null);
});

void test("黑陆行鸟/潜水艇没有真实 MoveState，报错而不是编名字", () => {
  assert.equal(moveStateOfWorldMode("walk"), "Walk");
  assert.equal(moveStateOfWorldMode("chocobo"), "Chocobo");
  assert.equal(moveStateOfWorldMode("ship"), "Ship");
  assert.equal(moveStateOfWorldMode("drake"), "LowFlying");
  assert.equal(moveStateOfWorldMode("airship"), "AirShip");
  assert.throws(() => moveStateOfWorldMode("blackChocobo"), /MoveState 枚举没有/u);
  assert.throws(() => moveStateOfWorldMode("submarine"), /MoveState 枚举没有/u);
});
