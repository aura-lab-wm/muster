import { memo, useId, useMemo, useState } from "react";
import type { ChangesState } from "./useContextChanges";
import type { ContextChange, ContextPoint, ContextView } from "../../api/types";

const num = (n: number) => n.toLocaleString();
const signed = (n: number) => (n > 0 ? `+${num(n)}` : n < 0 ? `−${num(-n)}` : "0");
const pointKey = (p: ContextPoint) => p.n ?? `${p.turn}/${p.call ?? 0}/${p.t}`;
const turnLabel = (n: number) => (n === 0 ? "Session start" : `Turn ${n}`);
const changeName = (e: ContextChange) =>
  e.kind === "compaction"
    ? e.completion_unknown
      ? "Compaction notice"
      : "Compaction"
    : e.kind === "clearing"
      ? "Targeted clearing"
      : "Context decrease";
const totalSource = (source: ContextChange["before_source"]) =>
  source === "estimate" ? "Agent estimate" : source === "reported" ? "Agent-reported tokens" : "Observed tokens";
const sectionName = (s: string) => s.replaceAll("_", " ").replace(/^./, (c) => c.toUpperCase());
const offset = (ms: number) => `${Math.floor(ms / 60000)}m ${Math.floor(ms / 1000) % 60}s`;

/** Select the first measurement at or after the boundary within its turn. */
export function pointAtChange(points: ContextPoint[], event: ContextChange) {
  const within = points.filter((p) => p.turn === event.turn);
  return within.find((p) => p.t >= event.t) ?? within.at(-1);
}

export const ChangeDetail = memo(function ChangeDetail({ event }: { event: ContextChange }) {
  const reported = event.kind !== "decrease";
  return (
    <section className="ci-card ci-evidence" aria-label="Compaction evidence">
      <div className="ci-kicker">
        {reported ? changeName(event) : "Observed change"} · {turnLabel(event.turn)}
      </div>
      <h3>
        {event.kind === "clearing"
          ? "What did the agent clear?"
          : reported
            ? "What did compaction change?"
            : "What changed in context?"}
      </h3>
      <p className="ci-sub">
        Session time +{offset(event.t)}
        {event.trigger && ` · ${event.trigger === "auto" ? "Automatic" : "Manual"} trigger`}
      </p>
      <dl className="ci-pair">
        {(["before", "after"] as const).map((side) => (
          <div key={side}>
            <dt>{side === "before" ? "Before" : "After"}</dt>
            <dd>{event[side] == null ? "Unavailable" : num(event[side])}</dd>
            {event[side] != null && <small>{totalSource(event[`${side}_source`])}</small>}
          </div>
        ))}
      </dl>
      {!!event.removed.length && (
        <>
          <h4>Removed</h4>
          <ul>
            {event.removed.map((s) => (
              <li key={s}>{s}</li>
            ))}
          </ul>
        </>
      )}
      {!!event.summarized.length && (
        <>
          <h4>Summarized</h4>
          <ul>
            {event.summarized.map((s) => (
              <li key={s}>{s}</li>
            ))}
          </ul>
        </>
      )}
      {event.completion_unknown && <p>The older recording contains a compaction notice without a completion status.</p>}
      {reported && !event.removed.length && !event.summarized.length && (
        <>
          <h4>Removed or summarized</h4>
          <p>The agent did not identify which messages, files, or tool results it removed or summarized.</p>
        </>
      )}
      {!!event.before_inventory?.length && (
        <>
          <h4>Recorded before compaction</h4>
          <ul>
            {event.before_inventory.map((s) => (
              <li key={s}>{s}</li>
            ))}
          </ul>
        </>
      )}
      {!!event.retained.length && (
        <>
          <h4>Explicitly retained</h4>
          <ul>
            {event.retained.map((s) => (
              <li key={s}>{s}</li>
            ))}
          </ul>
        </>
      )}
      {!reported && <p>The measured context shrank. No compaction event was reported at this boundary.</p>}
      {!!event.sections.length && (
        <>
          <h4>Changes between breakdowns</h4>
          <table>
            <thead>
              <tr>
                <th>Section</th>
                <th>Before</th>
                <th>After</th>
                <th>Change</th>
              </tr>
            </thead>
            <tbody>
              {event.sections.map((s) => (
                <tr key={s.id}>
                  <th scope="row">
                    {sectionName(s.id)}
                    {s.estimated && <small> (estimated)</small>}
                  </th>
                  <td>{num(s.before)}</td>
                  <td>{num(s.after)}</td>
                  <td>{signed(s.after - s.before)}</td>
                </tr>
              ))}
            </tbody>
          </table>
          <p className="ci-sub">
            These measurements include all activity between the two breakdowns. Message subcategories are included in
            the messages total.
          </p>
        </>
      )}
    </section>
  );
});

