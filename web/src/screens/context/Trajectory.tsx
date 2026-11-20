import { memo, useMemo, useRef, useState } from "react";
import type { ContextChangesReport } from "../../api/types";
import { ChangeDetail } from "./ContextHistory";
import { isEnded, pad2 } from "../../format";
import type { Turn } from "../../state/events";
import { useStoreActions, useStoreSel } from "../../state/store";
import { eventTiming, milliseconds, selectedTrajectoryRow, trajectoryEvents, trajectorySpan, type TrajectoryEvent, type TrajectorySelection } from "./trajectoryModel";
import "../../styles/trajectory.css";

const PAGE_SIZE = 25;

interface Props {
  id: string;
  turn: number | null;
  onTurn: (n: number) => void;
  changes?: ContextChangesReport | null;
  changeId?: number;
  navigationKey?: number;
  onContext: (n: number, at?: number, changeId?: number) => void;
}

function EventContent({ row }: { row: TrajectoryEvent }) {
  const detail = row.detail;
  if (detail.kind === "text") return <><h3>Recorded text</h3><pre>{detail.text || "No text recorded."}</pre></>;
  if (detail.kind === "change" && detail.change) return <ChangeDetail event={detail.change} />;
  if (detail.kind === "change") return <div className="tr-compaction">
    <b>Compaction notice</b>
    <p>{detail.before != null && detail.after != null ? `${detail.before.toLocaleString()} → ${detail.after.toLocaleString()} tokens` :
      detail.after != null ? `${detail.after.toLocaleString()} tokens after compaction` :
      detail.before != null ? `${detail.before.toLocaleString()} tokens before compaction` : "The recording omits the token counts."}</p>
  </div>;
  return <>
    {detail.patches.length > 0 && <><h3>Patch preview</h3>{detail.patches.map(patch => <div key={patch.path}>
      <p className="tr-path">{patch.path}</p>
      <div className="tr-diff" tabIndex={0} role="region" aria-label={`Patch for ${patch.path}`}>
        {patch.lines.length ? patch.lines.map((line, index) => <div key={index} data-line={line.kind}>
          {line.kind === "add" ? "+ " : line.kind === "del" ? "− " : "  "}{line.text}
        </div>) : <div>No textual changes recorded.</div>}
      </div>
    </div>)}</>}
    {detail.invocation && <><h3>Invocation</h3><pre>{detail.invocation}</pre></>}
    {detail.target && detail.target !== detail.invocation && !detail.patches.some(patch => patch.path === detail.target) &&
      <><h3>Target</h3><p className="tr-path">{detail.target}</p></>}
    {detail.output && <><h3>Tool output</h3><pre>{detail.output}</pre></>}
  </>;
}

function durationLabel(row: TrajectoryEvent, duration: number | null) {
  if (row.timing === "point") return "Point event";
  if (row.timing === "unreported") return "End unreported";
  if (duration == null) return "Unavailable";
  return milliseconds(duration) + (row.timing === "open" ? " so far" : "");
}

