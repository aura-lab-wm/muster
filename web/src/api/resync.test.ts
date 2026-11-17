import { describe, expect, it } from "vitest";
import { resyncTargets } from "./resync";

describe("what a resync replays", () => {
  const list = [
    { id: "run", status: "streaming" as const },
    { id: "open", status: "done" as const },
    { id: "old", status: "exited" as const },
    { id: "gone", status: "idle" as const },
  ];
  const held = (id: string) => id !== "gone";
  it("every running session with a held log, every time", () => {
    const done = new Set<string>();
    expect(resyncTargets(list, null, held, done)).toEqual(["run"]);
    expect(resyncTargets(list, null, held, done)).toEqual(["run"]);
  });
  it("the open ended session once, not on every 15 s poll (it was asked for 4 times a minute)", () => {
    const done = new Set<string>();
    expect(resyncTargets(list, "open", held, done)).toEqual(["run", "open"]);
    expect(resyncTargets(list, "open", held, done)).toEqual(["run"]);
    expect(resyncTargets(list, "open", held, done)).toEqual(["run"]);
  });
  it("once more after the socket dropped (the caller clears the set)", () => {
    const done = new Set<string>(["open"]);
    done.clear();
    expect(resyncTargets(list, "open", held, done)).toEqual(["run", "open"]);
  });
  it("a session that runs again under the same id is replayed again once it ends", () => {
    const done = new Set<string>(["open"]);
    resyncTargets([{ id: "open", status: "streaming" }], "open", held, done);
    expect(resyncTargets([{ id: "open", status: "done" }], "open", held, done)).toEqual(["open"]);
  });
});
