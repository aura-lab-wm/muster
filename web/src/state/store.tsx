// App store: bootstrap, the session list (WS "sessions" snapshots) and one reduced log per session.
// Events arrive over /ws; gaps and reconnects are repaired with GET /sessions/:id/events?since=.
import { createContext, useCallback, useContext, useEffect, useMemo, useReducer, useRef, useState, type ReactNode } from "react";
import { api, connectWs } from "../api/client";
import { refreshMoneyDocs, watchMoneyDocs } from "../api/queries";
import { resyncTargets } from "../api/resync";
import { keepSame, queries, visibleInterval } from "../api/query";
import type { AccountsDoc, AgentInfo, Bootstrap, MoneyDoc, SeqEvent, SessionSummary, WsMessage } from "../api/types";
import { isEnded } from "../format";
import { pendingKeys, retireResolved } from "./answered";
import { catchUpPages } from "./catchup";
import { createCoalescer, evictAfterFlush, planBatch, type Coalescer, type Msg } from "./coalesce";
import { shareState } from "./share";
import { initSession, reduceAll, reduceEvent, type SessionState } from "./events";
import { limiter, MAX_FETCHES, planHistory, touchRecent } from "./history";
import { publishContext } from "./useContextView";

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
export type History = "loading" | "loaded" | "none" | "error";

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

