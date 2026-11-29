"""muster screens, part 1: the Session screen, its ten states, the 80x24 size and the splits.
Every function takes a tier ("plain" | "color") and returns a Screen.
All figures are illustrative: they show the layout and the labelling, not a real session."""
from __future__ import annotations

from mock import S, Screen
from parts import (CHIPS, SPIN, Rail, activity, agent_head, bar, chip, composer, diffline, footer, identity,
                   notice, overlay, pane_rule, prose, receipt, rsegs, segs, tag, tone_of, tool, topbar, user_msg)

W, H = 120, 40
TW = 83             # transcript columns 0..82
SEP = 83            # the separator column
RX0, RX1 = 85, 118  # rail text columns

TABS = [(1, "claude", "work", ""), (2, "codex", "need", ""), (3, "grok", "done", "")]
FN, TY, CM = "syn.fn", "syn.type", "syn.comment"
DOT = (" · ", "faint")

STANCE = {"bypass": ("▲", "warn"), "ask": ("●", "ok"), "plan": ("◇", "accent"), "fenced": ("▣", "ok")}


def stance_bits(stance: str):
    g, tone = STANCE[stance]
    return [(g + " " + stance, tone + " b")]


def rule_st(s: Screen, kind: str):
    return S(f"tone.{tone_of(kind)}.rule") if s.color else S("faint")


def chrome(s: Screen, head, kind="plan", stance="bypass", tabs=TABS, active=0, clock=("turn 3", "41 m"), warn=None):
    """Top bar, identity line, the billing-toned rule, the rail separator and the rule above the footer."""
    topbar(s, tabs, active)
    right = [(clock[0], "muted"), DOT, (clock[1], "muted"), DOT] + stance_bits(stance)
    identity(s, 1, W - 2, 1, *head, kind, right=right, warn=warn)
    pane_rule(s, 2, 0, W - 1, kind)
    s.vline(SEP, 3, 33)
    s.join(SEP, 2, 0b0100, rule_st(s, kind))
    s.hline(38, 0, W - 1, "faint")


CLAUDE = ("Claude Code 2.1.325", "standard", "Opus 5.5 [1M]", "Anthropic")


