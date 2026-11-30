import assert from "node:assert/strict";
import test from "node:test";
import type { Fields, Reply } from "../../../src/io/types.ts";
import {
  cast,
  changeJob,
  leaveMenu,
  optimizeEquipment,
  useItem,
} from "../../../src/skills/index.ts";
import { FakeItemMenu } from "../../fixtures/skills/menu/fake-item-menu.ts";
import { FakeJobMenu } from "../../fixtures/skills/menu/fake-job-menu.ts";
import { FakeMenuIO } from "../../fixtures/skills/menu/fake-menu-io.ts";

const PARTY = [
  { name: "角色甲", hp: 100, maxHp: 100 },
  { name: "角色乙", hp: 80, maxHp: 100, status: ["测试黑暗"] },
  { name: "角色丙", hp: 70, maxHp: 100, status: ["测试中毒"] },
];

void test("useItem cures a status from the field menu", async () => {
  const world = new FakeItemMenu({
    items: [
      { name: "测试回复药", count: 3 },
      { name: "测试解毒剂", count: 1 },
      { name: "测试眼药", count: 2 },
    ],
    members: PARTY,
    target: "角色丙",
    targetStatus: "测试中毒",
  });
  assert.equal(
    await useItem(world, "测试眼药", "角色丙"),
    "给 角色丙 用了「测试眼药」:测试中毒 治好了",
  );
  const keys = world.allKeys();
  assert.deepEqual(keys.slice(0, 9), [
    "Tab",
    "Down",
    "Enter",
    "Enter",
    "Down",
    "Enter",
    "Down",
    "Down",
    "Enter",
  ]);
});

void test("useItem reaches a right-column item deep in a two-column list", async () => {
  const items = Array.from({ length: 11 }, (_, index) => ({
    name: `测试道具${index + 1}`,
    count: 1,
  }));
  items.push({ name: "测试眼药", count: 1 });
  const world = new FakeItemMenu({
    items,
    members: PARTY,
    target: "角色丙",
    targetStatus: "测试中毒",
  });
  assert.equal(
    await useItem(world, "测试眼药", "角色丙"),
    "给 角色丙 用了「测试眼药」:测试中毒 治好了",
  );
  const keys = world.allKeys();
  assert.ok(keys.filter((key) => key === "Down").length >= 7);
  assert.ok(keys.includes("Right"));
});

void test("useItem infers a three-column list instead of hard-coding two", async () => {
  const items = Array.from({ length: 7 }, (_, index) => ({
    name: `测试道具${index + 1}`,
    count: 1,
  }));
  items[5] = { name: "测试眼药", count: 1 };
  const world = new FakeItemMenu({
    items,
    members: PARTY,
    target: "角色丙",
    targetStatus: "测试中毒",
    columns: 3,
  });
  assert.equal(
    await useItem(world, "测试眼药", "角色丙"),
    "给 角色丙 用了「测试眼药」:测试中毒 治好了",
  );
});

void test("useItem reaches the last row of an odd-length grid", async () => {
  const items = Array.from({ length: 30 }, (_, index) => ({
    name: `测试道具${index + 1}`,
    count: 1,
  }));
  items.push({ name: "测试眼药", count: 1 });
  const world = new FakeItemMenu({
    items,
    members: PARTY,
    target: "角色丙",
    targetStatus: "测试中毒",
  });
  assert.equal(
    await useItem(world, "测试眼药", "角色丙"),
    "给 角色丙 用了「测试眼药」:测试中毒 治好了",
  );
  assert.ok(world.allKeys().filter((key) => key === "Down").length >= 17);
});

void test("useItem steers back from the end of the list to an early item", async () => {
  const items = Array.from({ length: 31 }, (_, index) => ({
    name: `测试道具${index + 1}`,
    count: 1,
  }));
  items[1] = { name: "测试眼药", count: 1 };
  const world = new FakeItemMenu({
    items,
    members: PARTY,
    target: "角色丙",
    targetStatus: "测试中毒",
    cursor: 30,
  });
  assert.equal(
    await useItem(world, "测试眼药", "角色丙"),
    "给 角色丙 用了「测试眼药」:测试中毒 治好了",
  );
  const keys = world.allKeys();
  assert.ok(keys.filter((key) => key === "Up").length >= 14);
  assert.ok(keys.includes("Left"));
});

void test("useItem reports the stuck item rows and keys to the error log", async () => {
  const world = new FakeItemMenu({
    items: [
      { name: "测试回复药", count: 2 },
      { name: "测试解毒剂", count: 1 },
      { name: "测试眼药", count: 1 },
    ],
    members: PARTY,
    target: "角色丙",
    targetStatus: "测试中毒",
    stuck: true,
  });
  const reports: string[] = [];
  await assert.rejects(
    useItem(world, "测试眼药", "角色丙", (message) => reports.push(message)),
    /光标没能移到「测试眼药」/,
  );
  const text = reports.join("\n");
  assert.match(text, /use_item 定位失败:目标「测试眼药」第 2 行/);
  assert.match(text, /listCursor=0/);
  assert.match(text, /focus=无/);
  assert.match(text, /键=Tab→Down→Enter×2→Down×3/);
  assert.match(text, /道具行 1:0:测试回复药×2,1:测试解毒剂×1,2:测试眼药×1/);
});