function HistoryChart({
  points,
  index,
  events,
  choose,
  inspect,
}: {
  points: ContextPoint[];
  index: number;
  events: ContextChange[];
  choose: (i: number) => void;
  inspect: (e: ContextChange) => void;
}) {
  const id = useId();
  const geom = useMemo(() => {
    const ceiling = points.reduce((max, p) => Math.max(max, p.total, p.cache_read ?? 0), 1);
    const x = (i: number) => 62 + (i * 676) / Math.max(1, points.length - 1);
    const y = (n: number) => 177 - (151 * n) / ceiling;
    const line = (key: "total" | "cache_read") => {
      let start = true;
      return points
        .map((p, i) => {
          const n = p[key];
          if (n == null) {
            start = true;
            return "";
          }
          const cmd = start ? "M" : "L";
          start = false;
          return `${cmd}${x(i).toFixed(1)},${y(n).toFixed(1)}`;
        })
        .join(" ");
    };
    return { ceiling, x, y, total: line("total"), cache: line("cache_read") };
  }, [points]);
  const markers = useMemo(() => {
    const byTurn = new Map<number, number[]>();
    points.forEach((p, i) => {
      let a = byTurn.get(p.turn);
      if (!a) {
        a = [];
        byTurn.set(p.turn, a);
      }
      a.push(i);
    });
    const found = new Map<number, ContextChange>();
    for (const event of events) {
      if (event.kind === "decrease") continue;
      const indices = byTurn.get(event.turn);
      if (indices?.length) found.set(indices.find((i) => points[i].t >= event.t) ?? indices[indices.length - 1], event);
    }
    return found;
  }, [events, points]);
  const { ceiling, x, y } = geom,
    p = points[index];
  if (!points.length) return null;
  return (
    <>
      <svg
        viewBox="0 0 760 208"
        className="ci-plot"
        role="img"
        aria-labelledby={id}
        onClick={(e) => {
          const svg = e.currentTarget,
            matrix = svg.getScreenCTM();
          if (!matrix) return;
          const at = new DOMPoint(e.clientX, e.clientY).matrixTransform(matrix.inverse()).x;
          choose(Math.max(0, Math.min(points.length - 1, Math.round(((at - 62) / 676) * (points.length - 1)))));
        }}
      >
        <title id={id}>
          Context and cache read by measurement, {p ? turnLabel(p.turn) + " selected" : "across the session"}
        </title>
        {[0, 0.5, 1].map((f) => (
          <g key={f}>
            <line x1="62" x2="738" y1={y(ceiling * f)} y2={y(ceiling * f)} className="ci-grid" />
            <text x="54" y={y(ceiling * f) + 4} textAnchor="end">
              {num(Math.round(ceiling * f))}
            </text>
          </g>
        ))}
        <path className="ci-area" d={`${geom.total} L${x(points.length - 1)},177 L62,177 Z`} />
        <path className="ci-total" d={geom.total} />
        <path className="ci-cache" d={geom.cache} />
        {Array.from(markers, ([i, event]) => (
          <g
            key={i}
            onClick={(e) => {
              e.stopPropagation();
              inspect(event);
            }}
          >
            <title>
              {turnLabel(event.turn)} · {changeName(event)}
            </title>
            <circle cx={x(i)} cy={y(points[i].total)} r="11" fill="transparent" />
            <rect
              x={x(i) - 4}
              y={y(points[i].total) - 4}
              width="8"
              height="8"
              transform={`rotate(45 ${x(i)} ${y(points[i].total)})`}
              className="ci-mark"
            />
          </g>
        ))}
        {p && (
          <g pointerEvents="none">
            <line className="ci-cursor" x1={x(index)} x2={x(index)} y1="16" y2="177" />
            <circle className="ci-dot" cx={x(index)} cy={y(p.total)} r="5" />
          </g>
        )}
        <text x="62" y="199">
          {turnLabel(points[0].turn)}
        </text>
        {points.length > 1 && (
          <text x="738" y="199" textAnchor="end">
            {turnLabel(points[points.length - 1].turn)}
          </text>
        )}
      </svg>
      <div className="ci-legend">
        <span>━ In context</span>
        <span>┄ Cache read</span>
        {markers.size > 0 && <span>◆ Agent notice</span>}
      </div>
    </>
  );
}

