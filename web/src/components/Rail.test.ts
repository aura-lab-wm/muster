import { describe, expect, it } from "vitest";
import { EARLIER_SHOWN, PHONE_MAX, drawerShown, earlierSessions, railState, returnsFocusToMenu } from "./Rail";

const row = (id: string, status: string, ended_at: string | null, started_at = "2026-11-19T10:00:00Z") => ({ id, status, ended_at, started_at }) as { id: string; status: never; ended_at: string | null; started_at: string };

describe("rail earlier sessions", () => {
  it("lists only ended sessions, newest end first, and a session without an end time last", () => {
    const rows = [
      row("live", "streaming", null),
      row("old", "done", "2026-11-18T09:00:00Z"),
      row("new", "exited", "2026-11-19T21:00:00Z"),
      row("noend", "done", null, "2026-11-19T22:00:00Z"),
      row("mid", "done", "2026-11-19T12:00:00Z"),
    ];
    expect(earlierSessions(rows).map((s) => s.id)).toEqual(["new", "mid", "old", "noend"]);
  });

  it("shows a bounded number before Show all", () => {
    expect(EARLIER_SHOWN).toBeGreaterThan(0);
    expect(EARLIER_SHOWN).toBeLessThanOrEqual(12);
  });

  it("keeps the live states unchanged", () => {
    expect(railState({ status: "streaming", needs_you: false } as never).cls).toBe("live");
    expect(railState({ status: "idle", needs_you: true } as never).cls).toBe("need");
  });
});

describe("the phone drawer", () => {
  it("exists only at phone width, so its scrim never covers a wide window", () => {
    expect(PHONE_MAX).toBe(900);
    expect(drawerShown(true, true)).toBe(true);
    expect(drawerShown(true, false)).toBe(false);
    expect(drawerShown(false, true)).toBe(false);
  });
  it("gives the focus back to the menu button when it closes, but not to a palette that is opening", () => {
    expect(returnsFocusToMenu(true, false, false)).toBe(true);
    expect(returnsFocusToMenu(true, false, true)).toBe(false);
    expect(returnsFocusToMenu(false, false, false)).toBe(false);
    expect(returnsFocusToMenu(false, true, false)).toBe(false);
    expect(returnsFocusToMenu(true, true, false)).toBe(false);
  });
});
