import { useEffect, useMemo, useRef, useState } from "react";
import { api } from "../api/client";
import type { AgentInfo, Route } from "../api/types";
import { Circuit, type CEdge, type CNode } from "../components/Circuit";
import { AgentName, Chip, ErrorLine, HealthDot } from "../components/ui";
import { billingLabel, buildText, driverLabel, expandTilde, price, routeNote, tildePath, tokens, usd, userHome, whereName } from "../format";
import { go } from "../route";
import { setStartFolder } from "../state/folder";
import { useRouteDocs } from "../state/routes";
import { useAsync, useStore } from "../state/store";

const buildKind = (n: string): { tag: string; color: string } => {
  if (n === "standard" || n === "default") return { tag: "STOCK", color: "var(--accent)" };
  if (/tor/i.test(n)) return { tag: "EGRESS", color: "var(--ink-3)" };
  if (/^inj|patch/i.test(n)) return { tag: "TREE", color: "var(--accent)" };
  return { tag: "LAUNCHER", color: "var(--ink-3)" };
};

interface Group { key: string; title: string; billing: Route["billing"]; routes: Route[] }

/** Routes are grouped by where they run (the display name), never by the raw gateway group. */
export const groupKey = (r: Route): string => `${whereName(r)}|${r.billing}`;

export function groupRoutes(routes: Route[]): Group[] {
  const m = new Map<string, Group>();
  for (const r of routes) {
    const title = whereName(r);
    const key = groupKey(r);
    let g = m.get(key);
    if (!g) m.set(key, (g = { key, title, billing: r.billing, routes: [] }));
    g.routes.push(r);
  }
  return [...m.values()];
}

/** An absolute folder on any platform: `/x`, `C:\x`, `C:/x`, a UNC share, or a verbatim `C:` path.
 *  The server still validates whatever is sent; this only decides what the field starts with. */
export function isAbsolutePath(p: string): boolean {
  return /^(\/|[A-Za-z]:[\\/]|\\\\[^\\/])/.test(p);
}

/** The folder the field starts with: the linked one when it is an absolute path, else the default. */
export function startFolder(linked: string | undefined, fallback: string): string {
  return linked && isAbsolutePath(linked) ? linked : fallback;
}

/** `#/start?agent=&build=&route=&cwd=`. Every parameter is optional; a value that does not match is ignored later. */
export function readPreselect(hash: string): { agent?: string; build?: string; route?: string; cwd?: string } {
  const q = new URLSearchParams(hash.includes("?") ? hash.slice(hash.indexOf("?") + 1) : "");
  const clean = (k: string, max: number): string | undefined => {
    const v = q.get(k);
    // eslint-disable-next-line no-control-regex
    return v && v.length <= max && !/[\u0000-\u001f]/.test(v) ? v : undefined;
  };
  return { agent: clean("agent", 40), build: clean("build", 60), route: clean("route", 120), cwd: clean("cwd", 1000) };
}

