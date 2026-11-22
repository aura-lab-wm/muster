// The live turn readouts: the composer's working line (like Claude Code's "✻ Thinking… (12s · ↓ 1.2k tokens ·
// esc to interrupt)") and the token formatting the stats rail and the session rows share. Every count here is the
// live count of ../state/tokest (contract C4): an estimate ("≈") while the model writes, the agent's own number the
// moment it reports.
import { memo, useRef } from "react";
import { tokens } from "../format";
import type { LiveActivityView, LivePhase, WorkingState, WorkingView } from "../state/events";
import { useClockText } from "../state/clock";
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
    // The elapsed text on the one shared clock: this line renders again when its seconds change, not on a timer of its own.
    const elapsed = useClockText((now) => {
      if (!view) return "";
      return elapsedText(open ? Math.max(view.startT <= lastT ? lastT - view.startT : 0, now - zero - view.startT) : Math.max(0, (view.endT ?? lastT) - view.startT));
    }, 1000, open);
    if (!view) {
      // before the first prompt; or a prompt just sent whose turn has no event yet
      return (
        <div className="sx-work" data-state={streaming ? "starting" : "ready"} data-open={streaming || undefined} role="status" aria-live="off">
          <span className="sx-work-st">{streaming ? <LiveRingLed /> : <i className="sx-led off" aria-hidden="true" />}<span className="sx-work-w">{streaming ? "Starting…" : "Ready"}</span></span>
          <span className="sx-work-keys">{streaming ? <><kbd>esc</kbd> to stop</> : <><kbd>⏎</kbd> send · <kbd>⇧⏎</kbd> new line</>}</span>
        </div>
      );
    }
    const word = view.state === "tool" && view.tool ? `${WORD.tool} ${view.tool}` : WORD[view.state];
    const led = view.state === "needs_you" || view.state === "error" ? <i className="sx-tri" aria-hidden="true" /> : open ? <LiveRingLed /> : <i className="sx-led off" aria-hidden="true" />;
    return (
      <div className="sx-work" data-state={view.state} data-open={open || undefined} role="status" aria-live="off"
        aria-label={`${word} ${elapsed}, ${view.estimated ? "about " : ""}${view.out} output tokens`}>
        <span className="sx-work-st" title={word}>{led}<span className="sx-work-w">{word}</span></span>
        <span className="sx-work-n" data-k="elapsed">{elapsed}</span>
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

const PHASE_BADGE: Record<LivePhase, string> = {
  starting: "STARTING",
  thinking: "THINKING",
  tool_input: "TOOL CALL",
  tool: "RUNNING TOOL",
  writing: "WRITING",
  working: "WORKING",
  needs_you: "NEEDS YOU",
  done: "COMPLETE",
  stopped: "STOPPED",
  error: "ERROR",
};

function PhaseGlyph({ phase, open }: { phase: LivePhase; open: boolean }) {
  if (phase === "needs_you" || phase === "error") {
    return <i className="sx-tri" aria-hidden="true" />;
  }
  if (!open) {
    if (phase === "stopped") return <i className="sx-led off" aria-hidden="true" />;
    return (
      <svg className="sx-lc-glyph done" width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.9" aria-hidden="true">
        <path d="M3.2 8.4 6.5 11.7 12.8 4.8" strokeLinecap="round" strokeLinejoin="round" />
      </svg>
    );
  }
  switch (phase) {
    case "thinking":
      return (
        <svg className="sx-lc-glyph spin" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
          <path d="M8 1.8v12.4M1.8 8h12.4M3.6 3.6l8.8 8.8M12.4 3.6l-8.8 8.8" strokeLinecap="round" />
        </svg>
      );
    case "tool_input":
      return (
        <svg className="sx-lc-glyph pulse" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
          <path d="M5.5 3.5 2.5 8l3 4.5M10.5 3.5l3 4.5-3 4.5" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
      );
    case "tool":
      return (
        <svg className="sx-lc-glyph pulse" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
          <rect x="2" y="2.5" width="12" height="11" rx="2" />
          <path d="m5 6.2 2.4 1.8L5 9.8M8.8 10h2.4" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
      );
    case "writing":
      return (
        <svg className="sx-lc-glyph wave" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true">
          <path d="M2.5 8h2.2l1.6-3.5 3.2 7 1.7-3.5h2.3" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
      );
    case "starting":
    case "working":
    default:
      return <LiveRingLed />;
  }
}

function sameActivityView(a: LiveActivityView | null, b: LiveActivityView | null): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.open === b.open &&
    a.turnN === b.turnN &&
    a.phase === b.phase &&
    a.startT === b.startT &&
    a.endT === b.endT &&
    a.out === b.out &&
    a.think === b.think &&
    a.estimated === b.estimated &&
    a.thinkEstimated === b.thinkEstimated &&
    a.rate === b.rate &&
    a.headline === b.headline &&
    a.subline === b.subline &&
    a.toolCount === b.toolCount &&
    a.editFiles === b.editFiles &&
    a.editAdded === b.editAdded &&
    a.editRemoved === b.editRemoved &&
    a.activeTool?.n === b.activeTool?.n &&
    a.activeTool?.status === b.activeTool?.status &&
    a.activeTool?.outputTail === b.activeTool?.outputTail
  );
}

