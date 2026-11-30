/**
 * The browser half of task 73 (docs/migration-plan.md §3): one right-sidebar chapter panel. It
 * only polls the authenticated API and lays out server-computed Chinese text. There are no imports
 * or Node APIs; React and the dsh services come from the module loader.
 */

const TAB_ID = "@autogameplaying/ffpr/chapter";
const TAB_KIND = "ffpr-chapter";
const REFRESH_MS = 3000;
const React = require("react");

type StationStatus = "pending" | "current" | "done" | "failed" | "skipped";
type ExecuteMode = "none" | "sim" | "live";

interface ChapterStationView {
  readonly number: number;
  readonly action: string;
  readonly target: string;
  readonly why: string;
  readonly status: StationStatus;
  readonly statusText: string;
  readonly note: string;
  readonly evidence: readonly string[];
}

interface ChapterSegmentView {
  readonly number: number;
  readonly section: string;
  readonly goal: string;
  readonly statusText: string;
  readonly current: boolean;
  readonly stations: readonly ChapterStationView[];
}

interface ChapterActionsView {
  readonly resumeLabel: string;
  readonly abandonLabel: string;
  readonly resumeConfirm: string;
  readonly abandonConfirm: string;
}

interface ChapterPanelView {
  readonly title: string;
  readonly game: string;
  readonly execute: ExecuteMode;
  readonly executeText: string;
  readonly owner: { readonly chapter: number; readonly phase: string } | null;
  readonly statusText: string;
  readonly message: string | null;
  readonly chapter: {
    readonly heading: string;
    readonly goalText: string;
    readonly statusText: string;
    readonly timeText: string;
    readonly segments: readonly ChapterSegmentView[];
  } | null;
  readonly blockedReason: string | null;
  readonly actions: ChapterActionsView | null;
  readonly recentRun: { readonly heading: string; readonly lines: readonly string[] } | null;
  readonly warnings: readonly string[];
}

interface PollResult {
  readonly view: ChapterPanelView | null;
  readonly error: string | null;
}

