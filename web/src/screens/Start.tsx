import { useEffect, useMemo, useRef, useState } from "react";
import { RoutesSkeleton } from "../components/Skeletons";
import { usePending } from "../state/pending";
import { api } from "../api/client";
import type { AgentInfo, Route, SavedProject } from "../api/types";
import markUrl from "../assets/muster-mark-on-chrome.svg";
import { providerBrand } from "../brand";
import { BrandIcon } from "../components/BrandIcon";
import { Circuit, type CEdge, type CNode } from "../components/Circuit";
import { Chip, ErrorLine, Meter } from "../components/ui";
import { Charged } from "../components/Charged";
import { chargedToday } from "../state/charged";
import { PickerSheet, radioKeys } from "../components/PickerSheet";
import { HEALTH_LABEL, billingLabel, buildText, counted, driverLabel, expandTilde, folderOf, planNote, price, routeNote, tildePath, tokens, userHome, whereName } from "../format";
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

/** Normalize trailing path separators while keeping root paths intact, so saved projects match cleanly. */
export function normProjectPath(p: string): string {
  const t = p.trim();
  if (t.length <= 1 || /^[A-Za-z]:[\\/]?$/.test(t)) return t;
  return t.replace(/[\\/]+$/, "");
}

/** Find the saved project matching `cwd`, if any. */
export function matchProject(projects: readonly SavedProject[], cwd: string): SavedProject | null {
  if (!cwd) return null;
  const want = normProjectPath(cwd);
  return projects.find((p) => normProjectPath(p.path) === want) ?? null;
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

type Preselect = ReturnType<typeof readPreselect>;

/** What a new `#/start?...` link asks for while Start is already open: the folder when it is absolute and not the one
 *  the previous link named, and whether the agent, build or route changed (so they are taken again). A hash that
 *  parses to the same values asks for nothing, so an unrelated hash change never resets what the user picked. */
export function preselectChange(prev: Preselect, next: Preselect): { cwd?: string; again: boolean } {
  const cwd = next.cwd && isAbsolutePath(next.cwd) && next.cwd !== prev.cwd ? next.cwd : undefined;
  const again = next.agent !== prev.agent || next.build !== prev.build || next.route !== prev.route;
  return { cwd, again };
}

export function StartScreen() {
  const { agents, agentsError, boot, money, accounts, sessions, projects, setProjects, say } = useStore();
  // the same cached checks as the Doctor screen (and the fetch-ahead): a visit soon after either asks nothing
  const doctor = useDoctor();
  const [agent, setAgent] = useState<string | null>(null);
  const [build, setBuild] = useState<string | null>(null);
  const [routeId, setRouteId] = useState<string | null>(null);
  const [picker, setPicker] = useState<"Agent" | "Build" | "Route" | null>(null);
  const [folderOpen, setFolderOpen] = useState(false);
  const [addingProject, setAddingProject] = useState(false);
  const [projPath, setProjPath] = useState("");
  const [projName, setProjName] = useState("");
  const [projError, setProjError] = useState<string | null>(null);
  const [projBusy, setProjBusy] = useState(false);
  const [removingPath, setRemovingPath] = useState<string | null>(null);
  const [view, setView] = useState<"map" | "list">("list");
  const [showHidden, setShowHidden] = useState(false);
  const [permission, setPermission] = useState<"bypass" | "ask">("bypass");
  const [cwd, setCwd] = useState("");
  const [prompt, setPrompt] = useState("");
  const folderRef = useRef<HTMLDivElement>(null);
  const promptRef = useRef<HTMLTextAreaElement>(null);
  const pending = usePending();
  const busy = pending.busy("start");
  const [error, setError] = useState<string | null>(null);

  const closeFolderPop = () => {
    setFolderOpen(false);
    setAddingProject(false);
    setProjError(null);
  };

  useEffect(() => {
    if (!folderOpen) return;
    const onDown = (e: MouseEvent) => {
      if (folderRef.current && !folderRef.current.contains(e.target as Node)) closeFolderPop();
    };
    document.addEventListener("mousedown", onDown);
    return () => document.removeEventListener("mousedown", onDown);
  }, [folderOpen]);

  const home = userHome(boot?.home);
  const savedProjects = projects ?? boot?.projects ?? [];
  const activeProject = useMemo(() => matchProject(savedProjects, cwd), [savedProjects, cwd]);
  const savedPathSet = useMemo(() => new Set(savedProjects.map((p) => normProjectPath(p.path))), [savedProjects]);

  const pre = useRef(readPreselect(window.location.hash));
  const preDone = useRef({ agent: false, route: false });
  // the popover's "start in a recent folder" sets this hash while Start is already open: take what changed
  const [preTick, setPreTick] = useState(0);
  useEffect(() => {
    const on = () => {
      if (!/^#\/?start(\?|$)/.test(window.location.hash)) return;
      const next = readPreselect(window.location.hash);
      const d = preselectChange(pre.current, next);
      pre.current = next;
      if (d.cwd) setCwd(d.cwd);
      if (d.again) {
        preDone.current = { agent: false, route: false };
        setPreTick((n) => n + 1);
      }
    };
    window.addEventListener("hashchange", on);
    return () => window.removeEventListener("hashchange", on);
  }, []);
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
  }, [agents, doctor.data, preTick]);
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
  const focusRoute = route ?? visible.find((r) => !r.disabled);
  // The linked route, once this agent's routes have loaded.
  useEffect(() => {
    const want = pre.current.route;
    if (preDone.current.route || !want || !selected || !doc || !preDone.current.agent) return;
    // the routes of the agent the link names, not those still shown for the agent picked before it
    if (pre.current.agent && selected.name !== pre.current.agent) return;
    preDone.current.route = true;
    const r = doc.routes.find((x) => x.id === want);
    if (r && !r.disabled) {
      setRouteId(r.id);
      if (hiddenGroups.has(groupKey(r))) setShowHidden(true);
    }
  }, [doc, selected, hiddenGroups, preTick]);
  const pickAgent = (name: string) => { setAgent(name); setBuild(null); setRouteId(null); };

  const recentFolders = useMemo(() => {
    const seen = new Set<string>();
    const out: string[] = [];
    const add = (p?: string | null) => {
      if (!p || !isAbsolutePath(p)) return;
      const norm = normProjectPath(p);
      if (seen.has(norm) || savedPathSet.has(norm)) return;
      seen.add(norm);
      out.push(p);
    };
    add(boot?.default_folder);
    add(boot?.cwd_default);
    for (const s of sessions) {
      add(s.cwd);
      if (out.length >= 4) break;
    }
    if (out.length < 4) add(home);
    return out.slice(0, 4);
  }, [boot?.default_folder, boot?.cwd_default, sessions, home, savedPathSet]);

  const openAddProject = (seedCwd = true) => {
    setFolderOpen(true);
    setAddingProject(true);
    setProjError(null);
    if (seedCwd) setProjPath(tildePath(cwd, home));
  };

  const saveProject = async (rawPath: string, rawName?: string) => {
    const expanded = expandTilde(rawPath.trim(), home);
    if (!expanded) {
      setProjError("Enter an existing folder path.");
      return;
    }
    setProjBusy(true);
    setProjError(null);
    try {
      const trimmedName = rawName?.trim();
      const res = await api.addProject(expanded, trimmedName || undefined);
      setProjects?.(res.projects);
      setCwd(res.project.path);
      setAddingProject(false);
      setProjPath("");
      setProjName("");
      say(`Saved project ${res.project.name}`);
    } catch (e) {
      setProjError((e as Error).message || "Could not save project.");
    } finally {
      setProjBusy(false);
    }
  };

  const removeProject = async (p: SavedProject) => {
    if (removingPath === p.path) return;
    setRemovingPath(p.path);
    setProjError(null);
    try {
      const res = await api.removeProject(p.path);
      setProjects?.(res.projects);
      say(`Removed project ${p.name}`);
    } catch (e) {
      const msg = (e as Error).message || "Could not remove project.";
      setProjError(msg);
      say(msg);
    } finally {
      setRemovingPath(null);
    }
  };

  const start = async () => {
    if (!selected || !buildName || !route) return;
    // one start at a time: Enter, the button and the shortcut event all land here
    await pending.run("start", async () => {
      setError(null);
      try {
        const r = await api.createSession({
          agent: selected.name,
          build: buildName,
          route: route.id,
          cwd: cwd || (boot ? defaultFolder(boot) : "."),
          permission,
        });
        const firstPrompt = prompt.trim();
        if (firstPrompt) {
          try {
            await api.prompt(r.id, firstPrompt);
          } catch (pe) {
            say((pe as Error).message);
          }
        }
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
    window.addEventListener("muster:start", s);
    window.addEventListener("muster:cancel", c);
    return () => { window.removeEventListener("muster:start", s); window.removeEventListener("muster:cancel", c); };
  });

  const display = selected?.display ?? selected?.name ?? "";
  const selBuild = selected?.builds.find((b) => b.name === buildName);
  const binary = selBuild?.via ? tildePath(selBuild.via.split(" -> ")[0], home) : selected?.path ? tildePath(selected.path, home) : null;
  const routeWhere = route ? whereName(route) : "";
  const pickerTitles = { Agent: "Choose an agent", Build: "Choose a build", Route: "Choose a route" };
  const folderShort = folderOf(cwd) || tildePath(cwd, home) || "~";

  return (
    <main className="st canvas-launch">
      <div className="canvas-center">
        <header className="canvas-hero">
          <div className="canvas-emblem" aria-hidden="true">
            <img className="canvas-logo" src={markUrl} alt="" width="26" height="26" />
          </div>
          <h1>What are we building?</h1>
        </header>

        <div className="canvas-composer">
          <textarea
            ref={promptRef}
            id="start-prompt"
            className="canvas-input"
            rows={3}
            autoFocus
            value={prompt}
            onChange={(e) => setPrompt(e.target.value)}
            placeholder="Ask Muster to build, debug, refactor, or explore a codebase…"
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                void start();
              }
            }}
          />

          <div className="canvas-bar">
            <div className="canvas-pills">
              <button
                type="button"
                className="cpill"
                aria-haspopup="dialog"
                aria-label="Choose agent"
                onClick={() => setPicker("Agent")}
              >
                {selected && <BrandIcon kind="agent" id={selected.name} name={display} size={15} />}
                <span className="cpill-lbl">{display || "Agent"}</span>
                <span className="cpill-caret" aria-hidden="true">
                  <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">
                    <path d="M3 4.5 6 7.5l3-3" />
                  </svg>
                </span>
              </button>

              <button
                type="button"
                className="cpill cpill-model"
                aria-haspopup="dialog"
                aria-label="Choose route"
                onClick={() => setPicker("Route")}
              >
                {route && <BrandIcon kind="model" id={route.model} size={15} />}
                <span className="cpill-lbl">{route?.model || "Model"}</span>
                {route && <span className="cpill-tag">{billingLabel(route.billing, boot?.platform)}</span>}
                <span className="cpill-caret" aria-hidden="true">
                  <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">
                    <path d="M3 4.5 6 7.5l3-3" />
                  </svg>
                </span>
              </button>

              {selected && selected.builds.length > 1 && (
                <button
                  type="button"
                  className="cpill cpill-quiet"
                  aria-haspopup="dialog"
                  aria-label="Choose build"
                  onClick={() => setPicker("Build")}
                >
                  <span className="cpill-lbl code">{buildName}</span>
                  <span className="cpill-caret" aria-hidden="true">
                  <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">
                    <path d="M3 4.5 6 7.5l3-3" />
                  </svg>
                </span>
                </button>
              )}

              <div className="cpill-pop-wrap" ref={folderRef}>
                <button
                  type="button"
                  className={`cpill cpill-quiet${folderOpen ? " on" : ""}${activeProject ? " has-project" : ""}`}
                  aria-expanded={folderOpen}
                  aria-label="Working folder"
                  title={activeProject ? `${activeProject.name} · ${cwd}` : cwd}
                  onClick={() => {
                    if (folderOpen) closeFolderPop();
                    else {
                      setFolderOpen(true);
                      setProjError(null);
                    }
                  }}
                >
                  <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
                    <path d="M2 4.5A1.5 1.5 0 0 1 3.5 3h3l1.5 1.5h4.5A1.5 1.5 0 0 1 14 6v5.5a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 2 11.5v-7Z" />
                  </svg>
                  {activeProject && (
                    <span className="cpill-proj-badge" data-testid="active-project-badge">
                      {activeProject.name}
                    </span>
                  )}
                  <span className="cpill-lbl code">{activeProject ? tildePath(cwd, home) : folderShort}</span>
                </button>

                <button
                  type="button"
                  className={`cpill cpill-add-proj${folderOpen && addingProject ? " on" : ""}`}
                  aria-label="Add project"
                  title="Save a project folder for one-click launch"
                  onClick={() => {
                    if (folderOpen && addingProject) closeFolderPop();
                    else openAddProject(true);
                  }}
                >
                  <span className="cpill-plus" aria-hidden="true">+</span>
                  <span>Add project</span>
                </button>

                {folderOpen && (
                  <div
                    className="folder-pop"
                    role="dialog"
                    aria-label="Working folder"
                    onKeyDown={(e) => {
                      if (e.key === "Escape") {
                        e.stopPropagation();
                        closeFolderPop();
                      }
                    }}
                  >
                    <div className="folder-sec-hd">
                      <span className="folder-pop-lbl">
                        Projects{savedProjects.length > 0 ? ` (${savedProjects.length})` : ""}
                      </span>
                      {!addingProject ? (
                        <button
                          type="button"
                          className="folder-link-btn"
                          data-testid="dropdown-add-project"
                          onClick={() => openAddProject(true)}
                        >
                          + Add project
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="folder-link-btn"
                          onClick={() => {
                            setAddingProject(false);
                            setProjError(null);
                          }}
                        >
                          Cancel
                        </button>
                      )}
                    </div>

                    {savedProjects.length > 0 ? (
                      <div className="proj-list" role="group" aria-label="Projects">
                        {savedProjects.map((p) => {
                          const isCurrent = normProjectPath(p.path) === normProjectPath(cwd);
                          const isRemoving = removingPath === p.path;
                          return (
                            <div key={p.path} className={`proj-row${isCurrent ? " on" : ""}`}>
                              <button
                                type="button"
                                className="proj-pick"
                                title={p.path}
                                onClick={() => {
                                  setCwd(p.path);
                                  closeFolderPop();
                                }}
                              >
                                <span className={`proj-dot${isCurrent ? " on" : ""}`} aria-hidden="true" />
                                <span className="proj-meta">
                                  <span className="proj-name">{p.name}</span>
                                  <span className="proj-path code">{tildePath(p.path, home)}</span>
                                </span>
                              </button>
                              <button
                                type="button"
                                className="proj-rm"
                                aria-label={`Remove project ${p.name}`}
                                title={`Remove project ${p.name}`}
                                disabled={isRemoving}
                                onClick={(e) => {
                                  e.stopPropagation();
                                  void removeProject(p);
                                }}
                              >
                                ×
                              </button>
                            </div>
                          );
                        })}
                      </div>
                    ) : !addingProject ? (
                      <div className="proj-empty">Save frequently used folders here for one-click launch.</div>
                    ) : null}

                    {addingProject && (
                      <div className="proj-form" role="group" aria-label="Add project">
                        <label className="folder-field-lbl" htmlFor="project-path">Path</label>
                        <input
                          id="project-path"
                          className="code st-fld st-fld-sm"
                          value={projPath}
                          placeholder={tildePath(cwd, home) || "~/Projects/my-app"}
                          onChange={(e) => {
                            setProjPath(e.target.value);
                            if (projError) setProjError(null);
                          }}
                          onKeyDown={(e) => {
                            if (e.key === "Enter") {
                              e.preventDefault();
                              void saveProject(projPath, projName);
                            }
                          }}
                          spellCheck={false}
                          autoFocus
                        />
                        <label className="folder-field-lbl" htmlFor="project-name">Project name (optional)</label>
                        <input
                          id="project-name"
                          className="st-fld st-fld-sm"
                          value={projName}
                          placeholder={folderOf(expandTilde(projPath.trim(), home)) || "Optional label"}
                          onChange={(e) => setProjName(e.target.value)}
                          onKeyDown={(e) => {
                            if (e.key === "Enter") {
                              e.preventDefault();
                              void saveProject(projPath, projName);
                            }
                          }}
                        />
                        {projError && (
                          <div role="alert" className="proj-err">
                            {projError}
                          </div>
                        )}
                        <div className="proj-form-acts">
                          <button
                            type="button"
                            className="btn sm quiet"
                            disabled={projBusy}
                            onClick={() => {
                              setAddingProject(false);
                              setProjError(null);
                            }}
                          >
                            Cancel
                          </button>
                          <button
                            type="button"
                            className="btn sm fill"
                            disabled={!projPath.trim() || projBusy}
                            aria-busy={projBusy || undefined}
                            onClick={() => void saveProject(projPath, projName)}
                          >
                            {projBusy ? "Saving…" : "Save project"}
                          </button>
                        </div>
                      </div>
                    )}

                    {!addingProject && projError && (
                      <div role="alert" className="proj-err">
                        {projError}
                      </div>
                    )}

                    <div className="folder-sep" />

                    <div className="folder-sec-hd">
                      <label className="folder-pop-lbl" htmlFor="cwd">Working folder</label>
                      {activeProject ? (
                        <span className="folder-pop-badge" data-testid="folder-project-badge">
                          {activeProject.name}
                        </span>
                      ) : !addingProject && cwd.trim() ? (
                        <button
                          type="button"
                          className="folder-link-btn"
                          disabled={projBusy}
                          onClick={() => void saveProject(cwd)}
                        >
                          Save current folder
                        </button>
                      ) : null}
                    </div>
                    <input
                      id="cwd"
                      className="code st-fld"
                      value={tildePath(cwd, home)}
                      title={cwd}
                      onChange={(e) => {
                        setCwd(expandTilde(e.target.value, home));
                        if (projError) setProjError(null);
                      }}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" || e.key === "Escape") {
                          e.preventDefault();
                          e.stopPropagation();
                          closeFolderPop();
                        }
                      }}
                      spellCheck={false}
                      autoFocus={!addingProject}
                    />
                    {recentFolders.length > 0 && (
                      <div className="launch-folders-wrap">
                        <span className="folder-sub-lbl">Recent folders</span>
                        <div className="launch-folders" role="group" aria-label="Recent folders">
                          {recentFolders.map((f) => {
                            const active = f === cwd;
                            const short = folderOf(f) || tildePath(f, home);
                            return (
                              <button
                                key={f}
                                type="button"
                                className={`launch-fchip code${active ? " on" : ""}`}
                                title={tildePath(f, home)}
                                onClick={() => { setCwd(f); closeFolderPop(); }}
                              >
                                {short}
                              </button>
                            );
                          })}
                        </div>
                      </div>
                    )}
                  </div>
                )}
              </div>

              <button
                type="button"
                className={`cpill cpill-perm${permission === "bypass" ? " is-bypass" : ""}`}
                aria-label={`Permissions: ${permission === "bypass" ? "Bypass" : "Ask first"}`}
                title="Click to toggle Bypass / Ask first"
                onClick={() => setPermission((p) => (p === "bypass" ? "ask" : "bypass"))}
              >
                <span className="cpill-dot" aria-hidden="true" />
                <span>{permission === "bypass" ? "Bypass" : "Ask"}</span>
              </button>
            </div>

            <div className="canvas-actions">
              <button
                type="button"
                className="canvas-send"
                disabled={!route || !buildName || busy}
                aria-busy={busy || undefined}
                aria-label={prompt.trim() ? "Send and start session" : "Start session"}
                title={prompt.trim() ? "Send and start session (⏎)" : "Start session (⏎)"}
                onClick={() => void start()}
              >
                {busy ? (
                  <span className="canvas-spin" aria-hidden="true" />
                ) : (
                  <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <path d="M8 12.5V3.5M4 7.5 8 3.5l4 4" />
                  </svg>
                )}
              </button>
            </div>
          </div>
        </div>

        <div className="canvas-meta">
          <span className="canvas-meta-l">
            {route && (
              <>
                <span>{routeWhere}</span>
                {" · "}
                <span>{summaryText(route, boot?.platform)}</span>
                {launch && route.billing === "plan" && launch.provider_label.toLowerCase() === routeWhere.toLowerCase() && (
                  <>
                    {" · "}
                    <span data-testid="path-account">
                      <Who label={launch.label} email={launch.account?.email} />
                    </span>
                  </>
                )}
              </>
            )}
          </span>
          <span className="canvas-meta-r">
            <span>Today <Charged {...chargedToday(money)} /></span>
            {sessions.length > 0 && (
              <button type="button" className="canvas-back" onClick={() => go("sessions")}>
                Back to sessions <kbd>esc</kbd>
              </button>
            )}
          </span>
        </div>

        {error && <div role="alert" className="canvas-alert">{error}</div>}
        {launch?.fix && <p className="launch-fix">{launch.fix}</p>}
        {!selected && agents.length > 0 && (
          <p className="launch-fix">No agents are ready. <a href="#/doctor">Check installation in Doctor</a>.</p>
        )}
        {agentsError && <ErrorLine error={agentsError} />}
        {doctor.error && <ErrorLine error={`The checks could not be read, so an agent that cannot start is not marked: ${doctor.error}`} />}
      </div>

      {picker && (
        <PickerSheet title={pickerTitles[picker]} close={() => setPicker(null)}>
          {picker === "Agent" && (
            <>
              <div className="st-list" role="radiogroup" aria-label="Agent" onKeyDown={radioKeys}>
                {agents.length === 0 && agentsError && <ErrorLine error={`The agents could not be read: ${agentsError}`} />}
                {agents.map((a) => {
                  const why = guard(a);
                  const n = docs[a.name]?.routes.length;
                  const on = selected?.name === a.name;
                  const name = a.display && a.display.length ? a.display : a.name;
                  const acctState = stateWord(launchOf(accounts, a.name));
                  return (
                    <button
                      key={a.name}
                      type="button"
                      role="radio"
                      aria-checked={on}
                      tabIndex={on ? 0 : -1}
                      className={`st-it${on ? " sel" : ""}${why ? " dis" : ""}`}
                      disabled={!!why}
                      onClick={() => pickAgent(a.name)}
                    >
                      <i className={`st-led${on ? " on" : why ? " off" : ""}`} aria-hidden="true" />
                      <span className="nmx">
                        <span className="nm bi-row"><BrandIcon kind="agent" id={a.name} name={name} size={20} />{name}</span>
                        {name.toLowerCase() !== a.name.toLowerCase() && <> <span className="code id">{a.name}</span></>}
                        {why && name.toLowerCase() === a.name.toLowerCase() && <> <span className="code id">{a.name}</span></>}
                      </span>
                      <span className="ver code">{a.version}</span>
                      {why
                        ? <span className="sub"><span className="chip blk">Blocked</span> {why}</span>
                        : <span className="sub">{driverLabel(a.driver)}{n ? <> · <b>{counted(n, "route")}</b></> : null}{acctState && <> · <span className="acct-state">{acctState}</span></>}</span>}
                    </button>
                  );
                })}
              </div>
              <a className="st-doc-link" href="#/doctor">Check unavailable agents in Doctor</a>
            </>
          )}
          {picker === "Build" && (
            <>
              <div className="st-list st-blist" role="radiogroup" aria-label="Build" onKeyDown={radioKeys}>
                {selected?.builds.map((b) => {
                  const k = buildKind(b.name);
                  const on = buildName === b.name;
                  return (
                    <button key={b.name} type="button" role="radio" aria-checked={on} tabIndex={on ? 0 : -1} className={`st-it${on ? " sel" : ""}`} onClick={() => setBuild(b.name)}>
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
                <div className="fine">Prompt patches, hooks and egress apply; Muster draws its own stats footer.</div>
              </div>
            </>
          )}
          {picker === "Route" && (
            <>
              <div className="st-ch">
                <div role="group" aria-label="View" className="st-view">
                  <button type="button" className={`st-vb${view === "map" ? " on" : ""}`} aria-pressed={view === "map"} onClick={() => setView("map")}>Map</button>
                  <button type="button" className={`st-vb${view === "list" ? " on" : ""}`} aria-pressed={view === "list"} onClick={() => setView("list")}>List</button>
                </div>
              </div>
              <div className="st-rack" role={view === "list" ? "radiogroup" : undefined} aria-label="Route" onKeyDown={view === "list" ? radioKeys : undefined}>
                {selected && !doc && <RoutesSkeleton />}
                {!selected && agents.length > 0 && <div className="st-empty">No agent can start right now; the Doctor says why.</div>}
                {doc && launch?.fix && all.some((r) => r.billing === "plan") && <div className="st-more acct-warn" role="note">Plan routes may not start. {launch.fix}</div>}
                {doc && all.length === 0 && <div className="st-empty">{display} has no routes in the catalogue; it runs with its own default.</div>}
                {doc && view === "map" && all.length > 0 && <div className="st-map"><RouteMap display={display} groups={groups} selectedId={route?.id ?? null} onPick={setRouteId} platform={boot?.platform} providerLabel={launch?.provider_label} agentName={selected?.name} /></div>}
                {doc && view === "list" && all.length > 0 && (
                  <>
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
                              <button key={r.id} type="button" className={`st-rt${active ? " sel" : ""}${off ? " off" : ""}`} disabled={!!r.disabled} onClick={() => setRouteId(r.id)} role="radio" aria-checked={active} tabIndex={r.id === focusRoute?.id ? 0 : -1} title={routeNote(r)}>
                                <i className={`st-led${r.health === "ok" ? " on" : r.health === "cold" ? " cold" : ""}`} aria-hidden="true" />
                                <span className="rn"><span className="nm bi-row"><BrandIcon kind="model" id={r.model} size={18} /><span className="t">{r.model}</span></span></span>
                                <span className={`hl${r.limit ? " lim" : r.health === "ok" ? " ok" : ""}`}>{r.limit ? "Limit reached" : r.disabled ? "Unavailable" : HEALTH_LABEL[r.health]}</span>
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
            </>
          )}
        </PickerSheet>
      )}
    </main>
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
