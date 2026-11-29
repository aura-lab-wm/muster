"""muster mockup core: a terminal cell grid with two renders.

  to_text()  exact plain-text frame (the NO_COLOR tier; one string per row, every row `w` columns)
  to_html()  terminal-accurate page (exact cell grid, token colours, sprite-drawn box/block glyphs)

Stdlib only. A frame is built twice by its screen function: tier "plain" for the text golden and
tier "color" for the HTML/PNG, so a component can pick the glyphs each tier really uses
(`[Plan]` against a tinted ` Plan `, whole-cell bars against eighth-block bars).
"""
from __future__ import annotations

import html
import unicodedata
from dataclasses import dataclass, replace

# --------------------------------------------------------------------------- tokens

def _h2r(h):
    h = h.lstrip("#")
    return tuple(int(h[i:i + 2], 16) for i in (0, 2, 4))


def _r2h(r):
    return "#%02x%02x%02x" % tuple(max(0, min(255, round(c))) for c in r)


def mix(a, b, t):
    """a blended toward b by t (0..1), in sRGB, the way CSS color-mix(in srgb) does."""
    ra, rb = _h2r(a), _h2r(b)
    return _r2h(tuple(ra[i] * (1 - t) + rb[i] * t for i in range(3)))


def theme(polarity: str, bg: str | None = None, fg: str | None = None) -> dict:
    """The token table. `bg`/`fg` are the terminal's own colours (muster does not paint bg.base)."""
    if polarity == "dark":
        t = {
            "bg.base": bg or "#1a1b26", "fg.text": fg or "#c8cedf",
            "fg.muted": "#8e96b0", "fg.faint": "#5b6379",
            "tone.accent": "#7aa8ff", "tone.warn": "#e6b450", "tone.bad": "#ff7b88", "tone.ok": "#7fd88f",
            "syn.kw": "#b9a5f5", "syn.str": "#9ccfa0", "syn.num": "#e0a878", "syn.fn": "#8fb8f0",
            "syn.type": "#7fc8c8", "syn.comment": "#7c84a0",
        }
    else:
        t = {
            "bg.base": bg or "#fafafa", "fg.text": fg or "#2a2f3d",
            "fg.muted": "#5a6173", "fg.faint": "#9aa0ae",
            "tone.accent": "#1f56c8", "tone.warn": "#8a5200", "tone.bad": "#b82538", "tone.ok": "#1c7436",
            "syn.kw": "#6a41c4", "syn.str": "#1f6f43", "syn.num": "#9a4b12", "syn.fn": "#1f56c8",
            "syn.type": "#0f6f78", "syn.comment": "#6b7183",
        }
    b, f = t["bg.base"], t["fg.text"]
    t["tone.neutral"] = t["fg.muted"]
    t["bg.raised"] = mix(b, f, 0.07)      # top bar, user band, footer
    t["bg.sunken"] = mix(b, f, 0.035)     # code blocks, cards
    t["bg.select"] = mix(b, f, 0.16)      # the focused row
    t["bg.overlay"] = mix(b, f, 0.05)     # palette, cards over a session
    t["bg.code"] = mix(b, f, 0.12)        # inline code in prose
    t["bar.track"] = mix(b, f, 0.13)
    for tone in ("accent", "warn", "bad", "ok", "neutral"):
        t[f"tone.{tone}.tint"] = mix(b, t[f"tone.{tone}"], 0.12)   # the chip tint, as in DSH's picker
        t[f"tone.{tone}.rule"] = mix(b, t[f"tone.{tone}"], 0.55)   # the billing-toned pane rule
    t["diff.add.bg"] = mix(b, t["tone.ok"], 0.13)
    t["diff.del.bg"] = mix(b, t["tone.bad"], 0.13)
    t["diff.add.emph"] = mix(b, t["tone.ok"], 0.30)
    t["diff.del.emph"] = mix(b, t["tone.bad"], 0.30)
    t["polarity"] = polarity
    return t


# --------------------------------------------------------------------------- cells

@dataclass(frozen=True)
class St:
    fg: str | None = None     # token name
    bg: str | None = None     # token name
    b: bool = False           # bold
    d: bool = False           # dim (rendered as fg.muted when fg is unset)
    i: bool = False           # italic
    u: bool = False           # underline
    r: bool = False           # reverse


def S(spec: str = "") -> St:
    """'muted b i on:bg.raised' -> St. Words: a token name, b d i u r, on:<token>."""
    st = St()
    for w in spec.split():
        if w == "b":
            st = replace(st, b=True)
        elif w == "d":
            st = replace(st, d=True)
        elif w == "i":
            st = replace(st, i=True)
        elif w == "u":
            st = replace(st, u=True)
        elif w == "r":
            st = replace(st, r=True)
        elif w.startswith("on:"):
            st = replace(st, bg=_tok(w[3:]))
        else:
            st = replace(st, fg=_tok(w))
    return st


