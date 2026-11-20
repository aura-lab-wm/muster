import { memo, useCallback, useMemo, useState } from "react";
import type { LaunchAccount, Route } from "../api/types";
import { Who } from "./Who";
import { planNote, price, tokens } from "../format";
import { BrandIcon } from "./BrandIcon";
import { Chip } from "./ui";

export interface BoardGroup { key: string; title: string; billing: Route["billing"]; routes: Route[] }
export interface BoardAgent { name: string; display: string }

/** How many models a column shows before "Show all". */
export const BOARD_SHOWN = 6;

const BILLING_RANK: Record<string, number> = { plan: 0, metered: 1, free: 2, gpu: 3, local: 4, mac: 4, unpriced: 5 };

/** Columns left to right: plan first, then metered, then the rest; within a billing, the bigger provider first. */
export function boardOrder(groups: BoardGroup[]): BoardGroup[] {
  return [...groups].sort(
    (a, b) => (BILLING_RANK[a.billing] ?? 9) - (BILLING_RANK[b.billing] ?? 9) || b.routes.length - a.routes.length || a.title.localeCompare(b.title),
  );
}

/** The models a column shows: all when it is open or short, else the first BOARD_SHOWN (the selected one always stays visible). */
export function shownRoutes(routes: Route[], open: boolean, selectedId: string | null): Route[] {
  if (open || routes.length <= BOARD_SHOWN) return routes;
  const head = routes.slice(0, BOARD_SHOWN);
  const sel = selectedId ? routes.find((r) => r.id === selectedId) : undefined;
  return sel && !head.includes(sel) ? [...head.slice(0, BOARD_SHOWN - 1), sel] : head;
}

type ColumnProps = {
  g: BoardGroup;
  /** The column shows every model (its own "Show all", or "Expand all"). */
  isOpen: boolean;
  expandAll: boolean;
  /** The selected route when it is in THIS column, else null: picking a model draws only the two columns it touches. */
  selectedId: string | null;
  agentsOf: (routes: Route[]) => BoardAgent[];
  accountsOf?: (g: BoardGroup) => LaunchAccount[];
  onPick: (id: string) => void;
  onToggle: (key: string) => void;
  platform?: string;
};