def rail(s: Screen, *, ctx=(0.21, "214k", "1M", "compacts at 80%"), ctx_stamp="stream", cache="hot", turn="live",
         money="plan", kind=None, windows="claude", changes=("2 files", "+26", "−1", "5 files", "+88", "−12"), plan=True,
         why="no reply yet", window="262k", x0=RX0, x1=RX1, y=3):
    kind = kind or {"plan-new": "plan", "capped": "metered"}.get(money, money)
    r = Rail(s, x0, x1, y)
    # CONTEXT
    r.head("CONTEXT", ctx_stamp)
    if ctx is None:
        bar(s, x0, r.y, 28, 0.0, "text")
        s.rput(x1, r.y, "n/a", S("muted b"))
        r.y += 1
        r.line([(why, "muted"), DOT, (f"window {window}", "muted")])
    else:
        frac, used, size, note = ctx
        tone = "bad" if frac >= 0.95 else "warn" if frac >= 0.80 else "text"
        bar(s, x0, r.y, 28, frac, tone)
        s.rput(x1, r.y, f"{round(frac * 100)}%", S(("text" if tone == "text" else tone) + " b"))
        r.y += 1
        r.line([(used, "text b"), (f" of {size}", "text"), DOT, (note, "muted")])
    r.gap()
    # CACHE
    r.head("CACHE", "n/a" if cache in ("na", "none") else ctx_stamp)
    if cache == "hot":
        r.line([("HOT", "ok b"), DOT, ("98% read", "text"), DOT, ("212k", "text")])
        r.line([("wrote 6.4k", "muted"), DOT, ("expires ", "muted"), ("~4:12", "muted i")])
    elif cache == "codex":
        r.line([("HOT", "ok b"), DOT, ("99% read", "text"), DOT, ("194k", "text")])
        r.line([("server-side cache", "muted"), DOT, ("no expiry sent", "muted")])
    elif cache == "cold":
        r.line([("COLD", "warn b"), DOT, ("0% read", "text"), DOT, ("first call", "muted")])
        r.line([("wrote 24k", "muted"), DOT, ("expires ", "muted"), ("~4:58", "muted i")])
    elif cache == "none":
        r.line([("no reading", "muted"), DOT, ("the agent sends none", "muted")])
        r.gap()
    else:
        r.line([("no reading", "muted"), DOT, (why, "muted")])
        r.gap()
    r.gap()
    # THIS TURN
    r.head("THIS TURN", "n/a" if turn == "na" else ctx_stamp)
    if turn == "live":
        r.line([("in ", "muted"), ("4.2k", "text b"), DOT, ("out ", "muted"), ("1.5k", "text b"), DOT,
                ("think ", "muted"), ("212", "text")])
        r.line([("38 tok/s", "text"), DOT, ("first token ", "muted"), ("0.9 s", "text")])
    elif turn == "tool":
        r.line([("in ", "muted"), ("4.2k", "text b"), DOT, ("out ", "muted"), ("1.1k", "text b"), DOT,
                ("think ", "muted"), ("212", "text")])
        r.line([("tool running", "text"), DOT, ("first token ", "muted"), ("0.9 s", "text")])
    elif turn == "done":
        r.line([("in ", "muted"), ("4.2k", "text"), DOT, ("out ", "muted"), ("1.9k", "text"), DOT,
                ("think ", "muted"), ("212", "text")])
        r.line([("36 tok/s", "text"), DOT, ("58 s", "text"), DOT, ("7 tools", "text")])
    elif turn == "codex":
        r.line([("in ", "muted"), ("2.1k", "text b"), DOT, ("out ", "muted"), ("310", "text b"), DOT,
                ("think ", "muted"), ("1.4k", "text")])
        r.line([("waiting for you", "warn b"), DOT, ("0:42", "text")])
    elif turn == "metered":
        r.line([("in ", "muted"), ("2.1k", "text"), DOT, ("out ", "muted"), ("640", "text"), DOT,
                ("think ", "muted"), ("0", "text")])
        r.line([("24 tok/s", "text"), DOT, ("first token ", "muted"), ("1.8 s", "text")])
    else:
        r.line([("no turn yet", "muted")])
        r.gap()
    r.gap()
    # MONEY
    r.head("MONEY", stamp_chip=kind)
    if money == "plan-new":
        r.line([("On your plan", "text"), DOT, ("$0", "text b"), (" charged", "text")])
        r.line([("no turn yet", "muted")])
        r.line([("est. API value", "muted i")], right=[("price table", "muted")])
    elif money == "plan":
        r.line([("On your plan", "text"), DOT, ("$0", "text b"), (" charged", "text")])
        r.line([("~$0.42", "text i"), (" turn", "muted"), DOT, ("~$3.10", "text i"), (" session", "muted")])
        r.line([("est. API value", "muted i")], right=[("price table", "muted")])
    elif money == "gpu":
        r.line([("Your GPU server", "text"), DOT, ("$0", "text b")])
        r.line([("never capped", "muted")])
        r.line([("no ledger row is expected", "muted")])
    elif money == "mac":
        r.line([("Runs on this Mac", "text"), DOT, ("$0", "text b")])
        r.line([("never capped", "muted")])
        r.line([("no ledger row is expected", "muted")])
    elif money == "metered":
        r.line([("$0.031", "text b"), (" turn", "muted"), DOT, ("$0.37", "text b"), (" session", "muted")])
        r.line([("charged", "text")], right=[("meter ledger", "muted")])
        r.line([("cap $5.00/day", "muted"), DOT, ("$4.63", "text"), (" left", "muted")])
    elif money == "capped":
        r.line([("$5.02", "bad b"), (" of ", "muted"), ("$5.00", "text b"), (" daily cap", "muted")])
        r.line([("charged", "text")], right=[("meter ledger", "muted")])
        r.line([("resets 00:00 UTC", "muted"), DOT, ("in 6 h 12 m", "text")])
    r.gap()
    # PLAN WINDOWS / BALANCE
    if windows == "claude":
        r.head("PLAN WINDOWS", "hub · 12 s")
        r.meter("5h", 0.05, "5%", "to 14:10", tone="accent")
        r.meter("week", 0.06, "6%", "to Mon", tone="accent")
    elif windows == "claude-full":
        r.head("PLAN WINDOWS", "hub · 4 s")
        r.meter("5h", 1.0, "100%", "to 14:10", tone="bad")
        r.meter("week", 0.41, "41%", "to Mon", tone="accent")
    elif windows == "codex":
        r.head("PLAN WINDOWS", "stream")
        r.meter("5h", 0.34, "34%", "to 15:20", tone="accent")
        r.meter("week", 0.12, "12%", "to Thu", tone="accent")
    elif windows == "balance":
        r.head("BALANCE", "read 2 m ago")
        r.line([("abliteration.ai", "text"), DOT, ("$27.40", "text b"), (" left", "muted")])
        r.line([("prepaid", "muted"), DOT, ("no plan window", "muted")])
    elif windows == "none":
        r.head("PLAN WINDOWS", "n/a")
        r.line([("no plan on this route", "muted")])
        r.gap()
    r.gap()
    # CHANGES
    r.head("CHANGES", "snapshot")
    if changes:
        a, b, c, d, e, f = changes
        r.line([("this turn ", "muted"), (a, "text")], right=[(b, "ok b"), (" ", "text"), (c, "bad b")])
        r.line([("session   ", "muted"), (d, "text")], right=[(e, "ok b"), (" ", "text"), (f, "bad b")])
    else:
        r.line([("this turn ", "muted"), ("0 files", "text")])
        r.line([("session   ", "muted"), ("0 files", "text")])
    r.line([("^X u", "text b"), (" undo turn", "muted"), DOT, ("^X v", "text b"), (" diff", "muted")])
    r.gap()
    # PLAN
    if plan:
        r.head("PLAN", "2 of 4")
        r.line([("[x] ", "ok b"), ("add the --json flag", "muted")])
        r.line([("[x] ", "ok b"), ("test the JSON shape", "muted")])
        r.line([("[~] ", "text b"), ("add the where column", "text")])
        r.line([("[ ] ", "muted"), ("update the README", "muted")])
    return r


def turn3_edit(s: Screen, y: int, x0=3, x1=81) -> int:
    """The opened edit card of turn 3: a unified diff with line numbers and signs."""
    y = tool(s, x0, x1, y, True, "edit", "crates/muster/src/main.rs", "+5 −1", "ok")
    a, b = x0 + 2, x1
    y = diffline(s, a, b, y, 38, "", "#[derive(Subcommand)]")
    y = diffline(s, a, b, y, 39, "", "enum Cmd {")
    y = diffline(s, a, b, y, 40, "-", "    Agents,")
    y = diffline(s, a, b, y, 40, "+", [("    ", "text"), ("/// List agents. --json prints one object per agent.", CM)])
    y = diffline(s, a, b, y, 41, "+", "    Agents {")
    y = diffline(s, a, b, y, 42, "+", [("        #[", "text"), ("arg", FN), ("(long)]", "text")])
    y = diffline(s, a, b, y, 43, "+", [("        json: ", "text"), ("bool", TY), (",", "text")])
    y = diffline(s, a, b, y, 44, "+", "    },")
    y = diffline(s, a, b, y, 45, "", "    Routes,")
    return y


