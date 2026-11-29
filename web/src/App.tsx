import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api } from "./api/client";
import { recordTransitionTiming, startSlowFrameMonitor } from "./state/perfMonitor";
import type { UpdateStatusDoc } from "./api/types";
import { BrandIcon } from "./components/BrandIcon";
import { Chrome } from "./components/Chrome";
import { Palette, type Cmd } from "./components/Palette";
import { ToastStack } from "./components/Toasts";
import { contextId, go } from "./route";
import { useLoc } from "./route";
import { ContextScreen } from "./screens/Context";
import { LazyScreen, prefetchScreens } from "./screens/lazy";
import { SessionsScreen } from "./screens/Sessions";
import { StartScreen } from "./screens/Start";
import { pickShown, useInboxSel } from "./state/inbox";
import { answerRequest, useHiddenRequests, withoutHidden } from "./state/answered";
import { usePending } from "./state/pending";
import { adjacentLive, isTyping, screenForKey, sessionStep, shortcutCommands } from "./state/shortcuts";
import { shellKind } from "./state/menubar";
import { cashOf } from "./state/weekly";
import { sessionAccount } from "./state/accounts";
import { undoLast } from "./state/changes";
import { loadRoutes } from "./state/routes";
import { StoreProvider, useInbox, useStore, useStoreGet } from "./state/store";
import { useFetchAhead, useSession, useWarmAhead } from "./api/queries";
import { toggleResolvedTheme } from "./state/appearance";
import { useTheme } from "./theme";
import { tildePath, middleEllipsis, isEnded, paletteLabel, stateText, userHome, displayOf } from "./format";
import { useStartFolder } from "./state/folder";

const noop = () => undefined;

type ViewTransitionHandle = {
  ready?: Promise<void>;
  finished?: Promise<void>;
  updateCallbackDone?: Promise<void>;
};

function runThemeToggle() {
  const reducedMotion =
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  if (typeof document === "undefined" || reducedMotion || !("startViewTransition" in document)) {
    toggleResolvedTheme();
    return;
  }
  const startViewTransition = (
    document as Document & { startViewTransition?: (cb: () => void) => ViewTransitionHandle }
  ).startViewTransition;
  if (typeof startViewTransition !== "function") {
    toggleResolvedTheme();
    return;
  }
  try {
    const vt = startViewTransition.call(document, () => {
      toggleResolvedTheme();
    });
    vt?.ready?.catch(() => undefined);
    vt?.finished?.catch(() => undefined);
    vt?.updateCallbackDone?.catch(() => undefined);
  } catch {
    toggleResolvedTheme();
  }
}

