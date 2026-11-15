/** A path with forward slashes, no `\\?\` prefix, no leading `./` and no trailing slash. */
function clean(p: string): string {
  return p.replace(/^\\\\\?\\/, "").replace(/\\/g, "/").replace(/^(\.\/)+/, "").replace(/\/+$/, "");
}

/**
 * The agent reports a path (often absolute) and the changes record keeps it relative to the session folder.
 * Turn the reported path into that relative form, then require an EXACT recorded path. A path outside the
 * folder, an unrecorded one, or one that matches two recorded entries resolves to nothing: no suffix guessing.
 */
export function resolveRecorded(reported: string, cwd: string | null | undefined, recorded: string[]): string | null {
  let rel = clean(reported);
  if (/^([a-zA-Z]:)?\//.test(rel)) {
    const base = cwd ? clean(cwd) : "";
    if (!base) return null;
    const same = (x: string) => (/^[a-zA-Z]:/.test(base) ? x.toLowerCase() : x);
    if (!same(rel).startsWith(`${same(base)}/`)) return null;
    rel = rel.slice(base.length + 1);
  }
  const hits = recorded.filter((r) => clean(r) === rel);
  return hits.length === 1 ? hits[0] : null;
}

/**
 * The file the Changes dialog opens on: the one it was asked for when that is an exact recorded path, otherwise
 * the first changed file of the turn (never a bare "choose a file" pane while there are files). Empty when the turn has none.
 */
export function initialFile(reported: string, cwd: string | null | undefined, recorded: string[]): string {
  return resolveRecorded(reported, cwd, recorded) ?? recorded[0] ?? "";
}
