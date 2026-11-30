/**
 * Shared base for the scripted menu GameIOs. Each fake is a small state machine answering the
 * typed client's `send`/`query` calls; every call is recorded and `sleep` only moves a fake
 * clock. An op/query a fake does not implement fails loudly with its name.
 */

import type { Fields, GameIO, Reply } from "../../../../src/io/types.ts";

export type FakeCall =
  | { readonly kind: "send"; readonly op: string; readonly fields: Fields }
  | { readonly kind: "query"; readonly q: string; readonly fields: Fields };

export function keyList(fields: Fields): string[] {
  const raw = fields.keys;
  if (!Array.isArray(raw)) return [];
  return raw.filter((key): key is string => typeof key === "string");
}

/** Expand `Down*3` into three separate presses, the way the pilot agent does. */
export function expandKeys(fields: Fields): string[] {
  const keys: string[] = [];
  for (const spec of keyList(fields)) {
    const [key = "", count] = spec.split("*");
    const times = count === undefined ? 1 : Number(count);
    for (let i = 0; i < times; i++) keys.push(key);
  }
  return keys;
}

export abstract class FakeMenuIO implements GameIO {
  readonly calls: FakeCall[] = [];
  protected clock = 0;

  async send(op: string, fields: Fields = {}): Promise<Reply> {
    this.calls.push({ kind: "send", op, fields });
    return await this.answerSend(op, fields);
  }

  async query(q: string, fields: Fields = {}): Promise<Reply> {
    this.calls.push({ kind: "query", q, fields });
    return await this.answerQuery(q, fields);
  }

  runPs(): Promise<string> {
    return Promise.reject(new Error("离线不可用"));
  }

  sleep(ms: number): Promise<void> {
    this.clock += ms;
    return Promise.resolve();
  }

  now(): number {
    return this.clock;
  }

  /** Every key sequence sent, in order. */
  keys(): string[][] {
    const out: string[][] = [];
    for (const call of this.calls) {
      if (call.kind === "send" && call.op === "keys") out.push(keyList(call.fields));
    }
    return out;
  }

  /** Every key, flattened, for counting. */
  allKeys(): string[] {
    return this.keys().flat();
  }

  protected abstract answerSend(op: string, fields: Fields): Promise<Reply> | Reply;
  protected abstract answerQuery(q: string, fields: Fields): Promise<Reply> | Reply;
}
