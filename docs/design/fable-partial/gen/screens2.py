"""muster screens, part 2: Launch, Fleet, Money, Doctor, the approval card, the diff view, the command
palette, the route/agent switch, the resume list and help. 120x40.
All figures are illustrative: they show the layout and the labelling, not a real session."""
from __future__ import annotations

from mock import S, Screen
from parts import (CHIPS, SPIN, activity, agent_head, bar, chip, composer, diffline, footer, identity, overlay,
                   pane_rule, prose, receipt, rsegs, segs, tag, tool, topbar, user_msg)
from screens import (CLAUDE, CM, DOT, FN, H, K, RX0, RX1, SEP, TABS, TW, TY, W, chrome, hints, rail, rule_st,
                     stance_bits, turn3_head)


def title(s: Screen, left, right=None, y=1):
    segs(s, 1, y, left)
    if right:
        rsegs(s, W - 2, y, right)
    s.hline(2, 0, W - 1, "faint")


def sel(s: Screen, y: int, x0: int, x1: int, on: bool, marker_x: int | None = None):
    """A list row's selection: the ▸ marker in both tiers, plus the select background in color."""
    if on:
        if s.color:
            s.fill(x0, y, x1, y, "select")
        s.put(x0 if marker_x is None else marker_x, y, "▸", S("text b"))


def cells(s: Screen, y: int, row):
    """row: [(x, text, style)] or (x, text, style, 'r') for right-aligned at x."""
    for c in row:
        if len(c) == 4:
            s.rput(c[0], y, c[1], S(c[2]))
        else:
            s.put(c[0], y, c[1], S(c[2]))


UP, COLD, DOWN = ("●", "ok b"), ("◐", "warn b"), ("○", "bad b")


# =========================================================================== Launch

def launch(tier: str) -> Screen:
    s = Screen(W, H, tier)
    topbar(s, [(1, "claude", "work", ""), (2, "codex", "need", ""), (3, "grok", "done", "")], None)
    title(s, [("Launch", "text b"), DOT, ("pick an agent, a build and a route", "muted")],
          [("53 routes", "text"), DOT, ("33 up", "text"), DOT, ("20 offline", "muted"), DOT, ("4 withheld", "muted")])
    A0, A1, B0, B1, R0, R1 = 0, 30, 32, 60, 62, 119
    s.vline(31, 3, 27)
    s.vline(61, 3, 27)
    s.join(31, 2, 0b0100)
    s.join(61, 2, 0b0100)
    s.hline(28, 0, W - 1, "faint")
    s.join(31, 28, 0b0001)
    s.join(61, 28, 0b0001)
    cells(s, 3, [(3, "AGENT", "muted b"), (11, "VERSION", "muted b"), (B0 + 3, "BUILD", "muted b"), (R0 + 3, "ROUTE", "muted b"),
                 (91, "WINDOW", "muted b", "r"), (93, "IN / OUT PER 1M", "muted b"), (111, "BILLING", "muted b", "r")])
    # ---- agents
    agents = [("claude", "2.1.325", "✓", "ok b"), ("codex", "0.167.2", "✓", "ok b"), ("grok", "1.0.77", "✓", "ok b"),
              ("agy", "1.5.9", "✓", "ok b"), ("qwen", "0.27.1", "✓", "ok b"), ("kimi", "1.40.0", "✓", "ok b"),
              ("copilot", "0.0.400", "✓", "ok b"), ("muse", "1.4.14", "✓", "ok b"),
              ("dsh", "0.2.2-rc.1", "✗ refused", "bad b"), ("gemini", "installed", "○ off", "muted")]
    for i, (name, ver, st, sst) in enumerate(agents):
        y = 4 + i
        sel(s, y, A0, A1, i == 0, 1)
        dim = name in ("dsh", "gemini")
        s.put(3, y, name, S("muted" if dim else ("text b" if i == 0 else "text")))
        s.put(11, y, ver, S("muted"))
        s.put(22, y, st, S(sst))
    for i, ln in enumerate(["dsh is refused. Its ACP profile", "starts sessions on a banned", "route by default. muster will",
                            "not start it until the profile", "is patched. See Doctor."]):
        s.put(1, 15 + i, ln, S("muted"))
    for i, ln in enumerate(["gemini is off: the account is", "not eligible (2026-11-13)."]):
        s.put(1, 21 + i, ln, S("muted"))
    # ---- builds of the selected agent
    builds = [("standard", "tweakcc 2.9.30", True), ("max", "max lane", False), ("tor", "egress over Tor", False),
              ("lean", "slim prompt", False), ("inj-280", "multi-file tree", False)]
    for i, (name, what, on) in enumerate(builds):
        y = 4 + i
        sel(s, y, B0, B1, on, B0 + 1)
        s.put(B0 + 3, y, name, S("text b" if on else "text"))
        s.put(B0 + 13, y, what, S("muted"))
        s.put(B1 - 1, y, "✓", S("ok b"))
    for i, ln in enumerate(["Every build is the same binary", "with a different overlay and", "environment.", "",
                            "Footer patches are not used", "here. The rail replaces them."]):
        s.put(B0 + 1, 10 + i, ln, S("muted"))
    # ---- routes of the selected agent
    y = 4

    def group(name, note=""):
        nonlocal y
        s.put(R0 + 3, y, name, S("muted b"))
        if note:
            s.put(R0 + 3 + len(name) + 2, y, note, S("muted"))
        y += 1

    def route(model, window, price, kind, probe, on=False, pst="text"):
        nonlocal y
        sel(s, y, R0, R1, on, R0 + 1)
        s.put(R0 + 3, y, model, S("text b" if on else "text"))
        s.rput(91, y, window, S("muted"))
        s.put(93, y, price, S(pst))
        chip(s, 111, y, kind, right=True)
        g, gst = probe[0]
        s.put(113, y, g, S(gst))
        if len(probe) > 1:
            s.put(115, y, probe[1], S("muted"))
        y += 1

    def more(text):
        nonlocal y
        s.put(R0 + 3, y, text, S("muted"))
        y += 1

    group("Anthropic")
    route("Opus 5.5 [1M]", "1M", "on your plan", "plan", [UP], on=True, pst="muted")
    route("Opus 5.5", "200k", "on your plan", "plan", [UP], pst="muted")
    route("Sonnet 5.5 [1M]", "1M", "on your plan", "plan", [UP], pst="muted")
    route("Sonnet 5.5", "200k", "on your plan", "plan", [UP], pst="muted")
    route("Haiku 5.5", "200k", "on your plan", "plan", [UP], pst="muted")
    group("rocco")
    route("Qwen3.8-27B", "262k", "$0", "gpu", [COLD, "cold"], pst="muted")
    route("GLM-5.3 Flash", "524k", "$0", "gpu", [UP], pst="muted")
    route("Kimi-Dev-72B", "131k", "$0", "gpu", [UP], pst="muted")
    more("… 21 more on rocco")
    group("this Mac")
    route("Qwen3.8-27B Q4", "131k", "$0", "mac", [UP], pst="muted")
    more("… 5 more on this Mac")
    group("NEAR AI")
    route("Qwen3.8-27B", "262k", "$0.20 / $0.80", "metered", [UP])
    group("abliteration.ai")
    route("GLM-5.3 large", "200k", "$5 / $5", "metered", [UP])
    route("GLM-5.3 base", "200k", "$2 / $2", "metered", [UP])
    group("Ollama cloud")
    route("GLM-5.2", "128k", "$1.40 / $4.40", "metered", [UP])
    route("Kimi K2.6", "256k", "no price set", "unpriced", [UP], pst="bad")
    group("Ollama on this Mac", "20 routes offline · not listed")
    assert y <= 28, y
    # ---- preflight for the selection
    x = segs(s, 1, 29, [("PREFLIGHT", "muted b"), ("  Claude Code 2.1.325", "text b"), DOT, ("standard", "muted"), DOT,
                        ("Opus 5.5 [1M]", "text"), DOT, ("Anthropic", "muted")])
    chip(s, x + 2, 29, "plan")
    pre = [("✓", "ok b", "binary", [("~/.local/bin/claude → versions/2.1.325", "text"), DOT, ("stdout clean", "text")]),
           ("✓", "ok b", "patch", [("tweakcc 2.9.30 applied", "text"), DOT, ("agent-patcher reports no drift", "text")]),
           ("✓", "ok b", "route", [("Anthropic answered 0.3 s ago", "text"), DOT, ("5h 5%", "text"), DOT, ("week 6%", "text")]),
           ("✓", "ok b", "undo", [("git work tree", "text"), DOT, ("a snapshot before every turn", "text")]),
           ("▲", "warn b", "stance", [("bypass", "warn b"), (": the agent runs tools without asking", "text"), DOT,
                                     ("shift+tab", "text b"), (" changes it", "muted")])]
    for i, (g, gst, label, parts) in enumerate(pre):
        s.put(2, 30 + i, g, S(gst))
        s.put(4, 30 + i, label, S("muted"))
        segs(s, 13, 30 + i, parts)
    segs(s, 2, 35, [("  last here", "muted"), ("  claude · standard · Opus 5.5 [1M]", "text"), DOT, ("2 h ago", "muted"), DOT,
                    ("space", "text b"), (" launches it again", "muted")])
    segs(s, 2, 36, [("  routes", "muted"), ("     grok kimi qwen dsh are ", "text"), ("STALE", "warn b"),
                    (" (57 managed, 55 expected)", "muted"), DOT, ("s", "text b"), (" runs rocco-agents sync", "muted")])
    s.hline(38, 0, W - 1, "faint")
    footer(s, "bypass", "launch", [("enter", "launch"), ("space", "last"), ("←→", "column"), ("/", "filter"), ("s", "sync"),
                                   ("w", "worktree"), ("1-9", "pins")])
    return s


