// The strip across the top of the Context window: every live agent session (and the current one, even ended), each
// with its official logo, its name, a mini core of how full it is and the %. Click switches the window to it.
import { memo, useMemo } from "react";
import { BrandIcon } from "../../components/BrandIcon";
import { displayOf } from "../../format";
import { stripSessions } from "../../state/coreSample";
import type { SessionRow } from "../../state/store";
import { useSize } from "./useSize";

const TILE = 220, GAP = 6, MORE = 68;

/** Mini dashed-ring context gauge (echoes AURA Lab's circuit/dashed-ring mark on the dark chrome strip). */
const TileRing = memo(function TileRing({ pct, live }: { pct: number | null; live: boolean }) {
  const p = pct == null ? 0 : Math.max(0, Math.min(100, pct));
  return (
    <svg className="mini" width="20" height="20" viewBox="0 0 20 20" aria-hidden="true">
      <circle className="trk" cx="10" cy="10" r="7.2" fill="none" strokeWidth="2.4" strokeDasharray="2.2 1.5" />
      {pct != null && p > 0 && (
        <circle className={`arc${live ? " live" : ""}`} cx="10" cy="10" r="7.2" fill="none" strokeWidth="2.4" strokeLinecap="round" pathLength="100" strokeDasharray={`${Math.max(4, p)} ${100 - Math.max(4, p)}`} transform="rotate(-90 10 10)" />
      )}
    </svg>
  );
});

export const Strip = memo(function Strip({ sessions, current, agents, currentPct }: { sessions: SessionRow[]; current: string; agents: { name: string; display?: string | null }[]; currentPct: number | null }) {
  const [ref, { w }] = useSize<HTMLDivElement>();
  const items = useMemo(() => stripSessions(sessions, current), [sessions, current]);
  const { shown, more } = useMemo(() => {
    const fits = Math.max(1, Math.floor((Math.max(w, TILE) + GAP) / (TILE + GAP)));
    let list = items.length > fits ? items.slice(0, Math.max(1, Math.floor((w - MORE) / (TILE + GAP)))) : items;
    // the current one is always shown
    const cur = items.find((i) => i.current);
    if (cur && !list.includes(cur)) list = [...list.slice(0, Math.max(0, list.length - 1)), cur];
    return { shown: list, more: items.length - list.length };
  }, [items, w]);
  const go = (id: string) => { if (id !== current) window.location.hash = `#/context/${encodeURIComponent(id)}`; };
  return (
    <nav ref={ref} className="cx-strip" aria-label="Live sessions">
      {shown.map((s) => {
        const pct = s.current && currentPct != null ? currentPct : s.pct;
        const model = s.label.split("·").slice(1).join("·").trim();
        return (
          <button type="button" key={s.id} className={`cx-tile${s.current ? " on" : ""}`} aria-current={s.current ? "page" : undefined} onClick={() => go(s.id)} title={s.label}>
            <BrandIcon kind="agent" id={s.agent} name={displayOf(agents, s.agent)} size={18} />
            <span className="tx">
              <span className="who"><i className={`lv${s.live ? " on" : ""}`} aria-label={s.live ? "live" : "ended"} /><b>{displayOf(agents, s.agent)}</b></span>
              <small>{model || (s.live ? "live" : "ended")}</small>
            </span>
            <TileRing pct={pct} live={s.live} />
            <span className="pc">{pct == null ? "–" : `${pct < 1 && pct > 0 ? "<1" : Math.round(pct)}%`}</span>
          </button>
        );
      })}
      {more > 0 && <span className="cx-more">+{more} more</span>}
    </nav>
  );
});
