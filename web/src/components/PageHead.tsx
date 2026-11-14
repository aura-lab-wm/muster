import type { ReactNode } from "react";

export function PageHead({ label, title, accent, stats }: { label: string; title: string; accent: string; stats?: { v: string; l: string }[] }) {
  return (
    <section style={{ display: "flex", alignItems: "flex-end", gap: 22, padding: "16px 26px 14px", borderBottom: "1.5px solid var(--rule)", flex: "none" }}>
      <div style={{ flex: 1, minWidth: 0 }}>
        <div className="lb" style={{ color: "var(--live)", marginBottom: 6 }}>{label}</div>
        <h1 style={{ margin: 0, fontWeight: 800, fontSize: 30, letterSpacing: "-.03em", fontVariationSettings: '"wdth" 116' }}>{title} <span style={{ color: "var(--green)" }}>{accent}</span></h1>
      </div>
      <div style={{ display: "flex", gap: 26 }}>
        {stats?.map((s) => (
          <div key={s.l}><div style={{ fontWeight: 800, fontSize: 24, letterSpacing: "-.03em", fontVariationSettings: '"wdth" 112' }}>{s.v}</div><div className="lb" style={{ fontSize: 9 }}>{s.l}</div></div>
        ))}
      </div>
    </section>
  );
}

export function Page({ children }: { children: ReactNode }) {
  return <main style={{ display: "flex", flexDirection: "column", minHeight: 0, minWidth: 0, overflow: "hidden" }}>{children}</main>;
}
