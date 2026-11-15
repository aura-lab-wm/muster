import { useEffect, useMemo, useRef, useState } from "react";

export interface Cmd { id: string; group: string; label: string; hint?: string; run: () => void }

export function Palette({ cmds, onClose }: { cmds: Cmd[]; onClose: () => void }) {
  const [q, setQ] = useState("");
  const [i, setI] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const prev = useRef<Element | null>(null);
  useEffect(() => {
    prev.current = document.activeElement;
    input.current?.focus();
    return () => { (prev.current as HTMLElement | null)?.focus?.(); };
  }, []);
  const shown = useMemo(() => {
    const words = q.toLowerCase().split(/\s+/).filter(Boolean);
    return cmds.filter((c) => words.every((w) => `${c.group} ${c.label} ${c.hint ?? ""}`.toLowerCase().includes(w))).slice(0, 40);
  }, [q, cmds]);
  useEffect(() => setI(0), [q]);
  useEffect(() => {
    document.getElementById(`pal-${i}`)?.scrollIntoView({ block: "nearest" });
  }, [i]);
  const run = (c: Cmd | undefined) => { if (c) { onClose(); setTimeout(c.run, 0); } };
  return (
    <div className="scrim" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="dlg" role="dialog" aria-modal="true" aria-label="Command palette">
        <input ref={input} className="q" role="combobox" aria-expanded="true" aria-controls="pal-list" aria-activedescendant={shown[i] ? `pal-${i}` : undefined}
          aria-label="Search sessions, switch route, run a command" placeholder="Search sessions, switch route, run a command" value={q} onChange={(e) => setQ(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "ArrowDown") { e.preventDefault(); setI((x) => Math.min(shown.length - 1, x + 1)); }
            else if (e.key === "ArrowUp") { e.preventDefault(); setI((x) => Math.max(0, x - 1)); }
            else if (e.key === "Enter") { e.preventDefault(); run(shown[i]); }
            else if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); onClose(); }
          }} />
        <div id="pal-list" role="listbox" style={{ overflow: "auto" }}>
          {shown.length === 0 && <div style={{ padding: 16, color: "var(--ink-3)" }}>No match.</div>}
          {shown.map((c, k) => (
            <button key={c.id} id={`pal-${k}`} role="option" aria-selected={k === i} className="opt" tabIndex={-1} onMouseMove={() => setI(k)} onClick={() => run(c)}>
              <span className="lbl" style={{ width: 72, flex: "none" }}>{c.group}</span>
              <span style={{ flex: 1, minWidth: 0, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{c.label}</span>
              {c.hint && <span className="code" style={{ fontSize: 10.5, color: "var(--ink-3)" }}>{c.hint}</span>}
            </button>
          ))}
        </div>
      </div>
    </div>
  );
}