export function StartScreen() {
  const { agents, boot, money, say } = useStore();
  const doctor = useAsync(() => api.doctor(), []);
  const docs = useRouteDocs(agents.map((a) => a.name));
  const [agent, setAgent] = useState<string | null>(null);
  const [build, setBuild] = useState<string | null>(null);
  const [routeId, setRouteId] = useState<string | null>(null);
  const [view, setView] = useState<"map" | "list">("map");
  const [showHidden, setShowHidden] = useState(false);
  const [permission, setPermission] = useState<"bypass" | "ask">("bypass");
  const [cwd, setCwd] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const home = userHome(boot?.home);
  const pre = useRef(readPreselect(window.location.hash));
  const preDone = useRef({ agent: false, route: false });
  useEffect(() => {
    if (!boot || cwd) return;
    const c = pre.current.cwd;
    setCwd(startFolder(c, boot.cwd_default));
  }, [boot, cwd]);
  useEffect(() => {
    setStartFolder(cwd || null);
  }, [cwd]);
  useEffect(() => () => setStartFolder(null), []);

  const guard = (a: AgentInfo): string | null => {
    const d = doctor.data?.agents.find((x) => x.name === a.name);
    if (!a.installed) return "Not installed";
    if (d && !d.start_allowed) return d.guard?.state === "blocked" ? "Its profile names a banned default" : "Start refused";
    return null;
  };
  // Preselection from the link: once the agents are known, take the agent and build if they exist and can start.
  useEffect(() => {
    if (preDone.current.agent || agents.length === 0 || !doctor.data) return;
    preDone.current.agent = true;
    const a = agents.find((x) => x.name === pre.current.agent);
    if (!a || guard(a)) return;
    setAgent(a.name);
    if (a.builds.some((b) => b.name === pre.current.build)) setBuild(pre.current.build ?? null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [agents, doctor.data]);
  const selected = agents.find((a) => a.name === agent) ?? agents.find((a) => a.installed && !guard(a)) ?? null;
  const buildName = selected?.builds.find((b) => b.name === build)?.name ?? selected?.builds[0]?.name ?? null;
  const doc = selected ? docs[selected.name] : undefined;
  const all = doc?.routes ?? [];

  const hiddenGroups = useMemo(() => {
    const out = new Set<string>();
    for (const g of groupRoutes(all)) if (g.routes.length > 3 && g.routes.every((r) => r.health === "down")) out.add(g.key);
    return out;
  }, [all]);
  const visible = showHidden ? all : all.filter((r) => !hiddenGroups.has(groupKey(r)));
  const hiddenCount = all.length - visible.length;
  const groups = groupRoutes(visible);
  const picked = all.find((r) => r.id === routeId) ?? null;
  const route = picked && !picked.disabled ? picked : (visible.find((r) => r.health !== "down" && !r.disabled && !r.limit) ?? null);
  // The linked route, once this agent's routes have loaded.
  useEffect(() => {
    const want = pre.current.route;
    if (preDone.current.route || !want || !selected || !doc || !preDone.current.agent) return;
    preDone.current.route = true;
    const r = doc.routes.find((x) => x.id === want);
    if (r && !r.disabled) {
      setRouteId(r.id);
      if (hiddenGroups.has(groupKey(r))) setShowHidden(true);
    }
  }, [doc, selected, hiddenGroups]);
  const pickAgent = (name: string) => { setAgent(name); setBuild(null); setRouteId(null); };

  const start = async () => {
    if (!selected || !buildName || !route || busy) return;
    setBusy(true);
    setError(null);
    try {
      const r = await api.createSession({ agent: selected.name, build: buildName, route: route.id, cwd: cwd || boot?.cwd_default || ".", permission });
      go("sessions", r.id);
    } catch (e) {
      setError((e as Error).message);
      say((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  useEffect(() => {
    const s = () => void start();
    const c = () => go("sessions");
    window.addEventListener("aura:start", s);
    window.addEventListener("aura:cancel", c);
    return () => { window.removeEventListener("aura:start", s); window.removeEventListener("aura:cancel", c); };
  });

  const installed = agents.filter((a) => a.installed).length;
  const display = selected?.display ?? selected?.name ?? "";

  return (
    <div style={{ display: "grid", gridTemplateRows: "auto minmax(0, 1fr) auto", minHeight: 0, minWidth: 0 }}>
      <section style={{ position: "relative", overflow: "hidden", display: "flex", alignItems: "flex-end", gap: 40, padding: "22px 32px 18px", borderBottom: "1.5px solid var(--rule)", backgroundColor: "var(--panel)", backgroundImage: "radial-gradient(var(--line) 1px, transparent 1px)", backgroundSize: "26px 26px" }}>
        <div aria-hidden="true" style={{ position: "absolute", left: -80, top: -140, width: 520, height: 300, background: "radial-gradient(closest-side, var(--accent-bg), transparent)", filter: "blur(18px)" }} />
        <div style={{ position: "relative", flex: 1, minWidth: 0 }}>
          <div className="lbl" style={{ color: "var(--accent)", marginBottom: 8, whiteSpace: "nowrap", overflow: "hidden", textOverflow: "ellipsis" }}>New session · <span style={{ textTransform: "none", letterSpacing: ".02em" }}>{cwd ? tildePath(cwd, home) : "…"}{boot?.branch && cwd === boot.cwd_default ? ` · ${boot.branch}` : ""}</span></div>
          <h1 style={{ margin: 0, fontWeight: 700, fontSize: 46, lineHeight: 1.04, letterSpacing: "-.03em" }}>Start a <span style={{ color: "var(--accent)" }}>session</span></h1>
          <p style={{ margin: "8px 0 0", maxWidth: "66ch", fontSize: 16, lineHeight: 1.5, color: "var(--ink-3)" }}>Pick an agent, a build and a route. Every route says where it runs and what it costs before you start.</p>
        </div>
        <div style={{ position: "relative", display: "flex", gap: 30 }}>
          <Big v={String(installed)} l="Agents installed" />
          <Big v={String(all.length)} l={`Routes for ${display}`} />
          <Big v={money ? usd(money.charged.total_usd) : "–"} l="Charged today" />
        </div>
      </section>

      <div className="cols" style={{ display: "grid", gridTemplateColumns: "290px 290px minmax(0, 1fr)", minHeight: 0 }}>
        <div style={{ borderRight: "1px solid var(--line)", overflow: "auto" }} role="radiogroup" aria-label="Agent">
          <div className="lbl" style={{ padding: "16px 20px 10px", color: "var(--ink)", borderBottom: "1.5px solid var(--rule)" }}>Agent</div>
          {agents.map((a) => {
            const why = guard(a);
            const n = docs[a.name]?.routes.length;
            const on = selected?.name === a.name;
            return (
              <button key={a.name} role="radio" aria-checked={on} className={`op${on ? " on" : ""}`} disabled={!!why} onClick={() => pickAgent(a.name)}>
                <span style={why ? { color: "var(--ink-3)" } : undefined}><AgentName name={a.name} display={a.display} size={15.5} /></span>
                {why ? <span className="code" style={{ fontSize: 10.5, color: "var(--del-ink)" }}>BLOCKED</span> : <span className="code" style={{ fontSize: 10.5, color: "var(--ink-3)" }}>{a.version}</span>}
                <small>{why ?? `${driverLabel(a.driver)}${n ? ` · ${n} routes` : ""}`}</small>
              </button>
            );
          })}
        </div>

        <div style={{ borderRight: "1px solid var(--line)", overflow: "auto" }} role="radiogroup" aria-label="Build">
          <div className="lbl" style={{ padding: "16px 20px 10px", color: "var(--ink)", borderBottom: "1.5px solid var(--rule)" }}>Build</div>
          {selected?.builds.map((b) => {
            const k = buildKind(b.name);
            const on = buildName === b.name;
            return (
              <button key={b.name} role="radio" aria-checked={on} className={`op${on ? " on" : ""}`} onClick={() => setBuild(b.name)}>
                <b>{b.name}</b><span className="code" style={{ fontSize: 10.5, color: k.color }}>{k.tag}</span>
                <small style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{buildText(b.description, selected.version) || `${display} ${selected.version ?? ""}`}</small>
                {on && b.via && <small className="code" style={{ fontSize: 10.5, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }} title={b.via.split(" -> ")[0]}>{tildePath(b.via.split(" -> ")[0], home)}</small>}
              </button>
            );
          })}
          <div style={{ margin: "18px 20px", padding: "14px 16px", border: "1px solid var(--line)", borderTop: "1.5px solid var(--rule)", fontSize: 13, lineHeight: 1.5, color: "var(--ink-2)" }}>
            <div className="lbl" style={{ color: "var(--ink)", marginBottom: 6 }}>In aura</div>
            Footer patches are not used here: aura draws its own stats. Prompt patches, hooks and egress still apply.
          </div>
          <div style={{ margin: "0 20px 18px" }}>
            <div className="lbl" style={{ color: "var(--ink)", marginBottom: 8 }}>Permissions</div>
            <div style={{ display: "flex" }} role="radiogroup" aria-label="Permissions">
              {(["bypass", "ask"] as const).map((m) => (
                <button key={m} role="radio" aria-checked={permission === m} className={`btn sm${permission === m ? " on" : ""}`} style={{ flex: 1, justifyContent: "center" }} onClick={() => setPermission(m)}>{m === "bypass" ? "Bypass" : "Ask first"}</button>
              ))}
            </div>
            <label className="lbl" style={{ display: "block", margin: "14px 0 6px", color: "var(--ink)" }} htmlFor="cwd">Working folder</label>
            <input id="cwd" className="code" value={tildePath(cwd, home)} title={cwd} onChange={(e) => setCwd(expandTilde(e.target.value, home))} style={{ width: "100%", height: 32, padding: "0 8px", border: "1px solid var(--line-2)", background: "var(--bg)", fontSize: 11.5, borderRadius: 0 }} />
          </div>
        </div>

        <div style={{ overflow: "auto", minWidth: 0 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 14, padding: "10px 24px 8px", borderBottom: "1.5px solid var(--rule)", position: "sticky", top: 0, background: "var(--bg)", zIndex: 5 }}>
            <span className="lbl" style={{ color: "var(--ink)", flex: 1 }}>Route · where it runs</span>
            <div role="group" aria-label="View" style={{ display: "flex" }}>
              <button className={`btn sm${view === "map" ? " on" : ""}`} aria-pressed={view === "map"} onClick={() => setView("map")}>Map</button>
              <button className={`btn sm${view === "list" ? " on" : ""}`} aria-pressed={view === "list"} onClick={() => setView("list")}>List</button>
            </div>
          </div>
          {!doc && <div style={{ padding: 24, color: "var(--ink-3)" }}>Loading routes…</div>}
          {doc && all.length === 0 && <div style={{ padding: 24, color: "var(--ink-3)" }}>{display} has no routes in the catalogue; it runs with its own default.</div>}
          {doc && view === "map" && all.length > 0 && <RouteMap display={display} groups={groups} selectedId={route?.id ?? null} onPick={setRouteId} platform={boot?.platform} />}
          {doc && view === "list" && (
            <>
              <div style={{ display: "grid", gridTemplateColumns: "12px minmax(0, 1.5fr) 100px minmax(0, 1.1fr) 70px", gap: 14, padding: "12px 24px 10px", borderBottom: "1.5px solid var(--rule)" }}>
                <span /><span className="lbl" style={{ color: "var(--ink)" }}>Route · where it runs</span><span className="lbl" style={{ color: "var(--ink)" }}>Billing</span>
                <span className="lbl" style={{ color: "var(--ink)" }}>Price or plan use</span><span className="lbl" style={{ color: "var(--ink)", textAlign: "right" }}>Context</span>
              </div>
              {groups.map((g) => (
                <div key={g.key}>
                  <div className="gp"><span className="lbl">{g.title}</span><span /></div>
                  {g.routes.map((r) => (
                    <button key={r.id} className={`rt${route?.id === r.id ? " on" : ""}${r.disabled || r.health === "down" || r.limit ? " off" : ""}`} disabled={!!r.disabled} onClick={() => setRouteId(r.id)} aria-pressed={route?.id === r.id}>
                      <HealthDot health={r.health} />
                      <span className="nm">{r.model}<small>{routeNote(r)}</small></span>
                      <Chip billing={r.billing} platform={boot?.platform} />
                      <span className="pr">{price(r)}</span>
                      <span className="cx">{tokens(r.context)}</span>
                    </button>
                  ))}
                </div>
              ))}
            </>
          )}
          {hiddenCount > 0 && <div style={{ padding: "12px 24px", fontSize: 13, color: "var(--ink-3)" }}>{hiddenCount} routes are hidden: nothing answers on them. <a href="#show" onClick={(e) => { e.preventDefault(); setShowHidden(true); }}>Show them →</a></div>}
          {showHidden && hiddenGroups.size > 0 && <div style={{ padding: "12px 24px", fontSize: 13, color: "var(--ink-3)" }}><a href="#hide" onClick={(e) => { e.preventDefault(); setShowHidden(false); }}>Hide them again</a></div>}
        </div>
      </div>

      <footer style={{ display: "flex", alignItems: "center", gap: 20, padding: "14px 32px", background: "var(--chrome)", color: "var(--on-chrome)" }}>
        <div style={{ minWidth: 0, flex: 1 }}>
          <div className="lbl" style={{ color: "var(--on-chrome-3)", marginBottom: 5 }}>This session will run</div>
          {route && selected ? (
            <div style={{ display: "flex", alignItems: "center", gap: 10, whiteSpace: "nowrap", overflow: "hidden", fontSize: 16, fontWeight: 700 }}>
              <Ring />{display} {selected.version} · {buildName}
              <Wire /><Ring />{route.model}
              <Wire /><Ring warm={route.billing === "metered"} />{whereName(route)}
              <span style={{ fontWeight: 400, color: route.limit ? "var(--chrome-attn)" : "var(--on-chrome-2)", overflow: "hidden", textOverflow: "ellipsis" }}>· {summaryText(route, boot?.platform)}</span>
            </div>
          ) : <div style={{ fontSize: 15, color: "var(--on-chrome-2)" }}>Pick an agent with an answering route.</div>}
        </div>
        {error && <span role="alert" style={{ color: "var(--chrome-attn)", fontSize: 13, maxWidth: 360 }}>{error}</span>}
        <button className="btn lg" style={{ background: "transparent", color: "var(--on-chrome)", borderColor: "var(--chrome-btn-line)" }} onClick={() => go("sessions")}>Cancel <kbd style={{ color: "var(--on-chrome-3)" }}>esc</kbd></button>
        <button className="btn lg" disabled={!route || !buildName || busy} style={{ background: "var(--accent-fill)", borderColor: "var(--accent-fill)", color: "var(--on-accent)" }} onClick={() => void start()}>Start session <kbd style={{ color: "var(--on-chrome-2)" }}>⏎</kbd></button>
      </footer>
      {doctor.error && <ErrorLine error={doctor.error} />}
    </div>
  );
}

/** What the footer says after the route's name and where it runs. Nothing repeats those two. */
export function summaryText(r: Route, platform?: string): string {
  if (r.limit) return routeNote(r);
  if (r.billing === "plan") return `on your plan${r.plan_use && r.plan_use !== "On your plan" ? ` · ${r.plan_use}` : ""}`;
  if (r.billing === "metered") return `metered at ${price(r)} · counts toward your caps`;
  if (r.billing === "gpu" || r.billing === "local") return "$0 · never capped";
  return billingLabel(r.billing, platform);
}

const Ring = ({ warm }: { warm?: boolean }) => <span style={{ width: 8, height: 8, borderRadius: "50%", border: `2px solid ${warm ? "var(--attn)" : "var(--bar)"}`, flex: "none", display: "inline-block" }} />;
const Wire = () => <span style={{ width: 20, height: 2, background: "var(--bar)", flex: "none" }} />;

function Big({ v, l }: { v: string; l: string }) {
  return <div><div style={{ fontWeight: 700, fontSize: 30, letterSpacing: "-.03em" }}>{v}</div><div className="lbl" style={{ fontSize: 9 }}>{l}</div></div>;
}

export function RouteMap({ display, groups, selectedId, onPick, platform }: { display: string; groups: Group[]; selectedId: string | null; onPick: (id: string) => void; platform?: string }) {
  const ROW = 56;
  const TOP = 50;
  const { nodes, edges } = useMemo(() => {
    const nodes: CNode[] = [];
    const edges: CEdge[] = [];
    let i = 0;
    for (const g of groups) {
      const first = i;
      for (const r of g.routes) {
        const sel = r.id === selectedId;
        nodes.push({
          id: r.id, col: 0, y: TOP + i * ROW, title: r.model, sub: price(r) + (r.context ? ` · ${tokens(r.context)}` : ""),
          state: sel ? "live" : r.disabled || r.health === "down" || r.limit ? "dim" : r.health === "cold" ? "wait" : "",
          marker: <HealthDot health={r.health} />, label: `${r.model}, ${g.title}, ${billingLabel(r.billing, platform)}, ${r.health === "ok" ? "answering" : r.health === "cold" ? "cold" : "not answering"}${r.disabled ? `, ${r.disabled}` : ""}`,
        });
        edges.push({ from: r.id, to: g.key, kind: sel ? "sel" : "avail", label: sel && r.price ? price(r).replace(" per 1M", "") : undefined });
        i++;
      }
      const y = TOP + ((first + i - 1) / 2) * ROW;
      const healthy = g.routes.filter((r) => r.health === "ok").length;
      nodes.push({ id: g.key, col: 1, y, title: g.title, sub: `${g.routes.length} routes · ${healthy} answering`, chip: g.billing, state: g.routes.some((r) => r.id === selectedId) ? "live" : healthy === 0 ? "dim" : "" });
    }
    return { nodes, edges };
  }, [groups, selectedId, platform]);
  return (
    <Circuit
      cols={[{ title: `${display} · model`, x: 4, w: 42, ports: "r" }, { title: "Where it runs", x: 60, w: 36, ports: "l" }]}
      nodes={nodes} edges={edges} rowH={ROW} platform={platform}
      onSelect={(id) => { if (!id.includes("|")) onPick(id); }}
    />
  );
}
