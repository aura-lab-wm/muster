import { memo, useMemo, useRef, useState } from "react";
import type { ContextChangesReport } from "../../api/types";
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

function patchStats(row: TrajectoryEvent): { add: number; del: number } | null {
  if (row.detail.kind !== "tool" || !row.detail.patches.length) return null;
  let add = 0;
  let del = 0;
  for (const patch of row.detail.patches) {
    for (const line of patch.lines) {
      if (line.kind === "add") add++;
      else if (line.kind === "del") del++;
    }
  }
  return add > 0 || del > 0 ? { add, del } : null;
}

function EventContent({ row }: { row: TrajectoryEvent }) {
  const detail = row.detail;
  if (detail.kind === "text") {
    return (
      <div>
        <div className="ci-sec-label"><span>Recorded text</span></div>
        <pre className="ci-codebox">{detail.text || "No text recorded."}</pre>
      </div>
    );
  }
  if (detail.kind === "change") {
    const ch = detail.change;
    const before = ch ? ch.before : detail.before;
    const after = ch ? ch.after : detail.after;
    const delta = before != null && after != null ? after - before : null;
    return (
      <div>
        <div className="ci-sec-label">
          <span>Compaction transition</span>
          <span>{ch?.trigger ? `${ch.trigger} trigger` : "agent boundary"}</span>
        </div>
        <dl className="ci-pair ci-bridge is-reported">
          <div className="ci-bridge-col">
            <dt className="ci-bridge-lbl">Before</dt>
            <dd className={`ci-bridge-val${before == null ? " unavail" : ""}`}>
              {before == null ? "Unavailable" : before.toLocaleString()}
            </dd>
            <small className="ci-bridge-src">{ch?.before_source === "reported" ? "Agent-reported" : before != null ? "Observed tokens" : "Not reported"}</small>
          </div>
          <div className="ci-bridge-arrow" aria-hidden="true">
            <span>→</span>
          </div>
          <div className="ci-bridge-col after">
            <dt className="ci-bridge-lbl">After</dt>
            <dd className={`ci-bridge-val${after == null ? " unavail" : ""}`}>
              {after == null ? "Unavailable" : after.toLocaleString()}
            </dd>
            <small className="ci-bridge-src">{ch?.after_source === "reported" ? "Agent-reported" : after != null ? "Observed tokens" : "Not reported"}</small>
          </div>
          <div className="ci-bridge-net">
            <div className="ci-bridge-net-row">
              <span>{ch?.summarized.length ? `${ch.summarized.length} summary checkpoint` : "Boundary recorded in turn"}</span>
              <b>{delta != null ? `${delta > 0 ? "+" : "−"}${Math.abs(delta).toLocaleString()} tok` : "Boundary recorded"}</b>
            </div>
            {before != null && before > 0 && after != null && (
              <div className="ci-bridge-track" aria-hidden="true">
                <i style={{ width: `${Math.max(2, Math.min(100, Math.round((after * 100) / before)))}%` }} />
              </div>
            )}
          </div>
        </dl>
      </div>
    );
  }
  return (
    <>
      {detail.patches.length > 0 && (
        <div>
          <div className="ci-sec-label"><span>Patch preview</span></div>
          {detail.patches.map(patch => (
            <div key={patch.path} className="ci-diff-wrap">
              <p className="tr-path">{patch.path}</p>
              <div className="tr-diff ci-diff" tabIndex={0} role="region" aria-label={`Patch for ${patch.path}`}>
                {patch.lines.length ? (
                  patch.lines.map((line, index) => (
                    <div key={index} data-line={line.kind}>
                      {line.kind === "add" ? "+ " : line.kind === "del" ? "− " : "  "}
                      {line.text}
                    </div>
                  ))
                ) : (
                  <div>No textual changes recorded.</div>
                )}
              </div>
            </div>
          ))}
        </div>
      )}
      {detail.invocation && (
        <div>
          <div className="ci-sec-label"><span>Invocation</span></div>
          <pre className="ci-codebox">{detail.invocation}</pre>
        </div>
      )}
      {detail.target && detail.target !== detail.invocation && !detail.patches.some(patch => patch.path === detail.target) && (
        <div>
          <div className="ci-sec-label"><span>Target</span></div>
          <p className="tr-path">{detail.target}</p>
        </div>
      )}
      {detail.output && (
        <div>
          <div className="ci-sec-label"><span>Tool output</span></div>
          <pre className="ci-codebox">{detail.output}</pre>
        </div>
      )}
    </>
  );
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
  const zeroSpan = axis <= 0;
  const selectedIndex = selected ? Math.max(0, rows.indexOf(selected)) : 0;
  const pageStart = Math.floor(selectedIndex / PAGE_SIZE) * PAGE_SIZE;
  const visibleRows = rows.slice(pageStart, pageStart + PAGE_SIZE);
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
    return (
      <section className="ci-sheet tr-card tr-empty">
        <div className="ci-hd"><h2 className="ci-hd-title">Turn trajectory</h2></div>
        <div className="tr-empty-body">
          <p role="status">{message}</p>
          {hist === "error" && <button className="tr-link" onClick={() => select(id)}>Retry</button>}
          {total > 0 && <button className="tr-link" onClick={() => onTurn(total)}>View turn {total}</button>}
        </div>
      </section>
    );
  }

  const pick = (row: TrajectoryEvent, focusDetail = true) => {
    setSelection({ session: id, turn: n, visit: navigationKey, key: row.key, seq: row.seq });
    if (focusDetail && window.matchMedia("(max-width: 720px)").matches) detailPanel.current?.focus();
  };
  const totalLabel = current.endT != null && axis === current.endT - current.startT ? "total" : "recorded";
  const statusText = live ? "Turn in progress" : log.truncated && n === total ? "Recording truncated" : current.endT == null ? "Turn end unreported" : "Recorded turn";

  return (
    <div className="tr-workspace ci-grid-2">
      <section aria-label="Turn trajectory" className="ci-stack">
        <div className="ci-sheet tr-card">
          <div className="ci-hd tr-heading">
            <h2 className="ci-hd-title">Turn trajectory</h2>
            <div className="ci-stepper" role="group" aria-label="Turn selector">
              <button type="button" aria-label="Previous turn" disabled={n <= 1} onClick={() => onTurn(n - 1)}>‹</button>
              <span>Turn {n} of {total}</span>
              <button type="button" aria-label="Next turn" disabled={n >= total} onClick={() => onTurn(n + 1)}>›</button>
            </div>
            <span className="ci-badge tr-chip">
              {zeroSpan ? "0 s · sequence order" : `${milliseconds(axis)} ${totalLabel}`}
            </span>
            <div className="ci-hd-right">
              <div className="tr-legend tr-leg" aria-hidden="true">
                {["Conversation", "Tool", "Context", ...(rows.some(r => r.group === "Session") ? ["Session"] : [])].map(group => (
                  <span key={group} data-group={group}><i className="tr-pip" />{group}</span>
                ))}
              </div>
              <span className="ci-hd-sep" aria-hidden="true" />
              {rows.length <= PAGE_SIZE ? (
                <span className="code">{rows.length} event{rows.length === 1 ? "" : "s"}</span>
              ) : (
                <div className="tr-paging">
                  <button type="button" aria-label="Previous events" disabled={pageStart === 0} onClick={() => pick(rows[pageStart - PAGE_SIZE], false)}>‹</button>
                  <span>{pageStart + 1}–{Math.min(rows.length, pageStart + PAGE_SIZE)} of {rows.length}</span>
                  <button type="button" aria-label="Next events" disabled={pageStart + PAGE_SIZE >= rows.length} onClick={() => pick(rows[pageStart + PAGE_SIZE], false)}>›</button>
                </div>
              )}
            </div>
          </div>

          <div className="tr-cols tr-grid tr-axis tr-ruler" aria-hidden="true">
            <span>#</span>
            <span>Event &amp; target</span>
            <div className="tr-ruler-ticks tr-marks">
              {zeroSpan ? (
                <>
                  <span>seq {pad2(pageStart + 1)}</span>
                  <span>ordinal event order</span>
                  <span>seq {pad2(pageStart + Math.max(1, visibleRows.length))}</span>
                </>
              ) : (
                [0, 0.25, 0.5, 0.75, 1].map(f => (
                  <span key={f}>{axis || f === 0 ? milliseconds(axis * f) : ""}</span>
                ))
              )}
            </div>
            <span className="tr-r">Offset</span>
            <span className="tr-r">Duration</span>
          </div>

          {visibleRows.map((row, idx) => {
            const { offset, duration, left, width } = eventTiming(row, current, axis);
            const seqNum = pad2(pageStart + idx + 1);
            const seqLeft = ((idx + 0.5) / Math.max(1, visibleRows.length)) * 100;
            const posLeft = zeroSpan ? seqLeft : left;
            const stats = patchStats(row);
            return (
              <button
                type="button"
                className={`tr-cols tr-grid tr-row tr-event${row.group === "Context" ? " is-ctx" : ""}`}
                key={row.key}
                data-group={row.group}
                aria-pressed={row === selected}
                onClick={() => pick(row)}
                title={`${row.title} · ${offset == null ? "Offset unavailable" : "+" + milliseconds(offset)} · ${durationLabel(row, duration)}`}
              >
                <span className="tr-idx">{seqNum}</span>
                <span className="tr-ev tr-name">
                  <i className="tr-pip" data-group={row.group} aria-hidden="true" />
                  <span className="tr-ev-text">
                    <b>{row.title}</b>
                    <small>{row.label}</small>
                  </span>
                  {stats && (
                    <span className="tr-diff-pill" aria-hidden="true">
                      <span className="add">+{stats.add}</span>
                      <span className="del">−{stats.del}</span>
                    </span>
                  )}
                </span>
                <span aria-hidden="true" className={`tr-track${zeroSpan ? " seq-mode" : ""}`}>
                  {(offset != null || zeroSpan) && (
                    <i
                      className={!zeroSpan && width ? "tr-span tr-bar" : "tr-point"}
                      data-group={row.group}
                      data-open={row.timing === "open" || undefined}
                      style={{
                        left: `clamp(0px, ${posLeft.toFixed(1)}%, calc(100% - ${!zeroSpan && width ? 4 : 8}px))`,
                        width: !zeroSpan && width ? `${Math.max(2, width).toFixed(1)}%` : undefined,
                      }}
                    />
                  )}
                </span>
                <span className="tr-num muted">{offset == null ? "—" : `+${milliseconds(offset)}`}</span>
                <span className={`tr-num tr-time${row.group === "Context" ? " attn" : ""}`}>
                  {row.timing === "point" ? <span aria-label="Point event">◆ point</span> : duration != null ? milliseconds(duration) : "—"}
                </span>
              </button>
            );
          })}

          {!rows.length && <p className="tr-quiet">No conversation, tool, or context events were recorded for this turn.</p>}

          {lastContextEvent ? (
            <div className="tr-unconformity tr-note">
              <i className="tr-unconformity-mark" aria-hidden="true" />
              <b>
                {lastContextEvent.detail.kind === "change" && lastContextEvent.detail.change?.kind === "compaction" && !lastContextEvent.detail.change.completion_unknown
                  ? `Context compacted in Turn ${n}`
                  : `Context changes in Turn ${n}`}
              </b>
              <span>
                · {contextEvents.length} recorded {contextEvents.length === 1 ? "change" : "changes"}
              </span>
              <button type="button" className="ci-jump-link tr-link" onClick={() => openHistory(lastContextEvent)}>
                See compaction evidence ↓
              </button>
            </div>
          ) : (
            <div className="tr-foot-bar">
              <span>{statusText}</span>
              <span className="code">Elapsed from start of turn {n}</span>
            </div>
          )}
        </div>
      </section>

      {selected && (
        <aside ref={detailPanel} tabIndex={-1} className="ci-bezel tr-card tr-detail" aria-label="Event detail">
          <div className="ci-bezel-top tr-detailhead">
            <span className={`ci-bezel-tag${selected.group === "Context" ? " attn" : ""}`}>
              {selected.group === "Context"
                ? "◆ Context Unconformity"
                : selected.detail.kind === "tool" && selected.detail.patches.length > 0
                  ? "File Edit · Tool"
                  : `${selected.group} Event`}
            </span>
            <div className="ci-bezel-nav">
              <small>{pad2(selectedIndex + 1)} / {pad2(rows.length)}</small>
              <button
                type="button"
                aria-label="Previous event"
                disabled={selectedIndex <= 0}
                onClick={() => pick(rows[selectedIndex - 1], false)}
              >
                ‹
              </button>
              <button
                type="button"
                aria-label="Next event"
                disabled={selectedIndex >= rows.length - 1}
                onClick={() => pick(rows[selectedIndex + 1], false)}
              >
                ›
              </button>
            </div>
          </div>
          <EventDetail row={selected} turn={current} total={total} axis={axis} />
          <div className="ci-bezel-foot tr-detailfoot">
            <button type="button" className="ci-jump-link tr-link" onClick={() => openHistory(selected)}>
              Inspect turn {n} context ↓
            </button>
            <span className="code ci-bezel-seq">seq #{pad2(selectedIndex + 1)}</span>
          </div>
        </aside>
      )}
    </div>
  );
});

