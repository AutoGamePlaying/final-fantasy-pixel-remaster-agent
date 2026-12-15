/**
 * Parity dump for the `data-messages` layer (`docs/rust-plan.md` §3): every
 * `Data/Message/*.txt` table parsed by `parseMessageTable`, as file name -> key -> text.
 */

import { readdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { parseMessageTable, verifyGameExport } from "../../../data/index.ts";
import { describeError } from "../../../shared/index.ts";

async function readMessageTable(path: string): Promise<Map<string, string>> {
  let body: string;
  try {
    body = await readFile(path, "utf8");
  } catch (error) {
    throw new Error(`读取消息表 ${path} 失败：${describeError(error)}`, { cause: error });
  }
  return parseMessageTable(body);
}

export async function loadMessagesLayer(
  game: string,
  env: NodeJS.ProcessEnv = process.env,
): Promise<Map<string, Map<string, string>>> {
  const { directory } = await verifyGameExport(game, { env });
  const messageDirectory = join(directory, "Data", "Message");
  let names: string[];
  try {
    names = (await readdir(messageDirectory))
      .filter((name) => name.endsWith(".txt"))
      .sort((left, right) => (left < right ? -1 : left > right ? 1 : 0));
  } catch (error) {
    throw new Error(`读取 ${game} 的消息目录 ${messageDirectory} 失败：${describeError(error)}`, {
      cause: error,
    });
  }
  const tables = await Promise.all(
    names.map(async (name) => {
      const table = await readMessageTable(join(messageDirectory, name));
      return [name, table] as const;
    }),
  );
  return new Map(tables);
}
