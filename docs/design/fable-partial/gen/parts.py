"""muster mockup components. Each one draws the same layout in both tiers and only swaps the glyphs a
tier really uses (see mock.py)."""
from __future__ import annotations

from mock import S, Screen, St

# The six billing chips: label and tone, in the order of DSH's model-hub picker (CHIP_ORDER).
CHIPS = {
    "plan": ("Plan", "accent"),
    "metered": ("Metered", "warn"),
    "unpriced": ("Unpriced", "bad"),
    "free": ("Free", "neutral"),
    "gpu": ("GPU server", "ok"),
    "mac": ("This Mac", "ok"),
}

SPIN = "⠹"   # one frame of the braille spinner


def tag(s: Screen, x: int, y: int, text: str, tone: str, right: bool = False, bold: bool = True) -> int:
    """A chip. color: ` text ` on the tone's 12% tint; plain: `[text]`. Same width in both tiers.
    Returns the x after the chip (or the x of its first cell when right-aligned at x)."""
    body = f" {text} " if s.color else f"[{text}]"
    st = S(f"{tone} on:tone.{tone}.tint" + (" b" if bold else "")) if s.color else S("b" if bold else "")
    if right:
        return s.rput(x, y, body, st)
    return s.put(x, y, body, st)


def chip(s: Screen, x: int, y: int, kind: str, right: bool = False) -> int:
    label, tone = CHIPS[kind]
    return tag(s, x, y, label, tone, right)


def chip_w(kind: str) -> int:
    return len(CHIPS[kind][0]) + 2


def bar(s: Screen, x: int, y: int, width: int, frac: float, tone: str = "text") -> int:
    """A meter. color: eighth-block precision on a tinted track; plain: whole cells, █ then ░."""
    frac = max(0.0, min(1.0, frac))
    if s.color:
        eighths = round(frac * width * 8)
        if frac > 0 and eighths == 0:
            eighths = 1
        full, part = divmod(eighths, 8)
        st = S(f"{tone} on:track")
        for i in range(width):
            c = "█" if i < full else (" ▏▎▍▌▋▊▉"[part] if i == full and part else " ")
            s.put(x + i, y, c, st)
    else:
        n = round(frac * width)
        if frac > 0 and n == 0:
            n = 1
        s.put(x, y, "█" * n, S("b"))
        s.put(x + n, y, "░" * (width - n), S("d"))
    return x + width


def segs(s: Screen, x: int, y: int, parts) -> int:
    """parts: [(text, 'style spec'), ...] written left to right."""
    for text, st in parts:
        x = s.put(x, y, text, st)
    return x


def rsegs(s: Screen, x_right: int, y: int, parts) -> int:
    n = sum(len(t) for t, _ in parts)
    x0 = x_right - n + 1
    segs(s, x0, y, parts)
    return x0


def prose(s: Screen, x: int, y: int, text: str, st: str = "text") -> int:
    """Agent prose with `inline code`. plain keeps the backticks (the only cue without colour);
    color drops them and tints the span."""
    out = text.split("`")
    for i, part in enumerate(out):
        code = i % 2 == 1
        if code:
            if s.color:
                x = s.put(x, y, part, S("text on:code"))
            else:
                x = s.put(x, y, "`" + part + "`", S(st))
        else:
            x = s.put(x, y, part, S(st))
    return x


# --------------------------------------------------------------------------- chrome

STATE_GLYPH = {"work": (SPIN, "text b"), "need": ("!", "warn b"), "done": ("✓", "ok b"),
               "fail": ("✗", "bad b"), "idle": ("", "muted")}


def topbar(s: Screen, tabs, active, views=("fleet", "money", "doctor"), view_active=None,
           where="~/Projects/muster · main", plus=True):
    """Row 0. tabs: [(n, name, state, pay)], active: index of the focused tab or None."""
    w = s.w
    if s.color:
        s.fill(0, 0, w - 1, 0, "raised")
    x = s.put(1, 0, "muster", S("b"))
    x += 2
    for i, (n, name, state, pay) in enumerate(tabs):
        g, gst = STATE_GLYPH[state]
        on = i == active
        lead, trail = ("[", "]") if (on and not s.color) else (" ", " ")
        base = "text b" if on else "muted"
        bgs = " on:select" if (on and s.color) else ""
        x = s.put(x, 0, lead, S(base + bgs))
        x = s.put(x, 0, f"{n} {name}", S(base + bgs))
        if pay:
            x = s.put(x, 0, " " + pay, S(("warn b" if pay == "$" else "bad b") + bgs))
        if g:
            x = s.put(x, 0, " " + g, S(gst + bgs))
        x = s.put(x, 0, trail, S(base + bgs))
    if plus:
        on = active is None and view_active is None
        body = ("[+ launch]" if not s.color else " + launch ") if on else " + "
        s.put(x, 0, body, S("text b on:select") if (on and s.color) else S("text b" if on else "muted"))
    # right side: views, then where
    xr = s.rput(w - 2, 0, where, S("muted"))
    xr -= 3
    for v in reversed(views):
        on = v == view_active
        body = (f"[{v}]" if not s.color else f" {v} ") if on else f" {v} "
        st = S("text b on:select") if (on and s.color) else S("text b" if on else "muted")
        xr = s.rput(xr, 0, body, st) - 1


