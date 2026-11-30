import assert from "node:assert/strict";
import test from "node:test";
import { Config } from "../../../src/host/dsh/config.ts";

void test("默认是 FF5，数值都有默认值", () => {
  const config = Config({});
  assert.equal(config.game, "ff5");
  assert.equal(config.execute, "none");
  assert.equal(config.factsLimit, 32_000);
  assert.equal(config.guideLimit, 20_000);
  assert.equal(config.toolTimeoutMs, 120_000);
  assert.equal(config.submitTimeoutMs, 300_000);
  assert.equal(config.preflightTimeoutMs, 120_000);
});

void test("作品键会归一成小写并接受六作", () => {
  assert.equal(Config({ game: "FF1" }).game, "ff1");
  assert.equal(Config({ game: "ff6" }).game, "ff6");
});

void test("未知作品在配置阶段就报错", () => {
  assert.throws(() => Config({ game: "ff7" }), /未知的作品/u);
});

void test("执行开关只接受 none、sim、live，默认 none", () => {
  assert.equal(Config({}).execute, "none");
  assert.equal(Config({ execute: "sim" }).execute, "sim");
  assert.equal(Config({ execute: "live" }).execute, "live");
  assert.throws(() => Config({ execute: "real" } as never), /execute|none|sim|live/u);
});

void test("可调数值可以覆盖", () => {
  const config = Config({
    execute: "sim",
    factsLimit: 1000,
    guideLimit: 2000,
    toolTimeoutMs: 5,
    submitTimeoutMs: 6,
    preflightTimeoutMs: 7,
  });
  assert.equal(config.execute, "sim");
  assert.deepEqual(
    [
      config.factsLimit,
      config.guideLimit,
      config.toolTimeoutMs,
      config.submitTimeoutMs,
      config.preflightTimeoutMs,
    ],
    [1000, 2000, 5, 6, 7],
  );
});
