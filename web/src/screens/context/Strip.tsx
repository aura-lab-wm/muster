// The strip across the top of the Context window: every live agent session (and the current one, even ended), each
// with its official logo, its name, a mini core of how full it is and the %. Click switches the window to it.
import { memo } from "react";
import { BrandIcon } from "../../components/BrandIcon";
import { displayOf } from "../../format";
import { stripSessions } from "../../state/coreSample";
import type { SessionRow } from "../../state/store";
import { useSize } from "./useSize";

const TILE = 196, GAP = 6, MORE = 64;

export const Strip = memo(function Strip({ sessions, current, agents, currentPct }: { sessions: SessionRow[]; current: string; agents: { name: string; display?: string | null }[]; currentPct: number | null }) {
  const [ref, { w }] = useSize<HTMLDivElement>();
  const items = stripSessions(sessions, current);
  const fits = Math.max(1, Math.floor((Math.max(w, TILE) + GAP) / (TILE + GAP)));
  let shown = items.length > fits ? items.slice(0, Math.max(1, Math.floor((w - MORE) / (TILE + GAP)))) : items;
  // the current one is always shown
  const cur = items.find((i) => i.current);
  if (cur && !shown.includes(cur)) shown = [...shown.slice(0, Math.max(0, shown.length - 1)), cur];
  const more = items.length - shown.length;
  const go = (id: string) => { if (id !== current) window.location.hash = `#/context/${encodeURIComponent(id)}`; };
  return (
    <nav ref={ref} className="cx-strip" aria-label="Live sessions">
      {shown.map((s) => {
        const pct = s.current && currentPct != null ? currentPct : s.pct;
        const model = s.label.split("·").slice(1).join("·").trim();
        return (
          <button type="button" key={s.id} className={`cx-tile${s.current ? " on" : ""}`} aria-current={s.current ? "page" : undefined} onClick={() => go(s.id)} title={s.label}>
            <BrandIcon kind="agent" id={s.agent} name={displayOf(agents, s.agent)} size={18} />
            <span className="tx"><b>{displayOf(agents, s.agent)}</b><small>{model || (s.live ? "live" : "ended")}</small></span>
            <span className="mini" aria-hidden="true"><i style={{ height: `${pct == null ? 0 : Math.max(4, pct)}%` }} /></span>
            <span className="pc">{pct == null ? "–" : `${pct < 1 && pct > 0 ? "<1" : Math.round(pct)}%`}</span>
            <i className={`lv${s.live ? " on" : ""}`} aria-label={s.live ? "live" : "ended"} />
          </button>
        );
      })}
      {more > 0 && <span className="cx-more">+{more} more</span>}
    </nav>
  );
});
