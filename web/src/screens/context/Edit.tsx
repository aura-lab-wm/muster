// Context edits with versions, in the Context window: the CHANGES bar (what is pending, Preview, Apply; the versions as
// horizons v1 v2 v3) and the layer drawer that any core-sample layer or ledger row opens (the system prompt, an MCP
// server's tools with their tokens, skills, custom agents, commands, memory files, the versions). The same bar and
// drawers for every agent: what an agent cannot change yet says so in place. Data: crates/aura-server/src/ctxedit.rs.
import { Fragment, createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { api } from "../../api/client";
import { useEscape } from "../../components/overlay";
import type { ContextEditDoc, ContextItemDoc, ContextPending, ContextPreview, ContextView, EditCap } from "../../api/types";
import { emptyPending, isEmpty, mcpPending, pendingSummary, toggleMcp, type LayerRef } from "../../state/contextEdit";
import { mcpInventoryNote } from "../../state/coreSample";
import { tk } from "../../state/contextModel";

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));
const pl = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;
const clock = (iso: string) => { const d = new Date(iso); return Number.isNaN(d.getTime()) ? iso : d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }); };

export interface EditApi {
  doc: ContextEditDoc | null;
  pending: ContextPending;
  setPending: (p: ContextPending) => void;
  preview: ContextPreview | null;
  busy: "preview" | "apply" | "restore" | "reconcile" | null;
  error: string | null;
  open: (r: LayerRef) => void;
  doPreview: () => void;
  apply: () => void;
  restore: (n: number) => void;
  reconcile: () => void;
  discard: () => void;
}

/** Opens a layer's drawer; null outside the Context window (rows are plain there). */
export const LayerOpen = createContext<((r: LayerRef) => void) | null>(null);
const EditCtx = createContext<EditApi | null>(null);

/** The page's edit state: the versions doc (read again when a version arrives), the pending set, preview, apply. */
export function useContextEdit(id: string, view: ContextView | null, say: (t: string) => void): EditApi & { drawer: LayerRef | null; close: () => void } {
  const [doc, setDoc] = useState<ContextEditDoc | null>(null);
  const [pending, setPendingRaw] = useState<ContextPending>(emptyPending);
  const [preview, setPreview] = useState<ContextPreview | null>(null);
  const [busy, setBusy] = useState<EditApi["busy"]>(null);
  const [error, setError] = useState<string | null>(null);
  const [drawer, setDrawer] = useState<LayerRef | null>(null);
  const nVersions = view?.versions?.length ?? 0;
  const live = view?.live ?? false;
  const running = !!view?.running;
  useEffect(() => {
    let gone = false;
    api.contextEdit(id).then((d) => { if (!gone) setDoc(d); }, () => { if (!gone) setDoc(null); });
    return () => { gone = true; };
  }, [id, nVersions, live, running, view?.latest?.turn]);
  useEffect(() => { setPendingRaw(emptyPending()); setPreview(null); setError(null); setDrawer(null); }, [id]);
  const setPending = useCallback((p: ContextPending) => { setPendingRaw(p); setPreview(null); setError(null); }, []);
  const reload = () => api.contextEdit(id).then(setDoc, () => undefined);
  const doPreview = () => {
    if (busy || isEmpty(pending)) return;
    setBusy("preview");
    api.contextPreview(id, pending).then((p) => { setPreview(p); setError(null); }, (e) => setError(errText(e))).finally(() => setBusy(null));
  };
  const apply = () => {
    if (busy || isEmpty(pending)) return;
    setBusy("apply");
    api.contextApply(id, pending).then((r) => {
      setPendingRaw(emptyPending()); setPreview(null); setError(null);
      say(r.confirming ? `v${r.version.n} is set: Claude confirms the conversation at the next prompt` : `Context v${r.version.n} in force: ${r.version.summary}`);
      void reload();
    }, (e) => setError(errText(e))).finally(() => setBusy(null));
  };
  const restore = (n: number) => {
    if (busy) return;
    setBusy("restore");
    api.contextRestore(id, n).then((r) => {
      setPendingRaw(emptyPending()); setPreview(null); setError(null);
      say(`v${n} brought back as v${r.version.n}`);
      void reload();
    }, (e) => setError(errText(e))).finally(() => setBusy(null));
  };
  const reconcile = () => {
    if (busy) return;
    setBusy("reconcile");
    api.contextReconcile(id).then((r) => {
      setError(null);
      say(`v${r.version.restored_from ?? r.version.n} is back, checked: Claude confirms the conversation at the next prompt`);
      void reload();
    }, (e) => setError(errText(e))).finally(() => setBusy(null));
  };
  const discard = () => setPending(emptyPending());
  // a failed apply may have stopped edits: read the state again
  useEffect(() => { if (error) void api.contextEdit(id).then(setDoc, () => undefined); }, [error, id]);
  return { doc, pending, setPending, preview, busy, error, open: setDrawer, doPreview, apply, restore, reconcile, discard, drawer, close: () => setDrawer(null) };
}

