import type { ContextItemDoc, ContextView } from "../../api/types";

export const groups = [
  { key: "skills", label: "Skills", singular: "Skill", detail: "skill" },
  { key: "memory", label: "Memory", singular: "Instruction file", detail: "memory" },
  { key: "mcp", label: "MCP servers", singular: "MCP server", detail: "mcp" },
  { key: "commands", label: "Commands", singular: "Command", detail: "command" },
  { key: "agents", label: "Custom agents", singular: "Custom agent", detail: "agent" },
] as const;
export type Group = (typeof groups)[number];
type ListDoc = Extract<ContextItemDoc, { kind: "skills" | "agents" | "commands" }>;
export type Origin = "aura" | "agent" | "none" | undefined;

export interface InventoryRow {
  key: string;
  lookup: string;
  name: string;
  path?: string;
  source: string;
  loaded?: boolean;
  estimatedListing?: boolean;
  value: number | null;
}

export function snapshotCount(view: ContextView | null, key: Group["key"]): number | null {
  const latest = view?.latest;
  if (!view?.supported || !latest || view.origins?.[key] === "none") return null;
  if (key === "memory") {
    if (!latest.memory_files.length && view.not_reported?.includes("memory_files")) return null;
    return latest.memory_files.length;
  }
  if (key === "mcp") {
    // Older snapshots lack section origins. A missing token breakdown alone says nothing about the server list.
    if (!latest.mcp.servers.length && !view.origins?.mcp && view.origin === "aura") return null;
    return latest.mcp.servers.length;
  }
  return latest[key === "commands" ? "slash_commands" : key]?.count ?? null;
}

export function listDocument(item: ContextItemDoc | null, key: Group["key"]): ListDoc | null {
  return item && (item.kind === "skills" || item.kind === "commands" || item.kind === "agents") && item.kind === key ? item : null;
}

export function inventoryRows(view: ContextView | null, group: Group, doc: ListDoc | null): InventoryRow[] {
  const latest = view?.latest;
  let rows: Omit<InventoryRow, "key">[] = [];
  if (group.key === "memory") {
    rows = (latest?.memory_files ?? []).map((f) => ({
      lookup: f.path, name: f.path.split(/[\\/]/).pop() || f.path, path: f.path,
      source: f.kind, value: f.tokens || (view?.origins?.memory === "aura" ? 0 : null),
    }));
  } else if (group.key === "mcp") {
    rows = (latest?.mcp.servers ?? []).map((s) => ({
      lookup: s.name, name: s.name, source: s.status, value: s.tools > 0 ? s.tools : null,
    }));
  } else {
    rows = (doc?.items ?? []).map((item) => ({
      lookup: item.name, name: item.name, source: item.source, value: item.tokens ?? null, path: item.path || undefined,
      estimatedListing: item.tokens_estimated === true,
      loaded: doc?.list_origin === "agent" && typeof item.loaded === "boolean" ? item.loaded : undefined,
    }));
  }
  const seen = new Map<string, number>();
  return rows.map((row) => {
    const ident = JSON.stringify([row.lookup, row.path]);
    const occurrence = seen.get(ident) ?? 0;
    seen.set(ident, occurrence + 1);
    return { ...row, key: ident + occurrence };
  });
}

export function filteredRows(rows: InventoryRow[], query: string, loadedOnly = false): InventoryRow[] {
  const search = query.trim().toLowerCase();
  if (!search && !loadedOnly) return rows;
  return rows.filter((r) => (!loadedOnly || r.loaded === true) && (!search || [r.name, r.path, r.source].some((s) => s?.toLowerCase().includes(search))));
}