const NO_EVENTS: ContextChange[] = [];
type HistoryProps = {
  navigationKey: number;
  changes: ChangesState;
  changeId?: number;
  changeAt?: number;
  view: ContextView | null;
  turn: number | null;
  onTurn: (n: number) => void;
  onTrajectory: (n: number, id?: number) => void;
};
/** The history reads only the view's series and whether a view is held: a push that adds no point does not redraw it. */
export const historyPropsEqual = (a: HistoryProps, b: HistoryProps) =>
  a.navigationKey === b.navigationKey && a.changes === b.changes && a.changeId === b.changeId && a.changeAt === b.changeAt &&
  a.turn === b.turn && a.onTurn === b.onTurn && a.onTrajectory === b.onTrajectory &&
  a.view?.series === b.view?.series && !!a.view === !!b.view;

/** Memoized: the page above re-renders for every scroll-spy step and every push; the history redraws only for its own inputs. */
export const ContextHistory = memo(function ContextHistory({
  view,
  turn,
  onTurn,
  onTrajectory,
  changeAt,
  changeId,
  changes,
  navigationKey,
}: HistoryProps) {
  const { report, error, retry } = changes;
  const [selection, setSelection] = useState<{
    navigationKey: number;
    eventId: number | null;
    pointKey?: string | number;
  }>();
  const manual = selection?.navigationKey === navigationKey ? selection : undefined;
  const eventId = manual?.eventId,
    selectedKey = manual?.pointKey;
  const [page, setPage] = useState(0);
  const events = report?.events ?? NO_EVENTS,
    points = view?.series ?? [];
  const event = events.find(
    (e) =>
      e.turn === turn &&
      (eventId === undefined
        ? changeId != null
          ? e.id === changeId
          : e.t === changeAt && e.kind !== "decrease"
        : e.id === eventId),
  );
  const whichTurn = turn ?? points.at(-1)?.turn ?? events.at(-1)?.turn;
  const within = points.filter((p) => p.turn === whichTurn);
  const point =
    (event ? pointAtChange(points, event) : within.find((p) => pointKey(p) === selectedKey)) ?? within.at(-1);
  const idx = point ? points.indexOf(point) : -1;
  const choose = (i: number) => {
    const p = points[i];
    if (p) {
      onTurn(p.turn);
      setSelection({ navigationKey, pointKey: pointKey(p), eventId: null });
    }
  };
  const chooseEvent = (e: ContextChange) => {
    onTurn(e.turn);
    setSelection({ navigationKey, eventId: e.id });
  };
  const pages = Math.max(1, Math.ceil(events.length / 8)),
    shownPage = Math.min(page, pages - 1);
  const list = events.slice(Math.max(0, events.length - (shownPage + 1) * 8), events.length - shownPage * 8).reverse();
  const turnChanges = events.filter((e) => e.turn === whichTurn);
  const previous = idx > 0 ? points[idx - 1] : null;
  return (
    <div className="ci-layout">
      <div className="ci-stack">
        <section className="ci-card">
          <h2>Context history</h2>
          <p className="ci-sub">Tokens at each recorded context measurement</p>
          {points.length ? (
            <>
              <HistoryChart points={points} index={idx} events={events} choose={choose} inspect={chooseEvent} />
              <label className="ci-slider">
                Measurement{" "}
                <input
                  type="range"
                  min={0}
                  max={points.length - 1}
                  value={idx >= 0 ? idx : points.length - 1}
                  onChange={(e) => choose(Number(e.target.value))}
                  aria-label="Selected context measurement"
                  aria-valuetext={
                    point ? `${turnLabel(point.turn)}, ${num(point.total)} tokens` : "Select a measurement"
                  }
                />
              </label>
            </>
          ) : (
            <p className="ci-empty">{view ? "No context measurements recorded." : "Reading context measurements…"}</p>
          )}
        </section>
        <section className="ci-card">
          <h3>Context changes</h3>
          {error && (
            <p role="alert">
              Could not read context changes. {error}{" "}
              <button className="ci-action" onClick={retry}>
                Retry
              </button>
            </p>
          )}
          {!error && !report && <p role="status">Reading context changes…</p>}
          {report && !events.length && (
            <p className="ci-empty">No compactions, targeted clearing, or context decreases in the available record.</p>
          )}
          {list.map((e) => (
            <button className="ci-change" key={e.id} aria-pressed={e.id === event?.id} onClick={() => chooseEvent(e)}>
              <b>{turnLabel(e.turn)}</b>
              <span>
                {changeName(e)} <small>+{offset(e.t)}</small>
              </span>
              <strong>{e.before != null && e.after != null ? signed(e.after - e.before) : "Details"} ›</strong>
            </button>
          ))}
          {pages > 1 && (
            <div className="ci-pages">
              <button disabled={shownPage === 0} onClick={() => setPage(shownPage - 1)}>
                Newer
              </button>
              <span>
                {shownPage + 1} / {pages}
              </span>
              <button disabled={shownPage + 1 === pages} onClick={() => setPage(shownPage + 1)}>
                Older
              </button>
            </div>
          )}
          {report?.incomplete && <p className="ci-sub">Only part of the session record is available.</p>}
          {!!report?.omitted && (
            <p className="ci-sub">{num(report.omitted)} earlier changes exceed the retained history.</p>
          )}
        </section>
      </div>
      <div className="ci-stack" aria-live="polite">
        {event ? (
          <ChangeDetail event={event} />
        ) : (
          <section className="ci-card">
            <div className="ci-kicker">Snapshot detail{whichTurn != null && ` · ${turnLabel(whichTurn)}`}</div>
            {point ? (
              <>
                <h3>In context</h3>
                <strong className="ci-number">{num(point.total)}</strong>
                <p className="ci-sub">tokens{point.call != null && point.call > 0 && ` · API call ${point.call}`}</p>
                <dl className="ci-stats">
                  <div>
                    <dt>Cache read</dt>
                    <dd>{point.cache_read == null ? "Not reported" : num(point.cache_read)}</dd>
                  </div>
                  <div>
                    <dt>Change since previous measurement</dt>
                    <dd>{previous ? signed(point.total - previous.total) : "Unavailable"}</dd>
                  </div>
                </dl>
              </>
            ) : (
              <p>No measurement for this turn.</p>
            )}
            {turnChanges.length > 0 && (
              <button className="ci-action" onClick={() => chooseEvent(turnChanges[turnChanges.length - 1])}>
                Inspect {turnChanges.length > 1 ? "last change" : changeName(turnChanges[0]).toLowerCase()} in this turn
                →
              </button>
            )}
          </section>
        )}
        {whichTurn != null && whichTurn > 0 && (
          <button className="ci-action ci-jump" onClick={() => onTrajectory(whichTurn, event?.id)}>
            Open turn {whichTurn} in trajectory →
          </button>
        )}
      </div>
    </div>
  );
}, historyPropsEqual);