function Shell() {
  const loc = useLoc();
  // subscribed: a theme change (rare, user-made) re-renders the shell so its class and the palette's label follow
  const [theme] = useTheme();
  const [palette, setPalette] = useState(false);
  const openPalette = useCallback(() => setPalette(true), []);
  const [updateAvailable, setUpdateAvailable] = useState<{ version: string; status: UpdateStatusDoc["status"] } | null>(null);
  useEffect(() => {
    let live = true;
    const sync = (u: UpdateStatusDoc | null | undefined) => {
      if (!live || !u) return;
      if (u.update_available || u.status === "ready_to_restart") {
        setUpdateAvailable({ version: u.latest_version ?? u.current_version ?? "", status: u.status });
      } else {
        setUpdateAvailable(null);
      }
    };
    api.updateStatus().then(sync).catch(() => undefined);
    const onStatus = (e: Event) => sync((e as CustomEvent<UpdateStatusDoc>).detail);
    window.addEventListener("muster:update-status", onStatus);
    return () => { live = false; window.removeEventListener("muster:update-status", onStatus); };
  }, []);
  // `logs` changes with every streamed chunk: the shell reads it only through the inbox selector and, when undo runs, on demand
  const { sessions, boot, toast, say, conn, agents, money } = useStore();
  const getState = useStoreGet();
  const inbox = useInbox();

  const current = useMemo(() => {
    if (loc.id) return sessions.find((s) => s.id === loc.id) ?? null;
    return sessions.find((s) => s.needs_you) ?? sessions.find((s) => s.status === "streaming") ?? sessions[0] ?? null;
  }, [sessions, loc.id]);
  // shared with the session screen's panels (one request, one answer) and painted at once on a later visit
  const detail = useSession(current?.id);
  // a link under the pointer or the keyboard focus is fetched ahead; once idle, the screens a click away are warmed
  useFetchAhead(useMemo(() => agents.map((a) => a.name), [agents]), sessions);
  useWarmAhead(agents.map((a) => a.name));
  const permission = loc.screen === "sessions" ? detail.data?.permission ?? null : null;
  const startFolder = useStartFolder();
  const home = userHome(boot?.home);
  // Sessions: the selected session's folder. Start: the folder being started in. Both carry the branch when it is known.
  const sessionCwd = detail.data?.cwd;
  const cwd = loc.screen === "start" ? startFolder ?? boot?.cwd_default ?? "" : sessionCwd ?? boot?.cwd_default ?? "";
  const branch = loc.screen === "start" ? (cwd === boot?.cwd_default ? boot?.branch : null) : sessionCwd ? detail.data?.branch : boot?.branch;
  const folder = middleEllipsis(tildePath(cwd, home), 48);
  // The weekly figure is the current session's provider plan, all models; hidden when none applies.
  const account = sessionAccount(current);
  const cash = useMemo(() => cashOf(money, current?.agent, account), [money, current?.agent, account]);
  const chosen = useInboxSel();
  const hidden = useHiddenRequests();
  const pending = usePending();
  const dn = (name: string) => displayOf(agents, name);

  const undo = useCallback(async () => {
    if (!current) return;
    // One undo at a time: a second press while the first is in flight does nothing.
    await pending.run("undo", async () => {
      try {
        // The same data the Changes panel shows: the log's diffs plus the server's snapshot record (a shell edit has no diff).
        // A failed read undoes nothing; see undoLast.
        say(await undoLast({ logTurns: getState().logs[current.id]?.turns, readChanges: () => api.changes(current.id), undo: (n) => api.undo(current.id, n) }));
      } catch (e) { say((e as Error).message); }
    });
  }, [current, getState, say, pending]);

  // The request the needs-you bar shows (answered ones are already gone), which is the one the shortcut answers.
  const visibleRequest = pickShown(withoutHidden(inbox, hidden), chosen)?.req;
  const shownReq = loc.screen !== "sessions" || current?.id === visibleRequest?.session ? visibleRequest : null;
  const allowShown = useCallback(() => {
    if (shownReq && shownReq.perm.options.includes("allow_once")) void pending.run(`${shownReq.session}:${shownReq.perm.id}:allow_once`, () => answerRequest(api.permission, shownReq.session, shownReq.perm.id, shownReq.perm.t, "allow_once", say));
  }, [shownReq, pending, say]);
  // Cmd-[ and Cmd-] (previous / next running session) are bound in the desktop shell only: in a browser they are Back and
  // Forward. The palette keeps the two commands everywhere.
  const desktop = shellKind(window as unknown as { __musterShell?: unknown }) === "desktop";
  const stepSession = useCallback((dir: 1 | -1) => {
    const next = adjacentLive(sessions.filter((s) => !isEnded(s)), current && !isEnded(current) ? current.id : null, dir);
    if (next) go("sessions", next.id);
  }, [sessions, current]);

  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      const mod = e.metaKey || e.ctrlKey;
      // Plain keys (every letter typed in the composer) are none of the shell's business: leave before the document is searched.
      if (!mod && e.key !== "Escape" && e.key !== "Enter") return;
      const t = e.target as HTMLElement | null;
      const typing = isTyping(t);
      const dialogOpen = !!document.querySelector("[role=dialog]");
      if (mod && e.key.toLowerCase() === "k" && !document.querySelector("dialog[open]")) { e.preventDefault(); setPalette((p) => !p); return; }
      if (palette || dialogOpen) return;
      if (mod && e.key.toLowerCase() === "t") { e.preventDefault(); go("start"); return; }
      if (mod && e.key === "Enter" && !(t && t.hasAttribute("data-composer"))) {
        if (shownReq && shownReq.perm.options.includes("allow_once")) { e.preventDefault(); allowShown(); }
        return;
      }
      // Cmd-1..5 and Cmd-[ / Cmd-] never take the key from a field the user is typing in.
      if (!typing) {
        const scr = screenForKey(e);
        if (scr) { e.preventDefault(); go(scr); return; }
        // never consumed when there is nowhere to go: the key then does what the platform does
        const next = sessionStep(e, desktop, sessions.filter((s) => !isEnded(s)), current && !isEnded(current) ? current.id : null);
        if (next) { e.preventDefault(); go("sessions", next.id); return; }
      }
      if (mod && e.key.toLowerCase() === "z" && !typing) { e.preventDefault(); void undo(); return; }
      if (e.key === "Escape") {
        if (loc.screen === "start") window.dispatchEvent(new Event("muster:cancel"));
        else if (loc.screen === "sessions" && current && (current.status === "streaming" || current.status === "waiting")) window.dispatchEvent(new Event("muster:stop"));
        return;
      }
      if (e.key === "Enter" && loc.screen === "start" && !typing && t?.tagName !== "BUTTON" && t?.tagName !== "A") window.dispatchEvent(new Event("muster:start"));
    };
    window.addEventListener("keydown", k);
    return () => window.removeEventListener("keydown", k);
  }, [palette, shownReq, allowShown, desktop, sessions, loc.screen, current, undo]);

  const [routeCmds, setRouteCmds] = useState<Cmd[]>([]);
  useEffect(() => {
    if (!palette || !current) { setRouteCmds([]); return; }
    let live = true;
    loadRoutes(current.agent).then((d) => {
      if (!live) return;
      setRouteCmds(d.routes.filter((r) => r.health !== "down" && !r.disabled).slice(0, 25).map((r) => ({
        id: `r:${r.id}`, group: "Route", label: `Switch ${dn(current.agent)} to ${r.model} · ${r.where}`, hint: r.billing, icon: <BrandIcon kind="model" id={r.model} size={18} />,
        run: () => void api.setModel(current.id, r.id).then(() => say(`Switched to ${r.model}`)).catch((e: Error) => say(e.message)),
      })));
    }).catch(() => undefined);
    return () => { live = false; };
  }, [palette, current?.id, current?.agent, say, agents]);

  const cmds: Cmd[] = [
    ...sessions.map((s): Cmd => ({ id: `s:${s.id}`, group: "Sessions", label: paletteLabel(dn(s.agent), s), hint: stateText(s.status), icon: <BrandIcon kind="agent" id={s.agent} name={dn(s.agent)} size={18} />, run: () => go("sessions", s.id) })),
    // every shortcut, with its hint; one that cannot act right now (no request waiting, no session) is left out
    ...shortcutCommands({
      "⌘K": noop, "⌘T": () => go("start"),
      "⌘1": () => go("sessions"), "⌘2": () => go("routes"), "⌘3": () => go("fleet"), "⌘4": () => go("money"), "⌘5": () => go("doctor"),
      "⌘[": () => stepSession(-1), "⌘]": () => stepSession(1),
      "⌘⏎": shownReq ? allowShown : undefined,
      "⌘Z": current ? () => void undo() : undefined,
      "⌘R": () => go("routes"),
      esc: noop,
    }, desktop ? [] : ["⌘[", "⌘]"]),
    {
      id: "setup",
      group: "Setup",
      label: "Setup, accounts & updates",
      icon: (
        <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" style={{ flex: "none", color: "var(--ink-2)" }}>
          <circle cx="8" cy="8" r="2.2" />
          <path d="M8 1.7v1.5M8 12.8v1.5M1.7 8h1.5M12.8 8h1.5M3.55 3.55l1.06 1.06M11.39 11.39l1.06 1.06M12.45 3.55l-1.06 1.06M4.61 11.39l-1.06 1.06" />
        </svg>
      ),
      run: () => go("setup"),
    },
    {
      id: "theme",
      group: "Theme",
      label: theme === "dark" ? "Switch to light theme" : "Switch to dark theme",
      icon: (
        <svg width="16" height="16" viewBox="0 0 18 18" fill="none" aria-hidden="true" style={{ flex: "none", color: "var(--ink-2)" }}>
          <circle cx="9" cy="9" r="6.5" stroke="currentColor" strokeWidth="1.4" strokeDasharray="2.7 1.8" />
          <circle cx="9" cy="9" r="2.8" fill="currentColor" />
        </svg>
      ),
      run: runThemeToggle,
    },
    ...(current && !isEnded(current)
      ? [{
          id: "close",
          group: "Session",
          label: "Close session",
          icon: (
            <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" aria-hidden="true" style={{ flex: "none", color: "var(--ink-2)" }}>
              <circle cx="8" cy="8" r="6" />
              <path d="M5.75 5.75 10.25 10.25M10.25 5.75 5.75 10.25" />
            </svg>
          ),
          run: () => void api.close(current.id).then(() => say("Session closed")).catch((e: Error) => say(e.message)),
        } as Cmd]
      : []),
    ...routeCmds,
  ];

  const screen = loc.screen;
  const prevScreenRef = useRef<string>(screen);
  useEffect(() => startSlowFrameMonitor(), []);
  useEffect(() => {
    const from = prevScreenRef.current;
    if (from === screen) return;
    prevScreenRef.current = screen;
    const t0 = typeof performance !== "undefined" ? performance.now() : Date.now();
    const raf = typeof requestAnimationFrame === "function"
      ? requestAnimationFrame(() => {
          const dt = (typeof performance !== "undefined" ? performance.now() : Date.now()) - t0;
          recordTransitionTiming(from, screen, dt);
        })
      : 0;
    return () => { if (raf && typeof cancelAnimationFrame === "function") cancelAnimationFrame(raf); };
  }, [screen]);
  return (
    <div className={`app t-${theme}`}>
      <Chrome
        screen={screen} theme={theme} onTheme={runThemeToggle} onPalette={openPalette}
        folder={cwd ? folder : undefined} branch={branch} status={conn ? undefined : "reconnecting…"} cash={cash}
        permission={permission}
        newSession={screen !== "start"}
        updateAvailable={updateAvailable}
        platform={boot?.platform}
      />
      <div key={screen} className="muster-screen-enter">
        {screen === "sessions" && <SessionsScreen id={loc.id} onPalette={openPalette} />}
        {screen === "start" && <StartScreen />}
        {(screen === "routes" || screen === "fleet" || screen === "money" || screen === "doctor" || screen === "setup") && <LazyScreen name={screen} />}
      </div>
      {palette && <Palette cmds={cmds} onClose={() => setPalette(false)} />}
      <ToastStack toast={toast} />
    </div>
  );
}

/** #/context/<session>: its own window, so no app nav, search or shortcuts; the same store and theme. */
function ContextShell({ id }: { id: string }) {
  const [theme] = useTheme();
  const { toast } = useStore();
  return (
    <div className={`app cx-app t-${theme}`}>
      <ContextScreen key={id} id={id} />
      <ToastStack toast={toast} />
    </div>
  );
}

export default function App() {
  useLoc(); // re-render on a hash change
  const ctx = contextId(window.location.hash);
  useEffect(() => { if (!ctx) prefetchScreens(); }, [ctx]);
  return <StoreProvider>{ctx ? <ContextShell id={ctx} /> : <Shell />}</StoreProvider>;
}
