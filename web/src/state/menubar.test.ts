import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import type { AuraEvent } from "../api/types";
import { initSession, reduceEvent, type SessionState } from "./events";
import { inboxOf } from "./inbox";
import type { MoneyDoc } from "../api/types";
import { askParts, costWord, isCanonicalUuid, isStartFolder, menubarModel, oneLine, openHref, planMeter, popoverKey, quitHref, quitLabel, recentFolders, resetWord, shellKind, spendBreakdown, tokRateText } from "./menubar";
import type { SessionRow } from "./store";

const A = "0b7d6c1e-8a3f-4c52-9d10-1f2e3a4b5c6d";
const B = "7c1f0a52-3e44-4b0a-8f6e-0d2c9a1b7e10";
const C = "d3a9e0b4-5c21-4f77-a1b2-9e8d7c6b5a40";

const row = (id: string, o: Partial<SessionRow> = {}): SessionRow => ({
  id, agent: "grok", build: "default", route: "grok-4.7", label: "Grok · grok-4.7 · xAI plan", billing: "plan", status: "idle", needs_you: false,
  context: null, cost: null, started_at: "2026-11-15T10:00:00Z", turns: 1, title: `task ${id.slice(0, 2)}`, ...o,
});
const ask = (s: SessionState, id: string, t: number, options = ["allow_once", "reject_once"]): SessionState =>
  reduceEvent(s, { type: "permission_request", t, id, tool: "run", title: `rm ${id}`, options } as AuraEvent);

describe("menubar model", () => {
  const sessions = [
    row(A, { status: "waiting", needs_you: true, context: { used: 25_000, size: 100_000 } }),
    row(B, { status: "streaming", billing: "metered", context: { used: 90_000, size: 100_000 } }),
    row(C, { status: "done" }),
  ];
  const logs = { [A]: ask(ask(initSession(A), "p2", 200), "p1", 100), [B]: initSession(B), [C]: ask(initSession(C), "stale", 50) };
  const m = menubarModel(sessions, logs, (a) => (a === "grok" ? "Grok" : a));

  it("lists every open request of a live session, oldest first, and never an ended session's", () => {
    expect(m.requests.map((r) => r.request)).toEqual(["p1", "p2"]);
    expect(m.requests.every((r) => r.session === A)).toBe(true);
  });
  it("carries the agent, the session title and the request in code type", () => {
    const r = m.requests[0];
    expect(r).toMatchObject({ agent: "Grok", title: "task 0b", tool: "run", allowOnce: true });
    expect(r.target).toBe("rm p1");
    expect(r.reject).toEqual({ option: "reject_once", label: "Reject" });
  });
  it("offers Never allow only when Reject is not offered, and nothing when neither is", () => {
    const only = menubarModel([row(A, { needs_you: true, status: "waiting" })], { [A]: ask(initSession(A), "p", 1, ["allow_once", "reject_always"]) }, (a) => a);
    expect(only.requests[0].reject).toEqual({ option: "reject_always", label: "Never allow" });
    const none = menubarModel([row(A, { needs_you: true, status: "waiting" })], { [A]: ask(initSession(A), "p", 1, ["allow_always"]) }, (a) => a);
    expect(none.requests[0].allowOnce).toBe(false);
    expect(none.requests[0].reject).toBeNull();
  });
  it("lists the live sessions with their state, context and billing, and not the ended ones", () => {
    expect(m.live.map((l) => [l.id, l.state, l.attn])).toEqual([[A, "Needs you", true], [B, "Streaming", false]]);
    expect(m.live[0]).toMatchObject({ agent: "Grok", model: "grok-4.7", billing: "plan", ctx: 25 });
    expect(m.live[1].ctx).toBe(90);
  });
  it("is empty with nothing running", () => {
    const e = menubarModel([row(C, { status: "done" })], {}, (a) => a);
    expect(e).toMatchObject({ requests: [], live: [], quit: "Quit" });
    expect(e.recent.map((r) => r.id)).toEqual([C]);
  });
  it("names how many sessions Quit stops", () => {
    expect(quitLabel(0)).toBe("Quit");
    expect(quitLabel(1)).toBe("Quit (stops 1 session)");
    expect(quitLabel(2)).toBe("Quit (stops 2 sessions)");
    expect(m.quit).toBe("Quit (stops 2 sessions)");
  });
});

