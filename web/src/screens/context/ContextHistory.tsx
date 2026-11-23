import { memo, useId, useMemo, useState } from "react";
import type { ChangesState } from "./useContextChanges";
import type { ContextChange, ContextPoint, ContextVersionMark, ContextView } from "../../api/types";
import { tokens as fmtTok } from "../../format";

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

function niceCeiling(maxVal: number): number {
  if (maxVal <= 0) return 1000;
  const rough = maxVal * 1.08;
  const mag = Math.pow(10, Math.floor(Math.log10(rough)));
  const norm = rough / mag;
  const step =
    norm <= 1.2 ? 1.2 : norm <= 1.5 ? 1.5 : norm <= 2 ? 2 : norm <= 2.5 ? 2.5 : norm <= 3 ? 3 : norm <= 4 ? 4 : norm <= 5 ? 5 : norm <= 6 ? 6 : norm <= 8 ? 8 : 10;
  return Math.max(1, Math.round(step * mag));
}

/** Select the first measurement at or after the boundary within its turn. */
export function pointAtChange(points: ContextPoint[], event: ContextChange) {
  const within = points.filter((p) => p.turn === event.turn);
  return within.find((p) => p.t >= event.t) ?? within.at(-1);
}

export const ChangeDetail = memo(function ChangeDetail({
  event,
  embedded = false,
  onSnapshot,
  onTrajectory,
}: {
  event: ContextChange;
  embedded?: boolean;
  onSnapshot?: () => void;
  onTrajectory?: () => void;
}) {
  const reported = event.kind !== "decrease";
  const netDelta =
    event.before != null && event.after != null
      ? `${signed(event.after - event.before)} tok${event.before > 0 ? ` (${Math.round(((event.after - event.before) / event.before) * 100)}%)` : ""}`
      : event.after != null
        ? "Post-boundary total recorded"
        : "Boundary recorded";

  const body = (
    <div className={embedded ? "ci-embedded-evidence" : "ci-bezel-body"}>
      {!embedded && (
        <div className="ci-bezel-head">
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
        </div>
      )}
      {embedded && (
        <div className="ci-sec-label">
          <span>
            {event.kind === "clearing"
              ? "What did the agent clear?"
              : reported
                ? "What did compaction change?"
                : "What changed in context?"}
          </span>
          <span>Session time +{offset(event.t)}</span>
        </div>
      )}

      <dl className={`ci-pair ci-bridge${reported ? " is-reported" : ""}`}>
        <div className="ci-bridge-col">
          <dt className="ci-bridge-lbl">Before</dt>
          <dd className={`ci-bridge-val${event.before == null ? " unavail" : ""}`}>
            {event.before == null ? "Unavailable" : num(event.before)}
          </dd>
          {event.before != null && <small className="ci-bridge-src">{totalSource(event.before_source)}</small>}
        </div>
        <div className="ci-bridge-arrow" aria-hidden="true">
          <span>→</span>
        </div>
        <div className="ci-bridge-col after">
          <dt className="ci-bridge-lbl">After</dt>
          <dd className={`ci-bridge-val${event.after == null ? " unavail" : ""}`}>
            {event.after == null ? "Unavailable" : num(event.after)}
          </dd>
          {event.after != null && <small className="ci-bridge-src">{totalSource(event.after_source)}</small>}
        </div>
        <div className="ci-bridge-net">
          <div className="ci-bridge-net-row">
            <span>Net window change</span>
            <b>{netDelta}</b>
          </div>
          {event.before != null && event.before > 0 && event.after != null && (
            <div className="ci-bridge-track" aria-hidden="true">
              <i style={{ width: `${Math.max(2, Math.min(100, Math.round((event.after * 100) / event.before)))}%` }} />
            </div>
          )}
        </div>
      </dl>

      {!!event.removed.length && (
        <div className="ci-ev-block">
          <h4>Removed</h4>
          <ul className="ci-ev-list">
            {event.removed.map((s) => (
              <li key={s}>
                <span className="ci-ev-tag rem">− Removed</span>
                <span>{s}</span>
              </li>
            ))}
          </ul>
        </div>
      )}
      {!!event.summarized.length && (
        <div className="ci-ev-block">
          <h4>Summarized</h4>
          <ul className="ci-ev-list">
            {event.summarized.map((s) => (
              <li key={s}>
                <span className="ci-ev-tag sum">◆ Summary</span>
                <span>{s}</span>
              </li>
            ))}
          </ul>
        </div>
      )}
      {event.completion_unknown && <p className="ci-sub">The older recording contains a compaction notice without a completion status.</p>}
      {reported && !event.removed.length && !event.summarized.length && (
        <div className="ci-ev-block">
          <h4>Removed or summarized</h4>
          <p className="ci-sub">The agent did not identify which messages, files, or tool results it removed or summarized.</p>
        </div>
      )}
      {!!event.before_inventory?.length && (
        <div className="ci-ev-block">
          <h4>Recorded before compaction</h4>
          <ul className="ci-ev-list">
            {event.before_inventory.map((s) => (
              <li key={s}>
                <span className="ci-ev-tag">Before</span>
                <span>{s}</span>
              </li>
            ))}
          </ul>
        </div>
      )}
      {!!event.retained.length && (
        <div className="ci-ev-block">
          <h4>Explicitly retained</h4>
          <ul className="ci-ev-list">
            {event.retained.map((s) => (
              <li key={s}>
                <span className="ci-ev-tag ret">✓ Kept</span>
                <span>{s}</span>
              </li>
            ))}
          </ul>
        </div>
      )}
      {!reported && <p className="ci-sub">The measured context shrank. No compaction event was reported at this boundary.</p>}
      {!!event.sections.length && (
        <div className="ci-ev-block">
          <h4>Changes between breakdowns</h4>
          <table className="ci-mini-tbl">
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
                  <td className={s.after < s.before ? "is-drop" : undefined}>{signed(s.after - s.before)}</td>
                </tr>
              ))}
            </tbody>
          </table>
          <p className="ci-sub">
            These measurements include all activity between the two breakdowns. Message subcategories are included in
            the messages total.
          </p>
        </div>
      )}
    </div>
  );

  if (embedded) return body;

  return (
    <section className="ci-bezel ci-card ci-evidence" aria-label="Compaction evidence">
      <div className="ci-bezel-top">
        <span className="ci-bezel-tag attn ci-kicker">
          ◆ {reported ? changeName(event) : "Observed change"} · {turnLabel(event.turn)}
        </span>
        <div className="ci-bezel-nav">
          <span>+{offset(event.t)}</span>
          {onSnapshot && (
            <button type="button" className="ci-bezel-pill" onClick={onSnapshot} title="Switch to point snapshot">
              Snapshot
            </button>
          )}
        </div>
      </div>
      {body}
      {onTrajectory && (
        <div className="ci-bezel-foot">
          <button type="button" className="ci-jump-link ci-action ci-jump" onClick={onTrajectory}>
            Open turn {event.turn} in trajectory →
          </button>
          <span className="code ci-bezel-seq">change #{event.id}</span>
        </div>
      )}
    </section>
  );
});

