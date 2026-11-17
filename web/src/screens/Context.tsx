// The Context window (#/context/<session>): its own window, no app nav. Left: the memory map (a full-scale bar, a funnel,
// the zoomed stack of what is in context, the deferred ghost). Right: header, KPIs, growth, tool calls, MCP, on demand,
// memory. ONE layout for every agent and every state (also before the first turn): the same panels at the same size.
// Colours come from the tokens only (see styles/context.css). Data comes only through useContextView (contract C3).
import { memo, useEffect, useMemo, useRef, useState } from "react";
import { api } from "../api/client";
import type { ContextView } from "../api/types";
import { Chip } from "../components/ui";
import { displayOf, middleEllipsis, sizeTag, tildePath, userHome, whereName } from "../format";
import { contextModel, originsOf } from "../state/contextModel";
import { useRoutes } from "../state/routes";
import { useSession } from "../api/queries";
import { useStore, useStoreSel } from "../state/store";
import { useContextView } from "../state/useContextView";
import { MemoryMap } from "./context/MemoryMap";
import { Growth, Kpis, Mcp, Memory, notes, OnDemand, Tools } from "./context/Panels";

const ago = (ms: number) => {
  const s = Math.max(0, Math.round(ms / 1000));
  return s < 60 ? `${s} s ago` : s < 3600 ? `${Math.floor(s / 60)} min ago` : `${Math.floor(s / 3600)} h ago`;
};

/** "· 3 s ago": the only part of the page that ticks every second, so nothing else re-renders on the clock. */
function Ago({ since }: { since: number }) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => { const t = setInterval(() => setNow(Date.now()), 1000); return () => clearInterval(t); }, []);
  return <>{ago(now - since)}</>;
}

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** When the view last changed (a new turn, a new total, a new point), for "updated … ago". */
function useChangedAt(view: ContextView | null): number {
  const [at, setAt] = useState(() => Date.now());
  const key = view ? `${view.latest?.turn ?? "-"}:${view.latest?.total ?? "-"}:${view.series.length}:${view.live}` : "";
  const last = useRef(key);
  useEffect(() => { if (key !== last.current) { last.current = key; setAt(Date.now()); } }, [key]);
  return at;
}

const RefreshIcon = () => <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true"><path d="M13.5 8a5.5 5.5 0 1 1-1.8-4.1M13.5 2.5v3h-3" /></svg>;

export function ContextScreen({ id }: { id: string }) {
  const { sessions, agents, boot, select, say } = useStore();
  const summary = sessions.find((s) => s.id === id) ?? null;
  // only the one number this page needs from the session's log: a streamed chunk does not re-render the page
  const logSize = useStoreSel((c) => c.logs[id]?.context?.size ?? null);
  useEffect(() => { select(id); return () => select(null); }, [id, select]);
  // live: read once, then the server's pushes (contract C3)
  const { view, error, refreshing, refresh } = useContextView(id);
  const changedHere = useChangedAt(view);
  const changedAt = view?.changed_at ?? changedHere;
  const detail = useSession(id);
  // Refresh asks the agent again (no model call); the new breakdown comes back as a push, the read is a fallback
  const [asking, setAsking] = useState(false);
  const onRefresh = async () => {
    if (asking) return;
    setAsking(true);
    try { await api.contextRefresh(id); window.setTimeout(refresh, 1200); }
    catch (e) { say(errText(e)); }
    finally { window.setTimeout(() => setAsking(false), 800); }
  };
  const busy = asking || refreshing;
  const doc = useRoutes(summary?.agent ?? "claude");
  const route = doc?.routes.find((r) => r.id === summary?.route) ?? null;

  const fallbackMax = logSize ?? summary?.context?.size ?? null;
  const model = useMemo(() => (view ? contextModel(view, fallbackMax) : null), [view, fallbackMax]);
  const origins = useMemo(() => originsOf(view), [view]);

  useEffect(() => { document.title = "Context · aura-ai"; }, []);

  const live = view?.live ?? (!!summary && summary.status !== "done" && summary.status !== "exited" && summary.status !== "error");
  const agentName = displayOf(agents, summary?.agent ?? view?.agent ?? "claude");
  const agent = agents.find((a) => a.name === (summary?.agent ?? view?.agent));
  const modelName = (route?.model ?? summary?.label.split("·")[1]?.trim() ?? "").replace(/\s*\[[^\]]*\]$/, "");
  const home = userHome(boot?.home);
  const cwd = detail.data?.cwd ? middleEllipsis(tildePath(detail.data.cwd, home), 64) : null;
  const size = sizeTag(modelName, model?.max);
  const n = useMemo(() => notes(origins, agentName), [origins, agentName]);
  const turn = model?.turn;

  return (
    <div className="cx-page">
      <aside className="cx-col" aria-label="Context window memory map"><MemoryMap model={model} note={n.map} /></aside>
      <main className="cx-right" aria-label="Context window details">
        <header className="cx-hdr">
          <div className="cx-h1">
            <b className="cx-who">{agentName}{agent?.version ? ` ${agent.version}` : ""}</b>
            <span className="cx-chips">
              {summary && <span className="cx-chip keep">{summary.build} build</span>}
              {modelName && <span className="cx-chip" title={modelName}>{modelName}{size ? ` · ${size}` : ""}</span>}
              {route && <span className="cx-chip keep">{whereName(route)}</span>}
              {summary && <Chip billing={summary.billing} />}
            </span>
            <span className="cx-live" role="status">
              <i className={`cx-dot${live ? "" : " off"}`} aria-hidden="true" />
              {error && !view ? `Could not read: ${error}` : turn != null ? live ? <>updated {view?.latest_in_turn ? "during" : "after"} turn {turn} · <Ago since={changedAt} /></> : `ended after turn ${turn}` : live ? "waiting for the first turn" : view ? "session ended" : "reading…"}
            </span>
            <button type="button" className="cx-btn" onClick={() => void onRefresh()} disabled={busy || !live} aria-busy={busy || undefined} title={!live ? "The session has ended" : undefined}>
              <RefreshIcon />{busy ? "Refreshing…" : "Refresh"}
            </button>
          </div>
          <div className="cx-h2"><span className="code">{[cwd, detail.data?.branch, turn != null ? `turn ${turn}` : null].filter(Boolean).join(" · ") || " "}</span></div>
        </header>
        <Body model={model} who={agentName} n={n} />
      </main>
    </div>
  );
}

/** The same panels for every agent and every state; each says in place what it does not have. */
const Body = memo(function Body({ model, who, n }: { model: ReturnType<typeof contextModel>; who: string; n: ReturnType<typeof notes> }) {
  return (
    <>
      <Kpis model={model} who={who} />
      <Growth model={model} note={n.growth} />
      <Tools model={model} who={who} note={n.tools} />
      <Mcp model={model} who={who} note={n.mcp} />
      <div className="cx-bottom" data-panes="bottom"><OnDemand model={model} who={who} note={n.demand} /><Memory model={model} who={who} note={n.memory} /></div>
    </>
  );
});
