import { memo, type ButtonHTMLAttributes, type ReactNode } from "react";
// The small marks below (Chip, Meter, dots, rings, Skeleton, AgentName) are memoised: they take plain values, so a list
// that renders again leaves them as they are.
import type { Billing, Health, SessionStatus } from "../api/types";
import { billingLabel } from "../format";

/** The chip class for each billing class (the six Console chip colours). */
export const CHIP_CLASS: Record<Billing, "plan" | "met" | "unp" | "free" | "gpu" | "mac"> = {
  plan: "plan", metered: "met", unpriced: "unp", free: "free", gpu: "gpu", local: "mac",
};

/** Billing chip: same words as before ("On your plan", "Metered", ...), the Console colour family. */
export const Chip = memo(function Chip({ billing, platform }: { billing: Billing; platform?: string }) {
  return <span className={`chip ${CHIP_CLASS[billing]}`}>{billingLabel(billing, platform)}</span>;
});

/** Section or field label (`.lbl`). */
export function Label({ children, className, style }: { children: ReactNode; className?: string; style?: React.CSSProperties }) {
  return <span className={`lbl${className ? ` ${className}` : ""}`} style={style}>{children}</span>;
}

/** What each of the 10 LED segments shows for a percentage: off, on, or partly filled (`part` = 0..100). */
export function meterSegments(pct: number): { state: "off" | "on" | "part"; part?: number }[] {
  const p = Math.max(0, Math.min(100, Number.isFinite(pct) ? pct : 0));
  return Array.from({ length: 10 }, (_, i) => {
    const lo = i * 10;
    if (p >= lo + 10) return { state: "on" as const };
    if (p > lo) return { state: "part" as const, part: Math.round(((p - lo) / 10) * 100) };
    return { state: "off" as const };
  });
}

/** LED meter: 10 segments, true partial fill, optional orange limit tick at 80% (the compaction limit). */
export const Meter = memo(function Meter({ pct, limit = false, label }: { pct: number; limit?: boolean; label?: string }) {
  const segs = meterSegments(pct);
  return (
    <span className="meter" role="img" aria-label={label ?? `${Math.round(pct)} percent`}>
      {segs.map((s, i) => (
        <i key={i} className={s.state === "on" ? "on" : s.state === "part" ? "part" : undefined} style={s.state === "part" ? ({ "--p": `${s.part}%` } as React.CSSProperties) : undefined} />
      ))}
      {limit && <span className="limit" />}
    </span>
  );
});

/** Button variants: plain (outlined), fill (accent), attn (needs you), quiet (hairline); sizes sm | lg. */
export function Button({ variant, size, on, className, ...rest }: { variant?: "fill" | "attn" | "quiet"; size?: "sm" | "lg"; on?: boolean } & ButtonHTMLAttributes<HTMLButtonElement>) {
  const cls = ["btn", variant, size, on ? "on" : null, className].filter(Boolean).join(" ");
  return <button type="button" {...rest} className={cls} />;
}

export const HealthDot = memo(function HealthDot({ health }: { health: Health }) {
  return <span className={`dot ${health}`} role="img" aria-label={health === "ok" ? "answering" : health === "cold" ? "cold" : "not answering"} />;
});

export const StatusGlyph = memo(function StatusGlyph({ status }: { status: SessionStatus }) {
  const cls = status === "streaming" || status === "starting" ? "stream" : status === "waiting" ? "wait" : status === "done" ? "done" : status === "error" ? "err" : status === "exited" ? "exit" : "idle";
  return <span className={`glyph ${cls}`} role="img" aria-label={status} />;
});

/** Mini dashed context ring (18px) used in the sessions rail. */
export const MiniRing = memo(function MiniRing({ pct, color }: { pct: number; color: string }) {
  return (
    <svg width="18" height="18" viewBox="0 0 20 20" aria-hidden="true">
      <circle cx="10" cy="10" r="7" fill="none" style={{ stroke: "var(--line-2)" }} strokeWidth="3" strokeDasharray="2.2 1.4" />
      <circle cx="10" cy="10" r="7" fill="none" style={{ stroke: color }} strokeWidth="3" pathLength="100" strokeDasharray={`${pct} ${100 - pct}`} transform="rotate(-90 10 10)" />
    </svg>
  );
});

