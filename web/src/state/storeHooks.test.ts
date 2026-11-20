// The store's hooks in real React (no DOM): who is woken by which change, and that a changed input is never answered
// with a stale value.
import { act, createElement, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import { queries } from "../api/query";
import type { AgentInfo } from "../api/types";
import { initSession } from "./events";
import { createAppStore, shallowEqual, shareAgents, StoreContext, useAsync, useInbox, useStoreActions, useStoreGet, useStoreSel } from "./store";

class FakeNode {
  nodeType = 1; nodeName = "DIV"; tagName = "DIV"; namespaceURI = "http://www.w3.org/1999/xhtml"; ownerDocument: unknown = null;
  addEventListener(): void {}
  removeEventListener(): void {}
}
const blank = () => createAppStore({
  boot: null, conn: false, sessions: [], logs: {}, hist: {}, agents: [], agentsError: null, money: null, accounts: null, toast: null,
  say: () => undefined, refreshMoney: () => undefined, select: () => undefined,
});

/** Render `use` under a provider of `store`; `renders` counts how often it ran. */
async function inStore<R>(store: ReturnType<typeof blank>, use: () => R) {
  const g = globalThis as Record<string, unknown>;
  const doc = Object.assign(new FakeNode(), { nodeType: 9, nodeName: "#document", documentElement: {}, activeElement: null });
  if (g.window === undefined) g.window = { event: undefined, HTMLIFrameElement: class {}, document: doc };
  if (g.document === undefined) g.document = doc;
  g.IS_REACT_ACT_ENVIRONMENT = true;
  const container = new FakeNode();
  container.ownerDocument = doc;
  let last: R | undefined;
  let renders = 0;
  const Probe = (): ReactNode => { last = use(); renders++; return null; };
  const root = createRoot(container as unknown as Element);
  const show = () => root.render(createElement(StoreContext, { store, children: createElement(Probe) }));
  await act(async () => { show(); });
  return {
    current: () => last as R,
    /** Render the probe again (its closure may read something that changed); `settle` lets effects and promises run. */
    rerender: () => act(async () => { show(); }),
    settle: () => act(async () => { for (let i = 0; i < 5; i++) await new Promise<void>((r) => setTimeout(r, 0)); }),
    renders: () => renders,
    change: (f: () => void) => act(async () => { f(); }),
    unmount: () => act(() => root.unmount()),
  };
}

const agent = (name: string, extra: Partial<AgentInfo> = {}) => ({ name, display: name, installed: true, ...extra }) as unknown as AgentInfo;

describe("shallowEqual", () => {
  it("compares primitives, arrays and plain objects one level deep, anything else by identity", () => {
    expect(shallowEqual(1, 1)).toBe(true);
    expect(shallowEqual(NaN, NaN)).toBe(true);
    expect(shallowEqual("a", "b")).toBe(false);
    expect(shallowEqual([1, 2], [1, 2])).toBe(true);
    expect(shallowEqual([1, 2], [1, 2, 3])).toBe(false);
    expect(shallowEqual([{}], [{}])).toBe(false);
    expect(shallowEqual({ a: 1, b: [] }, { a: 1, b: [] })).toBe(false); // the inner array is another object
    const inner: number[] = [];
    expect(shallowEqual({ a: 1, b: inner }, { a: 1, b: inner })).toBe(true);
    expect(shallowEqual({ a: 1 }, { a: 1, b: undefined })).toBe(false);
    expect(shallowEqual({ a: undefined }, { b: undefined })).toBe(false);
    expect(shallowEqual(new Date(1), new Date(1))).toBe(false);
    expect(shallowEqual(null, {})).toBe(false);
    expect(shallowEqual([], {})).toBe(false);
  });
});

describe("shareAgents", () => {
  it("keeps the held list when nothing changed, and the held entries that did not", () => {
    const prev = [agent("claude"), agent("codex")];
    expect(shareAgents(prev, JSON.parse(JSON.stringify(prev)))).toBe(prev);
    const next = shareAgents(prev, [agent("claude"), agent("codex", { installed: false })]);
    expect(next).not.toBe(prev);
    expect(next[0]).toBe(prev[0]);
    expect(next[1]).not.toBe(prev[1]);
    expect(next[1].installed).toBe(false);
  });
  it("a new order or length is a new list that still reuses equal entries", () => {
    const prev = [agent("claude"), agent("codex")];
    const swapped = shareAgents(prev, [agent("codex"), agent("claude")]);
    expect(swapped).not.toBe(prev);
    expect(swapped[0]).toBe(prev[1]);
    expect(swapped[1]).toBe(prev[0]);
    expect(shareAgents(prev, [agent("claude")])).not.toBe(prev);
    expect(shareAgents([], [agent("x")]).map((a) => a.name)).toEqual(["x"]);
  });
});

describe("useStoreSel", () => {
  it("renders again only when what it selects changes, and always with the newest value", async () => {
    const s = blank();
    const a = initSession("a");
    const b = initSession("b");
    s.set({ logs: { a, b } });
    const h = await inStore(s, () => useStoreSel((c) => c.logs.a));
    const base = h.renders();
    await h.change(() => s.set({ logs: { a, b: { ...b, lastSeq: 9 } } })); // the other log moved
    await h.change(() => s.set({ toast: { id: 1, text: "x" } }));
    expect(h.renders()).toBe(base);
    const a2 = { ...a, lastSeq: 4 };
    await h.change(() => s.set({ logs: { a: a2, b } }));
    expect(h.renders()).toBe(base + 1);
    expect(h.current()).toBe(a2);
    await h.unmount();
  });

  it("a tuple or object it builds is equal while its parts are, so it does not render for unrelated changes", async () => {
    const s = blank();
    const h = await inStore(s, () => useStoreSel((c) => [c.conn, c.agentsError] as const));
    const base = h.renders();
    await h.change(() => s.set({ toast: { id: 2, text: "y" } }));
    expect(h.renders()).toBe(base);
    await h.change(() => s.set({ conn: true }));
    expect(h.renders()).toBe(base + 1);
    expect(h.current()).toEqual([true, null]);
    await h.unmount();
  });

  it("honours its own equality, and a selector that changes between renders is applied", async () => {
    const s = blank();
    s.set({ sessions: [{ id: "x" }, { id: "y" }] as never });
    let which = "x";
    const h = await inStore(s, () => useStoreSel((c) => c.sessions.find((r) => r.id === which)?.id ?? null));
    expect(h.current()).toBe("x");
    which = "y";
    await h.change(() => s.set({ conn: true })); // a change that makes it render again with the new selector
    await h.change(() => s.set({ sessions: [{ id: "x" }, { id: "y" }, { id: "z" }] as never }));
    expect(h.current()).toBe("y");
    await h.unmount();
  });
});

describe("useStoreGet, useStoreActions and useInbox", () => {
  it("useStoreGet returns the newest state on demand and never wakes the component", async () => {
    const s = blank();
    const h = await inStore(s, () => useStoreGet());
    const get = h.current();
    const base = h.renders();
    await h.change(() => s.set({ conn: true, logs: { a: initSession("a") } }));
    expect(h.renders()).toBe(base);
    expect(get().conn).toBe(true);
    expect(Object.keys(get().logs)).toEqual(["a"]);
    expect(h.current()).toBe(get);
    await h.unmount();
  });

  it("useStoreActions gives the same object until one of the functions is replaced", async () => {
    const s = blank();
    const h = await inStore(s, () => useStoreActions());
    const first = h.current();
    await h.change(() => s.set({ conn: true }));
    expect(h.current()).toBe(first);
    await h.unmount();
  });

  it("useInbox renders for a request opened or answered, not for a streamed chunk", async () => {
    const s = blank();
    const st = (pending: { id: string; t: number }[]) => ({ ...initSession("a"), pending: pending.map((p) => ({ ...p, tool: "run", title: "t", options: [] })) });
    s.set({ sessions: [{ id: "a", needs_you: true }] as never, logs: { a: st([]) } });
    const h = await inStore(s, () => useInbox());
    const base = h.renders();
    await h.change(() => s.set({ logs: { a: { ...s.get().logs.a, lastSeq: 5 } } })); // a chunk: the pending list is the same
    expect(h.renders()).toBe(base);
    const log = st([{ id: "p1", t: 1 }]);
    await h.change(() => s.set({ logs: { a: log } }));
    expect(h.renders()).toBe(base + 1);
    expect(h.current().map((r) => r.perm.id)).toEqual(["p1"]);
    await h.change(() => s.set({ logs: { a: { ...log, lastSeq: 6 } } })); // unchanged pending object: same inbox
    expect(h.renders()).toBe(base + 1);
    await h.change(() => s.set({ logs: { a: st([]) } }));
    expect(h.current()).toEqual([]);
    await h.unmount();
  });
});

describe("useAsync when its key changes", () => {
  const keys = ["test:keyswitch:one", "test:keyswitch:two", "test:keyswitch:cold"];
  afterEach(() => queries.drop((k) => keys.includes(k)));

  it("never shows the old key's answer under the new key", async () => {
    queries.set(keys[0], "one");
    queries.set(keys[1], "two");
    let key = keys[0];
    const seen: (string | null)[] = [];
    const h = await inStore(blank(), () => {
      const r = useAsync(() => Promise.resolve(key === keys[0] ? "one" : "two"), [key], key);
      seen.push(r.data);
      return r;
    });
    await h.settle();
    expect(h.current().data).toBe("one");
    key = keys[1];
    seen.length = 0;
    await h.rerender();
    await h.settle();
    // from the first render after the change: the new key's held answer, never "one" again
    expect(seen.length).toBeGreaterThan(0);
    expect(seen.every((d) => d === "two")).toBe(true);
    await h.unmount();
  });

  it("a key with no held answer shows none (not the previous key's) until it arrives", async () => {
    queries.set(keys[0], "one");
    let key = keys[0];
    let release: (v: string) => void = () => undefined;
    const slow = new Promise<string>((r) => { release = r; });
    const seen: (string | null)[] = [];
    const h = await inStore(blank(), () => {
      const r = useAsync(() => (key === keys[0] ? Promise.resolve("one") : slow), [key], key);
      seen.push(r.data);
      return r;
    });
    await h.settle();
    expect(h.current().data).toBe("one");
    key = keys[2];
    seen.length = 0;
    await h.rerender();
    await h.settle();
    expect(seen.length).toBeGreaterThan(0);
    expect(seen.every((d) => d === null)).toBe(true);
    expect(h.current().refreshing).toBe(false);
    release("cold answer");
    await h.settle();
    expect(h.current().data).toBe("cold answer");
    await h.unmount();
  });

  it("follows another reader's newer answer for its key", async () => {
    queries.set(keys[0], "old");
    const h = await inStore(blank(), () => useAsync(() => Promise.resolve("old"), [], keys[0]));
    await h.settle();
    expect(h.current().data).toBe("old");
    await h.change(() => queries.set(keys[0], "newer"));
    await h.settle();
    expect(h.current().data).toBe("newer");
    await h.unmount();
  });
});