# =========================================================================== Fleet

def fleet(tier: str) -> Screen:
    s = Screen(W, H, tier)
    tabs = [(1, "claude", "work", ""), (2, "codex", "need", ""), (3, "grok", "done", "$")]
    topbar(s, tabs, None, view_active="fleet", plus=True)
    title(s, [("Fleet", "text b"), DOT, ("3 live sessions", "text"), DOT, ("10 agents", "text")],
          [("meter ", "muted"), ("●", "ok b"), (" 4104 ", "muted"), ("●", "ok b"), (" 4110", "muted"), DOT, ("hub ", "muted"),
           ("●", "ok b"), (" 8185", "muted"), DOT, ("rocco ", "muted"), ("●", "ok b"), DOT, ("ollama ", "muted"), ("○", "bad b"),
           (" down", "muted")])
    cells(s, 3, [(1, "LIVE", "muted b"), (W - 2, "needs you first, then working, done, idle", "muted", "r")])
    live = [
        (2, "codex", [("!", "warn b"), (" needs you", "warn b"), (" 0:42", "text")],
         "Codex 0.167.2 · default · gpt-6-astra · high · OpenAI", "plan", 0.75,
         [("75%", "text b"), (" 196k/258k", "text"), DOT, ("cache ", "muted"), ("HOT", "ok b"), (" 99%", "text"), DOT,
          ("in ", "muted"), ("2.1k", "text"), (" out ", "muted"), ("310", "text"), DOT, ("$0", "text b"), DOT,
          ("~$1.20", "text i"), (" est.", "muted i"), DOT, ("5h ", "muted"), ("34%", "text")], True),
        (1, "claude", [(SPIN, "text b"), (" streaming", "text b"), (" 0:41", "text")],
         "Claude Code 2.1.325 · standard · Opus 5.5 [1M] · Anthropic", "plan", 0.21,
         [("21%", "text b"), (" 214k/1M", "text"), DOT, ("cache ", "muted"), ("HOT", "ok b"), (" 98%", "text"), DOT,
          ("in ", "muted"), ("4.2k", "text"), (" out ", "muted"), ("1.5k", "text"), DOT, ("38 tok/s", "text"), DOT,
          ("$0", "text b"), DOT, ("~$3.10", "text i"), (" est.", "muted i"), DOT, ("5h ", "muted"), ("5%", "text")], False),
        (3, "grok", [("✓", "ok b"), (" done", "text b"), (" 2 m ago", "muted")],
         "Grok 1.0.77 · default · GLM-5.3 large · abliteration.ai", "metered", 0.01,
         [("1%", "text b"), (" 2.8k/200k", "text"), DOT, ("cache ", "muted"), ("n/a", "muted b"), DOT, ("in ", "muted"),
          ("2.1k", "text"), (" out ", "muted"), ("640", "text"), DOT, ("$0.014", "text b"), (" charged", "muted"), DOT,
          ("cap ", "muted"), ("$4.63", "text"), (" left", "muted")], False),
    ]
    y = 4
    for n, name, state, ident, kind, frac, stats, on in live:
        if on and s.color:
            s.fill(0, y, W - 1, y + 1, "select")
        if on:
            s.put(1, y, "▸", S("text b"))
        s.put(3, y, f"{n} {name}", S("text b"))
        segs(s, 13, y, state)
        s.put(33, y, ident, S("text"))
        chip(s, W - 2, y, kind, right=True)
        x = s.put(13, y + 1, "ctx ", S("muted"))
        x = bar(s, x, y + 1, 10, frac, "warn" if frac >= 0.8 else "text")
        segs(s, x + 1, y + 1, stats)
        y += 2
    # peek
    overlay_y = 11
    s.box(1, overlay_y, 118, overlay_y + 5, S("warn" if s.color else ""), bg=None)
    segs(s, 3, overlay_y, [(" peek", "muted"), DOT, ("2 codex", "text b"), (" ", "text")])
    segs(s, 3, overlay_y + 1, [("!", "warn b"), (" codex asks to run a command", "text b"), DOT, ("ask stance", "muted"), DOT,
                               ("in ~/Projects/muster", "muted")])
    s.put(5, overlay_y + 2, "git stash -u && cargo test", S("text on:code" if s.color else "text"))
    segs(s, 3, overlay_y + 3, [("muster's read: ", "muted"), ("changes the work tree", "text"), DOT, ("covered by undo", "text"),
                               DOT, ("does not reach the network", "text")])
    segs(s, 3, overlay_y + 4, [("before it: ", "muted"), ("\"I'd run the tests in a clean tree to be sure.\"", "muted i")])
    segs(s, 3, overlay_y + 5, [(" ", "text")] + hints(("y", "allow once"), ("a", "always"), ("n", "reject"), ("d", "never"),
                                                       ("enter", "open the session")) + [(" ", "text")])
    # agents
    s.put(1, 18, "AGENTS", S("muted b"))
    s.rput(W - 2, 18, "tokens and charges: today · sessions: 7 days", S("muted"))
    X = dict(agent=1, ver=10, build=22, driver=38, route=56, sess=86, tok=96, chg=106, win=109)
    cells(s, 19, [(X["agent"], "AGENT", "muted b"), (X["ver"], "VERSION", "muted b"), (X["build"], "BUILD", "muted b"),
                  (X["driver"], "DRIVER", "muted b"), (X["route"], "LAST ROUTE", "muted b"), (X["sess"], "SESSIONS", "muted b", "r"),
                  (X["tok"], "TOKENS", "muted b", "r"), (X["chg"], "CHARGED", "muted b", "r"), (X["win"], "WINDOW", "muted b")])
    rows = [
        ("claude", "2.1.325", "tweakcc 2.9.30", "claude-stream", "Opus 5.5 [1M]", "4,665", "12.4M", "$0", "5h 5%"),
        ("codex", "0.167.2", "source build", "codex-app-server", "gpt-6-astra · high", "139", "3.1M", "$0", "5h 34%"),
        ("grok", "1.0.77", "stock", "acp", "GLM-5.3 large", "130", "n/a", "$0.80", "no window"),
        ("agy", "1.5.9", "stock", "acp", "Gemini 4 Carbon", "500", "n/a", "$0", "in 2 h 10 m"),
        ("qwen", "0.27.1", "stock", "acp", "Qwen3.8-27B · rocco", "6", "0.2M", "$0", "no window"),
        ("kimi", "1.40.0", "stock", "acp", "kimi-code/k3", "3", "0.1M", "$0", "no window"),
        ("copilot", "0.0.400", "stock", "acp", "its own", "3", "n/a", "$0", "n/a"),
        ("muse", "1.4.14", "stock", "acp", "its own", "0", "0", "$0", "n/a"),
    ]
    y = 20
    for a, v, b, d, r, se, t, c, wn in rows:
        cells(s, y, [(X["agent"], a, "text b"), (X["ver"], v, "muted"), (X["build"], b, "text"), (X["driver"], d, "muted"),
                     (X["route"], r, "text"), (X["sess"], se, "text", "r"), (X["tok"], t, "muted" if t == "n/a" else "text", "r"),
                     (X["chg"], c, "text b" if c != "$0" else "muted", "r"), (X["win"], wn, "muted" if wn in ("n/a", "no window") else "text")])
        y += 1
    cells(s, y, [(X["agent"], "dsh", "muted b"), (X["ver"], "0.2.2-rc.1", "muted"), (X["build"], "web profile", "muted"),
                 (X["driver"], "acp", "muted")])
    segs(s, X["route"], y, [("✗", "bad b"), (" refused: its ACP profile defaults to a banned route", "text")])
    y += 1
    cells(s, y, [(X["agent"], "gemini", "muted b"), (X["ver"], "installed", "muted"), (X["build"], "stock", "muted"),
                 (X["driver"], "acp", "muted")])
    segs(s, X["route"], y, [("○", "muted"), (" off: account not eligible (2026-11-13, not re-tested)", "muted")])
    y += 2
    segs(s, 1, y, [("routes   ", "muted"), ("53 listed", "text"), DOT, ("33 up", "text"), DOT, ("20 offline", "text"), DOT,
                   ("4 withheld by the denylist", "text"), DOT, ("grok kimi qwen dsh ", "text"), ("STALE", "warn b"), DOT,
                   ("s", "text b"), (" sync", "muted")])
    segs(s, 1, y + 1, [("ledgers  ", "muted"), ("meter 6,613 rows", "text"), DOT, ("hub 41 rows", "text"), DOT,
                       ("last row 12:44:09", "text"), DOT, ("n/a", "muted b"),
                       (" means the agent keeps no token log and ran outside muster", "muted")])
    s.hline(38, 0, W - 1, "faint")
    footer(s, "ask", "fleet", [("enter", "open"), ("y a n d", "answer"), ("↑↓", "row"), ("x", "stop"), ("s", "sync"),
                               ("r", "refresh"), ("/", "filter")])
    return s


