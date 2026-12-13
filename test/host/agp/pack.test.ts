/**
 * Validates the AGP game pack under `pack/` against `agp/docs/packs.md` (v1):
 * required fields, lowercase repository pack id, allowed variable syntax, and
 * existence of every prompt file referenced by agent presets.
 */

import assert from "node:assert/strict";
import { readdir, readFile, stat } from "node:fs/promises";
import { isAbsolute, join, relative, resolve } from "node:path";
import test from "node:test";
import { TOOLSET_VERSION } from "../../../src/host/agp/index.ts";
import { parseAgpCliArguments } from "../../../src/host/cli/agp-module.ts";
import { isRecord, REPO } from "../../../src/shared/index.ts";

const REPO_NAME = "final-fantasy-pixel-remaster-agent";
const PACK_DIR = join(REPO, "pack");
const PACK_TOML_PATH = join(PACK_DIR, "pack.toml");
const AGENTS_DIR = join(PACK_DIR, "agents");

const ALLOWED_REQUIRE_KINDS = new Set(["file", "dir", "env", "ue4ss", "ue4ss-mod", "command"]);
const ALLOWED_POLICY_CATEGORIES = new Set(["data", "plan", "action", "status", "save"]);
const FIXED_VARIABLES = new Set(["AGP_HOME", "PACK_DIR", "GAME_DIR"]);
const ENV_VARIABLE_PATTERN = /^env:[A-Za-z_][A-Za-z0-9_]*$/;
const COMMAND_NAME_PATTERN = /^\S+$/;
const MIN_VERSION_PATTERN = /^\d+(?:\.\d+)*$/;
const BARE_KEY_PATTERN = /^[A-Za-z0-9_-]+$/;
const INTEGER_PATTERN = /^[+-]?\d(?:_?\d)*$/;

interface TomlCursor {
  readonly text: string;
  index: number;
}

function skipInlineSpaces(cursor: TomlCursor): void {
  while (cursor.index < cursor.text.length) {
    const ch = cursor.text[cursor.index];
    if (ch !== " " && ch !== "\t") break;
    cursor.index += 1;
  }
}

function skipComment(cursor: TomlCursor): void {
  if (cursor.text[cursor.index] !== "#") return;
  while (cursor.index < cursor.text.length && cursor.text[cursor.index] !== "\n") {
    cursor.index += 1;
  }
}

function skipWhitespaceAndComments(cursor: TomlCursor): void {
  while (cursor.index < cursor.text.length) {
    const ch = cursor.text[cursor.index];
    if (ch === " " || ch === "\t" || ch === "\r" || ch === "\n") {
      cursor.index += 1;
    } else if (ch === "#") {
      skipComment(cursor);
    } else {
      break;
    }
  }
}

function expectLineEnd(cursor: TomlCursor): void {
  skipInlineSpaces(cursor);
  skipComment(cursor);
  if (cursor.index >= cursor.text.length) return;
  if (cursor.text[cursor.index] === "\r") cursor.index += 1;
  if (cursor.index < cursor.text.length && cursor.text[cursor.index] !== "\n") {
    throw new Error(`TOML 行尾存在多余字符（位置 ${cursor.index}）`);
  }
  if (cursor.text[cursor.index] === "\n") cursor.index += 1;
}

function parseKey(cursor: TomlCursor): string {
  skipInlineSpaces(cursor);
  if (cursor.text[cursor.index] === '"') return parseBasicString(cursor);
  if (cursor.text[cursor.index] === "'") return parseLiteralString(cursor);
  const start = cursor.index;
  while (cursor.index < cursor.text.length) {
    const ch = cursor.text[cursor.index];
    if (ch === undefined || !BARE_KEY_PATTERN.test(ch)) break;
    cursor.index += 1;
  }
  const key = cursor.text.slice(start, cursor.index);
  if (key.length === 0) {
    throw new Error(`TOML 缺少键名（位置 ${cursor.index}）`);
  }
  return key;
}

function decodeEscape(ch: string | undefined, position: number): string {
  switch (ch) {
    case '"':
      return '"';
    case "\\":
      return "\\";
    case "n":
      return "\n";
    case "r":
      return "\r";
    case "t":
      return "\t";
    default:
      throw new Error(`TOML 字符串包含不支持的转义字符（位置 ${position}）`);
  }
}

