import assert from "node:assert/strict";
import test from "node:test";
import { advanceStory } from "../../../src/skills/story/advance.ts";
import { FakeStoryIO } from "../../fixtures/skills/story/fake-story-io.ts";

void test("advanceStory pages invented dialog lines until the player is free", async () => {
  const world = new FakeStoryIO();
  world.state = "Message";
  world.dialogOpen = true;
  world.lines = ["台词一"];
  world.storyActions = [
    () => {
      world.lines = ["台词二"];
    },
    () => {
      world.dialogOpen = false;
      world.state = "Player";
    },
  ];
  const outcome = await advanceStory(world);
  assert.equal(outcome.stop, "free");
  assert.equal(outcome.pages, 2);
  assert.equal(world.storyCalls(), 2);
});

void test("advanceStory closes FieldHelp and resumes the io story operation", async () => {
  const world = new FakeStoryIO();
  world.state = "FieldHelp";
  world.dialogOpen = true;
  world.lines = ["操作提示"];
  const outcome = await advanceStory(world);
  assert.equal(outcome.stop, "free");
  assert.equal(outcome.pages, 1);
  assert.deepEqual(outcome.notes, ["关掉了操作提示"]);
  assert.deepEqual(world.keys(), [["PadStart"]]);
  assert.equal(world.storyCalls(), 1);
});

void test("advanceStory stops after three PadStart presses leave FieldHelp open", async () => {
  const world = new FakeStoryIO();
  world.state = "FieldHelp";
  world.fieldHelpCloses = false;
  const outcome = await advanceStory(world);
  assert.equal(outcome.stop, "fieldHelp");
  assert.deepEqual(world.keys(), [["PadStart"], ["PadStart"], ["PadStart"]]);
  assert.equal(world.storyCalls(), 0);
});

void test("advanceStory keeps the default name when naming opens inside Event", async () => {
  const world = new FakeStoryIO();
  world.state = "Event";
  world.textOpen = true;
  world.textText = "角色乙";
  const outcome = await advanceStory(world);
  assert.equal(outcome.stop, "free");
  assert.deepEqual(outcome.notes, ["给 角色乙 起名(默认名)"]);
  assert.deepEqual(world.keys(), [["TextEnter"], ["Enter"]]);
  assert.equal(world.storyCalls(), 0);
});

void test("advanceStory supports an old bridge without textinput", async () => {
  const world = new FakeStoryIO();
  world.unsupportedTextInput = true;
  const outcome = await advanceStory(world);
  assert.equal(outcome.stop, "free");
  assert.deepEqual(world.keys(), []);
});

void test("advanceStory returns the visible choice and question without answering", async () => {
  const world = new FakeStoryIO();
  world.state = "Message";
  world.dialogOpen = true;
  world.lines = ["问题一"];
  world.choiceOpen = true;
  world.choiceKind = "multiple";
  world.options = ["选项甲", "选项乙"];
  world.cursor = 1;
  const outcome = await advanceStory(world);
  assert.equal(outcome.stop, "choice");
  assert.deepEqual(outcome.choice.options, ["选项甲", "选项乙"]);
  assert.equal(outcome.choice.defaultIndex, 1);
  assert.deepEqual(outcome.choice.question?.lines, ["问题一"]);
  assert.deepEqual(world.keys(), []);
  assert.equal(world.storyCalls(), 0);
});

void test("advanceStory reports a frozen dialog instead of paging forever", async () => {
  const world = new FakeStoryIO();
  world.state = "Message";
  world.dialogOpen = true;
  world.dialogCloses = false;
  world.lines = ["台词一"];
  const outcome = await advanceStory(world);
  assert.equal(outcome.stop, "stuck");
  assert.equal(outcome.pages, 12);
  assert.match(outcome.detail, /画面 60 秒没有变化/);
});

void test("advanceStory stops on game over and title without sending story", async () => {
  const gameover = new FakeStoryIO();
  gameover.state = "Event";
  gameover.gameoverOpen = true;
  assert.equal((await advanceStory(gameover)).stop, "gameover");
  assert.equal(gameover.storyCalls(), 0);

  const title = new FakeStoryIO();
  title.state = "GotoTitle";
  title.sceneName = "Title";
  title.map = 0;
  const outcome = await advanceStory(title);
  assert.equal(outcome.stop, "title");
  assert.equal(outcome.scene.map, null);
  assert.equal(title.storyCalls(), 0);
});

void test("advanceStory returns battle when dialog paging enters combat", async () => {
  const world = new FakeStoryIO();
  world.state = "Message";
  world.dialogOpen = true;
  world.lines = ["台词一"];
  world.storyActions = [
    () => {
      world.dialogOpen = false;
      world.state = "Battle";
      world.battleActive = true;
      world.enemies = [{ name: "敌人甲" }];
    },
  ];
  const outcome = await advanceStory(world);
  assert.equal(outcome.stop, "battle");
  assert.equal(outcome.pages, 1);
  assert.equal(outcome.scene.enemies[0]?.name, "敌人甲");
});

void test("advanceStory hands a shop to its caller", async () => {
  const world = new FakeStoryIO();
  world.state = "Shop";
  const outcome = await advanceStory(world);
  assert.equal(outcome.stop, "shop");
  assert.equal(world.storyCalls(), 0);
});