def turn3_head(s: Screen, y: int = 4) -> int:
    """Rows of turn 3 down to the second edit card. Returns the next free row."""
    y = receipt(s, 3, y, [("turn 2", "muted"), ("18 s", "muted"), ("in 3.1k", "muted"), ("out 420", "muted"),
                          ("cache 99%", "muted"), ("~$0.11 est.", "muted i"), ("snap 4f2a91c", "muted")])
    y += 1
    y = user_msg(s, 0, TW - 1, y, ["Add a --json flag to `muster agents` and cover it with a test."], "turn 3 · 12:41")
    y += 1
    y = agent_head(s, 0, y, "claude")
    prose(s, 3, y, "I'll add the flag in `crates/muster/src/main.rs`, then a test for the JSON shape.")
    y += 2
    y = tool(s, 3, 81, y, False, "thought", "plan the change", "1.2 s · 212 tok", "", target_st="muted i")
    y = tool(s, 3, 81, y, False, "read", "crates/muster/src/main.rs", "212 lines", "ok")
    y = tool(s, 3, 81, y, False, "search", "\"Agents\" in crates/", "3 matches", "ok")
    y = turn3_edit(s, y)
    y = tool(s, 3, 81, y, False, "edit", "crates/muster/tests/agents_json.rs", "new · +21", "ok")
    return y


def short_turn(s: Screen, text, y: int = 4, who="you", meta="turn 1 · 12:43") -> int:
    y = user_msg(s, 0, TW - 1, y, text, meta)
    return y + 1


def state_card(s: Screen, y: int, title, tone: str, lines, hint, x0=3, x1=81) -> int:
    """A card inside the transcript that states what happened and what to press. It never takes the
    keyboard: its first action is what Enter does on an empty composer."""
    h = len(lines) + 2
    inner = x1 - x0 - 3
    for ln in lines:
        n = len(ln) if isinstance(ln, str) else sum(len(t) for t, _ in ln)
        assert n <= inner, (n, inner, ln)
    assert sum(len(t) for t, _ in hint) + 2 <= inner, hint
    s.box(x0, y, x1, y + h - 1, S(tone if s.color else ""), bg=None)
    segs(s, x0 + 2, y, [(" ", "text")] + title + [(" ", "text")])
    for i, ln in enumerate(lines):
        if isinstance(ln, str):
            prose(s, x0 + 2, y + 1 + i, ln)
        else:
            segs(s, x0 + 2, y + 1 + i, ln)
    if hint:
        segs(s, x0 + 2, y + h - 1, [(" ", "text")] + hint + [(" ", "text")])
    return y + h


def K(key, what):
    """A key hint as two segments."""
    return [(key, "text b"), (" " + what, "muted")]


def hints(*pairs):
    out = []
    for i, (k, w) in enumerate(pairs):
        if i:
            out.append(DOT)
        out += K(k, w)
    return out


# =========================================================================== Session, 120x40, ten states