function parseBasicString(cursor: TomlCursor): string {
  cursor.index += 1;
  let result = "";
  while (cursor.index < cursor.text.length) {
    const ch = cursor.text[cursor.index];
    cursor.index += 1;
    if (ch === '"') return result;
    if (ch === "\n" || ch === "\r") {
      throw new Error(`TOML 基本字符串未闭合（位置 ${cursor.index}）`);
    }
    if (ch === "\\") {
      result += decodeEscape(cursor.text[cursor.index], cursor.index);
      cursor.index += 1;
    } else if (ch !== undefined) {
      result += ch;
    }
  }
  throw new Error("TOML 基本字符串在文件末尾未闭合");
}

function parseLiteralString(cursor: TomlCursor): string {
  cursor.index += 1;
  const start = cursor.index;
  while (cursor.index < cursor.text.length) {
    const ch = cursor.text[cursor.index];
    if (ch === "'") {
      const value = cursor.text.slice(start, cursor.index);
      cursor.index += 1;
      return value;
    }
    if (ch === "\n" || ch === "\r") {
      throw new Error(`TOML 字面量字符串未闭合（位置 ${cursor.index}）`);
    }
    cursor.index += 1;
  }
  throw new Error("TOML 字面量字符串在文件末尾未闭合");
}

function parseArray(cursor: TomlCursor): unknown[] {
  cursor.index += 1;
  const items: unknown[] = [];
  while (cursor.index < cursor.text.length) {
    skipWhitespaceAndComments(cursor);
    if (cursor.text[cursor.index] === "]") {
      cursor.index += 1;
      return items;
    }
    items.push(parseValue(cursor));
    skipWhitespaceAndComments(cursor);
    const ch = cursor.text[cursor.index];
    if (ch === ",") {
      cursor.index += 1;
    } else if (ch === "]") {
      cursor.index += 1;
      return items;
    } else {
      throw new Error(`TOML 数组缺少逗号或右括号（位置 ${cursor.index}）`);
    }
  }
  throw new Error("TOML 数组在文件末尾未闭合");
}

function parseInlineTable(cursor: TomlCursor): Record<string, unknown> {
  cursor.index += 1;
  const table: Record<string, unknown> = {};
  skipInlineSpaces(cursor);
  if (cursor.text[cursor.index] === "}") {
    cursor.index += 1;
    return table;
  }
  while (cursor.index < cursor.text.length) {
    const key = parseKey(cursor);
    skipInlineSpaces(cursor);
    if (cursor.text[cursor.index] !== "=") {
      throw new Error(`TOML 行内表缺少等号（位置 ${cursor.index}）`);
    }
    cursor.index += 1;
    if (Object.hasOwn(table, key)) {
      throw new Error(`TOML 行内表存在重复键「${key}」`);
    }
    table[key] = parseValue(cursor);
    skipInlineSpaces(cursor);
    const ch = cursor.text[cursor.index];
    if (ch === ",") {
      cursor.index += 1;
      skipInlineSpaces(cursor);
    } else if (ch === "}") {
      cursor.index += 1;
      return table;
    } else {
      throw new Error(`TOML 行内表缺少逗号或右花括号（位置 ${cursor.index}）`);
    }
  }
  throw new Error("TOML 行内表在文件末尾未闭合");
}

function parseScalar(cursor: TomlCursor): boolean | number {
  const start = cursor.index;
  while (cursor.index < cursor.text.length) {
    const ch = cursor.text[cursor.index];
    if (
      ch === undefined ||
      ch === " " ||
      ch === "\t" ||
      ch === "\r" ||
      ch === "\n" ||
      ch === "#" ||
      ch === "," ||
      ch === "]" ||
      ch === "}"
    ) {
      break;
    }
    cursor.index += 1;
  }
  const token = cursor.text.slice(start, cursor.index);
  if (token === "true") return true;
  if (token === "false") return false;
  if (INTEGER_PATTERN.test(token)) {
    const parsed = Number(token.replaceAll("_", ""));
    if (!Number.isSafeInteger(parsed)) {
      throw new Error(`TOML 整数超出安全整数范围：「${token}」`);
    }
    return parsed;
  }
  throw new Error(`TOML 无法解析的值「${token}」（位置 ${start}）`);
}