_SHORT = {"text": "fg.text", "muted": "fg.muted", "faint": "fg.faint", "accent": "tone.accent",
          "warn": "tone.warn", "bad": "tone.bad", "ok": "tone.ok", "neutral": "tone.neutral",
          "raised": "bg.raised", "sunken": "bg.sunken", "select": "bg.select", "overlay": "bg.overlay",
          "base": "bg.base", "track": "bar.track", "code": "bg.code"}


def _tok(name: str) -> str:
    return _SHORT.get(name, name)


def cell_width(ch: str) -> int:
    if unicodedata.combining(ch):
        return 0
    if unicodedata.east_asian_width(ch) in ("W", "F"):
        return 2
    cat = unicodedata.category(ch)
    if cat in ("Cc", "Cf", "Mn", "Me"):
        return 0
    return 1


# box-drawing edges: N=1 E=2 S=4 W=8
_EDGE_GLYPH = {
    0b1010: "─", 0b0101: "│", 0b0110: "┌", 0b1100: "┐", 0b0011: "└", 0b1001: "┘",
    0b0111: "├", 0b1101: "┤", 0b1110: "┬", 0b1011: "┴", 0b1111: "┼",
    0b0010: "╶", 0b1000: "╴", 0b0001: "╵", 0b0100: "╷",
}
_ROUND = {"┌": "╭", "┐": "╮", "└": "╰", "┘": "╯"}
_GLYPH_EDGE = {v: k for k, v in _EDGE_GLYPH.items()}
_GLYPH_EDGE.update({"╭": 0b0110, "╮": 0b1100, "╰": 0b0011, "╯": 0b1001})


class Screen:
    def __init__(self, w: int, h: int, tier: str = "plain"):
        assert tier in ("plain", "color")
        self.w, self.h, self.tier = w, h, tier
        self.ch = [[" "] * w for _ in range(h)]
        self.st = [[St()] * w for _ in range(h)]
        self.edges = [[0] * w for _ in range(h)]
        self.round = [[False] * w for _ in range(h)]

    @property
    def color(self) -> bool:
        return self.tier == "color"

    # ---- writing
    def put(self, x: int, y: int, text: str, st: St | str = St()) -> int:
        """Write text at (x, y); returns the x after the last cell. Clipped at the right edge."""
        if isinstance(st, str):
            st = S(st)
        for c in text:
            wd = cell_width(c)
            assert wd == 1, f"glyph {c!r} (U+{ord(c):04X}) is not one cell wide"
            if 0 <= x < self.w and 0 <= y < self.h:
                self.ch[y][x] = c
                # keep a background that was filled before, unless this style sets one
                keep = self.st[y][x].bg if st.bg is None else st.bg
                self.st[y][x] = replace(st, bg=keep)
                self.edges[y][x] = 0
            x += 1
        return x

    def rput(self, x_right: int, y: int, text: str, st: St | str = St()) -> int:
        """Right-align: the last glyph lands on x_right. Returns the x of the first glyph."""
        x0 = x_right - len(text) + 1
        self.put(x0, y, text, st)
        return x0

    def fill(self, x0: int, y0: int, x1: int, y1: int, bg: str):
        """Set the background of the inclusive rectangle."""
        bg = _tok(bg)
        for y in range(max(0, y0), min(self.h, y1 + 1)):
            for x in range(max(0, x0), min(self.w, x1 + 1)):
                self.st[y][x] = replace(self.st[y][x], bg=bg)

    def clear(self, x0: int, y0: int, x1: int, y1: int, bg: str | None = None):
        for y in range(max(0, y0), min(self.h, y1 + 1)):
            for x in range(max(0, x0), min(self.w, x1 + 1)):
                self.ch[y][x] = " "
                self.edges[y][x] = 0
                self.st[y][x] = St(bg=_tok(bg) if bg else None)

    # ---- lines (edges merge into the right junction glyph)
    def _edge(self, x, y, bits, st, rounded=False):
        if 0 <= x < self.w and 0 <= y < self.h:
            self.edges[y][x] |= bits
            g = _EDGE_GLYPH[self.edges[y][x]]
            self.round[y][x] = rounded and g in _ROUND
            if self.round[y][x]:
                g = _ROUND[g]
            self.ch[y][x] = g
            keep = self.st[y][x].bg if st.bg is None else st.bg
            self.st[y][x] = replace(st, bg=keep)

    def hline(self, y, x0, x1, st: St | str = "faint"):
        if isinstance(st, str):
            st = S(st)
        for x in range(x0, x1 + 1):
            self._edge(x, y, 0b1010, st)

    def vline(self, x, y0, y1, st: St | str = "faint"):
        if isinstance(st, str):
            st = S(st)
        for y in range(y0, y1 + 1):
            self._edge(x, y, 0b0101, st)

    def join(self, x, y, bits, st: St | str = "faint"):
        """Add edges at one cell (to make a tee where a rule meets a separator)."""
        if isinstance(st, str):
            st = S(st)
        self._edge(x, y, bits, st)

    def box(self, x0, y0, x1, y1, st: St | str = "muted", bg: str | None = None, rounded=True):
        """A box with corners; the inside is cleared (to `bg` when given)."""
        if isinstance(st, str):
            st = S(st)
        self.clear(x0, y0, x1, y1, bg)
        for x in range(x0 + 1, x1):
            self._edge(x, y0, 0b1010, st)
            self._edge(x, y1, 0b1010, st)
        for y in range(y0 + 1, y1):
            self._edge(x0, y, 0b0101, st)
            self._edge(x1, y, 0b0101, st)
        self._edge(x0, y0, 0b0110, st, rounded)
        self._edge(x1, y0, 0b1100, st, rounded)
        self._edge(x0, y1, 0b0011, st, rounded)
        self._edge(x1, y1, 0b1001, st, rounded)

    # ---- output
    def to_text(self) -> str:
        rows = []
        for y in range(self.h):
            row = "".join(self.ch[y])
            assert sum(cell_width(c) for c in row) == self.w, (y, row)
            rows.append(row)
        return "\n".join(rows)

    def to_html_rows(self, th: dict) -> str:
        out = []
        for y in range(self.h):
            out.append('<div class="r">')
            x = 0
            while x < self.w:
                st, c = self.st[y][x], self.ch[y][x]
                special = not c.isascii()
                if special:
                    out.append(_cell_html(c, st, th))
                    x += 1
                    continue
                x1 = x
                while x1 < self.w and self.st[y][x1] == st and self.ch[y][x1].isascii():
                    x1 += 1
                run = "".join(self.ch[y][x:x1])
                out.append(f'<span class="t" style="width:calc(var(--cw)*{x1 - x});{_css(st, th)}">{html.escape(run)}</span>')
                x = x1
            out.append("</div>\n")
        return "".join(out)