def session(tier: str, state: str = "streaming") -> Screen:
    s = Screen(W, H, tier)
    to_claude = [("to ", "muted"), ("1 claude", "text b")]

    if state == "streaming":
        chrome(s, CLAUDE)
        y = turn3_head(s)
        y = tool(s, 3, 81, y, False, "run", "cargo test -p muster agents_json", "3.2 s · exit 0", "ok")
        y += 1
        prose(s, 3, y, "The flag is in and the test passes. `muster agents --json` prints one object")
        prose(s, 3, y + 1, "per agent with `name`, `version`, `driver` and `installed`. Next, the where")
        x = prose(s, 3, y + 2, "column you asked for")
        s.put(x, y + 2, "▍", S("text"))
        rail(s)
        activity(s, 34, [(SPIN, "text b"), (" streaming", "text b"), DOT, ("41 s", "text"), DOT, ("out 1.5k", "text"),
                         DOT, ("38 tok/s", "text")], to_claude + [DOT, ("1 queued", "text")])
        composer(s, 35, ["and say in the README that --json is stable"])
        footer(s, "bypass", "compose", [("enter", "queue"), ("^S", "steer"), ("^C", "interrupt"), ("tab", "browse")])

    elif state == "tool":
        chrome(s, CLAUDE)
        y = turn3_head(s)
        y = tool(s, 3, 81, y, True, "run", "cargo test -p muster agents_json", "3.2 s", "run")
        for ln in ["   Compiling muster v0.1.0 (crates/muster)", "    Finished `test` profile in 2.41s",
                   "     Running tests/agents_json.rs", "running 2 tests"]:
            s.put(5, y, ln, S("muted"))
            y += 1
        s.put(5, y, "test agents_json_lists_ten ... ", S("muted"))
        s.put(36, y, "▍", S("text"))
        rail(s, turn="tool")
        activity(s, 34, [(SPIN, "text b"), (" running", "text b"), (" cargo test", "text"), DOT, ("3.2 s", "text"), DOT,
                         ("turn 0:36", "muted")], to_claude)
        composer(s, 35, [], placeholder="Type to queue a message. It is sent when this turn ends.")
        footer(s, "bypass", "compose", [("enter", "queue"), ("^S", "steer"), ("^C", "interrupt"), ("^O", "open all"),
                                        ("tab", "browse")])

    elif state == "idle":
        chrome(s, CLAUDE, tabs=[(1, "claude", "idle", ""), (2, "codex", "need", ""), (3, "grok", "done", "")])
        y = turn3_head(s)
        y = tool(s, 3, 81, y, False, "run", "cargo test -p muster agents_json", "3.2 s · exit 0", "ok")
        y += 1
        prose(s, 3, y, "The flag is in and the test passes. `muster agents --json` prints one object")
        prose(s, 3, y + 1, "per agent with `name`, `version`, `driver` and `installed`.")
        y += 3
        receipt(s, 3, y, [("turn 3", "text b"), ("58 s", "muted"), ("in 4.2k", "muted"), ("out 1.9k", "muted"),
                          ("cache 98%", "muted"), ("~$0.42 est.", "muted i"), ("snap 9be03d7", "muted")])
        rail(s, turn="done")
        activity(s, 34, [("ready", "text b"), DOT, ("turn 3 ended 12:42", "muted")], to_claude)
        composer(s, 35, [], placeholder="Message claude.  / commands  @ files  ! shell")
        footer(s, "bypass", "compose", [("enter", "send"), ("shift+enter", "newline"), ("tab", "browse"),
                                        ("^R", "history"), ("^G", "editor")])

    elif state == "loading":
        head = ("Claude Code 2.1.325", "standard", "Qwen3.8-27B", "rocco")
        chrome(s, head, kind="gpu", clock=("turn 1", "0 m"))
        y = short_turn(s, ["Summarise what crates/muster-core/src/sanitize.rs strips, in five lines."])
        y = agent_head(s, 0, y, "claude", "no reply yet")
        y += 1
        state_card(s, y, [(SPIN, "text b"), (" loading the model on rocco", "text b")], "muted", [
            "Qwen3.8-27B is not in memory on the GPU server, so rocco is loading it.",
            "Your message is held. It goes out when the model answers its first request.",
            "",
            [("0:41", "text b"), (" elapsed", "muted"), DOT, ("your last 6 cold starts took ", "muted"),
             ("1:30 to 2:30", "text")],
            [("", "text")],
            [("launcher: ", "muted"), ("prewarm sent 12:43:02", "text"), DOT, ("GPUs 1,2", "text"), DOT,
             ("state loading", "text")],
        ], hints(("^C", "cancel the turn"), ("^X r", "switch route")))
        bar(s, 5, y + 5, 40, 0.34, "ok")
        s.put(46, y + 5, "~34% of the usual time", S("muted i"))
        rail(s, ctx=None, ctx_stamp="n/a", cache="na", turn="na", money="gpu", windows="none", changes=None, plan=False)
        activity(s, 34, [(SPIN, "text b"), (" loading model", "text b"), DOT, ("0:41", "text"), DOT,
                         ("1 held", "text")], to_claude)
        composer(s, 35, [], placeholder="Type to queue a message. It is sent after the held one.")
        footer(s, "bypass", "compose", [("enter", "queue"), ("^C", "cancel"), ("^X r", "switch route"), ("tab", "browse")])

    elif state == "error":
        chrome(s, CLAUDE, tabs=[(1, "claude", "fail", ""), (2, "codex", "need", ""), (3, "grok", "done", "")])
        y = turn3_head(s)
        y += 1
        state_card(s, y, [("✗", "bad b"), (" turn 3 failed", "text b"), DOT, ("12:42:07", "muted")], "bad", [
            [("Anthropic answered ", "text"), ("529 overloaded_error", "bad b"), (" after 2 retries by the agent.", "text")],
            "Files changed before the error are kept: 2 files, +26 −1, snapshot 4f2a91c.",
        ], hints(("enter", "retry"), ("tab", "more actions"), ("^X u", "undo turn"), ("^X r", "switch route")))
        rail(s, turn="tool")
        activity(s, 34, [("✗", "bad b"), (" turn failed", "text b"), DOT, ("529 from Anthropic", "text")], to_claude)
        composer(s, 35, [], placeholder="Press enter to retry, or type a new message.")
        footer(s, "bypass", "compose", [("enter", "retry"), ("tab", "browse"), ("^X u", "undo turn"), ("^X r", "switch route")])

    elif state == "exited":
        chrome(s, CLAUDE, tabs=[(1, "claude", "fail", ""), (2, "codex", "need", ""), (3, "grok", "done", "")])
        y = turn3_head(s)
        y += 1
        state_card(s, y, [("✗", "bad b"), (" claude exited", "text b"), DOT, ("code 1", "bad b"), DOT,
                          ("12:42:07", "muted")], "bad", [
            [("The agent process ended while turn 3 was running. Its last lines on stderr:", "text")],
            [("  error: connection closed before message completed", "muted")],
            [("  at processTicksAndRejections (node:internal/process/task_queues:103:5)", "muted")],
            "Session 33e54ee9 is saved by Claude Code. Files so far: snapshot 4f2a91c.",
        ], hints(("enter", "restart and resume"), ("tab", "more actions"), ("^X x", "close the tab")))
        rail(s, turn="tool")
        activity(s, 34, [("✗", "bad b"), (" agent exited", "text b"), DOT, ("code 1", "text")],
                 [("to ", "muted"), ("1 claude", "muted"), DOT, ("not running", "bad b")])
        composer(s, 35, [], placeholder="claude is not running. Press enter to restart it and resume the session.")
        footer(s, "bypass", "compose", [("enter", "restart and resume"), ("tab", "browse"), ("^X u", "undo turn"),
                                        ("^X x", "close tab")])

    elif state == "auth":
        head = ("Grok 1.0.77", "default", "grok-4.7", "xAI")
        tabs = [(1, "claude", "idle", ""), (2, "codex", "need", ""), (3, "grok", "need", "")]
        chrome(s, head, tabs=tabs, active=2, clock=("turn 1", "0 m"))
        y = short_turn(s, ["Review crates/muster-core/src/rpc.rs for frames it would mis-classify."])
        y = agent_head(s, 0, y, "grok", "no reply yet")
        y += 1
        state_card(s, y, [("!", "warn b"), (" grok needs you to sign in", "text b")], "warn", [
            "grok answered `authentication required` (ACP -32000) to session/new.",
            "muster never handles a login. Run this in another terminal:",
            "",
            [("    grok login", "text b")],
            "",
            "Your message is held and is sent after the sign-in works.",
        ], hints(("enter", "try again"), ("^X r", "switch route"), ("^X x", "close the tab")))
        rail(s, ctx=None, ctx_stamp="n/a", cache="na", turn="na", money="plan-new", windows="none", changes=None,
             plan=False, why="not signed in", window="256k")
        activity(s, 34, [("!", "warn b"), (" sign-in required", "text b"), DOT, ("1 held", "text")],
                 [("to ", "muted"), ("3 grok", "text b")])
        composer(s, 35, [], placeholder="Run `grok login` in another terminal, then press enter here.")
        footer(s, "bypass", "compose", [("enter", "try again"), ("^X r", "switch route"), ("^X x", "close tab"), ("tab", "browse")])

    elif state == "cap":
        head = ("Grok 1.0.77", "default", "GLM-5.3 large", "abliteration.ai")
        tabs = [(1, "claude", "idle", ""), (2, "codex", "need", ""), (3, "grok", "need", "$")]
        chrome(s, head, kind="metered", tabs=tabs, active=2, clock=("turn 9", "1 h 12 m"))
        y = short_turn(s, ["Now do the same pass over denylist.rs."], meta="turn 9 · 12:43")
        y = agent_head(s, 0, y, "grok", "no reply")
        y += 1
        state_card(s, y, [("!", "warn b"), (" cap reached", "text b"), DOT, ("abliteration.ai", "text")], "warn", [
            [("The meter refused this call with ", "text"), ("402", "warn b"),
             (". Nothing was sent to the provider.", "text")],
            [("Daily cap ", "muted"), ("$5.00", "text b"), DOT, ("charged today ", "muted"), ("$5.02", "bad b"), DOT,
             ("resets 00:00 UTC, in 6 h 12 m", "muted")],
            "Caps belong to the meter. muster shows them and does not change them.",
        ], hints(("^X r", "switch route"), ("^X m", "open Money"), ("enter", "try again")))
        rail(s, ctx=(0.19, "38k", "200k", "no compaction sent"), cache="none", turn="na", money="capped",
             windows="balance", changes=("0 files", "+0", "−0", "3 files", "+41", "−7"), plan=False)
        activity(s, 34, [("!", "warn b"), (" cap reached", "text b"), DOT, ("$5.02 of $5.00 today", "text")],
                 [("to ", "muted"), ("3 grok", "text b"), DOT, ("1 held", "text")])
        composer(s, 35, [], placeholder="Switch route with ^X r, or wait for the cap to reset.")
        footer(s, "bypass", "compose", [("^X r", "switch route"), ("^X m", "money"), ("enter", "try again"), ("tab", "browse")])

    elif state == "offline":
        head = ("Qwen Code 0.27.1", "default", "Qwen3.8-27B Q4", "this Mac")
        tabs = [(1, "claude", "idle", ""), (2, "codex", "need", ""), (3, "qwen", "fail", "")]
        chrome(s, head, kind="mac", tabs=tabs, active=2, clock=("turn 1", "0 m"))
        y = short_turn(s, ["List the public functions of crates/muster-core/src/proc.rs."])
        y = agent_head(s, 0, y, "qwen", "no reply")
        y += 1
        state_card(s, y, [("✗", "bad b"), (" route offline", "text b"), DOT, ("Ollama on this Mac", "text")], "bad", [
            [("127.0.0.1:11434 refused the connection", "bad b"), DOT, ("last answered 2 h ago", "muted")],
            "The agent is running. The model server behind this route is not.",
            "Start it, or pick a route that is up. Launch hides these 20 routes too.",
        ], hints(("enter", "probe again"), ("^X r", "switch route"), ("^X d", "open Doctor")))
        rail(s, ctx=None, ctx_stamp="n/a", cache="na", turn="na", money="mac", windows="none", changes=None, plan=False,
             why="route offline", window="131k")
        activity(s, 34, [("✗", "bad b"), (" route offline", "text b"), DOT, ("127.0.0.1:11434", "text")],
                 [("to ", "muted"), ("3 qwen", "text b"), DOT, ("1 held", "text")])
        composer(s, 35, [], placeholder="Press enter to probe again, or switch route with ^X r.")
        footer(s, "bypass", "compose", [("enter", "probe again"), ("^X r", "switch route"), ("^X d", "doctor"), ("tab", "browse")])

    elif state == "ratelimited":
        chrome(s, CLAUDE, tabs=[(1, "claude", "need", ""), (2, "codex", "need", ""), (3, "grok", "done", "")],
               clock=("turn 4", "2 h 03 m"))
        y = short_turn(s, ["Now add the where column and update the README."], meta="turn 4 · 13:32")
        y = agent_head(s, 0, y, "claude", "no reply")
        y += 1
        state_card(s, y, [("!", "warn b"), (" rate-limited", "text b"), DOT, ("Anthropic 5-hour window", "text")], "warn", [
            [("The window is at ", "text"), ("100%", "bad b"), (". It resets at ", "text"), ("14:10", "text b"),
             (", in 38 m.", "text")],
            "Your message is held. Nothing is sent while the window is closed.",
            [("The week window is at 41% and is not the limit.", "muted")],
        ], hints(("enter", "send it at 14:10"), ("^X r", "switch route"), ("^C", "drop the held message")))
        rail(s, ctx=(0.24, "241k", "1M", "compacts at 80%"), turn="na", windows="claude-full",
             changes=("0 files", "+0", "−0", "5 files", "+88", "−12"), plan=False)
        activity(s, 34, [("!", "warn b"), (" rate-limited", "text b"), DOT, ("resets 14:10, in 38 m", "text")],
                 to_claude + [DOT, ("1 held", "text")])
        composer(s, 35, [], placeholder="Press enter to send the held message at 14:10, or type to queue behind it.")
        footer(s, "bypass", "compose", [("enter", "send at 14:10"), ("^X r", "switch route"), ("^C", "drop held"), ("tab", "browse")])

    else:
        raise ValueError(state)
    s.join(SEP, 34, 0b0001)
    return s


