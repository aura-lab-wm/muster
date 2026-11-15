import { Fragment, useEffect, useMemo, useRef, useState } from "react";
import { api, ApiError } from "../api/client";
import type { PermOption, Route } from "../api/types";
import { Chip, ContextRing, MiniRing, Rich, StatusGlyph } from "../components/ui";
import { DiffDialog, DiffLines } from "../components/DiffDialog";
import { ageOf, clock, isEnded, pad2, pct, price, resetDate, seconds, sessionHeadline, sessionRight, startAgainHref, tokens, usd } from "../format";
import { go, href } from "../route";
import { contextTape, ganttOf, initSession, needsYou, permissionVerb, turnTokensPerSec, type Item, type SessionState, type TraceRow, type Turn } from "../state/events";
import { useRoutes } from "../state/routes";
import { useAsync, useStore, type History, type SessionRow } from "../state/store";

const PROVIDER: Record<string, string> = { claude: "Anthropic", codex: "OpenAI", grok: "xAI" };
const ringColor = (s: SessionRow) =>
  s.status === "streaming" ? "var(--cache)" : s.status === "waiting" ? "var(--attn)" : s.status === "done" ? "var(--bar)" : "var(--ink-3)";

function errText(e: unknown): string {
  return e instanceof ApiError || e instanceof Error ? e.message : String(e);
}

// ---------------------------------------------------------------------------------------------
export function SessionsScreen({ id, onPalette }: { id: string | null; onPalette?: () => void }) {
  void onPalette;
  const { sessions, logs, hist, select } = useStore();
  const current = useMemo(() => {
    if (id) return sessions.find((s) => s.id === id) ?? null;
    return sessions.find((s) => s.needs_you) ?? sessions.find((s) => s.status === "streaming") ?? sessions[0] ?? null;
  }, [sessions, id]);
  // The open session's transcript is loaded now (an ended one is not fetched before it is opened).
  const currentId = current?.id ?? null;
  useEffect(() => {
    select(currentId);
  }, [currentId, select]);

  return (
    <div className="cols" style={{ display: "grid", gridTemplateColumns: "272px minmax(0, 1fr) 352px", minHeight: 0 }}>
      <Rail current={current?.id ?? null} />
      {current ? (
        <Fragment key={current.id}>
          <SessionView summary={current} log={logs[current.id]} hist={hist[current.id]} />
          <Inspector summary={current} log={logs[current.id]} hist={hist[current.id]} />
        </Fragment>
      ) : (
        <>
          <NoSession />
          <aside className="side" style={{ borderLeft: "1px solid var(--line)" }} />
        </>
      )}
    </div>
  );
}

function NoSession() {
  return (
    <main style={{ display: "grid", placeItems: "center", color: "var(--ink-3)" }}>
      <div style={{ textAlign: "center" }}>
        <div className="num" style={{ fontSize: 30, marginBottom: 10 }}>No sessions yet</div>
        <div style={{ marginBottom: 16 }}>Start one with an agent, a build and a route.</div>
        <button className="btn fill lg" onClick={() => go("start")}>New session <kbd>⌘T</kbd></button>
      </div>
    </main>
  );
}

// ---- rail ------------------------------------------------------------------------------------
function Rail({ current }: { current: string | null }) {
  const { sessions, logs, money, say } = useStore();
  // A permission request left open in an ended session's log is history, not something to answer.
  const inbox = needsYou(logs).filter((x) => sessions.find((s) => s.id === x.session)?.needs_you);
  const liveRows = sessions.filter((s) => !isEnded(s));
  const earlier = sessions.filter(isEnded);
  const [showAll, setShowAll] = useState(false);
  const shown = showAll || earlier.length <= EARLIER_CAP ? earlier : earlier.slice(0, EARLIER_CAP);
  const live = liveRows.length;
  const today = money?.charged.total_usd;
  const w5 = money?.plan_windows.find((w) => /5/.test(w.window));
  const wk = money?.plan_windows.find((w) => /week/i.test(w.window));
  const [busy, setBusy] = useState<string | null>(null);

  const decide = async (sid: string, rid: string, opt: PermOption) => {
    setBusy(rid);
    try { await api.permission(sid, rid, opt); } catch (e) { say(errText(e)); } finally { setBusy(null); }
  };

  return (
    <aside className="side" aria-label="Sessions" style={{ display: "flex", flexDirection: "column", minHeight: 0, background: "var(--panel)", borderRight: "1px solid var(--line)" }}>
      <div style={{ padding: "16px 16px 10px", display: "flex", justifyContent: "space-between", alignItems: "baseline" }}>
        <span className="lbl" style={{ color: "var(--attn)" }}>Needs you</span>
        <span className="code" style={{ fontSize: 11, fontWeight: 600, color: "var(--attn)" }}>{inbox.length}</span>
      </div>
      <div style={{ maxHeight: "38%", overflow: "auto", flex: "none" }}>
        {inbox.length === 0 && <div style={{ margin: "0 16px 8px", fontSize: 12.5, color: "var(--ink-3)" }}>Nothing is waiting on you.</div>}
        {inbox.map(({ session, perm }) => {
          const sum = sessions.find((s) => s.id === session);
          const waited = sum ? Math.max(0, Math.round((Date.now() - Date.parse(sum.started_at) - perm.t) / 1000)) : 0;
          const opts = perm.options;
          return (
            <div key={perm.id} data-perm={perm.id} style={{ margin: "0 12px 8px", padding: "13px 14px", background: "var(--bg)", border: "1px solid var(--attn)", boxShadow: "0 0 0 1px var(--line-2)" }}>
              <div style={{ display: "flex", alignItems: "center", gap: 8, fontSize: 13.5 }}>
                <span className="glyph wait" aria-hidden="true" style={{ width: 8, height: 8 }} />
                <b style={{ }}>{sum ? sum.agent : session}</b>
                <span style={{ color: "var(--ink-3)", whiteSpace: "nowrap", overflow: "hidden", textOverflow: "ellipsis", minWidth: 0 }}>{sum?.route.replace(/^claude-/, "")}</span>
                <span style={{ flex: 1 }} />
                <span className="code" style={{ fontSize: 10.5, color: "var(--ink-3)" }}>{Math.floor(waited / 60)}:{pad2(waited % 60)}</span>
              </div>
              <div style={{ margin: "8px 0 4px", fontSize: 13, color: "var(--ink-2)" }}>{permissionVerb(perm.tool)}</div>
              <div className="code" style={{ padding: "7px 9px", background: "var(--sunken)", fontSize: 12, color: "var(--ink)", marginBottom: 11, overflowWrap: "anywhere" }}>{perm.title}</div>
              <div style={{ display: "grid", gridTemplateColumns: "repeat(2, minmax(0, 1fr))", gap: 6 }}>
                {opts.includes("allow_once") && <button className="btn sm fill" style={{ gridColumn: "1 / 3", justifyContent: "center" }} disabled={busy === perm.id} onClick={() => decide(session, perm.id, "allow_once")}>Allow once <kbd>⌘⏎</kbd></button>}
                {opts.includes("allow_always") && <button className="btn sm" style={{ justifyContent: "center" }} disabled={busy === perm.id} onClick={() => decide(session, perm.id, "allow_always")}>Always allow</button>}
                {opts.includes("reject_once") && <button className="btn sm" style={{ justifyContent: "center" }} disabled={busy === perm.id} onClick={() => decide(session, perm.id, "reject_once")}>Reject</button>}
                {opts.includes("reject_always") && !opts.includes("reject_once") && <button className="btn sm" style={{ justifyContent: "center" }} disabled={busy === perm.id} onClick={() => decide(session, perm.id, "reject_always")}>Never allow</button>}
              </div>
            </div>
          );
        })}
      </div>

      <div style={{ padding: "16px 16px 10px", display: "flex", justifyContent: "space-between", alignItems: "baseline", borderBottom: "1.5px solid var(--rule)" }}>
        <span className="lbl" style={{ color: "var(--ink)" }}>Sessions</span>
        <span className="code" style={{ fontSize: 10.5, color: "var(--ink-3)" }}>{sessions.length} · {live} live</span>
      </div>
      <div style={{ flex: 1, overflow: "auto" }}>
        <RailHead label="Live" n={liveRows.length} />
        {liveRows.length === 0 && <div style={{ margin: "0 16px 10px", fontSize: 12.5, color: "var(--ink-3)" }}>Nothing is running.</div>}
        {liveRows.map((s) => <RailRow key={s.id} s={s} current={current} />)}
        <RailHead label="Earlier" n={earlier.length} />
        {earlier.length === 0 && <div style={{ margin: "0 16px 10px", fontSize: 12.5, color: "var(--ink-3)" }}>No finished sessions yet.</div>}
        {shown.map((s) => <RailRow key={s.id} s={s} current={current} />)}
        {earlier.length > EARLIER_CAP && (
          <button className="btn sm" aria-expanded={showAll} style={{ margin: "10px 16px 14px" }} onClick={() => setShowAll((v) => !v)}>
            {showAll ? "Show fewer" : `Show all ${earlier.length}`}
          </button>
        )}
      </div>
      <div style={{ display: "grid", gridTemplateColumns: "repeat(3, minmax(0, 1fr))", borderTop: "1.5px solid var(--rule)" }}>
        <Stat v={today == null ? "–" : usd(today)} l="Today" />
        <Stat v={w5 ? `${Math.round(w5.used_pct)}%` : "–"} l="5 hours" border />
        <Stat v={wk ? `${Math.round(wk.used_pct)}%` : "–"} l="Week" border />
      </div>
    </aside>
  );
}