# =========================================================================== Money

def money(tier: str) -> Screen:
    s = Screen(W, H, tier)
    tabs = [(1, "claude", "work", ""), (2, "codex", "need", ""), (3, "grok", "done", "$")]
    topbar(s, tabs, None, view_active="money")
    x = segs(s, 1, 1, [("Money", "text b"), ("   ", "text")])
    for i, (lab, on) in enumerate((("today", True), ("7 days", False), ("30 days", False))):
        body = (f"[{lab}]" if not s.color else f" {lab} ") if on else f" {lab} "
        x = s.put(x, 1, body, S("text b on:select") if (on and s.color) else S("text b" if on else "muted"))
    rsegs(s, W - 2, 1, [("verify ", "muted"), ("✓", "ok b"), (" 12:40", "text"), DOT,
                        ("totals equal quota report and dsh-hub spend", "muted")])
    s.hline(2, 0, W - 1, "faint")
    X = dict(chip=1, where=15, what=33, a=64, b=76, c=88, src=92)
    # charged
    cells(s, 3, [(1, "CHARGED", "muted b"), (9, "from the ledgers, never computed", "muted"), (X["a"], "TODAY", "muted b", "r"),
                 (X["b"], "7 DAYS", "muted b", "r"), (X["c"], "CALLS 7d", "muted b", "r"), (X["src"], "SOURCE", "muted b")])
    rows = [("metered", "abliteration.ai", "GLM-5.3 large, base", "$0.80", "$6.12", "214", "meter ledger"),
            ("metered", "NEAR AI", "Qwen3.8-27B", "$0.00", "$1.37", "31", "meter ledger"),
            ("metered", "Ollama cloud", "GLM-5.2", "$0.00", "$0.21", "12", "hub ledger")]
    y = 4
    for kind, where, what, a, b, c, src in rows:
        chip(s, X["chip"], y, kind)
        cells(s, y, [(X["where"], where, "text"), (X["what"], what, "muted"), (X["a"], a, "text b" if a != "$0.00" else "muted", "r"),
                     (X["b"], b, "text", "r"), (X["c"], c, "muted", "r"), (X["src"], src, "muted")])
        y += 1
    chip(s, X["chip"], y, "unpriced")
    cells(s, y, [(X["where"], "Ollama cloud", "text"), (X["what"], "Kimi K2.6", "muted"), (X["a"], "?", "bad b", "r"),
                 (X["b"], "?", "bad b", "r"), (X["c"], "41", "muted", "r"), (X["src"], "billed, no price: cannot be counted", "bad")])
    y += 1
    cells(s, y, [(X["chip"] + 1, "retired route", "muted"), (X["what"], "old rows of a route that is no longer offered", "muted"),
                 (X["a"], "$0.00", "muted", "r"), (X["b"], "$0.52", "text", "r"), (X["c"], "96", "muted", "r"), (X["src"], "meter ledger", "muted")])
    y += 1
    s.hline(y, X["a"] - 8, X["b"], "faint")
    y += 1
    cells(s, y, [(X["chip"] + 1, "total charged", "text b"), (X["a"], "$0.80", "text b", "r"), (X["b"], "$8.22", "text b", "r"),
                 (X["src"], "+ ? for 41 unpriced calls", "bad")])
    # api value
    y += 2
    cells(s, y, [(1, "API VALUE", "muted b"), (11, "est.", "muted i"), (16, "what plan and local sessions would cost per token", "muted"),
                 (X["a"] + 12, "TODAY", "muted b", "r"), (X["b"] + 12, "7 DAYS", "muted b", "r"), (X["src"] + 6, "SOURCE", "muted b")])
    y += 1
    api = [("plan", "Anthropic", "claude, dsh", "~$31.20", "~$214", "tokens × price table"),
           ("plan", "OpenAI", "codex", "~$9.10", "~$61", "tokens × price table"),
           ("plan", "xAI", "grok", "n/a", "n/a", "the agent keeps no token log"),
           ("plan", "Google", "agy", "n/a", "n/a", "the agent keeps no token log"),
           ("gpu", "rocco", "qwen, claude", "$0", "$0", "your GPU server, never billed"),
           ("mac", "this Mac", "qwen", "$0", "$0", "runs here, never billed")]
    for kind, where, what, a, b, src in api:
        chip(s, X["chip"], y, kind)
        est = a.startswith("~")
        cells(s, y, [(X["where"], where, "text"), (X["what"], what, "muted"), (X["a"] + 12, a, "text i" if est else "muted", "r"),
                     (X["b"] + 12, b, "text i" if est else "muted", "r"), (X["src"] + 6, src, "muted")])
        y += 1
    # caps, balances, windows
    y += 1
    s.put(1, y, "CAPS", S("muted b"))
    s.rput(W - 2, y, "set with rocco-meter and dsh-hub, shown here", S("muted"))
    y += 1
    for where, cap, frac, spent, pct, note in (("abliteration.ai", "daily $5.00", 0.16, "$0.80", "16%", "6 days of runway at this week's pace"),
                                               ("NEAR AI", "daily $2.00", 0.0, "$0.00", "0%", "no call today")):
        cells(s, y, [(2, where, "text"), (19, cap, "muted")])
        x = bar(s, 33, y, 24, frac, "accent")
        cells(s, y, [(64, spent, "text b", "r"), (70, pct, "text", "r"), (73, note, "muted")])
        y += 1
    y += 1
    s.put(1, y, "BALANCES", S("muted b"))
    s.rput(W - 2, y, "read from the provider, with the age of the reading", S("muted"))
    y += 1
    for where, amt, age, g, gst, note in (("abliteration.ai", "$27.40", "read 2 m ago", "●", "ok b", "prepaid"),
                                          ("NEAR AI", "$4.10", "read 30 h ago", "○", "bad b", "stale: not connected")):
        cells(s, y, [(2, where, "text"), (33, amt, "text b"), (45, age, "muted"), (64, g, gst), (66, note, "muted" if g == "●" else "bad")])
        y += 1
    y += 1
    s.put(1, y, "PLAN WINDOWS", S("muted b"))
    y += 1
    for who, a, fa, pa, ra, b, fb, pb, rb, src in (("Claude", "5h", 0.05, "5%", "to 14:10", "week", 0.06, "6%", "to Mon", "hub · 12 s"),
                                                   ("Codex", "5h", 0.34, "34%", "to 15:20", "week", 0.12, "12%", "to Thu", "stream · 3 m"),
                                                   ("agy", "quota", None, "", "resets in 2 h 10 m", "", None, "", "", "status · 9 m")):
        s.put(2, y, who, S("text"))
        if fa is None:
            cells(s, y, [(19, a, "muted"), (25, ra, "text"), (W - 2, src, "muted", "r")])
        else:
            cells(s, y, [(19, a, "muted")])
            bar(s, 25, y, 12, fa, "accent")
            cells(s, y, [(42, pa, "text b", "r"), (44, ra, "muted"), (58, b, "muted")])
            bar(s, 64, y, 12, fb, "accent")
            cells(s, y, [(81, pb, "text b", "r"), (83, rb, "muted"), (W - 2, src, "muted", "r")])
        y += 1
    assert y <= 38, y
    s.hline(38, 0, W - 1, "faint")
    footer(s, "bypass", "money", [("tab", "range"), ("v", "verify"), ("a", "by agent"), ("p", "by project"), ("e", "export"),
                                  ("r", "refresh")])
    return s


