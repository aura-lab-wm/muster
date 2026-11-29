// App store: bootstrap, the session list (WS "sessions" snapshots) and one reduced log per session.
// Events arrive over /ws; gaps and reconnects are repaired with GET /sessions/:id/events?since=.
//
// The state lives outside React (`AppStore`), and a component re-renders only when what it reads changes:
//  - `useStore()` returns the whole state but records which fields the component reads while it renders, and wakes it
//    only when one of those changes (a screen that reads `agents` does not render again for every streamed chunk);
//  - `useStoreSel(select, equal)` wakes a component only when `select(state)` changes (one session's log, a count).
// It used to be one React context value: every change (a streamed chunk, a toast, a poll) re-rendered every reader,
// and through the app shell the whole tree under it.
import { createContext, useContext, useEffect, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import { api, connectWs, pollsHeld } from "../api/client";
import { refreshMoneyDocs, watchMoneyDocs } from "../api/queries";
import { replayTargets } from "../api/resync";
import { keepSame, queries, retryFailedOnReconnect, visibleInterval } from "../api/query";
import type { AccountsDoc, AgentInfo, Bootstrap, MoneyDoc, SavedProject, SeqEvent, SessionSummary, WsMessage } from "../api/types";
import { isEnded } from "../format";
import { hasHidden, pendingKeys, retireResolved } from "./answered";
import { catchUpPages } from "./catchup";
import { createCoalescer, evictAfterFlush, planBatch, type Coalescer, type Msg } from "./coalesce";
import { shareRows } from "./rows";
import { shareState } from "./share";
import { initSession, reduceAll, reduceEvent, type SessionState } from "./events";
import { inboxOf, sameReqs, type Req } from "./inbox";
import { publishContext } from "./useContextView";
import { limiter, MAX_FETCHES, planHistory, touchRecent } from "./history";

/** How often the session list is re-read from the server (it also is on focus). */
export const SESSIONS_REFRESH_MS = 15_000;

/** What the server adds to a session summary beyond the contract's base fields (all additive). */
export type SessionRow = SessionSummary & {
  /** The first prompt, one line, already masked by the server. */
  title?: string | null;
  /** When the session ended (closed, or the agent exited); null while it runs. */
  ended_at?: string | null;
  /** The folder it ran in (absolute). */
  cwd?: string;
};

/** Where a session's transcript is: being fetched, fetched (there is a log), or none exists. */
export type History = "loading" | "loaded" | "empty" | "none" | "error";

interface State {
  sessions: SessionRow[];
  logs: Record<string, SessionState>;
  hist: Record<string, History>;
}
type Action =
  | { t: "sessions"; sessions: SessionRow[] }
  | { t: "hist"; session: string; v: History }
  | { t: "drop"; sessions: string[] }
  | { t: "event"; session: string; ev: SeqEvent }
  | { t: "events"; session: string; evs: SeqEvent[] };

/** `next`, with each agent entry equal to the previous entry of the same name replaced by that previous object. */
export function shareAgents(prev: readonly AgentInfo[], next: AgentInfo[]): AgentInfo[] {
  if (prev === next) return next;
  const old = new Map(prev.map((a) => [a.name, a]));
  let all = prev.length === next.length;
  const out = next.map((a, i) => {
    const o = old.get(a.name);
    if (o !== undefined && keepSame(o, a) === o) {
      if (prev[i] !== o) all = false;
      return o;
    }
    all = false;
    return a;
  });
  return all ? (prev as AgentInfo[]) : out;
}

/** The next state; the same object when nothing changed. */
export function reducer(st: State, a: Action): State {
  switch (a.t) {
    case "sessions": {
      // A re-read list is fresh JSON: rows equal to the held ones keep their identity, and the list too when nothing moved.
      const sessions = shareRows(st.sessions, a.sessions);
      return sessions === st.sessions ? st : { ...st, sessions };
    }
    case "drop": {
      if (!a.sessions.some((id) => id in st.logs || id in st.hist)) return st;
      const logs = { ...st.logs };
      const hist = { ...st.hist };
      for (const id of a.sessions) {
        delete logs[id];
        delete hist[id];
      }
      return { ...st, logs, hist };
    }
    case "hist":
      return st.hist[a.session] === a.v ? st : { ...st, hist: { ...st.hist, [a.session]: a.v } };
    case "event": {
      const cur = st.logs[a.session] ?? initSession(a.session);
      if (a.ev.seq !== cur.lastSeq + 1) return st; // duplicate, or a gap that catchUp repairs
      return { ...st, logs: { ...st.logs, [a.session]: shareState(st.logs[a.session], reduceEvent(cur, a.ev.event, a.ev.seq)) } };
    }
    case "events": {
      const cur = st.logs[a.session] ?? initSession(a.session);
      const fresh = a.evs.filter((e) => e.seq > cur.lastSeq).sort((x, y) => x.seq - y.seq);
      if (!fresh.length && st.logs[a.session]) return st;
      return { ...st, logs: { ...st.logs, [a.session]: shareState(st.logs[a.session], reduceAll(a.session, fresh, cur)) } };
    }
  }
}

export interface Toast { id: number; text: string }

export interface Ctx {
  boot: Bootstrap | null;
  conn: boolean;
  sessions: SessionRow[];
  logs: Record<string, SessionState>;
  hist: Record<string, History>;
  agents: AgentInfo[];
  /** Why the agents list could not be read (it is asked for again every 10 s until it can); null once it has been. */
  agentsError: string | null;
  money: MoneyDoc | null;
  /** Which account a launch of each agent build would use; null until it has loaded. */
  accounts: AccountsDoc | null;
  /** Saved project folders from boot / `/api/v1/projects`. */
  projects: SavedProject[];
  setProjects: (projects: SavedProject[]) => void;
  toast: Toast | null;
  say: (text: string) => void;
  refreshMoney: () => void;
  /** The session the Sessions screen shows: its transcript is fetched when it is an ended one. */
  select: (id: string | null) => void;
}

export type InitialCtx = Omit<Ctx, "projects" | "setProjects"> & Partial<Pick<Ctx, "projects" | "setProjects">>;

// ---- the store outside React ------------------------------------------------------------------------------------

export interface AppStore {
  get(): Ctx;
  /** Merge `patch` (fields equal to the held ones are ignored) and tell the subscribers, once, if anything changed. */
  set(patch: Partial<Ctx>): void;
  subscribe(fn: (prev: Ctx, next: Ctx) => void): () => void;
}

export function createAppStore(initial: InitialCtx): AppStore {
  const subs = new Set<(prev: Ctx, next: Ctx) => void>();
  let snap: Ctx;
  const defaultSetProjects = (projects: SavedProject[]) => {
    store.set({ projects });
  };
  const store: AppStore = {
    get: () => snap,
    set(patch) {
      let nextPatch = patch;
      if (nextPatch.sessions !== undefined && nextPatch.sessions !== snap.sessions) {
        nextPatch = { ...nextPatch, sessions: shareRows(snap.sessions, nextPatch.sessions) };
      }
      if (nextPatch.agents !== undefined && nextPatch.agents !== snap.agents) {
        nextPatch = { ...nextPatch, agents: shareAgents(snap.agents, nextPatch.agents) };
      }
      if (nextPatch.projects !== undefined && nextPatch.projects !== snap.projects) {
        nextPatch = { ...nextPatch, projects: keepSame(snap.projects, nextPatch.projects) };
      } else if (
        nextPatch.boot !== undefined &&
        nextPatch.projects === undefined &&
        snap.boot === null &&
        snap.projects.length === 0 &&
        Array.isArray(nextPatch.boot?.projects)
      ) {
        nextPatch = { ...nextPatch, projects: keepSame(snap.projects, nextPatch.boot.projects) };
      }
      let changed = false;
      for (const k of Object.keys(nextPatch) as (keyof Ctx)[]) if (nextPatch[k] !== snap[k]) { changed = true; break; }
      if (!changed) return;
      const prev = snap;
      snap = { ...snap, ...nextPatch };
      subs.forEach((f) => f(prev, snap));
    },
    subscribe(fn) {
      subs.add(fn);
      return () => { subs.delete(fn); };
    },
  };
  snap = {
    ...initial,
    projects: initial.projects ?? initial.boot?.projects ?? [],
    setProjects: initial.setProjects ?? defaultSetProjects,
  };
  return store;
}

/** The app: its store, and `start()` (the socket, the polls; returns the stop). Every function in it is created once.
 *  Exported for the store's tests (they drive it against a fake server). */
export function createApp(): { store: AppStore; start: () => () => void } {
  const inflight = new Set<string>();
  let selected: string | null = null;
  /** Ended sessions whose replay caught up past their end since the socket last dropped (a new set on each drop, so a
   *  replay that catches up after the drop counts for the old connection only; see resync.ts). */
  let replayed = new Set<string>();
  let recent: string[] = [];
  const fetchSlot = limiter(MAX_FETCHES);
  let liveQueue: Coalescer<Msg<SeqEvent["event"]>> | null = null;
  const noop = () => undefined;
  const store = createAppStore({
    boot: null, conn: false, sessions: [], logs: {}, hist: {}, agents: [], agentsError: null, money: null, accounts: null,
    projects: [], toast: null, say: noop, refreshMoney: noop, select: noop, setProjects: noop,
  });

  /** Reduce `actions` in order and tell the subscribers once (several sessions streaming in one frame is one change, not one each). */
  const dispatchAll = (actions: Action[]) => {
    const cur = store.get();
    const st: State = { sessions: cur.sessions, logs: cur.logs, hist: cur.hist };
    let next = st;
    for (const a of actions) next = reducer(next, a);
    if (next === st) return;
    store.set(next);
    // An optimistically hidden request is retired as soon as its decision (or the session's end) leaves the logs.
    if (next.logs !== st.logs && hasHidden()) retireResolved(pendingKeys(next.logs));
  };
  const dispatch = (a: Action) => dispatchAll([a]);

  const say = (text: string) => {
    const id = Date.now();
    store.set({ toast: { id, text } });
    setTimeout(() => { const t = store.get().toast; if (t && t.id === id) store.set({ toast: null }); }, 4200);
  };

  const setProjects = (projects: SavedProject[]) => {
    store.set({ projects: keepSame(store.get().projects, projects) });
  };

  const refreshProjects = () => {
    if (typeof api.projects !== "function") return;
    void api.projects().then((d) => {
      if (Array.isArray(d?.projects)) setProjects(d.projects);
    }).catch(() => undefined);
  };

  /** Read the log's events after the last held one; true when it caught up with the server's log, false when another
   *  read of that log was already on its way (this one did not run) or it failed. */
  const catchUp = async (id: string): Promise<boolean> => {
    if (inflight.has(id)) return false;
    inflight.add(id);
    if (!store.get().logs[id]) dispatch({ t: "hist", session: id, v: "loading" });
    try {
      let recorded = false;
      // At most MAX_FETCHES transcripts are requested at a time.
      await fetchSlot(() =>
        catchUpPages(
          async (since) => {
            const page = await api.events(id, since);
            recorded ||= page.recorded === true;
            return page;
          },
          () => store.get().logs[id]?.lastSeq ?? 0,
          (evs) => dispatch({ t: "events", session: id, evs }),
        ),
      );
      // Settled: there is a log now, or the server has no events for this session.
      dispatch({ t: "hist", session: id, v: store.get().logs[id] ? "loaded" : recorded ? "empty" : "none" });
      return true;
    } catch {
      /* the next reconnect, resync or event retries */
      if (!store.get().logs[id]) dispatch({ t: "hist", session: id, v: "error" });
      return false;
    } finally {
      inflight.delete(id);
    }
  };

  // through the shared cache: the Money screen opens on this answer, and its own reads reach the top bar
  const setMoney = (money: MoneyDoc) => store.set({ money: keepSame(store.get().money, money) });
  const setAccounts = (accounts: AccountsDoc) => store.set({ accounts: keepSame(store.get().accounts, accounts) });
  const refreshMoney = () => refreshMoneyDocs(setMoney, setAccounts);

  /**
   * Fetch the logs that are wanted and missing, drop the ones that are held and not wanted (see
   * `history.ts`): running sessions, the open one and the few opened before it.
   */
  const reconcile = (list: SessionRow[]) => {
    const { logs, hist } = store.get();
    const have = [...Object.keys(logs), ...Object.entries(hist).filter(([, v]) => v !== "error").map(([id]) => id)];
    const p = planHistory(list, selected, recent, have);
    // Events still queued for a log about to go (a session's exit) are applied first; see evictAfterFlush.
    evictAfterFlush(p.drop, () => liveQueue?.flush(), (ids) => dispatch({ t: "drop", sessions: ids }));
    p.fetch.forEach((id) => void catchUp(id));
  };

  const select = (id: string | null) => {
    selected = id;
    recent = touchRecent(recent, id);
    reconcile(store.get().sessions);
  };

  const resync = async () => {
    try {
      // a poll that brings the same list changes nothing on screen
      dispatch({ t: "sessions", sessions: await api.sessions() });
      const list = store.get().sessions;
      reconcile(list);
      // A running or open session may have missed events while the socket was down (an ended one: until one replay of
      // it has caught up; see resync.ts).
      void replayTargets(list, selected, (id) => !!store.get().logs[id], replayed, catchUp);
    } catch {
      /* offline: the socket retries */
    }
  };

  store.set({ say, refreshMoney, select, setProjects });

  const start = () => {
    // The socket only reports sessions this server starts, changes or ends. Sessions added or
    // removed outside it (an `muster run` in a terminal, an archived history) are picked up by
    // re-reading the list now and then and when the window comes back into view.
    // not while the window is hidden; a tick missed then runs when it shows (as does onShow)
    const stopPoll = visibleInterval(() => void resync(), SESSIONS_REFRESH_MS);
    // coming back to the window re-reads the list, but not while the socket is lost (the socket reads it when it is back)
    const onShow = () => {
      if (document.visibilityState === "visible" && !pollsHeld()) void resync();
    };
    window.addEventListener("focus", onShow);
    document.addEventListener("visibilitychange", onShow);

    api.bootstrap().then((boot) => {
      const patch: Partial<Ctx> = { boot: keepSame(store.get().boot, boot) };
      if (Array.isArray(boot?.projects)) {
        patch.projects = keepSame(store.get().projects, boot.projects);
      }
      store.set(patch);
    }).catch(() => undefined);
    // The agents list feeds Start, Routes and every agent's name: a failed read is said, and asked again until it answers.
    let agentsTry: ReturnType<typeof setTimeout> | undefined;
    let mounted = true;
    const readAgents = (): Promise<void> => api.agents().then((agents) => store.set({ agents: shareAgents(store.get().agents, agents), agentsError: null }), (e: Error) => {
      if (!mounted) return;
      store.set({ agentsError: e.message || "The agents list could not be read." });
      agentsTry = setTimeout(() => void readAgents(), 10_000);
    });
    void readAgents();
    refreshMoney();
    const stopMoney = visibleInterval(refreshMoney, 30_000);
    const unwatchMoney = watchMoneyDocs(setMoney, setAccounts);
    // Live events are applied once per animation frame, not once per socket message.
    const live = createCoalescer<Msg<SeqEvent["event"]>>((batch) => {
      const { apply, gaps } = planBatch((id) => store.get().logs[id]?.lastSeq ?? 0, batch);
      const actions: Action[] = [];
      apply.forEach((evs, session) => actions.push({ t: "events", session, evs }));
      dispatchAll(actions);
      gaps.forEach((id) => void catchUp(id));
    });
    liveQueue = live;
    // a screen whose read failed while the socket was lost asks again once it is back
    const offRetry = retryFailedOnReconnect(queries);
    const sock = connectWs({
      onState: (conn) => { if (!conn) replayed = new Set(); store.set({ conn }); },
      onOpen: () => { void resync(); publishContext(null); },
      onMessage: (m: WsMessage) => {
        if (m.type === "context") {
          // a live session's Context view changed: the Context window applies it (useContextView)
          publishContext(m);
        } else if (m.type === "sessions") {
          dispatch({ t: "sessions", sessions: m.sessions });
          reconcile(store.get().sessions);
        } else if (m.type === "projects_changed") {
          if (Array.isArray(m.projects)) setProjects(m.projects);
          else refreshProjects();
        } else if (m.type === "resync") {
          live.flush();
          void resync();
          publishContext(null);
        } else {
          // An ended session nobody has open has no log here; its transcript loads when opened.
          const { logs, hist, sessions } = store.get();
          if (!logs[m.session] && hist[m.session] === undefined) {
            const row = sessions.find((x) => x.id === m.session);
            if (row && isEnded(row) && selected !== m.session) return;
          }
          live.push({ session: m.session, seq: m.seq, event: m.event });
        }
      },
    });
    return () => {
      mounted = false;
      offRetry();
      stopPoll();
      window.removeEventListener("focus", onShow);
      document.removeEventListener("visibilitychange", onShow);
      clearTimeout(agentsTry);
      stopMoney();
      unwatchMoney();
      live.cancel();
      if (liveQueue === live) liveQueue = null;
      sock.close();
    };
  };

  return { store, start };
}

// ---- React -------------------------------------------------------------------------------------------------------

const C = createContext<AppStore | null>(null);

function useAppStore(): AppStore {
  const s = useContext(C);
  if (!s) throw new Error("no store");
  return s;
}

/**
 * The whole state. The component is woken only when a field it read during its last render changes (`const { agents }
 * = useStore()` renders again for a new agents list, not for a streamed chunk).
 */
export function useStore(): Ctx {
  const s = useAppStore();
  const read = useRef(new Set<keyof Ctx>());
  // what was read during the render that is on screen; a render in progress records into a fresh set
  const reading = new Set<keyof Ctx>();
  const sub = useRef<((f: () => void) => () => void) | null>(null);
  if (!sub.current) {
    sub.current = (f) => s.subscribe((prev, next) => {
      for (const k of read.current) if (prev[k] !== next[k]) { f(); return; }
    });
  }
  const last = useRef<Ctx | null>(null);
  // the snapshot moves on only when a field this component reads has changed
  const get = () => {
    const cur = s.get();
    const l = last.current;
    if (l && l !== cur) {
      let moved = read.current.size === 0;
      for (const k of read.current) if (l[k] !== cur[k]) { moved = true; break; }
      if (!moved) return l;
    }
    last.current = cur;
    return cur;
  };
  const snap = useSyncExternalStore(sub.current, get);
  useEffect(() => { read.current = reading; });
  return new Proxy(snap, {
    get(_target, k) {
      reading.add(k as keyof Ctx);
      read.current.add(k as keyof Ctx);
      // From the newest state: the snapshot above may be an older one (kept while no field read so far changed), and a
      // field read for the first time in this render must not come from it.
      return (s.get() as unknown as Record<string | symbol, unknown>)[k];
    },
    ownKeys(target) {
      for (const k of Object.keys(target)) { reading.add(k as keyof Ctx); read.current.add(k as keyof Ctx); }
      return Reflect.ownKeys(target);
    },
  });
}

const isPlainObj = (x: unknown): x is Record<string, unknown> =>
  typeof x === "object" && x !== null && (x.constructor === Object || Object.getPrototypeOf(x) === null);

/** Shallow equality for primitives, arrays/tuples, and plain objects. */
export function shallowEqual<T>(a: T, b: T): boolean {
  if (Object.is(a, b)) return true;
  if (Array.isArray(a) && Array.isArray(b)) {
    if (a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) if (!Object.is(a[i], b[i])) return false;
    return true;
  }
  if (isPlainObj(a) && isPlainObj(b)) {
    const ka = Object.keys(a), kb = Object.keys(b);
    if (ka.length !== kb.length) return false;
    for (let i = 0; i < ka.length; i++) {
      const k = ka[i];
      if (!Object.prototype.hasOwnProperty.call(b, k) || !Object.is(a[k], b[k])) return false;
    }
    return true;
  }
  return false;
}

/**
 * `select(state)`, kept current: the component renders again only when it changes (compared with `equal`, `shallowEqual`
 * by default so primitives, tuples/arrays and plain objects keep stability when unrelated `logs[otherId]` or `hist`
 * updates arrive). `select` may be a new function on every render.
 */
export function useStoreSel<T>(select: (c: Ctx) => T, equal: (a: T, b: T) => boolean = shallowEqual): T {
  const s = useAppStore();
  const memo = useRef<{ snap: Ctx; sel: (c: Ctx) => T; val: T } | null>(null);
  const get = () => {
    const snap = s.get();
    const m = memo.current;
    if (m && m.snap === snap && m.sel === select) return m.val;
    const val = select(snap);
    if (m && equal(m.val, val)) {
      memo.current = { snap, sel: select, val: m.val };
      return m.val;
    }
    memo.current = { snap, sel: select, val };
    return val;
  };
  // React itself compares the new snapshot with the last one (and treats a throwing selector as "changed", so the error
  // surfaces in the component's render); a selector run here, in the store's notify loop, could break the other readers.
  const sub = useRef<((f: () => void) => () => void) | null>(null);
  if (!sub.current) sub.current = (f) => s.subscribe(() => f());
  return useSyncExternalStore(sub.current, get);
}

/**
 * The newest state, read on demand: for an event handler or a callback that needs `logs` (or anything else) only when it
 * runs. Stable for the life of the app and it never wakes the component, so a handler need not make the component read
 * (and re-render for) a field that changes with every streamed chunk.
 */
export function useStoreGet(): () => Ctx {
  return useAppStore().get;
}

/** The open permission requests of live sessions (see `inboxOf`): the component renders again only when the list changes, not for every streamed chunk. */
export function useInbox(): Req[] {
  return useStoreSel((c) => inboxOf(c.sessions, c.logs), sameReqs);
}

/** The store's own functions (stable for the life of the app): reading them never re-renders anything. */
export function useStoreActions(): Pick<Ctx, "say" | "refreshMoney" | "select" | "setProjects"> {
  const s = useAppStore();
  const { say, refreshMoney, select, setProjects } = s.get();
  const ref = useRef<Pick<Ctx, "say" | "refreshMoney" | "select" | "setProjects"> | null>(null);
  if (!ref.current || ref.current.say !== say || ref.current.refreshMoney !== refreshMoney || ref.current.select !== select || ref.current.setProjects !== setProjects) {
    ref.current = { say, refreshMoney, select, setProjects };
  }
  return ref.current;
}

/** Provide an existing store (the tests of the hooks above render against one built with `createAppStore`). */
export function StoreContext({ store, children }: { store: AppStore; children: ReactNode }) {
  return <C.Provider value={store}>{children}</C.Provider>;
}

export function StoreProvider({ children }: { children: ReactNode }) {
  const [app] = useState(createApp);
  useEffect(() => app.start(), [app]);
  return <C.Provider value={app.store}>{children}</C.Provider>;
}

/**
 * Fetch-once hook for the read-only screens. With a `key`, the answer goes through the shared query cache
 * (`api/query.ts`): the previous answer for that key is the first paint on a later visit (stale while revalidate),
 * a request for it already in flight is shared, and only the newest request may write it. `refreshing` is true while
 * that earlier answer is on screen and the new one is on its way.
 */
export function useAsync<T>(fn: () => Promise<T>, deps: unknown[], key?: string): { data: T | null; error: string | null; refreshing: boolean; reload: () => void } {
  const read = () => (key !== undefined ? queries.peek<T>(key) ?? null : null);
  const [data, setData] = useState<T | null>(read);
  const [error, setError] = useState<string | null>(null);
  const [fresh, setFresh] = useState(false);
  const [n, setN] = useState(0);
  const asked = useRef(0);
  const prevKey = useRef(key);
  const keyChanged = prevKey.current !== key;
  const curData = keyChanged ? read() : data;
  const curError = keyChanged ? null : error;
  const curFresh = keyChanged ? false : fresh;
  useEffect(() => {
    prevKey.current = key;
    let live = true;
    if (key !== undefined) setData(queries.peek<T>(key) ?? null);
    setFresh(false);
    // a reload always asks; a change of deps or mount shares a request already in flight
    const force = n !== asked.current;
    asked.current = n;
    const off = key !== undefined ? queries.subscribe(key, () => {
      if (!live) return;
      const v = queries.peek<T>(key);
      if (v !== undefined) { setData(v); setError(null); if (!queries.loading(key)) setFresh(true); }
    }) : undefined;
    (key !== undefined ? queries.fetch(key, fn, { force }) : fn()).then((d) => {
      // with a key, the cache's newest answer (a request another reader replaced settles as the newer one, see query.ts)
      if (live) { setData(key !== undefined ? queries.peek<T>(key) ?? d : d); setError(null); setFresh(true); }
    }).catch((e: Error) => live && setError(e.message));
    return () => { live = false; off?.(); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [...deps, n]);
  return { data: curData, error: curError, refreshing: curData !== null && !curFresh && curError === null, reload: () => setN((x) => x + 1) };
}
