import type { ReactNode } from "react";
import type { Billing, Health, SessionStatus } from "../api/types";
import { billingLabel } from "../format";

export function Chip({ billing, platform }: { billing: Billing; platform?: string }) {
  return <span className={`chip ${billing}`}>{billingLabel(billing, platform)}</span>;
}

export function HealthDot({ health }: { health: Health }) {
  return <span className={`dot ${health}`} role="img" aria-label={health === "ok" ? "answering" : health === "cold" ? "cold" : "not answering"} />;
}

export function StatusGlyph({ status }: { status: SessionStatus }) {
  const cls = status === "streaming" || status === "starting" ? "stream" : status === "waiting" ? "wait" : status === "done" ? "done" : status === "error" ? "err" : status === "exited" ? "exit" : "idle";
  return <span className={`glyph ${cls}`} role="img" aria-label={status} />;
}

/** Mini dashed context ring (18px) used in the sessions rail. */
export function MiniRing({ pct, color }: { pct: number; color: string }) {
  return (
    <svg width="18" height="18" viewBox="0 0 20 20" aria-hidden="true">
      <circle cx="10" cy="10" r="7" fill="none" style={{ stroke: "var(--line2)" }} strokeWidth="3" strokeDasharray="2.2 1.4" />
      <circle cx="10" cy="10" r="7" fill="none" style={{ stroke: color }} strokeWidth="3" pathLength="100" strokeDasharray={`${pct} ${100 - pct}`} transform="rotate(-90 10 10)" />
    </svg>
  );
}

/** Large dashed context ring with the compaction tick (Overview). */
export function ContextRing({ pct, label, compactAt = 80 }: { pct: number; label: string; compactAt?: number }) {
  return (
    <svg width="116" height="116" viewBox="0 0 120 120" role="img" aria-label={`Context ${Math.round(pct)} percent of ${label} used; compacts at ${compactAt} percent`}>
      <circle cx="60" cy="60" r="50" fill="none" style={{ stroke: "var(--line2)" }} strokeWidth="10" strokeDasharray="5 3.2" />
      <circle cx="60" cy="60" r="50" fill="none" style={{ stroke: "var(--mint)" }} strokeWidth="10" pathLength="100" strokeDasharray={`${pct} ${100 - pct}`} transform="rotate(-90 60 60)" />
      <circle cx="60" cy="60" r="50" fill="none" style={{ stroke: "var(--ink)" }} strokeWidth="14" pathLength="100" strokeDasharray="0.7 99.3" strokeDashoffset={-(compactAt - 0.4)} transform="rotate(-90 60 60)" />
      <text x="60" y="60" textAnchor="middle" style={{ fontFamily: "var(--sans)", fontWeight: 800, fontSize: 26, fill: "var(--ink)" }}>{Math.round(pct)}%</text>
      <text x="60" y="78" textAnchor="middle" style={{ fontFamily: "var(--mono)", fontSize: 8.5, letterSpacing: ".08em", fill: "var(--ink3)" }}>OF {label}</text>
    </svg>
  );
}

export function Empty({ children }: { children: ReactNode }) {
  return <div style={{ padding: "28px 24px", color: "var(--ink3)", fontSize: 14, lineHeight: 1.5 }}>{children}</div>;
}

export function ErrorLine({ error }: { error: string }) {
  return <div role="alert" style={{ padding: "14px 24px", color: "var(--red)", background: "var(--red-bg)", fontSize: 13.5 }}>{error}</div>;
}

/** Inline text with `code` spans. */
export function Rich({ text }: { text: string }) {
  const parts = text.split(/(`[^`]+`)/g);
  return (
    <>
      {parts.map((p, i) => (p.startsWith("`") && p.endsWith("`") && p.length > 2 ? <code key={i} className="c">{p.slice(1, -1)}</code> : <span key={i}>{p}</span>))}
    </>
  );
}

/** One agent vocabulary: the display name, then the short id in mono when it adds something ("Antigravity" `agy`). */
export function AgentName({ name, display, size }: { name: string; display?: string | null; size?: number }) {
  const d = display && display.length ? display : name;
  const showId = d.toLowerCase() !== name.toLowerCase();
  return (
    <span style={{ whiteSpace: "nowrap" }}>
      <b style={{ fontVariationSettings: '"wdth" 106', fontSize: size }}>{d}</b>
      {showId && <span className="mo" style={{ fontSize: 10.5, fontWeight: 400, color: "var(--ink3)", marginLeft: 8 }}>{name}</span>}
    </span>
  );
}
