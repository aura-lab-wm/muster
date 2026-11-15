import { describe, expect, it } from "vitest";
import { afterScroll, initialStick, nearBottom, scrolledByUser, showJump, type Metrics, type Stick } from "./stick";

const m = (top: number, height = 2000, client = 500): Metrics => ({ scrollHeight: height, scrollTop: top, clientHeight: client });
const BOTTOM = 1500; // 2000 - 500

describe("nearBottom", () => {
  it("is true within the slack of the end and false above it", () => {
    expect(nearBottom(m(BOTTOM))).toBe(true);
    expect(nearBottom(m(BOTTOM - 60))).toBe(true);
    expect(nearBottom(m(BOTTOM - 61))).toBe(false);
    expect(nearBottom(m(0, 300, 500))).toBe(true); // nothing to scroll
  });
});

describe("afterScroll", () => {
  const pinnedAt = (top: number): Stick => ({ pinned: true, top });

  it("starts following", () => {
    expect(initialStick().pinned).toBe(true);
  });

  it("our own scroll to the bottom keeps following", () => {
    expect(afterScroll(pinnedAt(1000), m(BOTTOM), { programmatic: true, byUser: false })).toEqual({ pinned: true, top: BOTTOM });
  });

  it("our own scroll still follows when the page grew by far more than the slack before its event arrived", () => {
    // we scrolled to 1500 of a 2000px page; by the time the event ran the page was 3000px: 1000px below the view
    expect(afterScroll(pinnedAt(1000), m(BOTTOM, 3000), { programmatic: true, byUser: false })).toEqual({ pinned: true, top: BOTTOM });
  });

  it("a reader's scroll up in the same frame as our own scroll wins", () => {
    expect(afterScroll(pinnedAt(BOTTOM), m(BOTTOM - 400), { programmatic: true, byUser: true }).pinned).toBe(false);
  });

  it("the reader scrolling up stops the following", () => {
    const r = afterScroll(pinnedAt(BOTTOM), m(BOTTOM - 300), { programmatic: false, byUser: true });
    expect(r).toEqual({ pinned: false, top: BOTTOM - 300 });
  });

  it("stays unpinned while the content grows and the reader holds still", () => {
    const away: Stick = { pinned: false, top: 900 };
    // content grew: same scrollTop, taller page; a layout event with no user input
    expect(afterScroll(away, m(900, 5000), { programmatic: false, byUser: false })).toEqual({ pinned: false, top: 900 });
  });

  it("scrolling down but not yet at the end stays unpinned", () => {
    const away: Stick = { pinned: false, top: 900 };
    expect(afterScroll(away, m(1100), { programmatic: false, byUser: true })).toEqual({ pinned: false, top: 1100 });
  });

  it("reaching the end again resumes the following", () => {
    const away: Stick = { pinned: false, top: 1200 };
    expect(afterScroll(away, m(BOTTOM - 10), { programmatic: false, byUser: true }).pinned).toBe(true);
  });

  it("an upward move with no user input (scroll anchoring, layout settling) does not unpin", () => {
    expect(afterScroll(pinnedAt(BOTTOM), m(BOTTOM - 200), { programmatic: false, byUser: false }).pinned).toBe(true);
  });

  it("a one pixel wobble is not a scroll up", () => {
    expect(afterScroll(pinnedAt(1000), m(999.5), { programmatic: false, byUser: true }).pinned).toBe(true);
  });
});

describe("showJump", () => {
  it("shows the button only while not following and there is something to jump to", () => {
    expect(showJump({ pinned: false, top: 10 }, true)).toBe(true);
    expect(showJump({ pinned: true, top: 10 }, true)).toBe(false);
    expect(showJump({ pinned: false, top: 10 }, false)).toBe(false);
  });
});

describe("scrolledByUser", () => {
  it("a wheel or key counts for a moment, then not", () => {
    expect(scrolledByUser(1000, 500, false)).toBe(true);
    expect(scrolledByUser(1400, 500, false)).toBe(false);
  });
  it("a held scrollbar drag keeps counting after a long pause, so dragging up still unpins", () => {
    const st: Stick = { pinned: true, top: BOTTOM };
    const byUser = scrolledByUser(10_000, 500, true); // pointer down 9.5 s ago, still held
    expect(byUser).toBe(true);
    expect(afterScroll(st, m(BOTTOM - 400), { programmatic: false, byUser }).pinned).toBe(false);
    // the old timestamp-only rule would have said "not the user" and left following on
    expect(afterScroll(st, m(BOTTOM - 400), { programmatic: false, byUser: scrolledByUser(10_000, 500, false) }).pinned).toBe(true);
  });
});
