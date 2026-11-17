// The right side of the Context window: KPIs, growth, tool calls, MCP, loaded on demand, memory. ONE layout for every
// agent: each panel is always there at the same size; data an agent does not report is said so in one quiet line in
// place (never a big empty box). Lists fill row by row in as many columns as the width holds.
import { memo, type ReactNode } from "react";
import { tokens } from "../../format";
import { fillColumns, growthGeometry } from "../../state/contextGeometry";
import { panelNote, tk, type ContextModel, type Origins } from "../../state/contextModel";
import { useSize } from "./useSize";

const NR = (who: string) => `not reported by ${who}`;
const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;
/** List rows per column; lists use 2 columns, 3 from a 1600 px wide window. */
const ROWS = 4;
const colsFor = (w: number) => (w >= 1240 ? 3 : 2);

/** A card's head: its label, the quiet source note (contract C2) and the summary on the right. */
function Head({ label, note, sum }: { label: string; note?: string | null; sum?: ReactNode }) {
  return (
    <div className="cx-ct">
      <span className="lab">{label}</span>
      {note && <span className="cx-src">{note}</span>}
      {sum != null && <span className="sum">{sum}</span>}
    </div>
  );
}

// ---- KPIs ------------------------------------------------------------------------------------------------------

export const Kpis = memo(function Kpis({ model, who }: { model: ContextModel | null; who: string }) {
  const k = model?.kpis;
  const dash = <span className="cx-na" title={model ? NR(who) : "after the first turn"}>–</span>;
  const cells: { v: ReactNode; l: string }[] = [
    { v: k ? tokens(k.used) : dash, l: model?.max ? `used of ${tokens(model.max)}` : "used" },
    { v: k?.pctWindow == null ? dash : <>{k.pctWindow < 1 && k.pctWindow > 0 ? "<1" : Math.round(k.pctWindow)}<small>%</small></>, l: "of the window" },
    { v: k?.cacheRead == null ? dash : tokens(k.cacheRead), l: "read from cache" },
    { v: k?.toCompaction == null ? dash : tokens(k.toCompaction), l: "to compaction" },
    { v: k?.toolCalls == null ? dash : k.toolCalls, l: "tool calls" },
    k && (k.mcpLive || k.mcpTotal == null) ? { v: <>{k.mcpConnected ?? "–"}<small>/{k.mcpTotal ?? "–"}</small></>, l: "MCP connected" } : { v: k?.mcpTotal ?? dash, l: "MCP servers" },
  ];
  return (
    <section className="cx-card cx-kpis" aria-label="Totals">
      {cells.map((c, i) => <div className="cx-kpi" key={i}><div className="v">{c.v}</div><div className="lab">{c.l}</div></div>)}
    </section>
  );
});

// ---- growth ----------------------------------------------------------------------------------------------------

export const Growth = memo(function Growth({ model, note }: { model: ContextModel | null; note: string | null }) {
  const [ref, { w, h }] = useSize<HTMLDivElement>();
  const s = model?.series ?? [];
  const W = Math.max(w, 240), H = Math.max(h, 90);
  const g = growthGeometry(s, model?.trims ?? [], W, H);
  const first = s[0], last = s[s.length - 1];
  const turns = model?.turns ?? 0;
  const perCall = s.length > turns;
  const title = turns === 0 ? "Growth" : `Grew over ${plural(turns, "turn")}`;
  const sum = !last ? null : s.length === 1 || first.total === last.total && turns === 1
    ? `${tokens(last.total)} after turn ${last.turn}`
    : `${tokens(first.total)} at turn ${first.turn} → ${tokens(last.total)} now${perCall ? ` · ${plural(s.length, "model call")}` : ""}`;
  return (
    <section className="cx-card cx-growth" aria-label="Growth of the context">
      <div className="cx-ct">
        <span className="lab">{title}</span>
        {note && <span className="cx-src">{note}</span>}
        <span className="cx-leg"><span><i />context total</span><span><i className="c" />cache read</span>{(model?.trims.length ?? 0) > 0 && <span><i className="t" />trim: tool results cleared</span>}</span>
        {sum && <span className="sum">{sum}</span>}
      </div>
      <div ref={ref} className="cx-chart">
        <svg width={W} height={H} role="img" aria-label={last ? `Context: ${tokens(first.total)} at turn ${first.turn}, ${tokens(last.total)} now` : "No turn has finished yet"}>
          {g.grid.map((y, i) => <line key={i} className="gr" x1={g.plot.l} x2={g.plot.r} y1={y} y2={y} />)}
          {g.area && <path className="ar" d={g.area} />}
          {g.cache && <path className="cl" d={g.cache} />}
          {g.line && <path className="tl2" d={g.line} />}
          {g.trims.map((t, i) => (
            <g key={i}>
              <line className="tl" x1={t.x} x2={t.x} y1={Math.min(t.y0, t.y) - 2} y2={t.y} />
              <circle className="td" cx={t.x} cy={t.y} r="3.5" />
            </g>
          ))}
          {g.last && <circle className="ld2" cx={g.last.x} cy={g.last.y} r="4" />}
          {g.texts.map((t) => <text key={t.id} className={t.cls} textAnchor={t.anchor === "start" ? undefined : t.anchor} x={t.x.toFixed(1)} y={t.y.toFixed(1)}>{t.text}</text>)}
          {!last && <text className="t3" textAnchor="middle" x={(g.plot.l + g.plot.r) / 2} y={(g.plot.t + g.plot.b) / 2}>{(model?.turn ?? 0) > 0 ? "No context size reported for its turns" : "The first point arrives when the first turn ends"}</text>}
        </svg>
      </div>
    </section>
  );
});

