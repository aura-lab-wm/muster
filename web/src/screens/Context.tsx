// The Context window (#/context/<session>): its own window, no app nav. Left: the memory map (a full-scale bar, a funnel,
// the zoomed stack of what is in context, the deferred ghost). Right: header, KPIs, growth, tool calls, MCP, on demand,
// memory. Colours come from the tokens only; the stack shades are mixes of them (see styles/context.css).
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { api } from "../api/client";
import type { ContextView } from "../api/types";
import { Chip } from "../components/ui";
import { displayOf, sizeTag, tokens, whereName } from "../format";
import { contextModel, layoutLabels, pctText, rowHeights, tk, zoomFactor, type ContextModel, type StackRow } from "../state/contextModel";
import { useRoutes } from "../state/routes";
import { useAsync, useStore } from "../state/store";
import { tildePath, middleEllipsis, userHome } from "../format";

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

// ---- data ------------------------------------------------------------------------------------------

/** The session's ContextView: fetched on open, on focus, and (debounced) whenever a usage or context_usage event arrives. */
function useContextView(id: string, watch: number) {
  const [view, setView] = useState<ContextView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [changedAt, setChangedAt] = useState(() => Date.now());
  const inflight = useRef(false);
  const again = useRef(false);
  const lastKey = useRef("");
  const load = useCallback(async () => {
    if (inflight.current) { again.current = true; return; }
    inflight.current = true;
    try {
      const v = await api.context(id);
      const key = `${v.latest?.turn ?? "-"}:${v.latest?.total ?? "-"}:${v.series.length}:${v.live}`;
      if (key !== lastKey.current) { lastKey.current = key; setChangedAt(Date.now()); }
      setView(v); setError(null);
    } catch (e) { setError(errText(e)); }
    finally {
      inflight.current = false;
      if (again.current) { again.current = false; void load(); }
    }
  }, [id]);
  useEffect(() => { void load(); }, [load]);
  useEffect(() => {
    const on = () => { if (document.visibilityState === "visible") void load(); };
    window.addEventListener("focus", on);
    document.addEventListener("visibilitychange", on);
    return () => { window.removeEventListener("focus", on); document.removeEventListener("visibilitychange", on); };
  }, [load]);
  const first = useRef(true);
  useEffect(() => {
    if (first.current) { first.current = false; return; }
    const t = setTimeout(() => void load(), 350);
    return () => clearTimeout(t);
  }, [watch, load]);
  return { view, error, changedAt, reload: load };
}

function useNow(ms = 1000): number {
  const [n, setN] = useState(() => Date.now());
  useEffect(() => { const t = setInterval(() => setN(Date.now()), ms); return () => clearInterval(t); }, [ms]);
  return n;
}

function useSize<T extends HTMLElement>(): [React.RefObject<T>, { w: number; h: number }] {
  const ref = useRef<T>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const read = () => setSize((s) => (s.w === el.clientWidth && s.h === el.clientHeight ? s : { w: el.clientWidth, h: el.clientHeight }));
    read();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(read);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return [ref, size];
}

const ago = (ms: number) => {
  const s = Math.max(0, Math.round(ms / 1000));
  return s < 60 ? `${s} s ago` : s < 3600 ? `${Math.floor(s / 60)} min ago` : `${Math.floor(s / 3600)} h ago`;
};

// ---- page ------------------------------------------------------------------------------------------