const EARLIER_CAP = 8;

function RailHead({ label, n }: { label: string; n: number }) {
  return (
    <div style={{ display: "flex", justifyContent: "space-between", alignItems: "baseline", padding: "12px 16px 6px", borderBottom: "1px solid var(--line)", background: "var(--panel)" }}>
      <span className="lbl" style={{ color: "var(--ink-2)" }}>{label}</span>
      <span className="code" style={{ fontSize: 10.5, color: "var(--ink-3)" }}>{n}</span>
    </div>
  );
}

function folderOf(cwd: string | undefined): string {
  const parts = (cwd ?? "").split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? "";
}

/** One line that tells two sessions on the same route apart: the first prompt, else the folder. */
function rowTitle(s: SessionRow): string {
  if (s.title) return s.title;
  const f = folderOf(s.cwd);
  if (isEnded(s)) return f ? `No prompt recorded · in ${f}` : "No prompt recorded";
  return "No prompt yet";
}

function RailRow({ s, current }: { s: SessionRow; current: string | null }) {
  const p = s.context ? pct(s.context.used, s.context.size) : 0;
  const ended = isEnded(s);
  const age = ageOf(ended ? (s.ended_at ?? s.started_at) : s.started_at);
  return (
    <a href={href("sessions", s.id)} className={`ss${s.id === current ? " on" : ""}`} style={{ textDecoration: "none" }} aria-current={s.id === current ? "true" : undefined}>
      <StatusGlyph status={s.status} />
      <span className="nm">{s.agent} <span>{modelOf(s, s.route.replace(/^claude-/, ""))}</span></span>
      <span className="code" style={{ fontSize: 10.5, color: s.status === "waiting" ? "var(--attn)" : "var(--ink-3)", whiteSpace: "nowrap" }}>{ended ? age : sessionRight(s)}</span>
      <span />
      <span title={s.title ?? undefined} style={{ gridColumn: "2 / 4", minWidth: 0, fontSize: 12.5, lineHeight: 1.35, color: "var(--ink-2)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{rowTitle(s)}</span>
      <span />
      <span style={{ display: "flex", alignItems: "center", gap: 8, gridColumn: "2 / 4", marginTop: 4 }}>
        <Chip billing={s.billing} />
        {ended && <span className="code" style={{ fontSize: 10.5, color: "var(--ink-3)", whiteSpace: "nowrap" }}>{s.turns} turn{s.turns === 1 ? "" : "s"}</span>}
        <span style={{ flex: 1 }} />
        {s.context && <><MiniRing pct={p} color={ringColor(s)} /><span className="code" style={{ fontSize: 10.5, color: "var(--ink-2)" }}>{Math.round(p)}%</span></>}
      </span>
    </a>
  );
}

/** "Opus 5.5" from the session label ("Claude Code · Opus 5.5 · Anthropic plan"), else the route id. */
function modelOf(s: SessionRow, fallback: string): string {
  const parts = s.label.split("·").map((x) => x.trim());
  return parts.length >= 2 ? parts[1] : fallback;
}

function Stat({ v, l, border }: { v: string; l: string; border?: boolean }) {
  return (
    <div style={{ padding: border ? "12px 14px" : "12px 16px", borderLeft: border ? "1px solid var(--line)" : undefined }}>
      <div className="num" style={{ fontSize: 18 }}>{v}</div>
      <div className="lbl" style={{ fontSize: 9 }}>{l}</div>
    </div>
  );
}

// ---- main ------------------------------------------------------------------------------------
function SessionView({ summary, log, hist }: { summary: SessionRow; log: SessionState | undefined; hist: History | undefined }) {
  const { agents } = useStore();
  const doc = useRoutes(summary.agent);
  const route = doc?.routes.find((r) => r.id === summary.route) ?? null;
  const agent = agents.find((a) => a.name === summary.agent);
  const L = log;
  return (
    <main style={{ display: "grid", gridTemplateColumns: "minmax(0, 1fr)", gridTemplateRows: "auto minmax(0, 1fr) auto", minHeight: 0, minWidth: 0, overflow: "hidden", background: "var(--bg)" }}>
      <Header summary={summary} log={L} route={route} agentName={agent?.display ?? summary.agent} version={agent?.version ?? null} />
      <Transcript summary={summary} log={L} hist={hist} agentName={summary.agent} />
      {isEnded(summary)
        ? <EndedBar summary={summary} route={route} />
        : <Composer summary={summary} log={L} routes={doc?.routes ?? []} route={route} />}
    </main>
  );
}

function Header({ summary, log, route, agentName, version }: { summary: SessionRow; log: SessionState | undefined; route: Route | null; agentName: string; version: string | null }) {
  const turnN = isEnded(summary) ? Math.max(summary.turns, log?.turns.length ?? 0) : (log?.turns.length ?? summary.turns);
  const [menu, setMenu] = useState(false);
  const { say } = useStore();
  const head = sessionHeadline(summary, turnN);
  const label =
    summary.status === "streaming" ? { t: `● ${head}`, c: "var(--accent)" }
    : summary.status === "waiting" ? { t: `■ ${head}`, c: "var(--attn)" }
    : { t: head, c: summary.status === "error" ? "var(--del-ink)" : "var(--ink-3)" };
  const tape = log ? contextTape(log) : [];
  const size = log?.context?.size ?? summary.context?.size ?? null;
  const used = log?.context?.used ?? summary.context?.used ?? 0;
  const cache = log?.cacheRead ?? null;
  const model = route?.model ?? summary.label.split("·")[1]?.trim() ?? summary.route;
  const where = route?.group ?? route?.where ?? summary.label.split("·")[2]?.trim() ?? "";
  const build = summary.build;

  return (
    <section style={{ padding: "14px 26px", borderBottom: "1.5px solid var(--rule)", minWidth: 0 }}>
      <div style={{ display: "flex", alignItems: "center", gap: 10, marginBottom: 8, position: "relative" }}>
        <span className="lbl" style={{ color: label.c }}>{label.t}</span>
        <span style={{ flex: 1 }} />
        <button className="btn sm" aria-label="Split view" title="Split view ⌘\" style={{ width: 30, padding: 0, justifyContent: "center" }} onClick={() => window.dispatchEvent(new CustomEvent("aura:toggle-inspector"))}>
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true"><rect x="3" y="4" width="18" height="16" /><path d="M12 4v16" /></svg>
        </button>
        <button className="btn sm" aria-label="More" aria-haspopup="menu" aria-expanded={menu} style={{ width: 30, padding: 0, justifyContent: "center" }} onClick={() => setMenu((m) => !m)}>
          <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><circle cx="5" cy="12" r="1.8" /><circle cx="12" cy="12" r="1.8" /><circle cx="19" cy="12" r="1.8" /></svg>
        </button>
        {menu && (
          <div className="menu" role="menu" style={{ right: 0, top: 34 }}>
            <button role="menuitem" onClick={async () => { setMenu(false); try { await api.close(summary.id); say("Session closed"); } catch (e) { say(errText(e)); } }}>Close session</button>
            <button role="menuitem" onClick={() => { setMenu(false); void navigator.clipboard?.writeText(summary.id); say(`Copied ${summary.id}`); }}>Copy session id</button>
          </div>
        )}
      </div>
      <div style={{ display: "flex", alignItems: "center", flexWrap: "wrap", rowGap: 6, gap: 10, minWidth: 0 }} role="img" aria-label={`Route: ${agentName} ${version ?? ""} ${build}, to ${model}, running on ${where}, billed ${summary.billing === "plan" ? "to your plan" : summary.billing}`}>
        <span className="ring" /><span className="node">{agentName} <small>{version ? `${version} · ` : ""}{build}</small></span>
        <span className="wire" /><span className="ring" /><span className="node">{model} {size ? <small>{tokens(size)}</small> : null}</span>
        <span className="wire" /><span className="ring" style={{ borderColor: "var(--accent)" }} /><span className="node">{where}</span>
        <span style={{ marginLeft: 6 }}><Chip billing={summary.billing} /></span>
      </div>
      {size ? (
        <div style={{ marginTop: 14 }}>
          <div style={{ position: "relative", display: "flex", height: 22, background: "var(--sunken)", boxShadow: "inset 0 0 0 1px var(--line)" }} role="img"
            aria-label={`Context ${tokens(used)} of ${tokens(size)}. ${cache ? `${tokens(cache)} served from cache. ` : ""}Compacts at 80 percent.`}>
            {tape.map((seg, i) => {
              const w = (seg.tokens / size) * 100;
              if (seg.kind === "base") return <div key={i} style={{ width: `${w}%`, background: "color-mix(in srgb, var(--ink-3) 45%, transparent)" }} />;
              const col = seg.live ? "var(--accent)" : seg.turn! % 2 ? "var(--bar)" : "var(--bar)";
              return (
                <div key={i} style={{ width: `${w}%`, display: "flex", alignItems: "center", paddingLeft: 6, borderLeft: "1px solid var(--bg)", backgroundColor: col,
                  backgroundImage: seg.live ? undefined : "repeating-linear-gradient(135deg, var(--bg) 0 2px, transparent 2px 6px)", fontFamily: "var(--code)", fontSize: 9.5, color: "var(--on-accent)", overflow: "hidden", animation: seg.live ? "pulse 2.4s infinite" : undefined }}>
                  {pad2(seg.turn!)}
                </div>
              );
            })}
            <div style={{ position: "absolute", left: "80%", top: -4, bottom: -4, width: 2, background: "var(--ink)" }} />
          </div>
          <div style={{ display: "flex", flexWrap: "wrap", columnGap: 20, marginTop: 7, fontSize: 12.5, color: "var(--ink-3)", whiteSpace: "nowrap" }}>
            <span><b className="code" style={{ color: "var(--ink)", fontWeight: 600 }}>{tokens(used)}</b> of {tokens(size)} · {Math.round(pct(used, size))}%</span>
            {cache != null && <span><b className="code" style={{ color: "var(--cache)", fontWeight: 600 }}>{tokens(cache)}</b> from cache</span>}
            <span><b className="code" style={{ color: "var(--ink)", fontWeight: 600 }}>{tokens(Math.max(0, size * 0.8 - used))}</b> to compaction</span>
            <span style={{ flex: 1 }} />
            <span className="lbl" style={{ color: "var(--ink)" }}>▲ compacts at 80%</span>
          </div>
        </div>
      ) : null}
    </section>
  );
}

// ---- transcript ------------------------------------------------------------------------------
type Block = { k: "user"; item: Extract<Item, { k: "user" }> } | { k: "agent"; items: Item[] };

function Transcript({ summary, log, hist, agentName }: { summary: SessionRow; log: SessionState | undefined; hist: History | undefined; agentName: string }) {
  const [expanded, setExpanded] = useState(false);
  const scroller = useRef<HTMLElement>(null);
  const pinned = useRef(true);
  const L = log;
  const turns = L?.turns ?? [];
  const hidden = expanded ? 0 : Math.max(0, turns.length - 1);
  const startMs = Date.parse(summary.started_at);

  useEffect(() => {
    const el = scroller.current;
    if (el && pinned.current) el.scrollTop = el.scrollHeight;
  });

  if (!L) return <NoLog summary={summary} hist={hist} />;

  const items = L.items.filter((i) => i.turn > hidden);
  const blocks: Block[] = [];
  for (const it of items) {
    if (it.k === "user") blocks.push({ k: "user", item: it });
    else {
      const last = blocks[blocks.length - 1];
      if (last && last.k === "agent") last.items.push(it);
      else blocks.push({ k: "agent", items: [it] });
    }
  }
  const collapsed = turns.slice(0, hidden);
  const lastAgentItem = [...L.items].reverse().find((i) => i.k !== "user");
  const cursor = L.open !== null && lastAgentItem?.k === "agent" && !lastAgentItem.done ? lastAgentItem : null;

  let lastTurn = -1;
  const out: React.ReactNode[] = [];
  blocks.forEach((b, bi) => {
    const turnN = b.k === "user" ? b.item.turn : b.items[0].turn;
    if (turnN !== lastTurn) {
      lastTurn = turnN;
      const t = turns[turnN - 1];
      out.push(
        <div key={`h${turnN}`} style={{ display: "flex", alignItems: "baseline", gap: 10, margin: "2px 0 12px", paddingBottom: 6, borderBottom: "1.5px solid var(--rule)" }}>
          <span className="code" style={{ fontSize: 12, fontWeight: 600, color: "var(--accent)" }}>{pad2(turnN)}</span>
          <span className="lbl" style={{ color: "var(--ink)" }}>Turn</span>
          <span style={{ flex: 1 }} />
          {t && <span className="code" style={{ fontSize: 10.5, color: "var(--ink-3)" }}>{clock(startMs + t.startT)}</span>}
        </div>,
      );
    }
    if (b.k === "user") {
      out.push(
        <div key={`b${bi}`} style={{ display: "grid", gridTemplateColumns: "64px minmax(0, 1fr)", gap: 14, marginBottom: 16 }}>
          <span className="lbl" style={{ paddingTop: 4 }}>{b.item.steer ? "Steer" : "You"}</span>
          <div style={{ fontSize: 16, lineHeight: 1.55 }}><Rich text={b.item.text} /></div>
        </div>,
      );
    } else {
      const turn = turns[turnN - 1];
      out.push(
        <div key={`b${bi}`} style={{ display: "grid", gridTemplateColumns: "64px minmax(0, 1fr)", gap: 14, marginBottom: 16 }}>
          <span className="lbl" style={{ paddingTop: 4, color: "var(--accent)" }}>{agentName}</span>
          <div style={{ minWidth: 0 }}>
            {b.items.map((it, ii) => <AgentItem key={ii} it={it} turn={turn} lastT={L.lastT} session={summary.id} cursor={cursor === it} />)}
          </div>
        </div>,
      );
    }
  });

  return (
    <section ref={scroller} aria-label="Transcript" aria-live="polite" aria-relevant="additions" style={{ overflow: "auto", padding: "16px 26px 18px" }}
      onScroll={(e) => { const el = e.currentTarget; pinned.current = el.scrollHeight - el.scrollTop - el.clientHeight < 60; }}>
      {hidden > 0 && (
        <button onClick={() => setExpanded(true)} aria-expanded={false} style={{ display: "flex", alignItems: "center", gap: 14, width: "100%", padding: "9px 14px", marginBottom: 12, border: "1px solid var(--line)", background: "var(--panel)", color: "var(--ink-3)", fontFamily: "inherit", fontSize: 13, textAlign: "left", cursor: "pointer", borderRadius: 0 }}>
          <span className="code" style={{ fontSize: 11, color: "var(--accent)" }}>{pad2(1)}{hidden > 1 ? `–${pad2(hidden)}` : ""}</span>
          <span style={{ color: "var(--ink-2)", fontWeight: 600, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", minWidth: 0 }}>{collapsed.map((t) => t.prompt || `Turn ${t.n}`).join(" · ")}</span>
          <span style={{ flex: 1 }} />
          <span className="code" style={{ fontSize: 11, whiteSpace: "nowrap" }}>{summaryOf(collapsed)}</span>
          <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" aria-hidden="true"><path d="m6 9 6 6 6-6" /></svg>
        </button>
      )}
      {expanded && turns.length > 1 && <button className="btn sm" style={{ marginBottom: 12 }} onClick={() => setExpanded(false)}>Collapse earlier turns</button>}
      {out.length === 0 && <div style={{ color: "var(--ink-3)" }}>{isEnded(summary) ? "This session has no messages." : "No messages yet. Send a prompt below."}</div>}
      {out}
      {L.truncated && <div role="status" className="code" style={{ margin: "8px 0 0", padding: "8px 12px", fontSize: 12, background: "var(--attn-bg)", color: "var(--attn)" }}>This transcript stops here: the stored copy reached its size limit.</div>}
    </section>
  );
}

/** What the transcript pane shows while there is no log: loading, no transcript, or the turn records. */
function NoLog({ summary, hist }: { summary: SessionRow; hist: History | undefined }) {
  const ended = isEnded(summary);
  const pane = { padding: "22px 26px", color: "var(--ink-3)", overflow: "auto" } as const;
  if (hist === "error") return <section aria-label="Transcript" style={pane}>The transcript could not be loaded. It loads again when the connection is back.</section>;
  if (!ended) {
    return <section aria-label="Transcript" style={pane}>{hist === "none" ? "No messages yet. Send a prompt below." : "Loading…"}</section>;
  }
  if (hist !== "none") return <section aria-label="Transcript" style={pane}>Loading…</section>;
  return <LegacyTurns summary={summary} />;
}

/** An ended session with no stored events: say so, and still show what was recorded per turn. */
function LegacyTurns({ summary }: { summary: SessionRow }) {
  const { data, error } = useAsync(() => api.session(summary.id), [summary.id]);
  const turns = data?.turns ?? [];
  const metered = summary.billing === "metered";
  return (
    <section aria-label="Transcript" style={{ padding: "22px 26px", overflow: "auto" }}>
      <div data-testid="no-transcript" style={{ padding: "12px 14px", background: "var(--sunken)", boxShadow: "inset 3px 0 0 var(--line-2)", color: "var(--ink-2)", fontSize: 14.5, lineHeight: 1.5 }}>
        No transcript was recorded for this session; it ran before aura kept transcripts.
      </div>
      <div className="lbl" style={{ margin: "22px 0 8px", color: "var(--ink)" }}>Turns that were recorded</div>
      {error && <div role="alert" style={{ color: "var(--del-ink)", fontSize: 13.5 }}>{error}</div>}
      {!data && !error && <div style={{ color: "var(--ink-3)" }}>Loading…</div>}
      {data && turns.length === 0 && <div style={{ color: "var(--ink-3)", fontSize: 13.5 }}>No turns were recorded either.</div>}
      {turns.length > 0 && (
        <div role="table" aria-label="Recorded turns" style={{ border: "1px solid var(--line)", borderTop: "1.5px solid var(--rule)" }}>
          <div role="row" className="tr" style={{ borderTop: 0, background: "var(--panel)", gridTemplateColumns: "56px repeat(3, minmax(0, 1fr)) minmax(0, 1fr)" }}>
            {["Turn", "In", "Out", "Thinking", "API value"].map((h, i) => <span key={h} className="lbl" role="columnheader" style={i ? { textAlign: "right" } : undefined}>{h}</span>)}
          </div>
          {turns.map((t) => {
            const c = t.cost ? (metered ? t.cost.charged_usd : t.cost.est_usd) : null;
            return (
              <div role="row" className="tr" key={t.n} style={{ gridTemplateColumns: "56px repeat(3, minmax(0, 1fr)) minmax(0, 1fr)" }}>
                <span className="code" style={{ fontSize: 11, color: "var(--accent)" }}>{pad2(t.n)}</span>
                <span className="code" style={{ fontSize: 12, textAlign: "right" }}>{tokens(t.usage?.input)}</span>
                <span className="code" style={{ fontSize: 12, textAlign: "right" }}>{tokens(t.usage?.output)}</span>
                <span className="code" style={{ fontSize: 12, textAlign: "right" }}>{tokens(t.usage?.thought)}</span>
                <span className="code" style={{ fontSize: 12, textAlign: "right" }}>{c != null ? usd(c, !metered) : "–"}</span>
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
}

function summaryOf(ts: Turn[]): string {
  const ctx = ts[ts.length - 1]?.contextEnd;
  const ms = ts.reduce((a, t) => a + (t.durationMs ?? (t.endT != null ? t.endT - t.startT : 0)), 0);
  const cost = ts.reduce((a, t) => a + (t.costUsd ?? 0), 0);
  return [ctx != null ? `${tokens(ctx)} ctx` : null, ms ? seconds(ms) : null, cost ? usd(cost, true) : null].filter(Boolean).join(" · ");
}

function AgentItem({ it, turn, lastT, session, cursor }: { it: Item; turn: Turn | undefined; lastT: number; session: string; cursor: boolean }) {
  const [open, setOpen] = useState<{ turn: number; path: string } | null>(null);
  switch (it.k) {
    case "agent":
      return (
        <p style={{ margin: "0 0 12px", fontSize: 16, lineHeight: 1.6, color: "var(--ink-2)", whiteSpace: "pre-wrap" }}>
          <Rich text={it.text} />
          {cursor && <span aria-hidden="true" style={{ display: "inline-block", width: 8, height: 17, marginLeft: 3, verticalAlign: -3, background: "var(--accent)", animation: "blink 1s steps(1) infinite" }} />}
        </p>
      );
    case "trace":
      return turn ? <TraceTable rows={it.rows} turn={turn} lastT={lastT} /> : null;
    case "diff":
      return (
        <div style={{ border: "1px solid var(--line)", marginBottom: 14 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 12, padding: "7px 14px", background: "var(--panel)", borderBottom: "1px solid var(--line)", flexWrap: "wrap" }}>
            <span className="code" style={{ fontSize: 11.5, fontWeight: 600 }}>{it.diff.path}</span>
            <span className="code" style={{ fontSize: 10.5, color: "var(--ink-3)" }}>{it.diff.header}</span>
            <span style={{ flex: 1 }} />
            <span className="code" style={{ fontSize: 11 }}><span style={{ color: "var(--accent)" }}>+{it.diff.added}</span> <span style={{ color: "var(--del-ink)" }}>−{it.diff.removed}</span></span>
            <a href="#open-diff" style={{ fontSize: 12.5, fontWeight: 700, textDecoration: "none" }} onClick={(e) => { e.preventDefault(); setOpen({ turn: it.turn, path: it.diff.path }); }}>Open diff →</a>
          </div>
          <DiffLines lines={it.diff.lines} limit={40} />
          {open && <DiffDialog session={session} turn={open.turn} path={open.path} onClose={() => setOpen(null)} />}
        </div>
      );
    case "note":
      return <div role={it.level === "error" ? "alert" : "status"} style={{ margin: "0 0 12px", padding: "8px 12px", fontSize: 13.5, background: it.level === "error" ? "var(--del-bg)" : "var(--attn-bg)", color: it.level === "error" ? "var(--del-ink)" : "var(--attn)" }}><b>{it.level === "error" ? "Error: " : "Notice: "}</b>{it.text}</div>;
    default:
      return null;
  }
}

const STEP: Record<string, string> = { thought: "Thought", read: "Read", edit: "Edit", search: "Search", run: "Run", fetch: "Fetch", think: "Thought", other: "Tool" };

function stepOf(r: TraceRow): string {
  if (r.kind === "edit" && r.diff && r.diff.removed === 0 && r.diff.lines.every((l) => l.kind === "add")) return "Create";
  return STEP[r.kind] ?? r.kind;
}

function resultOf(r: TraceRow): React.ReactNode {
  if (r.status === "pending" || r.status === "running") return "running";
  if (r.status === "failed") return <span style={{ color: "var(--del-ink)" }}>failed</span>;
  if (r.diff) {
    const create = r.diff.removed === 0 && r.diff.lines.every((l) => l.kind === "add");
    return create ? <span style={{ color: "var(--accent)" }}>+{r.diff.added}</span> : <><span style={{ color: "var(--accent)" }}>+{r.diff.added}</span> <span style={{ color: "var(--del-ink)" }}>−{r.diff.removed}</span></>;
  }
  if (r.kind === "thought") return r.endMs != null ? seconds(r.endMs - r.startMs) : "";
  if (r.kind === "read" && r.output) return `${r.output.split("\n").filter(Boolean).length} ln`;
  return "ok";
}

function TraceTable({ rows, turn, lastT }: { rows: TraceRow[]; turn: Turn; lastT: number }) {
  const span = (turn.endT ?? lastT) - turn.startT;
  return (
    <div role="table" aria-label="Steps this turn" style={{ border: "1px solid var(--line)", borderTop: "1.5px solid var(--rule)", marginBottom: 12 }}>
      <div role="row" className="tr" style={{ borderTop: 0, background: "var(--panel)" }}>
        <span className="lbl" role="columnheader">#</span><span className="lbl" role="columnheader">Step</span><span className="lbl" role="columnheader">Target</span>
        <span className="lbl" role="columnheader">Time · {seconds(span)}</span><span className="lbl" role="columnheader" style={{ textAlign: "right" }}>Result</span>
      </div>
      {rows.map((r) => {
        const g = ganttOf(r, turn, lastT);
        const edit = r.kind === "edit";
        return (
          <div role="row" className="tr" key={r.id} style={edit ? { background: "color-mix(in srgb, var(--cache) 9%, transparent)" } : undefined}>
            <span className="code" style={{ fontSize: 11, color: "var(--accent)" }}>{pad2(r.n)}</span>
            <span className="lbl" style={{ color: edit ? "var(--ink)" : "var(--ink-2)" }}>{stepOf(r)}</span>
            {r.kind === "thought"
              ? <span style={{ color: "var(--ink-3)", fontStyle: "italic", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{r.title}</span>
              : <span className="code" style={{ fontSize: 12, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }} title={r.title}>{r.target}</span>}
            <span aria-hidden="true"><span className="gb" style={{ width: `${g.width * 100}%`, marginLeft: `${g.left * 100 * (1 - g.width)}%`, background: r.kind === "run" ? "var(--bar)" : r.kind === "thought" ? "color-mix(in srgb, var(--cache) 55%, transparent)" : "var(--cache)", animation: r.endMs == null ? "pulse 1.4s infinite" : undefined }} /></span>
            <span className="code" style={{ fontSize: 11, color: "var(--ink-3)", textAlign: "right" }}>{resultOf(r)}</span>
          </div>
        );
      })}
    </div>
  );
}

// ---- ended -----------------------------------------------------------------------------------
/** Takes the composer's place once a session has ended: it cannot take another message. */
function EndedBar({ summary, route }: { summary: SessionRow; route: Route | null }) {
  const model = route?.model ?? summary.label.split("·")[1]?.trim() ?? summary.route;
  const again = () => { window.location.hash = startAgainHref(summary); };
  return (
    <section aria-label="Session ended" style={{ display: "flex", alignItems: "center", gap: 16, padding: "14px 26px", borderTop: "1.5px solid var(--rule)", background: "var(--panel)" }}>
      <span style={{ fontSize: 15, fontWeight: 700, whiteSpace: "nowrap" }}>This session has ended.</span>
      <span style={{ fontSize: 13, color: "var(--ink-3)", minWidth: 0, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>Read-only. Starting again keeps the agent, route and folder.</span>
      <span style={{ flex: 1 }} />
      <button className="btn fill" onClick={again} style={{ whiteSpace: "nowrap" }}>Start again on {model}</button>
    </section>
  );
}

// ---- composer --------------------------------------------------------------------------------
function Composer({ summary, log, routes, route }: { summary: SessionRow; log: SessionState | undefined; routes: Route[]; route: Route | null }) {
  const { say, agents } = useStore();
  const [text, setText] = useState("");
  const [queued, setQueued] = useState(0);
  const [menu, setMenu] = useState(false);
  const streaming = summary.status === "streaming" || summary.status === "waiting";
  const ta = useRef<HTMLTextAreaElement>(null);
  const prompts = log?.counts.user_prompt ?? 0;
  const seen = useRef(prompts);
  useEffect(() => {
    if (prompts > seen.current && queued > 0) setQueued((q) => Math.max(0, q - (prompts - seen.current)));
    seen.current = prompts;
  }, [prompts, queued]);

  const turns = log?.turns.filter((t) => t.costUsd != null) ?? [];
  const avg = turns.length ? turns.reduce((a, t) => a + (t.costUsd ?? 0), 0) / turns.length : null;
  const note = avg == null ? "Cost of the next turn shows after the first turn finishes"
    : summary.billing === "plan" ? `Next turn ${usd(avg, true)} API value, covered by your plan`
    : summary.billing === "metered" ? `Next turn ${usd(avg, true)}, counts toward caps`
    : `Next turn ${usd(avg, true)} API value, $0 charged`;
  const agentName = agents.find((a) => a.name === summary.agent)?.display ?? summary.agent;
  void agentName;
  const model = route?.model ?? summary.label.split("·")[1]?.trim() ?? summary.route;
  const where = route?.group ?? route?.where ?? "";

  const send = async (steer: boolean) => {
    const t = text.trim();
    if (!t) return;
    try {
      if (steer && streaming) await api.steer(summary.id, t);
      else {
        const r = await api.prompt(summary.id, t);
        if (r.turn === null) setQueued((q) => q + 1);
      }
      setText("");
    } catch (e) { say(errText(e)); }
  };
  const stop = async () => { try { await api.cancel(summary.id); } catch (e) { say(errText(e)); } };

  useEffect(() => {
    const on = () => void stop();
    window.addEventListener("aura:stop", on);
    return () => window.removeEventListener("aura:stop", on);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [summary.id]);

  const pick = async (r: Route) => {
    setMenu(false);
    try { await api.setModel(summary.id, r.id); say(`Switched to ${r.model}`); } catch (e) { say(errText(e)); }
  };
  const choices = routes.filter((r) => r.health !== "down" && !r.disabled).slice(0, 14);

  return (
    <section aria-label="Message" style={{ padding: "12px 26px 14px", borderTop: "1.5px solid var(--rule)", background: "var(--bg)" }}>
      <div style={{ border: "1px solid var(--line-2)", background: "var(--bg)", position: "relative" }}>
        <div style={{ display: "flex", alignItems: "center", gap: 12, padding: "8px 12px", borderBottom: "1px solid var(--line)", background: "var(--panel)" }}>
          <button className="btn sm" style={{ gap: 8 }} aria-haspopup="listbox" aria-expanded={menu} onClick={() => setMenu((m) => !m)}>
            <span className="ring" style={{ width: 6, height: 6 }} />{model}{where ? ` · ${where}` : ""} <Chip billing={summary.billing} />
            <svg width="10" height="10" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4" aria-hidden="true"><path d="m6 9 6 6 6-6" /></svg>
          </button>
          <span style={{ fontSize: 12.5, color: "var(--ink-3)", whiteSpace: "nowrap", overflow: "hidden", textOverflow: "ellipsis", minWidth: 0 }}>{note}</span>
          <span style={{ flex: 1 }} />
          {queued > 0 && <span className="lbl" style={{ color: "var(--accent)" }} role="status">{queued} queued</span>}
        </div>
        {menu && (
          <div className="menu" role="listbox" aria-label="Switch route" style={{ left: 12, bottom: 50, maxHeight: 280, overflow: "auto", minWidth: 340 }}>
            {choices.map((r) => (
              <button key={r.id} role="option" aria-selected={r.id === summary.route} onClick={() => void pick(r)} style={{ justifyContent: "space-between", gap: 14 }}>
                <span><b>{r.model}</b> <span style={{ color: "var(--ink-3)" }}>· {r.group ?? r.where}</span></span>
                <span className="code" style={{ fontSize: 10.5, color: "var(--ink-3)" }}>{price(r)}</span>
              </button>
            ))}
          </div>
        )}
        <div style={{ display: "flex", alignItems: "center", gap: 10, padding: "11px 12px" }}>
          <textarea ref={ta} data-composer value={text} rows={1} aria-label="Message to the agent" placeholder={streaming ? "Queue the next message, or steer now" : "Message the agent"}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); void send(e.metaKey || e.ctrlKey); }
            }}
            style={{ flex: 1, minWidth: 0, resize: "none", border: 0, outline: "none", background: "transparent", fontSize: 15.5, lineHeight: "26px", height: 26, padding: 0, overflow: "hidden" }} />
          {streaming && <button className="btn" onClick={() => void send(true)} disabled={!text.trim()}>Steer now <kbd>⌘⏎</kbd></button>}
          {streaming && <button className="btn" onClick={() => void stop()}>Stop <kbd>esc</kbd></button>}
          <button className="btn fill" onClick={() => void send(false)} disabled={!text.trim()}>{streaming ? "Queue" : "Send"} <kbd>⏎</kbd></button>
        </div>
      </div>
    </section>
  );
}

// ---- inspector -------------------------------------------------------------------------------
type Tab = "overview" | "changes" | "plan" | "events";

function Inspector({ summary, log: given, hist }: { summary: SessionRow; log: SessionState | undefined; hist: History | undefined }) {
  const [tab, setTab] = useState<Tab>("overview");
  // An ended session may have no stored events: its tabs still work from the summary and turn records.
  const empty = useMemo(() => initSession(summary.id), [summary.id]);
  const log = given ?? empty;
  const settled = !!given || hist === "none" || hist === "error" || isEnded(summary);
  const [shown, setShown] = useState(true);
  useEffect(() => {
    const on = () => setShown((s) => !s);
    window.addEventListener("aura:toggle-inspector", on);
    return () => window.removeEventListener("aura:toggle-inspector", on);
  }, []);
  const tabs: { id: Tab; label: string; n?: string }[] = [
    { id: "overview", label: "Overview" },
    { id: "changes", label: "Changes", n: String(Object.keys(lastFiles(log)).length || "") },
    { id: "plan", label: "Plan", n: log.plan.length ? `${log.plan.filter((p) => p.status === "done").length}/${log.plan.length}` : "" },
    { id: "events", label: "Events" },
  ];
  if (!shown) return <aside className="side" aria-label="Inspector" style={{ borderLeft: "1px solid var(--line)" }} />;
  return (
    <aside className="side" aria-label="Inspector" style={{ display: "grid", gridTemplateRows: "auto minmax(0, 1fr)", minHeight: 0, background: "var(--bg)", borderLeft: "1px solid var(--line)" }}>
      <div role="tablist" aria-label="Inspector" style={{ display: "flex", gap: 2, padding: "0 10px", borderBottom: "1.5px solid var(--rule)" }}>
        {tabs.map((t) => (
          <button key={t.id} role="tab" aria-selected={tab === t.id} className={`it${tab === t.id ? " on" : ""}`} onClick={() => setTab(t.id)}>
            {t.label} {t.n ? <span className="code" style={{ fontSize: 10.5, color: "var(--ink-3)" }}>{t.n}</span> : null}
          </button>
        ))}
      </div>
      <div role="tabpanel" style={{ overflow: "auto" }}>
        {!settled ? <div className="sc">Loading…</div> : tab === "overview" ? <Overview summary={summary} log={log} /> : tab === "changes" ? <Changes summary={summary} log={log} /> : tab === "plan" ? <PlanTab log={log} recorded={!!given} /> : <EventsTab log={log} summary={summary} recorded={!!given} />}
      </div>
    </aside>
  );
}

function lastFiles(log: SessionState): Record<string, { added: number; removed: number }> {
  for (let i = log.turns.length - 1; i >= 0; i--) if (Object.keys(log.turns[i].files).length) return log.turns[i].files;
  return {};
}

function Overview({ summary, log }: { summary: SessionRow; log: SessionState }) {
  const { money } = useStore();
  const det = useAsync(() => api.session(summary.id), [summary.id]).data;
  const turn = log.turns[log.turns.length - 1];
  const size = log.context?.size ?? summary.context?.size ?? null;
  const used = log.context?.used ?? summary.context?.used ?? 0;
  const ended = isEnded(summary);
  const live = log.open !== null && !ended;
  // With no stored events (an older session) the last recorded turn stands in for the live one.
  const rec = det?.turns[det.turns.length - 1];
  const inTok = turn?.usage.input ?? rec?.usage?.input ?? 0;
  const outTok = turn?.usage.output ?? rec?.usage?.output ?? 0;
  const thinkTok = turn?.usage.thought ?? rec?.usage?.thought ?? 0;
  const turnApi = turn?.costUsd ?? (rec?.cost ? (summary.billing === "metered" ? rec.cost.charged_usd : rec.cost.est_usd) : null);
  const p = pct(used, size);
  const rate = turn ? turnTokensPerSec(turn, log.lastT) : null;
  const first = turn && turn.firstChunkT != null ? (turn.firstChunkT - turn.startT) / 1000 : null;
  const provider = PROVIDER[summary.agent];
  const wins = money?.plan_windows.filter((w) => w.provider === provider) ?? [];
  const w5 = wins.find((w) => /5/.test(w.window));
  const wk = wins.find((w) => /week/i.test(w.window));
  const sessionEst = summary.cost?.est_usd ?? log.turns.reduce((a, t) => a + (t.costUsd ?? 0), 0);
  const samples = turn?.samples ?? [];
  const spark = useMemo(() => {
    if (samples.length < 2) return null;
    const rates: number[] = [];
    for (let i = 1; i < samples.length; i++) {
      const dt = Math.max(1, samples[i].t - samples[i - 1].t) / 1000;
      rates.push((samples[i].out - samples[i - 1].out) / dt);
    }
    const max = Math.max(...rates, 1);
    return rates.map((r, i) => `${i === 0 ? "M" : "L"}${(i / Math.max(1, rates.length - 1)) * 120} ${24 - (r / max) * 20}`).join(" ");
  }, [samples]);
  const cacheHot = (log.cacheRead ?? 0) > 0;
  const resets = (iso: string | number | null | undefined) => {
    const d = resetDate(iso);
    if (!d) return "";
    const diff = d.getTime() - Date.now();
    return diff < 22 * 3600e3 ? `resets ${pad2(d.getHours())}:${pad2(d.getMinutes())}` : `resets ${d.toLocaleDateString("en-US", { weekday: "short" })}`;
  };

  return (
    <>
      <div className="sc" style={{ display: "grid", gridTemplateColumns: "116px minmax(0, 1fr)", gap: 16, alignItems: "center" }}>
        {size ? <ContextRing pct={p} label={tokens(size)} /> : <div />}
        <div>
          <div className="lbl" style={{ marginBottom: 4 }}>Context · cache</div>
          <div className="kv"><span>Used</span><b>{tokens(used)}</b></div>
          <div className="kv"><span>From cache</span><b style={{ color: "var(--cache)" }}>{log.cacheRead != null ? `${tokens(log.cacheRead)}${cacheHot ? " · HOT" : ""}` : "–"}</b></div>
          <div className="kv"><span>Cache expires</span><b>{cacheHot && !ended ? "~4:12" : "–"}</b></div>
          <div className="kv"><span>Compacts at</span><b>80%</b></div>
        </div>
      </div>
      <div className="sc">
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "baseline", marginBottom: 8 }}>
          <span className="lbl" style={{ color: "var(--ink)" }}>{ended ? "Last turn" : "This turn"}</span>
          {live ? <span className="lbl" style={{ color: "var(--accent)" }}>● live</span> : <span className="lbl">finished</span>}
        </div>
        <div style={{ display: "grid", gridTemplateColumns: "repeat(3, minmax(0, 1fr))", borderTop: "1.5px solid var(--rule)" }}>
          <div style={{ padding: "9px 0 4px" }}><div className="num" style={{ fontSize: 22 }}>{tokens(inTok)}</div><div className="lbl" style={{ fontSize: 9 }}>In</div></div>
          <div style={{ padding: "9px 0 4px 12px", borderLeft: "1px solid var(--line)" }}><div className="num" style={{ fontSize: 22 }}>{tokens(outTok)}</div><div className="lbl" style={{ fontSize: 9 }}>Out</div></div>
          <div style={{ padding: "9px 0 4px 12px", borderLeft: "1px solid var(--line)" }}><div className="num" style={{ fontSize: 22 }}>{tokens(thinkTok)}</div><div className="lbl" style={{ fontSize: 9 }}>Thinking</div></div>
        </div>
        <div style={{ display: "flex", alignItems: "center", gap: 12, marginTop: 8 }}>
          <svg width="120" height="26" viewBox="0 0 120 26" role="img" aria-label="Output speed over the turn">{spark ? <path d={spark} fill="none" style={{ stroke: "var(--bar)" }} strokeWidth="2" /> : <path d="M0 22 L120 22" style={{ stroke: "var(--line-2)" }} strokeWidth="2" />}</svg>
          <div style={{ flex: 1 }}>
            <div className="kv" style={{ padding: "1px 0" }}><span>Speed</span><b>{rate != null ? `${Math.round(rate)} tok/s` : "–"}</b></div>
            <div className="kv" style={{ padding: "1px 0" }}><span>First token</span><b>{first != null ? `${first.toFixed(1)} s` : "–"}</b></div>
          </div>
        </div>
      </div>
      <div className="sc">
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}><span className="lbl" style={{ color: "var(--ink)" }}>Money</span><Chip billing={summary.billing} /></div>
        <div style={{ display: "flex", alignItems: "baseline", gap: 10, margin: "6px 0 2px" }}>
          <span className="num" style={{ fontSize: 34 }}>{usd(summary.cost?.charged_usd ?? 0)}</span>
          <span style={{ fontSize: 13, color: "var(--ink-3)" }}>charged · {summary.billing === "plan" ? "on your plan" : summary.billing === "metered" ? "from the ledger" : "no charge"}</span>
        </div>
        <div className="kv"><span>{ended ? "API value, last turn" : "API value, this turn"}</span><b>{turnApi != null ? usd(turnApi, true) : "–"}</b></div>
        <div className="kv"><span>API value, session</span><b>{usd(sessionEst, true)}</b></div>
        {(w5 || wk) && (
          <div style={{ display: "grid", gridTemplateColumns: "58px minmax(0, 1fr) 30px 92px", alignItems: "center", gap: 8, marginTop: 8, fontSize: 12.5, color: "var(--ink-2)" }}>
            {[["5 hours", w5], ["Week", wk]].map(([l, w]) => w ? (
              <Win key={String(l)} label={String(l)} pct={(w as typeof w5)!.used_pct} resets={resets((w as typeof w5)!.resets_at)} />
            ) : null)}
          </div>
        )}
        <div style={{ marginTop: 8, fontSize: 11.5, color: "var(--ink-3)" }}>~ estimate from the price table · charged amounts come from the ledger</div>
      </div>
      <div className="sc" style={{ borderBottom: 0 }}>
        <span className="lbl" style={{ color: "var(--ink)" }}>Model</span>
        <div className="kv" style={{ marginTop: 4 }}><span>Context window</span><b>{tokens(size)}</b></div>
        <div className="kv"><span>Effort</span><b>default</b></div>
        <div className="kv"><span>Permissions</span><b style={{ color: det?.permission === "bypass" ? "var(--accent)" : undefined }}>{det?.permission === "bypass" ? "bypass · undo per turn" : det?.permission === "ask" ? "ask first · undo per turn" : "–"}</b></div>
      </div>
    </>
  );
}

function Win({ label, pct: p, resets }: { label: string; pct: number; resets: string }) {
  return (
    <>
      <span>{label}</span>
      <span className="bar" role="img" aria-label={`${label} ${Math.round(p)} percent used`}><i style={{ width: `${p}%` }} /></span>
      <b className="code" style={{ fontSize: 11.5, fontWeight: 500, color: "var(--ink)", textAlign: "right" }}>{Math.round(p)}%</b>
      <span className="code" style={{ fontSize: 10.5, color: "var(--ink-3)", whiteSpace: "nowrap" }}>{resets}</span>
    </>
  );
}

function Changes({ summary, log }: { summary: SessionRow; log: SessionState }) {
  const { say } = useStore();
  const logFiles = lastFiles(log);
  const logTurn = [...log.turns].reverse().find((t) => Object.keys(t.files).length) ?? null;
  const { data } = useAsync(() => api.changes(summary.id), [summary.id, log.turns.length, Object.keys(logFiles).length]);
  // With no stored events the snapshot record (what changed per turn) stands in for the log.
  const snapTurn = !logTurn && data ? [...data.turns].reverse().find((t) => t.files.length) ?? null : null;
  const files: Record<string, { added: number; removed: number }> = logTurn ? logFiles : Object.fromEntries((snapTurn?.files ?? []).map((f) => [f.path, { added: f.added, removed: f.removed }]));
  const turn: { n: number } | null = logTurn ?? snapTurn;
  const [open, setOpen] = useState<{ turn: number; path: string } | null>(null);
  const added = Object.values(files).reduce((a, f) => a + f.added, 0);
  const removed = Object.values(files).reduce((a, f) => a + f.removed, 0);
  const snap = data?.turns.find((t) => t.n === turn?.n)?.snapshot;
  const undo = async () => {
    if (!turn) return;
    try { const r = await api.undo(summary.id, turn.n); say(`Undid turn ${pad2(turn.n)}. Redo ref ${r.redo_ref}`); } catch (e) { say(errText(e)); }
  };
  return (
    <>
      <div className="sc">
        {turn ? (
          <>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "baseline", marginBottom: 8 }}>
              <span className="lbl" style={{ color: "var(--ink)" }}>Turn {pad2(turn.n)} · {Object.keys(files).length} file{Object.keys(files).length === 1 ? "" : "s"}</span>
              <span className="code" style={{ fontSize: 11 }}><span style={{ color: "var(--accent)" }}>+{added}</span> <span style={{ color: "var(--del-ink)" }}>−{removed}</span></span>
            </div>
            {Object.entries(files).map(([p, f]) => (
              <div className="kv" key={p}><span className="code" style={{ fontSize: 12, color: "var(--ink)", overflowWrap: "anywhere" }}>{p}</span><b><span style={{ color: "var(--accent)" }}>+{f.added}</span> {f.removed ? <span style={{ color: "var(--del-ink)" }}>−{f.removed}</span> : null}</b></div>
            ))}
            <div style={{ display: "flex", gap: 6, marginTop: 12 }}>
              <button className="btn sm" onClick={() => void undo()}>Undo turn {pad2(turn.n)} <kbd>⌘Z</kbd></button>
              <button className="btn sm" onClick={() => setOpen({ turn: turn.n, path: Object.keys(files)[0] })}>Open diff</button>
            </div>
          </>
        ) : <div style={{ color: "var(--ink-3)", fontSize: 13.5 }}>No file changes yet.</div>}
      </div>
      <div className="sc" style={{ borderBottom: 0 }}>
        <div className="lbl" style={{ marginBottom: 6 }}>Session · {data?.session.files ?? 0} files</div>
        {snap && turn && <div className="kv"><span>Snapshot before turn {pad2(turn.n)}</span><b>{snap}</b></div>}
        <div className="kv"><span>Total</span><b><span style={{ color: "var(--accent)" }}>+{data?.session.added ?? 0}</span> <span style={{ color: "var(--del-ink)" }}>−{data?.session.removed ?? 0}</span></b></div>
      </div>
      {open && <DiffDialog session={summary.id} turn={open.turn} path={open.path} onClose={() => setOpen(null)} />}
    </>
  );
}

function PlanTab({ log, recorded }: { log: SessionState; recorded: boolean }) {
  const done = log.plan.filter((p) => p.status === "done").length;
  return (
    <div className="sc" style={{ borderBottom: 0 }}>
      <div className="lbl" style={{ marginBottom: 10, color: "var(--ink)" }}>Agent plan · {done} of {log.plan.length}</div>
      {log.plan.length === 0 && <div style={{ color: "var(--ink-3)", fontSize: 13.5 }}>{recorded ? "The agent has not shared a plan." : "Plan steps were not recorded for this session."}</div>}
      <div style={{ display: "grid", gridTemplateColumns: "22px minmax(0, 1fr)", rowGap: 9, fontSize: 14 }}>
        {log.plan.map((p, i) => (
          <PlanRow key={i} status={p.status} text={p.text} />
        ))}
      </div>
    </div>
  );
}

function PlanRow({ status, text }: { status: "pending" | "running" | "done"; text: string }) {
  return (
    <>
      {status === "done" ? <span style={{ color: "var(--accent)", fontWeight: 700 }} aria-label="done">—</span>
        : status === "running" ? <span style={{ color: "var(--accent)" }} aria-label="running">●</span>
        : <span style={{ color: "var(--ink-3)" }} aria-label="pending">○</span>}
      <span style={status === "done" ? { color: "var(--ink-3)", textDecoration: "line-through" } : status === "running" ? { fontWeight: 700 } : undefined}>{text}</span>
    </>
  );
}

function EventsTab({ log, summary, recorded }: { log: SessionState; summary: SessionRow; recorded: boolean }) {
  const rows = Object.entries(log.counts).sort((a, b) => b[1] - a[1]);
  return (
    <div className="sc" style={{ borderBottom: 0 }}>
      <div className="lbl" style={{ marginBottom: 8, color: "var(--ink)" }}>Events this session</div>
      {!recorded && <div style={{ color: "var(--ink-3)", fontSize: 13.5, lineHeight: 1.5 }}>No events were recorded for this session.</div>}
      {rows.map(([k, n]) => <div className="kv" key={k}><span className="code" style={{ fontSize: 11.5 }}>{k}</span><b>{n.toLocaleString("en-US")}</b></div>)}
      <div style={{ marginTop: 8, fontSize: 11.5, color: "var(--ink-3)" }}>Nothing an agent sends is dropped; unknown events are counted here.</div>
      {recorded && isEnded(summary) && <div className="code" style={{ marginTop: 8, fontSize: 11.5, color: "var(--ink-3)", overflowWrap: "anywhere" }}>aura sessions show {summary.id.slice(0, 8)}</div>}
    </div>
  );
}
