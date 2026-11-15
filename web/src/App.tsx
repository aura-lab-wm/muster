import { useCallback, useEffect, useMemo, useState } from "react";
import { api } from "./api/client";
import { Chrome } from "./components/Chrome";
import { Palette, type Cmd } from "./components/Palette";
import { go } from "./route";
import { useLoc } from "./route";
import { DoctorScreen } from "./screens/Doctor";
import { FleetScreen } from "./screens/Fleet";
import { MoneyScreen } from "./screens/Money";
import { RoutesScreen } from "./screens/Routes";
import { SessionsScreen } from "./screens/Sessions";
import { StartScreen } from "./screens/Start";
import { inboxOf, pickShown, useInboxSel } from "./state/inbox";
import { lastUndoable, undoToast } from "./state/changes";
import { weeklyFor } from "./state/weekly";
import { loadRoutes } from "./state/routes";
import { StoreProvider, useAsync, useStore } from "./state/store";
import { useTheme } from "./theme";
import { tildePath, middleEllipsis, isEnded, usd, userHome } from "./format";
import { useStartFolder } from "./state/folder";

function Shell() {
  const loc = useLoc();
  const [theme, toggleTheme] = useTheme();
  const [palette, setPalette] = useState(false);
  const { sessions, logs, boot, toast, say, conn, agents, money } = useStore();

  const current = useMemo(() => {
    if (loc.id) return sessions.find((s) => s.id === loc.id) ?? null;
    return sessions.find((s) => s.needs_you) ?? sessions.find((s) => s.status === "streaming") ?? sessions[0] ?? null;
  }, [sessions, loc.id]);
  const detail = useAsync(() => (current ? api.session(current.id) : Promise.resolve(null)), [current?.id]);
  const permission = loc.screen === "sessions" ? detail.data?.permission ?? null : null;
  const startFolder = useStartFolder();
  const home = userHome(boot?.home);
  // Sessions: the selected session's folder. Start: the folder being started in. Both carry the branch when it is known.
  const sessionCwd = detail.data?.cwd;
  const cwd = loc.screen === "start" ? startFolder ?? boot?.cwd_default ?? "" : sessionCwd ?? boot?.cwd_default ?? "";
  const branch = loc.screen === "start" ? (cwd === boot?.cwd_default ? boot?.branch : null) : sessionCwd ? detail.data?.branch : boot?.branch;
  const folder = middleEllipsis(tildePath(cwd, home), 48);
  // The weekly figure is the current session's provider plan, all models; hidden when none applies.
  const week = weeklyFor(money?.plan_windows ?? [], current?.agent);
  const cash = { today: usd(money?.charged.total_usd), week };
  const chosen = useInboxSel();
  const dn = (name: string) => agents.find((a) => a.name === name)?.display ?? name;

  const undo = useCallback(async () => {
    if (!current) return;
    try {
      // The same data the Changes panel shows: the log's diffs plus the server's snapshot record (a shell edit has no diff).
      const doc = await api.changes(current.id).catch(() => null);
      const u = lastUndoable(logs[current.id]?.turns, doc?.turns);
      if (!u) { say("No turn with file changes to undo"); return; }
      const r = await api.undo(current.id, u.n);
      say(undoToast(u, r.redo_ref));
    } catch (e) { say((e as Error).message); }
  }, [current, logs, say]);

  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      const mod = e.metaKey || e.ctrlKey;
      const t = e.target as HTMLElement | null;
      const typing = !!t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.isContentEditable);
      const dialogOpen = !!document.querySelector("[role=dialog]");
      if (mod && e.key.toLowerCase() === "k") { e.preventDefault(); setPalette((p) => !p); return; }
      if (palette || dialogOpen) return;
      if (mod && e.key.toLowerCase() === "t") { e.preventDefault(); go("start"); return; }
      if (mod && e.key === "Enter" && !(t && t.hasAttribute("data-composer"))) {
        // The request the bar shows, which is the one this shortcut answers.
        const first = pickShown(inboxOf(sessions, logs), chosen)?.req;
        if (first && first.perm.options.includes("allow_once")) { e.preventDefault(); void api.permission(first.session, first.perm.id, "allow_once").catch((er: Error) => say(er.message)); }
        return;
      }
      if (mod && e.key.toLowerCase() === "z" && !typing) { e.preventDefault(); void undo(); return; }
      if (e.key === "Escape") {
        if (loc.screen === "start") window.dispatchEvent(new Event("aura:cancel"));
        else if (loc.screen === "sessions" && current && (current.status === "streaming" || current.status === "waiting")) window.dispatchEvent(new Event("aura:stop"));
        return;
      }
      if (e.key === "Enter" && loc.screen === "start" && !typing && t?.tagName !== "BUTTON" && t?.tagName !== "A") window.dispatchEvent(new Event("aura:start"));
    };
    window.addEventListener("keydown", k);
    return () => window.removeEventListener("keydown", k);
  }, [palette, logs, sessions, chosen, loc.screen, current, undo, say]);

  const [routeCmds, setRouteCmds] = useState<Cmd[]>([]);
  useEffect(() => {
    if (!palette || !current) { setRouteCmds([]); return; }
    let live = true;
    loadRoutes(current.agent).then((d) => {
      if (!live) return;
      setRouteCmds(d.routes.filter((r) => r.health !== "down" && !r.disabled).slice(0, 25).map((r) => ({
        id: `r:${r.id}`, group: "Route", label: `Switch ${dn(current.agent)} to ${r.model} · ${r.where}`, hint: r.billing,
        run: () => void api.setModel(current.id, r.id).then(() => say(`Switched to ${r.model}`)).catch((e: Error) => say(e.message)),
      })));
    }).catch(() => undefined);
    return () => { live = false; };
  }, [palette, current?.id, current?.agent, say, agents]);

  const cmds: Cmd[] = [
    ...sessions.map((s): Cmd => ({ id: `s:${s.id}`, group: "Session", label: `${dn(s.agent)} · ${s.label.split("·")[1]?.trim() ?? s.route}`, hint: s.status, run: () => go("sessions", s.id) })),
    { id: "new", group: "Start", label: "Start a new session", hint: "⌘T", run: () => go("start") },
    ...(["sessions", "routes", "fleet", "money", "doctor"] as const).map((s): Cmd => ({ id: `go:${s}`, group: "Go to", label: s[0].toUpperCase() + s.slice(1), run: () => go(s) })),
    { id: "theme", group: "Theme", label: theme === "dark" ? "Switch to light theme" : "Switch to dark theme", run: toggleTheme },
    ...(current && !isEnded(current) ? [{ id: "close", group: "Session", label: "Close session", run: () => void api.close(current.id).then(() => say("Session closed")).catch((e: Error) => say(e.message)) } as Cmd] : []),
    ...(current ? [{ id: "undo", group: "Undo", label: "Undo the last turn with file changes", hint: "⌘Z", run: () => void undo() } as Cmd] : []),
    ...routeCmds,
  ];

  const screen = loc.screen;
  return (
    <div className={`app t-${theme}`}>
      <Chrome
        screen={screen} theme={theme} onTheme={toggleTheme} onPalette={() => setPalette(true)}
        folder={cwd ? folder : undefined} branch={branch} status={conn ? undefined : "reconnecting…"} cash={cash}
        permission={permission}
        newSession={screen !== "start"}
      />
      {screen === "sessions" && <SessionsScreen id={loc.id} onPalette={() => setPalette(true)} />}
      {screen === "start" && <StartScreen />}
      {screen === "routes" && <RoutesScreen />}
      {screen === "fleet" && <FleetScreen />}
      {screen === "money" && <MoneyScreen />}
      {screen === "doctor" && <DoctorScreen />}
      {palette && <Palette cmds={cmds} onClose={() => setPalette(false)} />}
      {toast && <div className="toast" role="status" key={toast.id}>{toast.text}</div>}
    </div>
  );
}

export default function App() {
  return <StoreProvider><Shell /></StoreProvider>;
}