export function ContextScreen({ id }: { id: string }) {
  const { sessions, logs, agents, boot, select, say } = useStore();
  const summary = sessions.find((s) => s.id === id) ?? null;
  const log = logs[id];
  useEffect(() => { select(id); return () => select(null); }, [id, select]);
  const watch = (log?.counts.usage ?? 0) + (log?.counts.context_usage ?? 0);
  const { view, error, changedAt, reload } = useContextView(id, watch);
  const detail = useAsync(() => api.session(id), [id]);
  const doc = useRoutes(summary?.agent ?? "claude");
  const route = doc?.routes.find((r) => r.id === summary?.route) ?? null;
  const now = useNow();
  const [busy, setBusy] = useState(false);

  const fallbackMax = log?.context?.size ?? summary?.context?.size ?? null;
  const model = useMemo(() => (view ? contextModel(view, fallbackMax) : null), [view, fallbackMax]);

  useEffect(() => { document.title = "Context · aura-ai"; }, []);

  const live = view?.live ?? (!!summary && summary.status !== "done" && summary.status !== "exited" && summary.status !== "error");
  const refresh = async () => {
    if (busy) return;
    setBusy(true);
    try { await api.contextRefresh(id); window.setTimeout(() => void reload(), 1200); }
    catch (e) { say(errText(e)); }
    finally { window.setTimeout(() => setBusy(false), 800); }
  };

  const agentName = displayOf(agents, summary?.agent ?? view?.agent ?? "claude");
  const agent = agents.find((a) => a.name === (summary?.agent ?? view?.agent));
  const modelName = (route?.model ?? summary?.label.split("·")[1]?.trim() ?? "").replace(/\s*\[[^\]]*\]$/, "");
  const home = userHome(boot?.home);
  const cwd = detail.data?.cwd ? middleEllipsis(tildePath(detail.data.cwd, home), 64) : null;

  return (
    <div className="cx-page">
      <aside className="cx-col" aria-label="Context window memory map"><MemoryMap model={model} who={agentName} max={fallbackMax} loaded={!!view} /></aside>
      <main className="cx-right" aria-label="Context window details">
        <header className="cx-hdr">
          <div className="cx-h1">
            <b>{agentName}{agent?.version ? ` ${agent.version}` : ""}</b>
            {summary && <span className="cx-chip">{summary.build} build</span>}
            {modelName && <span className="cx-chip">{modelName}{sizeTag(modelName, model?.max) ? ` · ${sizeTag(modelName, model?.max)}` : ""}</span>}
            {route && <span className="cx-chip">{whereName(route)}</span>}
            {summary && <Chip billing={summary.billing} />}
            <span className="cx-sp" />
            <span className="cx-live" role="status">
              <i className={`cx-dot${live ? "" : " off"}`} aria-hidden="true" />
              {error && !view ? `Could not read: ${error}` : model?.turn != null && view?.latest ? `${live ? "updated" : "session ended; last breakdown"} after turn ${model.turn} · ${ago(now - changedAt)}` : live ? "waiting for the first turn" : "session ended"}
            </span>
            <button type="button" className="cx-btn" onClick={() => void refresh()} disabled={busy || !live} aria-busy={busy || undefined} title={!live ? "The session has ended" : undefined}>
              <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true"><path d="M13.5 8a5.5 5.5 0 1 1-1.8-4.1M13.5 2.5v3h-3" /></svg>
              {busy ? "Refreshing…" : "Refresh"}
            </button>
          </div>
          <div className="cx-h2 code">{[cwd, detail.data?.branch, model?.turn != null ? `turn ${model.turn}` : null].filter(Boolean).join(" · ") || " "}</div>
        </header>
        {!view && !error && <div className="cx-card cx-note" role="status">Reading the context window…</div>}
        {error && !view && <div className="cx-card cx-note" role="alert">{error}</div>}
        {view && <Body view={view} model={model} live={live} who={agentName} refresh={() => void refresh()} busy={busy} />}
      </main>
    </div>
  );
}

/** ONE layout for every agent: each section is always here, and says "not reported by <Agent>" in its own body when its data is missing. */
function Body({ view, model, live, who, refresh, busy }: { view: ContextView; model: ContextModel | null; live: boolean; who: string; refresh: () => void; busy: boolean }) {
  if (!model) {
    return (
      <div className="cx-card cx-empty">
        <b>The first breakdown arrives after the first turn</b>
        <span>{who} reports its context window once a turn has run.</span>
        {live && <button type="button" className="cx-btn" onClick={refresh} disabled={busy}>{busy ? "Refreshing…" : "Refresh"}</button>}
      </div>
    );
  }
  void view;
  return (
    <>
      <Kpis model={model} />
      <Growth model={model} />
      <Tools model={model} who={who} />
      <Mcp model={model} who={who} />
      <div className="cx-bottom"><OnDemand model={model} who={who} /><Memory model={model} who={who} /></div>
    </>
  );
}

