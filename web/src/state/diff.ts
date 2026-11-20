// Unified-diff helpers: parse a unified diff, or diff two texts, into numbered display lines.

export interface DiffLine {
  kind: "ctx" | "add" | "del";
  a: number | null;
  b: number | null;
  text: string;
}

export interface DiffView {
  path: string;
  header: string;
  added: number;
  removed: number;
  lines: DiffLine[];
}

const CONTEXT = 2;
export const DIFF_CACHE_MAX = 256;

const unifiedCache = new Map<string, { header: string; lines: DiffLine[] }>();
const textsCache = new Map<string, { header: string; lines: DiffLine[] }>();
const viewCache = new Map<string, DiffView>();

function lruGet<K, V>(map: Map<K, V>, key: K): V | undefined {
  const v = map.get(key);
  if (v !== undefined) {
    map.delete(key);
    map.set(key, v);
  }
  return v;
}

function lruSet<K, V>(map: Map<K, V>, key: K, val: V, max = DIFF_CACHE_MAX): V {
  if (map.has(key)) map.delete(key);
  else if (map.size >= max) {
    const oldest = map.keys().next().value;
    if (oldest !== undefined) map.delete(oldest);
  }
  map.set(key, val);
  return val;
}

function freezeLines(lines: DiffLine[]): DiffLine[] {
  for (const l of lines) Object.freeze(l);
  Object.freeze(lines);
  return lines;
}

export function parseUnified(unified: string): { header: string; lines: DiffLine[] } {
  const hit = lruGet(unifiedCache, unified);
  if (hit !== undefined) return hit;
  const lines: DiffLine[] = [];
  let header = "";
  let a = 0;
  let b = 0;
  for (const raw of unified.split("\n")) {
    const m = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@(.*)$/.exec(raw);
    if (m) {
      a = Number(m[1]);
      b = Number(m[3]);
      if (!header) header = raw;
      continue;
    }
    if (raw.startsWith("---") || raw.startsWith("+++") || raw.startsWith("diff ") || raw.startsWith("index ")) continue;
    if (raw.startsWith("+")) lines.push({ kind: "add", a: null, b: b++, text: raw.slice(1) });
    else if (raw.startsWith("-")) lines.push({ kind: "del", a: a++, b: null, text: raw.slice(1) });
    else if (raw.startsWith(" ")) lines.push({ kind: "ctx", a: a++, b: b++, text: raw.slice(1) });
  }
  return lruSet(unifiedCache, unified, Object.freeze({ header, lines: freezeLines(lines) }));
}

/** Line diff by longest common subsequence, trimmed to CONTEXT lines around each change. */
export function diffTexts(oldText: string, newText: string): { header: string; lines: DiffLine[] } {
  const key = `${oldText.length}:${oldText}\0${newText}`;
  const hit = lruGet(textsCache, key);
  if (hit !== undefined) return hit;
  const A = oldText === "" ? [] : oldText.split("\n");
  const B = newText === "" ? [] : newText.split("\n");
  const n = A.length;
  const m = B.length;
  const ops: { kind: DiffLine["kind"]; text: string }[] = [];
  if (n * m > 4_000_000) {
    A.forEach((t) => ops.push({ kind: "del", text: t }));
    B.forEach((t) => ops.push({ kind: "add", text: t }));
  } else {
    const dp: Uint32Array[] = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1));
    for (let i = n - 1; i >= 0; i--)
      for (let j = m - 1; j >= 0; j--)
        dp[i][j] = A[i] === B[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
    let i = 0;
    let j = 0;
    while (i < n && j < m) {
      if (A[i] === B[j]) { ops.push({ kind: "ctx", text: A[i] }); i++; j++; }
      else if (dp[i + 1][j] >= dp[i][j + 1]) ops.push({ kind: "del", text: A[i++] });
      else ops.push({ kind: "add", text: B[j++] });
    }
    while (i < n) ops.push({ kind: "del", text: A[i++] });
    while (j < m) ops.push({ kind: "add", text: B[j++] });
  }
  const numbered: DiffLine[] = [];
  let a = 1;
  let b = 1;
  for (const o of ops) {
    if (o.kind === "ctx") numbered.push({ kind: "ctx", a: a++, b: b++, text: o.text });
    else if (o.kind === "del") numbered.push({ kind: "del", a: a++, b: null, text: o.text });
    else numbered.push({ kind: "add", a: null, b: b++, text: o.text });
  }
  const keep = new Array<boolean>(numbered.length).fill(false);
  numbered.forEach((l, k) => {
    if (l.kind === "ctx") return;
    for (let d = -CONTEXT; d <= CONTEXT; d++) if (numbered[k + d]) keep[k + d] = true;
  });
  const lines = numbered.filter((_, k) => keep[k]);
  const first = lines[0];
  const aStart = first?.a ?? first?.b ?? 1;
  const bStart = first?.b ?? first?.a ?? 1;
  const aLen = lines.filter((l) => l.kind !== "add").length;
  const bLen = lines.filter((l) => l.kind !== "del").length;
  return lruSet(textsCache, key, Object.freeze({ header: `@@ -${aStart},${aLen} +${bStart},${bLen} @@`, lines: freezeLines(lines) }));
}

export function buildDiffView(path: string, d: { old: string | null; new: string; unified?: string }): DiffView {
  const oldStr = d.old ?? "";
  const key = d.unified
    ? `u:${path.length}:${path}\0${d.unified}`
    : `t:${path.length}:${path}\0${oldStr.length}:${oldStr}\0${d.new}`;
  const hit = lruGet(viewCache, key);
  if (hit !== undefined) return hit;
  const r = d.unified ? parseUnified(d.unified) : diffTexts(oldStr, d.new);
  let added = 0;
  let removed = 0;
  for (const l of r.lines) {
    if (l.kind === "add") added++;
    else if (l.kind === "del") removed++;
  }
  return lruSet(
    viewCache,
    key,
    Object.freeze({
      path,
      header: r.header,
      added,
      removed,
      lines: r.lines,
    }),
  );
}
