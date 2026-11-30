/**
 * A scripted GameIO for battle-loop tests (task 14): replies registered per op/query, every
 * call recorded, and a fake clock whose sleep only moves `now`. An op with no registered
 * answer fails loudly with its name, so a test never walks down a path it did not intend to.
 * Migrated from the old repository's test/fake-pilot.ts.
 */

import type { Fields, GameIO, Reply } from "../../../../../src/io/index.ts";

export type FakeReply = Reply | ((fields: Fields) => Reply | Promise<Reply>);
export type Answer = FakeReply | FakeReply[];

interface Slot {
  readonly steps: FakeReply[];
  readonly repeat: boolean;
  index: number;
}

export type FakeCall =
  | { readonly kind: "send"; readonly op: string; readonly fields: Fields }
  | { readonly kind: "query"; readonly q: string; readonly fields: Fields };

function slotFor(answer: Answer): Slot {
  if (Array.isArray(answer)) return { steps: [...answer], repeat: false, index: 0 };
  return { steps: [answer], repeat: true, index: 0 };
}

export class FakeIO implements GameIO {
  readonly calls: FakeCall[] = [];
  private readonly answers = new Map<string, Slot>();
  private readonly queries = new Map<string, Slot>();
  private runPsAnswer: (() => string | Promise<string>) | null = null;
  private clock = 0;

  on(op: string, answer: Answer): this {
    this.answers.set(op, slotFor(answer));
    return this;
  }

  onQuery(q: string, answer: Answer): this {
    this.queries.set(q, slotFor(answer));
    return this;
  }

  onRunPs(answer: () => string | Promise<string>): this {
    this.runPsAnswer = answer;
    return this;
  }

  async send(op: string, fields: Fields = {}): Promise<Reply> {
    this.calls.push({ kind: "send", op, fields });
    const slot = this.answers.get(op);
    if (slot === undefined) throw new Error(`假 GameIO 没有注册 op「${op}」的回答`);
    return await this.next(slot, `op「${op}」`, fields);
  }

  async query(q: string, fields: Fields = {}): Promise<Reply> {
    this.calls.push({ kind: "query", q, fields });
    const slot = this.queries.get(q);
    if (slot === undefined) throw new Error(`假 GameIO 没有注册 query「${q}」的回答`);
    return await this.next(slot, `query「${q}」`, fields);
  }

  async runPs(): Promise<string> {
    if (this.runPsAnswer === null) throw new Error("假 GameIO 没有注册 runPs 的回答");
    return await this.runPsAnswer();
  }

  sleep(ms: number): Promise<void> {
    this.clock += ms;
    return Promise.resolve();
  }

  now(): number {
    return this.clock;
  }

  /** Move the fake clock without a sleep (a test that needs time to have passed). */
  advance(ms: number): void {
    this.clock += ms;
  }

  /** Every key sequence sent, in order. */
  keys(): string[][] {
    const out: string[][] = [];
    for (const call of this.calls) {
      if (call.kind !== "send" || call.op !== "keys") continue;
      const keys = call.fields.keys;
      if (Array.isArray(keys)) {
        out.push(keys.filter((key): key is string => typeof key === "string"));
      }
    }
    return out;
  }

  private async next(slot: Slot, label: string, fields: Fields): Promise<Reply> {
    const step = slot.steps[slot.index];
    if (step === undefined) throw new Error(`假 GameIO 的${label}没有更多回答`);
    if (!slot.repeat) slot.index += 1;
    if (typeof step === "function") return await step(fields);
    return step;
  }
}