function parseValue(cursor: TomlCursor): unknown {
  skipInlineSpaces(cursor);
  const ch = cursor.text[cursor.index];
  if (ch === '"') return parseBasicString(cursor);
  if (ch === "'") return parseLiteralString(cursor);
  if (ch === "[") return parseArray(cursor);
  if (ch === "{") return parseInlineTable(cursor);
  return parseScalar(cursor);
}

function openTableHeader(
  root: Record<string, unknown>,
  cursor: TomlCursor,
): Record<string, unknown> {
  const isArrayTable = cursor.text.startsWith("[[", cursor.index);
  cursor.index += isArrayTable ? 2 : 1;
  const name = parseKey(cursor);
  skipInlineSpaces(cursor);
  const closing = isArrayTable ? "]]" : "]";
  if (!cursor.text.startsWith(closing, cursor.index)) {
    throw new Error(`TOML 节头「${name}」缺少闭合符号 ${closing}`);
  }
  cursor.index += closing.length;
  expectLineEnd(cursor);

  const next: Record<string, unknown> = {};
  if (isArrayTable) {
    const existing = root[name];
    if (existing === undefined) {
      root[name] = [next];
    } else if (Array.isArray(existing)) {
      existing.push(next);
    } else {
      throw new Error(`TOML 节「${name}」与已有非数组字段冲突`);
    }
    return next;
  }
  if (Object.hasOwn(root, name)) {
    throw new Error(`TOML 存在重复的节「[${name}]」`);
  }
  root[name] = next;
  return next;
}

function parseToml(text: string): Record<string, unknown> {
  const cursor: TomlCursor = { text, index: 0 };
  const root: Record<string, unknown> = {};
  let current = root;

  while (cursor.index < cursor.text.length) {
    skipWhitespaceAndComments(cursor);
    if (cursor.index >= cursor.text.length) break;
    if (cursor.text[cursor.index] === "[") {
      current = openTableHeader(root, cursor);
      continue;
    }
    const key = parseKey(cursor);
    skipInlineSpaces(cursor);
    if (cursor.text[cursor.index] !== "=") {
      throw new Error(`TOML 键「${key}」后缺少等号（位置 ${cursor.index}）`);
    }
    cursor.index += 1;
    if (Object.hasOwn(current, key)) {
      throw new Error(`TOML 存在重复键「${key}」`);
    }
    current[key] = parseValue(cursor);
    expectLineEnd(cursor);
  }
  return root;
}

function requireTable(parent: Record<string, unknown>, key: string): Record<string, unknown> {
  const value = parent[key];
  assert.ok(isRecord(value), `缺少表 [${key}]`);
  return value;
}

function requireNonEmptyString(table: Record<string, unknown>, key: string, label: string): string {
  const value = table[key];
  if (typeof value !== "string") {
    assert.fail(`${label} 必须是字符串`);
  }
  assert.ok(value.trim().length > 0, `${label} 不能为空`);
  return value;
}

function requireStringArray(table: Record<string, unknown>, key: string, label: string): string[] {
  const value = table[key];
  assert.ok(Array.isArray(value), `${label} 必须是字符串数组`);
  const result: string[] = [];
  for (const [index, item] of value.entries()) {
    if (typeof item !== "string") {
      assert.fail(`${label}[${index}] 必须是字符串`);
    }
    result.push(item);
  }
  return result;
}

function requirePositiveInteger(
  table: Record<string, unknown>,
  key: string,
  label: string,
): number {
  const value = table[key];
  if (typeof value !== "number") {
    assert.fail(`${label} 必须是整数`);
  }
  assert.ok(Number.isInteger(value) && value > 0, `${label} 必须是正整数`);
  return value;
}

function findInvalidVariablesInString(text: string, fieldPath: string): string[] {
  const errors: string[] = [];
  let cursor = 0;
  while (cursor < text.length) {
    const start = text.indexOf("${", cursor);
    if (start === -1) break;
    const end = text.indexOf("}", start + 2);
    const nestedStart = text.indexOf("${", start + 2);
    if (end === -1 || (nestedStart !== -1 && nestedStart < end)) {
      errors.push(`${fieldPath}: 未闭合的变量写法「${text.slice(start)}」`);
      break;
    }
    const expr = text.slice(start + 2, end);
    if (!FIXED_VARIABLES.has(expr) && !ENV_VARIABLE_PATTERN.test(expr)) {
      errors.push(`${fieldPath}: 规范不允许的变量「\${${expr}}」`);
    }
    cursor = end + 1;
  }
  return errors;
}

