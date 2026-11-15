import { isEnded } from "../format";
import type { SessionSummary } from "../api/types";

/**
 * Close a session from the UI. A session that has already ended (done, exited, error) has nothing
 * to close: no request goes out, so the browser console never logs a 409 for it.
 */
export async function closeSession(
  close: (id: string) => Promise<unknown>,
  s: Pick<SessionSummary, "id" | "status">,
): Promise<"closed" | "already-ended"> {
  if (isEnded(s)) return "already-ended";
  await close(s.id);
  return "closed";
}