# =========================================================================== Session, 80x24

def session80(tier: str) -> Screen:
    s = Screen(80, 24, tier)
    w = 80
    # top bar
    if s.color:
        s.fill(0, 0, w - 1, 0, "raised")
    x = s.put(1, 0, "muster", S("b"))
    x += 2
    for n, name, g, gst, on in ((1, "claude", SPIN, "text b", True), (2, "codex", "!", "warn b", False),
                                (3, "grok", "✓", "ok b", False)):
        lead, trail = ("[", "]") if (on and not s.color) else (" ", " ")
        base = "text b" if on else "muted"
        bgs = " on:select" if (on and s.color) else ""
        x = s.put(x, 0, lead + f"{n} {name} ", S(base + bgs))
        x = s.put(x, 0, g, S(gst + bgs))
        x = s.put(x, 0, trail, S(base + bgs))
    s.put(x, 0, " + ", S("muted"))
    s.rput(w - 2, 0, "muster · main", S("muted"))
    # identity
    x = segs(s, 1, 1, [("Claude Code 2.1.325", "text b"), DOT, ("standard", "muted"), DOT, ("Opus 5.5 [1M]", "text"), DOT,
                       ("Anthropic", "muted")])
    chip(s, x + 2, 1, "plan")
    rsegs(s, w - 2, 1, stance_bits("bypass"))
    pane_rule(s, 2, 0, w - 1, "plan")
    # transcript rows 3..16
    y = user_msg(s, 0, w - 1, 3, ["Add a --json flag to `muster agents` and cover it with a test."], "turn 3 · 12:41")
    y = agent_head(s, 0, y + 1, "claude")
    y = tool(s, 3, 77, y, False, "read", "crates/muster/src/main.rs", "212 lines", "ok")
    y = tool(s, 3, 77, y, True, "edit", "crates/muster/src/main.rs", "+5 −1", "ok")
    y = diffline(s, 5, 77, y, 40, "-", "    Agents,")
    y = diffline(s, 5, 77, y, 40, "+", [("    ", "text"), ("/// List agents. --json prints one object each.", CM)])
    y = diffline(s, 5, 77, y, 41, "+", "    Agents { #[arg(long)] json: bool },")
    y = tool(s, 3, 77, y, False, "run", "cargo test -p muster agents_json", "3.2 s · exit 0", "ok")
    y += 1
    prose(s, 3, y, "The flag is in and the test passes. `muster agents --json` prints one")
    x = prose(s, 3, y + 1, "object per agent")
    s.put(x, y + 1, "▍", S("text"))
    # stats strip rows 17..18 (the rail, folded into two lines)
    s.hline(16, 0, w - 1, "faint")
    x = s.put(1, 17, "ctx ", S("muted"))
    x = bar(s, x, 17, 10, 0.21, "text")
    x = segs(s, x + 1, 17, [("21%", "text b"), (" 214k/1M", "text"), DOT, ("cache ", "muted"), ("HOT", "ok b"), (" 98%", "text"),
                            DOT, ("in ", "muted"), ("4.2k", "text"), (" out ", "muted"), ("1.5k", "text"), DOT,
                            ("38 tok/s", "text")])
    x = chip(s, 1, 18, "plan")
    segs(s, x + 1, 18, [("$0", "text b"), DOT, ("~$0.42", "text i"), (" turn ", "muted"), ("~$3.10", "text i"), (" session", "muted"),
                        DOT, ("5h ", "muted"), ("5%", "text"), (" week ", "muted"), ("6%", "text"), DOT, ("+26", "ok b"),
                        (" ", "text"), ("−1", "bad b"), (" 2 files", "muted")])
    activity(s, 19, [(SPIN, "text b"), (" streaming", "text b"), DOT, ("41 s", "text")],
             [("to ", "muted"), ("1 claude", "text b"), DOT, ("1 queued", "text")])
    composer(s, 20, ["and say in the README that --json is stable"])
    s.hline(22, 0, w - 1, "faint")
    footer(s, "bypass", "compose", [("enter", "queue"), ("^S", "steer"), ("^C", "interrupt")],
           right=(("^X", "menu"), ("F1", "help")))
    return s