void test("useItem says the bag has no such item without pressing a key", async () => {
  const world = new FakeItemMenu({
    items: [{ name: "测试回复药", count: 1 }],
    members: PARTY,
    target: "角色丙",
    targetStatus: "测试中毒",
  });
  await assert.rejects(useItem(world, "测试眼药", "角色丙"), /包里没有「测试眼药」/);
  assert.deepEqual(world.keys(), []);
});

void test("useItem says the target is not in the party without pressing a key", async () => {
  const world = new FakeItemMenu({
    items: [{ name: "测试眼药", count: 1 }],
    members: PARTY,
    target: "角色丙",
    targetStatus: "测试中毒",
  });
  await assert.rejects(useItem(world, "测试眼药", "角色丁"), /队伍里没有「角色丁」/);
  assert.deepEqual(world.keys(), []);
});

type CastStage = "closed" | "top" | "types" | "list" | "target" | "done";

class FakeCastMenu extends FakeMenuIO {
  stage: CastStage = "closed";
  abilityCursor = 0;
  targetCursor = 0;
  casterMp = 10;
  patientHp = 50;
  forceGrey = false;

  protected answerSend(op: string, fields: Fields): Reply {
    if (op === "leave") {
      this.stage = "closed";
      return { ok: true, presses: 1, pos: { state: "Player" } };
    }
    if (op === "pos") return { pos: { state: this.stage === "closed" ? "Player" : "Menu" } };
    if (op === "keys") {
      const keys = Array.isArray(fields.keys) ? fields.keys : [];
      for (const key of keys) {
        if (typeof key !== "string") continue;
        this.step(key);
      }
      return { ok: true };
    }
    throw new Error(`假魔法菜单没有 op「${op}」`);
  }

  protected answerQuery(q: string): Reply {
    if (q === "sample") {
      return {
        sample: {
          party: [
            { name: "角色甲", hp: this.patientHp, maxHp: 100, mp: 5 },
            { name: "角色乙", hp: 80, maxHp: 100, mp: this.casterMp },
          ],
        },
      };
    }
    if (q === "menu") return { menu: this.menu() };
    if (q === "textinput") return { textinput: { open: false, fields: [] } };
    throw new Error(`假魔法菜单没有 query「${q}」`);
  }

  private step(key: string): void {
    if (key === "Tab") {
      this.stage = "top";
      return;
    }
    if (key === "Backspace") {
      this.stage = this.stage === "target" ? "list" : this.stage === "list" ? "types" : "closed";
      return;
    }
    if (this.stage === "top" && key === "Enter") this.stage = "types";
    else if (this.stage === "types" && key === "Enter") this.stage = "list";
    else if (this.stage === "list") {
      if (key === "Right") this.abilityCursor = Math.min(1, this.abilityCursor + 1);
      if (key === "Left") this.abilityCursor = Math.max(0, this.abilityCursor - 1);
      if (key === "Down") this.abilityCursor = Math.min(1, this.abilityCursor + 2);
      if (key === "Up") this.abilityCursor = Math.max(0, this.abilityCursor - 2);
      if (key === "Enter") this.stage = "target";
    } else if (this.stage === "target") {
      if (key === "Down") this.targetCursor = Math.min(1, this.targetCursor + 1);
      if (key === "Up") this.targetCursor = Math.max(0, this.targetCursor - 1);
      if (key === "Enter") {
        this.casterMp -= 4;
        this.patientHp = Math.min(100, this.patientHp + 50);
        this.stage = "done";
      }
    }
  }

  private menu(): Reply {
    const top = {
      open: this.stage !== "closed",
      commands: [{ id: "Magic", name: "魔法" }],
      cursor: 0,
    };
    const magic = {
      character: "角色乙",
      commands: [{ name: "测试白魔法", enabled: true }],
      commandCursor: 0,
    };
    if (this.stage === "top") return top;
    if (this.stage === "types") return { ...top, state: "Magic", magic };
    if (this.stage === "list" || this.stage === "target" || this.stage === "done") {
      return {
        ...top,
        state: "Magic",
        magic: {
          ...magic,
          state: "MagicList",
          abilities: [
            { name: "<IC_WM>测试治疗术", id: 10, mp: 4, usable: !this.forceGrey },
            { name: "<IC_WM>测试闪雷术", id: 11, mp: 6, usable: !this.forceGrey },
          ],
          contentIds: [9, 10, 11],
          abilityCursor: this.abilityCursor,
          ...(this.stage === "target" || this.stage === "done"
            ? {
                targets: [
                  { name: "角色甲", hp: this.patientHp, maxHp: 100 },
                  { name: "角色乙", hp: 80, maxHp: 100 },
                ],
                targetCursor: this.targetCursor,
                targetMode: "Single",
              }
            : {}),
        },
      };
    }
    return { open: false };
  }
}

