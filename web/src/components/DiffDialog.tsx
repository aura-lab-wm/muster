import { memo, useEffect, useMemo, useRef, useState } from "react";
import { api } from "../api/client";
import { displayOf, pad2 } from "../format";
import { sharedNote } from "../state/changes";
import { parseUnified, type DiffView } from "../state/diff";
import { initialFile } from "../state/paths";
import { useAsync, useStoreActions, useStoreSel } from "../state/store";
import { usePending } from "../state/pending";
import { BrandIcon } from "./BrandIcon";
import { DiffPaneSkeleton, DiffSkeleton, TurnListSkeleton } from "./Skeletons";
import { UndoTurn } from "./UndoTurn";
import { useEscape, useLeave, useReturnFocus } from "./overlay";

/** Numbered diff lines: old number, new number, sign, text. Used in the transcript and in the Changes dialog. */
export const DiffLines = memo(function DiffLines({ lines, limit }: { lines: DiffView["lines"]; limit?: number }) {
  const shown = limit ? lines.slice(0, limit) : lines;
  return (
    <div className="sx-dlines">
      {shown.map((l, i) => (
        <div key={i} className={`dl ${l.kind === "add" ? "a" : l.kind === "del" ? "d" : "c"}`}>
          <span className="g">{l.a ?? ""}</span>
          <span className="g">{l.b ?? ""}</span>
          <span className="s" aria-label={l.kind === "add" ? "added" : l.kind === "del" ? "removed" : undefined}>
            {l.kind === "add" ? "+" : l.kind === "del" ? "−" : ""}
          </span>
          <span className="tx">{l.text}</span>
        </div>
      ))}
      {limit && lines.length > limit && <div className="sx-more">… {lines.length - limit} more lines</div>}
    </div>
  );
});

/** A unified diff split at its `@@` lines, each hunk numbered on its own. */
function hunksOf(unified: string): { header: string; lines: DiffView["lines"] }[] {
  const out: { head: string; body: string[] }[] = [];
  for (const raw of unified.split("\n")) {
    if (raw.startsWith("@@")) out.push({ head: raw, body: [raw] });
    else if (out.length) out[out.length - 1].body.push(raw);
  }
  return out.map((h) => ({ header: h.head, lines: parseUnified(h.body.join("\n")).lines }));
}

function splitPath(p: string): [string, string] {
  const i = Math.max(p.lastIndexOf("/"), p.lastIndexOf("\\"));
  return i >= 0 ? [p.slice(0, i + 1), p.slice(i + 1)] : ["", p];
}

const DiffPane = memo(function DiffPane({ session, turn, path }: { session: string; turn: number; path: string }) {
  const { data, error } = useAsync(() => api.diff(session, turn, path), [session, turn, path]);
  const hunks = useMemo(() => (data ? hunksOf(data.unified) : []), [data]);
  const added = hunks.reduce((a, h) => a + h.lines.filter((l) => l.kind === "add").length, 0);
  const removed = hunks.reduce((a, h) => a + h.lines.filter((l) => l.kind === "del").length, 0);
  const [dir, base] = splitPath(path);
  return (
    <div className="sx-dpane">
      <div className="fh">
        <span className="p" title={path}>
          <svg className="fh-ic" width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
            <rect x="3" y="2" width="10" height="12" rx="1.5" />
            <path d="M5.5 6h5M5.5 8.8h5M5.5 11.4h3" strokeLinecap="round" />
          </svg>
          <span>{dir ? <span className="dir">{dir}</span> : null}{base}</span>
        </span>
        {data && (
          <span className="tot">
            <span className="diff-stat plus">+{added}</span>
            <span className="diff-stat minus">−{removed}</span>
            <span className="hkc">
              {hunks.length} hunk{hunks.length === 1 ? "" : "s"}
            </span>
          </span>
        )}
      </div>
      {error && <div role="alert" className="sx-derr">{error}</div>}
      {!data && !error && <DiffSkeleton />}
      {data && (
        <div className="dscroll">
          {hunks.map((h, i) => (
            <div key={i} className="sx-hunk">
              <div className="hh">
                <b>{h.header.replace(/^(@@[^@]*@@).*$/, "$1")}</b>
                <span className="fn">{h.header.replace(/^@@[^@]*@@/, "").trim()}</span>
              </div>
              <DiffLines lines={h.lines} />
            </div>
          ))}
          {hunks.length === 0 && <div className="sx-dnote">No textual changes to show for this file.</div>}
        </div>
      )}
    </div>
  );
});