def footer(s: Screen, stance: str, mode: str, hints, right=(("^X", "menu"), ("^P", "palette"), ("F1", "help"))):
    """Last row. stance: bypass | ask | plan | fenced. hints: [(key, what)]. The stance chip, the mode
    tag and the right-hand group are pinned; hints are dropped from the end when the row is narrow."""
    y, w = s.h - 1, s.w
    if s.color:
        s.fill(0, y, w - 1, y, "raised")
    glyph, tone = {"bypass": ("▲", "warn"), "ask": ("●", "ok"), "plan": ("◇", "accent"), "fenced": ("▣", "ok")}[stance]
    x = tag(s, 1, y, f"{glyph} {stance.upper()}", tone)
    x = s.put(x + 1, y, mode.upper(), S("text b"))
    x += 2
    rparts = []
    for i, (k, what) in enumerate(right):
        if i:
            rparts.append((" · ", "faint"))
        rparts += [(k, "text b"), (" " + what, "muted")]
    rw = sum(len(t) for t, _ in rparts)
    xr = w - 1 - rw
    for i, (k, what) in enumerate(hints):
        need = len(k) + 1 + len(what) + (3 if i else 0)
        if x + need > xr - 2:
            break
        if i:
            x = s.put(x, y, " · ", S("faint"))
        x = s.put(x, y, k, S("text b"))
        x = s.put(x, y, " " + what, S("muted"))
    segs(s, xr, y, rparts)


def identity(s: Screen, x0: int, x1: int, y: int, harness: str, build: str, model: str, where: str,
             kind: str, right=None, warn=None):
    """The identity line: harness+version · build · model the stream reports · where it runs · chip."""
    x = s.put(x0, y, harness, S("text b"))
    for part, st in ((build, "muted"), (model, "text"), (where, "muted")):
        x = s.put(x, y, " · ", S("faint"))
        x = s.put(x, y, part, S(st))
    x = chip(s, x + 2, y, kind)
    if warn:
        s.put(x + 2, y, warn, S("bad b"))
    if right:
        rsegs(s, x1, y, right)


def tone_of(kind: str) -> str:
    return CHIPS[kind][1]


def pane_rule(s: Screen, y: int, x0: int, x1: int, kind: str):
    """The rule under a pane's identity line, in the pane's billing tone (color tier)."""
    s.hline(y, x0, x1, S(f"tone.{tone_of(kind)}.rule") if s.color else S("faint"))


def activity(s: Screen, y: int, left, right, x0: int = 0, x1: int | None = None, rule="faint"):
    """The rule above the composer: what the agent is doing now (left) and where a send goes (right)."""
    x1 = s.w - 1 if x1 is None else x1
    s.hline(y, x0, x1, S(rule))
    if left:
        x = x0 + 2
        s.put(x, y, " ")
        x = segs(s, x + 1, y, left)
        s.put(x, y, " ")
    if right:
        n = sum(len(t) for t, _ in right)
        xr = x1 - 2 - n
        s.put(xr - 1, y, " ")
        segs(s, xr, y, right)
        s.put(xr + n, y, " ")


def composer(s: Screen, y0: int, lines, cursor=True, x0: int = 0, placeholder=None, glyph="›"):
    """lines: the draft, already wrapped. The prompt glyph is on the first row only."""
    s.put(x0 + 1, y0, glyph, S("text b"))
    if not lines and placeholder:
        s.put(x0 + 3, y0, placeholder, S("faint i" if s.color else "d"))
        return
    for i, ln in enumerate(lines):
        x = s.put(x0 + 3, y0 + i, ln, S("text"))
        if cursor and i == len(lines) - 1:
            s.put(x, y0 + i, "▍", S("text"))
    if not lines and cursor:
        s.put(x0 + 3, y0, "▍", S("text"))


# --------------------------------------------------------------------------- transcript

def user_msg(s: Screen, x0: int, x1: int, y: int, lines, meta: str) -> int:
    """A user turn: a band with the left bar, `you`, the turn number and time, then the text."""
    n = len(lines) + 1
    if s.color:
        s.fill(x0, y, x1, y + n - 1, "raised")
    for i in range(n):
        s.put(x0 + 1, y + i, "▌", S("text"))
    s.put(x0 + 3, y, "you", S("text b"))
    s.rput(x1 - 1, y, meta, S("muted"))
    for i, ln in enumerate(lines):
        prose(s, x0 + 3, y + 1 + i, ln)
    return y + n


