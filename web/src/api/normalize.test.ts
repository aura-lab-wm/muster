import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { initSession, reduceAll } from "../state/events";
import { normalizeEvents } from "./normalize";

// A real `/events` response from the Rust server (a fake ACP agent: prompt, permission, edit).
const real = JSON.parse(readFileSync(resolve(__dirname, "fixtures/events-real.json"), "utf8")) as { events: unknown[]; next: number };

describe("replaying a real /events response", () => {
  const evs = normalizeEvents(real.events);

  it("wraps every flat row as {seq, event} and loses none", () => {
    expect(evs).toHaveLength(real.events.length);
    expect(evs.every((e) => typeof e.seq === "number" && typeof e.event?.type === "string")).toBe(true);
    expect(evs.map((e) => e.seq)).toEqual(real.events.map((_, i) => i + 1));
    expect("seq" in (evs[0].event as object)).toBe(false);
  });

  it("reduces to a transcript with the You line, one turn and the permission decided", () => {
    const s = reduceAll("s", evs);
    expect(s.lastSeq).toBe(real.next);
    expect(s.turns).toHaveLength(1);
    expect(s.items.find((i) => i.k === "user")).toMatchObject({ text: "edit the file", steer: false });
    expect(s.decided).toEqual([expect.objectContaining({ option: "allow_once", by: "user" })]);
    expect(s.pending).toEqual([]);
    expect(s.open).toBeNull();
  });

  it("accepts the wrapped shape too, and skips junk rows", () => {
    const wrapped = normalizeEvents([{ seq: 1, event: { session: "s", t: 0, type: "chunk", role: "agent", text: "x" } }, null, 7, { type: "chunk" }]);
    expect(wrapped).toHaveLength(1);
    expect(wrapped[0].event.type).toBe("chunk");
  });
});

describe("a fresh page reload", () => {
  it("does not throw on the replay of an existing session", () => {
    const evs = normalizeEvents(real.events);
    expect(() => reduceAll("s", evs, initSession("s"))).not.toThrow();
  });
});