# =========================================================================== Splits

def _pane(s: Screen, x0: int, x1: int, n: int, agent: str, head2: str, kind: str, stance: str, focused: bool,
          ver: str):
    """A split pane header: two rows, then the billing-toned rule."""
    lead = "▸" if focused else " "
    s.put(x0, 1, lead, S("text b"))
    segs(s, x0 + 1, 1, [(f"{n} {agent}", "text b"), (" " + ver, "muted")])
    chip(s, x1, 1, kind, right=True)
    s.put(x0 + 1, 2, head2, S("text"))
    rsegs(s, x1, 2, stance_bits(stance))
    pane_rule(s, 3, x0 - 1 if x0 > 1 else 0, x1 + 1 if x1 < s.w - 2 else s.w - 1, kind)


def _strip(s: Screen, x0: int, x1: int, y: int, ctx, cache, turn, money):
    """The stats strip of a narrow pane: three rows that carry what the rail carries."""
    frac, used = ctx
    s.hline(y, x0 - 1 if x0 > 1 else 0, x1 + 1 if x1 < s.w - 2 else s.w - 1, "faint")
    x = s.put(x0, y + 1, "ctx ", S("muted"))
    if frac is None:
        x = bar(s, x, y + 1, 10, 0.0, "text")
        segs(s, x + 1, y + 1, [("n/a", "muted b"), (" " + used, "muted")])
    else:
        x = bar(s, x, y + 1, 10, frac, "text")
        segs(s, x + 1, y + 1, [(f"{round(frac * 100)}%", "text b"), (" " + used, "text")])
    segs(s, x0, y + 2, cache)
    rsegs(s, x1, y + 2, turn)
    segs(s, x0, y + 3, money)


