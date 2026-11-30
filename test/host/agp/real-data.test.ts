import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { access } from "node:fs/promises";
import { join } from "node:path";
import { StringDecoder } from "node:string_decoder";
import test from "node:test";
import type { JsonRpcResponse, JsonRpcSuccessResponse } from "../../../src/host/agp/index.ts";
import { REPO } from "../../../src/shared/index.ts";

async function exists(path: string): Promise<boolean> {
  try {
    await access(path);
    return true;
  } catch {
    return false;
  }
}

const DEPS = process.env.FFPR_DEPS;
const ENTRY = join(REPO, "src", "host", "cli", "agp-module.ts");
const AVAILABLE =
  DEPS !== undefined &&
  (await exists(join(DEPS, "ff5", "files", "Data", "Master", "script.csv"))) &&
  (await exists(join(DEPS, "knowledge", "ff5", "files", "summary.json")));

class LineQueue {
  private readonly ready: string[] = [];
  private readonly waiters: ((line: string) => void)[] = [];
  private readonly decoder = new StringDecoder("utf8");
  private buffer = "";
  private closed = false;

  push(chunk: Buffer): void {
    this.buffer += this.decoder.write(chunk);
    let index = this.buffer.indexOf("\n");
    while (index >= 0) {
      const line = this.buffer.slice(0, index).replace(/\r$/u, "");
      this.buffer = this.buffer.slice(index + 1);
      this.deliver(line);
      index = this.buffer.indexOf("\n");
    }
  }

  finish(): void {
    const rest = (this.buffer + this.decoder.end()).replace(/\r$/u, "");
    this.buffer = "";
    if (rest !== "") this.deliver(rest);
    this.closed = true;
  }

  nextLine(): Promise<string> {
    const queued = this.ready.shift();
    if (queued !== undefined) return Promise.resolve(queued);
    if (this.closed) return Promise.reject(new Error("子进程 stdout 已提前关闭"));
    return new Promise<string>((resolve) => {
      this.waiters.push(resolve);
    });
  }

  remaining(): readonly string[] {
    return this.ready;
  }

  private deliver(line: string): void {
    const waiter = this.waiters.shift();
    if (waiter !== undefined) waiter(line);
    else this.ready.push(line);
  }
}

void test(
  "真实数据子进程：agp-module.ts ff5 依次初始化、列工具、读第 1 章事实单并正常退出",
  { timeout: 120_000 },
  async (t) => {
    if (DEPS === undefined || !AVAILABLE) {
      t.skip("没有设置 FFPR_DEPS 或缺少真实导出数据，跳过");
      return;
    }

    const child = spawn(process.execPath, [ENTRY, "ff5"], {
      cwd: REPO,
      env: { ...process.env, FFPR_DEPS: DEPS },
      stdio: ["pipe", "pipe", "pipe"],
    });

    const stdoutLines = new LineQueue();
    let stderrText = "";
    child.stdout.on("data", (chunk: Buffer) => {
      stdoutLines.push(chunk);
    });
    child.stdout.on("end", () => {
      stdoutLines.finish();
    });
    child.stderr.on("data", (chunk: Buffer) => {
      stderrText += chunk.toString("utf8");
    });

    const send = async (request: Record<string, unknown>): Promise<JsonRpcSuccessResponse> => {
      child.stdin.write(`${JSON.stringify(request)}\n`);
      const rawLine = await stdoutLines.nextLine();
      const parsed = JSON.parse(rawLine) as JsonRpcResponse;
      assert.equal(parsed.jsonrpc, "2.0");
      assert.equal(parsed.id, request.id);
      assert.ok("result" in parsed, `子进程返回错误：${rawLine}\nstderr:\n${stderrText}`);
      return parsed;
    };

    try {
      const initialized = await send({
        jsonrpc: "2.0",
        id: 1,
        method: "initialize",
        params: {
          protocol_version: "1.0",
          client_name: "agp-real-test",
          client_version: "0.1.0",
        },
      });
      const info = (initialized.result as { info: Record<string, string> }).info;
      assert.equal(info.game_id, "ff5");
      assert.equal(info.toolset_version, "ffpr-planning-1");

      const listed = await send({
        jsonrpc: "2.0",
        id: 2,
        method: "tools/list",
        params: {},
      });
      const tools = (listed.result as { tools: { name: string }[] }).tools;
      assert.deepEqual(
        tools.map((tool) => tool.name),
        ["read_chapter_facts", "read_guide", "submit_chapter_plan", "chapter_status"],
      );

      const called = await send({
        jsonrpc: "2.0",
        id: 3,
        method: "tools/call",
        params: {
          name: "read_chapter_facts",
          args: { chapter: 1 },
          run_id: "01935d00-0000-7000-8000-000000000101",
        },
      });
      const output = (
        called.result as {
          output: { is_error: boolean; content: { type: string; text: string }[] };
        }
      ).output;
      assert.equal(output.is_error, false, output.content[0]?.text ?? "");
      const factText = output.content[0]?.text ?? "";
      assert.ok(factText.trim().length > 0, "第 1 章事实单文本不应为空");
      assert.match(factText, /第 1 章事实单/u);

      child.stdin.end();
      const exitCode = await new Promise<number | null>((resolve, reject) => {
        child.once("error", reject);
        child.once("close", (code) => {
          resolve(code);
        });
      });
      assert.equal(exitCode, 0, `子进程非 0 退出，stderr:\n${stderrText}`);
      assert.deepEqual(stdoutLines.remaining(), []);
    } finally {
      if (child.exitCode === null) {
        child.kill();
      }
    }
  },
);
