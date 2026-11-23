import type { ReactNode } from "react";
import { Fragment, useEffect, useMemo, useRef, useState } from "react";
import type { Billing } from "../api/types";
import { BILLING_LABEL } from "../format";
import { CHIP_CLASS } from "./ui";
import { oneShot, useEscape, useLeave, useReturnFocus } from "./overlay";

export interface Cmd { id: string; group: string; label: string; hint?: string; /** A brand icon shown before the label. */ icon?: ReactNode; run: () => void }

/** The query words that match, marked in the label. */
function Marked({ text, words }: { text: string; words: string[] }) {
  if (!words.length) return <>{text}</>;
  const esc = words.map((w) => w.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
  const parts = text.split(new RegExp(`(${esc.join("|")})`, "ig"));
  return <>{parts.map((p, i) => (i % 2 ? <mark key={i}>{p}</mark> : <Fragment key={i}>{p}</Fragment>))}</>;
}

function Hint({ hint }: { hint: string }) {
  if (hint in CHIP_CLASS) return <span className={`chip ${CHIP_CLASS[hint as Billing]}`}>{BILLING_LABEL[hint as Billing]}</span>;
  if (/^([⌘⌥⌃⇧]|esc$)/.test(hint)) return <span className="kb">{hint}</span>;
  return <span>{hint}</span>;
}

export function Palette({ cmds, onClose: closed }: { cmds: Cmd[]; onClose: () => void }) {
  // Closing plays a short exit; Esc closes the palette only when it is the topmost overlay; focus returns to what opened it.
  const [leaving, onClose] = useLeave(closed);
  useReturnFocus();
  useEscape(true, onClose);
  const [q, setQ] = useState("");
  const [i, setI] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => { input.current?.focus(); }, []);
  const words = useMemo(() => q.toLowerCase().split(/\s+/).filter(Boolean), [q]);
  const shown = useMemo(
    () => cmds.filter((c) => words.every((w) => `${c.group} ${c.label} ${c.hint ?? ""}`.toLowerCase().includes(w))).slice(0, 40),
    [words, cmds],
  );
  useEffect(() => setI(0), [q]);
  useEffect(() => {
    document.getElementById(`pal-${i}`)?.scrollIntoView({ block: "nearest" });
  }, [i]);
  // One command per palette: the exit lasts a moment and a second Enter or click in it must not run another (or the same) command again.
  const once = useRef(oneShot()).current;
  const run = (c: Cmd | undefined) => { if (c && !leaving) once(() => { onClose(); setTimeout(c.run, 0); }); };
  return (
    <div className={`scrim${leaving ? " leaving" : ""}`} onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="dlg pal" role="dialog" aria-modal="true" aria-label="Command palette">
        <div className="pin">
          <svg width="17" height="17" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true"><circle cx="7" cy="7" r="4.5" /><path d="M10.5 10.5 14 14" strokeLinecap="round" /></svg>
          <input ref={input} className="q" role="combobox" aria-expanded="true" aria-controls="pal-list" aria-activedescendant={shown[i] ? `pal-${i}` : undefined}
            aria-label="Search sessions, switch route, run a command" placeholder="Search sessions, switch route, run a command" value={q} onChange={(e) => setQ(e.target.value)}
            onKeyDown={(e) => {
              if (leaving) { e.preventDefault(); return; }
              if (e.key === "ArrowDown") { e.preventDefault(); setI((x) => Math.min(shown.length - 1, x + 1)); }
              else if (e.key === "ArrowUp") { e.preventDefault(); setI((x) => Math.max(0, x - 1)); }
              else if (e.key === "Enter") { e.preventDefault(); run(shown[i]); }
            }} />
          {words.length > 0 && <span className="pal-count" aria-hidden="true">{shown.length}</span>}
          <span className="kb">esc</span>
        </div>
        <div id="pal-list" role="listbox" aria-label="Results" className="plist">
          {shown.length === 0 && <div className="none">No match.</div>}
          {shown.map((c, k) => (
            <Fragment key={c.id}>
              {(k === 0 || shown[k - 1].group !== c.group) && <div className="grp lbl" role="presentation">{c.group}</div>}
              <button id={`pal-${k}`} role="option" aria-selected={k === i} aria-disabled={leaving || undefined} className="opt" tabIndex={-1} onMouseMove={() => setI(k)} onClick={() => run(c)}>
                {c.icon}<span className="t"><Marked text={c.label} words={words} /></span>
                {c.hint && <span className="r"><Hint hint={c.hint} /></span>}
              </button>
            </Fragment>
          ))}
        </div>
        <div className="pft"><span><span className="kb">↑↓</span> move</span><span><span className="kb">⏎</span> choose</span><span><span className="kb">esc</span> close</span></div>
      </div>
    </div>
  );
}