# =========================================================================== Doctor / Probe

def doctor(tier: str) -> Screen:
    s = Screen(W, H, tier)
    topbar(s, TABS, None, view_active="doctor")
    title(s, [("Doctor", "text b"), DOT, ("10 agents", "text"), DOT, ("8 ready", "text"), DOT, ("1 refused", "bad b"), DOT,
              ("1 off", "muted")],
          [("probed 12:38", "muted"), DOT, ("no prompt is ever sent", "muted")])
    X = dict(a=3, bin=12, ver=45, drv=57, hs=75, out=88, patch=96, routes=108)
    cells(s, 3, [(X["a"], "AGENT", "muted b"), (X["bin"], "BINARY", "muted b"), (X["ver"], "VERSION", "muted b"), (X["drv"], "DRIVER", "muted b"),
                 (X["hs"], "HANDSHAKE", "muted b"), (X["out"], "STDOUT", "muted b"), (X["patch"], "PATCH", "muted b"), (X["routes"], "ROUTES", "muted b")])
    rows = [
        ("claude", "~/.local/bin/claude · zsh launcher", "2.1.325", "claude-stream", ("✓", "ok b", "0.41 s"), "clean", ("✓", "ok b", "tweakcc"), ("✓", "ok b", "5 + 53")),
        ("codex", "…/cxstatusline/current/bin/codex", "0.167.2", "codex-app-server", ("✓", "ok b", "0.22 s"), "clean", ("✓", "ok b", "source"), ("✓", "ok b", "1 + 53")),
        ("grok", "~/.grok/bin/grok", "1.0.77", "acp", ("✓", "ok b", "0.35 s"), "clean", ("✓", "ok b", "stock"), ("!", "warn b", "STALE")),
        ("agy", "/opt/homebrew/bin/agy", "1.5.9", "acp", ("✓", "ok b", "0.50 s"), "clean", ("✓", "ok b", "stock"), ("✓", "ok b", "22")),
        ("qwen", "/opt/homebrew/bin/qwen", "0.27.1", "acp", ("✓", "ok b", "0.61 s"), "clean", ("✓", "ok b", "stock"), ("!", "warn b", "STALE")),
        ("kimi", "~/.kimi-code/bin/kimi", "1.40.0", "acp", ("✓", "ok b", "0.44 s"), "clean", ("✓", "ok b", "stock"), ("!", "warn b", "STALE")),
        ("copilot", "~/.local/bin/copilot", "0.0.400", "acp", ("✓", "ok b", "0.72 s"), "clean", ("✓", "ok b", "stock"), ("✓", "ok b", "its own")),
        ("muse", "~/.local/bin/muse", "1.4.14", "acp", ("✓", "ok b", "0.38 s"), "clean", ("✓", "ok b", "stock"), ("✓", "ok b", "its own")),
    ]
    y = 4
    for i, (a, b, v, d, hs, out, patch, routes) in enumerate(rows):
        sel(s, y, 0, W - 1, i == 0, 1)
        cells(s, y, [(X["a"], a, "text b"), (X["bin"], b, "text"), (X["ver"], v, "muted"), (X["drv"], d, "muted"), (X["out"], out, "text")])
        for key, (g, gst, word) in (("hs", hs), ("patch", patch), ("routes", routes)):
            s.put(X[key], y, g, S(gst))
            s.put(X[key] + 2, y, word, S("text"))
        y += 1
    cells(s, y, [(X["a"], "dsh", "muted b"), (X["bin"], "/opt/homebrew/bin/dsh", "muted"), (X["ver"], "0.2.2-rc.1", "muted"), (X["drv"], "acp", "muted")])
    segs(s, X["hs"], y, [("✗", "bad b"), (" refused before start: banned default route", "text")])
    y += 1
    cells(s, y, [(X["a"], "gemini", "muted b"), (X["bin"], "/opt/homebrew/bin/gemini", "muted"), (X["ver"], "installed", "muted"), (X["drv"], "acp", "muted")])
    segs(s, X["hs"], y, [("○", "muted"), (" not probed: account not eligible", "muted")])
    y += 1
    s.hline(y, 0, W - 1, "faint")
    s.vline(72, y + 1, 36)
    s.join(72, y, 0b0100)
    y0 = y + 1
    # capability sheet
    segs(s, 1, y0, [("CAPABILITIES", "muted b"), DOT, ("claude", "text b"), DOT, ("from the handshake", "muted")])
    caps = [("protocol", [("stream-json", "text"), DOT, ("init event in 0.41 s", "text")]),
            ("sessions", [("resume ", "text"), ("✓", "ok b"), DOT, ("fork ", "text"), ("✓", "ok b"), DOT, ("own session id ", "text"), ("✓", "ok b")]),
            ("usage", [("per message ", "text"), ("✓", "ok b"), DOT, ("turn totals ", "text"), ("✓", "ok b"), DOT, ("window size ", "text"), ("✓", "ok b")]),
            ("text", [("partial chunks ", "text"), ("✓", "ok b"), DOT, ("thinking ", "text"), ("✓", "ok b"), DOT, ("subagent text ", "text"), ("✓", "ok b")]),
            ("permissions", [("host answers prompts ", "text"), ("✓", "ok b"), DOT, ("6 modes", "text")]),
            ("steer", [("input is read while a turn runs ", "text"), ("✓", "ok b")]),
            ("rate limits", [("in the stream ", "text"), ("✗", "bad b"), DOT, ("from the hub instead", "muted")]),
            ("stdout", [("clean", "text"), DOT, ("0 bytes before the first frame", "text")]),
            ("model", [("reports ", "muted"), ("claude-opus-5-5", "text"), (" = asked ", "muted"), ("✓", "ok b")]),
            ("launcher", [("rocco-agents exec ", "text"), ("✓", "ok b"), DOT, ("status on fd 3 ", "text"), ("✓", "ok b")])]
    for i, (k, parts) in enumerate(caps):
        s.put(2, y0 + 1 + i, k, S("muted"))
        segs(s, 15, y0 + 1 + i, parts)
    # terminal + muster
    segs(s, 74, y0, [("THIS TERMINAL", "muted b")])
    term = [("colour", "truecolor · dark background"), ("keys", "kitty protocol · shift+enter ✓"), ("glyphs", "unicode · every glyph 1 cell"),
            ("output", "synchronized updates ✓"), ("size", "120 × 40")]
    for i, (k, v) in enumerate(term):
        s.put(75, y0 + 1 + i, k, S("muted"))
        s.put(84, y0 + 1 + i, v, S("text"))
    segs(s, 74, y0 + 7, [("Muster", "muted b")])
    au = [("state", "~/.muster · 0700 ✓"), ("policy", "0600 ✓ · denylist loaded ✓"), ("listeners", "none ✓"),
          ("children", "3, each in its own group ✓")]
    for i, (k, v) in enumerate(au):
        s.put(75, y0 + 8 + i, k, S("muted"))
        s.put(86, y0 + 8 + i, v, S("text"))
    yb = 37
    segs(s, 1, yb, [("SERVICES", "muted b"), ("  meter ", "muted"), ("●", "ok b"), (" 127.0.0.1:4104 ", "text"), ("●", "ok b"), (" :4110", "text"), DOT,
                    ("hub ", "muted"), ("●", "ok b"), (" :8185", "text"), DOT, ("rocco ", "muted"), ("●", "ok b"), (" 24 routes", "text"), DOT,
                    ("ollama ", "muted"), ("○", "bad b"), (" :11434 refused", "text")])
    s.hline(36, 0, W - 1, "faint")
    s.join(72, 36, 0b0001)
    s.hline(38, 0, W - 1, "faint")
    footer(s, "bypass", "doctor", [("p", "probe this agent"), ("P", "probe all"), ("↑↓", "agent"), ("enter", "full sheet"),
                                   ("s", "sync routes"), ("e", "export")])
    return s