describe("where the popover's buttons go", () => {
  it("uses the exact shell paths in the desktop app", () => {
    expect(openHref("desktop")).toBe("/desktop/open");
    expect(openHref("desktop", { session: A })).toBe(`/desktop/open?session=${A}`);
    expect(openHref("desktop", { view: "start" })).toBe("/desktop/open?view=start");
    expect(quitHref("desktop")).toBe("/desktop/quit");
  });
  it("never puts a non-canonical id into a shell path", () => {
    expect(openHref("desktop", { session: A.toUpperCase() })).toBe("/desktop/open");
    expect(openHref("desktop", { session: "../x" })).toBe("/desktop/open");
    expect(isCanonicalUuid(A)).toBe(true);
    expect(isCanonicalUuid(`${A}&x=1`)).toBe(false);
  });
  it("uses the app's own routes in a browser, which has nothing to quit", () => {
    expect(openHref("browser")).toBe("/");
    expect(openHref("browser", { session: A })).toBe(`/#/sessions/${A}`);
    expect(openHref("browser", { view: "start" })).toBe("/#/start");
    expect(quitHref("browser")).toBeNull();
  });
  it("knows the desktop shell only by its fixed flag", () => {
    expect(shellKind({ __auraShell: "desktop" })).toBe("desktop");
    expect(shellKind({})).toBe("browser");
    expect(shellKind({ __auraShell: true })).toBe("browser");
  });
});

describe("menubarModel with the inbox given", () => {
  const sessions = [row(A, { status: "waiting", needs_you: true }), row(B, { status: "streaming" })];
  const logs = { [A]: ask(initSession(A), "p1", 100), [B]: initSession(B) };
  const display = (a: string) => a;

  it("is the same model as reading the requests from the logs", () => {
    const inbox = inboxOf(sessions, logs);
    expect(menubarModel(sessions, {}, display, inbox)).toEqual(menubarModel(sessions, logs, display));
  });
  it("follows the inbox it is given: an answered request is gone, a new one is there", () => {
    const one = inboxOf(sessions, logs);
    expect(menubarModel(sessions, {}, display, one).requests.map((r) => r.request)).toEqual(["p1"]);
    expect(menubarModel(sessions, {}, display, []).requests).toEqual([]);
    const more = inboxOf(sessions, { ...logs, [A]: ask(logs[A], "p2", 200) });
    expect(menubarModel(sessions, {}, display, more).requests.map((r) => r.request)).toEqual(["p1", "p2"]);
  });
});

describe("the request as a sentence", () => {
  it("reads the verb from the agent's tool name and keeps the target as its object", () => {
    expect(askParts("bash", "npm test")).toEqual({ verb: "run", what: "npm test" });
    expect(askParts("run", "cargo test -p aura")).toEqual({ verb: "run", what: "cargo test -p aura" });
    expect(askParts("Edit", "src/a.ts")).toEqual({ verb: "edit", what: "src/a.ts" });
    expect(askParts("read_file", "notes.md")).toEqual({ verb: "read", what: "notes.md" });
    expect(askParts("WebFetch", "https://x.test")).toEqual({ verb: "fetch", what: "https://x.test" });
    expect(askParts("grep", "TODO")).toEqual({ verb: "search", what: "TODO" });
  });
  it("names an unknown tool instead of guessing a verb", () => {
    expect(askParts("browser", "open x")).toEqual({ verb: "use browser", what: "open x" });
    expect(askParts("browser", "")).toEqual({ verb: "use browser", what: "" });
    expect(askParts("", "")).toEqual({ verb: "do something", what: "" });
  });
  it("shows a long or multi-line command on one line", () => {
    expect(oneLine("a\n  b\tc")).toBe("a b c");
    const long = oneLine("x".repeat(300));
    expect([...long]).toHaveLength(140);
    expect(long.endsWith("\u2026")).toBe(true);
  });
});

