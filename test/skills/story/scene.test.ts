import assert from "node:assert/strict";
import test from "node:test";
import { readScene } from "../../../src/skills/story/scene.ts";
import { FakeStoryIO } from "../../fixtures/skills/story/fake-story-io.ts";

void test("readScene reports a playable field with its real map and cell", async () => {
  const world = new FakeStoryIO();
  const scene = await readScene(world);
  assert.deepEqual(scene, { kind: "free", state: "Player", map: 3, cell: [2, 4] });
});

void test("readScene never treats title or map zero as a playable map", async () => {
  const title = new FakeStoryIO();
  title.state = "GotoTitle";
  title.map = 0;
  title.sceneName = "Title";
  assert.deepEqual(await readScene(title), {
    kind: "title",
    state: "GotoTitle",
    map: null,
  });

  const loading = new FakeStoryIO();
  loading.state = "Init";
  loading.map = 0;
  loading.sceneName = null;
  assert.deepEqual(await readScene(loading), {
    kind: "loading",
    state: "Init",
    map: null,
    sceneName: null,
  });
});

void test("readScene distinguishes dialog, choice, battle, menu, shop and naming", async () => {
  const world = new FakeStoryIO();
  world.state = "Message";
  world.dialogOpen = true;
  world.speaker = "说话人甲";
  world.lines = ["台词一"];
  const dialog = await readScene(world);
  assert.equal(dialog.kind, "dialog");
  assert.deepEqual(dialog.dialog.lines, ["台词一"]);

  world.choiceOpen = true;
  world.options = ["选项甲", "选项乙"];
  world.cursor = 1;
  const choice = await readScene(world);
  assert.equal(choice.kind, "choice");
  assert.equal(choice.choice.defaultIndex, 1);
  assert.deepEqual(choice.choice.question?.lines, ["台词一"]);

  world.choiceOpen = false;
  world.dialogOpen = false;
  world.state = "Battle";
  world.battleActive = true;
  world.boss = true;
  world.enemies = [{ name: "敌人甲", boss: true }];
  const battle = await readScene(world);
  assert.equal(battle.kind, "battle");
  assert.equal(battle.boss, true);
  assert.equal(battle.enemies[0]?.name, "敌人甲");

  world.battleActive = false;
  world.boss = false;
  world.enemies = [];
  world.state = "Menu";
  assert.equal((await readScene(world)).kind, "menu");
  world.state = "Shop";
  assert.equal((await readScene(world)).kind, "shop");
  world.state = "Event";
  world.textOpen = true;
  world.textText = "角色甲";
  const naming = await readScene(world);
  assert.equal(naming.kind, "naming");
  assert.equal(naming.name, "角色甲");
});

void test("readScene reports game over before an Event cutscene", async () => {
  const world = new FakeStoryIO();
  world.state = "Event";
  world.gameoverOpen = true;
  assert.equal((await readScene(world)).kind, "gameover");
});