// ---- tool calls ------------------------------------------------------------------------------------------------

export const Tools = memo(function Tools({ model, who, note }: { model: ContextModel | null; who: string; note: string | null }) {
  const [ref, { w }] = useSize<HTMLDivElement>();
  const cols = colsFor(w);
  const all = model?.tools ?? [];
  const columns = fillColumns(all, cols, ROWS);
  const shown = columns.reduce((a, c) => a + c.length, 0);
  const maxC = Math.max(1, ...all.map((r) => r.calls));
  const maxT = Math.max(1, ...all.map((r) => r.tokens));
  const calls = model?.kpis.toolCalls ?? 0;
  const tokHas = !!model?.hasToolTokens;
  const more = all.length - shown;
  const sum = !model ? null : <>{plural(calls, "call")} · {tokHas ? `${model.toolTokensEst ? "≈" : ""}${tk(model.toolsTokens)} tokens (call + result${model.toolTokensEst ? ", aura estimate" : ""})` : `tokens ${NR(who)}`}{more > 0 ? ` · ${more} more not shown` : ""}</>;
  return (
    <section className="cx-card cx-tools" aria-label="Tool calls">
      <Head label="Tool calls" note={note} sum={sum} />
      <div ref={ref} className="cx-cols" style={{ gridTemplateColumns: `repeat(${cols}, minmax(0, 1fr))` }}>
        {Array.from({ length: cols }, (_, c) => (
          <div className="cx-col-list" key={c}>
            <div className={`cx-tr hd${tokHas ? "" : " nt"}`} aria-hidden={c >= columns.length || undefined} style={c >= columns.length ? { visibility: "hidden" } : undefined}><span>Tool</span><span className="r">Calls</span><span />{tokHas && <><span className="r">Tokens</span><span /></>}</div>
            {(columns[c] ?? []).map((r) => {
              const mcp = r.label.startsWith("MCP · ");
              return (
                <div className={`cx-tr${tokHas ? "" : " nt"}`} key={r.label}>
                  <span className="code nm" title={r.label}>{r.label}</span>
                  <span className="num">{r.calls}</span>
                  <span className="cx-bt">{r.calls > 0 && <span className={`cx-bf ${mcp ? "k-mcp" : "k-sys"}`} style={{ width: `${(r.calls / maxC) * 100}%` }} />}</span>
                  {tokHas && <>
                    <span className="num">{r.est ? "≈" : ""}{tk(r.tokens)}</span>
                    <span className="cx-bt">{r.tokens > 0 && <span className="cx-bf k-msg" style={{ width: `${(r.tokens / maxT) * 100}%` }} />}</span>
                  </>}
                </div>
              );
            })}
            {c === 0 && all.length === 0 && <div className="cx-none">{model ? "No tool call yet" : "Tool calls show here after the first turn"}</div>}
          </div>
        ))}
      </div>
    </section>
  );
});

// ---- MCP -------------------------------------------------------------------------------------------------------

const STATUS: Record<string, [string, string]> = {
  connected: ["ok", "connected"], used: ["ok", "used"], "needs-auth": ["nl", "needs login"], pending: ["pe", "pending"],
  configured: ["cf", "configured"], failed: ["fl", "failed"], disabled: ["cf", "disabled"],
};