# =========================================================================== Approval card over a session

CODEX = ("Codex 0.167.2", "default", "gpt-6-astra · high", "OpenAI")


def approval(tier: str) -> Screen:
    s = Screen(W, H, tier)
    chrome(s, CODEX, stance="ask", active=1, clock=("turn 2", "23 m"))
    y = 4
    y = user_msg(s, 0, TW - 1, y, ["Review what claude changes in this worktree, file by file."], "turn 2 · 12:39")
    y += 1
    y = agent_head(s, 0, y, "codex")
    y = tool(s, 3, 81, y, False, "run", "git diff --stat", "0.1 s · exit 0", "ok")
    y = tool(s, 3, 81, y, False, "read", "crates/muster/src/main.rs", "217 lines", "ok")
    y += 1
    for ln in ["`main.rs`: the flag parses and `json` is passed down. `Agents { json }` is matched",
               "before `Routes`, so `muster agents --json routes` is an error, which is right.",
               "I'd run the tests in a clean tree to be sure nothing depends on untracked files."]:
        prose(s, 3, y, ln)
        y += 1
    y += 1
    y = tool(s, 3, 81, y, False, "run", "git stash -u && cargo test", "waiting for you", "wait")
    rail(s, ctx=(0.75, "196k", "258k", "compacts at 90%"), cache="codex", turn="codex", money="plan", windows="codex",
         changes=("0 files", "+0", "−0", "0 files", "+0", "−0"), plan=False)
    # the card: anchored to the composer rule, as wide as the transcript, never over the rail
    x0, x1, y0, y1 = 1, 81, 20, 33
    s.box(x0, y0, x1, y1, S("warn" if s.color else ""), bg="overlay" if s.color else None)
    bgs = " on:overlay" if s.color else ""
    segs(s, x0 + 2, y0, [(" ", "text" + bgs), ("!", "warn b" + bgs), (" codex asks to run a command ", "text b" + bgs)])
    rsegs(s, x1 - 2, y0, [(" 2 codex · turn 2 ", "muted" + bgs)])
    if s.color:
        s.fill(x0 + 2, y0 + 2, x1 - 2, y0 + 2, "code")
    s.put(x0 + 3, y0 + 2, "git stash -u && cargo test", S("text b"))
    segs(s, x0 + 3, y0 + 3, [("in ", "muted"), ("~/Projects/muster", "text"), DOT, ("asked because ", "muted"), ("the stance is ask", "text")])
    segs(s, x0 + 3, y0 + 4, [("muster's read: ", "muted"), ("changes the work tree", "text"), DOT, ("covered by undo", "ok"), DOT,
                             ("does not reach the network", "text")])
    opts = [("y", "Allow once", "", True), ("a", "Always allow", "git stash * and cargo test in this folder", False),
            ("n", "Reject once", "", False), ("d", "Always reject", "the same rule", False),
            ("t", "Reject and tell codex why", "your text goes back as the reason", False)]
    for i, (k, lab, note, on) in enumerate(opts):
        yy = y0 + 6 + i
        if on and s.color:
            s.fill(x0 + 2, yy, x1 - 2, yy, "select")
        if on:
            s.put(x0 + 3, yy, "▸", S("text b"))
        s.put(x0 + 5, yy, k, S("text b"))
        s.put(x0 + 8, yy, lab, S("text b" if on else "text"))
        if note:
            s.put(x0 + 36, yy, note, S("muted"))
    rsegs(s, x1 - 3, y0 + 7, K("e", "edit the rule"))
    segs(s, x0 + 2, y1, [(" ", "text" + bgs)] + [(t, st + bgs) for t, st in hints(("esc", "read the transcript, it never answers"),
                                                                                ("^C", "stop the turn"))] + [(" ", "text" + bgs)])
    activity(s, 34, [("!", "warn b"), (" needs you", "warn b"), DOT, ("0:42", "text"), DOT, ("the turn is paused", "muted")],
             [("to ", "muted"), ("2 codex", "text b")])
    s.join(SEP, 34, 0b0001)
    composer(s, 35, [], placeholder="A card is waiting. Answer it with y, a, n, d or t.", cursor=False)
    footer(s, "ask", "card", [("y", "allow once"), ("a", "always"), ("n", "reject"), ("d", "never"), ("t", "tell why"),
                              ("e", "edit rule")])
    return s


# =========================================================================== Diff view

