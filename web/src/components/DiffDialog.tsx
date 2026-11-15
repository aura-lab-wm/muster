import { useEffect, useRef } from "react";
import { api } from "../api/client";
import { buildDiffView, type DiffView } from "../state/diff";
import { useAsync } from "../state/store";

export function DiffLines({ lines, limit }: { lines: DiffView["lines"]; limit?: number }) {
  const shown = limit ? lines.slice(0, limit) : lines;
  return (
    <div style={{ padding: "4px 0", overflow: "auto" }}>
      {shown.map((l, i) => (
        <div key={i} className={`dl ${l.kind === "add" ? "add" : l.kind === "del" ? "del" : ""}`}>
          <span className="n">{l.a ?? ""}</span>
          <span className="n">{l.b ?? ""}</span>
          <span aria-label={l.kind === "add" ? "added" : l.kind === "del" ? "removed" : undefined}>{l.kind === "add" ? "+" : l.kind === "del" ? "−" : ""}</span>
          <span>{l.text}</span>
        </div>
      ))}
      {limit && lines.length > limit && <div className="code" style={{ padding: "4px 14px", fontSize: 11, color: "var(--ink-3)" }}>… {lines.length - limit} more lines</div>}
    </div>
  );
}

export function DiffDialog({ session, turn, path, onClose }: { session: string; turn: number; path: string; onClose: () => void }) {
  const { data, error } = useAsync(() => api.diff(session, turn, path), [session, turn, path]);
  const ref = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    ref.current?.focus();
    const k = (e: KeyboardEvent) => { if (e.key === "Escape") { e.stopPropagation(); onClose(); } };
    window.addEventListener("keydown", k, true);
    return () => window.removeEventListener("keydown", k, true);
  }, [onClose]);
  const view = data ? buildDiffView(path, { old: null, new: "", unified: data.unified }) : null;
  return (
    <div className="scrim" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="dlg" role="dialog" aria-modal="true" aria-label={`Diff of ${path}`} style={{ width: "min(960px, calc(100vw - 32px))" }}>
        <div style={{ display: "flex", alignItems: "center", gap: 12, padding: "10px 16px", borderBottom: "1.5px solid var(--rule)" }}>
          <span className="code" style={{ fontSize: 12, fontWeight: 600 }}>{path}</span>
          <span className="code" style={{ fontSize: 10.5, color: "var(--ink-3)" }}>turn {String(turn).padStart(2, "0")}</span>
          <span style={{ flex: 1 }} />
          <button ref={ref} className="btn sm" onClick={onClose}>Close <kbd>esc</kbd></button>
        </div>
        {error && <div role="alert" style={{ padding: 16, color: "var(--del-ink)" }}>{error}</div>}
        {view && <DiffLines lines={view.lines} />}
        {!view && !error && <div style={{ padding: 16, color: "var(--ink-3)" }}>Loading…</div>}
      </div>
    </div>
  );
}
