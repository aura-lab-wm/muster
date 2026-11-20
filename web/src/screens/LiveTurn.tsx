// The live turn readouts: the composer's working line (like Claude Code's "✻ Thinking… (12s · ↓ 1.2k tokens ·
// esc to interrupt)") and the token formatting the stats rail and the session rows share. Every count here is the
// live count of ../state/tokest (contract C4): an estimate ("≈") while the model writes, the agent's own number the
// moment it reports.
import { memo, useEffect, useRef, useState } from "react";
import { tokens } from "../format";
import type { WorkingState, WorkingView } from "../state/events";
import "../styles/liveturn.css";

/** A token count, marked as an estimate when it is one. */
export const liveTokens = (n: number, estimated: boolean): string => `${estimated ? "≈" : ""}${tokens(n)}`;

/** Output tokens per second, marked as an estimate when the count is one; "–" when there is none yet. */
export const liveRate = (rate: number | null, estimated: boolean): string => (rate == null ? "–" : `${estimated ? "≈" : ""}${Math.round(rate)} tok/s`);

/** Whole seconds, then m:ss, as Claude Code counts a turn. */
export function elapsedText(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  return s < 60 ? `${s}s` : `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, "0")}s`;
}

const WORD: Record<WorkingState, string> = {
  thinking: "Thinking…",
  writing: "Writing…",
  tool_input: "Writing a tool call…",
  tool: "Running",
  working: "Working…",
  needs_you: "Needs you",
  done: "Done",
  stopped: "Stopped",
  error: "Ended with an error",
};

/**
 * The wall-clock time of the session's t = 0. The server's `started_at` has whole seconds, so it is refined by
 * when events arrive: an event that arrives at once was stamped just now, and the least delayed arrival wins.
 */
function useSessionZero(startedAt: string, lastT: number): number {
  const base = Date.parse(startedAt);
  const best = useRef<{ key: string; zero: number }>({ key: startedAt, zero: Number.NaN });
  if (best.current.key !== startedAt) best.current = { key: startedAt, zero: Number.NaN };
  const seen = Date.now() - lastT;
  if (!(best.current.zero <= seen)) best.current.zero = seen;
  if (Number.isNaN(base)) return best.current.zero;
  return Math.min(base + 999, Math.max(base, best.current.zero));
}

/** Re-render this leaf (and only it) about twice a second while `on`. */
function useTick(on: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!on) return;
    setNow(Date.now());
    const id = setInterval(() => setNow(Date.now()), 500);
    return () => clearInterval(id);
  }, [on]);
  return on ? Math.max(now, Date.now() - 500) : now;
}

export interface WorkingLineProps {
  /** The session's start (`started_at`) and its last event time: the clock. */
  startedAt: string;
  lastT: number;
  /** The last turn's live view, or null before the first prompt. */
  view: WorkingView | null;
  /** The session is still running its turn (the summary's status says so before the turn's first event). */
  streaming: boolean;
}

/** Dashed-ring live LED: echoes the AURA Lab mark while a turn is actively streaming. */
function LiveRingLed() {
  return (
    <svg className="sx-ring-led" width="12" height="12" viewBox="0 0 14 14" aria-hidden="true">
      <circle cx="7" cy="7" r="5.5" fill="none" stroke="currentColor" strokeWidth="1.4" strokeDasharray="2.3 1.5" />
      <circle cx="7" cy="7" r="2.6" fill="currentColor" />
    </svg>
  );
}

function sameWorkingView(a: WorkingView | null, b: WorkingView | null): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.open === b.open &&
    a.n === b.n &&
    a.startT === b.startT &&
    a.endT === b.endT &&
    a.out === b.out &&
    a.think === b.think &&
    a.estimated === b.estimated &&
    a.thinkEstimated === b.thinkEstimated &&
    a.rate === b.rate &&
    a.state === b.state &&
    a.tool === b.tool
  );
}

/**
 * One fixed-height line under the message box. It always takes its place (idle it shows the last turn's
 * result, before the first prompt the keys), so nothing shifts when a turn starts or ends.
 */
export const WorkingLine = memo(
  function WorkingLine({ startedAt, lastT, view, streaming }: WorkingLineProps) {
    const open = !!view?.open;
    const zero = useSessionZero(startedAt, lastT);
    const now = useTick(open);
    if (!view) {
      // before the first prompt; or a prompt just sent whose turn has no event yet
      return (
        <div className="sx-work" data-state={streaming ? "starting" : "ready"} data-open={streaming || undefined} role="status" aria-live="off">
          <span className="sx-work-st">{streaming ? <LiveRingLed /> : <i className="sx-led off" aria-hidden="true" />}<span className="sx-work-w">{streaming ? "Starting…" : "Ready"}</span></span>
          <span className="sx-work-keys">{streaming ? <><kbd>esc</kbd> to stop</> : <><kbd>⏎</kbd> send · <kbd>⇧⏎</kbd> new line</>}</span>
        </div>
      );
    }
    const ms = open ? Math.max(view.startT <= lastT ? lastT - view.startT : 0, now - zero - view.startT) : Math.max(0, (view.endT ?? lastT) - view.startT);
    const word = view.state === "tool" && view.tool ? `${WORD.tool} ${view.tool}` : WORD[view.state];
    const led = view.state === "needs_you" || view.state === "error" ? <i className="sx-tri" aria-hidden="true" /> : open ? <LiveRingLed /> : <i className="sx-led off" aria-hidden="true" />;
    return (
      <div className="sx-work" data-state={view.state} data-open={open || undefined} role="status" aria-live="off"
        aria-label={`${word} ${elapsedText(ms)}, ${view.estimated ? "about " : ""}${view.out} output tokens`}>
        <span className="sx-work-st" title={word}>{led}<span className="sx-work-w">{word}</span></span>
        <span className="sx-work-n" data-k="elapsed">{elapsedText(ms)}</span>
        <span className="sx-work-n" data-k="out" title={view.estimated ? "Estimated from what streamed; the agent's own count replaces it when it reports" : "The agent's own count"}>
          ↓ <b data-testid="live-out">{liveTokens(view.out, view.estimated)}</b> tokens
        </span>
        <span className="sx-work-n" data-k="rate"><b>{liveRate(view.rate, view.estimated)}</b></span>
        <span className="sx-work-n" data-k="think">{view.think > 0 ? <><b>{liveTokens(view.think, view.thinkEstimated)}</b> thinking</> : null}</span>
        {open ? <span className="sx-work-keys"><kbd>esc</kbd> to stop</span> : null}
      </div>
    );
  },
  (a, b) =>
    a.startedAt === b.startedAt &&
    a.streaming === b.streaming &&
    sameWorkingView(a.view, b.view) &&
    (a.lastT === b.lastT || (!!b.view && !b.view.open && b.view.endT !== null)),
);