def _colors(st: St, th: dict):
    fg = th[st.fg] if st.fg else (th["fg.muted"] if st.d else th["fg.text"])
    bg = th[st.bg] if st.bg else None
    if st.r:
        fg, bg = (bg or th["bg.base"]), fg
    return fg, bg


def _css(st: St, th: dict) -> str:
    fg, bg = _colors(st, th)
    s = f"color:{fg};"
    if bg:
        s += f"background:{bg};"
    if st.b:
        s += "font-weight:700;"
    if st.i:
        s += "font-style:italic;"
    if st.u:
        s += "text-decoration:underline;text-underline-offset:2px;"
    return s


_EIGHTHS_L = {"▏": 1, "▎": 2, "▍": 3, "▌": 4, "▋": 5, "▊": 6, "▉": 7}
_EIGHTHS_B = {"▁": 1, "▂": 2, "▃": 3, "▄": 4, "▅": 5, "▆": 6, "▇": 7}
_SHADE = {"░": 0.28, "▒": 0.5, "▓": 0.75}


def _cell_html(c: str, st: St, th: dict) -> str:
    """One non-ASCII cell. Box, block, shade and braille glyphs are drawn, not typeset, so rules join
    and bars are exact whatever font the browser falls back to."""
    fg, bg = _colors(st, th)
    base = f"color:{fg};" + (f"background-color:{bg};" if bg else "")
    bgc = f"background-color:{bg};" if bg else ""
    if c in _GLYPH_EDGE:
        bits = _GLYPH_EDGE[c]
        if c in "╭╮╰╯":
            return f'<span class="c bx rc rc{"╭╮╰╯".index(c)}" style="{base}"></span>'
        layers = []
        L = "linear-gradient(currentColor,currentColor)"
        if bits & 0b1010 == 0b1010:
            layers.append(f"{L} center/100% var(--lw) no-repeat")
        else:
            if bits & 0b0010:
                layers.append(f"{L} right center/calc(50% + var(--lw)/2) var(--lw) no-repeat")
            if bits & 0b1000:
                layers.append(f"{L} left center/calc(50% + var(--lw)/2) var(--lw) no-repeat")
        if bits & 0b0101 == 0b0101:
            layers.append(f"{L} center/var(--lw) 100% no-repeat")
        else:
            if bits & 0b0001:
                layers.append(f"{L} center top/var(--lw) calc(50% + var(--lw)/2) no-repeat")
            if bits & 0b0100:
                layers.append(f"{L} center bottom/var(--lw) calc(50% + var(--lw)/2) no-repeat")
        return f'<span class="c" style="color:{fg};background:{",".join(layers)};{bgc}"></span>'
    if c == "█":
        return f'<span class="c" style="{base}"><i class="blk" style="width:100%;height:100%"></i></span>'
    if c in _EIGHTHS_L:
        return f'<span class="c" style="{base}"><i class="blk" style="width:{_EIGHTHS_L[c] * 12.5}%;height:100%"></i></span>'
    if c in _EIGHTHS_B:
        return f'<span class="c" style="{base}"><i class="blk bot" style="width:100%;height:{_EIGHTHS_B[c] * 12.5}%"></i></span>'
    if c == "▐":
        return f'<span class="c" style="{base}"><i class="blk rt" style="width:50%;height:100%"></i></span>'
    if c in _SHADE:
        return f'<span class="c" style="{base}"><i class="blk" style="width:100%;height:100%;opacity:{_SHADE[c]}"></i></span>'
    o = ord(c)
    if 0x2800 <= o <= 0x28FF:
        bits = o - 0x2800
        # dot n -> (col, row): 1:(0,0) 2:(0,1) 3:(0,2) 4:(1,0) 5:(1,1) 6:(1,2) 7:(0,3) 8:(1,3)
        pos = [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2), (0, 3), (1, 3)]
        layers = []
        for n, (cx, cy) in enumerate(pos):
            if bits & (1 << n):
                layers.append(f"radial-gradient(circle at {30 + 40 * cx}% {26 + 16 * cy}%,currentColor 0 1.05px,transparent 1.45px)")
        return f'<span class="c" style="color:{fg};background:{",".join(layers)};{bgc}"></span>'
    extra = ("font-weight:700;" if st.b else "") + ("font-style:italic;" if st.i else "")
    return f'<span class="c g" style="{base}{extra}">{html.escape(c)}</span>'


