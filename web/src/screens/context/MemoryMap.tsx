// The memory map (left column of the Context window): the full-scale bar with the compaction limit, a funnel to the
// zoomed stack of what is in context (coloured by kind: system, MCP, configuration, conversation), its leader-line
// labels, the Messages bracket and the deferred ghost. All positions come from state/contextGeometry.ts.
import { memo } from "react";
import { tokens } from "../../format";
import { mapGeometry, type TextItem } from "../../state/contextGeometry";
import type { ContextModel } from "../../state/contextModel";
import { useSize } from "./useSize";

function Txt({ t }: { t: TextItem }) {
  const anchor = t.anchor === "start" ? undefined : t.anchor;
  if (t.rotate) {
    return <text className={t.cls} textAnchor={anchor} transform={`rotate(-90 ${t.x.toFixed(1)} ${(t.y - 4).toFixed(1)})`} x={t.x.toFixed(1)} y={t.y.toFixed(1)}>{t.text}</text>;
  }
  return <text className={t.cls} textAnchor={anchor} x={t.x.toFixed(1)} y={t.y.toFixed(1)}>{t.text}</text>;
}

export const MemoryMap = memo(function MemoryMap({ model, note }: { model: ContextModel | null; note: string | null }) {
  const [ref, { h }] = useSize<HTMLDivElement>();
  const H = Math.max(h, 600);
  const g = mapGeometry(model, H, note);
  const total = model?.total ?? 0;
  return (
    <div ref={ref} className="cx-mapwrap">
      <svg width={g.width} height={H} className="cx-map" role="img" aria-label={model && g.bar.known ? `Context window: ${tokens(total)} of ${tokens(model.max)} used` : "Context window"}>
        <defs>
          <pattern id="cx-hatch" width="6" height="6" patternUnits="userSpaceOnUse" patternTransform="rotate(45)"><line x1="0" y1="0" x2="0" y2="6" className="hl" /></pattern>
          <pattern id="cx-ghost" width="6" height="6" patternUnits="userSpaceOnUse" patternTransform="rotate(-45)"><line x1="0" y1="0" x2="0" y2="6" className="gl" /></pattern>
        </defs>
        <g>
          {g.bar.limY != null && <rect fill="url(#cx-hatch)" x={g.bar.x} y={g.bar.y} width={g.bar.w} height={Math.max(0, g.bar.limY - g.bar.y)} />}
          <rect className={g.bar.known ? "outline" : "outline dash"} x={g.bar.x} y={g.bar.y} width={g.bar.w} height={g.bar.h} />
          {g.bar.usedH > 0 && <rect className="used" x={g.bar.x} y={g.bar.usedY} width={g.bar.w} height={g.bar.usedH} />}
          {g.ticks.map((t, i) => <line key={i} className="tick" x1={g.bar.x - 6} x2={g.bar.x} y1={t.y} y2={t.y} />)}
          {g.bar.limY != null && <line className="lim" x1={g.bar.lineX1} x2="332" y1={g.bar.limY} y2={g.bar.limY} />}
        </g>
        {g.funnel && (
          <g>
            <polygon className="funnel" points={`${g.funnel.x1},${g.funnel.y1} ${g.funnel.x2},${g.funnel.y1} ${g.funnel.sx2},${g.funnel.y2} ${g.funnel.sx1},${g.funnel.y2}`} />
            <line className="fl" x1={g.funnel.x1} y1={g.funnel.y1} x2={g.funnel.sx1} y2={g.funnel.y2} />
            <line className="fl" x1={g.funnel.x2} y1={g.funnel.y1} x2={g.funnel.sx2} y2={g.funnel.y2} />
          </g>
        )}
        {g.stack.rows.map((r) => <rect key={r.id} className={`rw k-${r.kind} r-${r.id}`} x={g.stack.x} y={r.y} width={g.stack.w} height={r.h} />)}
        <rect className={g.stack.rows.length > 0 ? "outline" : "outline dash"} x={g.stack.x} y={g.stack.top} width={g.stack.w} height={g.stack.bottom - g.stack.top} />
        {g.leaders.map((d, i) => <path key={i} className="ld" d={d} />)}
        {g.bracket && <path className="br" d={`M${g.bracket.x},${g.bracket.y1} H${g.bracket.x - 3} V${g.bracket.y2} H${g.bracket.x}`} />}
        {g.ghost.rects.map((r, i) => (
          <g key={i}>
            <rect className="gh" x={g.ghost.x} y={r.y + 0.5} width={g.ghost.w} height={Math.max(0, r.h - 1)} />
            <rect fill="url(#cx-ghost)" x={g.ghost.x} y={r.y + 0.5} width={g.ghost.w} height={Math.max(0, r.h - 1)} />
          </g>
        ))}
        {g.texts.map((t) => <Txt key={t.id} t={t} />)}
      </svg>
    </div>
  );
});
