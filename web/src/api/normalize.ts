// The server's replay rows are flat (`{seq, type, t, ...event fields}`), the shape of a normalized
// event plus its per-session `seq`. The reducers take `{seq, event}`. A wrapped row (`{seq, event}`)
// is accepted too (the mock server sends that).
import type { MusterEvent, SeqEvent } from "./types";

export function normalizeEvents(rows: unknown[]): SeqEvent[] {
  const out: SeqEvent[] = [];
  for (const r of rows) {
    if (typeof r !== "object" || r === null) continue;
    const o = r as Record<string, unknown>;
    const seq = Number(o.seq);
    if (!Number.isFinite(seq)) continue;
    if (typeof o.event === "object" && o.event !== null) {
      out.push({ seq, event: o.event as MusterEvent });
    } else if (typeof o.type === "string") {
      const { seq: _seq, ...event } = o;
      void _seq;
      out.push({ seq, event: event as unknown as MusterEvent });
    }
  }
  return out;
}
