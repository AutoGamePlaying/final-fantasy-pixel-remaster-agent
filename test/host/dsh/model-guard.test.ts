import assert from "node:assert/strict";
import test from "node:test";
import {
  ALLOWED_MODELS,
  isAllowedModel,
  modelBlockedText,
  modelToolGuard,
} from "../../../src/host/dsh/model-guard.ts";
import { createFakeAgent } from "./fake.ts";

void test("只允许 deepseek-flash", () => {
  assert.deepEqual(ALLOWED_MODELS, ["deepseek-flash"]);
  assert.equal(isAllowedModel("deepseek-flash"), true);
  assert.equal(isAllowedModel("deepseek-chat"), false);
  assert.equal(isAllowedModel(undefined), false);
});

void test("别的模型给出中文拒绝理由", () => {
  const text = modelBlockedText("deepseek-chat");
  assert.match(text, /只允许.*deepseek-flash/u);
  assert.match(text, /deepseek-chat/u);
});

void test("模型守卫在允许时放行，换模型后立刻拒绝", () => {
  const fake = createFakeAgent({ model: "deepseek-flash" });
  const guard = modelToolGuard(fake.agent);
  assert.equal(guard({ name: "read_chapter_facts" } as never), undefined);

  Object.assign(fake.agent.options, { model: "deepseek-chat" });
  const denied = guard({ name: "read_chapter_facts" } as never);
  assert.ok(typeof denied === "string" && denied.includes("deepseek-flash"));
});
