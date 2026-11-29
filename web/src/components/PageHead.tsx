import type { ReactNode } from "react";

export interface Stat { v: string; l: string; attn?: boolean; muted?: boolean }

/** The Muster Studio page header: eyebrow, title with the key word in the accent, and the stat block on the right.
 *  `lead` puts a custom block (the Money readout) before the title; `aside` replaces the stat block. */
export function PageHead({ label, title, accent, stats, lead, aside, under, className }: { label?: string; title: string; accent: string; stats?: Stat[]; lead?: ReactNode; aside?: ReactNode; under?: ReactNode; className?: string }) {
  return (
    <section className={`ph${className ? ` ${className}` : ""}`}>
      {lead}
      <div className="ph-title">
        {label && <div className="lbl ph-eyebrow">{label}</div>}
        <h1>{title} <em>{accent}</em></h1>
        {under}
      </div>
      {aside}
      {stats && stats.length > 0 && (
        <div className="ph-stats">
          {stats.map((s) => {
            const isMuted = s.muted ?? (!s.attn && s.v === "–");
            return (
              <div key={s.l} className={`ph-stat${s.attn ? " attn" : ""}`}>
                <b className={isMuted ? "muted" : undefined}>{s.v}</b>
                <span className="lbl">{s.l}</span>
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
}

/** `refreshing`: what is on screen is an earlier answer and a new one is on its way (aria-busy). */
export function Page({ children, refreshing }: { children: ReactNode; refreshing?: boolean }) {
  return <main className="page-main" aria-busy={refreshing || undefined}>{children}</main>;
}