export const Mcp = memo(function Mcp({ model, who, note }: { model: ContextModel | null; who: string; note: string | null }) {
  const [ref, { w }] = useSize<HTMLDivElement>();
  const cols = colsFor(w);
  const m = model?.mcp;
  const st = m?.status;
  const total = Math.max(1, m?.total ?? 0);
  const pct = (n: number) => `${(n / total) * 100}%`;
  const noTok = !m?.hasTokens;
  const perServer = !!m?.serverTokens;
  const servers = m?.all ?? [];
  const columns = fillColumns(servers, cols, ROWS);
  const shown = columns.reduce((a, c) => a + c.length, 0);
  const maxTok = Math.max(1, ...servers.map((s) => s.tokens));
  const maxTools = Math.max(1, ...servers.map((s) => s.tools));
  const all = (m?.inContext ?? 0) + (m?.deferred ?? 0);
  const sum = !m ? null : m.total === 0 ? "no MCP server" : <>{plural(m.total, "server")}{m.connectedTools > 0 ? ` · ${plural(m.connectedTools, "tool")} on the connected ones` : ""}{servers.length > shown ? ` · ${servers.length - shown} more not shown` : ""}</>;
  const legend: [string, number, string][] = st ? ([
    ["ok", st.connected, "connected"], ["ok", st.used, "used"], ["nl", st.needsAuth, "need login"], ["pe", st.pending, "pending"],
    ["cf", st.configured, "configured"], ["fl", st.failed, "failed"], ["cf", st.other, "other"],
  ] as [string, number, string][]).filter(([, n]) => n > 0) : [];
  return (
    <section className="cx-card cx-mcp" aria-label="MCP servers">
      <Head label="MCP" note={note} sum={sum} />
      <div className="cx-mrow">
        <div>
          <div className="cx-sbar" role="img" aria-label={legend.map(([, n, l]) => `${n} ${l}`).join(", ") || "no MCP server"}>
            {st && m!.total > 0 && <>
              <i className="ok" style={{ width: pct(st.connected + st.used) }} /><i className="nl" style={{ width: pct(st.needsAuth) }} />
              <i className="pe" style={{ width: pct(st.pending) }} /><i className="fl" style={{ width: pct(st.failed) }} /><i className="cf" style={{ width: pct(st.configured + st.other) }} />
            </>}
          </div>
          <div className="cx-sleg">
            {legend.length ? legend.map(([c, n, l]) => <span key={l}><i className={c} /><b>{n}</b> {l}</span>) : <span className="cx-na">{m ? `No MCP server configured for ${who}` : "MCP servers show here after the first turn"}</span>}
          </div>
        </div>
        <div>
          {noTok ? <>
            <div className="cx-sbar" />
            <div className="cx-sleg">{m && <span className="cx-na">MCP tool tokens: {NR(who)}</span>}</div>
          </> : <>
            <div className="cx-sbar" role="img" aria-label={`${tk(m!.inContext)} in context, ${tk(m!.deferred)} deferred`}>
              <i className="in" style={{ width: `${Math.max(1.5, (m!.inContext / Math.max(1, all)) * 100)}%` }} /><i className="df" />
            </div>
            <div className="cx-sleg"><span><i className="in" />in context <b>{tk(m!.inContext)}</b> <em>({tk(m!.loaded)} tools + {tk(m!.instructions)} instructions)</em></span><span><i className="df" /><b>{tk(m!.deferred)}</b> deferred</span></div>
          </>}
        </div>
      </div>
      <div ref={ref} className="cx-cols" style={{ gridTemplateColumns: `repeat(${cols}, minmax(0, 1fr))` }}>
        {Array.from({ length: cols }, (_, c) => (
          <div className="cx-col-list" key={c}>
            <div className="cx-sr hd" style={c >= columns.length ? { visibility: "hidden" } : undefined} aria-hidden={c >= columns.length || undefined}><span>Server</span><span className="r">Tools</span><span className="r">{perServer ? "Tokens" : ""}</span><span /></div>
            {(columns[c] ?? []).map((s) => {
              const [cls, said] = STATUS[s.status] ?? ["cf", s.status];
              const known = s.tools > 0 || s.status === "connected";
              return (
                <div className="cx-sr" key={s.name}>
                  <span className="nm" title={`${s.name} · ${said}`}><i className={`dot ${cls}`} aria-label={said} />{s.name}</span>
                  <span className="cnt">{known ? plural(s.tools, "tool") : <span className="cx-na">–</span>}</span>
                  <span className="num">{!perServer ? "" : s.tokens > 0 ? tk(s.tokens) : <span className="cx-na">–</span>}</span>
                  <span className="cx-bt">{(perServer ? s.tokens : s.tools) > 0 && <span className="cx-bf k-mcp" style={{ width: `${perServer ? (s.tokens / maxTok) * 100 : (s.tools / maxTools) * 100}%` }} />}</span>
                </div>
              );
            })}
          </div>
        ))}
      </div>
    </section>
  );
});

