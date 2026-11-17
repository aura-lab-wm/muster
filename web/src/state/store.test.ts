import { describe, expect, it } from "vitest";
import { queries } from "../api/query";
import { renderHook } from "../testing/renderHook";
import { createAppStore, reducer, useAsync, type SessionRow } from "./store";

const row = (id: string, extra: Partial<SessionRow> = {}): SessionRow => ({
  id, agent: "grok", build: "default", route: "grok-4.7", label: "Grok · grok-4.7 · xAI", billing: "plan", status: "idle", needs_you: false,
  context: { used: 1000, size: 200000 }, cost: { charged_usd: 0, est_usd: 0.01 }, started_at: "2026-11-16T10:00:00Z", turns: 3, ...extra,
});
const fresh = (rows: SessionRow[]) => JSON.parse(JSON.stringify(rows)) as SessionRow[];

describe("the session list in the store", () => {
  it("a re-read list equal to the one held changes nothing (no re-render of the screens that read it)", () => {
    const st = { sessions: [row("a"), row("b")], logs: {}, hist: {} };
    const next = reducer(st, { t: "sessions", sessions: fresh(st.sessions) });
    expect(next).toBe(st);
    expect(next.sessions).toBe(st.sessions);
  });
  it("only the row that changed is a new object", () => {
    const st = { sessions: [row("a"), row("b")], logs: {}, hist: {} };
    const list = fresh(st.sessions);
    list[1].status = "streaming";
    const next = reducer(st, { t: "sessions", sessions: list });
    expect(next.sessions).not.toBe(st.sessions);
    expect(next.sessions[0]).toBe(st.sessions[0]);
    expect(next.sessions[1]).not.toBe(st.sessions[1]);
    expect(next.sessions[1].status).toBe("streaming");
  });
  it("a new order, an added or a removed row is a new list", () => {
    const st = { sessions: [row("a"), row("b")], logs: {}, hist: {} };
    const swapped = reducer(st, { t: "sessions", sessions: fresh([st.sessions[1], st.sessions[0]]) });
    expect(swapped.sessions.map((s) => s.id)).toEqual(["b", "a"]);
    expect(swapped.sessions[0]).toBe(st.sessions[1]);
    expect(reducer(st, { t: "sessions", sessions: fresh([st.sessions[0]]) }).sessions).toHaveLength(1);
    expect(reducer(st, { t: "sessions", sessions: fresh([...st.sessions, row("c")]) }).sessions).toHaveLength(3);
  });
});

describe("the store outside React", () => {
  const blank = () => createAppStore({
    boot: null, conn: false, sessions: [], logs: {}, hist: {}, agents: [], agentsError: null, money: null, accounts: null, toast: null,
    say: () => undefined, refreshMoney: () => undefined, select: () => undefined,
  });
  it("tells its subscribers once per change, with the fields before and after", () => {
    const s = blank();
    const seen: string[] = [];
    s.subscribe((prev, next) => seen.push(`${prev.conn}->${next.conn}`));
    s.set({ conn: true });
    s.set({ conn: true }); // equal: nothing to tell
    s.set({ conn: false, agentsError: null });
    expect(seen).toEqual(["false->true", "true->false"]);
  });
  it("a field nobody changed keeps its identity, so a reader of it is not woken", () => {
    const s = blank();
    const sessions = s.get().sessions;
    let woken = 0;
    const off = s.subscribe((prev, next) => { if (prev.sessions !== next.sessions) woken++; });
    s.set({ toast: { id: 1, text: "hi" } });
    s.set({ money: null, conn: true });
    expect(s.get().sessions).toBe(sessions);
    expect(woken).toBe(0);
    off();
    s.set({ sessions: [] });
    expect(woken).toBe(0);
  });
});

describe("useAsync with a cache key", () => {
  const later = <T,>() => { let done: (v: T) => void = () => undefined; const p = new Promise<T>((r) => { done = r; }); return { p, done }; };
  it("shows the newest answer for the key, not the late answer of the older request another reader replaced", async () => {
    const key = "test:useAsync:race";
    const a = later<string>();
    const b = later<string>();
    const h = await renderHook(() => useAsync(() => a.p, [], key));
    void queries.fetch(key, () => b.p, { force: true }); // another screen asks again
    b.done("turn 2");
    a.done("turn 1");
    await h.settle();
    expect(queries.peek(key)).toBe("turn 2");
    expect(h.current().data).toBe("turn 2");
    h.unmount();
    queries.drop((k) => k === key);
  });
});