function HistoryChart({
  points,
  index,
  events,
  versions,
  choose,
  inspect,
}: {
  points: ContextPoint[];
  index: number;
  events: ContextChange[];
  versions?: ContextVersionMark[];
  choose: (i: number) => void;
  inspect: (e: ContextChange) => void;
}) {
  const id = useId();
  const gradId = useId();
  const geom = useMemo(() => {
    const rawMax = points.reduce((max, p) => Math.max(max, p.total, p.cache_read ?? 0), 1);
    const ceiling = niceCeiling(rawMax);
    const x = (i: number) => (points.length <= 1 ? 400 : 62 + (i * 676) / Math.max(1, points.length - 1));
    const y = (n: number) => 176 - (146 * Math.min(n, ceiling)) / ceiling;
    const line = (key: "total" | "cache_read") => {
      if (points.length === 1 && key === "total") {
        const py = y(points[0].total).toFixed(1);
        return `M62,${py} L738,${py}`;
      }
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
        .filter(Boolean)
        .join(" ");
    };
    const totalLine = line("total");
    const area =
      points.length === 1
        ? `${totalLine} L738,176 L62,176 Z`
        : `${totalLine} L${x(points.length - 1).toFixed(1)},176 L${x(0).toFixed(1)},176 Z`;
    return { ceiling, x, y, total: totalLine, area, cache: line("cache_read") };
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

  const versionMarks = useMemo(() => {
    if (!versions?.length || points.length < 2) return [];
    const raw: { idx: number; label: string; lineX: number }[] = [];
    for (const v of versions) {
      if (v.n <= 1) continue;
      const idx = v.at_point > 0 && v.at_point < points.length ? v.at_point : points.findIndex((p) => p.turn > v.turn);
      if (idx > 0) raw.push({ idx, label: `v${v.n}`, lineX: geom.x(idx) });
    }
    raw.sort((a, b) => a.lineX - b.lineX);
    let lastRight = -Infinity;
    return raw.map((vm) => {
      const w = Math.max(26, vm.label.length * 7.2 + 10);
      const bx = Math.max(62 + w / 2, Math.min(738 - w / 2, vm.lineX));
      const showPill = bx - w / 2 >= lastRight + 6;
      if (showPill) lastRight = bx + w / 2;
      return { ...vm, showPill, badgeX: bx, badgeW: w };
    });
  }, [versions, points, geom]);

  const { ceiling, x, y } = geom;
  const p = points[index];
  if (!points.length) return null;

  const firstTurn = points[0].turn;
  const lastPt = points[points.length - 1];
  const lastTurn = lastPt.turn;
  const midIdx = Math.floor(points.length / 2);
  const midTurn = points[midIdx]?.turn;
  const midX = x(midIdx);
  const showMidLabel =
    points.length > 4 &&
    midTurn != null &&
    midTurn !== firstTurn &&
    midTurn !== lastTurn &&
    midX >= 185 &&
    midX <= 615;
  const endAxisLabel =
    lastTurn !== firstTurn
      ? turnLabel(lastTurn)
      : lastPt.call != null && lastPt.call > 0
        ? `API call ${lastPt.call}`
        : `Pt ${points.length}`;

  return (
    <div className="ch-plot-wrap">
      <svg
        viewBox="0 0 760 208"
        className="ci-plot ch-svg"
        role="img"
        aria-labelledby={id}
        onClick={(e) => {
          const svg = e.currentTarget;
          const matrix = svg.getScreenCTM();
          if (!matrix) return;
          const at = new DOMPoint(e.clientX, e.clientY).matrixTransform(matrix.inverse()).x;
          choose(Math.max(0, Math.min(points.length - 1, Math.round(((at - 62) / 676) * (points.length - 1)))));
        }}
      >
        <title id={id}>
          Context and cache read by measurement, {p ? turnLabel(p.turn) + " selected" : "across the session"}
        </title>
        <defs>
          <linearGradient id={gradId} x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor="var(--core-fill)" stopOpacity="0.24" />
            <stop offset="100%" stopColor="var(--core-fill)" stopOpacity="0.02" />
          </linearGradient>
        </defs>

        {/* Alternating turn bands */}
        {points.length > 2 &&
          points.map((pt, i) => {
            if (i === points.length - 1 || pt.turn % 2 === 0) return null;
            const x1 = x(i);
            const x2 = x(i + 1);
            return (
              <rect
                key={`band-${i}`}
                x={x1}
                y={30}
                width={Math.max(0, x2 - x1)}
                height={146}
                className="ch-band"
              />
            );
          })}

        {[0, 0.5, 1].map((f) => (
          <g key={f}>
            <line
              x1="62"
              x2="738"
              y1={y(ceiling * f)}
              y2={y(ceiling * f)}
              className={f === 0 ? "ci-grid-base" : "ci-grid"}
            />
            <text x="54" y={y(ceiling * f) + 4} textAnchor="end">
              {f === 0 ? "0" : fmtTok(Math.round(ceiling * f))}
            </text>
          </g>
        ))}

        <path className="ci-area" d={geom.area} style={{ fill: `url(#${gradId})` }} />
        {geom.cache && <path className="ci-cache" d={geom.cache} />}
        <path className="ci-total" d={geom.total} />

        {points.length >= 2 &&
          points.length <= 45 &&
          points.map((pt, i) => (
            <circle
              key={`pt-${i}`}
              className="ci-pt"
              cx={x(i)}
              cy={y(pt.total)}
              r="2.2"
              pointerEvents="none"
            />
          ))}

        {/* Version horizon markers */}
        {versionMarks.map((vm) => (
          <g key={vm.label}>
            <title>Context {vm.label}</title>
            <line
              x1={vm.lineX}
              x2={vm.lineX}
              y1="25"
              y2="176"
              className="ch-ver-line"
            />
            {vm.showPill && (
              <>
                <rect
                  x={vm.badgeX - vm.badgeW / 2}
                  y="6"
                  width={vm.badgeW}
                  height="15"
                  rx="3"
                  className="ch-ver-pill"
                />
                <text x={vm.badgeX} y="16.5" textAnchor="middle" className="hor-lbl">
                  {vm.label}
                </text>
              </>
            )}
          </g>
        ))}

        {/* Compaction cliffs + diamond markers */}
        {Array.from(markers, ([i, event]) => {
          const cx = x(i);
          const cy = y(points[i].total);
          const prevY = i > 0 ? y(points[i - 1].total) : cy;
          return (
            <g
              key={i}
              style={{ cursor: "pointer" }}
              onClick={(e) => {
                e.stopPropagation();
                inspect(event);
              }}
            >
              <title>
                {turnLabel(event.turn)} · {changeName(event)}
              </title>
              {i > 0 && <line x1={cx} x2={cx} y1={prevY} y2={cy} className="ch-cliff" />}
              <circle cx={cx} cy={cy} r="11" fill="transparent" />
              <rect
                x={cx - 4.5}
                y={cy - 4.5}
                width="9"
                height="9"
                rx="1"
                transform={`rotate(45 ${cx} ${cy})`}
                className="ci-mark"
              />
            </g>
          );
        })}

        {p && (
          <g pointerEvents="none">
            <line className="ci-cursor" x1={x(index)} x2={x(index)} y1="25" y2="176" />
            <circle className="ci-dot-halo" cx={x(index)} cy={y(p.total)} r="8.5" />
            <circle className="ci-dot" cx={x(index)} cy={y(p.total)} r="4.5" />
          </g>
        )}

        {points.length === 1 ? (
          <>
            <text x="62" y="197">Session start</text>
            <text x="400" y="197" textAnchor="middle" className="strong">
              {turnLabel(points[0].turn)} · {num(points[0].total)} tok
            </text>
            <text x="738" y="197" textAnchor="end">Latest</text>
          </>
        ) : (
          <>
            <text x="62" y="197">{turnLabel(firstTurn)}</text>
            {showMidLabel && (
              <text x={midX} y="197" textAnchor="middle">
                {turnLabel(midTurn)}
              </text>
            )}
            <text x="738" y="197" textAnchor="end">{endAxisLabel}</text>
          </>
        )}
      </svg>
    </div>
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
  const eventId = manual?.eventId;
  const selectedKey = manual?.pointKey;
  const [page, setPage] = useState(0);
  const events = report?.events ?? NO_EVENTS;
  const points = view?.series ?? [];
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
  const safeIdx = idx >= 0 ? idx : Math.max(0, points.length - 1);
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
  const pages = Math.max(1, Math.ceil(events.length / 8));
  const shownPage = Math.min(page, pages - 1);
  const list = events.slice(Math.max(0, events.length - (shownPage + 1) * 8), events.length - shownPage * 8).reverse();
  const turnChanges = events.filter((e) => e.turn === whichTurn);
  const previous = idx > 0 ? points[idx - 1] : null;
  const peakTok = points.reduce((m, p) => Math.max(m, p.total), 0);
  const ceiling = niceCeiling(peakTok);
  const windowMax = view?.latest?.max ?? null;

  const cmpIndices = useMemo(() => {
    const set = new Set<number>();
    for (const ev of events) {
      if (ev.kind === "decrease") continue;
      const pt = pointAtChange(points, ev);
      if (pt) {
        const pi = points.indexOf(pt);
        if (pi >= 0) set.add(pi);
      }
    }
    return set;
  }, [events, points]);

  return (
    <div className="ci-layout ci-grid-2">
      <div className="ci-stack">
        <section className="ci-sheet ci-card">
          <div className="ci-hd">
            <h2 className="ci-hd-title">Context history</h2>
            <div className="ci-legend tr-leg" aria-hidden="true">
              <span><i className="ch-leg-line" />In context</span>
              <span><i className="ch-leg-cache" />Cache read</span>
              {events.length > 0 && <span><i className="tr-pip" data-group="Context" />Compaction</span>}
            </div>
            <div className="ci-hd-right">
              <span className="code">
                {points.length} {points.length === 1 ? "measurement" : "measurements"}
                {peakTok > 0 ? ` · peak ${fmtTok(peakTok)}` : ""}
              </span>
            </div>
          </div>

          {points.length ? (
            <>
              <HistoryChart
                points={points}
                index={safeIdx}
                events={events}
                versions={view?.versions}
                choose={choose}
                inspect={chooseEvent}
              />
              <div className="ch-scrubber">
                <div className="ci-stepper" role="group" aria-label="Step measurement">
                  <button
                    type="button"
                    aria-label="Previous measurement"
                    disabled={safeIdx <= 0}
                    onClick={() => choose(safeIdx - 1)}
                  >
                    ‹
                  </button>
                  <span>
                    Pt {safeIdx + 1} / {points.length} · {point ? (point.turn === 0 ? "Start" : `Turn ${point.turn}`) : "—"}
                  </span>
                  <button
                    type="button"
                    aria-label="Next measurement"
                    disabled={safeIdx >= points.length - 1}
                    onClick={() => choose(safeIdx + 1)}
                  >
                    ›
                  </button>
                </div>

                <div className="ch-rail" aria-hidden="true">
                  {points.map((pt, i) => {
                    const hPct = Math.max(22, Math.round((pt.total / Math.max(1, ceiling)) * 100));
                    return (
                      <span
                        key={pointKey(pt)}
                        className={`ch-tick${cmpIndices.has(i) ? " is-cmp" : ""}${i === safeIdx ? " is-sel" : ""}`}
                        style={{ height: `${hPct}%` }}
                        onClick={() => choose(i)}
                        title={`${turnLabel(pt.turn)}: ${num(pt.total)} tokens`}
                      />
                    );
                  })}
                </div>

                <label className="ci-slider sr-only">
                  Measurement{" "}
                  <input
                    type="range"
                    min={0}
                    max={points.length - 1}
                    value={safeIdx}
                    onChange={(e) => choose(Number(e.target.value))}
                    aria-label="Selected context measurement"
                    aria-valuetext={
                      point ? `${turnLabel(point.turn)}, ${num(point.total)} tokens` : "Select a measurement"
                    }
                  />
                </label>

                {point && (
                  <button
                    type="button"
                    className={`ci-badge${!event ? " live" : ""}`}
                    onClick={() => choose(safeIdx)}
                    title="Inspect measurement snapshot"
                  >
                    {num(point.total)} tok
                  </button>
                )}
              </div>
            </>
          ) : (
            <p className="ci-empty ch-empty-row">{view ? "No context measurements recorded." : "Reading context measurements…"}</p>
          )}
        </section>

        <section className="ci-sheet ci-card">
          <div className="ci-hd">
            <h3 className="ci-hd-title">Context changes</h3>
            <div className="ci-hd-right">
              <span>{events.length ? `${events.length} recorded ${events.length === 1 ? "boundary" : "boundaries"}` : "0 boundaries"}</span>
            </div>
          </div>

          {error && (
            <p role="alert" className="ch-empty-row">
              Could not read context changes. {error}{" "}
              <button className="ci-action" onClick={retry}>
                Retry
              </button>
            </p>
          )}
          {!error && !report && <p role="status" className="ch-empty-row">Reading context changes…</p>}
          {report && !events.length && (
            <p className="ci-empty ch-empty-row">No compactions, targeted clearing, or context decreases in the available record.</p>
          )}
          {list.map((e) => (
            <button
              type="button"
              className="ch-row ci-change"
              key={e.id}
              aria-pressed={e.id === event?.id}
              onClick={() => chooseEvent(e)}
            >
              <b className="ch-turn">{turnLabel(e.turn)}</b>
              <span className="ch-kind">
                <i className="tr-pip" data-group="Context" aria-hidden="true" />
                <span>{changeName(e)}</span>
                {e.trigger && <span className="ci-badge ch-trig">{e.trigger}</span>}
              </span>
              <small className="ch-time">+{offset(e.t)}</small>
              <span className="ch-bridge-inline">
                {e.before == null ? "Unavailable" : num(e.before)} → {e.after == null ? "Unavailable" : num(e.after)}
              </span>
              <strong className="ch-delta">
                {e.before != null && e.after != null ? signed(e.after - e.before) : "Details"} ›
              </strong>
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
          {report?.incomplete && <p className="ci-sub ch-foot-note">Only part of the session record is available.</p>}
          {!!report?.omitted && (
            <p className="ci-sub ch-foot-note">{num(report.omitted)} earlier changes exceed the retained history.</p>
          )}
        </section>
      </div>

      <div className="ci-stack" aria-live="polite">
        {event ? (
          <ChangeDetail
            event={event}
            onSnapshot={point ? () => choose(safeIdx) : undefined}
            onTrajectory={whichTurn != null && whichTurn > 0 ? () => onTrajectory(whichTurn, event.id) : undefined}
          />
        ) : (
          <section className="ci-bezel ci-card" aria-label="Snapshot detail">
            <div className="ci-bezel-top">
              <span className="ci-bezel-tag ci-kicker">
                Snapshot detail{whichTurn != null && ` · ${turnLabel(whichTurn)}`}
              </span>
              {points.length > 0 && (
                <div className="ci-bezel-nav">
                  <span>{safeIdx + 1} / {points.length}</span>
                </div>
              )}
            </div>
            <div className="ci-bezel-body">
              {point ? (
                <>
                  <div className="ci-meter-wrap">
                    <div className="ci-sec-label">
                      <h3>In context</h3>
                      {point.call != null && point.call > 0 && <span className="code">API call {point.call}</span>}
                    </div>
                    <strong className="ci-hero-num ci-number">{num(point.total)}</strong>
                    {windowMax && windowMax > 0 ? (
                      <>
                        <div className="meter" aria-hidden="true">
                          {Array.from({ length: 10 }, (_, k) => (
                            <i key={k} className={(point.total / windowMax) * 10 > k ? "on" : undefined} />
                          ))}
                        </div>
                        <p className="ci-sub">
                          {((point.total / windowMax) * 100).toFixed(1)}% of {fmtTok(windowMax)} window · tokens
                        </p>
                      </>
                    ) : (
                      <p className="ci-sub">tokens{point.call != null && point.call > 0 && ` · API call ${point.call}`}</p>
                    )}
                  </div>
                  <dl className="ci-metrics cols-2 ci-stats">
                    <div className="ci-mcell accent">
                      <dt>Cache read</dt>
                      <dd>{point.cache_read == null ? "Not reported" : num(point.cache_read)}</dd>
                    </div>
                    <div className="ci-mcell">
                      <dt>Change since previous measurement</dt>
                      <dd>{previous ? signed(point.total - previous.total) : "Unavailable"}</dd>
                    </div>
                  </dl>
                </>
              ) : (
                <p className="ci-sub">No measurement for this turn.</p>
              )}
              {turnChanges.length > 0 && (
                <button className="ci-action" onClick={() => chooseEvent(turnChanges[turnChanges.length - 1])}>
                  Inspect {turnChanges.length > 1 ? "last change" : changeName(turnChanges[0]).toLowerCase()} in this turn
                  →
                </button>
              )}
            </div>
            {whichTurn != null && whichTurn > 0 && (
              <div className="ci-bezel-foot">
                <button type="button" className="ci-jump-link ci-action ci-jump" onClick={() => onTrajectory(whichTurn)}>
                  Open turn {whichTurn} in trajectory →
                </button>
                <span className="code ci-bezel-seq">pt #{safeIdx + 1}</span>
              </div>
            )}
          </section>
        )}
      </div>
    </div>
  );
}, historyPropsEqual);
