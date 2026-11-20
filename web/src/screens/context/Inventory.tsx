import { memo, startTransition, useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { api } from "../../api/client";
import { queries, useQuery } from "../../api/query";
import type { ContextView } from "../../api/types";
import { filteredRows, groups, inventoryRows, listDocument, rowStats, sameInventoryView, snapshotCount } from "./inventoryModel";
import type { Group, InventoryRow, Origin } from "./inventoryModel";
import "../../styles/inventory.css";

type Props = { id: string; view: ContextView | null; who: string };
const PAGE_SIZE = 25;
/** Above this many entries a keystroke filters in a transition (the typed letter paints first); below it, in the same commit. */
export const DEFER_ROWS = 5000;
const fmt = (n: number) => n.toLocaleString();
const unknown = "Not reported";

function useInventoryItem(id: string, kind: string | null, name: string, revision: string) {
  const key = kind && JSON.stringify(["context-item", id, kind, name]);
  const query = useQuery(key, () => api.contextItem(id, kind!, name));
  // Counts can change while the inventory is open. Keep the same cache entry when a new turn arrives.
  const last = useRef({ key, revision });
  useEffect(() => {
    if (key && key === last.current.key && revision !== last.current.revision) queries.invalidate(key);
    last.current = { key, revision };
  }, [key, revision]);
  return query;
}

function sourceLabel(origin: Origin, who: string, live: boolean) {
  if (origin === "aura") return live ? "Local discovery" : "Current local discovery";
  if (origin === "agent") return who;
  return unknown;
}

type InventoryProps = Props & { groupKey?: Group["key"] };
export const inventoryPropsEqual = (a: InventoryProps, b: InventoryProps) =>
  a.id === b.id && a.who === b.who && a.groupKey === b.groupKey && sameInventoryView(a.view, b.view);

/** Memoized on what the inventory reads of the view, not on the view object: pushes that move a counter do not redraw it. */
export const Inventory = memo(function Inventory(props: InventoryProps) {
  return <InventorySession key={JSON.stringify([props.id, props.groupKey])} {...props} />;
}, inventoryPropsEqual);

function InventorySession({ groupKey, ...props }: Props & { groupKey?: Group["key"] }) {
  const [group, setGroup] = useState<Group>(() => groups.find((g) => g.key === groupKey) ?? groups[0]);
  const interacted = useRef(false);
  return <InventoryGroup key={group.key} {...props} group={group} compact={!!groupKey} focusGroup={interacted.current}
    onGroup={(next) => { interacted.current = true; setGroup(next); }} />;
}

const InventoryRowItem = memo(function InventoryRowItem({
  row,
  selected,
  detailId,
  mcp,
  metric,
  largest,
  hatched,
  onSelect,
}: {
  row: InventoryRow;
  selected: boolean;
  detailId: string;
  mcp: boolean;
  metric: string;
  largest: number;
  hatched: boolean;
  onSelect: (r: InventoryRow) => void;
}) {
  return (
    <button type="button" className="cinv-cols cinv-row" aria-controls={detailId}
      aria-pressed={selected} onClick={() => onSelect(row)}>
      <span><strong>{row.name}</strong>{row.path && <small>{row.path}</small>}</span>
      <span className="cinv-source">{row.source || unknown}{row.loaded != null && <small data-loaded={row.loaded ? "true" : "false"}>{row.loaded ? "Loaded" : "Not loaded"}</small>}</span>
      <span className="cinv-number"><span className="sr-only">{metric} </span>{row.value == null ? unknown : `${row.estimatedListing ? "≈" : ""}${fmt(row.value)}`}
        {!mcp && row.value != null && largest > 0 && <i aria-hidden="true" className={hatched ? "est" : undefined}><em style={{ width: `${(100 * row.value) / largest}%` }} /></i>}
      </span>
    </button>
  );
});

function InventoryGroup({ id, view, who, group, onGroup, compact, focusGroup }: Props & {
  group: Group; onGroup: (g: Group) => void; compact: boolean; focusGroup: boolean;
}) {
  // `query` is what the box shows; `applied` is what the list is filtered by (the same value, a commit later on a huge list)
  const [query, setQuery] = useState("");
  const [applied, setApplied] = useState("");
  const [page, setPage] = useState(0);
  const [loadedOnly, setLoadedOnly] = useState(false);
  const [picked, setPicked] = useState("");
  const mcp = group.key === "mcp";
  const needsList = !mcp && group.key !== "memory";
  const count = snapshotCount(view, group.key);
  const revision = JSON.stringify([view?.latest?.turn, view?.inventory_rev, count, view?.live, view?.versions?.at(-1)?.n]);
  const list = useInventoryItem(id, needsList && view?.supported ? group.key : null, "", revision);
  const doc = listDocument(list.data, group.key);
  const origin = doc?.list_origin ?? view?.origins?.[group.key] ?? view?.origin;
  const rows = useMemo(() => inventoryRows(view, group, doc), [view?.latest, view?.origins, group, doc]);
  const { largest, loaded: loadedCount, hasLoadStatus, estimatedListing, lookups } = useMemo(() => rowStats(rows), [rows]);
  const loadedFilter = loadedOnly && hasLoadStatus;
  const matches = useMemo(() => filteredRows(rows, applied, loadedFilter), [rows, applied, loadedFilter]);
  const pageCount = Math.max(1, Math.ceil(matches.length / PAGE_SIZE));
  const currentPage = Math.min(pageCount - 1, page);
  const start = currentPage * PAGE_SIZE;
  const visible = matches.slice(start, start + PAGE_SIZE);
  const row = visible.find((r) => r.key === picked) ?? visible[0];
  const ambiguous = !!row && (lookups.get(row.lookup) ?? 0) > 1;
  const estimate = !mcp && origin === "aura";
  const estimatedListings = (needsList && estimate) || estimatedListing;
  const metric = mcp ? "Tools" : estimatedListings ? "Listing tokens" : estimate ? "Est. tokens" : "Tokens";
  const detailId = useId();
  const listRef = useRef<HTMLDivElement>(null);
  const detailRef = useRef<HTMLElement>(null);
  useEffect(() => { listRef.current?.scrollTo(0, 0); }, [applied, loadedFilter, currentPage]);

  let note: string | null = null;
  if (!view) note = "Reading context…";
  else if (!view.supported) note = view.reason || `Not reported by ${who}`;
  else if (needsList && list.error) note = `Could not read ${group.label.toLowerCase()}. ${list.error}`;
  else if (needsList && !doc) note = "Reading inventory…";
  else if (rows.length && !matches.length) note = loadedFilter ? "No loaded skills match this filter." : "No entries match your search.";
  else if (!rows.length) {
    if (doc?.listed) note = origin === "aura" ? "No entries found in the configured folders." : `${who} returned an empty list.`;
    else if (!view.latest) note = view.live ? "Waiting for the first context snapshot." : "No context snapshot recorded.";
    else if (needsList && count != null) note = `The snapshot records ${fmt(count)} ${group.label.toLowerCase()}. Individual names are unavailable.`;
    else if (count === 0) note = `No ${mcp ? "MCP servers" : "memory files"} in this inventory.`;
    else note = `Not reported by ${who}`;
  }
  const select = useCallback((r: InventoryRow) => {
    setPicked(r.key);
    if (compact || window.matchMedia("(max-width: 720px)").matches) requestAnimationFrame(() => detailRef.current?.focus());
  }, [compact]);
  const summaryKey = group.key === "commands" ? "slash_commands" : group.key;
  const summary = doc?.count ?? (summaryKey !== "memory" && summaryKey !== "mcp" ? view?.latest?.[summaryKey] : null);
  const countOrigin = doc?.count_origin ?? view?.origins?.[group.key] ?? view?.origin;
  return <div className={compact ? "cinv cinv-compact" : "cinv"}>
    <section className="cinv-card" aria-label="Context inventory">
      {!compact && <><header className="cinv-head"><div><h2>Context inventory</h2><p>Skills, instructions, servers, commands and custom agents</p></div></header>
      <div className="cinv-filters" role="group" aria-label="Inventory categories">
        {groups.map((g) => {
          const n = snapshotCount(view, g.key) ?? (g.key === group.key && doc?.listed ? rows.length : null);
          return <button type="button" key={g.key} aria-pressed={g.key === group.key} onClick={() => onGroup(g)}
            autoFocus={focusGroup && g.key === group.key} data-inventory-group={g.key}>{g.label}{n != null && <b>{fmt(n)}</b>}</button>;
        })}
      </div></>}
      {compact && summary && <div className="cinv-summary"><strong>{countOrigin === "aura" ? "Found locally" : countOrigin === "agent" ? `Reported by ${who}` : "Snapshot count"}</strong>
        <span>{fmt(summary.count)} {summary.count === 1 ? group.singular.toLowerCase() : group.label.toLowerCase()} · {summary.count > 0 && !summary.tokens ? "Size unavailable" : `${fmt(summary.tokens)} ${countOrigin === "aura" ? "estimated tokens" : "tokens"}`}</span></div>}
      {needsList && doc?.listed && <p className="cinv-origin">{origin === "aura" ? `Names from ${who}’s ${view?.live ? "" : "current "}configured folders · Estimated token sizes` : `Names reported by ${who}`}</p>}
      {group.key === "skills" && rows.length > 0 && !hasLoadStatus && <p className="cinv-origin">{who} did not report which skill bodies it loaded.</p>}
      {rows.length > 0 && <label className="cinv-search"><span className="sr-only">Search {group.label.toLowerCase()}</span>
        <input type="search" value={query} placeholder={`Search ${group.label.toLowerCase()}…`} onChange={(e) => {
          const next = e.target.value;
          setQuery(next); setPage(0);
          if (rows.length > DEFER_ROWS) startTransition(() => setApplied(next)); else setApplied(next);
        }} />
      </label>}
      {hasLoadStatus && <label className="cinv-loaded"><input type="checkbox" checked={loadedFilter} onChange={(e) => { setLoadedOnly(e.target.checked); setPage(0); }} />
        Loaded only ({fmt(loadedCount)})</label>}
      <div className="cinv-cols cinv-columns" aria-hidden="true"><span>{mcp ? "Server" : "Name"}</span><span>{mcp ? "State" : "Source"}</span><span>{metric}</span></div>
      <div className="cinv-rows" ref={listRef} role="group" aria-label={group.label}>
        {visible.map((r) => (
          <InventoryRowItem
            key={r.key}
            row={r}
            selected={r.key === row?.key}
            detailId={detailId}
            mcp={mcp}
            metric={metric}
            largest={largest}
            hatched={estimate || !!r.estimatedListing}
            onSelect={select}
          />
        ))}
      </div>
      {note && <div className="cinv-note" role="status">{note}{list.error && <button type="button" className="btn sm" onClick={list.reload}>Retry</button>}</div>}
      {rows.length > 0 && <footer className="cinv-foot">
        <span role="status">{matches.length ? `${fmt(start + 1)}–${fmt(start + visible.length)} of ${fmt(matches.length)}` : "0 matches"}{applied.trim() && matches.length > 0 ? matches.length === 1 ? " match" : " matches" : ""}</span>
        {pageCount > 1 && <div><button type="button" className="btn sm" disabled={currentPage === 0} onClick={() => setPage(currentPage - 1)}>Previous</button>
          <button type="button" className="btn sm" disabled={currentPage === pageCount - 1} onClick={() => setPage(currentPage + 1)}>Next</button></div>}
      </footer>}
      {doc?.count && doc.listed && doc.count.count !== rows.length && <p className="cinv-note">The snapshot counts {fmt(doc.count.count)} {group.label.toLowerCase()}. The list contains {fmt(rows.length)} named entries.</p>}
    </section>
    <aside className="cinv-card cinv-detail" aria-label="Inventory detail" id={detailId} ref={detailRef} tabIndex={-1}>
      <div className="cinv-detailhead"><h2>Inventory detail</h2>{row && <span>{fmt(start + visible.indexOf(row) + 1)} / {fmt(matches.length)}</span>}</div>
      {row ? <RowDetail key={row.key} id={id} group={group} who={who} view={view} row={row} origin={origin}
        ambiguous={ambiguous} revision={revision} estimate={estimate} /> : <p className="cinv-note">Select an inventory entry to inspect its details.</p>}
    </aside>
  </div>;
}

const RowDetail = memo(function RowDetail({ id, group, who, view, row, origin, ambiguous, revision, estimate }: Props & {
  group: Group; row: InventoryRow; origin: Origin; ambiguous: boolean; revision: string; estimate: boolean;
}) {
  const { data, error, reload } = useInventoryItem(id, ambiguous ? null : group.detail, row.lookup, revision);
  const file = data && (data.kind === "skill" || data.kind === "command" || data.kind === "agent") ? data : null;
  const memory = data?.kind === "memory" ? data : null;
  const mcp = data?.kind === "mcp" ? data : null;
  const path = file?.item.path || memory?.file.path || row.path;
  const toolCount = mcp?.tools_known ? mcp.tools.length : mcp?.server.tools || row.value;
  const value = group.key === "mcp" ? toolCount : file?.item.tokens ?? row.value;
  const source = group.key === "mcp" && origin === "aura" ? "Aura" : sourceLabel(origin, who, !!view?.live);
  return <div className="cinv-detailbody">
    <p className="cinv-kind">{group.singular}</p>
    <h3>{row.name}</h3>
    {file?.description && <p className="cinv-description">{file.description}</p>}
    <dl>
      <div><dt>Inventory source</dt><dd>{source}</dd></div>
      <div><dt>{group.key === "mcp" ? "State" : "Scope"}</dt><dd className="cinv-source">{row.source || unknown}</dd></div>
      <div><dt>{group.key === "mcp" ? "Tool count" : (row.estimatedListing || (estimate && !!file)) ? "Estimated listing tokens" : estimate ? "Estimated tokens" : "Tokens"}</dt><dd>{value == null ? unknown : fmt(value)}</dd></div>
      {group.key === "skills" && <div><dt>Load status</dt><dd>{row.loaded == null ? unknown : row.loaded ? "Loaded" : "Not loaded"}</dd></div>}
      {mcp && <div><dt>Session calls</dt><dd>{fmt(mcp.calls)}</dd></div>}
    </dl>
    {path ? <><h4>{mcp ? "Configuration file" : "File location"}</h4><p className="cinv-path">{path}</p></>
      : data && <><h4>{group.key === "mcp" ? "Configuration file" : "File location"}</h4><p className="cinv-description">{unknown}</p></>}
    {memory?.content != null && <details className="cinv-contents"><summary>Current file contents</summary><pre>{memory.content}</pre></details>}
    {memory?.content_note && <p className="cinv-description">{memory.content_note}</p>}
    {mcp && mcp.tools.length > 0 && <details className="cinv-contents"><summary>Tools ({fmt(mcp.tools.length)})</summary>
      <ul>{mcp.tools.map((t) => <li key={t.name}><code>{t.name}</code> · {t.loaded ? "loaded" : "deferred"}</li>)}</ul></details>}
    {ambiguous ? <p className="cinv-description">Multiple entries share this name. Individual details are unavailable.</p>
      : error ? <div className="cinv-note" role="status">{`Could not read details. ${error}`}<button type="button" className="btn sm" onClick={reload}>Retry</button></div>
      : !data && <p className="cinv-description" role="status">Reading details…</p>}
  </div>;
});
