import { describe, expect, it } from "vitest";
import { replayTargets, resyncTargets } from "./resync";

describe("what a resync replays", () => {
  const list = [
    { id: "run", status: "streaming" as const },
    { id: "open", status: "done" as const },
    { id: "old", status: "exited" as const },
    { id: "gone", status: "idle" as const },
  ];
  const held = (id: string) => id !== "gone";
  const ok = () => Promise.resolve(true);
  it("every running session with a held log, every time", () => {
    const done = new Set<string>();
    expect(resyncTargets(list, null, held, done)).toEqual(["run"]);
    expect(resyncTargets(list, null, held, done)).toEqual(["run"]);
  });
  it("the open ended session once, not on every 15 s poll (it was asked for 4 times a minute)", async () => {
    const done = new Set<string>();
    expect(resyncTargets(list, "open", held, done)).toEqual(["run", "open"]);
    await replayTargets(list, "open", held, done, ok);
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

describe("an ended session's replay counts only once it has caught up", () => {
  const list = [
    { id: "run", status: "streaming" as const },
    { id: "open", status: "done" as const },
  ];
  const held = () => true;
  it("choosing it to replay is not replaying it: until a replay succeeds, every resync asks again", () => {
    const done = new Set<string>();
    expect(resyncTargets(list, "open", held, done)).toEqual(["run", "open"]);
    // that replay failed (the server was down) or never ran (another read of the log was on its way): nothing recorded
    expect(resyncTargets(list, "open", held, done)).toEqual(["run", "open"]);
  });
  it("a failed replay (after a reconnect) leaves it eligible: the next poll asks again and then it is done", async () => {
    const done = new Set<string>();
    const asked: string[] = [];
    await replayTargets(list, "open", held, done, (id) => { asked.push(id); return Promise.reject(new Error("HTTP 502")); });
    expect(done.has("open")).toBe(false);
    await replayTargets(list, "open", held, done, (id) => { asked.push(id); return Promise.resolve(true); });
    expect(done.has("open")).toBe(true);
    await replayTargets(list, "open", held, done, (id) => { asked.push(id); return Promise.resolve(true); });
    expect(asked).toEqual(["run", "open", "run", "open", "run"]);
  });
  it("a replay that could not run (another read of that log was on its way) leaves it eligible", async () => {
    const done = new Set<string>();
    await replayTargets(list, "open", held, done, () => Promise.resolve(false));
    expect(done.has("open")).toBe(false);
    expect(resyncTargets(list, "open", held, done)).toEqual(["run", "open"]);
  });
  it("a running session is never recorded (it is replayed on every resync)", async () => {
    const done = new Set<string>();
    await replayTargets(list, null, held, done, () => Promise.resolve(true));
    expect([...done]).toEqual([]);
  });
  it("a replay that catches up after the socket dropped counts for the old connection, not the new one", async () => {
    let done = new Set<string>();
    let finish: (ok: boolean) => void = () => undefined;
    const running = replayTargets([list[1]], "open", held, done, () => new Promise<boolean>((r) => { finish = r; }));
    done = new Set<string>(); // the socket dropped: the store starts a new set
    finish(true);
    await running;
    expect(resyncTargets([list[1]], "open", held, done)).toEqual(["open"]);
  });
});
