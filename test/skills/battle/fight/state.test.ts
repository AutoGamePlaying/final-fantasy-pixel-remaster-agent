import assert from "node:assert/strict";
import test from "node:test";
import { parseBattleMenu, parseSample } from "../../../../src/io/index.ts";
import {
  battleRows,
  commandReady,
  enemyNames,
  heldItems,
  itemsForRules,
  listOpen,
  partyWiped,
  ready,
  snapshotOf,
  targetOpen,
} from "../../../../src/skills/battle/fight/index.ts";
import { FakeBattle } from "../../../fixtures/skills/battle/fight/fake-battle.ts";

const PARTY = [
  { name: "角色甲", hp: 40, maxHp: 100, mp: 10, status: ["毒"] },
  { name: "角色乙", hp: 0, maxHp: 80, mp: 0, status: ["战斗不能"] },
];
const ENEMIES = [{ name: "测试小怪", id: 9001, hp: 30, maxHp: 30 }];

void test("battle menu states decide which window has the keys", () => {
  const command = parseBattleMenu({
    battlemenu: {
      battle: true,
      menuState: "CommandSelecting",
      commandState: "CommandSelecting",
      actor: "角色甲",
      commands: [{ name: "攻击" }],
      cursor: 0,
    },
  });
  assert.equal(ready(command), true);
  assert.equal(targetOpen(command), false);
  assert.equal(listOpen(command), false);
  assert.equal(commandReady(command), true);

  const target = parseBattleMenu({
    battlemenu: {
      battle: true,
      menuState: "CommandSelecting",
      actor: "角色甲",
      commands: [{ name: "攻击" }],
      target: { state: "Enemys", cursor: 0 },
    },
  });
  assert.equal(ready(target), false);
  assert.equal(targetOpen(target), true);

  const item = parseBattleMenu({
    battlemenu: {
      battle: true,
      menuState: "CommandSelecting",
      actor: "角色甲",
      commands: [{ name: "攻击" }],
      itemState: "UseSelect",
      items: [{ name: "测试药", count: 1 }],
    },
  });
  assert.equal(ready(item), true);
  assert.equal(listOpen(item), true);
  assert.equal(commandReady(item), false);

  const noActor = parseBattleMenu({
    battlemenu: { battle: true, menuState: "Waiting", commands: [] },
  });
  assert.equal(ready(noActor), false);

  const closedList = parseBattleMenu({
    battlemenu: {
      battle: true,
      menuState: "CommandSelecting",
      actor: "角色甲",
      commands: [{ name: "攻击" }],
      itemState: "None",
      abilityState: "None",
    },
  });
  assert.equal(listOpen(closedList), false);
});

void test("a party is wiped by HP or by the game's cannot-fight state", () => {
  assert.equal(partyWiped([{ hp: 0, status: [] }]), true);
  assert.equal(partyWiped([{ hp: 10, status: ["UnableFight"] }]), true);
  assert.equal(partyWiped([{ hp: 10, status: ["无法战斗"] }]), true);
  assert.equal(partyWiped([{ hp: 10, status: ["毒"] }]), false);
  assert.equal(partyWiped([]), false);
});

void test("enemy names are reported once each", () => {
  const unit = (name: string | null) => ({
    name,
    id: null,
    book: null,
    hp: 1,
    maxHp: 1,
    mp: null,
    status: [],
    boss: false,
  });
  assert.equal(
    enemyNames([unit("测试小怪"), unit("测试小怪"), unit("测试首领"), unit(null)]),
    "测试小怪、测试首领",
  );
});

void test("held items come from the typed bag", async () => {
  const sim = new FakeBattle({
    party: [{ name: "角色甲", hp: 100, maxHp: 100, mp: 0, status: [] }],
    enemies: [{ name: "测试小怪", id: 9001, hp: 10, maxHp: 10 }],
    items: [{ name: "测试药", count: 3 }],
    maxTurns: 0,
  });
  assert.deepEqual(await heldItems(sim), { 测试药: 3 });
});

void test("items ordered this battle count as used", () => {
  assert.deepEqual(itemsForRules({ 测试药: 3, 测试解毒药: 1 }, { 测试药: 3 }, { 测试药: 2 }), {
    测试药: 1,
    测试解毒药: 1,
  });
  assert.deepEqual(itemsForRules({ 测试药: 3 }, { 测试药: 3 }, {}), { 测试药: 3 });
});

void test("a menu without unit rows reads both sides from the sample", () => {
  const menu = parseBattleMenu({ battlemenu: { battle: true } });
  const sample = parseSample({
    sample: {
      battle: {
        active: true,
        enemies: [{ name: "测试小怪", id: 9001, hp: 10, maxHp: 10 }],
        players: [{ name: "角色甲", hp: 20, maxHp: 100 }],
      },
    },
  });
  const rows = battleRows(menu, sample);
  assert.deepEqual(
    rows.players.map((unit) => unit.name),
    ["角色甲"],
  );
  assert.deepEqual(
    rows.enemies.map((unit) => unit.name),
    ["测试小怪"],
  );
});

void test("a null menuState means the battle menu is not active", () => {
  const inactive = parseBattleMenu({
    battlemenu: {
      battle: true,
      menuState: null,
      actor: "角色甲",
      commands: [{ name: "攻击" }],
      players: PARTY,
      enemies: ENEMIES,
    },
  });
  assert.equal(ready(inactive), false);
  assert.equal(commandReady(inactive), false);
});

void test("one reading becomes the strategy snapshot with jobs, boss and timer", () => {
  const menu = parseBattleMenu({
    battlemenu: {
      battle: true,
      menuState: "CommandSelecting",
      actor: "角色甲",
      commands: [{ name: "攻击" }],
      players: PARTY,
      enemies: ENEMIES,
      boss: false,
      notEscape: true,
    },
  });
  const sample = parseSample({
    sample: {
      party: [
        {
          name: "角色甲",
          jobName: "白魔法师",
          hp: 40,
          maxHp: 100,
          mp: 10,
          abilities: [{ name: "测试治疗术", mp: 4, type: 1 }],
        },
      ],
      timer: { active: true, seconds: 400 },
    },
  });
  const snapshot = snapshotOf({
    menu,
    sample,
    actor: "角色甲",
    turn: 2,
    seconds: 7,
    items: { 测试药: 1 },
    events: [],
  });
  assert.equal(snapshot.actor, "角色甲");
  assert.equal(snapshot.turn, 2);
  assert.equal(snapshot.notEscape, true);
  assert.equal(snapshot.timerActive, true);
  const ally = snapshot.allies[0];
  assert.ok(ally);
  assert.equal(ally.jobName, "白魔法师");
  assert.deepEqual(ally.abilities, [{ name: "测试治疗术", mp: 4, type: 1 }]);
});

void test("battleRows falls back per side only when the menu side is null", () => {
  const sample = parseSample({
    sample: {
      battle: {
        active: true,
        players: [{ name: "角色丙", hp: 80 }],
        enemies: [{ name: "测试小怪", hp: 20 }],
      },
    },
  });
  const unreadable = parseBattleMenu({ battlemenu: { players: null, enemies: null } });
  assert.deepEqual(
    battleRows(unreadable, sample).players.map((unit) => unit.name),
    ["角色丙"],
  );

  const empty = parseBattleMenu({ battlemenu: { players: [], enemies: [] } });
  assert.deepEqual(battleRows(empty, sample), { players: [], enemies: [] });
});