void test("cast walks the magic types, the slot grid and the target list", async () => {
  const world = new FakeCastMenu();
  assert.match(await cast(world, "角色乙", "测试治疗术", "角色甲"), /HP 50→100,MP 10→6/);
});

void test("cast says the caster is short of MP when a grey spell costs more", async () => {
  const world = new FakeCastMenu();
  world.casterMp = 0;
  await assert.rejects(cast(world, "角色乙", "测试治疗术", "角色甲"), /MP 0,不够放「测试治疗术」/);
});

void test("cast does not guess battle-only when the grey spell has no reason data", async () => {
  const world = new FakeCastMenu();
  world.forceGrey = true;
  await assert.rejects(
    cast(world, "角色乙", "测试治疗术", "角色甲"),
    /菜单里「测试治疗术」是灰的,原因读不到/,
  );
});

const JOBS = [
  { name: "测试无职", id: 0 },
  { name: "测试骑士", id: 1 },
  { name: "测试法师", id: 2 },
  { name: "测试盗贼", id: 3 },
  { name: "测试龙骑", id: 4 },
  { name: "测试魔导士", id: 5 },
  { name: "测试猎人", id: 6 },
  { name: "测试忍者", id: 7, enabled: false },
];

const JOB_MEMBERS = [
  { name: "角色甲", jobName: "测试骑士" },
  { name: "角色乙", jobName: "测试法师" },
  { name: "角色丙", jobName: "测试盗贼" },
];

function jobMenu(): FakeJobMenu {
  return new FakeJobMenu({ members: JOB_MEMBERS, jobs: JOBS, columns: 4 });
}

void test("changeJob changes a job and puts the strongest equipment back on", async () => {
  const world = jobMenu();
  assert.equal(
    await changeJob(world, "角色甲", "测试龙骑"),
    "角色甲 换成了测试龙骑,已重新装备最强",
  );
  assert.equal(world.members[0]?.jobName, "测试龙骑");
});

void test("changeJob walks to a job on another row of the grid", async () => {
  const world = jobMenu();
  assert.equal(
    await changeJob(world, "角色乙", "测试猎人"),
    "角色乙 换成了测试猎人,已重新装备最强",
  );
  assert.equal(world.members[1]?.jobName, "测试猎人");
});

void test("changeJob says the member already has that job without pressing a key", async () => {
  const world = jobMenu();
  await assert.rejects(changeJob(world, "角色甲", "测试骑士"), /已经是「测试骑士」了/);
  assert.deepEqual(world.keys(), []);
});

void test("changeJob accepts 魔法师 for the game's 魔导士 suffix", async () => {
  const world = jobMenu();
  assert.equal(
    await changeJob(world, "角色甲", "测试魔法师"),
    "角色甲 换成了测试魔导士,已重新装备最强",
  );
  assert.equal(world.members[0]?.jobName, "测试魔导士");
});

void test("changeJob says a job is not unlocked yet", async () => {
  const world = jobMenu();
  await assert.rejects(changeJob(world, "角色甲", "测试忍者"), /测试忍者 还没解锁/);
  assert.equal(world.members[0]?.jobName, "测试骑士");
});

void test("changeJob lists the jobs it can see when the name does not match", async () => {
  const world = jobMenu();
  await assert.rejects(
    changeJob(world, "角色甲", "测试洋葱"),
    /没有「测试洋葱」这个职业,有:测试无职、测试骑士/,
  );
});

void test("optimizeEquipment reads the changed slots and leaves the menu", async () => {
  const world = jobMenu();
  assert.equal(
    await optimizeEquipment(world),
    "最强装备:角色甲:测试帽→测试头盔、测试衣→测试铠甲;" +
      "角色乙:测试帽→测试头盔、测试衣→测试铠甲;" +
      "角色丙:测试帽→测试头盔、测试衣→测试铠甲",
  );
  assert.deepEqual(world.equipment[0], ["测试头盔", "测试铠甲"]);
});

void test("leaveMenu reports the blocker and the state it stopped on", async () => {
  class BlockedJobMenu extends FakeJobMenu {
    protected override answerSend(op: string, fields: Fields): Reply {
      if (op !== "leave") return super.answerSend(op, fields);
      return { ok: false, error: "locked", pos: { state: "Menu" } };
    }
  }
  const world = new BlockedJobMenu({ members: JOB_MEMBERS, jobs: JOBS, columns: 4 });
  assert.equal(await leaveMenu(world), "没能退出:locked(状态 Menu)");
  const last = world.calls.at(-1);
  assert.equal(last?.kind === "send" ? last.op : "", "leave");
});

void test("leaveMenu sends the pilot's leave op instead of pressing its own keys", async () => {
  const world = jobMenu();
  // Open the menu first: Tab puts the fake into the top command row.
  await world.send("keys", { keys: ["Tab"] });
  assert.equal(await leaveMenu(world), "已回到地图(按了 1 次返回)");
  const last = world.calls.at(-1);
  if (last?.kind !== "send") throw new Error("leaveMenu 没有发 leave op");
  assert.equal(last.op, "leave");
  assert.deepEqual(world.keys(), [["Tab"]]);
});