const RouteColumn = memo(function RouteColumn({ g, isOpen, expandAll, selectedId, agentsOf, accountsOf, onPick, onToggle, platform }: ColumnProps) {
  const total = g.routes.length;
  const up = g.routes.filter((r) => r.health === "ok").length;
  const cold = g.routes.filter((r) => r.health === "cold").length;
  const shown = shownRoutes(g.routes, isOpen, selectedId);
  const agents = useMemo(() => agentsOf(g.routes), [agentsOf, g.routes]);
  // the header names the one account a plan column runs on, so its rows do not repeat it
  const accts = useMemo(() => (g.billing === "plan" && accountsOf ? accountsOf(g) : []), [accountsOf, g]);
  const forAcct = accts.length === 1 ? accts[0].label : null;
  const upPct = total > 0 ? Math.round((up / total) * 100) : 0;
  const coldPct = total > 0 ? Math.round((cold / total) * 100) : 0;
  return (
  <section className="rb-col" role="listitem" aria-label={`${g.title}: ${total} routes, ${up} answering`}>
    <header className="rb-h">
      <div className="rb-t">
        <BrandIcon kind="provider" id={g.routes[0]?.where ?? g.title} name={g.title} size={20} />
        <b>{g.title}</b>
        <Chip billing={g.billing} platform={platform} />
      </div>
      <div className="rb-meta">
        <span><b>{total}</b> route{total === 1 ? "" : "s"}</span>
        <span className="rb-sep" aria-hidden="true">·</span>
        <span className={up > 0 ? "rb-up" : "rb-dim"}>{up} answering</span>
        {cold > 0 && <><span className="rb-sep" aria-hidden="true">·</span><span className="rb-cold">{cold} cold</span></>}
      </div>
      <div className="rb-hbar" aria-hidden="true">
        {upPct > 0 && <i className="ok" style={{ width: `${upPct}%` }} />}
        {coldPct > 0 && <i className="cold" style={{ width: `${coldPct}%` }} />}
      </div>
      {accts.length > 0 && (
        <div className="rb-acct" data-testid="board-accounts">
          for {accts.map((a, i) => <span key={a.account?.key ?? a.label}>{i > 0 ? ", " : ""}<Who label={a.label} email={a.account?.email} /></span>)}
        </div>
      )}
      {agents.length > 0 && (
        <div className="rb-agents" aria-label={`Used by ${agents.map((a) => a.display).join(", ")}`}>
          <span className="rb-ag-k" aria-hidden="true">Agents</span>
          <div className="rb-ag-list">
            {agents.map((a) => (
              <span key={a.name} className="rb-ag" title={a.display}>
                <BrandIcon kind="agent" id={a.name} name={a.display} size={15} />
                {agents.length <= 2 && <span className="rb-ag-n">{a.display}</span>}
              </span>
            ))}
          </div>
        </div>
      )}
    </header>
    <div className="rb-subh" aria-hidden="true">
      <span>Model · health</span>
      <span>Price · ctx</span>
    </div>
    <ul className="rb-list">
      {shown.map((r) => {
        const down = r.health === "down" || !!r.disabled || !!r.limit;
        const active = r.id === selectedId;
        const hText = r.limit ? "Limit reached" : r.disabled ? "Unavailable" : r.health === "ok" ? "Answering" : r.health === "cold" ? "Cold" : "Not answering";
        return (
          <li key={r.id}>
            <button type="button" className={`rb-m${active ? " sel" : ""}${down ? " dim" : ""}`} aria-pressed={active} onClick={() => onPick(r.id)}>
              <span className="rb-r1">
                <span className={`dot ${r.health}`} aria-label={r.health === "ok" ? "answering" : r.health === "cold" ? "cold" : "not answering"} />
                <BrandIcon kind="model" id={r.model || r.label} size={16} />
                <span className="rb-n" title={r.label}>{r.model || r.label}</span>
                <span className="rb-cx code">{r.context ? tokens(r.context) : "–"}</span>
              </span>
              <span className="rb-r2">
                <span className={`rb-hl${r.limit ? " lim" : r.health === "ok" ? " ok" : ""}`}>{hText}</span>
                <span className="rb-s">{planNote(price(r), forAcct)}</span>
              </span>
            </button>
          </li>
        );
      })}
    </ul>
    {total > BOARD_SHOWN && !expandAll && (
      <button type="button" className="rb-more" aria-expanded={isOpen} onClick={() => onToggle(g.key)}>
        {isOpen ? "Show fewer" : `Show all ${total}`}
      </button>
    )}
  </section>

  );
});

/**
 * Every route at a glance: one column per place a route runs, side by side, each with the agents that reach it
 * and its models (folded to the first few; "Show all" or "Expand all" opens them). Picking a model shows it in
 * the side panel.
 */
export const RouteBoard = memo(function RouteBoard({ groups, agentsOf, accountsOf, selectedId, onPick, platform, expandAll }: {
  groups: BoardGroup[];
  agentsOf: (routes: Route[]) => BoardAgent[];
  /** The accounts a plan column's routes would launch with (one per distinct account). */
  accountsOf?: (g: BoardGroup) => LaunchAccount[];
  selectedId: string | null;
  onPick: (id: string) => void;
  platform?: string;
  expandAll: boolean;
}) {
  const [open, setOpen] = useState<Record<string, boolean>>({});
  const orderedGroups = useMemo(() => boardOrder(groups), [groups]);
  const toggle = useCallback((key: string) => setOpen((o) => ({ ...o, [key]: !o[key] })), []);
  return (
    <div className="rb" role="list" aria-label="Where every route runs">
      {orderedGroups.map((g) => (
        <RouteColumn
          key={g.key} g={g} isOpen={expandAll || !!open[g.key]} expandAll={expandAll}
          selectedId={selectedId && g.routes.some((r) => r.id === selectedId) ? selectedId : null}
          agentsOf={agentsOf} accountsOf={accountsOf} onPick={onPick} onToggle={toggle} platform={platform}
        />
      ))}
    </div>
  );
});