function findInvalidVariables(value: unknown, fieldPath: string): string[] {
  if (typeof value === "string") {
    return findInvalidVariablesInString(value, fieldPath);
  }
  if (Array.isArray(value)) {
    return value.flatMap((item, index) => findInvalidVariables(item, `${fieldPath}[${index}]`));
  }
  if (isRecord(value)) {
    return Object.entries(value).flatMap(([key, item]) =>
      findInvalidVariables(item, `${fieldPath}.${key}`),
    );
  }
  return [];
}

function assertCommandRequire(item: Record<string, unknown>, index: number): void {
  const name = requireNonEmptyString(item, "name", `requires[${index}].name`);
  assert.match(name, COMMAND_NAME_PATTERN, `requires[${index}].name 不能包含空白字符：${name}`);
  if (item.min_version !== undefined) {
    const minVersion = requireNonEmptyString(item, "min_version", `requires[${index}].min_version`);
    assert.match(
      minVersion,
      MIN_VERSION_PATTERN,
      `requires[${index}].min_version 必须是版本号字符串（如 "24"）：${minVersion}`,
    );
  }
  if (item.version_args !== undefined) {
    requireStringArray(item, "version_args", `requires[${index}].version_args`);
  }
}

function assertRequireItem(item: unknown, index: number): Record<string, unknown> {
  assert.ok(isRecord(item), `requires[${index}] 必须是表`);
  const kind = requireNonEmptyString(item, "kind", `requires[${index}].kind`);
  assert.ok(ALLOWED_REQUIRE_KINDS.has(kind), `requires[${index}].kind 不在规范允许范围内：${kind}`);
  requireNonEmptyString(item, "hint", `requires[${index}].hint`);
  if (kind === "env") {
    requireNonEmptyString(item, "var", `requires[${index}].var`);
  } else if (kind === "file" || kind === "dir") {
    requireNonEmptyString(item, "path", `requires[${index}].path`);
  } else if (kind === "ue4ss-mod") {
    requireNonEmptyString(item, "name", `requires[${index}].name`);
  } else if (kind === "command") {
    assertCommandRequire(item, index);
  }
  return item;
}

async function assertPromptFileExists(relPath: string, label: string): Promise<void> {
  assert.ok(!isAbsolute(relPath), `${label} 必须是相对路径：${relPath}`);
  const resolved = resolve(AGENTS_DIR, relPath);
  const relFromAgents = relative(AGENTS_DIR, resolved);
  assert.ok(
    !relFromAgents.startsWith("..") && !isAbsolute(relFromAgents),
    `${label} 不能越出 pack/agents/ 目录：${relPath}`,
  );
  const content = await readFile(resolved, "utf8");
  assert.ok(content.trim().length > 0, `${label} 指向的提示词文件不能为空：${relPath}`);
}

async function listAgentFiles(): Promise<string[]> {
  const entries = await readdir(AGENTS_DIR, { withFileTypes: true });
  return entries
    .filter((entry) => entry.isFile() && entry.name.endsWith(".toml"))
    .map((entry) => entry.name)
    .sort();
}