const NR = (who: string) => `not reported by ${who}`;

// ---- KPIs ------------------------------------------------------------------------------------------

function Kpis({ model }: { model: ContextModel }) {
  const k = model.kpis;
  const cells: { v: React.ReactNode; l: string }[] = [
    { v: tokens(k.used), l: model.max ? `used of ${tokens(model.max)}` : "used" },
    { v: k.pctWindow == null ? "–" : <>{k.pctWindow < 1 && k.pctWindow > 0 ? "<1" : Math.round(k.pctWindow)}<small>%</small></>, l: "of the window" },
    { v: tokens(k.cacheRead), l: "read from cache" },
    { v: k.toCompaction == null ? "–" : tokens(k.toCompaction), l: "to compaction" },
  ];
  cells.push({ v: k.toolCalls ?? "–", l: "tool calls" }, k.mcpLive || k.mcpTotal == null ? { v: <>{k.mcpConnected ?? "–"}<small>/{k.mcpTotal ?? "–"}</small></>, l: "MCP connected" } : { v: k.mcpTotal, l: "MCP servers" });
  return (
    <section className="cx-card cx-kpis" aria-label="Totals">
      {cells.map((c, i) => <div className="cx-kpi" key={i}><div className="v">{c.v}</div><div className="lab">{c.l}</div></div>)}
    </section>
  );
}

// ---- growth ----------------------------------------------------------------------------------------

function niceStep(max: number): number {
  const steps = [5e3, 1e4, 2e4, 25e3, 5e4, 1e5, 2e5, 25e4, 5e5, 1e6, 2e6];
  return steps.find((s) => max / s <= 4) ?? 1e6;
}

