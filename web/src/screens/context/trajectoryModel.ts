import type { ContextChange, ToolKind } from "../../api/types";
import type { SessionState, Turn } from "../../state/events";
import type { DiffView } from "../../state/diff";

type Detail =
  | { kind: "text"; text: string }
  | { kind: "tool"; invocation: string; target: string; output: string; patches: DiffView[] }
  | { kind: "change"; change?: ContextChange; before: number | null; after: number | null };

export interface TrajectoryEvent {
  key: string;
  seq?: number;
  group: "Conversation" | "Tool" | "Context" | "Session";
  title: string;
  label: string;
  start?: number;
  end?: number | null;
  timing: "point" | "span" | "open" | "unreported";
  status?: string;
  detail: Detail;
}

/** A cross-panel visit supersedes an earlier local pick, even when it targets the same turn and change again. */
export interface TrajectorySelection {
  session: string;
  turn: number;
  visit: number;
  key: string;
  seq?: number;
}

export function selectedTrajectoryRow(rows: TrajectoryEvent[], session: string, turn: number, visit: number,
  selection: TrajectorySelection | null, changeId: number | undefined, explicitTurn: boolean) {
  if (selection?.session === session && selection.turn === turn && selection.visit === visit) {
    const local = rows.find(r => r.key === selection.key || (r.seq != null && r.seq === selection.seq));
    if (local) return local;
  }
  return (changeId != null ? rows.find(r => r.detail.kind === "change" && r.detail.change?.id === changeId) : undefined)
    ?? (explicitTurn ? rows.find(r => r.detail.kind === "change") : undefined)
    ?? rows.find(r => r.detail.kind === "tool" && r.detail.patches.length)
    ?? rows[0];
}

const tools: Record<ToolKind, string> = {
  read: "Read file", edit: "Edit file", search: "Search", run: "Run command",
  fetch: "Fetch", think: "Think", other: "Tool call",
};

