import type { ReactNode } from "react";
import type { Billing } from "../api/types";
import { Chip } from "./ui";

export interface CNode {
  id: string;
  col: number;
  title: string;
  sub?: string;
  state?: "live" | "wait" | "dim" | "";
  chip?: Billing;
  marker?: ReactNode;
  /** Brand icon shown before the title. */
  icon?: ReactNode;
  sel?: boolean;
  /** Pixel top; defaults to the node's order within its column. */
  y?: number;
  label?: string;
}
export interface CEdge {
  from: string;
  to: string;
  kind: "live" | "wait" | "use" | "avail" | "dotted" | "sel";
  label?: string;
}
export interface CCol { title: string; x: number; w: number; ports: "r" | "l" | "both" | "none" }

/** The patch bay: AGENT -> MODEL -> WHERE IT RUNS nodes joined by cables.
 *  Live cables are --accent, a session waiting on you is dashed --attn, available options are --line-2.
 *  Positions are percentages across, pixels down. */
export function Circuit(p: {
  cols: CCol[];
  nodes: CNode[];
  edges: CEdge[];
  rowH: number;
  /** Node height in px. */
  nodeH?: number;
  top?: number;
  minHeight?: number;
  onSelect?: (id: string) => void;
  footer?: ReactNode;
  platform?: string;
}) {
  const nodeH = p.nodeH ?? 64;
  const top = p.top ?? 48;
  const counters = new Map<number, number>();
  const pos = new Map<string, { x: number; w: number; y: number; col: number }>();
  for (const n of p.nodes) {
    const i = counters.get(n.col) ?? 0;
    counters.set(n.col, i + 1);
    const c = p.cols[n.col];
    pos.set(n.id, { x: c.x, w: c.w, y: n.y ?? top + i * p.rowH, col: n.col });
  }
  const height = Math.max(p.minHeight ?? 0, ...[...pos.values()].map((v) => v.y + nodeH + 28));
  const wires = p.edges.flatMap((e) => {
    const a = pos.get(e.from);
    const b = pos.get(e.to);
    if (!a || !b) return [];
    const x1 = (a.x + a.w) * 10;
    const x2 = b.x * 10;
    const y1 = a.y + nodeH / 2;
    const y2 = b.y + nodeH / 2;
    const span = x2 - x1;
    const cx1 = x1 + span * 0.52;
    const cx2 = x2 - span * 0.52;
    return [{ e, d: `M${x1} ${y1} C ${cx1} ${y1}, ${cx2} ${y2}, ${x2} ${y2}`, lx: (x1 + x2) / 20, ly: (y1 + y2) / 2 }];
  });
  const order = { avail: 0, dotted: 1, use: 2, wait: 3, sel: 4, live: 5 } as const;
  wires.sort((u, v) => order[u.e.kind] - order[v.e.kind]);

  return (
    <div className="bay">
      <div className="bay-in" style={{ minHeight: height }}>
        {p.cols.map((c, i) => (
          <div key={i} className="bay-lane" aria-hidden="true" style={{ left: `${c.x}%`, width: `${c.w}%`, top: 38, height: Math.max(0, height - 48) }} />
        ))}
        {p.cols.map((c, i) => (
          <span key={i} className="lbl bay-col" style={{ left: `${c.x}%`, width: `${c.w}%` }}>
            <span className="bay-step" aria-hidden="true">{String(i + 1).padStart(2, "0")}</span>
            <span>{c.title}</span>
          </span>
        ))}
        <svg viewBox={`0 0 1000 ${height}`} preserveAspectRatio="none" width="100%" height={height} aria-hidden="true" className="bay-wires">
          {wires.map(({ e, d }, i) => {
            const isLive = e.kind === "live" || e.kind === "sel";
            const cls = isLive ? "w-live" : e.kind === "wait" ? "w-wait" : e.kind === "use" || e.kind === "dotted" ? "w-use" : "w-alt";
            return (
              <g key={i}>
                {isLive && <path d={d} className="w-glow" />}
                <path d={d} className={cls} />
                {isLive && <path d={d} className="w-live-flow" />}
              </g>
            );
          })}
        </svg>
        {p.nodes.map((n) => {
          const v = pos.get(n.id)!;
          const c = p.cols[n.col];
          return (
            <button
              key={n.id}
              type="button"
              data-node={n.id}
              data-col={n.col}
              className={`nd ${n.state ?? ""}${n.sel ? " sel" : ""}`}
              aria-pressed={n.sel}
              aria-label={n.label ?? `${n.title}${n.sub ? `, ${n.sub}` : ""}`}
              onClick={() => p.onSelect?.(n.id)}
              style={{ left: `${v.x}%`, top: v.y, width: `${v.w}%`, height: nodeH }}
            >
              {(c.ports === "l" || c.ports === "both") && <span className="pl" aria-hidden="true" />}
              {(c.ports === "r" || c.ports === "both") && <span className="pr" aria-hidden="true" />}
              <span className="nd-t">{n.marker}{n.icon}<span className="nd-tt">{n.title}</span></span>
              {(n.sub || n.chip) && <span className="nd-s">{n.sub && <span className="nd-st">{n.sub}</span>}{n.chip && <Chip billing={n.chip} platform={p.platform} />}</span>}
            </button>
          );
        })}
        {wires.filter((w) => w.e.label).map(({ e, lx, ly }, i) => (
          <span key={i} className={`bay-el${e.kind === "wait" ? " wait" : e.kind === "live" || e.kind === "sel" ? " live" : ""}`} style={{ left: `${lx}%`, top: ly }}>{e.label}</span>
        ))}
        {p.footer}
      </div>
    </div>
  );
}