function Growth({ model }: { model: ContextModel }) {
  const [ref, { w }] = useSize<HTMLDivElement>();
  const H = 112, pl = 46, pr = 18, pt = 24, pb = 18;
  const s = model.series;
  const W = Math.max(w, 320);
  const max = Math.max(1, ...s.map((p) => p.total));
  const step = niceStep(max);
  const top = Math.ceil(max / step) * step;
  const x = (i: number) => pl + (s.length <= 1 ? 0 : (i / (s.length - 1)) * (W - pl - pr));
  const y = (v: number) => pt + (1 - v / top) * (H - pt - pb);
  const line = s.map((p, i) => `${i ? "L" : "M"}${x(i).toFixed(1)},${y(p.total).toFixed(1)}`).join(" ");
  const area = s.length ? `${line} L${x(s.length - 1).toFixed(1)},${y(0)} L${x(0).toFixed(1)},${y(0)} Z` : "";
  const cache = s.map((p, i) => (p.cache_read == null ? null : `${x(i).toFixed(1)},${y(Math.min(p.cache_read, top)).toFixed(1)}`));
  const cachePath = cache.reduce<string>((d, pt2, i) => (pt2 == null ? d : `${d}${cache[i - 1] == null || i === 0 ? "M" : "L"}${pt2} `), "");
  const ticks: number[] = [];
  for (let v = 0; v <= top; v += step) ticks.push(v);
  const xt = s.length ? [0, 1, 2, 3, 4].map((k) => Math.round((k * (s.length - 1)) / 4)).filter((v, i, a) => a.indexOf(v) === i) : [];
  const first = s[0], last = s[s.length - 1];
  const clampX = (v: number) => Math.max(pl + 30, Math.min(W - pr - 30, v));
  return (
    <section className="cx-card cx-growth" aria-label="Growth of the context">
      <div className="cx-ct">
        <span className="lab">Grew over {last ? last.turn : 0} turn{last && last.turn === 1 ? "" : "s"}</span>
        <span className="cx-leg"><span><i />context total</span><span><i className="c" />cache read</span>{model.trims.length > 0 && <span><i className="t" />trim: tool results cleared</span>}</span>
        {first && last && s.length > 1 && <span className="sum">{tokens(first.total)} at turn {first.turn} → {tokens(last.total)} now</span>}
      </div>
      <div ref={ref} className="cx-chart">
        {s.length === 0 ? <div className="cx-none">No usage reported yet</div> : (
          <svg width={W} height={H} role="img" aria-label={`Context grew from ${tokens(first.total)} to ${tokens(last.total)} over ${s.length} turns`}>
            {ticks.map((t) => (
              <g key={t}><line className="gr" x1={pl} x2={W - pr} y1={y(t)} y2={y(t)} /><text className="t3 e" x={pl - 6} y={y(t) + 4}>{t === 0 ? "0" : tokens(t)}</text></g>
            ))}
            <path className="ar" d={area} />
            <path className="cl" d={cachePath} />
            <path className="tl2" d={line} />
            {model.trims.map((t) => {
              const i = s.findIndex((p) => p.turn === t.turn);
              if (i < 0) return null;
              return (
                <g key={t.turn}>
                  <line className="tl" x1={x(i)} x2={x(i)} y1={y(t.total) - 16} y2={y(t.total)} />
                  <circle className="td" cx={x(i)} cy={y(t.total)} r="4" />
                  <text className="t2 m" x={clampX(x(i))} y={y(t.total) - 20}>trim −{tokens(t.drop)}</text>
                </g>
              );
            })}
            <circle className="ld2" cx={x(s.length - 1)} cy={y(last.total)} r="4.5" />
            {(() => { const lx = x(s.length - 1); const nearLeft = lx < pl + 60; return <text className={nearLeft ? "tb" : "tb e"} x={nearLeft ? lx + 9 : lx + 2} y={Math.min(H - pb - 4, y(last.total) + (nearLeft ? 4 : 17))}>{tokens(last.total)}</text>; })()}
            {xt.map((i) => <text key={i} className="t3 m" x={i === 0 ? x(i) + 6 : i === s.length - 1 ? x(i) - 8 : x(i)} y={H - 4}>{i === 0 ? `turn ${s[i].turn}` : s[i].turn}</text>)}
          </svg>
        )}
      </div>
    </section>
  );
}

// ---- tools -----------------------------------------------------------------------------------------

const SHOWN_TOOLS = 8;

function Tools({ model, who }: { model: ContextModel; who: string }) {
  const rows = model.tools.slice(0, SHOWN_TOOLS);
  const maxC = Math.max(1, ...rows.map((r) => r.calls));
  const maxT = Math.max(1, ...rows.map((r) => r.tokens));
  const more = model.tools.length - rows.length;
  const calls = model.kpis.toolCalls ?? 0;
  return (
    <section className="cx-card cx-tools" aria-label="Tool calls">
      <div className="cx-ct"><span className="lab">Tool calls</span><span className="sum">{calls} call{calls === 1 ? "" : "s"} · {model.hasToolTokens ? `${tk(model.toolsTokens)} tokens (call + result)` : `tokens ${NR(who)}`}{more > 0 ? ` · ${more} more tool${more === 1 ? "" : "s"} not shown` : ""}</span></div>
      <div className="cx-tr hd"><span>TOOL</span><span>CALLS</span><span>TOKENS</span></div>
      <div className="cx-tbody">
      {rows.length === 0 && <div className="cx-none">No tool call yet</div>}
      {rows.map((r) => (
        <div className="cx-tr" key={r.label}>
          <span className="code nm" title={r.label}>{r.label}</span>
          <span className="cx-cell"><span className="num">{r.calls}</span><span className="bt"><span className="bf" style={{ width: `${(r.calls / maxC) * 100}%` }} /></span></span>
          <span className="cx-cell"><span className="num">{model.hasToolTokens ? tk(r.tokens) : "–"}</span><span className="bt"><span className="bf" style={{ width: `${(r.tokens / maxT) * 100}%` }} /></span></span>
        </div>
      ))}
      </div>
    </section>
  );
}

