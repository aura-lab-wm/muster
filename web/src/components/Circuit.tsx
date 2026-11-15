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

const NODE_H = 46;

/** The route circuit: ringed nodes joined by wires. Positions are percentages across, pixels down. */
export function Circuit(p: {
  cols: CCol[];
  nodes: CNode[];
  edges: CEdge[];
  rowH: number;
  top?: number;
  minHeight?: number;
  onSelect?: (id: string) => void;
  footer?: ReactNode;
  platform?: string;
}) {
  const top = p.top ?? 56;
  const counters = new Map<number, number>();
  const pos = new Map<string, { x: number; w: number; y: number; col: number }>();
  for (const n of p.nodes) {
    const i = counters.get(n.col) ?? 0;
    counters.set(n.col, i + 1);
    const c = p.cols[n.col];
    pos.set(n.id, { x: c.x, w: c.w, y: n.y ?? top + i * p.rowH, col: n.col });
  }
  const height = Math.max(p.minHeight ?? 0, ...[...pos.values()].map((v) => v.y + NODE_H + 60));
  const wires = p.edges.flatMap((e) => {
    const a = pos.get(e.from);
    const b = pos.get(e.to);
    if (!a || !b) return [];
    const x1 = (a.x + a.w) * 10;
    const x2 = b.x * 10;
    const y1 = a.y + NODE_H / 2;
    const y2 = b.y + NODE_H / 2;
    const mx = (x2 - x1) / 2;
    return [{ e, d: `M${x1} ${y1} C ${x1 + mx} ${y1}, ${x2 - mx} ${y2}, ${x2} ${y2}`, lx: (x1 + x2) / 20, ly: (y1 + y2) / 2 }];
  });
  const order = { avail: 0, dotted: 1, use: 2, wait: 3, sel: 4, live: 5 } as const;
  wires.sort((u, v) => order[u.e.kind] - order[v.e.kind]);

  return (
    <div style={{ position: "relative", minHeight: height, backgroundColor: "var(--bg)", backgroundImage: "radial-gradient(var(--line) 1px, transparent 1px)", backgroundSize: "26px 26px" }}>
      {p.cols.map((c, i) => (
        <span key={i} className="lbl" style={{ position: "absolute", left: `${c.x}%`, top: 16, color: "var(--ink)" }}>{c.title}</span>
      ))}
      <svg viewBox={`0 0 1000 ${height}`} preserveAspectRatio="none" width="100%" height={height} aria-hidden="true" style={{ position: "absolute", left: 0, top: 0 }}>
        {wires.map(({ e, d }, i) => {
          const common = { d, fill: "none", vectorEffect: "non-scaling-stroke" as const };
          switch (e.kind) {
            case "live":
              return <g key={i}><path {...common} style={{ stroke: "var(--accent)" }} strokeWidth="3" /><path {...common} style={{ stroke: "var(--bg)", animation: "flow 1s linear infinite" }} strokeWidth="3" strokeDasharray="3 17" /></g>;
            case "sel": return <path key={i} {...common} style={{ stroke: "var(--accent)" }} strokeWidth="3" />;
            case "wait": return <path key={i} {...common} style={{ stroke: "var(--attn)" }} strokeWidth="2.4" strokeDasharray="7 5" />;
            case "use": return <path key={i} {...common} style={{ stroke: "var(--bar)" }} strokeWidth="2" />;
            case "dotted": return <path key={i} {...common} style={{ stroke: "var(--bar)" }} strokeWidth="2" strokeDasharray="2 4" />;
            default: return <path key={i} {...common} style={{ stroke: "var(--line-2)" }} strokeWidth="1.5" />;
          }
        })}
      </svg>
      {p.nodes.map((n) => {
        const v = pos.get(n.id)!;
        const c = p.cols[n.col];
        return (
          <button key={n.id} type="button" className={`nd ${n.state ?? ""}${n.sel ? " sel" : ""}`} aria-pressed={n.sel} aria-label={n.label ?? `${n.title}${n.sub ? `, ${n.sub}` : ""}`}
            onClick={() => p.onSelect?.(n.id)} style={{ left: `${v.x}%`, top: v.y, width: `${v.w}%` }}>
            {(c.ports === "l" || c.ports === "both") && <span className="pl" />}
            {(c.ports === "r" || c.ports === "both") && <span className="pr" />}
            {n.marker}
            <span style={{ minWidth: 0, flex: 1 }}><b>{n.title}</b>{n.sub && <small>{n.sub}</small>}</span>
            {n.chip && <Chip billing={n.chip} platform={p.platform} />}
          </button>
        );
      })}
      {wires.filter((w) => w.e.label).map(({ e, lx, ly }, i) => (
        <span key={i} className="el" style={{ left: `${lx}%`, top: ly - 8, color: e.kind === "wait" ? "var(--attn)" : e.kind === "live" || e.kind === "sel" ? "var(--accent)" : undefined, borderColor: e.kind === "wait" ? "var(--attn)" : e.kind === "live" || e.kind === "sel" ? "var(--accent)" : undefined }}>{e.label}</span>
      ))}
      {p.footer}
    </div>
  );
}
