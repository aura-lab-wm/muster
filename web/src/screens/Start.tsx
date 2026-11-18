import { useEffect, useMemo, useRef, useState } from "react";
import { RoutesSkeleton } from "../components/Skeletons";
import { usePending } from "../state/pending";
import { api } from "../api/client";
import type { AgentInfo, Route } from "../api/types";
import { providerBrand } from "../brand";
import { BrandIcon } from "../components/BrandIcon";
import { Circuit, type CEdge, type CNode } from "../components/Circuit";
import { Chip, ErrorLine, Meter } from "../components/ui";
import { Charged } from "../components/Charged";
import { chargedToday } from "../state/charged";
import { billingLabel, buildText, counted, driverLabel, planNote, sizeTag, expandTilde, price, routeNote, tildePath, tokens, userHome, whereName } from "../format";
import { go } from "../route";
import { setStartFolder } from "../state/folder";
import { routesBuild, useBuildRoutes, useRouteDocs } from "../state/routes";
import { launchOf } from "../state/accounts";
import { Who } from "../components/Who";
import { useDoctor } from "../api/queries";
import { useStore } from "../state/store";

const buildKind = (n: string): { tag: string } => {
  if (n === "standard" || n === "default") return { tag: "Stock" };
  if (/tor/i.test(n)) return { tag: "Egress" };
  if (/^inj|patch/i.test(n)) return { tag: "Tree" };
  return { tag: "Launcher" };
};

/** Official mark for a route group: resolves generic "vendor" to the agent's real provider or agent mark when known. */
function ProviderMark({ title, providerLabel, agentName, size = 18 }: { title: string; providerLabel?: string | null; agentName?: string | null; size?: number }) {
  if (title.toLowerCase() === "vendor") {
    if (providerLabel && providerBrand(providerLabel)) return <BrandIcon kind="provider" id={providerLabel} name={title} size={size} />;
    if (agentName) return <BrandIcon kind="agent" id={agentName} name={title} size={size} />;
  }
  return <BrandIcon kind="provider" id={title} name={title} size={size} />;
}

/** The percentage a plan route reports ("5h 12% · week 6%"): the all-models week when there is one, else the highest
 *  window, for the LED meter. Null when none is quoted ("not reported for <account>" quotes none). */
export function planPct(r: Pick<Route, "plan_use" | "billing">): number | null {
  if (r.billing !== "plan" || !r.plan_use) return null;
  const wk = /(?:^|\u00b7 )week (\d+(?:\.\d+)?)%/.exec(r.plan_use);
  if (wk) return Number(wk[1]);
  const v = [...r.plan_use.matchAll(/(\d+(?:\.\d+)?)%/g)].map((m) => Number(m[1]));
  return v.length ? Math.max(...v) : null;
}

/** The short word for an agent whose account cannot start right now; null when it is signed in or unknown. */
export function stateWord(l: { state?: string } | null | undefined): string | null {
  return l?.state === "not_signed_in" ? "Not signed in" : l?.state === "no_licence" ? "No licence" : null;
}

const HEALTH_WORD: Record<Route["health"], string> = { ok: "Answering", cold: "Cold", down: "Not answering" };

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

/** The route Start will use: the one picked, else the first that can start. An agent whose only route is its own default can start. */
export function chooseRoute<R extends { health: string; disabled?: string | null; limit?: unknown }>(picked: R | null, visible: R[]): R | null {
  return picked && !picked.disabled ? picked : (visible.find((r) => r.health !== "down" && !r.disabled && !r.limit) ?? null);
}

export function agentUnavailable(a: { installed: boolean }, d?: { start_allowed: boolean }): string | null {
  if (!a.installed) return "Not installed";
  if (d && !d.start_allowed) return "No headless command found";
  return null;
}

