import type { ReactNode } from "react";

export function PageHead({ label, title, accent, stats }: { label: string; title: string; accent: string; stats?: { v: string; l: string }[] }) {
  return (
    <section style={{ display: "flex", alignItems: "flex-end", gap: 22, padding: "16px 26px 14px", borderBottom: "1.5px solid var(--rule)", flex: "none" }}>
      <div style={{ flex: 1, minWidth: 0 }}>
        <div className="lbl" style={{ color: "var(--accent)", marginBottom: 6 }}>{label}</div>
        <h1 style={{ margin: 0, fontWeight: 700, fontSize: 30, letterSpacing: "-.03em" }}>{title} <span style={{ color: "var(--accent)" }}>{accent}</span></h1>
      </div>
      <div style={{ display: "flex", gap: 26 }}>
        {stats?.map((s) => (
          <div key={s.l}><div style={{ fontWeight: 700, fontSize: 24, letterSpacing: "-.03em" }}>{s.v}</div><div className="lbl" style={{ fontSize: 9 }}>{s.l}</div></div>
        ))}
      </div>
    </section>
  );
}

export function Page({ children }: { children: ReactNode }) {
  return <main style={{ display: "flex", flexDirection: "column", minHeight: 0, minWidth: 0, overflow: "hidden" }}>{children}</main>;
}
