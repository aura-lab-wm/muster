import { describe, expect, it } from "vitest";
import type { MusterEvent } from "../api/types";
import { reduceAll } from "./events";
import { composerMode, userLabel } from "./steer";

describe("steering is offered only where the agent can steer", () => {
  it("idle: a plain send", () => {
    expect(composerMode(false, true)).toEqual({ steer: false, placeholder: "Message the agent", send: "Send" });
    expect(composerMode(false, false).steer).toBe(false);
  });
  it("Codex (native steer): Steer now, beside Queue", () => {
    const m = composerMode(true, true);
    expect(m.steer).toBe(true);
    expect(m.placeholder).toMatch(/steer now/);
  });
  it("Claude Code, ACP agents, or an unknown session: no Steer now, and the message is said to be queued", () => {
    for (const native of [false, undefined]) {
      const m = composerMode(true, native);
      expect(m.steer).toBe(false);
      expect(m.send).toBe("Queue");
      expect(m.placeholder).not.toMatch(/steer/i);
      expect(m.placeholder).toMatch(/when the turn ends/);
    }
  });
});

describe("a steer that had to wait is labelled queued", () => {
  const ev = (e: Record<string, unknown>, t: number) => ({ session: "s", t, ...e }) as MusterEvent;
  it("keeps Steer for a native steer and says Queued for one that waited for the turn to end", () => {
    const log = reduceAll("s", [
      ev({ type: "user_prompt", text: "go", steer: false }, 1),
      ev({ type: "user_prompt", text: "nudge", steer: true }, 2),
      ev({ type: "turn_end", stop_reason: "end_turn", duration_ms: 2 }, 3),
      ev({ type: "user_prompt", text: "later", steer: true, queued: true }, 4),
    ].map((event, i) => ({ seq: i + 1, event })));
    const users = log.items.filter((i) => i.k === "user");
    expect(users.map((u) => (u.k === "user" ? userLabel(u) : null))).toEqual(["You", "Steer", "Queued"]);
    expect(log.turns).toHaveLength(2);
  });
});