describe("the request card's data", () => {
  const sessions = [row(A, { status: "waiting", needs_you: true, cwd: "/Users/me/Projects/aura-ai", started_at: "2026-11-15T10:00:00Z" })];
  const m = menubarModel(sessions, { [A]: ask(initSession(A), "p1", 5000, ["allow_once", "allow_always", "reject_once"]) }, (a) => a, undefined, "/Users/me");
  it("carries the folder with the home folder as ~ and the time the agent asked", () => {
    expect(m.requests[0].folder).toBe("~/Projects/aura-ai");
    expect(m.requests[0].raisedMs).toBe(Date.parse("2026-11-15T10:00:00Z") + 5000);
    expect(m.requests[0]).toMatchObject({ verb: "run", what: "rm p1" });
  });
  it("offers Always only when the agent offers it", () => {
    expect(m.requests[0].always).toBe(true);
    const no = menubarModel(sessions, { [A]: ask(initSession(A), "p1", 1, ["allow_once", "reject_once"]) }, (a) => a);
    expect(no.requests[0].always).toBe(false);
    expect(no.requests[0].allowOnce).toBe(true);
  });
  it("leaves the folder out when the server did not send one", () => {
    const bare = menubarModel([row(A, { status: "waiting", needs_you: true })], { [A]: ask(initSession(A), "p1", 1) }, (a) => a);
    expect(bare.requests[0].folder).toBeNull();
    expect(bare.live[0].folder).toBeNull();
  });
});

describe("live rows", () => {
  it("carry the folder, the start time, the context in tokens and whether it streams", () => {
    const m = menubarModel([row(B, { status: "streaming", cwd: "/Users/me/Projects/x", context: { used: 214_000, size: 1_000_000 } }), row(A, { status: "idle" })], {}, (a) => a, [], "/Users/me");
    expect(m.live[0]).toMatchObject({ folder: "~/Projects/x", ctxUsed: 214_000, ctxSize: 1_000_000, ctx: 21.4, streaming: true, startMs: Date.parse("2026-11-15T10:00:00Z") });
    expect(m.live[1]).toMatchObject({ streaming: false, ctx: null, ctxUsed: null });
  });
  it("show no speed until the session has a turn with output", () => {
    expect(tokRateText(undefined)).toBe("");
    expect(tokRateText(initSession(A))).toBe("");
  });
});

describe("recent sessions and folders", () => {
  const ended = (id: string, o: Partial<SessionRow>) => row(id, { status: "done", ...o });
  const sessions = [
    ended("a", { ended_at: "2026-11-15T11:00:00Z", cwd: "/Users/me/Projects/aura-ai", started_at: "2026-11-15T10:00:00Z", cost: { charged_usd: 0.8, est_usd: 0.8 }, billing: "metered" }),
    ended("b", { ended_at: "2026-11-15T13:00:00Z", cwd: "/Users/me/Projects/aura-lab-wm", started_at: "2026-11-15T12:00:00Z", cost: { charged_usd: 0, est_usd: 3 }, billing: "plan" }),
    ended("c", { ended_at: "2026-11-14T09:00:00Z", cwd: "/Users/me/Projects/aura-ai", started_at: "2026-11-14T08:00:00Z", status: "error" }),
    ended("d", { ended_at: "2026-11-13T09:00:00Z", cwd: "/Users/me/Projects/old", started_at: "2026-11-13T08:00:00Z" }),
    ended("e", { ended_at: null, started_at: "2026-11-12T08:00:00Z" }),
  ];
  const m = menubarModel(sessions, {}, (a) => a, [], "/Users/me");
  it("lists the three latest ended sessions, newest first, with when they ended and how long they ran", () => {
    expect(m.recent.map((r) => r.id)).toEqual(["b", "a", "c"]);
    expect(m.recent[1]).toMatchObject({ endedAt: "2026-11-15T11:00:00Z", ranMin: 60, folder: "~/Projects/aura-ai" });
    expect(m.recent[2].failed).toBe(true);
  });
  it("says what a session cost only when the server knows", () => {
    expect(m.recent.map((r) => r.cost)).toEqual(["Plan", "$0.80", null]);
    expect(costWord({ billing: "free", cost: { charged_usd: 0, est_usd: 0 } })).toBe("Free");
    expect(costWord({ billing: "plan", cost: null })).toBeNull();
  });
  it("lists each folder once, most recently used first, three at most", () => {
    expect(m.folders.map((f) => [f.name, f.path])).toEqual([["aura-lab-wm", "~/Projects/aura-lab-wm"], ["aura-ai", "~/Projects/aura-ai"], ["old", "~/Projects/old"]]);
    expect(m.folders[0].cwd).toBe("/Users/me/Projects/aura-lab-wm");
    expect(recentFolders(sessions, "/Users/me", 2)).toHaveLength(2);
    expect(recentFolders([{ started_at: "2026-11-15T10:00:00Z" }, { cwd: "/x/", started_at: "2026-11-15T10:00:00Z" }])).toEqual([{ cwd: "/x", name: "x", path: "/x" }]);
  });
});

