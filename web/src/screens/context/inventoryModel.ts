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
export type Origin = "muster" | "agent" | "none" | undefined;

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
    if (!latest.mcp.servers.length && !view.origins?.mcp && view.origin === "muster") return null;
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
      source: f.kind, value: f.tokens || (view?.origins?.memory === "muster" ? 0 : null),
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

/** The lowercased text a search looks in, built once per row: a keystroke then costs one `includes` per row, not three `toLowerCase`. */
const haystacks = new WeakMap<InventoryRow, string>();
function haystack(r: InventoryRow): string {
  let h = haystacks.get(r);
  if (h === undefined) {
    // the separator cannot be typed into a search box, so a query never matches across two fields
    h = [r.name, r.path, r.source].filter((s) => s).join("\u0001").toLowerCase();
    haystacks.set(r, h);
  }
  return h;
}

export function filteredRows(rows: InventoryRow[], query: string, loadedOnly = false): InventoryRow[] {
  const search = query.trim().toLowerCase();
  if (!search && !loadedOnly) return rows;
  return rows.filter((r) => (!loadedOnly || r.loaded === true) && (!search || haystack(r).includes(search)));
}

/** What the card needs to know about the whole list, in one pass: it is asked on every render, the list changes rarely. */
export function rowStats(rows: InventoryRow[]) {
  let largest = 0, loaded = 0, hasLoadStatus = false, estimatedListing = false;
  const lookups = new Map<string, number>();
  for (const r of rows) {
    if (r.value != null && r.value > largest) largest = r.value;
    if (r.loaded != null) hasLoadStatus = true;
    if (r.loaded) loaded++;
    if (r.estimatedListing) estimatedListing = true;
    lookups.set(r.lookup, (lookups.get(r.lookup) ?? 0) + 1);
  }
  return { largest, loaded, hasLoadStatus, estimatedListing, lookups };
}

/**
 * The parts of the view the inventory reads. A push that only moves a counter (`rev`, `changed_at`, `running`, a new
 * growth point) leaves all of these as they were, so the inventory need not draw again. A test reads the inventory's
 * source and fails when it starts reading a view field that is not listed here.
 */
export const INVENTORY_VIEW_FIELDS = ["latest", "inventory_rev", "live", "supported", "origins", "origin", "reason", "not_reported"] as const;

export function sameInventoryView(a: ContextView | null, b: ContextView | null): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return INVENTORY_VIEW_FIELDS.every((k) => a[k] === b[k]) && a.versions?.at(-1)?.n === b.versions?.at(-1)?.n;
}
