// "Your Claude status line" under the composer: the command's own output, drawn as spans on an always-dark strip.
// The text is escaped (React text nodes; see state/ansi.ts). The strip and its caption have a fixed size, so neither a
// longer line nor an error moves anything.
import { memo, useEffect, useMemo, useRef, useState } from "react";
import { api } from "../api/client";
import type { StatusLineView } from "../api/types";
import { parseAnsi } from "../state/ansi";
import { captionCommand, colsFor, createStatusPoller, sameStatusView } from "../state/statusline";

/** Memoised on the session id: the stage around it renders again on every streamed chunk, this strip has its own poll. */
export const StatusStrip = memo(function StatusStrip({ session }: { session: string }) {
  const [view, setView] = useState<StatusLineView | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const box = useRef<HTMLDivElement>(null);
  const [cols, setCols] = useState(120);

  useEffect(() => {
    const el = box.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => setCols(colsFor(el.clientWidth - 24)));
    ro.observe(el);
    setCols(colsFor(el.clientWidth - 24));
    return () => ro.disconnect();
  }, [view?.supported]);

  useEffect(() => {
    const p = createStatusPoller({
      load: () => api.statusline(session, cols),
      onView: (v) => { setView((prev) => (sameStatusView(prev, v) ? prev : v)); setErr(null); },
      onError: (m) => setErr(m),
      isVisible: () => document.visibilityState === "visible",
    });
    const on = () => p.poke();
    document.addEventListener("visibilitychange", on);
    p.start();
    return () => { document.removeEventListener("visibilitychange", on); p.stop(); };
  }, [session, cols]);

  const rows = useMemo(() => parseAnsi(view?.ansi ?? ""), [view?.ansi]);
  const plain = useMemo(() => rows.map((r) => r.map((s) => s.text).join("")).join(" ").trim(), [rows]);
  if (view && !view.supported) return null;
  const every = view ? `every ${+(view.refresh_ms / 1000).toFixed(1)} s` : "";
  const cmd = captionCommand(view?.command);
  const problem = err ?? view?.error ?? null;
  return (
    <section className="sl" aria-label="Claude status line">
      <div className="sl-strip" ref={box} role="img" aria-label={plain ? `Status line: ${plain}` : "Status line"} data-testid="status-strip">
        {plain ? rows.map((r, i) => (
          <div className="sl-row" key={i}>
            {r.map((s, j) => (
              <span key={j} className={`${s.bold ? "b " : ""}${s.dim ? "d " : ""}${s.italic ? "i " : ""}${s.underline ? "u" : ""}`.trim() || undefined} style={s.fg ? { color: s.fg } : undefined}>{s.text}</span>
            ))}
          </div>
        )) : (
          <div className="sl-idle" aria-hidden="true">
            <span className="sl-mark" />
            <span>{problem ? "No status line output" : "Waiting for status line…"}</span>
          </div>
        )}
      </div>
      <div className="sl-cap">
        <span className="t">Your Claude status line</span>
        {problem ? <span className="m err" role="status" title={problem}>Not updating: {problem}</span> : <span className="m" title={view?.command ?? undefined}><span className="cmd">{cmd}</span>{cmd && every ? " · " : ""}{every}</span>}
      </div>
    </section>
  );
});
