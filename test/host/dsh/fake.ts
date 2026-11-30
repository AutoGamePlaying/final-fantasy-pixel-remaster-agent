/**
 * Test doubles for the dsh plugin (M8): a recording agent scope and a recording host context.
 * They implement only what the plugin calls, so tests exercise registration, guards, prompt
 * sections and restrictions without starting dsh or importing a model adapter.
 */

import type { Context } from "@deepseek-ai/cordis";
import type { Agent } from "@deepseek-ai/dsh-agent";
import type { ToolSchema } from "@deepseek-ai/dsh-llm";
import type { PromptSection, SystemPrompt } from "@deepseek-ai/dsh-system-prompt";
import type { ToolDefinition, ToolGuard, ToolRestriction } from "@deepseek-ai/dsh-tools";

export interface FakeAgentScope {
  readonly agent: Agent;
  readonly tools: Map<string, ToolDefinition>;
  readonly guards: ToolGuard[];
  readonly restrictions: ToolRestriction[];
  readonly sections: PromptSection[];
  readonly disposers: (() => void)[];
  readonly suppressed: { count: number };
  readonly ctx: Context;
}

export interface FakeAgentOptions {
  readonly id?: string;
  readonly model?: string;
  /** Global tools the plugin inherits and must hide. */
  readonly inherited?: readonly string[];
}

function toolSchema(name: string): ToolSchema {
  return { name, description: name, parameters: { type: "object", properties: {} } };
}

export function createFakeAgent(options: FakeAgentOptions = {}): FakeAgentScope {
  const tools = new Map<string, ToolDefinition>();
  const guards: ToolGuard[] = [];
  const restrictions: ToolRestriction[] = [];
  const sections: PromptSection[] = [];
  const disposers: (() => void)[] = [];
  const suppressed = { count: 0 };
  const inherited = (options.inherited ?? []).map(toolSchema);

  const ctx = {
    tools: {
      register(definition: ToolDefinition): () => void {
        tools.set(definition.name, definition);
        return () => {
          tools.delete(definition.name);
        };
      },
      guard(guard: ToolGuard): () => void {
        guards.push(guard);
        return () => {
          const index = guards.indexOf(guard);
          if (index >= 0) guards.splice(index, 1);
        };
      },
      restrict(filter: ToolRestriction): () => void {
        restrictions.push(filter);
        return () => {
          const index = restrictions.indexOf(filter);
          if (index >= 0) restrictions.splice(index, 1);
        };
      },
      schemas: (): readonly ToolSchema[] => inherited,
    },
    systemPrompt: {
      section(section: PromptSection): () => void {
        sections.push(section);
        return () => {
          const index = sections.indexOf(section);
          if (index >= 0) sections.splice(index, 1);
        };
      },
      suppressRuntimeContext(): () => void {
        suppressed.count += 1;
        return () => {
          suppressed.count -= 1;
        };
      },
      getSectionOrder: (): number => 500,
    } satisfies Partial<SystemPrompt>,
    effect<T>(effect: () => T): T {
      const value = effect();
      if (typeof value === "function") disposers.push(value as () => void);
      return value;
    },
  };

  const agent = {
    id: options.id ?? "test-agent",
    options: { provider: "deepseek", model: options.model },
    ctx,
  } as unknown as Agent;
  return {
    agent,
    tools,
    guards,
    restrictions,
    sections,
    disposers,
    suppressed,
    ctx: ctx as unknown as Context,
  };
}

export interface FakeRoot {
  readonly ctx: Context;
  readonly logs: string[];
  readonly disposers: (() => unknown)[];
  on(event: string, handler: (...args: never[]) => unknown): () => void;
  emit(event: string, ...args: readonly unknown[]): Promise<void>;
}

export function createFakeRoot(): FakeRoot {
  const handlers = new Map<string, ((...args: never[]) => unknown)[]>();
  const logs: string[] = [];
  const disposers: (() => unknown)[] = [];
  const root = {
    ctx: undefined as unknown as Context,
    logs,
    disposers,
    on(event: string, handler: (...args: never[]) => unknown): () => void {
      const list = handlers.get(event) ?? [];
      list.push(handler);
      handlers.set(event, list);
      return () => {
        const index = list.indexOf(handler);
        if (index >= 0) list.splice(index, 1);
      };
    },
    async emit(event: string, ...args: readonly unknown[]): Promise<void> {
      for (const handler of handlers.get(event) ?? []) {
        await (handler as (...values: readonly unknown[]) => unknown)(...args);
      }
    },
  };
  const ctx = {
    ...root,
    effect(execute: () => unknown): () => unknown {
      const value = execute();
      if (typeof value === "function") disposers.push(value as () => unknown);
      return () => undefined;
    },
    inject: () => undefined,
    logger: () => ({
      info: (message: string) => {
        logs.push(`info:${message}`);
      },
      warn: (message: string) => {
        logs.push(`warn:${message}`);
      },
    }),
  };
  root.ctx = ctx as unknown as Context;
  return root;
}