function EventDetail({ row, turn, total, axis }: { row: TrajectoryEvent; turn: Turn; total: number; axis: number }) {
  const { offset, duration } = eventTiming(row, turn, axis);
  return (
    <div className="ci-bezel-body tr-detailbody">
      <div className="ci-bezel-head">
        <span className="tr-eyebrow sr-only">{row.group}</span>
        <h2>{row.title}</h2>
        <span className="ci-bezel-submono">{row.label}</span>
      </div>
      <dl className={`ci-metrics${row.status ? " cols-2" : ""}`}>
        <div className={`ci-mcell ${row.group === "Context" ? "attn" : "accent"}`}>
          <dt>Turn</dt>
          <dd>{turn.n} of {total}</dd>
        </div>
        <div className="ci-mcell">
          <dt>Start offset</dt>
          <dd>{offset == null ? "Unavailable" : `+${milliseconds(offset)}`}</dd>
        </div>
        <div className="ci-mcell">
          <dt>{row.timing === "point" ? "Timing" : row.detail.kind === "text" && row.timing === "span" ? "Recorded span" : "Duration"}</dt>
          <dd>{durationLabel(row, duration)}</dd>
        </div>
        {row.status && (
          <div className="ci-mcell">
            <dt>Status</dt>
            <dd>{row.status}</dd>
          </div>
        )}
      </dl>
      <EventContent row={row} />
    </div>
  );
}