// ---- MCP -------------------------------------------------------------------------------------------

function Mcp({ model, who }: { model: ContextModel; who: string }) {
  const m = model.mcp;
  const total = Math.max(1, m.total);
  const w = (n: number) => `${(n / total) * 100}%`;
  const all = m.inContext + m.deferred;
  const maxTok = Math.max(1, ...m.top.map((s) => s.tokens));
  const noTok = !m.hasTokens;
  const left = m.top.slice(0, 4), right = m.top.slice(4, 8);
  const table = (rows: typeof m.top) => (
    <div className="cx-srv">
      <div className="cx-sr hd"><span>SERVER</span><span>TOOLS</span><span>TOKENS (DEFERRED)</span></div>
      {rows.map((s) => (
        <div className="cx-sr" key={s.name}><span className="nm" title={s.name}>{s.name}</span><span className="num">{s.tools === 0 && s.status !== "connected" ? "–" : s.tools}</span><span className="cx-cell"><span className="num">{s.tokens === 0 && (noTok || s.status !== "connected") ? (noTok ? "" : "–") : tk(s.tokens)}</span><span className="bt"><span className="bf" style={{ width: `${(s.tokens / maxTok) * 100}%` }} /></span></span></div>
      ))}
      {rows.length === 0 && <div className="cx-none">–</div>}
    </div>
  );
  return (
    <section className="cx-card cx-mcp" aria-label="MCP servers">
      <div className="cx-ct"><span className="lab">MCP</span><span className="sum">{m.total === 0 ? "no MCP server" : noTok && m.connectedTools === 0 ? `${m.total} server${m.total === 1 ? "" : "s"}` : `${m.connectedTools} tools on the connected servers`}</span></div>
      <div className="cx-mcols">
        <div>
          <div className="cx-sbar" role="img" aria-label={`${m.status.connected + m.status.used} connected or used, ${m.status.needsAuth} need login, ${m.status.pending + m.status.configured + m.status.other} other`}>
            <i className="ok" style={{ width: w(m.status.connected + m.status.used) }} /><i className="nl" style={{ width: w(m.status.needsAuth) }} /><i className="pe" style={{ width: w(m.status.pending + m.status.configured + m.status.other) }} />
          </div>
          <div className="cx-sleg">
            {m.status.connected > 0 || m.total === 0 ? <span><i className="ok" /><b>{m.status.connected}</b> connected</span> : null}
            {m.status.used > 0 && <span><i className="ok" /><b>{m.status.used}</b> used</span>}
            {m.status.configured > 0 && <span><i className="pe" /><b>{m.status.configured}</b> configured</span>}
            {m.status.needsAuth > 0 && <span><i className="nl" /><b>{m.status.needsAuth}</b> need login</span>}
            {m.status.pending > 0 && <span><i className="pe" /><b>{m.status.pending}</b> pending</span>}
            {m.status.other > 0 && <span><b>{m.status.other}</b> other</span>}
          </div>
          {table(left)}
        </div>
        <div>
          <div className={`cx-dbar${noTok ? " nr" : ""}`} role="img" aria-label={noTok ? `MCP tool tokens ${NR(who)}` : `${tk(m.inContext)} in context, ${tk(m.deferred)} deferred`}>
            {!noTok && <><i className="in" style={{ width: `${Math.max(2, (m.inContext / Math.max(1, all)) * 100)}%` }} /><i className="df" /></>}
          </div>
          <div className="cx-sleg">
            {noTok ? <span>MCP tool tokens: {NR(who)}</span> : <>
              <span><i className="ok" />in context <b>{tk(m.inContext)}</b> <em>({tk(m.loaded)} tools + {tk(m.instructions)} instructions)</em></span>
              <span><b>{tk(m.deferred)}</b> deferred</span>
            </>}
          </div>
          {table(right)}
        </div>
      </div>
    </section>
  );
}