// ---- loaded on demand, memory ----------------------------------------------------------------------------------

export const OnDemand = memo(function OnDemand({ model, who, note }: { model: ContextModel | null; who: string; note: string | null }) {
  const d = model?.deferred ?? [];
  const total = Math.max(1, d.reduce((a, x) => a + x.tokens, 0));
  const nr = !!model?.notReported.has("deferred");
  return (
    <section className="cx-card cx-demand" aria-label="Loaded on demand">
      <Head label="Loaded on demand (deferred)" note={note} sum={model ? `not in the ${tokens(model.total)}` : null} />
      {d.length > 0 ? (
        <div className="cx-ghost">
          {d.map((x) => <div key={x.id} style={{ flex: `${Math.max(x.tokens, total * 0.12)} 1 0` }} title={`${x.label}: ${tk(x.tokens)}`}>{x.tokens >= total * 0.25 && <span>{x.label}</span>}<b>{tk(x.tokens)}</b></div>)}
        </div>
      ) : (
        <div className="cx-line">{!model ? "Deferred tools show here after the first turn" : nr ? `Deferred tools: ${NR(who)}` : "Nothing deferred: every tool is loaded"}</div>
      )}
      <p className="cx-note">{d.length > 1 ? "Left MCP tools, right system tools. ToolSearch pulls one in when used." : "Tools loaded only when needed stay out of the context until then."}</p>
    </section>
  );
});

export const Memory = memo(function Memory({ model, who, note }: { model: ContextModel | null; who: string; note: string | null }) {
  const files = model?.memory ?? [];
  const show = files.length > 2 ? files.slice(0, 1) : files;
  const rest = files.slice(show.length);
  const stat = (v: { count: number; tokens: number } | null, l: string, id: string) => (
    <div className="cx-st">
      <div className="v">{v ? v.count : <span className="cx-na">–</span>}<small>{v ? ` ${tk(v.tokens)}` : model?.notReported.has(id) ? " not reported" : ""}</small></div>
      <div className="lab">{l}</div>
    </div>
  );
  return (
    <section className="cx-card cx-memory" aria-label="Memory, skills and agents">
      <Head label="Memory, skills and agents" note={note} sum={files.length ? `${plural(files.length, "memory file")} · ${tk(files.reduce((a, f) => a + f.tokens, 0))}` : null} />
      <div className="cx-files">
        {show.map((f) => (
          <div className="cx-mf" key={f.path}><b className="code">{f.path.replace(/^.*[\\/]/, "")}</b><span className="code p" title={f.path}>{f.path}</span><span className="cx-chip">{f.kind}</span><span className="num">{tk(f.tokens)}</span></div>
        ))}
        {rest.length > 0 && <div className="cx-mf more"><span className="p">+{plural(rest.length, "more memory file")}</span><span className="num">{tk(rest.reduce((a, f) => a + f.tokens, 0))}</span></div>}
        {files.length === 0 && <div className="cx-mf"><span className="cx-line">{!model ? "Memory files show here after the first turn" : model.notReported.has("memory_files") ? `Memory files: ${NR(who)}` : "No memory file loaded"}</span></div>}
      </div>
      <div className="cx-stats">{stat(model?.skills ?? null, "skills", "skills")}{stat(model?.agents ?? null, "agents", "custom_agents")}{stat(model?.commands ?? null, "commands", "slash_commands")}</div>
    </section>
  );
});

/** The panels' source notes from the view's origins (contract C2); all null without them. */
export function notes(origins: Origins | undefined, who: string) {
  return {
    map: panelNote(origins, ["categories", "messages"], who),
    growth: panelNote(origins, ["total"], who),
    tools: panelNote(origins, ["tools"], who),
    mcp: panelNote(origins, ["mcp"], who),
    demand: panelNote(origins, ["categories"], who),
    memory: panelNote(origins, ["memory", "skills", "agents", "commands"], who),
  };
}