def diffview(tier: str) -> Screen:
    s = Screen(W, H, tier)
    topbar(s, TABS, 0)
    x = segs(s, 1, 1, [("Changes", "text b"), DOT, ("1 claude", "text"), ("   ", "text")])
    for lab, on in (("turn 3", True), ("since turn 1", False), ("session", False), ("against HEAD", False)):
        body = (f"[{lab}]" if not s.color else f" {lab} ") if on else f" {lab} "
        x = s.put(x, 1, body, S("text b on:select") if (on and s.color) else S("text b" if on else "muted"))
    rsegs(s, W - 2, 1, [("snapshot ", "muted"), ("4f2a91c", "text"), (" → ", "muted"), ("9be03d7", "text"), DOT, ("2 files", "text"), DOT,
                        ("+26", "ok b"), (" ", "text"), ("−1", "bad b")])
    s.hline(2, 0, W - 1, "faint")
    s.vline(36, 3, 37)
    s.join(36, 2, 0b0100)
    # left: files of the scope, then the turns
    s.put(1, 3, "FILES", S("muted b"))
    files = [("M", "crates/muster/src/main.rs", "+5", "−1", True), ("A", "crates/muster/tests/agents_json.rs", "+21", "", False)]
    for i, (st, path, a, d, on) in enumerate(files):
        y = 4 + i
        sel(s, y, 0, 35, on, 1)
        s.put(3, y, st, S("ok b" if st == "A" else "warn b"))
        p = path if len(path) <= 21 else "…" + path[-20:]
        s.put(5, y, p, S("text b" if on else "text"))
        x = s.rput(34, y, d, S("bad b")) if d else 35
        s.rput(x - 2 if d else 34, y, a, S("ok b"))
    s.put(1, 8, "TURNS", S("muted b"))
    turns = [("3", "add the --json flag", "+26", "−1", True), ("2", "routes table", "+41", "−9", False), ("1", "scaffold the CLI", "+21", "−2", False)]
    for i, (n, what, a, d, on) in enumerate(turns):
        y = 9 + i
        if on:
            s.put(1, y, "•", S("text b"))
        s.put(3, y, n, S("text b" if on else "muted"))
        s.put(5, y, what, S("text" if on else "muted"))
        x = s.rput(34, y, d, S("bad b"))
        s.rput(x - 2, y, a, S("ok b"))
    for i, ln in enumerate(["This is what changed on disk", "between two snapshots. It", "includes edits a shell command", "made, not",
                            "only the agent's edit calls."]):
        pass
    notes = ["What changed on disk between", "the two snapshots. Edits made", "by shell commands are here", "too, not only edit calls.", "",
             "Not covered: files outside", "the work tree, ignored files,", "submodules."]
    for i, ln in enumerate(notes):
        s.put(1, 14 + i, ln, S("muted"))
    # right: the diff of the selected file
    a, b = 38, 118
    segs(s, a, 3, [("crates/muster/src/main.rs", "text b"), DOT, ("modified", "muted"), DOT, ("1 hunk", "muted")])
    s.put(a, 4, "@@ -36,8 +36,12 @@ use clap::{Parser, Subcommand};", S("muted" if not s.color else "accent"))
    y = 5

    def dl(old, new, sign, code):
        nonlocal y
        bg = {"+": "diff.add.bg", "-": "diff.del.bg"}.get(sign)
        if s.color and bg:
            s.fill(a, y, b, y, bg)
        s.rput(a + 3, y, str(old) if old else "", S("faint" if s.color else "d"))
        s.rput(a + 8, y, str(new) if new else "", S("faint" if s.color else "d"))
        s.put(a + 10, y, sign, S({"+": "ok b", "-": "bad b"}.get(sign, "faint")))
        x = a + 12
        if isinstance(code, str):
            code = [(code, "text" if sign else "muted")]
        for t, st in code:
            x = s.put(x, y, t, S(st))
        y += 1

    dl(36, 36, "", "#[derive(Parser)]")
    dl(37, 37, "", "struct Cli { #[command(subcommand)] cmd: Cmd }")
    dl(38, 38, "", "#[derive(Subcommand)]")
    dl(39, 39, "", "enum Cmd {")
    dl(40, "", "-", [("    ", "text"), ("Agents", "text u" if not s.color else "text on:diff.del.emph"), (",", "text")])
    dl("", 40, "+", [("    ", "text"), ("/// List agents. --json prints one object per agent.", CM)])
    dl("", 41, "+", [("    ", "text"), ("Agents {", "text u" if not s.color else "text on:diff.add.emph")])
    dl("", 42, "+", [("        #[", "text"), ("arg", FN), ("(long)]", "text")])
    dl("", 43, "+", [("        json: ", "text"), ("bool", TY), (",", "text")])
    dl("", 44, "+", [("    },", "text")])
    dl(41, 45, "", "    Routes,")
    dl(42, 46, "", "    Doctor,")
    dl(43, 47, "", "    Probe { agent: Option<String> },")
    y += 1
    segs(s, a, y, [("crates/muster/tests/agents_json.rs", "text b"), DOT, ("new file", "muted"), DOT, ("21 lines", "muted")])
    y += 1
    s.put(a, y, "@@ -0,0 +1,21 @@", S("muted" if not s.color else "accent"))
    y += 1
    new = [[("use ", "syn.kw"), ("std::process::Command;", "text")], [("", "text")],
           [("#[", "text"), ("test", FN), ("]", "text")],
           [("fn ", "syn.kw"), ("agents_json_lists_ten", FN), ("() {", "text")],
           [("    let ", "syn.kw"), ("out = Command::new(env!(", "text"), ("\"CARGO_BIN_EXE_muster\"", "syn.str"), ("))", "text")],
           [("        .args([", "text"), ("\"agents\"", "syn.str"), (", ", "text"), ("\"--json\"", "syn.str"), ("]).output().unwrap();", "text")],
           [("    let ", "syn.kw"), ("v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();", "text")],
           [("    assert_eq!(v.as_array().unwrap().len(), ", "text"), ("10", "syn.num"), (");", "text")],
           [("}", "text")]]
    for i, code in enumerate(new):
        dl("", i + 1, "+", code)
    s.put(a, y, "… 12 more lines · J next hunk", S("muted"))
    s.hline(38, 0, W - 1, "faint")
    s.join(36, 38, 0b0001)
    footer(s, "bypass", "browse", [("j k", "file"), ("J K", "hunk"), ("tab", "scope"), ("u", "undo turn 3"), ("r", "revert file"),
                                   ("y", "copy"), ("esc", "close")])
    return s


# =========================================================================== overlays over the session

def _session_behind(tier: str) -> Screen:
    from screens import session
    return session(tier, "idle")


def palette(tier: str) -> Screen:
    s = _session_behind(tier)
    x0, x1, y0, y1 = 20, 99, 6, 24
    overlay(s, x0, y0, x1, y1, "palette", "> actions · @ sessions · / agent commands · : routes")
    bgs = " on:overlay" if s.color else ""
    s.put(x0 + 2, y0 + 1, "›", S("text b"))
    x = s.put(x0 + 4, y0 + 1, "rou", S("text"))
    s.put(x, y0 + 1, "▍", S("text"))
    s.rput(x1 - 2, y0 + 1, "7 of 212", S("muted"))
    s.hline(y0 + 2, x0 + 1, x1 - 1, S("faint"))
    s.join(x0, y0 + 2, 0b0010, S("muted"))
    s.join(x1, y0 + 2, 0b1000, S("muted"))
    rows = [("action", "Switch route…", "same agent, another model", "^X r", True),
            ("action", "Continue in another agent…", "carry this task over with a brief", "^X a", False),
            ("action", "Sync routes", "run rocco-agents sync", "", False),
            ("action", "Open Doctor", "probes, drift, routes", "^X d", False),
            ("route", "Qwen3.8-27B · rocco", "262k · $0", "gpu", False),
            ("route", "GLM-5.3 large · abliteration.ai", "200k · $5 / $5", "metered", False),
            ("command", "/routes", "claude: list the configured routes", "", False)]
    y = y0 + 3
    for kindw, name, note, key, on in rows:
        if on and s.color:
            s.fill(x0 + 1, y, x1 - 1, y, "select")
        if on:
            s.put(x0 + 2, y, "▸", S("text b"))
        s.put(x0 + 4, y, kindw, S("muted"))
        # highlight the matched letters
        i = name.lower().find("rou")
        xx = x0 + 13
        if i >= 0:
            xx = s.put(xx, y, name[:i], S("text b" if on else "text"))
            xx = s.put(xx, y, name[i:i + 3], S(("text b u")))
            xx = s.put(xx, y, name[i + 3:], S("text b" if on else "text"))
        else:
            xx = s.put(xx, y, name, S("text b" if on else "text"))
        s.put(x0 + 46, y, note, S("muted"))
        if key in CHIPS:
            chip(s, x1 - 2, y, key, right=True)
        elif key:
            s.rput(x1 - 2, y, key, S("text b"))
        y += 1
    y += 1
    segs(s, x0 + 4, y, [("Switch route…", "text b")])
    for i, ln in enumerate(["Keeps the agent and the conversation and changes the model behind it.",
                            "claude crosses routes with a restart and --resume; the cache starts cold.",
                            "The next turn shows the model the stream reports."]):
        s.put(x0 + 4, y + 1 + i, ln, S("muted"))
    footer(s, "bypass", "palette", [("enter", "run"), ("↑↓", "row"), ("tab", "complete"), ("esc", "close")])
    return s