void test("pack/pack.toml 具备规范要求的必填字段且 id 等于仓库名全小写", async () => {
  const parsed = parseToml(await readFile(PACK_TOML_PATH, "utf8"));
  assert.equal(parsed.format, 1);

  const pack = requireTable(parsed, "pack");
  const packId = requireNonEmptyString(pack, "id", "pack.id");
  assert.equal(packId, REPO_NAME.toLowerCase());
  assert.match(packId, /^[a-z0-9-]+$/);
  requireNonEmptyString(pack, "name", "pack.name");
  requireNonEmptyString(pack, "version", "pack.version");
  const toolsetVersion = requireNonEmptyString(pack, "toolset_version", "pack.toolset_version");
  assert.equal(toolsetVersion, TOOLSET_VERSION);

  const moduleSection = requireTable(parsed, "module");
  assert.equal(requireNonEmptyString(moduleSection, "command", "module.command"), "node");
  const args = requireStringArray(moduleSection, "args", "module.args");
  assert.ok(args.length >= 1, "module.args 至少要包含模块入口脚本");
  const entryScript = args[0];
  assert.ok(entryScript !== undefined);
  assert.ok((await stat(join(REPO, entryScript))).isFile(), `入口脚本不存在：${entryScript}`);
  assert.equal(requireNonEmptyString(moduleSection, "cwd", "module.cwd"), "${env:FFPR_REPO}");

  const envTable = requireTable(moduleSection, "env");
  assert.equal(
    requireNonEmptyString(envTable, "FFPR_DEPS", "module.env.FFPR_DEPS"),
    "${env:FFPR_DEPS}",
  );

  const requiresRaw = parsed.requires;
  assert.ok(Array.isArray(requiresRaw) && requiresRaw.length > 0, "pack.toml 必须包含 requires");
  const requires = requiresRaw.map((item, index) => assertRequireItem(item, index));

  const envRequires = requires.filter((item) => item.kind === "env");
  const envVars = new Set(
    envRequires.map((item, index) =>
      requireNonEmptyString(item, "var", `envRequires[${index}].var`),
    ),
  );
  assert.ok(envVars.has("FFPR_REPO"), "requires 必须检查环境变量 FFPR_REPO");
  assert.ok(envVars.has("FFPR_DEPS"), "requires 必须检查环境变量 FFPR_DEPS");

  const repoRequire = envRequires.find((item) => item.var === "FFPR_REPO");
  assert.ok(repoRequire !== undefined);
  assert.doesNotMatch(
    requireNonEmptyString(repoRequire, "hint", "FFPR_REPO.hint"),
    /Node(?:\.js)?/i,
    "FFPR_REPO 的 hint 不应再混写 Node 版本说明",
  );

  const nodeRequire = requires.find((item) => item.kind === "command" && item.name === "node");
  assert.ok(nodeRequire !== undefined, "requires 必须包含 command 类型的 node 检查");
  assert.equal(nodeRequire.min_version, "24", "node 依赖的 min_version 必须为 24");
  assert.match(
    requireNonEmptyString(nodeRequire, "hint", "node.hint"),
    /Node(?:\.js)?\s*24/i,
    "node 依赖的 hint 必须写明需要 Node 24 以上",
  );
});

void test("requires 校验支持 command 依赖并检查 name 与 min_version 的写法", () => {
  assertRequireItem({ kind: "command", name: "node", hint: "需要 node" }, 0);
  assertRequireItem({ kind: "command", name: "node", min_version: "24", hint: "需要 Node 24" }, 0);
  assertRequireItem(
    {
      kind: "command",
      name: "node",
      version_args: ["-v"],
      min_version: "24.0",
      hint: "需要 Node 24",
    },
    0,
  );

  assert.throws(() => assertRequireItem({ kind: "command", hint: "缺 name" }, 0));
  assert.throws(() => assertRequireItem({ kind: "command", name: "  ", hint: "空 name" }, 0));
  assert.throws(() =>
    assertRequireItem({ kind: "command", name: "node --version", hint: "含空白" }, 0),
  );
  assert.throws(() =>
    assertRequireItem({ kind: "command", name: "node", min_version: 24, hint: "非字符串" }, 0),
  );
  assert.throws(() =>
    assertRequireItem({ kind: "command", name: "node", min_version: "", hint: "空版本" }, 0),
  );
  assert.throws(() =>
    assertRequireItem({ kind: "command", name: "node", min_version: "v24", hint: "带前缀" }, 0),
  );
  assert.throws(() =>
    assertRequireItem({ kind: "command", name: "node", min_version: "latest", hint: "非数字" }, 0),
  );
  assert.throws(() =>
    assertRequireItem(
      { kind: "command", name: "node", version_args: "--version", hint: "非数组" },
      0,
    ),
  );
});