/** Large dashed context ring with the compaction tick (Overview). */
export const ContextRing = memo(function ContextRing({ pct, label, compactAt = 80 }: { pct: number; label: string; compactAt?: number }) {
  return (
    <svg width="116" height="116" viewBox="0 0 120 120" role="img" aria-label={`Context ${Math.round(pct)} percent of ${label} used; compacts at ${compactAt} percent`}>
      <circle cx="60" cy="60" r="50" fill="none" style={{ stroke: "var(--line-2)" }} strokeWidth="10" strokeDasharray="5 3.2" />
      <circle cx="60" cy="60" r="50" fill="none" style={{ stroke: "var(--cache)" }} strokeWidth="10" pathLength="100" strokeDasharray={`${pct} ${100 - pct}`} transform="rotate(-90 60 60)" />
      <circle cx="60" cy="60" r="50" fill="none" style={{ stroke: "var(--attn)" }} strokeWidth="14" pathLength="100" strokeDasharray="0.8 99.2" strokeDashoffset={-(compactAt - 0.4)} transform="rotate(-90 60 60)" />
      <text x="60" y="59" textAnchor="middle" style={{ fontFamily: "var(--ui)", fontWeight: 700, fontSize: 26, fill: "var(--ink)" }}>{Math.round(pct)}%</text>
      <text x="60" y="77" textAnchor="middle" style={{ fontFamily: "var(--code)", fontSize: 9.5, letterSpacing: ".02em", fill: "var(--ink-3)" }}>of {label}</text>
    </svg>
  );
});

/** A placeholder block with the size of what it stands for (`w` and `h` in px or any CSS length), so nothing moves when the data lands. */
export const Skeleton = memo(function Skeleton({ w, h = 12, round, className, style }: { w?: number | string; h?: number | string; round?: boolean; className?: string; style?: React.CSSProperties }) {
  return <span className={`skel${round ? " round" : ""}${className ? ` ${className}` : ""}`} style={{ width: w ?? "100%", height: h, ...style }} aria-hidden="true" />;
});

/** The wrapper of a loading layout: announces `label` to a screen reader once and hides the blocks from it. */
export function SkeletonGroup({ label, className, style, children }: { label: string; className?: string; style?: React.CSSProperties; children: ReactNode }) {
  return (
    <div className={`skel-grp${className ? ` ${className}` : ""}`} style={style} role="status" aria-busy="true">
      <span className="sr-only">{label}</span>
      {children}
    </div>
  );
}

export function Empty({ children }: { children: ReactNode }) {
  return <div className="ui-empty">{children}</div>;
}

export function ErrorLine({ error }: { error: string }) {
  return <div role="alert" className="ui-err">{error}</div>;
}

/** Inline text with `code` spans and ``` fenced blocks (a block-level span, so it nests inside a paragraph). */
export function Rich({ text }: { text: string }) {
  const parts = text.split(/(```[\s\S]*?```|`[^`\n]+`)/g);
  return (
    <>
      {parts.map((p, i) => {
        if (p.length > 6 && p.startsWith("```") && p.endsWith("```")) {
          const body = p.slice(3, -3).replace(/^[A-Za-z0-9_+-]*\n/, "").replace(/\n$/, "");
          return <span key={i} className="cb">{body}</span>;
        }
        return p.startsWith("`") && p.endsWith("`") && p.length > 2 ? <code key={i} className="c">{p.slice(1, -1)}</code> : <span key={i}>{p}</span>;
      })}
    </>
  );
}

/** One agent vocabulary: the display name, then the short id in mono when it adds something ("Antigravity" `agy`). */
export const AgentName = memo(function AgentName({ name, display, size }: { name: string; display?: string | null; size?: number }) {
  const d = display && display.length ? display : name;
  const showId = d.toLowerCase() !== name.toLowerCase();
  return (
    <span style={{ whiteSpace: "nowrap" }}>
      <b style={{ fontSize: size }}>{d}</b>
      {showId && <span className="code" style={{ fontSize: 10.5, fontWeight: 400, color: "var(--ink-3)", marginLeft: 8 }}>{name}</span>}
    </span>
  );
});
