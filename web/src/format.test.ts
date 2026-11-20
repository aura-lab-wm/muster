import { describe, expect, it } from "vitest";
import { ageOf, agoMin, durationMin, liveCount, minutesBetween, resetDate, sessionHeadline, startAgainHref, messageText } from "./format";

describe("resetDate", () => {
  it("reads a number as epoch seconds, like the Money screen", () => {
    const d = resetDate(1795147200);
    expect(d?.toISOString()).toBe("2026-11-20T04:00:00.000Z");
    expect(d!.getFullYear()).toBe(2026); // not January 1970
  });
  it("reads an ISO string, milliseconds, and refuses nonsense", () => {
    expect(resetDate("2026-11-20T04:00:00Z")?.getTime()).toBe(1795147200_000);
    expect(resetDate(1795147200_000)?.getTime()).toBe(1795147200_000);
    expect(resetDate(null)).toBeNull();
    expect(resetDate("not a date")).toBeNull();
  });
});

describe("durations and ages", () => {
  it("writes minutes in words", () => {
    expect(durationMin(0)).toBe("<1 min");
    expect(durationMin(3)).toBe("3 min");
    expect(durationMin(59)).toBe("59 min");
    expect(durationMin(60)).toBe("1 h");
    expect(durationMin(445)).toBe("7 h 25 min");
    expect(durationMin(2879)).toBe("47 h 59 min");
    expect(durationMin(3000)).toBe("2 d 2 h");
    expect(durationMin(2880)).toBe("2 d");
  });
  it("writes an age as the largest sensible unit", () => {
    expect(agoMin(0.2)).toBe("just now");
    expect(agoMin(12)).toBe("12 min ago");
    expect(agoMin(445)).toBe("7 h ago");
    expect(agoMin(4000)).toBe("3 d ago");
    const now = Date.parse("2026-11-14T12:00:00Z");
    expect(ageOf("2026-11-14T04:35:00Z", now)).toBe("7 h ago");
    expect(ageOf(null, now)).toBe("");
    expect(ageOf("garbage", now)).toBe("");
  });
  it("measures a span between two times", () => {
    expect(minutesBetween("2026-11-14T10:00:00Z", "2026-11-14T10:03:20Z")).toBe(3);
    expect(minutesBetween("2026-11-14T10:00:00Z", null)).toBeNull();
  });
});

describe("the session headline", () => {
  const now = Date.parse("2026-11-14T12:00:00Z");
  const base = { started_at: "2026-11-14T04:30:00Z", ended_at: "2026-11-14T04:33:00Z" };
  it("says an ended session ended, how long ago, and how long it ran", () => {
    expect(sessionHeadline({ ...base, status: "done" }, 1, now)).toBe("Ended 7 h ago · 1 turn · Ran 3 min");
    expect(sessionHeadline({ ...base, status: "exited" }, 2, now)).toBe("Ended 7 h ago · 2 turns · Ran 3 min");
    expect(sessionHeadline({ ...base, status: "error" }, 1, now)).toBe("Ended with an error 7 h ago · 1 turn · Ran 3 min");
  });
  it("never shows the raw minutes since start for an ended session", () => {
    expect(sessionHeadline({ ...base, status: "done" }, 1, now)).not.toMatch(/445/);
  });
  it("keeps a live session's state", () => {
    expect(sessionHeadline({ started_at: "2026-11-14T11:55:00Z", status: "streaming" }, 1, now)).toBe("Streaming · turn 01 · 5 min");
    expect(sessionHeadline({ started_at: "2026-11-14T04:35:00Z", status: "idle" }, 3, now)).toBe("Idle · turn 03 · 7 h 25 min");
  });
  it("copes with an ended session that has no end time", () => {
    expect(sessionHeadline({ started_at: base.started_at, status: "exited" }, 0, now)).toBe("Ended · 0 turns");
  });
});

describe("the Start again link", () => {
  it("carries agent, build, route and folder, encoded", () => {
    expect(startAgainHref({ agent: "claude", build: "default", route: "haiku-5.5", cwd: "/Users/a b/proj" })).toBe(
      "#/start?agent=claude&build=default&route=haiku-5.5&cwd=%2FUsers%2Fa%20b%2Fproj",
    );
  });
  it("leaves the route out for the default one", () => {
    expect(startAgainHref({ agent: "grok", build: "x", route: "default", cwd: null })).toBe("#/start?agent=grok&build=x");
  });
});

describe("liveCount", () => {
  it("counts idle sessions as live, not only streaming or waiting", () => {
    expect(liveCount([{ status: "idle" }, { status: "waiting" }, { status: "streaming" }, { status: "done" }])).toBe(3);
  });
});

describe("messageText", () => {
  const old = (t: string) => t.replace(/^(?:[ \t]*\r?\n)+/, "").replace(/\s+$/, "");
  it("drops the whitespace a message ends with, whatever it is", () => {
    expect(messageText("hello  ")).toBe("hello");
    expect(messageText("hello\n\n")).toBe("hello");
    expect(messageText("hello \t\r\n \n")).toBe("hello");
    expect(messageText("hello\u00a0\u2003")).toBe("hello");
  });
  it("is empty for an all-whitespace or empty string", () => {
    expect(messageText("")).toBe("");
    expect(messageText(" \t\n  ")).toBe("");
    expect(messageText("\n\n\n")).toBe("");
  });
  it("keeps the first line's indentation and everything inside, and drops leading blank lines", () => {
    expect(messageText("\n\n  indented\n\n  more  \n")).toBe("  indented\n\n  more");
    expect(messageText("a   b\n\n\nc")).toBe("a   b\n\n\nc");
  });
  it("gives what the regex version gave, on text with many inner whitespace runs", () => {
    const cases = ["", "x", " x ", "\n \nx\n", "a b  c\t\td \n", "   ", "\u2028x\u2029", "a\n".repeat(500), "word ".repeat(2000) + "  \n"];
    for (const c of cases) expect(messageText(c)).toBe(old(c));
  });
});
