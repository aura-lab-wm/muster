import { describe, expect, it } from "vitest";
import { humanExit, stepStopped } from "./steps";

describe("a step left open when its session ended", () => {
  it("reads as stopped once the turn or session is over", () => {
    expect(stepStopped({ status: "running" }, true)).toBe(true);
    expect(stepStopped({ status: "pending" }, true)).toBe(true);
  });
  it("is still running while the session is live", () => {
    expect(stepStopped({ status: "running" }, false)).toBe(false);
  });
  it("keeps a finished or failed step as it was", () => {
    expect(stepStopped({ status: "completed" }, true)).toBe(false);
    expect(stepStopped({ status: "failed" }, true)).toBe(false);
  });
});

describe("saved exit errors read as words", () => {
  it("rewrites Rust debug statuses", () => {
    expect(humanExit("the agent exited during a turn (code Some(0), signal None)")).toBe("the agent exited during a turn (exit code 0)");
    expect(humanExit("exited (code None, signal Some(9))")).toBe("exited (stopped by signal 9)");
    expect(humanExit("exited (code None, signal None)")).toBe("exited (no exit status)");
  });
  it("leaves other text alone", () => {
    expect(humanExit("the agent exited during a turn (exit code 2)")).toBe("the agent exited during a turn (exit code 2)");
  });
});