def switch(tier: str) -> Screen:
    s = _session_behind(tier)
    x0, x1, y0, y1 = 8, 111, 5, 30
    overlay(s, x0, y0, x1, y1, "switch · 1 claude", "enter switch · tab route or agent · / filter · esc close")
    lab_on, lab_off = ("[route]" if not s.color else " route "), " agent "
    xr = s.rput(x1 - 2, y0, " ", S("muted"))
    xr = s.rput(xr - 1, y0, lab_off, S("muted"))
    s.rput(xr - 1, y0, lab_on, S("text b on:select") if s.color else S("text b"))
    x = segs(s, x0 + 2, y0 + 1, [("now  ", "muted"), ("Claude Code", "text b"), DOT, ("Opus 5.5 [1M]", "text"), DOT, ("Anthropic", "muted")])
    x = chip(s, x + 2, y0 + 1, "plan")
    segs(s, x + 2, y0 + 1, [("context ", "muted"), ("214k", "text b"), DOT, ("cache ", "muted"), ("HOT", "ok b")])
    X = dict(m=x0 + 4, w=x0 + 25, win=x0 + 47, p=x0 + 49, c=x0 + 74, how=x0 + 76)
    cells(s, y0 + 3, [(X["m"], "MODEL", "muted b"), (X["w"], "WHERE", "muted b"), (X["win"], "WINDOW", "muted b", "r"),
                      (X["p"], "IN / OUT", "muted b"), (X["c"], "BILLING", "muted b", "r"), (X["how"], "HOW", "muted b")])
    rows = [("Sonnet 5.5 [1M]", "Anthropic", "1M", "on your plan", "plan", "restart + resume", "", True, UP),
            ("Sonnet 5.5", "Anthropic", "200k", "on your plan", "plan", "restart + resume", "compact first", False, UP),
            ("Haiku 5.5", "Anthropic", "200k", "on your plan", "plan", "restart + resume", "compact first", False, UP),
            ("Qwen3.8-27B", "rocco", "262k", "$0", "gpu", "restart + resume", "cold start", False, COLD),
            ("GLM-5.3 Flash", "rocco", "524k", "$0", "gpu", "restart + resume", "", False, UP),
            ("Qwen3.8-27B Q4", "this Mac", "131k", "$0", "mac", "restart + resume", "compact first", False, UP),
            ("Qwen3.8-27B", "NEAR AI", "262k", "$0.20 / $0.80", "metered", "restart + resume", "", False, UP),
            ("GLM-5.3 large", "abliteration.ai", "200k", "$5 / $5", "metered", "restart + resume", "compact first", False, UP),
            ("Kimi K2.6", "Ollama cloud", "256k", "no price set", "unpriced", "restart + resume", "", False, UP)]
    y = y0 + 4
    for m, w, win, p, kind, how, warn, on, probe in rows:
        if on and s.color:
            s.fill(x0 + 1, y, x1 - 1, y, "select")
        if on:
            s.put(x0 + 2, y, "▸", S("text b"))
        cells(s, y, [(X["m"], m, "text b" if on else "text"), (X["w"], w, "muted"), (X["win"], win, "muted", "r"),
                     (X["p"], p, "bad" if kind == "unpriced" else ("text" if kind == "metered" else "muted"))])
        chip(s, X["c"], y, kind, right=True)
        s.put(X["how"], y, how, S("text"))
        if warn:
            s.put(X["how"] + 18, y, "!", S("warn b"))
        y += 1
    y += 1
    s.hline(y, x0 + 1, x1 - 1, S("faint"))
    s.join(x0, y, 0b0010, S("muted"))
    s.join(x1, y, 0b1000, S("muted"))
    y += 1
    segs(s, x0 + 2, y, [("WHAT HAPPENS", "muted b"), ("  Sonnet 5.5 [1M] on Anthropic", "text b")])
    steps = [[("1  ", "muted"), ("muster snapshots the work tree and stops claude between turns.", "text")],
             [("2  ", "muted"), ("It starts ", "text"), ("claude --resume 33e54ee9 --model sonnet[1m]", "text b"), (" through the launcher.", "text")],
             [("3  ", "muted"), ("The first reply shows the model the stream reports. A mismatch stops the turn.", "text")]]
    for i, st in enumerate(steps):
        segs(s, x0 + 4, y + 1 + i, st)
    y += 5
    segs(s, x0 + 2, y, [("COST OF SWITCHING", "muted b")])
    segs(s, x0 + 4, y + 1, [("cache      ", "muted"), ("starts cold: the 214k context is written again", "text"), DOT, ("~$0.80 est. API value", "text i")])
    segs(s, x0 + 4, y + 2, [("context    ", "muted"), ("214k fits the 1M window", "text"), DOT, ("!", "warn b"),
                            (" marks routes it does not fit, or that start cold", "muted")])
    segs(s, x0 + 4, y + 3, [("billing    ", "muted"), ("stays ", "text"), ("Plan", "accent b"), DOT, ("5h 5%", "text"), DOT, ("week 6%", "text")])
    footer(s, "bypass", "switch", [("enter", "switch"), ("tab", "agent"), ("↑↓", "row"), ("/", "filter"), ("esc", "close")])
    return s


