import { useEffect, useState } from "react";
import { pad2 } from "../format";

/**
 * The Undo button of one turn. With a `note` (undoing it would also revert other sessions' work; the caller shows the
 * note beside the button, `noteId` ties the two together), the first press only asks: the second, "Undo anyway",
 * undoes and sends `confirm` back, so the server can refuse an undo that would revert anything else.
 */
export function UndoTurn({
  n,
  note,
  noteId,
  confirm,
  busy,
  disabled,
  onUndo,
  className = "btn sm",
}: {
  n: number;
  note: string | null;
  noteId?: string;
  confirm?: string[];
  busy: boolean;
  disabled?: boolean;
  onUndo: (confirm: string[]) => void;
  className?: string;
}) {
  const [asking, setAsking] = useState(false);
  // another turn, or other work it would revert: ask again
  useEffect(() => setAsking(false), [n, note]);
  if (!note) {
    return (
      <button type="button" className={className} disabled={disabled || busy} aria-busy={busy || undefined} onClick={() => onUndo([])}>
        {busy ? "Undoing…" : `Undo turn ${pad2(n)}`}
      </button>
    );
  }
  if (!asking) {
    return (
      <button type="button" className={className} disabled={disabled || busy} title={note} aria-describedby={noteId} onClick={() => setAsking(true)}>
        {`Undo turn ${pad2(n)}…`}
      </button>
    );
  }
  return (
    <span className="sx-undo-ask" role="group" aria-label={`Undo turn ${pad2(n)} and the other sessions' changes?`} aria-describedby={noteId}>
      <button type="button" className={`${className} attn`} disabled={disabled || busy} aria-busy={busy || undefined} onClick={() => onUndo(confirm ?? [])}>
        {busy ? "Undoing…" : "Undo anyway"}
      </button>
      <button type="button" className="btn sm" disabled={busy} onClick={() => setAsking(false)}>
        Cancel
      </button>
    </span>
  );
}