void test("pack/pack.toml 与所有 agent 预设只使用规范允许的变量", async () => {
  assert.deepEqual(
    findInvalidVariables(
      {
        a: "${AGP_HOME}/x",
        b: "${PACK_DIR}/y",
        c: "${GAME_DIR}/z",
        d: "${env:FFPR_REPO}",
      },
      "ok",
    ),
    [],
  );
  assert.ok(findInvalidVariables("${HOME}", "bad").length > 0);
  assert.ok(findInvalidVariables("${env:}", "bad").length > 0);
  assert.ok(findInvalidVariables("${UNKNOWN}", "bad").length > 0);
  assert.ok(findInvalidVariables("${env:FFPR_REPO", "bad").length > 0);

  const packToml = parseToml(await readFile(PACK_TOML_PATH, "utf8"));
  assert.deepEqual(findInvalidVariables(packToml, "pack.toml"), []);

  const agentFiles = await listAgentFiles();
  assert.ok(agentFiles.length > 0, "pack/agents/ 下至少要有一个 agent 预设");
  for (const fileName of agentFiles) {
    const agentToml = parseToml(await readFile(join(AGENTS_DIR, fileName), "utf8"));
    assert.deepEqual(findInvalidVariables(agentToml, fileName), []);
  }
});

function resolveTaskFile(
  agent: Record<string, unknown>,
  runSection: Record<string, unknown> | null,
  fileName: string,
): string {
  const hasAgentTask = agent.task_file !== undefined;
  const hasRunTask = runSection?.task_file !== undefined;
  assert.ok(hasAgentTask !== hasRunTask, `${fileName} 必须在 [agent] 或 [run] 之一指定 task_file`);
  if (hasAgentTask) {
    return requireNonEmptyString(agent, "task_file", `${fileName} [agent].task_file`);
  }
  assert.ok(runSection !== null);
  return requireNonEmptyString(runSection, "task_file", `${fileName} [run].task_file`);
}

async function assertAgentPreset(fileName: string, packArgs: readonly string[]): Promise<void> {
  const parsed = parseToml(await readFile(join(AGENTS_DIR, fileName), "utf8"));
  assert.equal(parsed.provider, undefined, `${fileName} 不应包含 [provider]，模型应在运行时选`);

  const agent = requireTable(parsed, "agent");
  requireNonEmptyString(agent, "name", `${fileName} [agent].name`);
  requireNonEmptyString(agent, "description", `${fileName} [agent].description`);
  if (agent.reasoning_effort !== undefined) {
    requireNonEmptyString(agent, "reasoning_effort", `${fileName} [agent].reasoning_effort`);
  }
  const systemPromptFile = requireNonEmptyString(
    agent,
    "system_prompt_file",
    `${fileName} [agent].system_prompt_file`,
  );
  await assertPromptFileExists(systemPromptFile, `${fileName} [agent].system_prompt_file`);

  const runSection = parsed.run === undefined ? null : requireTable(parsed, "run");
  const taskFile = resolveTaskFile(agent, runSection, fileName);
  await assertPromptFileExists(taskFile, `${fileName} task_file`);

  const policy = requireTable(parsed, "policy");
  const categories = requireStringArray(policy, "categories", `${fileName} [policy].categories`);
  assert.ok(categories.length > 0, `${fileName} [policy].categories 不能为空`);
  for (const category of categories) {
    assert.ok(
      ALLOWED_POLICY_CATEGORIES.has(category),
      `${fileName} 包含未知的工具类别「${category}」`,
    );
  }

  const budget = requireTable(parsed, "budget");
  requirePositiveInteger(budget, "max_model_calls", `${fileName} [budget].max_model_calls`);
  requirePositiveInteger(budget, "max_tokens", `${fileName} [budget].max_tokens`);
  requirePositiveInteger(
    budget,
    "max_wall_clock_seconds",
    `${fileName} [budget].max_wall_clock_seconds`,
  );

  let executeMode: "none" | "sim" | "live" = "none";
  if (parsed.module !== undefined) {
    const moduleOverride = requireTable(parsed, "module");
    assert.deepEqual(
      Object.keys(moduleOverride),
      ["args_append"],
      `${fileName} [module] 只允许配置 args_append，不能改 command`,
    );
    const argsAppend = requireStringArray(
      moduleOverride,
      "args_append",
      `${fileName} [module].args_append`,
    );
    const combinedCliArgs = [...packArgs, ...argsAppend].slice(1);
    const cliParsed = parseAgpCliArguments(combinedCliArgs);
    assert.equal(cliParsed.help, false);
    executeMode = cliParsed.execute;
  }

  if (parsed.execute !== undefined) {
    const execute = requireTable(parsed, "execute");
    requireNonEmptyString(execute, "tool", `${fileName} [execute].tool`);
    requirePositiveInteger(execute, "max_steps", `${fileName} [execute].max_steps`);
    if (execute.max_wall_clock_seconds !== undefined) {
      requirePositiveInteger(
        execute,
        "max_wall_clock_seconds",
        `${fileName} [execute].max_wall_clock_seconds`,
      );
    }
    assert.notEqual(executeMode, "none", `${fileName} 配置了 [execute] 但模块未启用 sim/live`);
  } else {
    assert.equal(executeMode, "none", `${fileName} 模块启用了 ${executeMode} 但缺少 [execute]`);
  }
}