export interface InFrameLiveTurnProps {
  startedAt: string;
  lastT: number;
  activity: LiveActivityView | null;
  streaming: boolean;
}

/**
 * In-frame coding-agent phase transition console rendered directly inside the framed transcript window
 * at the active turn frontier. Replicates and elevates real coding-agent transitions (Reason -> Tools -> Diffs -> Output)
 * with live morphing phase headers, animated progress rail, and settled turn receipt.
 */
export const InFrameLiveTurn = memo(
  function InFrameLiveTurn({ startedAt, lastT, activity, streaming }: InFrameLiveTurnProps) {
    const open = !!activity?.open || streaming;
    const zero = useSessionZero(startedAt, lastT);
    const elapsed = useClockText((now) => {
      if (!activity) return "0s";
      return elapsedText(
        open
          ? Math.max(activity.startT <= lastT ? lastT - activity.startT : 0, now - zero - activity.startT)
          : Math.max(0, (activity.endT ?? lastT) - activity.startT),
      );
    }, 1000, open);

    if (!activity) return null;

    const badge =
      activity.phase === "tool" && activity.activeTool
        ? `RUNNING · ${activity.activeTool.verb.toUpperCase()}`
        : PHASE_BADGE[activity.phase];
    const morphKey = `${activity.phase}:${activity.activeTool?.n ?? 0}:${activity.headline.slice(0, 32)}`;

    if (!open) {
      return (
        <div
          className="sx-live-card is-settled"
          data-phase={activity.phase}
          data-testid="inframe-live-turn"
          role="status"
          aria-live="off"
        >
          <div className="sx-lc-head">
            <span className="sx-lc-badge">
              <PhaseGlyph phase={activity.phase} open={false} />
              <span>{badge}</span>
            </span>
            <div className="sx-lc-trail" aria-label="Turn transition stages">
              {activity.stages.map((st, idx) => (
                <span key={st.id} className="sx-lc-chip" data-status={st.status}>
                  {idx > 0 && <i className="arr" aria-hidden="true">→</i>}
                  <b>{st.label}</b>
                  <span className="m">{st.meta}</span>
                </span>
              ))}
            </div>
            <div className="sx-lc-tele">
              <span className="t-item" data-k="elapsed">{elapsed}</span>
              <span className="t-item" data-k="out">↓ <b>{liveTokens(activity.out, activity.estimated)}</b> tok</span>
              {activity.rate != null && <span className="t-item" data-k="rate"><b>{liveRate(activity.rate, activity.estimated)}</b></span>}
              {activity.think > 0 && (
                <span className="t-item" data-k="think">✻ <b>{liveTokens(activity.think, activity.thinkEstimated)}</b> think</span>
              )}
            </div>
          </div>
        </div>
      );
    }

    return (
      <div
        className="sx-live-card is-open"
        data-phase={activity.phase}
        data-open="true"
        data-testid="inframe-live-turn"
        role="status"
        aria-live="off"
      >
        <div className="sx-lc-head">
          <span className="sx-lc-badge">
            <PhaseGlyph phase={activity.phase} open={true} />
            <span>{badge}</span>
          </span>
          <div className="sx-lc-title-wrap" key={morphKey}>
            <span className="sx-lc-title" title={activity.headline}>{activity.headline}</span>
          </div>
          <div className="sx-lc-tele">
            <span className="t-item" data-k="elapsed">{elapsed}</span>
            <span className="t-item" data-k="out">↓ <b>{liveTokens(activity.out, activity.estimated)}</b> tok</span>
            <span className="t-item" data-k="rate"><b>{liveRate(activity.rate, activity.estimated)}</b></span>
            {activity.think > 0 && (
              <span className="t-item" data-k="think">✻ <b>{liveTokens(activity.think, activity.thinkEstimated)}</b> think</span>
            )}
          </div>
        </div>

        <div className="sx-lc-track" aria-hidden="true">
          <i />
        </div>

        <div className="sx-lc-pipe" aria-label="Coding agent transition pipeline">
          {activity.stages.map((st, idx) => (
            <div key={st.id} className="sx-lc-stage" data-status={st.status}>
              <span className="st-dot" aria-hidden="true">
                {st.status === "done" ? "✓" : st.status === "active" ? <i className="p-dot" /> : st.step}
              </span>
              <div className="st-txt">
                <span className="st-lbl">{st.label}</span>
                <span className="st-meta">{st.meta}</span>
              </div>
              {idx < activity.stages.length - 1 && (
                <span className="st-conn" aria-hidden="true">▸</span>
              )}
            </div>
          ))}
        </div>

        {activity.subline && (
          <div className="sx-lc-sub" key={`sub:${activity.phase}:${activity.subline.slice(0, 24)}`}>
            <span className="sub-k">{activity.phase === "tool" ? "EXEC" : activity.phase === "thinking" ? "TRACE" : "LIVE"}</span>
            <span className="sub-v">{activity.subline}</span>
          </div>
        )}
      </div>
    );
  },
  (a, b) =>
    a.startedAt === b.startedAt &&
    a.streaming === b.streaming &&
    sameActivityView(a.activity, b.activity) &&
    (a.lastT === b.lastT || (!!b.activity && !b.activity.open && b.activity.endT !== null)),
);