/** The Changes dialog: every turn with its snapshot on the left, the chosen file's diff on the right. */
export const DiffDialog = memo(function DiffDialog({
  session,
  turn,
  path,
  onClose: close,
}: {
  session: string;
  turn: number;
  path: string;
  onClose: () => void;
}) {
  const sum = useStoreSel((c) => c.sessions.find((s) => s.id === session) ?? null);
  const agents = useStoreSel((c) => c.agents);
  const { say } = useStoreActions();
  const pending = usePending();
  // Closing plays a short exit; Esc closes this dialog only when it is the topmost overlay; focus goes back to what opened it.
  const [leaving, onClose] = useLeave(close);
  useReturnFocus();
  useEscape(true, onClose);
  const [sel, setSel] = useState({ turn, path });
  const ref = useRef<HTMLButtonElement>(null);
  const changes = useAsync(() => api.changes(session), [session]);
  const name = sum ? displayOf(agents, sum.agent) : "";
  const model = sum?.label.split("·")[1]?.trim() ?? "";
  useEffect(() => {
    ref.current?.focus();
  }, []);
  const turns = [...(changes.data?.turns ?? [])].reverse();
  // The agent may report an absolute path while the changes record keeps it relative to the session folder: normalise
  // against the folder and take only an exact recorded path (never a suffix match). No match opens the first changed file.
  const known = changes.data?.turns.find((t) => t.n === sel.turn)?.files.map((f) => f.path) ?? [];
  const path_ = changes.data ? initialFile(sel.path, sum?.cwd, known) : "";
  const nFiles = changes.data?.session.files ?? 0;
  const sub = [
    name,
    model,
    changes.data ? `${changes.data.turns.length} turn${changes.data.turns.length === 1 ? "" : "s"}` : null,
    changes.data ? `${nFiles} file${nFiles === 1 ? "" : "s"} changed` : null,
  ]
    .filter(Boolean)
    .join(" · ");
  // Undoing the chosen turn would also revert other sessions' work in this tree: said here, and asked again.
  const selTurn = changes.data?.turns.find((t) => t.n === sel.turn);
  const note = sharedNote(selTurn?.shared, (a) => displayOf(agents, a));
  const undo = (confirm: string[]) =>
    pending.run("undo", async () => {
      try {
        const r = await api.undo(session, sel.turn, confirm);
        say(`Undid turn ${pad2(sel.turn)}. Redo ref ${r.redo_ref}`);
        onClose();
      } catch (e) {
        say((e as Error).message);
        // another session's turn may have come in since the dialog read the changes: read them again
        changes.reload();
      }
    });
  const undoing = pending.busy("undo");
  return (
    <div className={`scrim${leaving ? " leaving" : ""}`} onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="dlg sx-changes" role="dialog" aria-modal="true" aria-label={path_ ? `Changes, diff of ${path_}` : "Changes"}>
        <div className="dh">
          <div className="dh-title">
            {sum && <BrandIcon kind="agent" id={sum.agent} name={name} size={20} />}
            <h2>Changes</h2>
          </div>
          <span className="sub">{sub}</span>
          {changes.data && (
            <span className="dh-totals">
              <span className="diff-stat plus">+{changes.data.session.added}</span>
              <span className="diff-stat minus">−{changes.data.session.removed}</span>
            </span>
          )}
        </div>
        <div className="dbody">
          <div className="turns">
            <span className="turns-hd">Turns · snapshots</span>
            {changes.error && <div role="alert" className="sx-derr">{changes.error}</div>}
            {!changes.data && !changes.error && <TurnListSkeleton />}
            {turns.map((t) => {
              const on = t.n === sel.turn;
              const add = t.files.reduce((a, f) => a + f.added, 0);
              const del = t.files.reduce((a, f) => a + f.removed, 0);
              return (
                <div key={t.n} className={`tn${on ? " sel" : ""}`}>
                  <div className="h">
                    <span className="no">{pad2(t.n)}</span>
                    <span className="tlbl">Turn</span>
                    {t.snapshot && (
                      <span className="snap" title="Snapshot taken before this turn">
                        {t.snapshot.split("/").pop()?.slice(0, 7)}
                      </span>
                    )}
                  </div>
                  {t.files.length === 0 && <span className="none">No file changes</span>}
                  {t.files.map((f) => {
                    const [dir, base] = splitPath(f.path);
                    const isCur = on && f.path === path_;
                    return (
                      <button
                        key={f.path}
                        type="button"
                        className={`f${isCur ? " cur" : ""}`}
                        aria-label={f.path}
                        aria-current={isCur ? "true" : undefined}
                        onClick={() => setSel({ turn: t.n, path: f.path })}
                      >
                        <span className="fp" title={f.path}>
                          {dir && <span className="fdir">{dir}</span>}
                          <span className="fbase">{base}</span>
                        </span>
                        <span className="fc" aria-hidden="true">
                          <b className="plus">+{f.added}</b>
                          {f.removed > 0 && <b className="minus">−{f.removed}</b>}
                        </span>
                      </button>
                    );
                  })}
                  {t.files.length > 0 && (
                    <div className="d">
                      <b className="plus">+{add}</b>
                      <b className="minus">−{del}</b>
                      <span>
                        {t.files.length} file{t.files.length === 1 ? "" : "s"}
                      </span>
                    </div>
                  )}
                  {on && t.files.length > 0 && (
                    <UndoTurn n={t.n} note={note} noteId="sx-changes-undo-note" confirm={selTurn?.confirm} busy={undoing} onUndo={(c) => void undo(c)} />
                  )}
                </div>
              );
            })}
          </div>
          {!changes.data && !changes.error ? (
            <DiffPaneSkeleton />
          ) : path_ ? (
            <DiffPane key={`${sel.turn}:${path_}`} session={session} turn={sel.turn} path={path_} />
          ) : (
            <div className="sx-dpane">
              <div className="sx-dnote">No file changes in turn {pad2(sel.turn)}.</div>
            </div>
          )}
        </div>
        <div className="df">
          {note ? (
            <span className="note sx-undo-note" role="note" id="sx-changes-undo-note">{note}</span>
          ) : (
            <span className="note">Undo restores the files to the snapshot taken before turn {pad2(sel.turn)}; redo stays available.</span>
          )}
          <span className="acts">
            <UndoTurn
              n={sel.turn}
              note={note}
              noteId="sx-changes-undo-note"
              confirm={selTurn?.confirm}
              busy={undoing}
              disabled={!changes.data || known.length === 0}
              className="btn fill"
              onUndo={(c) => void undo(c)}
            />
            <button
              type="button"
              className="btn"
              disabled={!path_}
              onClick={() => {
                void navigator.clipboard?.writeText(path_);
                say(`Copied ${path_}`);
              }}
            >
              Copy path
            </button>
            <button ref={ref} type="button" className="btn" onClick={onClose}>
              Close <kbd>esc</kbd>
            </button>
          </span>
        </div>
      </div>
    </div>
  );
});
