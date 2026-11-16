import { describe, expect, it } from "vitest";
import doctor from "../../mock/fixtures/doctor.json";
import { agentUnavailable, chooseRoute } from "./Start";

describe("DSH is a normal, startable agent", () => {
  const d = (doctor as { agents: { name: string; start_allowed: boolean; ready?: boolean; guard?: unknown }[] }).agents.find((a) => a.name === "dsh")!;
  it("doctor shows it ready, with no launch guard", () => {
    expect(d.start_allowed).toBe(true);
    expect("guard" in d).toBe(false);
  });
  it("Start enables it", () => {
    expect(agentUnavailable({ installed: true }, d)).toBeNull();
  });
  it("an agent is unavailable only for a real reason, in plain words", () => {
    expect(agentUnavailable({ installed: false }, d)).toBe("Not installed");
    expect(agentUnavailable({ installed: true }, { start_allowed: false })).toBe("No headless command found");
  });
  it("no screen text says blocked-by-banned", () => {
    expect(JSON.stringify(d).toLowerCase()).not.toMatch(/banned|blocked|guard/);
    expect((doctor as { summary: { start_refused: string[] } }).summary.start_refused).toEqual([]);
  });
});

describe("an agent with only its default route can start", () => {
  const dflt = { id: "default", health: "ok", disabled: null, limit: null };
  it("Start picks the default route with nothing chosen", () => {
    expect(chooseRoute(null, [dflt])).toBe(dflt);
  });
  it("a down or limited route is not picked", () => {
    expect(chooseRoute(null, [{ ...dflt, health: "down" }])).toBeNull();
    expect(chooseRoute(null, [{ ...dflt, limit: { window: "5-hour" } }])).toBeNull();
  });
});
