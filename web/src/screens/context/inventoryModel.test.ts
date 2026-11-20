import { describe, expect, it } from "vitest";
import type { ContextItemDoc, ContextView } from "../../api/types";
import codex from "../../fixtures/context-codex-sample.json";
import { filteredRows, groups, inventoryRows, rowStats, snapshotCount } from "./inventoryModel";

const view = codex as unknown as ContextView;
const skills = groups[0];
type List = Extract<ContextItemDoc, { kind: "skills" | "agents" | "commands" }>;

const inventory: List = {
  kind: "skills", listed: true, list_origin: "agent", count_origin: "agent",
  count: { count: 311, tokens: 6 }, change: { ok: false },
  items: Array.from({ length: 311 }, (_, i) => ({
    name: `skill-${i}`, source: "user", path: `~/skills/${i}/SKILL.md`,
    loaded: i === 309 ? true : i === 308 ? false : null,
    tokens: i === 309 ? 6 : null, tokens_estimated: i === 309,
  })),
};

describe("latest context inventory", () => {
  it("searches the complete inventory and uses only explicit load states", () => {
    const rows = inventoryRows(view, skills, inventory);
    expect(filteredRows(rows, "  /310/sKill.md ").map((r) => r.name)).toEqual(["skill-310"]);
    expect(filteredRows(rows, "USER", true).map((r) => r.name)).toEqual(["skill-309"]);
    expect(rows[308]).toMatchObject({ loaded: false, value: null });
    expect(rows[309]).toMatchObject({ loaded: true, value: 6, estimatedListing: true });
    expect(rows[310]).toMatchObject({ loaded: undefined, value: null });
    expect(filteredRows(inventoryRows(view, skills, { ...inventory, list_origin: "aura" }), "", true)).toEqual([]);
  });

  it("uses complete memory paths for identically named files", () => {
    const withMemory = { ...view, latest: { ...view.latest!, memory_files: [
      { path: "~/AGENTS.md", kind: "User", tokens: 5 }, { path: "AGENTS.md", kind: "Project", tokens: 3 },
    ] } };
    const files = inventoryRows(withMemory, groups[1], null);
    expect(files.map((r) => r.lookup)).toEqual(["~/AGENTS.md", "AGENTS.md"]);
    expect(files[0].key).not.toBe(files[1].key);
  });

  it("keeps missing server lists and tool counts distinct from reported empty lists", () => {
    const empty = { ...view, latest: { ...view.latest!, mcp: { ...view.latest!.mcp, servers: [] } } };
    expect(snapshotCount({ ...empty, origins: { mcp: "none" } }, "mcp")).toBeNull();
    expect(snapshotCount({ ...empty, origins: { mcp: "agent" } }, "mcp")).toBe(0);
    expect(inventoryRows(view, groups[2], null)[0]).toMatchObject({ source: "configured", value: null });
  });

  it("searches name, path and source after the cached text was built, and follows a changed list", () => {
    const rows = inventoryRows(view, skills, inventory);
    // a second pass reads the cached text: same answers
    for (let pass = 0; pass < 2; pass++) {
      expect(filteredRows(rows, "SKILL-30").map((r) => r.name)).toEqual(["skill-30", "skill-300", "skill-301", "skill-302", "skill-303", "skill-304", "skill-305", "skill-306", "skill-307", "skill-308", "skill-309"]);
      expect(filteredRows(rows, "~/skills/12/").map((r) => r.name)).toEqual(["skill-12"]);
      expect(filteredRows(rows, "zzz")).toEqual([]);
    }
    // a refreshed list is new rows, never the old cached text
    const renamed = inventoryRows(view, skills, { ...inventory, items: inventory.items.map((i) => ({ ...i, name: i.name.replace("skill", "tool") })) });
    expect(filteredRows(renamed, "skill-30").map((r) => r.name)).toEqual([]);
    expect(filteredRows(renamed, "tool-309").map((r) => r.name)).toEqual(["tool-309"]);
  });

  it("does not match a query across the name, the path and the source", () => {
    const rows = inventoryRows(view, skills, { ...inventory, items: [{ name: "ab", source: "cd", path: "ef" }] });
    expect(filteredRows(rows, "abcd")).toEqual([]);
    expect(filteredRows(rows, "ab cd")).toEqual([]);
    expect(filteredRows(rows, "cd")).toHaveLength(1);
  });

  it("counts the list once for the card: largest, loaded, load status, estimates and repeated lookups", () => {
    const rows = inventoryRows(view, skills, inventory);
    const stats = rowStats(rows);
    expect(stats).toMatchObject({ largest: 6, loaded: 1, hasLoadStatus: true, estimatedListing: true });
    expect(stats.lookups.get("skill-3")).toBe(1);
    const dup = rowStats(inventoryRows(view, skills, { ...inventory, items: [{ name: "a", source: "x" }, { name: "a", source: "y" }] }));
    expect(dup.lookups.get("a")).toBe(2);
    expect(dup).toMatchObject({ largest: 0, loaded: 0, hasLoadStatus: false, estimatedListing: false });
  });
});