PAGE = """<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<title>{title}</title>
<meta name="viewport" content="width=device-width,initial-scale=1">
<style>
/* muster mockup: {title}. {w}x{h} cells, {polarity} terminal. Generated by docs/design/mockups/gen (do not hand-edit). */
:root{{--cw:9px;--chh:20px;--lw:1px}}
html,body{{margin:0;background:{page_bg}}}
body{{padding:{pad_y}px {pad_x}px;width:calc(var(--cw)*{w});}}
.scr{{background:{bg};width:calc(var(--cw)*{w});font:500 15px/20px "JetBrains Mono",Menlo,"DejaVu Sans Mono",monospace;
     font-variant-ligatures:none;font-feature-settings:"liga" 0,"calt" 0;-webkit-font-smoothing:antialiased;color:{fg}}}
.r{{height:var(--chh);white-space:nowrap;overflow:hidden;font-size:0}}
.t,.c{{display:inline-block;height:var(--chh);vertical-align:top;font-size:15px;line-height:20px;white-space:pre;overflow:hidden}}
.c{{width:var(--cw);text-align:center;position:relative}}
.g{{font-family:"JetBrains Mono",Menlo,"Apple Symbols","DejaVu Sans Mono",monospace}}
.blk{{position:absolute;left:0;top:0;background:currentColor;display:block}}
.blk.bot{{top:auto;bottom:0}}
.blk.rt{{left:auto;right:0}}
.rc::after{{content:"";position:absolute;border:0 solid currentColor;width:calc(50% + var(--lw)/2);height:calc(50% + var(--lw)/2)}}
.rc0::after{{right:0;bottom:0;border-left-width:var(--lw);border-top-width:var(--lw);border-top-left-radius:5px}}
.rc1::after{{left:0;bottom:0;border-right-width:var(--lw);border-top-width:var(--lw);border-top-right-radius:5px}}
.rc2::after{{right:0;top:0;border-left-width:var(--lw);border-bottom-width:var(--lw);border-bottom-left-radius:5px}}
.rc3::after{{left:0;top:0;border-right-width:var(--lw);border-bottom-width:var(--lw);border-bottom-right-radius:5px}}
</style></head>
<body><div class="scr" role="img" aria-label="{title}">
{rows}</div></body></html>
"""


def page(scr: Screen, th: dict, title: str) -> str:
    return PAGE.format(title=html.escape(title), w=scr.w, h=scr.h, polarity=th["polarity"],
                       page_bg=th["bg.base"], bg=th["bg.base"], fg=th["fg.text"], pad_x=10, pad_y=6,
                       rows=scr.to_html_rows(th))
