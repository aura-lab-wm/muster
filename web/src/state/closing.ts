import type { SessionSummary } from "../api/types";

/** Statuses after which the process is certainly gone. `error` is not one of them: a prompt that
 *  failed for good sets it while the agent's process is still running. */
const GONE: ReadonlySet<SessionSummary["status"]> = new Set(["done", "exited"]);

/**
 * Close a session from the UI. A session whose process may still be live (anything but done or
 * exited, an errored one included) always gets the close request: the server's close is idempotent
 * and quiet for one that has ended. A session the server no longer has (404) reads as already ended.
 */
export async function closeSession(
  close: (id: string) => Promise<unknown>,
  s: Pick<SessionSummary, "id" | "status">,
): Promise<"closed" | "already-ended"> {
  if (GONE.has(s.status)) return "already-ended";
  try {
    await close(s.id);
  } catch (e) {
    if ((e as { status?: number }).status === 404) return "already-ended";
    throw e;
  }
  return "closed";
}
