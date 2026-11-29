// Structural sharing for a transcript state. The reducer clones a session's items and turns on every
// update so it can mutate freely; the clones are new objects even where nothing changed, which defeats
// `React.memo`. After a reduce, `shareState` puts the previous object back wherever the contents are the
// same, so only the items that really changed are new.
import type { Item, SessionState, Turn, TraceRow } from "./events";
import type { Acc, LiveCount } from "./tokest";

const sameRow = (a: TraceRow, b: TraceRow) =>
  a === b || (a.id === b.id && a.n === b.n && a.kind === b.kind && a.title === b.title && a.target === b.target && a.startMs === b.startMs
    && a.endMs === b.endMs && a.status === b.status && a.seq === b.seq && a.tool === b.tool && a.inferredEnd === b.inferredEnd && a.output === b.output && a.diff === b.diff);

export function sameItem(a: Item, b: Item): boolean {
  if (a === b) return true;
  if (a.k !== b.k || a.turn !== b.turn) return false;
  switch (a.k) {
    case "user": return b.k === "user" && a.text === b.text && a.steer === b.steer && a.queued === b.queued && a.t === b.t && a.seq === b.seq;
    case "agent": return b.k === "agent" && a.text === b.text && a.done === b.done && a.startT === b.startT && a.lastT === b.lastT && a.seq === b.seq;
    case "trace": return b.k === "trace" && a.rows.length === b.rows.length && a.rows.every((r, i) => sameRow(r, b.rows[i]));
    case "diff": return b.k === "diff" && a.rowId === b.rowId && a.diff === b.diff;
    case "note": return b.k === "note" && a.level === b.level && a.text === b.text && a.t === b.t && a.seq === b.seq;
    case "version": return b.k === "version" && a.n === b.n && a.summary === b.summary && a.via === b.via && a.from === b.from && a.t === b.t && a.seq === b.seq;
  }
}

const sameAcc = (a: Acc, b: Acc) => a.rest === b.rest && a.digits === b.digits && a.run === b.run;
const sameLive = (a: LiveCount, b: LiveCount) =>
  a === b || (a.base === b.base && a.baseThought === b.baseThought && a.calls === b.calls && a.callsThought === b.callsThought
    && a.tool === b.tool && a.real === b.real && sameAcc(a.text, b.text) && sameAcc(a.thought, b.thought));

function sameTurn(a: Turn, b: Turn): boolean {
  if (a === b) return true;
  if (a.n !== b.n || a.prompt !== b.prompt || a.startT !== b.startT || a.endT !== b.endT || a.durationMs !== b.durationMs || a.stopReason !== b.stopReason
    || a.contextEnd !== b.contextEnd || a.costUsd !== b.costUsd || a.firstChunkT !== b.firstChunkT || a.samples.length !== b.samples.length) return false;
  const u = a.usage, v = b.usage;
  if (u.input !== v.input || u.output !== v.output || u.thought !== v.thought || u.cacheRead !== v.cacheRead || u.cacheWrite !== v.cacheWrite) return false;
  // the live count (./tokest) moves with every chunk, between spark samples too
  if (a.streaming !== b.streaming || !sameLive(a.live, b.live)) return false;
  const fa = Object.keys(a.files), fb = Object.keys(b.files);
  return fa.length === fb.length && fa.every((k) => b.files[k] && a.files[k].added === b.files[k].added && a.files[k].removed === b.files[k].removed);
}

/** `next` with every item and turn that equals its counterpart in `prev` replaced by `prev`'s object. Mutates and returns `next`. */
export function shareState(prev: SessionState | undefined, next: SessionState): SessionState {
  if (!prev) return next;
  const items = next.items;
  let sameAll = items.length === prev.items.length;
  const pitems = prev.items;
  for (let i = 0; i < items.length && i < pitems.length; i++) {
    // copy-on-write reduction leaves every untouched item as the held object: no call, no comparison
    if (pitems[i] === items[i]) continue;
    if (sameItem(pitems[i], items[i])) items[i] = pitems[i];
    else sameAll = false;
  }
  if (sameAll) next.items = prev.items;
  const turns = next.turns;
  let sameTurns = turns.length === prev.turns.length;
  const pturns = prev.turns;
  for (let i = 0; i < turns.length && i < pturns.length; i++) {
    if (pturns[i] === turns[i]) continue;
    if (sameTurn(pturns[i], turns[i])) turns[i] = pturns[i];
    else sameTurns = false;
  }
  if (sameTurns) next.turns = prev.turns;
  return next;
}