export function EditProvider({ value, children }: { value: EditApi; children: ReactNode }) {
  return <EditCtx.Provider value={value}><LayerOpen.Provider value={value.open}>{children}</LayerOpen.Provider></EditCtx.Provider>;
}

/** What the bar's middle says: why nothing can change, what is pending (with the preview), or what is in force. */
function barText(e: EditApi, who: string, live: boolean, running: boolean, compact = false, viewLoaded = true): { text: ReactNode; can: boolean } {
  const caps = e.doc?.caps;
  const anyCap = !!caps && Object.values(caps).some((c) => c.ok);
  const cur = e.doc?.versions.find((v) => v.n === e.doc?.current) ?? e.doc?.versions[e.doc.versions.length - 1] ?? null;
  if (e.doc?.gate === "applying" && !e.busy) return { text: <>A change is being applied…</>, can: false };
  if (e.doc?.gate === "confirming") return { text: <>Waiting for Claude to confirm the conversation · <b>v{e.doc.confirming}</b> is committed at the next prompt</>, can: false };
  if (e.doc?.blocked) return { text: <span className="err" title={`Stopped: ${e.doc.blocked}`}>Stopped: {e.doc.blocked}</span>, can: false };
  if (e.error) return { text: <span className="err">{e.error}</span>, can: anyCap && live };
  if (!viewLoaded && !e.doc) return { text: <>Waiting for {who}'s context · versions and edits appear here</>, can: false };
  if (!live) return { text: "The session has ended: its layers and versions open read-only", can: false };
  if (!anyCap) return { text: <>Not changeable for {who} yet · every layer opens read-only</>, can: false };
  if (isEmpty(e.pending)) return { text: <>Nothing pending · <b>v{cur?.n ?? 1}</b> in force{cur && cur.n > 1 ? ` (${cur.summary})` : ""}{compact ? "" : " · open any layer to change it"}</>, can: true };
  const p = e.preview;
  const after = p?.after_next_turn.length ? ` · ${p.after_next_turn.join(" and ")}: shows after the next turn` : "";
  const cache = p?.cache_warning?.tokens != null ? ` · the next turn re-reads ~${tk(p.cache_warning.tokens)} without cache` : "";
  // the agent's own per-server figures; its context total moves with its next API call (PROVEN on claude 2.1.326: the
  // breakdown after mcp_toggle drops the server's instructions and deferred tools, the total stays until a turn)
  const off = p ? p.mcp.filter((m) => m.to === "off") : [];
  const inCtx = off.reduce((a, m) => a + m.tokens_loaded + m.tokens_instructions, 0);
  const onDemand = off.reduce((a, m) => a + m.tokens_deferred, 0);
  const delta = off.length ? ` · −${tk(inCtx)} in context, −${tk(onDemand)} on demand (from ${who}'s breakdown)` : "";
  return { text: <>Pending <b>{pendingSummary(e.pending)}</b>{p ? <span className="pv">{delta}{after}{cache}{p.restart ? ` · ${who} restarts on the same conversation` : ""}</span> : null}{running ? " · applies between turns" : ""}</>, can: true };
}

/** The CHANGES bar, the same for every agent: one line in the Context screen; in the narrow tab the line wraps on top
 *  and the actions and versions take the row (or rows) below. */
export function EditBar({ e, who, live, running, compact = false, viewLoaded = true }: { e: EditApi; who: string; live: boolean; running: boolean; /** a narrow panel: the line of text above, the buttons and versions below */ compact?: boolean; viewLoaded?: boolean }) {
  const { text, can } = barText(e, who, live, running, compact, viewLoaded);
  const vs = e.doc?.versions ?? [];
  const cur = e.doc?.current ?? (vs.length ? vs[vs.length - 1].n : 1);
  const keep = compact ? 3 : 7;
  const shown = vs.length > keep ? vs.slice(-keep) : vs;
  const has = !isEmpty(e.pending);
  const blocked = !!(e.doc?.blocked || e.error);
  const confirming = e.doc?.gate === "confirming" || e.doc?.gate === "applying";
  // the whole line as plain text, for the hover title (the wide bar cuts it with an ellipsis; the narrow one wraps it)
  const txRef = useRef<HTMLSpanElement>(null);
  const [full, setFull] = useState<string | undefined>(undefined);
  useLayoutEffect(() => { const t = txRef.current?.textContent ?? ""; setFull((f) => (f === t ? f : t)); });
  const stateCls = blocked ? " is-blocked" : has ? " has-pending" : confirming ? " is-confirming" : "";
  return (
    <div className={`cx-edit${compact ? " compact" : ""}${stateCls}`} role="region" aria-label="Context changes" data-testid="edit-bar">
      <span className="lab">Changes</span>
      <span ref={txRef} className="tx" role="status" title={full || undefined}>{text}</span>
      {compact && <span className="brk" aria-hidden="true" />}
      {e.doc?.blocked
        ? <button type="button" className="cx-btn go" disabled={!!e.busy} onClick={e.reconcile} aria-busy={e.busy === "reconcile" || undefined} title="Record what really runs as a new version and allow edits again">{e.busy === "reconcile" ? "Reconciling…" : "Reconcile"}</button>
        : <button type="button" className={`cx-btn${has && can ? " ready" : ""}`} disabled={!can || !has || !!e.busy} onClick={e.doPreview} aria-busy={e.busy === "preview" || undefined}>{e.busy === "preview" ? "Previewing…" : "Preview"}</button>}
      <button type="button" className="cx-btn go" disabled={!can || !has || running || !!e.busy} onClick={e.apply} aria-busy={e.busy === "apply" || undefined} title={running ? "Applies between turns" : undefined}>{e.busy === "apply" ? "Applying…" : "Apply"}</button>
      <button type="button" className="cx-btn" disabled={!has || !!e.busy} onClick={e.discard}>Discard</button>
      <span className="sep" aria-hidden="true" />
      {!compact && <span className="lab">Versions</span>}
      <span className="vs" role="group" aria-label="Versions">
        {(shown.length ? shown : [{ n: 1, summary: "as started" }]).map((v) => (
          <button type="button" key={v.n} className={`cx-v${v.n === cur ? " on" : ""}`} aria-pressed={v.n === cur} title={`v${v.n}: ${v.summary}`} onClick={() => e.open({ kind: "versions", n: v.n })}>v{v.n}</button>
        ))}
      </span>
      {!compact && <button type="button" className="cx-btn" onClick={() => e.open({ kind: "versions" })}>All versions</button>}
    </div>
  );
}

// ---- the drawer ---------------------------------------------------------------------------------------------------

function useItem(id: string, kind: string | null, name: string, deps: unknown): { item: ContextItemDoc | null; err: string | null } {
  const key = JSON.stringify([id, kind, name]);
  const [st, setSt] = useState<{ key: string; item: ContextItemDoc | null; err: string | null } | null>(null);
  useEffect(() => {
    if (!kind) return;
    let gone = false;
    api.contextItem(id, kind, name).then((item) => { if (!gone) setSt({ key, item, err: null }); }, (e) => { if (!gone) setSt({ key, item: null, err: errText(e) }); });
    return () => { gone = true; };
  }, [id, kind, name, key, deps]);
  return st?.key === key ? st : { item: null, err: null };
}

function Change({ cap, who, children }: { cap: EditCap | undefined; who: string; children?: ReactNode }) {
  return (
    <section className="dr-change" aria-label="Change">
      <h3>Change</h3>
      {!cap ? <p className="why">Not changeable for {who} yet</p> : cap.ok ? <>{children}<p className="how">{cap.how}</p></> : <p className="why">{cap.why}</p>}
    </section>
  );
}

const TITLE: Record<LayerRef["kind"], string> = { system_prompt: "System prompt", mcp: "MCP server", mcp_all: "MCP servers", skills: "Skills", agents: "Custom agents", commands: "Commands", memory: "Memory files", turn: "Turn", category: "Context", versions: "Versions" };

export function LayerDrawer({ id, view, who, at, onClose, onOpen }: { id: string; view: ContextView | null; who: string; at: LayerRef; onClose: () => void; onOpen: (r: LayerRef) => void }) {
  const e = useContext(EditCtx)!;
  const ref = useRef<HTMLElement>(null);
  const back = useRef<Element | null>(document.activeElement);
  useEscape(true, onClose);
  useEffect(() => {
    ref.current?.querySelector<HTMLElement>("button, [tabindex]")?.focus();
    const b = back.current;
    return () => { if (b instanceof HTMLElement && b.isConnected) b.focus(); };
  }, []);
  const title = at.kind === "mcp" ? at.name : (at.kind === "turn" || at.kind === "category") ? at.label : at.kind === "memory" && at.name ? at.name.replace(/^.*[\\/]/, "") : TITLE[at.kind];
  return (
    <div className="cx-drawer-wrap">
      <div className="cx-scrim" onClick={onClose} aria-hidden="true" />
      <aside ref={ref} className="cx-drawer" role="dialog" aria-modal="true" aria-label={`${TITLE[at.kind]}: ${title}`} data-testid="layer-drawer">
        <header className="dr-hd">
          {title !== TITLE[at.kind] && <span className="lab">{TITLE[at.kind]}</span>}
          <b className={at.kind === "mcp" || at.kind === "memory" ? "code" : undefined}>{title}</b>
          <button type="button" className="dr-x" aria-label="Close" onClick={onClose}>
            <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true"><path d="M2.5 2.5l7 7M9.5 2.5l-7 7" /></svg>
          </button>
        </header>
        <div className="dr-body">
          <DrawerBody id={id} view={view} who={who} at={at} e={e} onOpen={onOpen} />
        </div>
      </aside>
    </div>
  );
}

function DrawerBody({ id, view, who, at, e, onOpen }: { id: string; view: ContextView | null; who: string; at: LayerRef; e: EditApi; onOpen: (r: LayerRef) => void }) {
  const live = view?.live ?? false;
  const caps = e.doc?.caps ?? undefined;
  const kind = at.kind === "mcp" ? "mcp" : at.kind === "system_prompt" ? "system_prompt" : at.kind === "skills" ? "skills" : at.kind === "agents" ? "agents" : at.kind === "commands" ? "commands" : at.kind === "memory" && at.name ? "memory" : null;
  const name = at.kind === "mcp" || at.kind === "memory" ? at.name : "";
  const { item, err } = useItem(id, live ? kind : null, name, view?.latest?.total);
  const [detail, setDetail] = useState<string | null>(null);
  useEffect(() => setDetail(null), [at]);
  if (at.kind === "versions") return <Versions e={e} who={who} live={live} running={!!view?.running} focus={at.n} />;
  if (at.kind === "category") return <dl className="dr-kv"><dt>In context</dt><dd>{tk(at.tokens)} tokens</dd></dl>;
  if (at.kind === "turn") return <><p className="dr-p">{tk(at.tokens)} added to the context by this turn: its prompt, the agent's answer and its tool calls and results.</p><Change cap={{ ok: false, why: "a turn's messages are the conversation itself: nothing to switch off" }} who={who} /></>;
  if (at.kind === "mcp_all") return <McpAll view={view} e={e} who={who} onOpen={onOpen} />;
  if (at.kind === "memory" && !at.name) {
    const files = view?.latest?.memory_files ?? [];
    return <><div className="dr-list">{files.map((f) => <button type="button" className="dr-row" key={f.path} onClick={() => onOpen({ kind: "memory", name: f.path })}><span className="nm code">{f.path}</span><span className="dt">{f.kind}</span><span className="num">{tk(f.tokens)}</span></button>)}{files.length === 0 && <p className="dr-p">No memory file reported</p>}</div><Change cap={caps?.memory} who={who} /></>;
  }
  if (!live) {
    const snapshot = view?.latest;
    if (!view) return <p className="dr-p">Reading context…</p>;
    if (at.kind === "skills" || at.kind === "agents" || at.kind === "commands") {
      const count = snapshot?.[at.kind === "commands" ? "slash_commands" : at.kind];
      const one = at.kind === "commands" ? "command" : at.kind === "agents" ? "agent" : "skill";
      return <><dl className="dr-kv"><dt>{view.origins?.[at.kind] === "aura" ? "Found locally" : "Reported"}</dt><dd>{count ? `${pl(count.count, one)} · ${tk(count.tokens)} tokens` : "Not reported"}</dd></dl><p className="dr-p">This session has ended. Individual entries are available in live sessions.</p></>;
    }
    if (at.kind === "memory") {
      const file = snapshot?.memory_files.find((f) => f.path === at.name);
      return <><dl className="dr-kv"><dt>Path</dt><dd className="code">{at.name}</dd>{file && <><dt>Kind</dt><dd>{file.kind}</dd><dt>Size</dt><dd>{tk(file.tokens)} tokens</dd></>}</dl><p className="dr-p">File contents are available in live sessions.</p></>;
    }
    if (at.kind === "mcp") {
      const server = snapshot?.mcp.servers.find((s) => s.name === at.name);
      if (server) return <><dl className="dr-kv"><dt>Status</dt><dd>{server.status}</dd></dl><p className="dr-p">Individual tools are available in live sessions.</p></>;
    }
    const tokens = snapshot?.categories.find((c) => c.id === "system_prompt")?.tokens;
    return <>{at.kind === "system_prompt" && tokens != null && <dl className="dr-kv"><dt>In context</dt><dd>{tk(tokens)} tokens</dd></dl>}<p className="dr-p">This session has ended. Further details are available in live sessions.</p></>;
  }
  if (err) return <p className="dr-p err">{err}</p>;
  if (!item) return <p className="dr-p">Reading…</p>;
  switch (item.kind) {
    case "system_prompt":
      return <>
        <dl className="dr-kv"><dt>In context</dt><dd>{item.tokens != null ? `${tk(item.tokens)} tokens` : "not reported"}</dd><dt>Source</dt><dd>{item.from ?? "–"}</dd></dl>
        {item.text ? <pre className="dr-pre">{item.text}</pre> : <p className="dr-p">{item.missing}</p>}
        <Change cap={item.change} who={who}><PromptEdit e={e} /></Change>
      </>;
    case "mcp": {
      const off = item.server.status === "disabled";
      const p = mcpPending(e.pending, item.name);
      const loaded = item.tools.filter((t) => t.loaded).reduce((a, t) => a + t.tokens, 0);
      const deferred = item.tools.filter((t) => !t.loaded).reduce((a, t) => a + t.tokens, 0);
      return <>
        <dl className="dr-kv"><dt>Status</dt><dd>{item.server.status}</dd><dt>Tools</dt><dd>{item.tools_known ? pl(item.tools.length, "tool") : item.server.tools > 0 ? `${pl(item.server.tools, "tool")} (no per-tool list)` : "Not reported"}</dd><dt>In context</dt><dd>{item.tools_known ? `${tk(loaded + item.instructions_tokens)} (${tk(loaded)} tools · ${tk(item.instructions_tokens)} instructions)` : item.server.tokens > 0 ? tk(item.server.tokens) : "Not reported"}</dd><dt>On demand</dt><dd>{item.tools_known ? `${tk(deferred)} deferred` : "Not reported"}</dd><dt>Calls</dt><dd>{item.calls} this session</dd></dl>
        <div className="dr-list">{item.tools.map((t) => <div className="dr-row static" key={t.name}><span className="nm code">{t.name.replace(/^mcp__[^_]+(?:_[^_]+)*?__/, "")}</span><span className="dt">{t.loaded ? "loaded" : "deferred"}</span><span className="num">{tk(t.tokens)}</span></div>)}</div>
        <Change cap={item.change} who={who}>
          <button type="button" className={`cx-btn${p ? " on" : ""}`} aria-pressed={!!p} onClick={() => e.setPending(toggleMcp(e.pending, item.name, off))}>{p ? `Pending: switch ${p}` : off ? "Switch on" : "Switch off"}</button>
        </Change>
      </>;
    }
    case "skills": case "agents": case "commands": {
      const one = item.kind === "skills" ? "skill" : item.kind === "agents" ? "agent" : "command";
      return <>
        <dl className="dr-kv"><dt>{item.count_origin === "aura" ? "Found locally" : "Loaded"}</dt><dd>{item.count ? `${pl(item.count.count, one)} · ${tk(item.count.tokens)}` : "not reported"}</dd></dl>
        {item.list_origin === "aura" && <p className="dr-p">Aura found these {item.kind} in {who}’s configured folders. Token sizes are estimates.</p>}
        <div className="dr-list">
          {(item.items ?? []).map((x) => <Fragment key={x.name}>
            <button type="button" className={`dr-row${detail === x.name ? " on" : ""}`} aria-expanded={detail === x.name} onClick={() => setDetail(detail === x.name ? null : x.name)}>
              <span className="nm">{x.name}</span><span className="dt">{x.source}</span><span className="num">{tk(x.tokens)}</span>
            </button>
            {detail === x.name && <InventoryDetail id={id} kind={one} name={x.name} />}
          </Fragment>)}
          {item.listed && item.items.length === 0 && <p className="dr-p">{item.list_origin === "aura" ? "No entries found in the configured folders." : "The agent returned an empty list."}</p>}
          {!item.listed && <p className="dr-p">{item.count ? `${who} reported a count without individual names.` : `No item list is available for ${who}.`}</p>}
        </div>
        <Change cap={item.change} who={who}>{item.kind !== "agents" && <SkillsToggle e={e} />}</Change>
      </>;
    }
    case "memory":
      return <><dl className="dr-kv"><dt>Path</dt><dd className="code">{item.file.path}</dd><dt>Kind</dt><dd>{item.file.kind}</dd><dt>In context</dt><dd>{tk(item.file.tokens)}</dd></dl>{item.content != null ? <pre className="dr-pre">{item.content}</pre> : <p className="dr-p">{item.content_note}</p>}<Change cap={item.change} who={who} /></>;
    default:
      return null;
  }
}

function InventoryDetail({ id, kind, name }: { id: string; kind: string; name: string }) {
  const { item, err } = useItem(id, kind, name, null);
  if (err) return <p className="dr-p err">{err}</p>;
  if (!item || (item.kind !== "skill" && item.kind !== "agent" && item.kind !== "command")) return <p className="dr-p">Reading…</p>;
  return <dl className="dr-kv sel"><dt>{item.item.name}</dt><dd>{item.description ?? "no description in its file"}</dd><dt>File</dt><dd className="code">{item.item.path || "–"}</dd><dt>Size</dt><dd>{tk(item.item.tokens)}</dd></dl>;
}

function SkillsToggle({ e }: { e: EditApi }) {
  const cur = e.doc?.versions.find((v) => v.n === e.doc?.current)?.changes.skills_off ?? false;
  const want = e.pending.skills_off;
  const next = !(want ?? cur);
  return <button type="button" className={`cx-btn${want != null ? " on" : ""}`} aria-pressed={want != null} onClick={() => e.setPending({ ...e.pending, skills_off: want != null ? null : next })}>{want != null ? `Pending: every skill and command ${want ? "off" : "on"}` : cur ? "Turn skills and commands back on" : "Turn off every skill and command"}</button>;
}

function PromptEdit({ e }: { e: EditApi }) {
  const [text, setText] = useState(e.pending.append_prompt ?? e.pending.replace_prompt ?? "");
  const [mode, setMode] = useState<"append" | "replace">(e.pending.replace_prompt ? "replace" : "append");
  const cur = e.doc?.versions.find((v) => v.n === e.doc?.current)?.changes.system_prompt ?? null;
  const set = () => e.setPending({ ...e.pending, append_prompt: mode === "append" ? text : null, replace_prompt: mode === "replace" ? text : null, clear_prompt: false });
  return (
    <div className="dr-prompt">
      <div className="seg" role="radiogroup" aria-label="How">
        <button type="button" role="radio" aria-checked={mode === "append"} onClick={() => setMode("append")}>Add after the agent's prompt</button>
        <button type="button" role="radio" aria-checked={mode === "replace"} onClick={() => setMode("replace")}>Replace it</button>
      </div>
      <textarea aria-label="System prompt text" rows={4} value={text} onChange={(ev) => setText(ev.target.value)} placeholder="One line the agent reads with every request" />
      <div className="row">
        <button type="button" className="cx-btn" disabled={!text.trim()} onClick={set}>Add to pending</button>
        {cur && <button type="button" className="cx-btn" onClick={() => e.setPending({ ...e.pending, append_prompt: null, replace_prompt: null, clear_prompt: true })}>Back to the agent's own prompt</button>}
        <span className="note">Shows after the next turn. The text is kept in a private file, never in the transcript.</span>
      </div>
    </div>
  );
}

function McpAll({ view, e, who, onOpen }: { view: ContextView | null; e: EditApi; who: string; onOpen: (r: LayerRef) => void }) {
  const servers = useMemo(() => (view?.latest?.mcp.servers ?? []).slice().sort((a, b) => (a.status === "disabled" ? 1 : 0) - (b.status === "disabled" ? 1 : 0) || b.tokens - a.tokens), [view?.latest]);
  const cap = e.doc?.caps?.mcp;
  return <>
    <div className="dr-list">
      {servers.map((s) => {
        const p = mcpPending(e.pending, s.name);
        const off = s.status === "disabled";
        const up = s.status === "connected" || s.status === "used";
        const warn = s.status === "needs-auth" || s.status === "failed";
        return (
          <div className={`dr-row mcp${off ? " off" : ""}${p ? " pending" : ""}`} key={s.name}>
            <button type="button" className="nm lnk" onClick={() => onOpen({ kind: "mcp", name: s.name })}><i className={`dr-sdot${up ? " on" : warn ? " warn" : ""}`} aria-hidden="true" />{s.name}</button>
            <span className={`dt${warn ? " warn" : ""}`}>{s.status}</span>
            <span className="num">{s.tokens > 0 ? tk(s.tokens) : "–"}</span>
            {cap?.ok ? <button type="button" className={`sw${p ? " on" : ""}`} aria-pressed={!!p} aria-label={`${off ? "Switch on" : "Switch off"} ${s.name}`} onClick={() => e.setPending(toggleMcp(e.pending, s.name, off))}>{p ? `→ ${p}` : off ? "On" : "Off"}</button> : <span />}
          </div>
        );
      })}
      {servers.length === 0 && <p className="dr-p">{mcpInventoryNote(view, who) ?? "No MCP servers listed"}</p>}
    </div>
    <Change cap={cap} who={who} />
  </>;
}

function Versions({ e, who, live, running, focus }: { e: EditApi; who: string; live: boolean; running: boolean; focus?: number }) {
  const vs = (e.doc?.versions ?? []).slice().reverse();
  const cur = e.doc?.current;
  const can = !!e.doc?.caps && Object.values(e.doc.caps).some((c) => c.ok) && live;
  const key = e.doc?.folder_key;
  return <>
    <p className="dr-p">Every change is kept. Bringing a version back makes a new version with its settings; the conversation goes on in the same session.</p>
    {key && "path" in key && <dl className="dr-kv"><dt>Folder's MCP now</dt><dd className="code">disabledMcpServers: {key.disabledMcpServers == null ? "(not set)" : JSON.stringify(key.disabledMcpServers)}</dd></dl>}
    <ol className="dr-vers">
      {vs.map((v) => (
        <li key={v.n} className={`${v.n === cur ? "cur" : ""}${v.n === focus ? " focus" : ""}`}>
          <span className="vn">v{v.n}</span>
          <span className="vt"><b>{v.reason === "start" ? "How the session started" : v.restored_from ? `v${v.restored_from} brought back (${v.summary})` : v.summary}</b><small>{clock(v.created_at)} · after turn {v.at_turn}{v.restored_from ? ` · v${v.restored_from} brought back` : ""}{v.applied_via && v.applied_via !== "start" ? ` · ${v.applied_via}` : ""}{v.total_before != null || v.total_after != null ? ` · ${v.total_before != null ? tk(v.total_before) : "–"} → ${v.total_after != null ? tk(v.total_after) : "–"}` : ""}</small>
            {v.claude_folder_key ? <small className="code">disabledMcpServers: {v.claude_folder_key.disabledMcpServers == null ? "(not set)" : JSON.stringify(v.claude_folder_key.disabledMcpServers)}</small>
              : v.key_error ? <small>MCP servers not observed ({v.key_error}): cannot be brought back</small> : null}
          </span>
          {v.n === cur ? <span className="now">in force</span> : <button type="button" className="cx-btn" disabled={!can || running || !!e.busy || !!e.doc?.blocked || (!v.claude_folder_key && !!v.key_error)} title={!can ? `Not changeable for ${who} yet` : e.doc?.blocked ? "Reconcile first" : !v.claude_folder_key && v.key_error ? "Its MCP servers were not observed" : running ? "Applies between turns" : undefined} onClick={() => e.restore(v.n)}>{e.busy === "restore" ? "Bringing back…" : "Bring back"}</button>}
        </li>
      ))}
    </ol>
  </>;
}
