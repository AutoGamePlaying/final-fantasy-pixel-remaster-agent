/**
 * `hello`: the first record of every connection and every game start (Probe.cs). It names the
 * bridge plugin, the game and the Unity build.
 */

import { nameOrNull, stringOrNull } from "../replies/common.ts";
import { eventOf, headerOf, type StreamHeader } from "./common.ts";

export interface HelloEvent extends StreamHeader {
  readonly type: "hello";
  /** Bridge plugin version (`Plugin.Version`), e.g. "0.14.10". */
  readonly plugin: string | null;
  /** `Application.productName`. */
  readonly product: string | null;
  /** `Application.version`. */
  readonly gameVersion: string | null;
  /** `Application.unityVersion`. */
  readonly unity: string | null;
}

const ACTION = "解析 hello 事件";

export function parseHelloEvent(value: unknown): HelloEvent {
  const body = eventOf(value, ACTION);
  return {
    ...headerOf(body, ACTION),
    type: "hello",
    plugin: stringOrNull(body.plugin, "hello.plugin", ACTION),
    product: nameOrNull(body.product, "hello.product", ACTION),
    gameVersion: stringOrNull(body.gameVersion, "hello.gameVersion", ACTION),
    unity: stringOrNull(body.unity, "hello.unity", ACTION),
  };
}