def split3(tier: str) -> Screen:
    s = Screen(W, H, tier)
    topbar(s, [(1, "trio", "work", "$"), (2, "codex", "need", ""), (3, "grok", "done", "")], 0)
    P = [(1, 38), (41, 78), (81, 118)]
    s.vline(39, 1, 33)
    s.vline(79, 1, 33)
    # ---- pane 1: claude on the plan, streaming
    a, b = P[0]
    _pane(s, a, b, 1, "claude", "Opus 5.5 [1M] · Anthropic", "plan", "bypass", True, "2.1.325 · standard")
    y = 4
    if s.color:
        s.fill(0, y, 38, y + 3, "raised")
    for i in range(4):
        s.put(a, y + i, "▌", S("text"))
    s.put(a + 2, y, "you", S("text b"))
    s.rput(b, y, "to all 3 · 12:44", S("muted"))
    for i, ln in enumerate(["Which escape sequences does", "muster-core's sanitize.rs let", "through? One paragraph."]):
        s.put(a + 2, y + 1 + i, ln, S("text"))
    y += 5
    s.put(a, y, "◆", S("muted"))
    s.put(a + 2, y, "claude", S("text b"))
    y += 1
    y = tool(s, a + 2, b, y, False, "read", "…/src/sanitize.rs", "75 lines", "ok", verbw=7)
    y = tool(s, a + 2, b, y, False, "search", "\"is_control\"", "4 hits", "ok", verbw=7)
    y += 1
    for ln in ["None that a terminal acts on.", "`clean` drops every C0 and C1", "control, DEL, the bidi marks and",
               "the zero-width set, so ESC and", "CSI never reach a cell. What it", "does keep is the printable tail",
               "of a sequence: `]52;c;aGk=`", "stays as text. That is noise,"]:
        prose(s, a + 2, y, ln)
        y += 1
    x = prose(s, a + 2, y, "not an attack")
    s.put(x, y, "▍", S("text"))
    _strip(s, a, b, 30, (0.03, "31k/1M"), [("cache ", "muted"), ("COLD", "warn b"), (" 0%", "text")],
           [(SPIN, "text b"), (" 34 tok/s", "text")],
           [("$0", "text b"), DOT, ("~$0.09", "text i"), (" est.", "muted i"), DOT, ("5h ", "muted"), ("5%", "text")])
    # ---- pane 2: qwen on the GPU server, model loading
    a, b = P[1]
    _pane(s, a, b, 2, "qwen", "Qwen3.8-27B · rocco", "gpu", "bypass", False, "0.27.1")
    y = 4
    if s.color:
        s.fill(40, y, 78, y + 3, "raised")
    for i in range(4):
        s.put(a, y + i, "▌", S("text"))
    s.put(a + 2, y, "you", S("text b"))
    s.rput(b, y, "to all 3 · 12:44", S("muted"))
    for i, ln in enumerate(["Which escape sequences does", "muster-core's sanitize.rs let", "through? One paragraph."]):
        s.put(a + 2, y + 1 + i, ln, S("text"))
    y += 5
    s.put(a, y, "◆", S("muted"))
    segs(s, a + 2, y, [("qwen", "text b"), ("  no reply yet", "muted")])
    y += 2
    s.box(a + 1, y, b, y + 7, S("muted"), bg=None)
    segs(s, a + 3, y, [(" ", "text"), (SPIN, "text b"), (" loading the model ", "text b")])
    for i, ln in enumerate(["Qwen3.8-27B is not in memory", "on rocco. Your message is", "held until it answers."]):
        s.put(a + 3, y + 1 + i, ln, S("text"))
    segs(s, a + 3, y + 5, [("0:41", "text b"), (" · usually ", "muted"), ("1:30 to 2:30", "text")])
    bar(s, a + 3, y + 6, 20, 0.34, "ok")
    s.put(a + 24, y + 6, "~34%", S("muted i"))
    _strip(s, a, b, 30, (None, "window 262k"), [("cache ", "muted"), ("n/a", "muted b")],
           [(SPIN, "text b"), (" loading 0:41", "text")],
           [("$0", "text b"), DOT, ("never capped", "muted")])
    # ---- pane 3: grok on a metered route, done
    a, b = P[2]
    _pane(s, a, b, 3, "grok", "GLM-5.3 large · abliteration.ai", "metered", "bypass", False, "1.0.77")
    y = 4
    if s.color:
        s.fill(80, y, 119, y + 3, "raised")
    for i in range(4):
        s.put(a, y + i, "▌", S("text"))
    s.put(a + 2, y, "you", S("text b"))
    s.rput(b, y, "to all 3 · 12:44", S("muted"))
    for i, ln in enumerate(["Which escape sequences does", "muster-core's sanitize.rs let", "through? One paragraph."]):
        s.put(a + 2, y + 1 + i, ln, S("text"))
    y += 5
    s.put(a, y, "◆", S("muted"))
    s.put(a + 2, y, "grok", S("text b"))
    y += 1
    y = tool(s, a + 2, b, y, False, "read", "…/src/sanitize.rs", "75 lines", "ok", verbw=7)
    y += 1
    for ln in ["No live sequence survives. The", "filter is per character, so a", "stripped OSC leaves its payload",
               "behind as plain text. Two gaps", "worth a test: a lone U+2028", "passes, and tabs become spaces",
               "even inside code."]:
        prose(s, a + 2, y, ln)
        y += 1
    y += 1
    s.put(a + 2, y, "└", S("faint"))
    segs(s, a + 4, y, [("turn 1", "text b"), DOT, ("9 s", "muted"), DOT, ("in 2.1k", "muted"), DOT, ("out 640", "muted")])
    segs(s, a + 4, y + 1, [("$0.014", "text b"), (" charged", "muted"), DOT, ("meter ledger", "muted")])
    _strip(s, a, b, 30, (0.01, "2.8k/200k"), [("cache ", "muted"), ("n/a", "muted b")],
           [("✓", "ok b"), (" done 9 s", "text")],
           [("$0.014", "text b"), (" charged", "muted"), DOT, ("cap ", "muted"), ("$4.63", "text"), (" left", "muted")])
    # ---- shared composer
    activity(s, 34, [(SPIN, "text b"), (" 1 streaming", "text b"), DOT, ("1 loading", "text"), DOT, ("1 done", "text")],
             [("to ", "muted"), ("all 3 panes", "warn b"), DOT, ("^X g", "text b"), (" one pane", "muted")])
    s.join(39, 34, 0b0001)
    s.join(79, 34, 0b0001)
    composer(s, 35, ["Each of you: name the one test you would add first."])
    s.hline(38, 0, W - 1, "faint")
    footer(s, "bypass", "compose", [("enter", "send to all 3"), ("^X o", "next pane"), ("^X z", "zoom"), ("^X g", "one pane")])
    return s