void test("pack/agents/*.toml 必填字段齐全、不含 provider、且引用的提示词文件存在", async () => {
  const packToml = parseToml(await readFile(PACK_TOML_PATH, "utf8"));
  const packArgs = requireStringArray(requireTable(packToml, "module"), "args", "pack.module.args");

  const agentFiles = await listAgentFiles();
  assert.ok(agentFiles.includes("ff5-ch1-plan.toml"), "缺少 ff5-ch1-plan.toml 预设");
  assert.ok(agentFiles.includes("ff5-ch1-sim.toml"), "缺少 ff5-ch1-sim.toml 预设");
  assert.ok(agentFiles.includes("ff5-ch1-live.toml"), "缺少 ff5-ch1-live.toml 预设");

  for (const fileName of agentFiles) {
    await assertAgentPreset(fileName, packArgs);
  }

  const ch1 = parseToml(await readFile(join(AGENTS_DIR, "ff5-ch1-plan.toml"), "utf8"));
  const ch1Run = requireTable(ch1, "run");
  assert.equal(ch1Run.game, "ff5");
  assert.equal(ch1Run.chapter, "1");
  assert.equal(requireTable(ch1, "agent").reasoning_effort, "max");
  assert.equal(requireTable(ch1, "agent").compaction, true);
  assert.deepEqual(requireTable(ch1, "policy").categories, ["data", "plan", "status"]);
  assert.deepEqual(requireTable(ch1, "module").args_append, ["ff5"]);
  assert.equal(ch1.execute, undefined);

  const ch1Sim = parseToml(await readFile(join(AGENTS_DIR, "ff5-ch1-sim.toml"), "utf8"));
  assert.equal(requireTable(ch1Sim, "run").game, "ff5");
  assert.equal(requireTable(ch1Sim, "run").chapter, "1");
  assert.equal(requireTable(ch1Sim, "agent").reasoning_effort, "max");
  assert.equal(requireTable(ch1Sim, "agent").compaction, true);
  assert.deepEqual(requireTable(ch1Sim, "policy").categories, ["data", "plan", "status"]);
  assert.deepEqual(requireTable(ch1Sim, "execute"), {
    tool: "run_chapter_step",
    max_steps: 500,
  });
  assert.deepEqual(requireTable(ch1Sim, "module").args_append, ["ff5", "--execute", "sim"]);

  const ch1Live = parseToml(await readFile(join(AGENTS_DIR, "ff5-ch1-live.toml"), "utf8"));
  const liveAgent = requireTable(ch1Live, "agent");
  assert.equal(requireTable(ch1Live, "run").game, "ff5");
  assert.equal(requireTable(ch1Live, "run").chapter, "1");
  assert.equal(liveAgent.reasoning_effort, "max");
  assert.equal(liveAgent.compaction, true);
  assert.match(
    requireNonEmptyString(liveAgent, "description", "ff5-ch1-live.toml [agent].description"),
    /真实游戏/u,
  );
  assert.deepEqual(requireTable(ch1Live, "policy").categories, ["data", "plan", "status"]);
  assert.deepEqual(requireTable(ch1Live, "execute"), {
    tool: "run_chapter_step",
    max_steps: 500,
    max_wall_clock_seconds: 21600,
  });
  assert.deepEqual(requireTable(ch1Live, "module").args_append, ["ff5", "--execute", "live"]);
});
