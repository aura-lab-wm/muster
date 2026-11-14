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

export function parseUnified(unified: string): { header: string; lines: DiffLine[] } {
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
  return { header, lines };
}

/** Line diff by longest common subsequence, trimmed to CONTEXT lines around each change. */
export function diffTexts(oldText: string, newText: string): { header: string; lines: DiffLine[] } {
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
  return { header: `@@ -${aStart},${aLen} +${bStart},${bLen} @@`, lines };
}

export function buildDiffView(path: string, d: { old: string | null; new: string; unified?: string }): DiffView {
  const r = d.unified ? parseUnified(d.unified) : diffTexts(d.old ?? "", d.new);
  return {
    path,
    header: r.header,
    added: r.lines.filter((l) => l.kind === "add").length,
    removed: r.lines.filter((l) => l.kind === "del").length,
    lines: r.lines,
  };
}
