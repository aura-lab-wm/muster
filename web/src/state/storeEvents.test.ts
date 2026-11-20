// Live events through the store against a fake server and socket: order, duplicates, gaps, and one change per frame.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SeqEvent } from "../api/types";

interface Handlers { onState: (c: boolean) => void; onOpen: () => void; onMessage: (m: unknown) => void }
const srv = vi.hoisted(() => ({
  sessions: [] as unknown[],
  log: {} as Record<string, { seq: number; event: unknown }[]>,
  fetched: [] as [string, number][],
  ws: null as Handlers | null,
}));

vi.mock("../api/client", () => {
  const never = () => new Promise(() => undefined);
  return {
    EVENTS_PAGE: 500,
    pollsHeld: () => false,
    onSocketBack: () => () => undefined,
    recoveryEpoch: () => 0,
    api: {
      sessions: () => Promise.resolve(srv.sessions),
      events: (id: string, since: number) => {
        srv.fetched.push([id, since]);
        const events = (srv.log[id] ?? []).filter((e) => e.seq > since);
        return Promise.resolve({ events, next: events.length ? events[events.length - 1].seq : since, live: true });
      },
      bootstrap: never, agents: never, money: never, accounts: never,
    },
    connectWs: (h: Handlers) => { srv.ws = h; return { close: () => undefined }; },
    onWsMessage: () => () => undefined,
    prefetchEvents: () => undefined,
  };
});

import { createApp } from "./store";

const row = (id: string) => ({
  id, agent: "claude", build: "default", route: "r", label: "L", billing: "plan", status: "streaming", needs_you: false,
  context: { used: 1, size: 2 }, cost: { charged_usd: 0, est_usd: 0 }, started_at: "2026-11-16T10:00:00Z", turns: 1,
});
const mk = (seq: number, e: Record<string, unknown>): SeqEvent => ({ seq, event: { t: seq, ...e } as unknown as SeqEvent["event"] });
const chunk = (seq: number, text: string) => mk(seq, { type: "chunk", role: "agent", text });
const start = (seq: number) => mk(seq, { type: "session_started", agent: "claude", build: "default", route: null, model_reported: null, agent_session_id: null, capabilities: null });
const settle = async () => { for (let i = 0; i < 10; i++) await new Promise((r) => setTimeout(r, 0)); };
/** The text of a session's open agent message. */
const textOf = (app: ReturnType<typeof createApp>, id: string) =>
  (app.store.get().logs[id]?.items ?? []).flatMap((i) => (i.k === "agent" ? [i.text] : [])).join("|");

describe("live events in the store", () => {
  const g = globalThis as Record<string, unknown>;
  const listeners = { addEventListener: () => undefined, removeEventListener: () => undefined };
  let frames: (() => void)[] = [];
  const frame = () => { const f = frames; frames = []; f.forEach((cb) => cb()); };
  let app: ReturnType<typeof createApp>;
  let stop: () => void;

  beforeEach(async () => {
    frames = [];
    g.window = { ...listeners };
    g.document = { visibilityState: "visible", ...listeners };
    g.requestAnimationFrame = (cb: () => void) => frames.push(cb);
    g.cancelAnimationFrame = () => undefined;
    srv.fetched = [];
    srv.sessions = [row("a"), row("b")];
    srv.log = { a: [start(1)], b: [start(1)] };
    app = createApp();
    stop = app.start();
    srv.ws!.onState(true);
    srv.ws!.onOpen();
    await settle();
    expect(app.store.get().logs.a?.lastSeq).toBe(1);
    expect(app.store.get().logs.b?.lastSeq).toBe(1);
  });
  afterEach(() => { stop(); for (const k of ["window", "document", "requestAnimationFrame", "cancelAnimationFrame"]) delete g[k]; });

  const send = (session: string, e: SeqEvent) => srv.ws!.onMessage({ type: "event", session, seq: e.seq, event: e.event });

  it("applies the events of one frame in order, once, however they were sent", () => {
    send("a", chunk(2, "x"));
    send("a", chunk(2, "x")); // a duplicate
    send("a", chunk(3, "y"));
    send("a", chunk(2, "x")); // a late duplicate
    send("a", chunk(4, "z"));
    frame();
    expect(textOf(app, "a")).toBe("xyz");
    expect(app.store.get().logs.a.lastSeq).toBe(4);
  });

  it("a gap is repaired from the server's log, and the events behind it are not applied twice", async () => {
    srv.log.a = [start(1), chunk(2, "x"), chunk(3, "y"), chunk(4, "z")];
    send("a", chunk(2, "x"));
    send("a", chunk(4, "z")); // 3 was missed
    send("a", chunk(5, "w")); // behind the gap: dropped, fetched with the rest
    srv.log.a.push(chunk(5, "w"));
    frame();
    await settle();
    expect(srv.fetched.filter(([id]) => id === "a").length).toBeGreaterThan(0);
    expect(textOf(app, "a")).toBe("xyzw");
    expect(app.store.get().logs.a.lastSeq).toBe(5);
    // the late live copies of what the catch-up brought are duplicates now
    send("a", chunk(4, "z"));
    send("a", chunk(5, "w"));
    frame();
    expect(textOf(app, "a")).toBe("xyzw");
  });

  it("an event that arrives before its predecessor waits for the repair instead of being applied out of order", async () => {
    srv.log.a = [start(1), chunk(2, "x"), chunk(3, "y")];
    send("a", chunk(3, "y"));
    frame();
    expect(app.store.get().logs.a.lastSeq).toBe(1);
    await settle();
    expect(textOf(app, "a")).toBe("xy");
    expect(app.store.get().logs.a.lastSeq).toBe(3);
  });

  it("two sessions streaming in one frame is one change for the subscribers", () => {
    let calls = 0;
    const off = app.store.subscribe(() => { calls++; });
    send("a", chunk(2, "a1"));
    send("b", chunk(2, "b1"));
    send("a", chunk(3, "a2"));
    frame();
    off();
    expect(calls).toBe(1);
    expect(textOf(app, "a")).toBe("a1a2");
    expect(textOf(app, "b")).toBe("b1");
  });

  it("a frame of only duplicates changes nothing and tells nobody", () => {
    send("a", chunk(2, "x"));
    frame();
    const before = app.store.get();
    let calls = 0;
    const off = app.store.subscribe(() => { calls++; });
    send("a", chunk(2, "x"));
    send("a", chunk(1, "s"));
    frame();
    off();
    expect(calls).toBe(0);
    expect(app.store.get()).toBe(before);
  });

  it("the other session's log keeps its identity while one streams", () => {
    send("a", chunk(2, "x"));
    frame();
    const b = app.store.get().logs.b;
    send("a", chunk(3, "y"));
    frame();
    expect(app.store.get().logs.b).toBe(b);
  });

  it("a resync message applies what is queued first, then reads the list again", async () => {
    send("a", chunk(2, "x"));
    srv.ws!.onMessage({ type: "resync" });
    expect(textOf(app, "a")).toBe("x"); // flushed at once, not at the next frame
    await settle();
    frame();
    expect(textOf(app, "a")).toBe("x");
  });
});