function reducer(st: State, a: Action): State {
  switch (a.t) {
    case "sessions":
      return { ...st, sessions: a.sessions };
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

interface Ctx {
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
  toast: Toast | null;
  say: (text: string) => void;
  refreshMoney: () => void;
  /** The session the Sessions screen shows: its transcript is fetched when it is an ended one. */
  select: (id: string | null) => void;
}

const C = createContext<Ctx | null>(null);
export const useStore = (): Ctx => {
  const c = useContext(C);
  if (!c) throw new Error("no store");
  return c;
};

export function StoreProvider({ children }: { children: ReactNode }) {
  const [st, dispatch] = useReducer(reducer, { sessions: [], logs: {}, hist: {} });
  const [boot, setBoot] = useState<Bootstrap | null>(null);
  const [conn, setConn] = useState(false);
  const [agents, setAgents] = useState<AgentInfo[]>([]);
  const [agentsError, setAgentsError] = useState<string | null>(null);
  const [money, setMoney] = useState<MoneyDoc | null>(null);
  const [accounts, setAccounts] = useState<AccountsDoc | null>(null);
  const [toast, setToast] = useState<Toast | null>(null);
  const ref = useRef(st);
  ref.current = st;
  const inflight = useRef(new Set<string>());
  const selected = useRef<string | null>(null);
  /** Ended sessions replayed past their end since the socket last dropped. */
  const replayed = useRef(new Set<string>());
  const recent = useRef<string[]>([]);
  const fetchSlot = useRef(limiter(MAX_FETCHES));
  const liveQueue = useRef<Coalescer<Msg<SeqEvent["event"]>> | null>(null);

  const say = useCallback((text: string) => {
    const id = Date.now();
    setToast({ id, text });
    setTimeout(() => setToast((t) => (t && t.id === id ? null : t)), 4200);
  }, []);

  const catchUp = useCallback(async (id: string) => {
    if (inflight.current.has(id)) return;
    inflight.current.add(id);
    if (!ref.current.logs[id]) dispatch({ t: "hist", session: id, v: "loading" });
    try {
      // At most MAX_FETCHES transcripts are requested at a time.
      await fetchSlot.current(() =>
        catchUpPages(
          (since) => api.events(id, since),
          () => ref.current.logs[id]?.lastSeq ?? 0,
          (evs) => {
            dispatch({ t: "events", session: id, evs });
            ref.current = reducer(ref.current, { t: "events", session: id, evs });
          },
        ),
      );
      // Settled: there is a log now, or the server has no events for this session.
      dispatch({ t: "hist", session: id, v: ref.current.logs[id] ? "loaded" : "none" });
    } catch {
      /* the next reconnect or event retries */
      if (!ref.current.logs[id]) dispatch({ t: "hist", session: id, v: "error" });
    } finally {
      inflight.current.delete(id);
    }
  }, []);

  // through the shared cache: the Money screen opens on this answer, and its own reads reach the top bar
  const refreshMoney = useCallback(() => refreshMoneyDocs(setMoney, setAccounts), []);

  /**
   * Fetch the logs that are wanted and missing, drop the ones that are held and not wanted (see
   * `history.ts`): running sessions, the open one and the few opened before it.
   */
  const reconcile = useCallback(
    (list: SessionRow[]) => {
      const have = [
        ...Object.keys(ref.current.logs),
        ...Object.entries(ref.current.hist).filter(([, v]) => v !== "error").map(([id]) => id),
      ];
      const p = planHistory(list, selected.current, recent.current, have);
      // Events still queued for a log about to go (a session's exit) are applied first; see evictAfterFlush.
      evictAfterFlush(p.drop, () => liveQueue.current?.flush(), (ids) => {
        dispatch({ t: "drop", sessions: ids });
        ref.current = reducer(ref.current, { t: "drop", sessions: ids });
      });
      p.fetch.forEach((id) => void catchUp(id));
    },
    [catchUp],
  );

  const select = useCallback(
    (id: string | null) => {
      selected.current = id;
      recent.current = touchRecent(recent.current, id);
      reconcile(ref.current.sessions);
    },
    [reconcile],
  );

  const resync = useCallback(async () => {
    try {
      // a poll that brings the same list changes nothing on screen
      const list = keepSame(ref.current.sessions, await api.sessions());
      if (list !== ref.current.sessions) dispatch({ t: "sessions", sessions: list });
      reconcile(list);
      // A running or open session may have missed events while the socket was down (an ended one: once; see resync.ts).
      resyncTargets(list, selected.current, (id) => !!ref.current.logs[id], replayed.current).forEach((id) => void catchUp(id));
    } catch {
      /* offline: the socket retries */
    }
  }, [catchUp, reconcile]);

  // The socket only reports sessions this server starts, changes or ends. Sessions added or
  // removed outside it (an `aura run` in a terminal, an archived history) are picked up by
  // re-reading the list now and then and when the window comes back into view.
  useEffect(() => {
    // not while the window is hidden; a tick missed then runs when it shows (as does onShow)
    const stopPoll = visibleInterval(() => void resync(), SESSIONS_REFRESH_MS);
    const onShow = () => {
      if (document.visibilityState === "visible") void resync();
    };
    window.addEventListener("focus", onShow);
    document.addEventListener("visibilitychange", onShow);
    return () => {
      stopPoll();
      window.removeEventListener("focus", onShow);
      document.removeEventListener("visibilitychange", onShow);
    };
  }, [resync]);

  useEffect(() => {
    api.bootstrap().then(setBoot).catch(() => undefined);
    // The agents list feeds Start, Routes and every agent's name: a failed read is said, and asked again until it answers.
    let agentsTry: ReturnType<typeof setTimeout> | undefined;
    let mounted = true;
    const readAgents = (): Promise<void> => api.agents().then((a) => { setAgents(a); setAgentsError(null); }, (e: Error) => {
      if (!mounted) return;
      setAgentsError(e.message || "The agents list could not be read.");
      agentsTry = setTimeout(() => void readAgents(), 10_000);
    });
    void readAgents();
    refreshMoney();
    const stopMoney = visibleInterval(refreshMoney, 30_000);
    const unwatchMoney = watchMoneyDocs(setMoney, setAccounts);
    // Live events are applied once per animation frame, not once per socket message.
    const live = createCoalescer<Msg<SeqEvent["event"]>>((batch) => {
      const { apply, gaps } = planBatch((id) => ref.current.logs[id]?.lastSeq ?? 0, batch);
      apply.forEach((evs, session) => {
        dispatch({ t: "events", session, evs });
        ref.current = reducer(ref.current, { t: "events", session, evs });
      });
      gaps.forEach((id) => void catchUp(id));
    });
    liveQueue.current = live;
    const sock = connectWs({
      onState: (up) => { if (!up) replayed.current.clear(); setConn(up); },
      onOpen: () => { void resync(); publishContext(null); },
      onMessage: (m: WsMessage) => {
        if (m.type === "context") {
          // a live session's Context view changed: the Context window applies it (useContextView)
          publishContext(m);
        } else if (m.type === "sessions") {
          dispatch({ t: "sessions", sessions: m.sessions });
          reconcile(m.sessions as SessionRow[]);
        } else if (m.type === "resync") {
          live.flush();
          void resync();
          publishContext(null);
        } else {
          // An ended session nobody has open has no log here; its transcript loads when opened.
          if (!ref.current.logs[m.session] && ref.current.hist[m.session] === undefined) {
            const row = ref.current.sessions.find((x) => x.id === m.session);
            if (row && isEnded(row) && selected.current !== m.session) return;
          }
          live.push({ session: m.session, seq: m.seq, event: m.event });
        }
      },
    });
    return () => {
      mounted = false;
      clearTimeout(agentsTry);
      stopMoney();
      unwatchMoney();
      live.cancel();
      liveQueue.current = null;
      sock.close();
    };
  }, [catchUp, resync, reconcile, refreshMoney]);

  // An optimistically hidden request is retired as soon as its decision (or the session's end) leaves the logs.
  useEffect(() => { retireResolved(pendingKeys(st.logs)); }, [st.logs]);

  const value = useMemo<Ctx>(
    () => ({ boot, conn, sessions: st.sessions, logs: st.logs, hist: st.hist, agents, agentsError, money, accounts, toast, say, refreshMoney, select }),
    [boot, conn, st, agents, agentsError, money, accounts, toast, say, refreshMoney, select],
  );
  return <C.Provider value={value}>{children}</C.Provider>;
}

/**
 * Fetch-once hook for the read-only screens. With a `key`, the answer goes through the shared query cache
 * (`api/query.ts`): the previous answer for that key is the first paint on a later visit (stale while revalidate),
 * a request for it already in flight is shared, and only the newest request may write it. `refreshing` is true while
 * that earlier answer is on screen and the new one is on its way.
 */
export function useAsync<T>(fn: () => Promise<T>, deps: unknown[], key?: string): { data: T | null; error: string | null; refreshing: boolean; reload: () => void } {
  const [data, setData] = useState<T | null>(() => (key !== undefined ? queries.peek<T>(key) ?? null : null));
  const [error, setError] = useState<string | null>(null);
  const [fresh, setFresh] = useState(false);
  const [n, setN] = useState(0);
  const asked = useRef(0);
  useEffect(() => {
    let live = true;
    setFresh(false);
    // a reload always asks; a mount or a change of deps shares a request already in flight
    const force = n !== asked.current;
    asked.current = n;
    (key !== undefined ? queries.fetch(key, fn, { force }) : fn()).then((d) => {
      if (live) { setData(d); setError(null); setFresh(true); }
    }).catch((e: Error) => live && setError(e.message));
    return () => { live = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [...deps, n]);
  return { data, error, refreshing: data !== null && !fresh && error === null, reload: () => setN((x) => x + 1) };
}
