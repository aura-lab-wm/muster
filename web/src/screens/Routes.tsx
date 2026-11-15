import { useEffect, useMemo, useState } from "react";
import { api } from "../api/client";
import type { Billing, Health, Route, RoutesDoc, SessionSummary } from "../api/types";
import { Circuit, type CEdge, type CNode } from "../components/Circuit";
import { Chip, StatusGlyph } from "../components/ui";
import { BILLING_LABEL, HEALTH_LABEL, billingLabel, pct, price, routeNote, tokens, usd, whereName } from "../format";
import { loadRoutes } from "../state/routes";
import { turnTokensPerSec } from "../state/events";
import { useStore } from "../state/store";
import { RouteMap, groupKey, groupRoutes } from "./Start";

const BILLINGS: Billing[] = ["plan", "metered", "gpu", "free", "local", "unpriced"];
const PROVIDER: Record<string, string> = { claude: "Anthropic", codex: "OpenAI", grok: "xAI" };

function Dot({ health }: { health: Health }) {
  return <span className={`dot ${health}`} style={{ width: 8, height: 8 }} aria-hidden="true" />;
}

export function RoutesScreen() {
  const { sessions, logs, agents, money, boot, say } = useStore();
  const [docs, setDocs] = useState<Record<string, RoutesDoc>>({});
  const [modeChoice, setMode] = useState<"live" | "every">("live");
  const [on, setOn] = useState<Record<Billing, boolean>>({ plan: true, metered: true, gpu: true, free: true, local: false, unpriced: true });
  const [selId, setSelId] = useState<string | null>(null);
  const [alt, setAlt] = useState<string | null>(null);
  const [compare, setCompare] = useState(false);

  useEffect(() => {
    let live = true;
    for (const a of agents) loadRoutes(a.name).then((d) => live && setDocs((x) => ({ ...x, [a.name]: d }))).catch(() => undefined);
    return () => { live = false; };
  }, [agents]);

  const liveSessions = sessions.filter((s) => s.status !== "done" && s.status !== "exited");
  // With nothing live the map would be an empty canvas: show every route and say why.
  const mode: "live" | "every" = modeChoice === "every" || liveSessions.length === 0 ? "every" : "live";
  const noneLive = liveSessions.length === 0;
  const sel = liveSessions.find((s) => s.id === selId) ?? liveSessions.find((s) => s.needs_you) ?? liveSessions[0] ?? null;
  const dn = (name: string) => agents.find((a) => a.name === name)?.display ?? name;

  // Counts across the unique routes of every agent's catalogue.
  const unique = useMemo(() => {
    const m = new Map<string, Route>();
    for (const d of Object.values(docs)) for (const r of d.routes) if (!m.has(r.id)) m.set(r.id, r);
    return [...m.values()];
  }, [docs]);
  const bcount = (b: Billing) => unique.filter((r) => r.billing === b).length;
  const hcount = (h: Health) => unique.filter((r) => r.health === h).length;

  const routeOf = (s: SessionSummary): Route | undefined => docs[s.agent]?.routes.find((r) => r.id === s.route);
  const selRoute = sel ? routeOf(sel) : undefined;
  const selDoc = sel ? docs[sel.agent] : undefined;

  const alternatives = useMemo(() => {
    if (!sel || !selDoc) return [] as Route[];
    return selDoc.routes
      .filter((r) => r.id !== sel.route && on[r.billing])
      .sort((a, b) => Number(a.health === "down") - Number(b.health === "down") || (a.billing === selRoute?.billing ? -1 : 0) - (b.billing === selRoute?.billing ? -1 : 0))
      .slice(0, 6);
  }, [sel, selDoc, on, selRoute]);

  const circuit = useMemo(() => {
    const nodes: CNode[] = [];
    const edges: CEdge[] = [];
    const whereKey = groupKey;
    const modelY: number[] = [];
    const whereAt = new Map<string, { title: string; billing: Billing; ys: number[]; state: CNode["state"]; sub: string; health: Health[] }>();
    let mi = 0;
    liveSessions.forEach((s, si) => {
      const r = routeOf(s);
      const kind: CEdge["kind"] = s.status === "streaming" ? "live" : s.status === "waiting" ? "wait" : "use";
      const st: CNode["state"] = s.status === "streaming" ? "live" : s.status === "waiting" ? "wait" : "";
      const log = logs[s.id];
      const turn = log?.turns[log.turns.length - 1];
      const rate = turn && s.status === "streaming" ? turnTokensPerSec(turn, log.lastT) : null;
      nodes.push({
        id: `a:${s.id}`, col: 0, y: 60 + si * 100, title: dn(s.agent), sub: `${s.status === "streaming" ? "streaming" : s.status === "waiting" ? "needs you" : s.status} · ${s.id}`, state: st, sel: sel?.id === s.id,
        marker: <StatusGlyph status={s.status} />,
      });
      const y = 60 + mi * 80;
      modelY.push(y);
      const model = r?.model ?? s.label.split("·")[1]?.trim() ?? s.route;
      const ctxPct = s.context ? Math.round(pct(s.context.used, s.context.size)) : null;
      nodes.push({ id: `m:${s.id}`, col: 1, y, title: model, sub: `${ctxPct != null ? `${ctxPct}% used` : "idle"}${log?.cacheRead ? " · hot" : ""}`, state: st, sel: sel?.id === s.id });
      edges.push({ from: `a:${s.id}`, to: `m:${s.id}`, kind, label: undefined });
      const where = r ? whereKey(r) : `${s.label.split("·")[2]?.trim() ?? s.agent}|${s.billing}`;
      const w = whereAt.get(where) ?? { title: r ? whereName(r) : s.label.split("·")[2]?.trim() ?? "Provider", billing: s.billing, ys: [], state: "" as CNode["state"], sub: r?.note ?? "", health: [] };
      w.ys.push(y);
      if (st === "live" || (st === "wait" && w.state !== "live")) w.state = st;
      w.health.push(r?.health ?? "ok");
      whereAt.set(where, w);
      edges.push({ from: `m:${s.id}`, to: `w:${where}`, kind, label: kind === "live" && rate ? `${Math.round(rate)} tok/s` : kind === "wait" ? "waiting" : r?.price ? price(r).replace(" per 1M", "") : undefined });
      mi++;
      // dim alternatives for this agent
      const d = docs[s.agent];
      const alts = (d?.routes ?? []).filter((x) => x.id !== s.route && on[x.billing] && x.health !== "down" && x.model !== model).slice(0, 2);
      for (const a of alts) {
        const ay = 60 + mi * 80;
        const id = `x:${s.id}:${a.id}`;
        nodes.push({ id, col: 1, y: ay, title: a.model, sub: a.context ? tokens(a.context) : a.billing, state: "dim" });
        edges.push({ from: `a:${s.id}`, to: id, kind: "avail" });
        const k = whereKey(a);
        const ww = whereAt.get(k) ?? { title: whereName(a), billing: a.billing, ys: [], state: "" as CNode["state"], sub: a.note, health: [] };
        ww.ys.push(ay);
        ww.health.push(a.health);
        whereAt.set(k, ww);
        edges.push({ from: id, to: `w:${k}`, kind: "avail" });
        mi++;
      }
    });
    let lastY = -999;
    for (const [k, w] of whereAt) {
      let y = Math.min(...w.ys);
      if (y < lastY + 66) y = lastY + 66;
      lastY = y;
      const allDown = w.health.every((h) => h === "down");
      nodes.push({ id: `w:${k}`, col: 2, y, title: w.title, sub: allDown ? "not answering" : w.sub, chip: w.billing, state: allDown && w.state === "" ? "dim" : w.state });
    }
    return { nodes, edges };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [liveSessions.map((s) => s.id + s.status + s.route).join(","), docs, on, logs, sel?.id]);

  const providers = new Set(liveSessions.map((s) => { const r = routeOf(s); return r ? whereName(r) : s.label.split("·")[2]?.trim() ?? s.agent; })).size;
  const waiting = sessions.filter((s) => s.needs_you).length;
  const wins = sel ? money?.plan_windows.filter((w) => w.provider === PROVIDER[sel.agent]) ?? [] : [];
  const sameRoute = sel ? liveSessions.filter((s) => s.route === sel.route) : [];
  const log = sel ? logs[sel.id] : undefined;
  const chosen = alternatives.find((a) => a.id === alt) ?? null;

  const doSwitch = async () => {
    if (!sel || !chosen) return;
    try { await api.setModel(sel.id, chosen.id); say(`Switched ${dn(sel.agent)} to ${chosen.model}`); } catch (e) { say((e as Error).message); }
  };
  useEffect(() => {
    const k = (e: KeyboardEvent) => { if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "r" && chosen) { e.preventDefault(); void doSwitch(); } };
    window.addEventListener("keydown", k);
    return () => window.removeEventListener("keydown", k);
  });

  return (
    <div className="cols" style={{ display: "grid", gridTemplateColumns: "248px minmax(0, 1fr) 340px", minHeight: 0 }}>
      <aside className="side" aria-label="Filters" style={{ background: "var(--rail)", borderRight: "1px solid var(--line)", overflow: "auto", padding: "16px 18px" }}>
        <div className="lb" style={{ color: "var(--ink)", paddingBottom: 8, borderBottom: "1.5px solid var(--rule)", marginBottom: 8 }}>Show</div>
        <label className="flt"><input type="radio" name="show" checked={mode === "live"} disabled={noneLive} onChange={() => setMode("live")} /><span>Live sessions and their options</span><span /></label>
        <label className="flt"><input type="radio" name="show" checked={mode === "every"} onChange={() => setMode("every")} /><span>Every route</span><span>{unique.length}</span></label>
        <div className="lb" style={{ color: "var(--ink)", padding: "16px 0 8px", borderBottom: "1.5px solid var(--rule)", marginBottom: 8 }}>Billing</div>
        {BILLINGS.filter((b) => bcount(b) > 0 || b === "plan").map((b) => (
          <label key={b} className="flt"><input type="checkbox" checked={on[b]} onChange={() => setOn((x) => ({ ...x, [b]: !x[b] }))} /><span className={`chip ${b}`}>{billingLabel(b, boot?.platform)}</span><span>{bcount(b)}</span></label>
        ))}
        <div className="lb" style={{ color: "var(--ink)", padding: "16px 0 8px", borderBottom: "1.5px solid var(--rule)", marginBottom: 8 }}>Health</div>
        {(["ok", "cold", "down"] as Health[]).map((h) => (
          <div key={h} className="flt" style={{ cursor: "default" }}><Dot health={h} /><span>{HEALTH_LABEL[h]}</span><span>{hcount(h)}</span></div>
        ))}
        {hcount("down") > 0 && <div style={{ marginTop: 16, fontSize: 12, lineHeight: 1.5, color: "var(--ink3)" }}>{hcount("down")} routes are not answering and show dimmed.</div>}
      </aside>

      <main style={{ display: "grid", gridTemplateColumns: "minmax(0, 1fr)", gridTemplateRows: "auto minmax(0, 1fr)", minWidth: 0, minHeight: 0, overflow: "hidden" }}>
        <section style={{ display: "flex", alignItems: "flex-end", gap: 22, padding: "16px 26px 14px", borderBottom: "1.5px solid var(--rule)" }}>
          <div style={{ flex: 1, minWidth: 0 }}>
            <div className="lb" style={{ color: "var(--live)", marginBottom: 6 }}>● Live · {liveSessions.length} sessions</div>
            <h1 style={{ margin: 0, fontWeight: 800, fontSize: 30, letterSpacing: "-.03em", fontVariationSettings: '"wdth" 116', whiteSpace: "nowrap" }}>Every agent, every <span style={{ color: "var(--green)" }}>route</span></h1>
          </div>
          <div style={{ display: "flex", gap: 26 }}>
            <Big v={String(providers)} l="Providers in use" />
            <Big v={money ? usd(money.charged.total_usd) : "–"} l="Charged today" />
            <Big v={String(waiting)} l="Waiting on you" />
          </div>
        </section>
        <section aria-label="Route map" style={{ overflow: "auto", position: "relative" }}>
          {mode === "live" ? (
            <Circuit
              cols={[{ title: "Agent", x: 4, w: 22, ports: "r" }, { title: "Model", x: 36, w: 25, ports: "both" }, { title: "Where it runs", x: 67, w: 30, ports: "l" }]}
              nodes={circuit.nodes} edges={circuit.edges} rowH={80} platform={boot?.platform} minHeight={420}
              onSelect={(id) => { const m = /^[am]:(.+)$/.exec(id); if (m) { setSelId(m[1]); setAlt(null); } }}
              footer={
                <div style={{ position: "absolute", left: "4%", bottom: 14, display: "flex", gap: 20, fontSize: 12, color: "var(--ink3)", flexWrap: "wrap" }}>
                  <Key c="var(--green)" h={3} t="live, tokens flowing" /><Key c="var(--amber)" h={2.4} dash t="waiting on you" /><Key c="var(--teal)" h={2} t="in use" /><Key c="var(--dim)" h={2} t="available" />
                </div>
              }
            />
          ) : (
            <>
              <div style={{ padding: "12px 26px 0", fontSize: 13, color: "var(--ink3)", position: "relative", zIndex: 2 }}>
                {noneLive ? "No live sessions, so every route of every agent is shown. Start a session to see its own wires." : `${unique.filter((r) => on[r.billing]).length} routes across ${agents.length} agents, grouped by where they run.`}
              </div>
              <RouteMap display="Every agent" groups={groupRoutes(unique.filter((r) => on[r.billing]))} selectedId={sel?.route ?? null} onPick={(id) => setAlt(id)} platform={boot?.platform} />
            </>
          )}
        </section>
      </main>

      <aside className="side" aria-label="Selected route" style={{ background: "var(--bg)", borderLeft: "1px solid var(--line)", overflow: "auto" }}>
        {!sel ? <div style={{ padding: 20, color: "var(--ink3)" }}>No live session. Start one to see its route.</div> : (
          <>
            <div style={{ padding: "16px 20px", borderBottom: "1.5px solid var(--rule)" }}>
              <div className="lb" style={{ color: "var(--green)", marginBottom: 8 }}>Selected route</div>
              <div style={{ fontWeight: 700, fontSize: 16, lineHeight: 1.35, fontVariationSettings: '"wdth" 106' }}>
                {dn(sel.agent)} <span style={{ color: "var(--teal)" }}>→</span> {selRoute?.model ?? sel.route} <span style={{ color: "var(--teal)" }}>→</span> {selRoute ? whereName(selRoute) : ""}
              </div>
              <div style={{ display: "flex", alignItems: "center", gap: 10, marginTop: 8 }}>
                <Chip billing={sel.billing} platform={boot?.platform} />
                <span style={{ fontSize: 12.5, color: "var(--ink3)" }}>{sel.billing === "plan" ? "$0 per call · uses plan windows" : selRoute ? price(selRoute) : ""}</span>
              </div>
            </div>
            <div style={{ padding: "14px 20px", borderBottom: "1px solid var(--line)" }}>
              <div className="kv"><span>Sessions on it</span><b>{sameRoute.length} · {sameRoute.map((s) => dn(s.agent)).join(", ")}</b></div>
              <div className="kv"><span>Context</span><b>{sel.context ? `${tokens(sel.context.used)} / ${tokens(sel.context.size)}` : "–"}</b></div>
              <div className="kv"><span>Cache</span><b style={{ color: "var(--mint)" }}>{log?.cacheRead ? "HOT" : "–"}</b></div>
              <div className="kv"><span>API value today</span><b>{sel.cost ? usd(sel.cost.est_usd, true) : "–"}</b></div>
              {wins.length > 0 && <div className="kv"><span>5 hours · week</span><b>{wins.map((w) => `${Math.round(w.used_pct)}%`).join(" · ")}</b></div>}
            </div>
            <div style={{ padding: "14px 20px" }}>
              <div className="lb" style={{ color: "var(--ink)", marginBottom: 4 }}>Switch this session to</div>
              <div role="radiogroup" aria-label="Switch this session to">
                {alternatives.map((a) => (
                  <button key={a.id} role="radio" aria-checked={alt === a.id} className={`alt${alt === a.id ? " on" : ""}`} disabled={!!a.disabled} style={a.disabled ? { opacity: 0.5, cursor: "not-allowed" } : undefined} onClick={() => setAlt(a.id)}>
                    <Dot health={a.health} />
                    <b>{a.model} <span>· {whereName(a)}</span></b>
                    <Chip billing={a.billing} platform={boot?.platform} />
                    <small>{a.limit ? routeNote(a) : a.disabled ?? (a.health === "cold" ? `${price(a)} · cold, loads on first message` : price(a))}</small>
                  </button>
                ))}
                {alternatives.length === 0 && <div style={{ fontSize: 13, color: "var(--ink3)", padding: "8px 0" }}>No other routes match the filters.</div>}
              </div>
              <div style={{ display: "flex", gap: 8, marginTop: 14 }}>
                <button className="bt go" disabled={!chosen || !!chosen.disabled} onClick={() => void doSwitch()}>Switch route <kbd>⌘R</kbd></button>
                <button className={`bt${compare ? " on" : ""}`} disabled={!chosen} aria-pressed={compare} onClick={() => setCompare((c) => !c)}>Compare</button>
              </div>
              {compare && chosen && selRoute && (
                <table className="tbl" style={{ marginTop: 12, fontSize: 12 }}>
                  <thead><tr><th /><th>Now</th><th>Then</th></tr></thead>
                  <tbody>
                    <tr><td>Model</td><td>{selRoute.model}</td><td>{chosen.model}</td></tr>
                    <tr><td>Billing</td><td>{BILLING_LABEL[selRoute.billing]}</td><td>{BILLING_LABEL[chosen.billing]}</td></tr>
                    <tr><td>Price</td><td>{price(selRoute)}</td><td>{price(chosen)}</td></tr>
                    <tr><td>Context</td><td>{tokens(selRoute.context)}</td><td>{tokens(chosen.context)}</td></tr>
                  </tbody>
                </table>
              )}
              <div style={{ marginTop: 10, fontSize: 12, lineHeight: 1.5, color: "var(--ink3)" }}>Switching across providers starts a new process and resumes the session; aura carries the turns over.</div>
            </div>
          </>
        )}
      </aside>
    </div>
  );
}

function Big({ v, l }: { v: string; l: string }) {
  return <div><div style={{ fontWeight: 800, fontSize: 24, letterSpacing: "-.03em", fontVariationSettings: '"wdth" 112' }}>{v}</div><div className="lb" style={{ fontSize: 9 }}>{l}</div></div>;
}

function Key({ c, h, t, dash }: { c: string; h: number; t: string; dash?: boolean }) {
  return (
    <span>
      <span style={{ display: "inline-block", width: 22, height: dash ? 0 : h, background: dash ? undefined : c, borderTop: dash ? `${h}px dashed ${c}` : undefined, verticalAlign: "middle", marginRight: 6 }} />
      {t}
    </span>
  );
}
