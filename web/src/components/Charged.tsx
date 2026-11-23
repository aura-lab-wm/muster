/**
 * A charged-today amount with the marker for "this total may be low". The marker hangs in the margin (absolute),
 * so the amount never moves between the complete and incomplete states; the server's own note is its tooltip.
 */
export function Charged({ text, note }: { text: string; note?: string | null }) {
  return (
    <span
      className={`chg${note ? " is-incomplete" : ""}`}
      title={note ?? undefined}
      data-incomplete={note ? "true" : undefined}
    >
      {note && (
        <>
          <i className="chg-mark" aria-hidden="true" data-testid="chg-incomplete">≥</i>
          <span className="sr-only">at least </span>
        </>
      )}
      <span className="chg-val">{text}</span>
    </span>
  );
}