describe("the plan window under the header", () => {
  const NOW = Date.parse("2026-11-19T12:00:00Z");
  const day = 86_400_000;
  const win = (o: Partial<MoneyDoc["plan_windows"][number]>): MoneyDoc["plan_windows"][number] => ({ provider: "Anthropic", window: "week", used_pct: 62, resets_at: new Date(NOW + 3 * day).toISOString(), age_s: 40, account: { key: "k1", label: "Lab (Team)" }, ...o });
  const launch = { agent: "claude", build: "standard", provider: "anthropic", provider_label: "Anthropic", kind: "account", label: "Lab (Team)", account: { key: "k1", label: "Lab (Team)" }, source: "x", note: "" } as never;
  it("is the weekly use of the agent's plan with its reset", () => {
    const m = planMeter({ plan_windows: [win({ window: "5 hours", used_pct: 5 }), win({})] }, "claude", launch, NOW);
    expect(m).toEqual({ label: "Anthropic plan", pct: 62, stale: false, reset: `resets ${["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][new Date(NOW + 3 * day).getDay()]}`, note: null });
  });
  it("has no reset when the reading carries none, and is stale when old", () => {
    const m = planMeter({ plan_windows: [win({ resets_at: null, age_s: 3600 })] }, "claude", launch, NOW);
    expect(m).toMatchObject({ pct: 62, reset: null, stale: true });
  });
  it("is absent for an agent with no plan window, and says so for an account with no reading", () => {
    expect(planMeter({ plan_windows: [win({})] }, "qwen", undefined, NOW)).toBeNull();
    expect(planMeter(null, "claude", launch, NOW)).toBeNull();
    const other = planMeter({ plan_windows: [win({ account: { key: "k2", label: "Other" } })] }, "claude", launch, NOW);
    expect(other).toMatchObject({ pct: null, note: "not reported for Lab (Team)" });
  });
  it("words a reset by how far away it is", () => {
    const at = (ms: number) => new Date(NOW + ms);
    expect(resetWord(at(20 * 60_000), NOW)).toBe("resets in 20 min");
    expect(resetWord(at(3 * 3_600_000), NOW)).toBe("resets in 3 h");
    expect(resetWord(at(10 * day), NOW)).toMatch(/^resets Nov 29$/);
    expect(resetWord(at(-1000), NOW)).toBeNull();
    expect(resetWord(null, NOW)).toBeNull();
  });
});

describe("what was charged today", () => {
  const money = (by: Record<string, number>, total: number) => ({ charged: { total_usd: total, by_agent: by, by_provider: {}, by_billing: {} } });
  it("splits the total by agent, largest first", () => {
    expect(spendBreakdown(money({ qwen: 0.31, kimi: 0.49 }, 0.8), (a) => a.toUpperCase())).toEqual({ total: "$0.80", parts: [{ name: "KIMI", amount: "$0.49" }, { name: "QWEN", amount: "$0.31" }] });
  });
  it("is absent when nothing was charged", () => {
    expect(spendBreakdown(money({}, 0), (a) => a)).toBeNull();
    expect(spendBreakdown(null, (a) => a)).toBeNull();
  });
});