// ---- on demand, memory -----------------------------------------------------------------------------

function OnDemand({ model, who }: { model: ContextModel; who: string }) {
  const total = Math.max(1, model.deferred.reduce((a, d) => a + d.tokens, 0));
  return (
    <section className="cx-card cx-demand" aria-label="Loaded on demand">
      <div className="cx-ct"><span className="lab">Loaded on demand (deferred)</span><span className="sum">not in the {tokens(model.total)}</span></div>
      <div className="cx-dm">
        {model.deferred.map((d) => <div key={d.id} className="seg" style={{ flex: `${Math.max(d.tokens, total * 0.08)} 1 96px` }}><span>{d.label}</span> <b>{tk(d.tokens)}</b></div>)}
        {model.deferred.length === 0 && <div className="seg nr">{model.notReported.has("deferred") ? `Deferred tools: ${NR(who)}` : "Nothing deferred"}</div>}
      </div>
      <p>{model.deferred.length ? "Left MCP tools, right system tools. ToolSearch pulls a tool in when used." : "Tools an agent loads only when it needs them show here."}</p>
    </section>
  );
}

function Memory({ model, who }: { model: ContextModel; who: string }) {
  const files = model.memory.slice(0, 2);
  const stat = (v: { count: number; tokens: number } | null, l: string, id: string) => (
    <div className="cx-st" title={v ? undefined : NR(who)}><div className="v">{v ? v.count : "–"} <small>{v ? tk(v.tokens) : model.notReported.has(id) ? "not reported" : ""}</small></div><div className="lab">{l}</div></div>
  );
  return (
    <section className="cx-card cx-memory" aria-label="Memory, skills and agents">
      <div className="cx-ct"><span className="lab">Memory, skills and agents</span></div>
      {files.map((f) => (
        <div className="cx-mf" key={f.path}><b className="code">{f.path.replace(/^.*\//, "")}</b><span className="code p" title={f.path}>{f.path}</span><span className="cx-chip">{f.kind}</span><span className="num">{tk(f.tokens)}</span></div>
      ))}
      {model.memory.length > files.length && <div className="cx-more">+{model.memory.length - files.length} more memory files</div>}
      {model.memory.length === 0 && <div className="cx-mf"><span className="cx-none">{model.notReported.has("memory_files") ? `Memory files: ${NR(who)}` : "No memory file loaded"}</span></div>}
      <div className="cx-stats">{stat(model.skills, "SKILLS", "skills")}{stat(model.agents, "AGENTS", "custom_agents")}{stat(model.commands, "COMMANDS", "slash_commands")}</div>
    </section>
  );
}

// ---- the memory map (left column) ------------------------------------------------------------------

const rowClass = (r: StackRow): string => {
  if (r.group === "messages") return { user: "m-us", assistant: "m-as", tool_calls: "m-tc", tool_results: "m-tr", attachments: "m-at" }[r.id] ?? "m-us";
  return { system_prompt: "s-sp", system_tools: "s-st", mcp_tools: "s-ml", mcp_instructions: "s-mi", custom_agents: "s-ag", memory_files: "s-me", skills: "s-sk" }[r.id] ?? "s-st";
};

function MemoryMap({ model, who, max: givenMax, loaded }: { model: ContextModel | null; who: string; max: number | null; loaded: boolean }) {
  const [ref, { h }] = useSize<HTMLDivElement>();
  const H = Math.max(h, 760);
  const max = model?.max || givenMax || 0;
  const barX = 138, barW = 20, barTop = 60, barH = 232, barBot = barTop + barH;
  const total = model?.total ?? 0;
  const hasLine = !!model?.compaction;
  const compactAt = model?.compactAt ?? 0.8; // where the line, or its "not reported" note, sits
  const limY = barTop + barH * (1 - compactAt);
  // a limit near the top leaves no room above it for the buffer's two lines: they go under the limit's label
  const tight = limY - barTop < 44;
  const compY = limY + 16;
  const bufY = tight ? compY + 17 : barTop + 12;
  const usedH = max > 0 ? Math.max(3, barH * (total / max)) : 0;
  const usedTop = barBot - usedH;
  const stackX = 104, stackW = 80, stackTop = 352, stackBot = H - 18, S = stackBot - stackTop;
  const stack = model?.stack ?? [];
  const hs = rowHeights(stack.map((r) => r.tokens), S, 3);
  // rows are drawn from the bottom up
  let acc = stackBot;
  const rects = stack.map((r, i) => { const y1 = acc; acc -= hs[i]; return { r, y: acc, h: hs[i], c: acc + hs[i] / 2, y1 }; });
  // labels run top to bottom
  const topDown = [...rects].reverse();
  const ly = layoutLabels(topDown.map((q) => q.c), 27, stackTop + 8, stackBot - 8);
  const msg = rects.filter((q) => q.r.group === "messages");
  const zoom = model ? zoomFactor(total, max, barH, S) : 1;
  const free = model?.threshold != null ? Math.max(0, model.threshold - total) : 0;
  const def = model?.deferred ?? [];
    const defH = rowHeights(def.map((d) => d.tokens), S, 30);
  let dy = stackTop;
  const ticks = max > 0 ? [max, max / 2, max / 4, 0] : [];
  return (
    <div ref={ref} className="cx-mapwrap">
      <svg width="340" height={H} className="cx-map" role="img" aria-label={model ? `Context window: ${tokens(total)} of ${tokens(max)} used` : "Context window"}>
        <defs>
          <pattern id="cx-hatch" width="6" height="6" patternUnits="userSpaceOnUse" patternTransform="rotate(45)"><line x1="0" y1="0" x2="0" y2="6" className="hl2" /></pattern>
        </defs>
        <text className="cap" x="20" y="28">Context window</text>
        <text className="t3" x="20" y="46">{max > 0 ? `${tokens(max)} tokens, full scale at top` : "size not reported yet"}</text>
        {max > 0 && (
          <g>
            <rect className="free" x={barX} y={barTop} width={barW} height={barH} />
            {model && hasLine && compactAt < 1 && <rect fill="url(#cx-hatch)" className="hb" x={barX} y={barTop} width={barW} height={Math.max(0, limY - barTop)} />}
            <rect className="outline" x={barX} y={barTop} width={barW} height={barH} />
            {total > 0 && <rect className="used" x={barX} y={usedTop} width={barW} height={usedH} />}
            {ticks.map((t) => {
              const ty = barBot - (t / max) * barH;
              return <g key={t} className="tickl"><line x1={barX - 6} x2={barX} y1={ty} y2={ty} /><text className="t3 e" x={barX - 9} y={ty + 4}>{t === 0 ? "0" : tokens(t)}</text></g>;
            })}
            {model && (
              <>
                {/* a limit near the top leaves no room under the buffer's two lines: the label goes below them */}
                {hasLine ? <>
                  <line className="lim" x1="18" x2="322" y1={limY} y2={limY} />
                  <text className="attn e" x="322" y={compY}>COMPACTS AT {Math.round(compactAt * 100)}% · {tk(model.threshold ?? 0)}</text>
                </> : <text className="t3 e" x="322" y={compY}>compaction: not reported</text>}
                {model.buffer > 0 && <><text className="t2" x={barX + barW + 12} y={bufY}>autocompact buffer · {tk(model.buffer)}</text><text className="t3" x={barX + barW + 12} y={bufY + 14}>hatched, above the limit</text></>}
                {free > 0 && usedTop - limY > (tight ? 110 : 52) && hasLine && <><text className="tb" x={barX + barW + 12} y={Math.max((limY + usedTop) / 2 - 2, tight ? bufY + 46 : 0)}>{tk(free)} free</text><text className="t2" x={barX + barW + 12} y={Math.max((limY + usedTop) / 2 + 13, tight ? bufY + 61 : 0)}>to compaction</text></>}
                <text className="tb" x={barX + barW + 12} y={Math.min(usedTop + 10, barBot - 14)}>{tokens(total)} used</text>
                <text className="t2" x={barX + barW + 12} y={Math.min(usedTop + 24, barBot)}>{pctText((total * 100) / max)} of the window</text>
              </>
            )}
          </g>
        )}
        {model && stack.length > 0 && (
          <g>
            <polygon className="funnel" points={`${barX},${barBot} ${barX + barW},${barBot} ${stackX + stackW},${stackTop} ${stackX},${stackTop}`} />
            <line className="fl" x1={barX} y1={barBot} x2={stackX} y2={stackTop} /><line className="fl" x1={barX + barW} y1={barBot} x2={stackX + stackW} y2={stackTop} />
            <text className="t3 e" x="324" y={(barBot + stackTop) / 2 + 4}>zoomed ×{zoom >= 10 ? Math.round(zoom) : +zoom.toFixed(1)}, used part only</text>
            {rects.map((q) => <rect key={q.r.id} className={`${rowClass(q.r)} rw`} x={stackX} y={q.y} width={stackW} height={q.h} />)}
            {topDown.map((q, i) => (
              <g key={q.r.id}>
                <path className="ld" d={`M${stackX + stackW},${q.c} L${stackX + stackW + 12},${ly[i]} L${stackX + stackW + 20},${ly[i]}`} />
                <text className="tb" x={stackX + stackW + 24} y={ly[i] - 1}>{q.r.label}</text>
                <text className="tv" x={stackX + stackW + 24} y={ly[i] + 12}>{tk(q.r.tokens)} · {pctText(q.r.pctWindow)}</text>
              </g>
            ))}
            {msg.length > 0 && (() => {
              const y1 = msg[msg.length - 1].y, y2 = msg[0].y1;
              return (
                <g>
                  <path className="br" d={`M${stackX - 5},${y1} L${stackX - 9},${y1} L${stackX - 9},${y2} L${stackX - 5},${y2}`} />
                  <text className="tb2 m" transform={`rotate(-90 ${stackX - 18} ${(y1 + y2) / 2})`} x={stackX - 18} y={(y1 + y2) / 2 + 4}>MESSAGES · {tk(model.messagesTotal)} · {pctText((model.messagesTotal * 100) / max)}</text>
                </g>
              );
            })()}
          </g>
        )}
        {model && (
          <g>
            <text className="cap" x="16" y={stackTop - 26}>Deferred</text>
            <text className="cap" x="16" y={stackTop - 12}>on demand</text>
            {def.length === 0 && (
              <g>
                <rect className="gh" x="16" y={stackTop} width="56" height={S} />
                <text className="t3 m" x="44" y={stackTop + S / 2 - 6}>not</text>
                <text className="t3 m" x="44" y={stackTop + S / 2 + 8}>reported</text>
                <title>Deferred tools: {NR(who)}</title>
              </g>
            )}
            {def.map((d, i) => {
              const y = dy; dy += defH[i];
              const words = d.label.split(" ");
              const lines = words.length > 1 && defH[i] > 54 ? [words.slice(0, -1).join(" "), words[words.length - 1]] : [d.label];
              const cy = y + defH[i] / 2;
              return (
                <g key={d.id}>
                  <rect className="gh" x="16" y={y} width="56" height={defH[i]} />
                  {lines.map((t, k) => <text key={k} className="t2 m" x="44" y={cy + (k - (lines.length - 1) / 2) * 12 - 4}>{t}</text>)}
                  <text className="tb m" x="44" y={cy + (lines.length - 1) * 6 + 11}>{tk(d.tokens)}</text>
                </g>
              );
            })}
          </g>
        )}
        {!model && loaded && (
          <text className="t3" x="20" y={barBot + 40}>The stack appears after the first turn.</text>
        )}
        {model && stack.length === 0 && (
          <text className="t3" x="20" y={barBot + 40}>{NR(who)}</text>
        )}
      </svg>
    </div>
  );
}