def resume(tier: str) -> Screen:
    s = Screen(W, H, tier)
    topbar(s, TABS, None)
    title(s, [("Resume", "text b"), DOT, ("~/Projects/muster", "text"), DOT, ("14 sessions in this folder", "muted")],
          [("a", "text b"), (" all folders", "muted"), DOT, ("/", "text b"), (" filter", "muted")])
    X = dict(when=3, agent=14, build=23, route=33, turns=67, tok=75, last=78, how=119)
    cells(s, 3, [(X["when"], "WHEN", "muted b"), (X["agent"], "AGENT", "muted b"), (X["build"], "BUILD", "muted b"), (X["route"], "ROUTE", "muted b"),
                 (X["turns"], "TURNS", "muted b", "r"), (X["tok"], "CONTEXT", "muted b", "r"), (X["last"], "LAST PROMPT", "muted b"),
                 (W - 2, "HOW", "muted b", "r")])
    rows = [("12:41", "claude", "standard", "Opus 5.5 [1M] · Anthropic", "plan", "3", "214k", "Add a --json flag to muster…", "live in tab 1", True),
            ("12:39", "codex", "default", "gpt-6-astra · OpenAI", "plan", "2", "196k", "Review what claude changes…", "live in tab 2", False),
            ("12:44", "grok", "default", "GLM-5.3 large · ablit…", "metered", "1", "2.8k", "Which escape sequences does…", "live in tab 3", False),
            ("11:05", "claude", "standard", "Opus 5.5 [1M] · Anthropic", "plan", "22", "611k", "Write the manifests for the…", "--resume", False),
            ("10:12", "qwen", "default", "Qwen3.8-27B · rocco", "gpu", "6", "88k", "Port the denylist tests", "session/load", False),
            ("yesterday", "codex", "default", "gpt-6-astra · OpenAI", "plan", "31", "240k", "Find the flaky test in rpc.rs", "thread/resume", False),
            ("yesterday", "grok", "default", "grok-4.7 · xAI", "plan", "9", "n/a", "Explain ACP usage_update", "session/load", False),
            ("yesterday", "agy", "default", "Gemini 4 Carbon · Google", "plan", "4", "n/a", "Second opinion on the event…", "session/load", False),
            ("Nov 12", "claude", "lean", "Sonnet 5.5 · Anthropic", "plan", "12", "97k", "Draft the README", "--resume", False),
            ("Nov 12", "kimi", "default", "kimi-code/k3 · Moonshot", "plan", "3", "41k", "Try the import of a Claude…", "session/load", False),
            ("Nov 11", "qwen", "default", "Qwen3.8-27B Q4 · this Mac", "mac", "2", "12k", "Smoke test on the Mac route", "session/load", False),
            ("Nov 11", "claude", "standard", "GLM-5.3 large · ablit…", "metered", "5", "64k", "Compare two diff renderers", "--resume", False)]
    y = 4
    for when, agent, build, route, kind, turns, tok, last, how, on in rows:
        sel(s, y, 0, W - 1, on, 1)
        cells(s, y, [(X["when"], when, "muted"), (X["agent"], agent, "text b"), (X["build"], build, "muted"), (X["route"], route, "text"),
                     (X["turns"], turns, "text", "r"), (X["tok"], tok, "muted" if tok == "n/a" else "text", "r"), (X["last"], last, "muted i"),
                     (W - 2, how, "ok" if how.startswith("live") else "muted", "r")])
        y += 2 if False else 1
    y += 1
    s.hline(y, 0, W - 1, "faint")
    y += 1
    segs(s, 1, y, [("SELECTED", "muted b"), ("  claude · standard · Opus 5.5 [1M] · Anthropic", "text b")])
    chip(s, 60, y, "plan")
    info = [[("session   ", "muted"), ("33e54ee9", "text"), DOT, ("3 turns", "text"), DOT, ("started 12:00", "text"), DOT, ("log kept by Claude Code", "muted")],
            [("last      ", "muted"), ("\"Add a --json flag to `muster agents` and cover it with a test.\"", "text i")],
            [("changes   ", "muted"), ("5 files", "text"), DOT, ("+88", "ok b"), (" ", "text"), ("−12", "bad b"), DOT, ("3 snapshots kept, the oldest 12:01", "text")],
            [("resume    ", "muted"), ("it is live in tab 1: enter goes there", "text"), DOT, ("f", "text b"), (" forks it into a new tab", "muted")],
            [("elsewhere ", "muted"), ("c", "text b"), (" continues it in another agent, with a brief you approve first", "muted")]]
    for i, parts in enumerate(info):
        segs(s, 2, y + 1 + i, parts)
    yy = y + 7
    segs(s, 1, yy, [("Prompts on this list come from the agents' own logs. They are shown as text and never sent anywhere.", "muted")])
    segs(s, 1, yy + 1, [("n/a", "muted b"), (" in CONTEXT means the agent keeps no token count for a session that ran outside muster.", "muted")])
    s.hline(38, 0, W - 1, "faint")
    footer(s, "bypass", "resume", [("enter", "resume"), ("f", "fork"), ("c", "continue elsewhere"), ("↑↓", "row"), ("/", "filter"),
                                   ("a", "all folders"), ("esc", "close")])
    return s


def help_(tier: str) -> Screen:
    s = Screen(W, H, tier)
    topbar(s, TABS, 0)
    title(s, [("Help", "text b"), DOT, ("every key, by where it works", "muted")],
          [("/", "text b"), (" search", "muted"), DOT, ("^P", "text b"), (" lists the same actions", "muted")])
    cols = [1, 41, 81]
    s.vline(39, 3, 37)
    s.vline(79, 3, 37)
    s.join(39, 2, 0b0100)
    s.join(79, 2, 0b0100)

    def block(col, y, head, rows, kw=11):
        s.put(col, y, head, S("muted b"))
        for i, (k, what) in enumerate(rows):
            s.put(col + 1, y + 1 + i, k, S("text b"))
            s.put(col + 1 + kw, y + 1 + i, what, S("text"))
        return y + len(rows) + 2

    y = block(cols[0], 3, "EVERYWHERE", [("^X", "the menu: one more key"), ("^P", "command palette"), ("F1", "this help"),
                                         ("^C", "stop the turn, then quit"), ("^L", "redraw"), ("^Z", "suspend to the shell"),
                                         ("shift+tab", "permission stance")])
    y = block(cols[0], y, "MENU, AFTER ^X", [("1 … 9", "go to tab"), ("^X", "the tab you were on"), ("n  p", "next, previous tab"),
                                             ("c", "launch a session"), ("x", "close tab or pane"), ("w", "list of tabs"),
                                             ("s", "add a pane"), ("o", "next pane"), ("z", "zoom the pane"),
                                             ("g", "send to all panes"), ("r", "switch route"), ("a", "another agent"),
                                             ("u", "undo a turn"), ("v", "changes"), ("e", "resume list"),
                                             ("b", "show or hide the rail"), ("f m d", "fleet, money, doctor"), ("q", "quit")])
    y2 = block(cols[1], 3, "COMPOSE", [("enter", "send, or queue while it works"), ("shift+enter", "newline"), ("^J", "newline, in any terminal"),
                                       ("^S", "steer the running turn"), ("tab", "complete / or @, else browse"), ("esc", "close what is open"),
                                       ("esc esc", "interrupt a turn, or rewind"), ("↑ ↓", "history when the draft is empty"),
                                       ("^R", "search history"), ("^G", "edit in $EDITOR"), ("/", "agent commands"), ("@", "files"),
                                       ("!", "shell line")], kw=13)
    y2 = block(cols[1], y2, "EDITING", [("^A ^E", "line start, end"), ("^W", "delete the word before"), ("^U ^K", "delete to start, to end"),
                                        ("^Y", "put back what was deleted"), ("^_", "undo")], kw=13)
    y2 = block(cols[1], y2, "A CARD IS WAITING", [("y  a", "allow once, always"), ("n  d", "reject once, always"), ("t", "reject and say why"),
                                                  ("e", "edit the rule"), ("esc", "read the transcript")], kw=13)
    y3 = block(cols[2], 3, "BROWSE, AFTER TAB", [("j k  ↑ ↓", "next, previous block"), ("J K", "next, previous turn"), ("g G", "top, bottom"),
                                                 ("space", "page down"), ("enter", "open or fold the block"), ("^O", "open or fold all"),
                                                 ("/  n N", "search, next, previous"), ("y  Y", "copy block, copy command"),
                                                 ("d", "changes of this turn"), ("u", "undo this turn"), ("r", "retry this turn"),
                                                 ("e", "edit and resend"), ("i  esc", "back to compose")], kw=12)
    y3 = block(cols[2], y3, "LISTS", [("↑ ↓  j k", "row"), ("← →  h l", "column"), ("enter", "choose"), ("/", "filter"), ("esc", "close")], kw=12)
    y3 = block(cols[2], y3, "MARKS", [("~  est.", "computed by muster, not charged"), ("n/a", "no source for this number"),
                                      ("$", "this tab pays per token"), ("! ✓ ✗", "needs you, done, failed"),
                                      ("● ◐ ○", "up, cold, down"), ("▲ ● ◇", "bypass, ask, plan")], kw=12)
    s.hline(38, 0, W - 1, "faint")
    s.join(39, 38, 0b0001)
    s.join(79, 38, 0b0001)
    footer(s, "bypass", "help", [("/", "search"), ("↑↓", "scroll"), ("esc", "close")])
    return s


if __name__ == "__main__":
    import sys
    name = sys.argv[1]
    fn = globals()[name]
    for i, row in enumerate(fn("plain").to_text().split("\n")):
        print(f"{i:2d}|{row}|")
