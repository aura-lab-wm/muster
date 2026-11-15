// App store: bootstrap, the session list (WS "sessions" snapshots) and one reduced log per session.
// Events arrive over /ws; gaps and reconnects are repaired with GET /sessions/:id/events?since=.
import { createContext, useCallback, useContext, useEffect, useMemo, useReducer, useRef, useState, type ReactNode } from "react";
import { api, connectWs } from "../api/client";
import type { AgentInfo, Bootstrap, MoneyDoc, SeqEvent, SessionSummary, WsMessage } from "../api/types";
import { catchUpPages } from "./catchup";
import { initSession, reduceAll, reduceEvent, type SessionState } from "./events";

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
  | { t: "event"; session: string; ev: SeqEvent }
  | { t: "events"; session: string; evs: SeqEvent[] };

function reducer(st: State, a: Action): State {
  switch (a.t) {
    case "sessions":
      return { ...st, sessions: a.sessions };
    case "hist":
      return st.hist[a.session] === a.v ? st : { ...st, hist: { ...st.hist, [a.session]: a.v } };
    case "event": {
      const cur = st.logs[a.session] ?? initSession(a.session);
      if (a.ev.seq !== cur.lastSeq + 1) return st; // duplicate, or a gap that catchUp repairs
      return { ...st, logs: { ...st.logs, [a.session]: reduceEvent(cur, a.ev.event, a.ev.seq) } };
    }
    case "events": {
      const cur = st.logs[a.session] ?? initSession(a.session);
      const fresh = a.evs.filter((e) => e.seq > cur.lastSeq).sort((x, y) => x.seq - y.seq);
      if (!fresh.length && st.logs[a.session]) return st;
      return { ...st, logs: { ...st.logs, [a.session]: reduceAll(a.session, fresh, cur) } };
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
  money: MoneyDoc | null;
  toast: Toast | null;
  say: (text: string) => void;
  refreshMoney: () => void;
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
  const [money, setMoney] = useState<MoneyDoc | null>(null);
  const [toast, setToast] = useState<Toast | null>(null);
  const ref = useRef(st);
  ref.current = st;
  const inflight = useRef(new Set<string>());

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
      await catchUpPages(
        (since) => api.events(id, since),
        () => ref.current.logs[id]?.lastSeq ?? 0,
        (evs) => {
          dispatch({ t: "events", session: id, evs });
          ref.current = reducer(ref.current, { t: "events", session: id, evs });
        },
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

  const refreshMoney = useCallback(() => {
    api.money("today").then(setMoney).catch(() => undefined);
  }, []);

  const resync = useCallback(async () => {
    try {
      const list = await api.sessions();
      dispatch({ t: "sessions", sessions: list });
      list.forEach((s) => void catchUp(s.id));
    } catch {
      /* offline: the socket retries */
    }
  }, [catchUp]);

  useEffect(() => {
    api.bootstrap().then(setBoot).catch(() => undefined);
    api.agents().then(setAgents).catch(() => undefined);
    refreshMoney();
    const iv = setInterval(refreshMoney, 30_000);
    const sock = connectWs({
      onState: setConn,
      onOpen: () => void resync(),
      onMessage: (m: WsMessage) => {
        if (m.type === "sessions") {
          dispatch({ t: "sessions", sessions: m.sessions });
          m.sessions.forEach((s) => {
            const h = ref.current.hist[s.id];
            if (!ref.current.logs[s.id] && (!h || h === "error")) void catchUp(s.id);
          });
        } else if (m.type === "resync") {
          void resync();
        } else {
          const last = ref.current.logs[m.session]?.lastSeq ?? 0;
          if (m.seq === last + 1) {
            dispatch({ t: "event", session: m.session, ev: { seq: m.seq, event: m.event } });
            ref.current = reducer(ref.current, { t: "event", session: m.session, ev: { seq: m.seq, event: m.event } });
          } else if (m.seq > last + 1) void catchUp(m.session);
        }
      },
    });
    return () => {
      clearInterval(iv);
      sock.close();
    };
  }, [catchUp, resync, refreshMoney]);

  const value = useMemo<Ctx>(
    () => ({ boot, conn, sessions: st.sessions, logs: st.logs, hist: st.hist, agents, money, toast, say, refreshMoney }),
    [boot, conn, st, agents, money, toast, say, refreshMoney],
  );
  return <C.Provider value={value}>{children}</C.Provider>;
}

/** Fetch-once hook for the read-only screens. */
export function useAsync<T>(fn: () => Promise<T>, deps: unknown[]): { data: T | null; error: string | null; reload: () => void } {
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [n, setN] = useState(0);
  useEffect(() => {
    let live = true;
    fn().then((d) => live && (setData(d), setError(null))).catch((e: Error) => live && setError(e.message));
    return () => { live = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [...deps, n]);
  return { data, error, reload: () => setN((x) => x + 1) };
}
