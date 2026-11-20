// A status line's ANSI output as data. The server already keeps only SGR and newlines; this parser does not rely on that.
// It reads the input as TEXT: every escape sequence is consumed (SGR is applied, everything else is dropped) and the
// result has only text and style fields, so nothing the command prints can become markup. React escapes the text when it
// renders the spans; no HTML string is ever built from it.

export interface Span { text: string; fg: string | null; bold: boolean; dim: boolean; italic: boolean; underline: boolean }
export type AnsiLine = Span[];

/** The most input and rows read: a hostile or runaway command cannot grow the page. */
export const MAX_CHARS = 16 * 1024;
export const MAX_ROWS = 8;
export const ANSI_CACHE_MAX = 128;

const ansiCache = new Map<string, AnsiLine[]>();

// The ANSI renderer's colour table: the one place in the web app where status-line colours are literals
// (they are the colours the command asked for, drawn on the always-dark strip).
const BASE16 = [
  "#000000", "#cd3131", "#0dbc79", "#e5e510", "#2472c8", "#bc3fbc", "#11a8cd", "#e5e5e5",
  "#666666", "#f14c4c", "#23d18b", "#f5f543", "#3b8eea", "#d670d6", "#29b8db", "#ffffff",
];
const LEVELS = [0, 95, 135, 175, 215, 255];

const clamp = (n: number) => (Number.isFinite(n) ? Math.max(0, Math.min(255, Math.trunc(n))) : 0);
const hex = (r: number, g: number, b: number) => `#${[r, g, b].map((v) => clamp(v).toString(16).padStart(2, "0")).join("")}`;

export function color256(n: number): string | null {
  if (!Number.isInteger(n) || n < 0 || n > 255) return null;
  if (n < 16) return BASE16[n];
  if (n < 232) { const i = n - 16; return hex(LEVELS[Math.floor(i / 36)], LEVELS[Math.floor(i / 6) % 6], LEVELS[i % 6]); }
  const g = 8 + (n - 232) * 10;
  return hex(g, g, g);
}

interface Style { fg: string | null; bold: boolean; dim: boolean; italic: boolean; underline: boolean }
const PLAIN: Style = { fg: null, bold: false, dim: false, italic: false, underline: false };

function applySgr(st: Style, raw: string): Style {
  const p = raw === "" ? [0] : raw.split(/[;:]/).map((x) => (x === "" ? 0 : Number(x)));
  let s = { ...st };
  for (let i = 0; i < p.length; i++) {
    const c = p[i];
    if (!Number.isFinite(c)) continue;
    if (c === 0) s = { ...PLAIN };
    else if (c === 1) s.bold = true;
    else if (c === 2) s.dim = true;
    else if (c === 3) s.italic = true;
    else if (c === 4) s.underline = true;
    else if (c === 22) { s.bold = false; s.dim = false; }
    else if (c === 23) s.italic = false;
    else if (c === 24) s.underline = false;
    else if (c >= 30 && c <= 37) s.fg = BASE16[c - 30];
    else if (c >= 90 && c <= 97) s.fg = BASE16[c - 90 + 8];
    else if (c === 39) s.fg = null;
    else if (c === 38 || c === 48) {
      // 38;5;n and 38;2;r;g;b (a background, 48, is read to skip its arguments and ignored)
      const mode = p[i + 1];
      let col: string | null = null;
      if (mode === 5) { col = color256(p[i + 2]); i += 2; }
      else if (mode === 2) {
        // the colon form can carry an empty colour-space slot (38:2::r:g:b): read the last three numbers
        const rest = p.slice(i + 2);
        const [r, g, b] = rest.length >= 4 && raw.includes(":") ? rest.slice(rest.length - 3) : rest;
        col = hex(r ?? 0, g ?? 0, b ?? 0); i += 1 + rest.length;
      } else i += 1;
      if (c === 38) s.fg = col;
    }
    // every other code (backgrounds, blink, reverse, ...) is ignored
  }
  return s;
}

export function parseAnsi(input: string): AnsiLine[] {
  const src = input.length > MAX_CHARS ? input.slice(0, MAX_CHARS) : input;
  const cached = ansiCache.get(src);
  if (cached !== undefined) {
    ansiCache.delete(src);
    ansiCache.set(src, cached);
    return cached;
  }
  const lines: AnsiLine[] = [[]];
  let st: Style = { ...PLAIN };
  let buf = "";
  const flush = () => {
    if (!buf) return;
    const line = lines[lines.length - 1];
    const last = line[line.length - 1];
    if (last && last.fg === st.fg && last.bold === st.bold && last.dim === st.dim && last.italic === st.italic && last.underline === st.underline) last.text += buf;
    else line.push({ text: buf, ...st });
    buf = "";
  };
  for (let i = 0; i < src.length; i++) {
    const ch = src[i];
    const code = src.charCodeAt(i);
    if (code === 0x1b || code === 0x9b || code === 0x9d) {
      let kind: "csi" | "osc" | "other" = code === 0x9b ? "csi" : code === 0x9d ? "osc" : "other";
      if (code === 0x1b) {
        const n = src[i + 1];
        if (n === "[") { kind = "csi"; i++; } else if (n === "]") { kind = "osc"; i++; } else if (n === "P" || n === "X" || n === "^" || n === "_") { kind = "osc"; i++; }
      }
      if (kind === "csi") {
        let j = i + 1;
        while (j < src.length && src.charCodeAt(j) >= 0x20 && src.charCodeAt(j) <= 0x3f) j++;
        const final = src[j];
        if (final !== undefined && src.charCodeAt(j) >= 0x40 && src.charCodeAt(j) <= 0x7e) {
          if (final === "m") { flush(); st = applySgr(st, src.slice(i + 1, j)); }
          i = j;
        } else i = j - 1; // unterminated: the sequence ends before the byte that broke it (or at the end of the input)
      } else if (kind === "osc") {
        // up to BEL or ST (ESC \); unterminated: the rest of the input
        let j = i + 1;
        while (j < src.length && src.charCodeAt(j) !== 0x07 && !(src.charCodeAt(j) === 0x1b && src[j + 1] === "\\")) j++;
        i = j < src.length && src.charCodeAt(j) === 0x1b ? j + 1 : j;
      } else {
        // ESC + intermediates (0x20-0x2f) + one final byte (e.g. ESC ( B)
        let j = i + 1;
        while (j < src.length && src.charCodeAt(j) >= 0x20 && src.charCodeAt(j) <= 0x2f) j++;
        i = j;
      }
      continue;
    }
    if (ch === "\n") {
      flush();
      if (lines.length >= MAX_ROWS) break;
      lines.push([]);
      continue;
    }
    if (ch === "\t") { buf += " "; continue; }
    // every other control character (CR, NUL, BEL, DEL, C1) is dropped
    if (code < 0x20 || code === 0x7f || (code >= 0x80 && code <= 0x9f)) continue;
    buf += ch;
  }
  flush();
  // a trailing empty row (the command ended with a newline) is not a row
  while (lines.length > 1 && lines[lines.length - 1].length === 0) lines.pop();
  for (const line of lines) {
    for (const span of line) Object.freeze(span);
    Object.freeze(line);
  }
  Object.freeze(lines);
  if (ansiCache.size >= ANSI_CACHE_MAX) {
    const oldest = ansiCache.keys().next().value;
    if (oldest !== undefined) ansiCache.delete(oldest);
  }
  ansiCache.set(src, lines);
  return lines;
}