def agent_head(s: Screen, x0: int, y: int, name: str, note: str = "") -> int:
    s.put(x0 + 1, y, "◆", S("muted"))
    x = s.put(x0 + 3, y, name, S("text b"))
    if note:
        s.put(x + 2, y, note, S("muted"))
    return y + 1


TOOL_ST = {"ok": ("✓", "ok b"), "run": (SPIN, "text b"), "fail": ("✗", "bad b"), "wait": ("!", "warn b"),
           "pend": ("○", "muted"), "": ("", "muted")}


def tool(s: Screen, x0: int, x1: int, y: int, opened: bool, verb: str, target: str, meta: str = "",
         status: str = "ok", verbw: int = 8, target_st: str = "text") -> int:
    """One tool row: fold glyph, verb, target, meta (right), status glyph (far right)."""
    s.put(x0, y, "▾" if opened else "▸", S("muted"))
    s.put(x0 + 2, y, verb, S("text b"))
    tx = x0 + 2 + verbw
    g, gst = TOOL_ST[status]
    xr = x1
    if g:
        s.put(x1, y, g, S(gst))
        xr = x1 - 2
    if meta:
        xm = s.rput(xr, y, meta, S("muted"))
        room = xm - 2 - tx
    else:
        room = xr - tx
    if len(target) > room:
        target = target[:max(0, room - 1)] + "…"
    prose(s, tx, y, target, target_st)
    return y + 1


def diffline(s: Screen, x0: int, x1: int, y: int, lno, sign: str, code, emph=None) -> int:
    """A diff row: line number, sign, code. code: str or [(text, style)]. The sign is always drawn,
    so the row reads without colour; color adds the add/del background across the row."""
    bg = {"+": "diff.add.bg", "-": "diff.del.bg"}.get(sign)
    if s.color and bg:
        s.fill(x0, y, x1, y, bg)
    s.rput(x0 + 4, y, str(lno) if lno != "" else "", S("faint" if s.color else "d"))
    sst = {"+": "ok b", "-": "bad b"}.get(sign, "faint")
    s.put(x0 + 6, y, sign, S(sst))
    x = x0 + 8
    if isinstance(code, str):
        code = [(code, "text" if sign else "muted")]
    for text, st in code:
        x = s.put(x, y, text, S(st))
    return y + 1


def receipt(s: Screen, x0: int, y: int, parts) -> int:
    """The line that closes a turn: └ turn N · time · tokens · cache · money · snapshot."""
    x = s.put(x0, y, "└", S("faint"))
    x += 1
    for i, (text, st) in enumerate(parts):
        if i:
            x = s.put(x, y, " · ", S("faint"))
        x = s.put(x, y, text, S(st))
    return y + 1


def notice(s: Screen, x0: int, y: int, parts) -> int:
    x = s.put(x0, y, "·", S("faint"))
    segs(s, x + 1, y, parts)
    return y + 1


# --------------------------------------------------------------------------- rail

class Rail:
    """The stats rail: sections with a label (left) and a provenance stamp (right)."""

    def __init__(self, s: Screen, x0: int, x1: int, y: int):
        self.s, self.x0, self.x1, self.y = s, x0, x1, y

    def head(self, label: str, stamp: str = "", stamp_chip: str | None = None, stamp_st: str = "muted"):
        s = self.s
        s.put(self.x0, self.y, label, S("muted b"))
        if stamp_chip:
            chip(s, self.x1, self.y, stamp_chip, right=True)
        elif stamp:
            s.rput(self.x1, self.y, stamp, S(stamp_st))
        self.y += 1

    def line(self, parts, right=None):
        if isinstance(parts, str):
            parts = [(parts, "text")]
        segs(self.s, self.x0, self.y, parts)
        if right:
            rsegs(self.s, self.x1, self.y, right)
        self.y += 1

    def meter(self, label: str, frac: float, pct: str, tail: str = "", width: int = 12, tone: str = "text",
              labelw: int = 5):
        s = self.s
        if label:
            s.put(self.x0, self.y, label, S("muted"))
            x = self.x0 + labelw
        else:
            x = self.x0
        x = bar(s, x, self.y, width, frac, tone)
        x = s.put(x + 1, self.y, pct.rjust(4), S("text b"))
        if tail:
            s.rput(self.x1, self.y, tail, S("muted"))
        self.y += 1

    def gap(self, n: int = 1):
        self.y += n


def overlay(s: Screen, x0: int, y0: int, x1: int, y1: int, title: str = "", hint: str = "", tone: str = "muted"):
    """A card drawn over the screen: rounded box, title on the top edge, key hint on the bottom edge."""
    s.box(x0, y0, x1, y1, S(tone), bg="overlay" if s.color else None)
    if title:
        s.put(x0 + 2, y0, f" {title} ", S("text b on:overlay" if s.color else "b"))
    if hint:
        s.rput(x1 - 2, y1, f" {hint} ", S("muted on:overlay" if s.color else "d"))
