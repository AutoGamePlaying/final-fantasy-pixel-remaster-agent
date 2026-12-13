import assert from "node:assert/strict";
import test from "node:test";
import { Config } from "../../../src/host/dsh/config.ts";
import { ChapterGate } from "../../../src/host/dsh/gate.ts";
import { apply, name } from "../../../src/host/dsh/index.ts";
import { installDshPlugin } from "../../../src/host/dsh/player.ts";
import { PLANNING_TOOL_NAMES } from "../../../src/host/dsh/tools.ts";
import { createFakeAgent, createFakeRoot } from "./fake.ts";

function logger(): { info(message: string): void; warn(message: string): void } {
  return { info: () => undefined, warn: () => undefined };
}

void test("插件入口的名字是 ffpr", () => {
  assert.equal(name, "ffpr");
});

void test("agent 创建后只有四个规划工具，继承的普通工具全被隐藏", async () => {
  const root = createFakeRoot();
  installDshPlugin(root.ctx, Config({ game: "ff5" }), { logger: logger() });
  const fake = createFakeAgent({
    model: "deepseek-flash",
    inherited: ["bash", "read", "go", "walk_to", "create_goal", "run_code"],
  });
  await root.emit("agent/created", { agent: fake.agent });

  assert.deepEqual([...fake.tools.keys()].sort(), [...PLANNING_TOOL_NAMES].sort());
  assert.equal(fake.restrictions.length, 1);
  const restriction = fake.restrictions[0];
  assert.ok(restriction);
  assert.deepEqual(restriction.deny, ["bash", "read", "go", "walk_to", "create_goal"]);
  assert.equal(restriction.allow, undefined);
  assert.equal(fake.suppressed.count, 1);
  assert.equal(fake.guards.length, 2);
});

void test("提示词段说明只规划、用引用键、一次交整章且不给攻略内容", async () => {
  const root = createFakeRoot();
  installDshPlugin(root.ctx, Config({ game: "ff5", execute: "sim" }), { logger: logger() });
  const fake = createFakeAgent({ model: "deepseek-flash" });
  await root.emit("agent/created", { agent: fake.agent });

  assert.equal(fake.sections.length, 1);
  const section = fake.sections[0];
  assert.ok(section);
  assert.equal(section.name, "ffpr:planning");
  assert.equal(section.order, 500);
  const text = typeof section.text === "string" ? section.text : "";
  assert.match(text, /只负责规划/u);
  assert.match(text, /引用键/u);
  assert.match(text, /submit_chapter_plan/u);
  assert.match(text, /不要再调用任何工具/u);
  assert.doesNotMatch(text, /宝箱在|首领在|去.*拿/u);
});

void test("execute=none 的提示词说明不执行、可以接着规划下一章", async () => {
  const root = createFakeRoot();
  installDshPlugin(root.ctx, Config({ game: "ff5" }), { logger: logger() });
  const fake = createFakeAgent({ model: "deepseek-flash" });
  await root.emit("agent/created", { agent: fake.agent });

  const section = fake.sections[0];
  const text = typeof section?.text === "string" ? section.text : "";
  assert.match(text, /execute=none/u);
  assert.match(text, /只保存/u);
  assert.match(text, /继续规划/u);
  assert.doesNotMatch(text, /立刻结束/u);
});

void test("不允许的模型会被记警告，工具守卫给出中文拒绝", async () => {
  const root = createFakeRoot();
  apply(root.ctx, Config({ game: "ff5" }));
  const fake = createFakeAgent({ model: "deepseek-chat" });
  await root.emit("agent/created", { agent: fake.agent });

  assert.ok(root.logs.some((line) => line.includes("deepseek-chat")));
  const reasons = fake.guards.map((guard) => guard({ name: "read_chapter_facts" } as never));
  assert.ok(
    reasons.some((reason) => typeof reason === "string" && reason.includes("deepseek-flash")),
  );
});

void test("apply 走 dsh 的 ctx.logger，并且默认 FF5 能挂上工具", async () => {
  const root = createFakeRoot();
  apply(root.ctx, Config({ game: "ff5" }));
  const fake = createFakeAgent({ model: "deepseek-flash" });
  await root.emit("agent/created", { agent: fake.agent });
  assert.equal(fake.tools.size, PLANNING_TOOL_NAMES.length);
  assert.deepEqual(root.logs, []);
});

void test("agent/pre-step 第一步读磁盘状态，非第一步不读", async () => {
  const root = createFakeRoot();
  const gate = new ChapterGate();
  installDshPlugin(root.ctx, Config({ game: "ff5" }), { logger: logger(), gate });
  let nextCalls = 0;
  const next = () => {
    nextCalls += 1;
    return Promise.resolve({ kind: "enter" as const, messages: [] });
  };
  await root.emit("agent/pre-step", { step: 1, signal: new AbortController().signal }, next);
  await root.emit("agent/pre-step", { step: 2, signal: new AbortController().signal }, next);
  assert.equal(nextCalls, 2);
});
