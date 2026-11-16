/**
 * Which empty state the Sessions screen shows. A session asked for by its link (`#/sessions/<id>`)
 * that is not in the history any more (archived, removed, or a list that has not caught up yet)
 * is "gone": saying "No sessions yet" there reads as if the click did nothing. No link and no
 * sessions at all is "none". A session that is in the list shows no empty state.
 */
export function emptyView(id: string | null, sessions: readonly { id: string }[]): "gone" | "none" | null {
  if (id) return sessions.some((s) => s.id === id) ? null : "gone";
  return sessions.length === 0 ? "none" : null;
}