/** Coalesced transcript rows carry their original sequence and timestamps through both replay and live updates. */
export function trajectoryEvents(log: SessionState, turn: Turn, live: boolean, changes: readonly ContextChange[] = []): TrajectoryEvent[] {
  const rows: TrajectoryEvent[] = [];
  const patches = new Map<string, Map<string, DiffView>>();
  for (const item of log.items) {
    if (item.turn !== turn.n || item.k !== "diff") continue;
    const files = patches.get(item.rowId) ?? new Map();
    files.set(item.diff.path, item.diff);
    patches.set(item.rowId, files);
  }
  log.items.forEach((item, index) => {
    if (item.turn !== turn.n || item.k === "diff") return; // The patch belongs to its tool call.
    if (item.k === "trace") {
      for (const step of item.rows) {
        const timing = step.inferredEnd ? "unreported" : step.endMs != null ? "span" : live ? "open" : "unreported";
        const common = { key: `step-${step.n}`, seq: step.seq, start: step.startMs, end: step.endMs, timing } as const;
        if (step.kind === "thought") {
          rows.push({ ...common, group: "Conversation", title: "Reasoning", label: "Thought", detail: { kind: "text", text: step.title } });
        } else {
          const files = patches.get(step.id) ?? new Map<string, DiffView>();
          if (step.diff) files.set(step.diff.path, step.diff);
          rows.push({
            ...common, group: "Tool", title: step.title.length <= 70 && step.title || tools[step.kind] || "Tool call",
            label: step.tool || tools[step.kind] || "Tool call",
            status: timing === "unreported" ? "Completion unreported" : step.status,
            detail: { kind: "tool", invocation: step.title, target: step.target, output: step.output, patches: [...files.values()] },
          });
        }
      }
      return;
    }
    const key = `item-${item.seq ?? index}`;
    const base = { key, seq: item.seq, timing: "point" } as const;
    if (item.k === "user") {
      rows.push({ ...base, group: "Conversation", title: item.steer ? (item.queued ? "Queued message" : "Steering message") : "Prompt received", label: "User message",
        start: item.t, detail: { kind: "text", text: item.text } });
    } else if (item.k === "agent") {
      rows.push({ ...base, group: "Conversation", title: "Assistant response", label: "Assistant message",
        start: item.startT, end: item.lastT, timing: "span", detail: { kind: "text", text: item.text } });
    } else if (item.k === "version") {
      rows.push({ ...base, group: "Context", title: `Context version ${item.n}`, label: "Version recorded",
        start: item.t, detail: { kind: "text", text: item.summary } });
    } else {
      rows.push({ ...base, group: "Session", title: item.level === "error" ? "Session error" : item.level === "warn" ? "Warning" : "Session notice",
        label: "Session event", start: item.t, detail: { kind: "text", text: item.text } });
    }
  });
  const turnChanges = changes.filter(change => change.turn === turn.n);
  const matched = new Set<number>();
  const seqByChange = new Map<number, number | undefined>();
  // Live events can arrive before the inspection update; older boundaries may exceed its retention limit.
  // Keep their real event order, and avoid duplicating them once the richer record arrives.
  log.compactions.forEach((c, index) => {
    if (c.turn !== turn.n) return;
    const change = changes.find(e => e.kind === "compaction" && !matched.has(e.id) &&
      (e.seq != null && c.seq != null ? e.seq === c.seq : e.turn === c.turn && e.t === c.t));
    if (change) {
      matched.add(change.id);
      seqByChange.set(change.id, c.seq);
    } else {
      rows.push({
        key: `compaction-${c.seq ?? index}`, seq: c.seq, group: "Context", title: "Compaction notice", label: "Agent notice",
        start: c.t, timing: "point", detail: { kind: "change", before: c.before, after: c.after },
      });
    }
  });
  for (const change of turnChanges) {
    const title = change.kind === "compaction" ? change.completion_unknown ? "Compaction notice" : "Compact context"
      : change.kind === "clearing" ? "Targeted clearing" : "Context decrease";
    rows.push({
      key: `change-${change.id}`, seq: change.seq ?? seqByChange.get(change.id), group: "Context", title,
      label: change.kind === "decrease" ? "Observed change" : "Agent notice", start: change.t, timing: "point",
      detail: { kind: "change", change, before: change.before, after: change.after },
    });
  }
  return rows.sort((a, b) => a.seq != null && b.seq != null ? a.seq - b.seq : (a.start ?? Infinity) - (b.start ?? Infinity));
}

export function milliseconds(ms: number): string {
  if (ms <= 0) return "0 s";
  if (ms < 1000) return `${Math.round(ms)} ms`;
  return `${(ms / 1000).toLocaleString(undefined, { maximumFractionDigits: ms < 10000 ? 2 : 1 })} s`;
}

/** Events between turns can be attached to the preceding turn. Preserve their real offset and extend the axis. */
export function trajectorySpan(turn: Turn, rows: TrajectoryEvent[], lastT: number): number {
  let end = turn.endT ?? lastT;
  for (const row of rows) {
    if (row.start != null && Number.isFinite(row.start)) end = Math.max(end, row.start);
    if (row.end != null && Number.isFinite(row.end)) end = Math.max(end, row.end);
  }
  return Number.isFinite(end - turn.startT) ? Math.max(0, end - turn.startT) : 0;
}

export function eventTiming(row: TrajectoryEvent, turn: Turn, axis: number) {
  const offset = row.start != null && Number.isFinite(row.start - turn.startT) && row.start >= turn.startT ? row.start - turn.startT : null;
  const end = row.timing === "open" ? turn.startT + axis : row.end;
  const duration = offset != null && (row.timing === "span" || row.timing === "open") && end != null && row.start != null && Number.isFinite(end) && end >= row.start
    ? end - row.start : null;
  const left = offset == null || !axis ? 0 : Math.min(100, offset / axis * 100);
  const width = duration == null || !axis ? 0 : Math.min(100 - left, duration / axis * 100);
  return { offset, duration, left, width };
}
