/** A step that never reported an end, in a turn or session that is over, did not finish: it was stopped, not running. */
export function stepStopped(r: { status: string }, over: boolean): boolean {
  return over && (r.status === "pending" || r.status === "running");
}

/** Errors saved before the wording fix carry Rust's debug form, "(code Some(0), signal None)"; show them as words. */
export function humanExit(text: string): string {
  return text.replace(/\(code (?:Some\((-?\d+)\)|None), signal (?:Some\((\d+)\)|None)\)/g, (_m, code?: string, sig?: string) =>
    code !== undefined ? `(exit code ${code})` : sig !== undefined ? `(stopped by signal ${sig})` : "(no exit status)");
}
