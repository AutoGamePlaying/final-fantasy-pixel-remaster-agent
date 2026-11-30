/**
 * `sample`: the once-a-second whole game snapshot (Probe.cs, GameState.cs). Its sections are
 * the same shape as the `sample` query, so the reply parser is reused instead of defining a
 * second snapshot; the stream record adds the header and the dropped-line counter.
 * A section the bridge could not read is null or carries its own `error`.
 */

import { numberOrNull } from "../replies/common.ts";
import { parseSample, type Sample } from "../replies/sample.ts";
import { eventOf, headerOf, type StreamHeader } from "./common.ts";

export interface SampleEvent extends StreamHeader, Sample {
  readonly type: "sample";
  /** Lines lost because the bridge's outbox queue was full. */
  readonly dropped: number | null;
}

const ACTION = "解析 sample 事件";

export function parseSampleEvent(value: unknown): SampleEvent {
  const body = eventOf(value, ACTION);
  return {
    ...headerOf(body, ACTION),
    type: "sample",
    ...parseSample({ ok: true, sample: body }),
    dropped: numberOrNull(body.dropped, "sample.dropped", ACTION),
  };
}