describe("the keyboard", () => {
  const key = (k: string, o: Partial<Parameters<typeof popoverKey>[0]> = {}) => popoverKey({ key: k, metaKey: true, ctrlKey: false, altKey: false, shiftKey: false, ...o });
  it("answers with Cmd-Enter, Cmd-Option-Enter and Cmd-Backspace", () => {
    expect(key("Enter")).toEqual({ t: "allow" });
    expect(key("Enter", { altKey: true })).toEqual({ t: "always" });
    expect(key("Backspace")).toEqual({ t: "reject" });
  });
  it("starts and opens with Cmd-T and Cmd-O, and starts in a recent folder with Cmd-1 to Cmd-9", () => {
    expect(key("t")).toEqual({ t: "new" });
    expect(key("O")).toEqual({ t: "open" });
    expect(key("1")).toEqual({ t: "folder", n: 1 });
    expect(key("3")).toEqual({ t: "folder", n: 3 });
    expect(key("0")).toBeNull();
  });
  it("leaves every other key alone, and Ctrl stands in for Cmd", () => {
    expect(key("Enter", { metaKey: false })).toBeNull();
    expect(key("Enter", { metaKey: false, ctrlKey: true })).toEqual({ t: "allow" });
    expect(key("Enter", { shiftKey: true })).toBeNull();
    expect(key("Backspace", { altKey: true })).toBeNull();
    expect(key("t", { altKey: true })).toBeNull();
    expect(key("a")).toBeNull();
  });
});

describe("start in a recent folder", () => {
  it("asks the desktop shell with the folder percent-encoded, and the browser with its own route", () => {
    expect(openHref("desktop", { view: "start", cwd: "/Users/me/my repo" })).toBe("/desktop/open?view=start&cwd=%2FUsers%2Fme%2Fmy%20repo");
    expect(openHref("browser", { view: "start", cwd: "/Users/me/my repo" })).toBe("/#/start?cwd=%2FUsers%2Fme%2Fmy%20repo");
  });
  it("encodes the characters encodeURIComponent leaves alone, so the shell sees only unreserved characters and escapes", () => {
    const href = openHref("desktop", { view: "start", cwd: "/Users/me/it's (a) *x*!" });
    expect(href.split("cwd=")[1]).toMatch(/^[A-Za-z0-9._~%-]+$/);
    expect(decodeURIComponent(href.split("cwd=")[1])).toBe("/Users/me/it's (a) *x*!");
  });
  it("falls back to the plain Start screen for a folder the shell would refuse", () => {
    for (const bad of ["relative/path", "/a/../b", "/a\nb", "", `/${"a".repeat(1000)}`]) {
      expect(openHref("desktop", { view: "start", cwd: bad })).toBe("/desktop/open?view=start");
      expect(openHref("browser", { view: "start", cwd: bad })).toBe("/#/start");
    }
    expect(isStartFolder("/Users/me")).toBe(true);
    expect(isStartFolder("/a/../b")).toBe(false);
  });
});

describe("isStartFolder agrees with the desktop shell's is_start_folder on the same cases", () => {
  const file = fileURLToPath(new URL("../../../apps/desktop/src/start_folder_cases.json", import.meta.url));
  const { cases } = JSON.parse(readFileSync(file, "utf8")) as { cases: { head: string; unit?: string; times?: number; ok: boolean }[] };
  it("reads the shared cases", () => expect(cases.length).toBeGreaterThan(20));
  it.each(cases.map((c) => [JSON.stringify(c.head + (c.unit ? `${c.unit}\u00d7${c.times}` : "")), c] as const))("%s", (_name, c) => {
    const path = c.head + (c.unit ?? "").repeat(c.times ?? 0);
    expect(isStartFolder(path)).toBe(c.ok);
  });
  it("counts UTF-8 bytes, not characters, and refuses a lone surrogate", () => {
    expect(isStartFolder(`/${"\u00e9".repeat(500)}`)).toBe(false);
    expect(isStartFolder("/a\ud800b")).toBe(false);
    expect(isStartFolder("/\ud83d\ude00")).toBe(true);
  });
});
