/**
 * Three-language message and item names for M2a. Only the game's IC tags are removed: a broad
 * angle-bracket regexp would also remove rule text such as "self.hp < 50".
 */

import type {
  ContentEntry,
  GameItem,
  MapResource,
  MessageTables,
  TrilingualNames,
} from "./internal-types.ts";
import { cleanName } from "../../shared/index.ts";

/** Message files are key<TAB>text, with a possible BOM and menu icon tags. */
export function parseMessageTable(messageText: string): Map<string, string> {
  const body = messageText.charCodeAt(0) === 0xfeff ? messageText.slice(1) : messageText;
  const messages = new Map<string, string>();
  for (const line of body.split(/\r?\n/u)) {
    const tab = line.indexOf("\t");
    if (tab < 0) continue;
    const key = line.slice(0, tab).trim();
    if (key === "") continue;
    messages.set(key, cleanName(line.slice(tab + 1)));
  }
  return messages;
}

export function buildItems(contents: readonly ContentEntry[], messages: MessageTables): GameItem[] {
  return contents.map((entry) => ({
    id: entry.id,
    kind: entry.kind,
    typeId: entry.typeId,
    typeValue: entry.typeValue,
    nameKey: entry.nameKey,
    names: {
      ja: entry.nameKey === null ? null : (messages.ja.get(entry.nameKey) ?? null),
      en: entry.nameKey === null ? null : (messages.en.get(entry.nameKey) ?? null),
      zhc: entry.nameKey === null ? null : (messages.zhc.get(entry.nameKey) ?? null),
    },
    restores: null,
    revive: null,
    cures: [],
  }));
}

export function mapTitleNames(map: MapResource, messages: MessageTables): TrilingualNames {
  const key = map.titleKey;
  return {
    ja: key === null ? null : (messages.ja.get(key) ?? null),
    en: key === null ? null : (messages.en.get(key) ?? null),
    zhc: key === null ? null : (messages.zhc.get(key) ?? null),
  };
}
