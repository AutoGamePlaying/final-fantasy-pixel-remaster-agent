import assert from "node:assert/strict";
import test from "node:test";
import { chooseOption, readChoice } from "../../../src/skills/story/choice.ts";
import { FakeStoryIO } from "../../fixtures/skills/story/fake-story-io.ts";

function openChoice(world: FakeStoryIO): void {
  world.state = "Message";
  world.dialogOpen = true;
  world.lines = ["问题一"];
  world.choiceOpen = true;
  world.choiceKind = "multiple";
  world.options = ["选项甲", "选项乙", "选项丙"];
  world.labels = ["标签甲", "标签乙", "标签丙"];
  world.cursor = 0;
}

void test("readChoice returns option text, default cursor and visible question", async () => {
  const world = new FakeStoryIO();
  openChoice(world);
  world.cursor = 2;
  const choice = await readChoice(world);
  assert.ok(choice !== null);
  assert.deepEqual(choice.options, ["选项甲", "选项乙", "选项丙"]);
  assert.equal(choice.defaultIndex, 2);
  assert.deepEqual(choice.question?.lines, ["问题一"]);
});

void test("readChoice falls back to drawn labels for a system prompt", async () => {
  const world = new FakeStoryIO();
  openChoice(world);
  world.options = [];
  const choice = await readChoice(world);
  assert.deepEqual(choice?.options, ["标签甲", "标签乙", "标签丙"]);
});

void test("chooseOption accepts a zero-based number and moves down from the cursor", async () => {
  const world = new FakeStoryIO();
  openChoice(world);
  const result = await chooseOption(world, 2);
  assert.equal(result.index, 2);
  assert.equal(result.option, "选项丙");
  assert.deepEqual(world.keys(), [["Down", "Down", "Enter"]]);
  assert.equal(world.choiceOpen, false);
});

void test("chooseOption accepts exact text and moves up from the default", async () => {
  const world = new FakeStoryIO();
  openChoice(world);
  world.cursor = 2;
  const result = await chooseOption(world, "选项甲");
  assert.equal(result.index, 0);
  assert.deepEqual(world.keys(), [["Up", "Up", "Enter"]]);
});

void test("chooseOption keeps unambiguous partial text matching", async () => {
  const world = new FakeStoryIO();
  openChoice(world);
  const result = await chooseOption(world, "项乙");
  assert.equal(result.index, 1);
  assert.deepEqual(world.keys(), [["Down", "Enter"]]);
});

void test("chooseOption rejects ambiguous text with the actual question and options", async () => {
  const world = new FakeStoryIO();
  openChoice(world);
  await assert.rejects(chooseOption(world, "选项"), (error: unknown) => {
    assert.match(String(error), /匹配到多项/);
    assert.match(String(error), /问题「问题一」/);
    assert.match(String(error), /选项甲、选项乙、选项丙/);
    return true;
  });
  assert.deepEqual(world.keys(), []);
});

void test("chooseOption verifies that the option window actually closed", async () => {
  const world = new FakeStoryIO();
  openChoice(world);
  world.choiceCloses = false;
  await assert.rejects(chooseOption(world, 0), /选项窗口没有关闭/);
  assert.equal(world.now(), 5_000);
});

void test("chooseOption refuses to press when no choice is open", async () => {
  const world = new FakeStoryIO();
  await assert.rejects(chooseOption(world, 0), /现在没有打开的选项/);
  assert.deepEqual(world.keys(), []);
});