/** Memoized: the page above re-renders for every push and every scroll-spy step; this redraws only for its own inputs. */
export const Trajectory = memo(function Trajectory({ id, turn, changes, changeId, navigationKey = 0, onTurn, onContext }: Props) {
  const log = useStoreSel(s => s.logs[id]);
  const hist = useStoreSel(s => s.hist[id]);
  const session = useStoreSel(s => s.sessions.find(row => row.id === id));
  const { select } = useStoreActions();
  const [selection, setSelection] = useState<TrajectorySelection | null>(null);
  const detailPanel = useRef<HTMLElement>(null);
  const total = log?.turns.length ?? 0;
  const n = turn ?? total;
  const current = log?.turns[n - 1];
  const live = !!log && !!current && log.open === n && log.exitCode === undefined && !(session && isEnded(session)) && !log.truncated;
  const rows = useMemo(() => log && current ? trajectoryEvents(log, current, live, changes?.session === id ? changes.events : undefined) : [], [id, log, current, live, changes]);
  const selected = selectedTrajectoryRow(rows, id, n, navigationKey, selection, changeId, turn != null);
  const axis = log && current ? trajectorySpan(current, rows, log.lastT) : 0;
  const selectedIndex = selected ? rows.indexOf(selected) : 0;
  const pageStart = Math.floor(selectedIndex / PAGE_SIZE) * PAGE_SIZE;
  const contextEvents = rows.filter(row => row.detail.kind === "change");
  const lastContextEvent = contextEvents.at(-1);
  const openHistory = (row: TrajectoryEvent) => row.detail.kind === "change"
    ? onContext(n, row.start, row.detail.change?.id) : onContext(n);

  if (!current || !log) {
    let message = "Loading recorded events…";
    if (hist === "error") message = "Could not load the session recording.";
    else if (n > 0 && total > 0) message = `The recording contains no events for turn ${n}.`;
    else if (hist === "none") message = "No event recording is available for this session.";
    else if (log || hist === "empty") message = "No recorded turns yet.";
    return <section className="tr-card tr-empty"><h2>Turn trajectory</h2><p role="status">{message}</p>
      {hist === "error" && <button className="tr-link" onClick={() => select(id)}>Retry</button>}
      {total > 0 && <button className="tr-link" onClick={() => onTurn(total)}>View turn {total}</button>}
    </section>;
  }

  const pick = (row: TrajectoryEvent, focusDetail = true) => {
    setSelection({ session: id, turn: n, visit: navigationKey, key: row.key, seq: row.seq });
    if (focusDetail && window.matchMedia("(max-width: 720px)").matches) detailPanel.current?.focus();
  };
  const totalLabel = current.endT != null && axis === current.endT - current.startT ? "total" : "recorded";
  return <div className="tr-workspace">
    <section aria-label="Turn trajectory">
      <div className="tr-card">
        <div className="tr-heading"><div><h2>Turn trajectory</h2><p>Elapsed time from the start of turn {n}</p></div>
          <span className="tr-chip">{milliseconds(axis)} {totalLabel}</span>
        </div>
        <div className="tr-grid tr-axis" aria-hidden="true"><span>Event</span><div className="tr-marks">{[0, .25, .5, .75, 1].map(f =>
          <span key={f}>{axis || f === 0 ? milliseconds(axis * f) : ""}</span>)}</div><span>Time</span></div>
        {rows.slice(pageStart, pageStart + PAGE_SIZE).map(row => {
          const { offset, duration, left, width } = eventTiming(row, current, axis);
          return <button type="button" className="tr-grid tr-event" key={row.key} data-group={row.group} aria-pressed={row === selected}
            onClick={() => pick(row)} title={`${row.title} · ${offset == null ? "Offset unavailable" : "+" + milliseconds(offset)} · ${durationLabel(row, duration)}`}>
            <span className="tr-name"><b>{row.title}</b><small>{row.label}</small></span>
            <span aria-hidden="true" className="tr-track">{offset != null && <i className={width ? "tr-bar" : "tr-point"} data-open={row.timing === "open" || undefined}
              style={{ left: `clamp(0px, ${left}%, calc(100% - ${width ? 3 : 8}px))`, width: width ? `${width}%` : undefined }} />}</span>
            <span className="tr-time">{row.timing === "point" ? <span aria-label="Point event">◆</span> : duration != null ? milliseconds(duration) : "—"}</span>
          </button>;
        })}
        {!rows.length && <p className="tr-quiet">No conversation, tool, or context events were recorded for this turn.</p>}
        <div className="tr-footer"><div className="tr-legend">
          {["Conversation", "Tool", "Context", ...(rows.some(r => r.group === "Session") ? ["Session"] : [])].map(group =>
            <span key={group} data-group={group}><i />{group}</span>)}
        </div>{rows.length <= PAGE_SIZE ? <span>{rows.length} event{rows.length === 1 ? "" : "s"}</span> :
          <div className="tr-paging">
            <button type="button" aria-label="Previous events" disabled={pageStart === 0} onClick={() => pick(rows[pageStart - PAGE_SIZE], false)}>‹</button>
            <span>{pageStart + 1}–{Math.min(rows.length, pageStart + PAGE_SIZE)} of {rows.length}</span>
            <button type="button" aria-label="Next events" disabled={pageStart + PAGE_SIZE >= rows.length} onClick={() => pick(rows[pageStart + PAGE_SIZE], false)}>›</button>
          </div>}</div>
        <div className="tr-nav"><span>{live ? "Turn in progress" : log.truncated && n === total ? "Recording truncated" : current.endT == null ? "Turn end unreported" : "Recorded turn"}</span>
          <div><button type="button" aria-label="Previous turn" disabled={n <= 1} onClick={() => onTurn(n - 1)}>‹</button>
            <b>Turn {n} of {total}</b>
            <button type="button" aria-label="Next turn" disabled={n >= total} onClick={() => onTurn(n + 1)}>›</button></div>
        </div>
      </div>
      {lastContextEvent && <div className="tr-card tr-note"><span className="tr-glyph" aria-hidden="true">⇥</span>
        <div><b>{lastContextEvent.detail.kind === "change" && lastContextEvent.detail.change?.kind === "compaction" && !lastContextEvent.detail.change.completion_unknown ? "Context compacted in this turn" : "Context changes in this turn"}</b><p>{contextEvents.length} recorded {contextEvents.length === 1 ? "change" : "changes"}</p></div>
        <button type="button" className="tr-link" onClick={() => openHistory(lastContextEvent)}>See history</button>
      </div>}
    </section>
    {selected && <aside ref={detailPanel} tabIndex={-1} className="tr-card tr-detail" aria-label="Event detail">
      <div className="tr-detailhead"><span>Event detail</span><small>{pad2(selectedIndex + 1)} / {pad2(rows.length)}</small></div>
      <EventDetail row={selected} turn={current} total={total} axis={axis} />
      <div className="tr-detailfoot"><button type="button" className="tr-link" onClick={() => openHistory(selected)}>Inspect turn {n} context</button></div>
    </aside>}
  </div>;
});

function EventDetail({ row, turn, total, axis }: { row: TrajectoryEvent; turn: Turn; total: number; axis: number }) {
  const { offset, duration } = eventTiming(row, turn, axis);
  return <div className="tr-detailbody"><span className="tr-eyebrow">{row.group}</span><h2>{row.title}</h2><p>{row.label}</p>
    <dl><div><dt>Turn</dt><dd>{turn.n} of {total}</dd></div>
      <div><dt>Start offset</dt><dd>{offset == null ? "Unavailable" : `+${milliseconds(offset)}`}</dd></div>
      <div><dt>{row.timing === "point" ? "Timing" : row.detail.kind === "text" && row.timing === "span" ? "Recorded span" : "Duration"}</dt><dd>{durationLabel(row, duration)}</dd></div>
      {row.status && <div><dt>Status</dt><dd>{row.status}</dd></div>}
    </dl>
    <EventContent row={row} />
  </div>;
}
