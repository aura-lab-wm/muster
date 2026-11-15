// One state update per animation frame. The socket delivers an event per message (hundreds a second while a
// fast model streams); applying each one separately re-renders the whole app per chunk. The coalescer
// queues what arrives and hands the whole batch over once per frame.

export type Cancel = () => void;
export type Schedule = (cb: () => void) => Cancel;

/** The next animation frame; a hidden tab gets no frames, so a timer is the fallback that keeps events flowing. */
export const frameSchedule: Schedule = (cb) => {
  let done = false;
  let raf = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const run = () => {
    if (done) return;
    done = true;
    cancelAnimationFrame(raf);
    clearTimeout(timer);
    cb();
  };
  raf = requestAnimationFrame(run);
  timer = setTimeout(run, 100);
  return () => {
    done = true;
    cancelAnimationFrame(raf);
    clearTimeout(timer);
  };
};

export interface Coalescer<T> {
  push(item: T): void;
  /** Hand over what is queued now, without waiting for the frame. */
  flush(): void;
  /** Drop what is queued and stop a scheduled flush. */
  cancel(): void;
  readonly size: number;
}

export function createCoalescer<T>(onBatch: (batch: T[]) => void, schedule: Schedule = frameSchedule): Coalescer<T> {
  let queue: T[] = [];
  let cancelTick: Cancel | null = null;
  const flush = () => {
    cancelTick?.();
    cancelTick = null;
    if (!queue.length) return;
    const batch = queue;
    queue = [];
    onBatch(batch);
  };
  return {
    push(item) {
      queue.push(item);
      if (!cancelTick) cancelTick = schedule(flush);
    },
    flush,
    cancel() {
      cancelTick?.();
      cancelTick = null;
      queue = [];
    },
    get size() {
      return queue.length;
    },
  };
}

export interface Msg<E> {
  session: string;
  seq: number;
  event: E;
}

/**
 * Split a batch of live events into what applies now and what has a hole before it. Per session an event
 * applies only when it is the next one after the last applied; a later one means events were missed (the
 * caller repairs the gap by fetching), and an older one is a duplicate. Order within a session is kept.
 */
export function planBatch<E>(lastSeq: (session: string) => number, batch: Msg<E>[]): { apply: Map<string, { seq: number; event: E }[]>; gaps: string[] } {
  const last = new Map<string, number>();
  const apply = new Map<string, { seq: number; event: E }[]>();
  const gapped = new Set<string>();
  for (const m of batch) {
    if (gapped.has(m.session)) continue;
    const cur = last.get(m.session) ?? lastSeq(m.session);
    if (m.seq === cur + 1) {
      last.set(m.session, m.seq);
      let list = apply.get(m.session);
      if (!list) apply.set(m.session, (list = []));
      list.push({ seq: m.seq, event: m.event });
    } else if (m.seq > cur + 1) gapped.add(m.session);
  }
  return { apply, gaps: [...gapped] };
}

/**
 * Evict held logs without losing what is queued for them. A queued event (a session's exit, say) must reach its
 * log before the log is dropped: flushed afterwards it finds no log, reads as a gap, and re-downloads the whole
 * transcript that was just discarded.
 */
export function evictAfterFlush(drop: string[], flush: () => void, evict: (ids: string[]) => void): void {
  if (drop.length === 0) return;
  flush();
  evict(drop);
}