function h(type: unknown, props?: Record<string, unknown> | null, ...children: unknown[]): unknown {
  return React.createElement(type, props, ...children);
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isStringArray(value: unknown): value is readonly string[] {
  return Array.isArray(value) && value.every((item) => typeof item === "string");
}

function isStationStatus(value: unknown): value is StationStatus {
  return (
    value === "pending" ||
    value === "current" ||
    value === "done" ||
    value === "failed" ||
    value === "skipped"
  );
}

function isStation(value: unknown): value is ChapterStationView {
  return (
    isRecord(value) &&
    typeof value.number === "number" &&
    typeof value.action === "string" &&
    typeof value.target === "string" &&
    typeof value.why === "string" &&
    isStationStatus(value.status) &&
    typeof value.statusText === "string" &&
    typeof value.note === "string" &&
    isStringArray(value.evidence)
  );
}

function isSegment(value: unknown): value is ChapterSegmentView {
  return (
    isRecord(value) &&
    typeof value.number === "number" &&
    typeof value.section === "string" &&
    typeof value.goal === "string" &&
    typeof value.statusText === "string" &&
    typeof value.current === "boolean" &&
    Array.isArray(value.stations) &&
    value.stations.every(isStation)
  );
}

function isActions(value: unknown): value is ChapterActionsView {
  return (
    isRecord(value) &&
    typeof value.resumeLabel === "string" &&
    typeof value.abandonLabel === "string" &&
    typeof value.resumeConfirm === "string" &&
    typeof value.abandonConfirm === "string"
  );
}

function isChapter(value: unknown): value is NonNullable<ChapterPanelView["chapter"]> {
  return (
    isRecord(value) &&
    typeof value.heading === "string" &&
    typeof value.goalText === "string" &&
    typeof value.statusText === "string" &&
    typeof value.timeText === "string" &&
    Array.isArray(value.segments) &&
    value.segments.every(isSegment)
  );
}

function isView(value: unknown): value is ChapterPanelView {
  return (
    isRecord(value) &&
    typeof value.title === "string" &&
    typeof value.game === "string" &&
    (value.execute === "none" || value.execute === "sim" || value.execute === "live") &&
    typeof value.executeText === "string" &&
    (value.owner === null ||
      (isRecord(value.owner) &&
        typeof value.owner.chapter === "number" &&
        typeof value.owner.phase === "string")) &&
    typeof value.statusText === "string" &&
    (value.message === null || typeof value.message === "string") &&
    (value.chapter === null || isChapter(value.chapter)) &&
    (value.blockedReason === null || typeof value.blockedReason === "string") &&
    (value.actions === null || isActions(value.actions)) &&
    (value.recentRun === null ||
      (isRecord(value.recentRun) &&
        typeof value.recentRun.heading === "string" &&
        isStringArray(value.recentRun.lines))) &&
    isStringArray(value.warnings)
  );
}

async function loadChapter(signal: AbortSignal): Promise<PollResult> {
  const response = await fetch("api/ffpr/chapter?game=ff5", {
    signal,
    headers: { Accept: "application/json" },
  });
  if (!response.ok) throw new Error(`读不了章计划（HTTP ${response.status}），试试刷新网页`);
  const body: unknown = await response.json();
  if (!isRecord(body)) throw new Error("读不懂章计划回复");
  if (body.ok === true && isView(body.view)) return { view: body.view, error: null };
  return {
    view: null,
    error: typeof body.error === "string" ? body.error : "读不了章计划",
  };
}

const PANEL_STYLE: Record<string, string | number> = {
  height: "100%",
  overflowY: "auto",
  boxSizing: "border-box",
  padding: "8px 10px",
  fontSize: 13,
  lineHeight: 1.45,
};

const CELL_STYLE: Record<string, string | number> = {
  padding: "3px 4px",
  borderBottom: "1px solid rgba(128, 128, 128, 0.3)",
  verticalAlign: "top",
  textAlign: "left",
  overflowWrap: "anywhere",
};

function statusColor(status: StationStatus): string {
  if (status === "done") return "var(--dsw-alias-state-success-primary)";
  if (status === "current") return "var(--dsw-alias-state-business-primary)";
  if (status === "failed") return "var(--dsw-alias-state-error-primary)";
  if (status === "skipped") return "var(--dsw-alias-state-warn-primary)";
  return "var(--dsw-alias-label-tertiary)";
}

function stationRow(station: ChapterStationView): unknown {
  const details = [station.note, ...station.evidence.map((evidence) => `证据：${evidence}`)].filter(
    (line) => line !== "",
  );
  return h(
    "tr",
    {
      key: station.number,
      style: station.status === "current" ? { background: "rgba(217, 130, 43, 0.14)" } : undefined,
    },
    h("td", { style: CELL_STYLE }, station.number),
    h(
      "td",
      { style: { ...CELL_STYLE, color: statusColor(station.status), fontWeight: 600 } },
      station.statusText,
    ),
    h("td", { style: CELL_STYLE }, station.action),
    h(
      "td",
      { style: CELL_STYLE },
      station.target,
      station.why === "" ? null : h("div", { style: { opacity: 0.7 } }, station.why),
      ...details.map((line, index) =>
        h("div", { key: `detail-${index}`, style: { fontSize: 11, opacity: 0.75 } }, line),
      ),
    ),
  );
}

function segmentBlock(segment: ChapterSegmentView): unknown {
  return h(
    "details",
    {
      key: segment.number,
      open: segment.current,
      style: {
        marginTop: 6,
        border: "1px solid var(--dsw-alias-border-l2)",
        borderRadius: 6,
        padding: "5px 7px",
      },
    },
    h(
      "summary",
      { style: { cursor: "pointer", fontWeight: 600 } },
      `${segment.number}. ${segment.section} · ${segment.statusText}`,
    ),
    h("div", { style: { fontSize: 12, opacity: 0.75, margin: "3px 0" } }, segment.goal),
    h(
      "table",
      { style: { width: "100%", borderCollapse: "collapse", tableLayout: "fixed", fontSize: 12 } },
      h(
        "thead",
        null,
        h(
          "tr",
          null,
          ...["站", "状态", "动作", "目标与证据"].map((heading) =>
            h("th", { key: heading, style: CELL_STYLE }, heading),
          ),
        ),
      ),
      h("tbody", null, ...segment.stations.map(stationRow)),
    ),
  );
}

function actionErrorText(body: unknown): string {
  return isRecord(body) && typeof body.error === "string" ? body.error : "操作失败";
}

function ChapterPanel(): unknown {
  const [view, setView] = React.useState<ChapterPanelView | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [tick, setTick] = React.useState(0);
  const [busy, setBusy] = React.useState(false);
  const [actionNote, setActionNote] = React.useState<string | null>(null);
  const actionController = React.useRef<AbortController | null>(null);

  React.useEffect(() => {
    const controller = new AbortController();
    let stopped = false;
    const refresh = async (): Promise<void> => {
      if (document.visibilityState === "hidden") return;
      try {
        const result = await loadChapter(controller.signal);
        if (stopped) return;
        if (result.view !== null) setView(result.view);
        setError(result.error);
      } catch (caught) {
        if (!stopped && !controller.signal.aborted) {
          setError(caught instanceof Error ? caught.message : String(caught));
        }
      }
    };
    const reload = (): void => {
      void refresh();
    };
    reload();
    const timer = window.setInterval(reload, REFRESH_MS);
    document.addEventListener("visibilitychange", reload);
    return () => {
      stopped = true;
      controller.abort();
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", reload);
    };
  }, [tick]);

  React.useEffect(
    () => () => {
      actionController.current?.abort();
    },
    [],
  );

  const operate = async (action: "resume" | "abandon"): Promise<void> => {
    const game = view?.game;
    const actions = view?.actions;
    if (actions === null || actions === undefined || game === undefined || busy) return;
    const confirmation = action === "resume" ? actions.resumeConfirm : actions.abandonConfirm;
    if (!window.confirm(confirmation)) return;
    const controller = new AbortController();
    actionController.current = controller;
    setBusy(true);
    setActionNote(null);
    try {
      const response = await fetch(`api/ffpr/chapter/${action}`, {
        method: "POST",
        signal: controller.signal,
        headers: { "Content-Type": "application/json", Accept: "application/json" },
        body: JSON.stringify({ game }),
      });
      const body: unknown = await response.json();
      if (!response.ok || !isRecord(body) || body.ok !== true) {
        throw new Error(actionErrorText(body));
      }
      setActionNote(typeof body.text === "string" ? body.text : "操作已完成");
      setTick((value) => value + 1);
    } catch (caught) {
      if (!controller.signal.aborted) {
        setActionNote(caught instanceof Error ? caught.message : String(caught));
      }
    } finally {
      if (!controller.signal.aborted) setBusy(false);
    }
  };

  const children: unknown[] = [
    h(
      "div",
      { style: { display: "flex", alignItems: "center", gap: 6 } },
      h("strong", { style: { flex: 1 } }, view?.title ?? "章计划"),
      h(
        "button",
        {
          type: "button",
          disabled: busy,
          onClick: () => {
            setTick((value) => value + 1);
          },
        },
        "刷新",
      ),
    ),
  ];
  if (view !== null) {
    children.push(
      h("div", { style: { marginTop: 3 } }, `${view.statusText} · ${view.executeText}`),
    );
  }
  if (error !== null) {
    children.push(h("div", { style: { color: "var(--dsw-alias-state-error-primary)" } }, error));
  }
  if (view === null) {
    children.push(h("p", null, "正在读取章计划…"));
    return h("div", { style: PANEL_STYLE }, ...children);
  }
  if (view.message !== null) children.push(h("p", null, view.message));
  for (const warning of view.warnings) {
    children.push(
      h(
        "div",
        { key: warning, style: { color: "var(--dsw-alias-state-warn-primary)", marginTop: 4 } },
        warning,
      ),
    );
  }
  if (view.chapter !== null) {
    children.push(
      h("h3", { style: { marginBottom: 2 } }, view.chapter.heading),
      h("div", null, view.chapter.goalText),
      h("div", { style: { fontSize: 11, opacity: 0.7 } }, view.chapter.timeText),
    );
  }
  if (view.blockedReason !== null && view.actions !== null) {
    children.push(
      h(
        "div",
        {
          style: {
            border: "1px solid var(--dsw-alias-state-error-primary)",
            borderRadius: 6,
            padding: 7,
            marginTop: 8,
          },
        },
        h("strong", null, "阻塞原因"),
        h("div", { style: { overflowWrap: "anywhere" } }, view.blockedReason),
        h(
          "div",
          { style: { display: "flex", gap: 6, marginTop: 6, flexWrap: "wrap" } },
          h(
            "button",
            { type: "button", disabled: busy, onClick: () => void operate("resume") },
            view.actions.resumeLabel,
          ),
          h(
            "button",
            { type: "button", disabled: busy, onClick: () => void operate("abandon") },
            view.actions.abandonLabel,
          ),
        ),
      ),
    );
  }
  if (actionNote !== null) children.push(h("p", null, actionNote));
  if (view.chapter !== null) children.push(...view.chapter.segments.map(segmentBlock));
  if (view.recentRun !== null) {
    children.push(
      h(
        "div",
        { style: { marginTop: 10 } },
        h("strong", null, view.recentRun.heading),
        ...view.recentRun.lines.map((line, index) =>
          h("div", { key: `run-${index}`, style: { fontSize: 12, marginTop: 2 } }, line),
        ),
      ),
    );
  }
  return h("div", { style: PANEL_STYLE }, ...children);
}

function apply(ctx: ClientContext): void {
  ctx.effect(
    () =>
      ctx.sidebarRightTabs.register({
        id: TAB_ID,
        kind: TAB_KIND,
        title: () => "章计划",
        guide: [
          {
            id: "open",
            order: 70,
            title: () => "章计划",
            description: () => "当前章的段站进度、阻塞处理和最近运行摘要",
          },
        ],
      }),
    "ffpr: chapter tab",
  );
  ctx.slots.inject("sidebar.right.pane.tab", () =>
    ctx.slots.register({ name: "sidebar.right.pane.tab", key: TAB_ID }, ChapterPanel),
  );
}

exports.inject = ["slots", "sidebarRightTabs"];
exports.apply = apply;
