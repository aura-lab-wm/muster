// The status line strip's poller and helpers. Pure (no React): the strip hooks it to the document's visibility.
import type { StatusLineView } from "../api/types";

/** The server never answers faster than this (it caches per session for refresh_ms, at least 300 ms). */
export const MIN_REFRESH_MS = 300;
/** After an error the next try waits at least this long. */
export const ERROR_RETRY_MS = 3000;

export interface PollerOpts {
  load: () => Promise<StatusLineView>;
  onView: (v: StatusLineView) => void;
  onError: (message: string) => void;
  isVisible: () => boolean;
}

export interface StatusPoller { start(): void; stop(): void; /** Visibility came back, or the size changed: run now if idle. */ poke(): void }

/**
 * One request in flight at most; none while the view is hidden (poke() resumes); none after stop() or after the server
 * says the status line is unsupported. The next request is scheduled after the answer, so a slow command never stacks.
 */
export function createStatusPoller(o: PollerOpts): StatusPoller {
  let stopped = true;
  let inflight = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let gen = 0;

  const clear = () => { if (timer !== undefined) { clearTimeout(timer); timer = undefined; } };
  const schedule = (ms: number) => { clear(); if (!stopped) timer = setTimeout(run, ms); };

  async function run(): Promise<void> {
    timer = undefined;
    if (stopped || inflight) return;
    if (!o.isVisible()) return; // paused: poke() restarts it
    inflight = true;
    const mine = gen;
    let next = MIN_REFRESH_MS;
    try {
      const v = await o.load();
      if (mine !== gen || stopped) return;
      o.onView(v);
      if (!v.supported) { stopped = true; return; }
      next = Math.max(MIN_REFRESH_MS, v.refresh_ms);
    } catch (e) {
      if (mine !== gen || stopped) return;
      o.onError(e instanceof Error ? e.message : String(e));
      next = ERROR_RETRY_MS;
    } finally {
      inflight = false;
    }
    schedule(next);
  }

  return {
    start() { if (!stopped) return; stopped = false; gen++; void run(); },
    stop() { stopped = true; gen++; clear(); },
    poke() { if (stopped || inflight) return; clear(); void run(); },
  };
}

/** A poll that brings what is already on screen (only the clock `t` moved) is the same view: the strip does not render again. */
export function sameStatusView(a: StatusLineView | null, b: StatusLineView): boolean {
  return !!a && a.supported === b.supported && a.ansi === b.ansi && a.error === b.error && a.command === b.command && a.refresh_ms === b.refresh_ms && a.reason === b.reason;
}

const INTERPRETERS = new Set(["python", "python3", "node", "bash", "sh", "zsh", "deno", "bun", "ruby", "perl", "env"]);

/** The command for the caption: without the interpreter, and with each path cut to its file name. */
export function captionCommand(cmd: string | null | undefined): string {
  if (!cmd) return "";
  const parts = cmd.trim().split(/\s+/).filter(Boolean);
  if (parts.length > 1 && INTERPRETERS.has(parts[0].replace(/^.*\//, ""))) parts.shift();
  return parts.map((p) => (p.includes("/") ? p.replace(/^.*\//, "") || p : p)).join(" ");
}

/** Columns that fit a strip of this width in the strip's mono type, in steps of 10 (a resize must not refetch every pixel). */
export const CHAR_PX = 7.3;
export function colsFor(widthPx: number): number {
  const c = Math.floor(widthPx / CHAR_PX / 10) * 10;
  return Math.max(40, Math.min(400, c));
}
