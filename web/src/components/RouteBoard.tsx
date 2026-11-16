import { useState } from "react";
import type { LaunchAccount, Route } from "../api/types";
import { Who } from "./Who";
import { planNote, price, tokens } from "../format";
import { BrandIcon } from "./BrandIcon";
import { Chip } from "./ui";

export interface BoardGroup { key: string; title: string; billing: Route["billing"]; routes: Route[] }
export interface BoardAgent { name: string; display: string }

/** How many models a column shows before "Show all". */
export const BOARD_SHOWN = 6;

const BILLING_RANK: Record<string, number> = { plan: 0, metered: 1, free: 2, gpu: 3, mac: 4, unpriced: 5 };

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

/**
 * Every route at a glance: one column per place a route runs, side by side, each with the agents that reach it
 * and its models (folded to the first few; "Show all" or "Expand all" opens them). Picking a model shows it in
 * the side panel.
 */
export function RouteBoard({ groups, agentsOf, accountsOf, selectedId, onPick, platform, expandAll }: {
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
  return (
    <div className="rb" role="list" aria-label="Where every route runs">
      {boardOrder(groups).map((g) => {
        const up = g.routes.filter((r) => r.health === "ok").length;
        const isOpen = expandAll || !!open[g.key];
        const shown = shownRoutes(g.routes, isOpen, selectedId);
        const agents = agentsOf(g.routes);
        // the header names the one account a plan column runs on, so its rows do not repeat it
        const accts = g.billing === "plan" && accountsOf ? accountsOf(g) : [];
        const forAcct = accts.length === 1 ? accts[0].label : null;
        return (
          <section key={g.key} className="rb-col" role="listitem" aria-label={`${g.title}: ${g.routes.length} routes, ${up} answering`}>
            <header className="rb-h">
              <div className="rb-t"><BrandIcon kind="provider" id={g.title} name={g.title} size={22} /><b>{g.title}</b><Chip billing={g.billing} platform={platform} /></div>
              <div className="rb-meta"><b>{g.routes.length}</b> route{g.routes.length === 1 ? "" : "s"} · {up} answering</div>
              {g.billing === "plan" && accountsOf && accountsOf(g).length > 0 && (
                <div className="rb-acct" data-testid="board-accounts">for {accountsOf(g).map((a, i) => <span key={a.account?.key ?? a.label}>{i > 0 ? ", " : ""}<Who label={a.label} email={a.account?.email} /></span>)}</div>
              )}
              {agents.length > 0 && (
                <div className="rb-agents" aria-label={`Used by ${agents.map((a) => a.display).join(", ")}`}>
                  {agents.map((a) => <span key={a.name} title={a.display}><BrandIcon kind="agent" id={a.name} name={a.display} size={16} /></span>)}
                </div>
              )}
            </header>
            <ul className="rb-list">
              {shown.map((r) => (
                <li key={r.id}>
                  <button type="button" className={`rb-m${r.id === selectedId ? " sel" : ""}${r.health === "ok" ? "" : " dim"}`} aria-pressed={r.id === selectedId} onClick={() => onPick(r.id)}>
                    <BrandIcon kind="model" id={r.model || r.label} size={16} />
                    <span className="rb-n" title={r.label}>{r.model || r.label}</span>
                    <span className={`dot ${r.health}`} aria-label={r.health === "ok" ? "answering" : r.health === "cold" ? "cold" : "not answering"} />
                    <span className="rb-s">{planNote(price(r), forAcct)}{r.context ? ` · ${tokens(r.context)}` : ""}</span>
                  </button>
                </li>
              ))}
            </ul>
            {g.routes.length > BOARD_SHOWN && !expandAll && (
              <button type="button" className="rb-more" aria-expanded={isOpen} onClick={() => setOpen((o) => ({ ...o, [g.key]: !o[g.key] }))}>
                {isOpen ? "Show fewer" : `Show all ${g.routes.length}`}
              </button>
            )}
          </section>
        );
      })}
    </div>
  );
}