def split2(tier: str) -> Screen:
    s = Screen(W, H, tier)
    topbar(s, [(1, "pair", "work", ""), (2, "codex", "need", ""), (3, "grok", "done", "")], 0)
    s.vline(59, 1, 33)
    P = [(1, 58), (61, 118)]
    # ---- pane 1: claude, streaming
    a, b = P[0]
    _pane(s, a, b, 1, "claude", "Opus 5.5 [1M] · Anthropic", "plan", "bypass", True, "2.1.325 · standard")
    y = 4
    if s.color:
        s.fill(0, y, 58, y + 1, "raised")
    for i in range(2):
        s.put(a, y + i, "▌", S("text"))
    s.put(a + 2, y, "you", S("text b"))
    s.rput(b, y, "turn 3 · 12:41", S("muted"))
    prose(s, a + 2, y + 1, "Add a --json flag to `muster agents`, with a test.")
    y += 3
    s.put(a, y, "◆", S("muted"))
    s.put(a + 2, y, "claude", S("text b"))
    y += 1
    y = tool(s, a + 2, b, y, False, "read", "crates/muster/src/main.rs", "212 lines", "ok", verbw=7)
    y = tool(s, a + 2, b, y, True, "edit", "crates/muster/src/main.rs", "+5 −1", "ok", verbw=7)
    y = diffline(s, a + 2, b, y, 40, "-", "    Agents,")
    y = diffline(s, a + 2, b, y, 40, "+", [("    ", "text"), ("/// List agents. --json: one object each.", CM)])
    y = diffline(s, a + 2, b, y, 41, "+", "    Agents { #[arg(long)] json: bool },")
    y = tool(s, a + 2, b, y, False, "edit", "…/tests/agents_json.rs", "new · +21", "ok", verbw=7)
    y = tool(s, a + 2, b, y, False, "run", "cargo test -p muster agents_json", "3.2 s", "ok", verbw=7)
    y += 1
    prose(s, a + 2, y, "The flag is in and the test passes. `muster agents")
    prose(s, a + 2, y + 1, "--json` prints one object per agent. Next, the where")
    x = prose(s, a + 2, y + 2, "column you asked for")
    s.put(x, y + 2, "▍", S("text"))
    _strip(s, a, b, 30, (0.21, "214k/1M"),
           [("cache ", "muted"), ("HOT", "ok b"), (" 98% read", "text"), DOT, ("in ", "muted"), ("4.2k", "text"), (" out ", "muted"),
            ("1.5k", "text")],
           [(SPIN, "text b"), (" 38 tok/s", "text")],
           [("$0", "text b"), DOT, ("~$0.42", "text i"), (" turn", "muted"), DOT, ("5h ", "muted"), ("5%", "text"),
            (" week ", "muted"), ("6%", "text"), DOT, ("+26", "ok b"), (" ", "text"), ("−1", "bad b")])
    # ---- pane 2: codex reviewing the same worktree, waiting for an answer
    a, b = P[1]
    _pane(s, a, b, 2, "codex", "gpt-6-astra · high · OpenAI", "plan", "ask", False, "0.167.2 · default")
    y = 4
    if s.color:
        s.fill(60, y, 119, y + 1, "raised")
    for i in range(2):
        s.put(a, y + i, "▌", S("text"))
    s.put(a + 2, y, "you", S("text b"))
    s.rput(b, y, "turn 2 · 12:39", S("muted"))
    prose(s, a + 2, y + 1, "Review what claude changes, file by file.")
    y += 3
    s.put(a, y, "◆", S("muted"))
    s.put(a + 2, y, "codex", S("text b"))
    y += 1
    y = tool(s, a + 2, b, y, False, "run", "git diff --stat", "0.1 s", "ok", verbw=7)
    y = tool(s, a + 2, b, y, False, "read", "crates/muster/src/main.rs", "217 lines", "ok", verbw=7)
    y += 1
    for ln in ["`main.rs`: the flag parses, and `json` is passed down.", "One thing to check: `Agents { json }` is matched",
               "before `Routes`, so `muster agents --json routes` is an", "error, which is right. I'd run the tests in a clean",
               "tree to be sure."]:
        prose(s, a + 2, y, ln)
        y += 1
    y += 1
    y = tool(s, a + 2, b, y, False, "run", "git stash -u && cargo test", "waiting for you", "wait", verbw=7)
    y += 1
    s.put(a + 2, y, "!", S("warn b"))
    segs(s, a + 4, y, [("codex asks to run a command.", "text b")])
    segs(s, a + 4, y + 1, hints(("^X o", "focus this pane"), ("y", "allow"), ("n", "reject")))
    _strip(s, a, b, 30, (0.75, "196k/258k"),
           [("cache ", "muted"), ("HOT", "ok b"), (" 99% read", "text"), DOT, ("in ", "muted"), ("2.1k", "text"), (" out ", "muted"),
            ("310", "text")],
           [("!", "warn b"), (" needs you 0:42", "text")],
           [("$0", "text b"), DOT, ("~$1.20", "text i"), (" session", "muted"), DOT, ("5h ", "muted"), ("34%", "text"),
            (" week ", "muted"), ("12%", "text")])
    activity(s, 34, [(SPIN, "text b"), (" 1 streaming", "text b"), DOT, ("1 needs you", "warn b")],
             [("to ", "muted"), ("1 claude", "text b"), DOT, ("^X g", "text b"), (" all panes", "muted")])
    s.join(59, 34, 0b0001)
    composer(s, 35, [], placeholder="Message claude.  ^X o moves to the next pane.")
    s.hline(38, 0, W - 1, "faint")
    footer(s, "bypass", "compose", [("enter", "queue"), ("^X o", "next pane"), ("^X z", "zoom"), ("^X s", "add pane"),
                                    ("^C", "interrupt")])
    return s


if __name__ == "__main__":
    import sys
    name = sys.argv[1] if len(sys.argv) > 1 else "session"
    args = sys.argv[2:]
    fn = globals()[name]
    for i, row in enumerate(fn("plain", *args).to_text().split("\n")):
        print(f"{i:2d}|{row}|")