/** The folder the Start screen offers when the link names none: the last session's folder, else home, else the server's. */
export function defaultFolder(boot: { default_folder?: string; home?: string; cwd_default: string }): string {
  return boot.default_folder || userHome(boot.home) || boot.cwd_default;
}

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
  const { agents, agentsError, boot, money, accounts, say } = useStore();
  // the same cached checks as the Doctor screen (and the fetch-ahead): a visit soon after either asks nothing
  const doctor = useDoctor();
  const [agent, setAgent] = useState<string | null>(null);
  const [build, setBuild] = useState<string | null>(null);
  const [routeId, setRouteId] = useState<string | null>(null);
  const [view, setView] = useState<"map" | "list">("list");
  const [showHidden, setShowHidden] = useState(false);
  const [permission, setPermission] = useState<"bypass" | "ask">("bypass");
  const [cwd, setCwd] = useState("");
  const pending = usePending();
  const busy = pending.busy("start");
  const [error, setError] = useState<string | null>(null);

  const home = userHome(boot?.home);
  const pre = useRef(readPreselect(window.location.hash));
  const preDone = useRef({ agent: false, route: false });
  useEffect(() => {
    if (!boot || cwd) return;
    const c = pre.current.cwd;
    setCwd(startFolder(c, defaultFolder(boot)));
  }, [boot, cwd]);
  useEffect(() => {
    setStartFolder(cwd || null);
  }, [cwd]);
  useEffect(() => () => setStartFolder(null), []);

  const guard = (a: AgentInfo): string | null => agentUnavailable(a, doctor.data?.agents.find((x) => x.name === a.name));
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
  const docs = useRouteDocs(agents.map((a) => a.name), selected?.name);
  // the first build's routes are the plain document already asked for above: no second request for the same answer
  const buildDoc = useBuildRoutes(selected?.name, routesBuild(selected?.builds, buildName));
  const doc = (buildDoc ?? (selected ? docs[selected.name] : undefined)) || undefined;
  const launch = launchOf(accounts, selected?.name, buildName);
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
  const route = chooseRoute(picked, visible);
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
    if (!selected || !buildName || !route) return;
    // one start at a time: Enter, the button and the shortcut event all land here
    await pending.run("start", async () => {
      setError(null);
      try {
        const r = await api.createSession({ agent: selected.name, build: buildName, route: route.id, cwd: cwd || (boot ? defaultFolder(boot) : "."), permission });
        go("sessions", r.id);
      } catch (e) {
        setError((e as Error).message);
        say((e as Error).message);
      }
    });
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
  const selBuild = selected?.builds.find((b) => b.name === buildName);
  const binary = selBuild?.via ? tildePath(selBuild.via.split(" -> ")[0], home) : selected?.path ? tildePath(selected.path, home) : null;
  const folderText = cwd ? tildePath(cwd, home) : "…";
  const branchText = boot?.branch && cwd === boot.cwd_default ? boot.branch : null;
  const routeWhere = route ? whereName(route) : "";

  return (
    <div className="st">
      <section className="st-hdr" aria-label="Start a session">
        <div className="st-title">
          <div className="st-ey">New session <span className="st-dot" aria-hidden="true" /> <span className="code" title={cwd}>{folderText}{branchText ? ` · ${branchText}` : ""}</span></div>
          <h1>Start a <em>session</em></h1>
        </div>
        <div className="st-stats">
          <div><div className="v">{installed}{agents.length > installed ? <span className="st-tot"> / {agents.length}</span> : null}</div><div className="st-slbl">Agents installed</div></div>
          <div><div className="v">{doc ? all.length : "–"}</div><div className="st-slbl" title={display ? `Routes for ${display}` : "Routes"}>{display ? `Routes for ${display}` : "Routes"}</div></div>
          <div><div className="v"><Charged {...chargedToday(money)} /></div><div className="st-slbl">Charged today</div></div>
        </div>
      </section>

      <div className="st-cols">
        <section className="st-col" aria-label="Agent rack">
          <div className="st-ch">
            <span className={`n${selected ? " lit" : ""}`}>1</span>
            <span className="st-ct">Agent</span>
            <span className="st-cr">{installed} installed</span>
          </div>
          <div className="st-list" role="radiogroup" aria-label="Agent">
            {agents.length === 0 && agentsError && <ErrorLine error={`The agents could not be read: ${agentsError}`} />}
            {agents.map((a) => {
              const why = guard(a);
              const n = docs[a.name]?.routes.length;
              const on = selected?.name === a.name;
              const name = a.display && a.display.length ? a.display : a.name;
              const acctState = stateWord(launchOf(accounts, a.name));
              return (
                <button key={a.name} type="button" role="radio" aria-checked={on} className={`st-it${on ? " sel" : ""}${why ? " dis" : ""}`} disabled={!!why} onClick={() => pickAgent(a.name)}>
                  <i className={`st-led${on ? " on" : why ? " off" : ""}`} aria-hidden="true" />
                  <span className="nmx"><span className="nm bi-row"><BrandIcon kind="agent" id={a.name} name={name} size={20} />{name}</span>{name.toLowerCase() !== a.name.toLowerCase() && <> <span className="code id">{a.name}</span></>}{why && name.toLowerCase() === a.name.toLowerCase() && <> <span className="code id">{a.name}</span></>}</span>
                  <span className="ver code">{a.version}</span>
                  {why
                    ? <span className="sub"><span className="chip blk">Blocked</span> {why}</span>
                    : <span className="sub">{driverLabel(a.driver)}{n ? <> · <b>{counted(n, "route")}</b></> : null}{acctState && <> · <span className="acct-state">{acctState}</span></>}</span>}
                </button>
              );
            })}
          </div>
        </section>

        <section className="st-col st-bcol" aria-label="Build rack">
          <div className="st-ch">
            <span className={`n${buildName ? " lit" : ""}`}>2</span>
            <span className="st-ct">Build</span>
            <span className="st-cr">{counted(selected?.builds.length ?? 0, "build")}</span>
          </div>
          <div className="st-list st-blist" role="radiogroup" aria-label="Build">
            {selected?.builds.map((b) => {
              const k = buildKind(b.name);
              const on = buildName === b.name;
              return (
                <button key={b.name} type="button" role="radio" aria-checked={on} className={`st-it${on ? " sel" : ""}`} onClick={() => setBuild(b.name)}>
                  <i className={`st-led${on ? " on" : ""}`} aria-hidden="true" />
                  <span className="nmx"><span className="nm bi-row"><BrandIcon kind="agent" id={selected.name} name={display} size={18} />{b.name}</span></span>
                  <span className="ver st-btag">{k.tag}</span>
                  <span className="sub">{buildText(b.description, selected.version) || `${display} ${selected.version ?? ""}`}</span>
                </button>
              );
            })}
          </div>
          <div className="st-side">
            <div className="sh"><span className="st-shl">Selected build</span></div>
            <div className="kv"><span>Binary</span><b className="code" title={selBuild?.via ?? selected?.path ?? ""}>{binary ?? "–"}</b></div>
            <div className="kv"><span>Version · driver</span><b><span className="code">{selected?.version ?? "–"}</span>{selected ? ` · ${driverLabel(selected.driver)}` : ""}</b></div>
            <div className="kv"><span>Routes</span><b>{doc ? all.length : "–"}</b></div>
            <div className="kv"><span>Account</span><b data-testid="start-account">{launch ? <Who label={launch.label} email={launch.account?.email} /> : "–"}</b></div>
            {launch?.fix && <div className="fine acct-warn" role="note">{launch.fix}</div>}
            <div className="fine">Prompt patches, hooks and egress apply; aura draws its own stats footer.</div>
          </div>
          <div className="st-side st-cfg">
            <div className="sh"><span className="st-shl">Permissions</span></div>
            <div className="st-seg" role="radiogroup" aria-label="Permissions">
              {(["bypass", "ask"] as const).map((m) => (
                <button key={m} type="button" role="radio" aria-checked={permission === m} className={permission === m ? "on" : undefined} onClick={() => setPermission(m)}>{m === "bypass" ? "Bypass" : "Ask first"}</button>
              ))}
            </div>
            <div className="sh"><label className="st-shl" htmlFor="cwd">Working folder</label></div>
            <input id="cwd" className="code st-fld" value={tildePath(cwd, home)} title={cwd} onChange={(e) => setCwd(expandTilde(e.target.value, home))} spellCheck={false} />
          </div>
        </section>

        <section className="st-col" aria-label="Route rack">
          <div className="st-ch">
            <span className={`n${route ? " lit" : ""}`}>3</span>
            <span className="st-ct">Route rack</span>
            <span className="st-legend">
              <span><i className="st-led on" aria-hidden="true" />Answering</span>
              <span><i className="st-led cold" aria-hidden="true" />Cold, loads on first message</span>
              <span><i className="st-led" aria-hidden="true" />Not answering</span>
            </span>
            <div role="group" aria-label="View" className="st-view">
              <button type="button" className={`st-vb${view === "map" ? " on" : ""}`} aria-pressed={view === "map"} onClick={() => setView("map")}>Map</button>
              <button type="button" className={`st-vb${view === "list" ? " on" : ""}`} aria-pressed={view === "list"} onClick={() => setView("list")}>List</button>
            </div>
          </div>
          <div className="st-rack">
            {selected && !doc && <RoutesSkeleton />}
            {!selected && agents.length > 0 && <div className="st-empty">No agent can start right now; the Doctor says why.</div>}
            {doc && launch?.fix && all.some((r) => r.billing === "plan") && <div className="st-more acct-warn" role="note">Plan routes may not start. {launch.fix}</div>}
            {doc && all.length === 0 && <div className="st-empty">{display} has no routes in the catalogue; it runs with its own default.</div>}
            {doc && view === "map" && all.length > 0 && <div className="st-map"><RouteMap display={display} groups={groups} selectedId={route?.id ?? null} onPick={setRouteId} platform={boot?.platform} providerLabel={launch?.provider_label} agentName={selected?.name} /></div>}
            {doc && view === "list" && all.length > 0 && (
              <>
                <div className="st-rh"><span /><span>Route · where it runs</span><span>Health</span><span>Billing</span><span>Price / plan</span><span>Ctx</span></div>
                {groups.map((g) => {
                  const forAcct = g.billing === "plan" && launch && launch.provider_label.toLowerCase() === g.title.toLowerCase() ? launch.label : null;
                  return (
                    <div key={g.key} role="group" aria-label={g.title}>
                      <div className="st-grp">
                        <span className="gt bi-row"><ProviderMark title={g.title} providerLabel={launch?.provider_label} agentName={selected?.name} size={18} />{g.routes[0]?.where_note ?? g.title}</span>
                        <Chip billing={g.billing} platform={boot?.platform} />
                        {forAcct && launch && <span className="gn acct-gn">for <Who label={launch.label} email={launch.account?.email} /></span>}
                        {g.billing === "unpriced" && <span className="gn">Bills per token; its rate isn’t in the catalogue</span>}
                      </div>
                      {g.routes.map((r) => {
                        const pp = planPct(r);
                        const off = !!r.disabled || r.health === "down" || !!r.limit;
                        const active = route?.id === r.id;
                        return (
                          <button key={r.id} type="button" className={`st-rt${active ? " sel" : ""}${off ? " off" : ""}`} disabled={!!r.disabled} onClick={() => setRouteId(r.id)} aria-pressed={active} title={routeNote(r)}>
                            <i className={`st-led${r.health === "ok" ? " on" : r.health === "cold" ? " cold" : ""}`} aria-hidden="true" />
                            <span className="rn"><span className="nm bi-row"><BrandIcon kind="model" id={r.model} size={18} /><span className="t">{r.model}</span></span></span>
                            <span className={`hl${r.limit ? " lim" : r.health === "ok" ? " ok" : ""}`}>{r.limit ? "Limit reached" : r.disabled ? "Unavailable" : HEALTH_WORD[r.health]}</span>
                            <span><Chip billing={r.billing} platform={boot?.platform} /></span>
                            <span className={`pr${pp != null ? " pm" : ""}`}>{pp != null ? <><Meter pct={pp} label={`${Math.round(pp)} percent of the plan window`} /><span className="t">{planNote(r.plan_use ?? "", forAcct)}</span></> : planNote(price(r), forAcct)}</span>
                            <span className="cx code">{tokens(r.context)}</span>
                          </button>
                        );
                      })}
                    </div>
                  );
                })}
              </>
            )}
            {doc && (hiddenCount > 0 || (showHidden && hiddenGroups.size > 0)) && (
              <div className="st-more">
                {hiddenCount > 0
                  ? <>+ {hiddenCount} more routes · {all.length} in all · nothing answers on the hidden ones. <a href="#show" onClick={(e) => { e.preventDefault(); setShowHidden(true); }}>Show them →</a></>
                  : <>All {all.length} routes shown. <a href="#hide" onClick={(e) => { e.preventDefault(); setShowHidden(false); }}>Hide them again</a></>}
              </div>
            )}
          </div>
        </section>
      </div>

      <footer className={`st-path${route && selected ? " lit" : ""}`} aria-label="Signal path">
        {route && selected ? (
          <div className="hops">
            <span className="hop">
              <i className="hop-pad" aria-hidden="true" />
              <BrandIcon kind="agent" id={selected.name} name={display} size={18} />
              <span className="t">{display}</span>
              {selected.version && <span className="d code">{selected.version}</span>}
              {buildName && <span className="d">· <span className="code">{buildName}</span></span>}
            </span>
            <CircuitWire />
            <span className="hop">
              <i className="hop-pad" aria-hidden="true" />
              <BrandIcon kind="model" id={route.model} size={18} />
              <span className="t">{route.model}</span>
              {route.context && sizeTag(route.model, route.context) ? <span className="d code">· {tokens(route.context)}</span> : null}
            </span>
            <CircuitWire />
            <span className="hop">
              <i className={`hop-pad${route.limit ? " lim" : ""}`} aria-hidden="true" />
              <ProviderMark title={routeWhere} providerLabel={launch?.provider_label} agentName={selected.name} size={18} />
              <span className="t">{routeWhere}</span>
              <Chip billing={route.billing} platform={boot?.platform} />
              {launch && launch.provider_label.toLowerCase() === routeWhere.toLowerCase() && route.billing === "plan" && <span className="d" data-testid="path-account">· <Who label={launch.label} email={launch.account?.email} /></span>}
            </span>
            <span className={`pnote${route.limit ? " lim" : ""}`}>{summaryText(route, boot?.platform)}</span>
          </div>
        ) : <div className="pnote">Pick an agent with an answering route.</div>}
        <span className={`st-bus${route && selected && !route.limit ? " on" : ""}`} aria-hidden="true">
          <i className="st-bus-line" />
          <svg className="st-bus-ring" width="16" height="16" viewBox="0 0 16 16" fill="none">
            <circle cx="8" cy="8" r="6" stroke="currentColor" strokeWidth="1.5" strokeDasharray="2.4 1.8" />
            <circle cx="8" cy="8" r="2.5" fill="currentColor" />
          </svg>
        </span>
        <div className="pfold"><span className="pfold-l">Folder</span><span className="code" title={cwd}>{folderText}{branchText ? ` · ${branchText}` : ""}</span></div>
        {error && <span role="alert" className="perr">{error}</span>}
        <div className="acts">
          <button type="button" className="btn" onClick={() => go("sessions")}>Cancel <kbd>esc</kbd></button>
          <button type="button" className="btn fill st-go" disabled={!route || !buildName || busy} aria-busy={busy || undefined} onClick={() => void start()}>{busy ? "Starting…" : "Start session"} <kbd>⏎</kbd></button>
        </div>
      </footer>
      {doctor.error && <ErrorLine error={`The checks could not be read, so an agent that cannot start is not marked: ${doctor.error}`} />}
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

const CircuitWire = () => (
  <span className="arrow" aria-hidden="true">
    <svg width="22" height="10" viewBox="0 0 22 10" fill="none">
      <line x1="0" y1="5" x2="17" y2="5" stroke="currentColor" strokeWidth="1.75" />
      <path d="M14 2l4 3-4 3" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  </span>
);

/** The most routes a map group has with its provider drawn level with their middle. */
export const MAP_CENTRED = 6;

export function RouteMap({ display, groups, selectedId, onPick, platform, providerLabel, agentName }: { display: string; groups: Group[]; selectedId: string | null; onPick: (id: string) => void; platform?: string; providerLabel?: string | null; agentName?: string | null }) {
  const ROW = 60;
  const TOP = 44;
  const { nodes, edges } = useMemo(() => {
    const nodes: CNode[] = [];
    const edges: CEdge[] = [];
    let i = 0;
    for (const g of groups) {
      const first = i;
      for (const r of g.routes) {
        const sel = r.id === selectedId;
        nodes.push({
          id: r.id, col: 0, y: TOP + i * ROW, title: r.model, icon: <BrandIcon kind="model" id={r.model} size={18} />, sub: price(r) + (r.context ? ` · ${tokens(r.context)}` : ""),
          state: sel ? "live" : r.disabled || r.health === "down" || r.limit ? "dim" : r.health === "cold" ? "wait" : "",
          marker: <i className={`st-led${r.health === "ok" ? " on" : r.health === "cold" ? " cold" : ""}`} aria-hidden="true" />,
          label: `${r.model}, ${g.title}, ${billingLabel(r.billing, platform)}, ${r.health === "ok" ? "answering" : r.health === "cold" ? "cold" : "not answering"}${r.disabled ? `, ${r.disabled}` : ""}`,
        });
        edges.push({ from: r.id, to: g.key, kind: sel ? "sel" : "avail", label: sel && r.price ? price(r).replace(" per 1M", "") : undefined });
        i++;
      }
      const y = TOP + (g.routes.length > MAP_CENTRED ? first : (first + i - 1) / 2) * ROW;
      const healthy = g.routes.filter((r) => r.health === "ok").length;
      nodes.push({
        id: g.key, col: 1, y, title: g.title,
        icon: <ProviderMark title={g.title} providerLabel={providerLabel} agentName={agentName} size={18} />,
        sub: `${g.routes.length} ${g.routes.length === 1 ? "route" : "routes"} · ${healthy} answering`,
        chip: g.billing, state: g.routes.some((r) => r.id === selectedId) ? "live" : healthy === 0 ? "dim" : "",
      });
    }
    return { nodes, edges };
  }, [groups, selectedId, platform, providerLabel, agentName]);
  return (
    <Circuit
      cols={[{ title: `${display} · model`, x: 0, w: 44, ports: "r" }, { title: "Where it runs", x: 60, w: 40, ports: "l" }]}
      nodes={nodes} edges={edges} rowH={ROW} nodeH={52} platform={platform}
      onSelect={(id) => { if (!id.includes("|")) onPick(id); }}
    />
  );
}