/**
 * Framed boot / ready stage shown inside the transcript window before the first prompt is sent
 * or while the session runtime is booting.
 */
export const InFrameBootStage = memo(function InFrameBootStage({
  agentName,
  model,
  streaming,
}: {
  agentName: string;
  model: string;
  streaming: boolean;
}) {
  return (
    <div className="sx-boot-card" data-state={streaming ? "starting" : "ready"}>
      <div className="sx-boot-head">
        <span className="sx-lc-badge">
          {streaming ? <LiveRingLed /> : <i className="sx-led" aria-hidden="true" />}
          <span>{streaming ? "STARTING SESSION" : "AGENT READY"}</span>
        </span>
        <span className="sx-boot-title">
          {streaming ? `Booting ${agentName} runtime on ${model}…` : "No messages yet. Send a prompt below."}
        </span>
      </div>
      {streaming && (
        <div className="sx-lc-track" aria-hidden="true">
          <i />
        </div>
      )}
      <div className="sx-lc-pipe" aria-hidden="true">
        {[
          { step: "01", label: "Reason", meta: streaming ? "connecting…" : "plan & think", status: streaming ? "active" : "idle" },
          { step: "02", label: "Tools", meta: "read · search · run", status: "idle" },
          { step: "03", label: "Diffs", meta: "live file patches", status: "idle" },
          { step: "04", label: "Output", meta: "token stream", status: "idle" },
        ].map((st, idx) => (
          <div key={st.step} className="sx-lc-stage" data-status={st.status}>
            <span className="st-dot">{st.status === "active" ? <i className="p-dot" /> : st.step}</span>
            <div className="st-txt">
              <span className="st-lbl">{st.label}</span>
              <span className="st-meta">{st.meta}</span>
            </div>
            {idx < 3 && <span className="st-conn">▸</span>}
          </div>
        ))}
      </div>
    </div>
  );
});
