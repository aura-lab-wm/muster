// The store's resync against a fake server and socket: the open ended session's replay after a reconnect fails, and the
// next resync (the 15 s poll, a focus, the server's `resync`) asks again, so the session's final events are not lost.
import { afterEach, describe, expect, it, vi } from "vitest";
import type { SeqEvent } from "../api/types";

interface Handlers { onState: (c: boolean) => void; onOpen: () => void; onMessage: (m: unknown) => void }
const srv = vi.hoisted(() => ({
  sessions: [] as unknown[],
  log: [] as { seq: number; event: unknown }[],
  down: false,
  calls: 0,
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
      events: (_id: string, since: number) => {
        srv.calls++;
        if (srv.down) return Promise.reject(new Error("HTTP 502"));
        const events = srv.log.filter((e) => e.seq > since);
        return Promise.resolve({ events, next: events.length ? events[events.length - 1].seq : since, live: false });
      },
      bootstrap: never, agents: never, money: never, accounts: never,
    },
    connectWs: (h: Handlers) => { srv.ws = h; return { close: () => undefined }; },
    onWsMessage: () => () => undefined,
    prefetchEvents: () => undefined,
  };
});

import { createApp } from "./store";

const ev = (seq: number, e: Record<string, unknown>): SeqEvent => ({ seq, event: { t: seq, ...e } as unknown as SeqEvent["event"] });
const settle = async () => { for (let i = 0; i < 10; i++) await new Promise((r) => setTimeout(r, 0)); };

describe("the store's resync of the open ended session", () => {
  const g = globalThis as Record<string, unknown>;
  const listeners = { addEventListener: () => undefined, removeEventListener: () => undefined };
  afterEach(() => { delete g.window; delete g.document; });
  it("a replay that failed after a reconnect is asked for again by the next resync, until it has caught up", async () => {
    g.window = { ...listeners };
    g.document = { visibilityState: "visible", ...listeners };
    srv.sessions = [{
      id: "s1", agent: "grok", build: "default", route: "grok-4.7", label: "Grok", billing: "plan", status: "done", needs_you: false,
      context: { used: 1000, size: 200000 }, cost: { charged_usd: 0, est_usd: 0 }, started_at: "2026-11-16T10:00:00Z", turns: 1,
    }];
    srv.log = [
      ev(1, { type: "session_started", agent: "grok", build: "default", route: null, model_reported: null, agent_session_id: null, capabilities: null }),
      ev(2, { type: "chunk", role: "agent", text: "ok" }),
    ];
    const app = createApp();
    const stop = app.start();
    srv.ws!.onState(true);
    srv.ws!.onOpen();
    app.store.get().select("s1"); // the operator opens it: its transcript is read
    await settle();
    const seq = () => app.store.get().logs.s1?.lastSeq;
    expect(seq()).toBe(2);
    // the socket drops; the turn's end and the exit are written meanwhile; the reconnect's replay fails
    srv.ws!.onState(false);
    srv.log.push(ev(3, { type: "turn_end", stop_reason: "end_turn", duration_ms: 5 }), ev(4, { type: "exited", code: 0, signal: null }));
    srv.down = true;
    srv.ws!.onState(true);
    srv.ws!.onOpen();
    await settle();
    expect(seq()).toBe(2);
    // the server is back: the next resync replays it
    srv.down = false;
    srv.ws!.onMessage({ type: "resync" });
    await settle();
    expect(seq()).toBe(4);
    // caught up: later resyncs do not ask for it again
    const calls = srv.calls;
    srv.ws!.onMessage({ type: "resync" });
    await settle();
    expect(srv.calls).toBe(calls);
    stop();
  });
});
