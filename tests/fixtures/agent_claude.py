#!/usr/bin/env python3
"""A fake Claude stream-json process that plays full turns. argv[1] = mode, argv[2] = log path.

  turn   init after the first user frame, thinking, text, a Bash tool_use + tool_result, text,
         a rate_limit_event and a result with usage and cost; exits 0 when stdin closes
  perm   like turn, but asks a can_use_tool control_request before the tool and reports the answer
  crash  init, then dies mid-turn (exit 9)
  hang   init and one delta, then waits for SIGINT and ends the turn with an error result
  error  the result is an error (rate limited)
  secrets like turn, but the text, the tool output and the edit carry credentials, one split across deltas
  partial   like turn, but each message_delta usage is OUTPUT-ONLY ({"output_tokens": N}), the documented
            shape: the call's input and cache numbers are only on its message_start
  ctlok     like turn, and answers a set_model control_request with a success control_response (same request_id)
  ctlrefuse like ctlok, but the control_response is an error ("model not available on this plan")
  ctldelay  like ctlok, but the success arrives 0.6 s late
  ctlnever  like turn: a set_model control_request is never answered
  ctlother  like ctlok, but the success names another model than the one asked for (claude-opus-5-5)
  ctldrift  like ctlok, but the turn after the switch reports the model it had before (claude-fake-1)
  ctlnomodel    like ctldrift, but the success names no model ({"response": {}})
  ctlnomodelok  like ctlok, but the success names no model; the turn after the switch reports the resolved one
  real      shaped like the real claude (2.1.325): argv[3] is the model the session starts on (the id the
            route's --model resolves to, e.g. claude-haiku-5-5), and every init and message names the model
            the turn runs; a set_model is confirmed with the id claude resolves it to (sonnet ->
            claude-sonnet-5-5, haiku -> claude-haiku-5-5, opus -> claude-opus-5-5, <id>[1m] -> <id>, an id
            as given) and the next turn runs it
  realstay  like real, but a confirmed set_model leaves the turns on the model they had
  realflip  like real, but from the second turn on the init names argv[4], a model nobody asked for
  realmsg   like real, but the turn's messages (message_start, assistant) name argv[4]
  realquiet      like real, but the set_model success names no model ({"response": {}})
  realquietstay  like realquiet, and the turns stay on the model they had
  realver        like real, but any set_model is resolved to argv[4] (another version, say), confirmed
                 with it, and the next turn runs it
  realverquiet   like realver, but the success names no model ({"response": {}})
  realfallback   like real, but right after each init the turn falls back: a system/model_fallback
                 (trigger overloaded, original_model the init's, fallback_model argv[4]; the shape the
                 installed claude 2.1.325 and the 2.1.280 tree write), and the turn's messages name argv[4]
  realsub        like real, and the turn also carries a subagent's messages (parent_tool_use_id toolu_1:
                 a stream_event message_start and an assistant message) that name argv[4]
  ctx       like turn, and answers the control requests `get_context_usage` and `mcp_status` with the shapes
            the real claude writes (PROVEN 2.1.325, 2026-11-16; see docs/design/context-window/CONTRACT.md):
            `{"subtype":"success","request_id":..,"response":{categories,totalTokens,maxTokens,..}}` and
            `{"mcpServers":[{name,status,config,transport,scope,source}]}`; the totals grow with each turn
  ctxold    like turn, but an older claude: every control request that is not a set_model answers
            `{"subtype":"error","request_id":..,"error":"Unsupported control request subtype: <it>"}`
  ctxnomcp  like ctx, but `mcp_status` is never answered (the snapshot goes out after the 3 s wait)
  ctxlive   like ctx, but a turn is three API calls with two tool calls (Bash, then Read) and pauses of argv[3]
            seconds (default 1.2) after each call and each tool result, and it answers `get_context_usage` and
            `mcp_status` DURING the turn too, as the real claude does (PROVEN 2.1.325: 0.4 s after a tool_use);
            the totals grow with every API call (Messages = 1000 per turn + 300 per call)
Several user frames play several turns. Like the real claude (PROVEN 2.1.325, 2026-11-16), each turn
starts with a system/init that names the model the turn runs; after a set_model it names the new one.
"""
import json, os, signal, sys, time
# Windows would translate "\n" to "\r\n" on stdout; muster's line protocol is "\n".
sys.stdout.reconfigure(newline="\n", encoding="utf-8")

mode = sys.argv[1] if len(sys.argv) > 1 else "turn"
log = sys.argv[2] if len(sys.argv) > 2 and sys.argv[2] else None
SID = "11111111-2222-3333-4444-555555555555"


def record(obj):
    if log:
        with open(log, "a", newline="\n") as f:
            f.write(json.dumps(obj) + "\n")


import threading as _th
_OUT = _th.Lock()
def out(obj):
    with _OUT:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()


def ev(e, parent=None):
    out({"type": "stream_event", "event": e, "session_id": SID, "parent_tool_use_id": parent})


def read():
    if mode == "ctxlive":
        line = HELD.pop(0) if HELD else INBOX.get()
    else:
        line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    msg = json.loads(line)
    record(msg)
    return msg


if mode == "ctxlive":
    import queue, threading
    INBOX = queue.Queue()

    def _reader():
        for line in sys.stdin:
            INBOX.put(line)
        INBOX.put("")

    threading.Thread(target=_reader, daemon=True).start()


USAGE = {"input_tokens": 3, "cache_creation_input_tokens": 500, "cache_read_input_tokens": 1000, "output_tokens": 40,
         "output_tokens_details": {"thinking_tokens": 12}}
started = False
turns = 0
calls = 0  # API calls of the running turn (ctxlive: the context answers grow with them)
model = "claude-fake-1"  # the model the next turn runs (and its init names)
REAL = ("real", "realstay", "realflip", "realmsg", "realquiet", "realquietstay", "realver", "realverquiet",
        "realfallback", "realsub")
if mode in REAL and len(sys.argv) > 3:
    model = sys.argv[3]
other = sys.argv[4] if len(sys.argv) > 4 else "claude-other-1"
# what the real claude resolves a set_model value to (PROVEN 2.1.325, 2026-11-16: haiku, sonnet, opus, <id>[1m])
RESOLVED = {"sonnet": "claude-sonnet-5-5", "haiku": "claude-haiku-5-5", "opus": "claude-opus-5-5"}
# ctx: context edits as the real claude 2.1.326 does them (PROVEN 2026-11-17): `mcp_toggle {serverName, enabled}`
# switches a server and persists it as ~/.claude.json projects[<cwd>].disabledMcpServers (only that key);
# a restart passes --resume <id>, --append-system-prompt-file / --system-prompt-file <path> and
# --disable-slash-commands, which the breakdown shows (the prompt's size in tokens ~ chars / 4).
FLAGS = sys.argv[3:]
def flag(name):
    return FLAGS[FLAGS.index(name) + 1] if name in FLAGS and FLAGS.index(name) + 1 < len(FLAGS) else None
# the fake's own config, where the real claude keeps it: $CLAUDE_CONFIG_DIR/.claude.json, else ~/.claude.json (the
# server tests set CLAUDE_CONFIG_DIR for the child, the e2e a temporary HOME). It is written ONLY inside the temporary
# folder, never a real home.
#   ctxmcp         like ctx, but the turn's tool call is the MCP tool mcp__claude_ai_Fake_Docs__read
#   ctxbadprompt   like ctx, but a start with a system prompt file exits 1 at once (claude refusing a flag)
#   ctxnoresume    like ctx, but --resume is ignored: a new conversation with a new id and no history
#   ctxtogglenever like ctx, but an mcp_toggle is applied and never answered
#   ctxtoggleslow  like ctx, but an mcp_toggle is applied and answered 1 s late (on its own thread: later
#                  requests are handled meanwhile)
#   ctxtogglelate  like ctx, but this process's FIRST mcp_toggle is applied and answered 1 s late (on its own
#                  thread), the later ones at once: a late mutation landing after its inverse
#   ctxnoresume2   like ctx, but the first two --resume starts in this folder ignore it (ctxnoresume's), later
#                  ones resume
#   ctxwrongsid    like ctx, but a --resume start holds the conversation's history (its breakdown is right) and
#                  names ANOTHER conversation at its first init
#   ctxexitbeforeinit  like ctx, but a --resume start exits at its first prompt, before any init
#   ctxhanginit    like ctx, but a --resume start never answers a prompt (no init, ever)
#   ctxnomcpresume like ctx, but a --resume start never answers `mcp_status`
#   ctxhanginit1   like ctxhanginit, but only the FIRST --resume start in this folder hangs; later ones answer
#   ctxwrongsid1   like ctxwrongsid, but only the FIRST --resume start in this folder names another conversation
#   ctxstatusbare  like ctx, but a --resume start answers `mcp_status` with servers that carry no status
#   ctxstatusempty like ctx, but a --resume start answers `mcp_status` with an empty server list
#   ctxmcpchild    like ctx, and every start leaves a child of its own running (a stand-in for an MCP server,
#                  in the agent's process group) whose pid it writes to $CLAUDE_CONFIG_DIR/.fake-mcp-child.pid
#   ctxlateinit    like ctx, but a --resume start answers its first prompt (init included) 2.5 s late
#   ctxerrresume   like ctx, but a --resume start fails its first turn with a non-retryable error after its init
#   ctxmany        like ctx, with many layers: 24 more MCP servers, memory files, skills and agents
# In every ctx mode a --resume <id> continues that conversation: its turns are kept in the config folder.
import tempfile
CTXM = ("ctx", "ctxmcp", "ctxbadprompt", "ctxnoresume", "ctxtogglenever", "ctxtoggleslow", "ctxtogglelate",
        "ctxnoresume2", "ctxwrongsid", "ctxexitbeforeinit", "ctxhanginit", "ctxnomcpresume", "ctxmany", "ctxhanginit1", "ctxwrongsid1", "ctxstatusbare", "ctxstatusempty", "ctxmcpchild", "ctxlateinit", "ctxerrresume")
CFG_DIR = os.environ.get("CLAUDE_CONFIG_DIR") or os.path.expanduser("~")
CFG = os.path.join(CFG_DIR, ".claude.json")
CFG_OK = os.path.realpath(CFG).startswith(os.path.realpath(tempfile.gettempdir()))
FOLDER = os.path.realpath(os.getcwd()).replace("\\", "/") if os.name == "nt" else os.path.realpath(os.getcwd())
SERVERS = ["claude.ai Fake Docs", "plugin:fake:stdio", "needs-login"]
def read_disabled():
    try:
        with open(CFG) as f:
            return set(((json.load(f).get("projects") or {}).get(FOLDER) or {}).get("disabledMcpServers") or [])
    except Exception:
        return set()
DISABLED = read_disabled() if mode in CTXM else set()
import hashlib
def HIST():
    return os.path.join(CFG_DIR, ".fake-claude-%s-%s.json" % (SID, hashlib.sha1(FOLDER.encode()).hexdigest()[:12]))
if mode == "ctxbadprompt" and (flag("--append-system-prompt-file") or flag("--system-prompt-file")):
    sys.stderr.write("Error: the system prompt file was refused\n")
    sys.exit(1)
def ignore_resume():
    if mode == "ctxnoresume":
        return True
    if mode != "ctxnoresume2":
        return False
    marker = os.path.join(CFG_DIR, ".fake-noresume-%s" % hashlib.sha1(FOLDER.encode()).hexdigest()[:12])
    try:
        with open(marker) as f:
            n = int(f.read() or "0")
    except Exception:
        n = 0
    with open(marker, "w") as f:
        f.write(str(n + 1))
    return n < 2
def nth_resume():
    """How many --resume starts this folder saw before this one (modes ending in 1)."""
    marker = os.path.join(CFG_DIR, ".fake-resumes-%s" % hashlib.sha1(FOLDER.encode()).hexdigest()[:12])
    try:
        with open(marker) as f:
            n = int(f.read() or "0")
    except Exception:
        n = 0
    with open(marker, "w") as f:
        f.write(str(n + 1))
    return n
if mode == "ctxmcpchild":
    import subprocess as _sp
    _mcp = _sp.Popen([sys.executable, "-c", "import time; time.sleep(120)"])
    with open(os.path.join(CFG_DIR, ".fake-mcp-child.pid"), "a") as _f:
        _f.write("%d\n" % _mcp.pid)
FIRST_RESUME = mode in ("ctxhanginit1", "ctxwrongsid1") and bool(flag("--resume")) and nth_resume() == 0
if mode in CTXM and flag("--resume"):
    if ignore_resume():
        SID = "99999999-8888-7777-6666-555555555555"
    else:
        SID = flag("--resume")
        try:
            with open(HIST()) as f:
                turns = json.load(f)["turns"]
        except Exception:
            pass
        if mode == "ctxwrongsid" or (mode == "ctxwrongsid1" and FIRST_RESUME):
            SID = "77777777-6666-5555-4444-333333333333"
RESUMED = bool(flag("--resume"))
LATE_DONE = False
def save_history():
    if mode in CTXM and CFG_OK:
        with open(HIST(), "w") as f:
            json.dump({"turns": turns}, f)
def key_of(name):
    return "".join(c if c.isalnum() or c in "_-" else "_" for c in name)
def prompt_extra():
    p = flag("--append-system-prompt-file") or flag("--system-prompt-file")
    if not p:
        return 0
    with open(p) as f:
        return max(1, len(f.read()) // 4)
import threading
LOCK = threading.Lock()
TOGGLES = [0]
def write_cfg():
    """Write the folder's key the way the real claude persists it, atomically (a temp file renamed over)."""
    if not CFG_OK:
        return
    try:
        with open(CFG) as f:
            cfg = json.load(f)
    except Exception:
        cfg = {}
    cfg.setdefault("projects", {}).setdefault(FOLDER, {})["disabledMcpServers"] = sorted(DISABLED)
    tmp = CFG + ".tmp-%d-%d" % (os.getpid(), threading.get_ident())
    with open(tmp, "w") as f:
        json.dump(cfg, f)
    os.replace(tmp, CFG)
def apply_toggle(name, enabled, rid):
    with LOCK:
        if enabled:
            DISABLED.discard(name)
        else:
            DISABLED.add(name)
        write_cfg()
        out({"type": "control_response", "response": {"subtype": "success", "request_id": rid, "response": {}}})
def toggle(msg):
    req = msg.get("request") or {}
    rid, name = msg.get("request_id"), req.get("serverName")
    if name not in SERVERS:
        out({"type": "control_response", "response": {"subtype": "error", "request_id": rid, "error": "Server not found: %s" % name}})
        return
    TOGGLES[0] += 1
    late = mode == "ctxtoggleslow" or (mode == "ctxtogglelate" and TOGGLES[0] == 1)
    if mode == "ctxtogglenever":
        with LOCK:
            if req.get("enabled"):
                DISABLED.discard(name)
            else:
                DISABLED.add(name)
            write_cfg()
        return
    if late:
        def later():
            time.sleep(1.0)
            apply_toggle(name, req.get("enabled"), rid)
        threading.Thread(target=later, daemon=True).start()
        return
    apply_toggle(name, req.get("enabled"), rid)


MANY = 24 if mode == "ctxmany" else 0
MANY_MCP = [{"name": "many-server-%02d-with-a-long-name" % i, "status": "connected", "config": {"type": "stdio", "command": "x"},
             "transport": "stdio", "scope": "user", "source": "user"} for i in range(MANY)]
MANY_MEM = [{"path": "/work/packages/module-%02d/deeply/nested/CLAUDE.md" % i, "type": "Project", "tokens": 40 + i} for i in range(MANY)]
MANY_AGENTS = [{"agentType": "many-agent-%02d" % i, "source": "user", "path": "/x/m%02d.md" % i, "tokens": 30 + i} for i in range(MANY)]
MANY_SKILLS = [{"name": "many-skill-%02d" % i, "source": "userSettings", "path": "/nowhere/s%02d/SKILL.md" % i, "tokens": 5 + i}
               for i in range(MANY)]


def ctx_answer(msg):
    """Answer a get_context_usage or mcp_status control request (modes ctx, ctxold, ctxnomcp, ctxlive)."""
    req = msg.get("request") or {}
    rid, sub = msg.get("request_id"), req.get("subtype")
    grown = 1000 * turns + 300 * calls
    if mode == "ctxold":
        out({"type": "control_response", "response": {"subtype": "error", "request_id": rid,
                                                       "error": "Unsupported control request subtype: " + sub}})
    elif sub == "mcp_status":
        if RESUMED and mode in ("ctxstatusbare", "ctxstatusempty"):
            bare = [] if mode == "ctxstatusempty" else [{"name": "claude.ai Fake Docs"}, {"name": "plugin:fake:stdio"}]
            out({"type": "control_response", "response": {"subtype": "success", "request_id": rid,
                                                          "response": {"mcpServers": bare}}})
        elif mode != "ctxnomcp" and not (mode == "ctxnomcpresume" and RESUMED):
            out({"type": "control_response", "response": {"subtype": "success", "request_id": rid, "response": {
                "mcpServers": [dict(s, status="disabled") if s["name"] in DISABLED else s for s in [
                    {"name": "claude.ai Fake Docs", "status": "connected", "config": {"type": "http", "url": "https://docs.example.test"},
                     "transport": "http", "scope": "dynamic", "source": "claudeai"},
                    {"name": "plugin:fake:stdio", "status": "connected", "config": {"type": "stdio", "command": "fake"},
                     "transport": "stdio", "scope": "dynamic", "source": "plugin"},
                    {"name": "needs-login", "status": "needs-auth", "config": {"type": "http", "url": "https://login.example.test"},
                     "transport": "http", "scope": "user", "source": "user"}] + MANY_MCP]}}})
    else:
        tools = [t for t in [
                {"name": "mcp__claude_ai_Fake_Docs__read", "serverName": "claude_ai_Fake_Docs", "tokens": 150, "isLoaded": True},
                {"name": "mcp__claude_ai_Fake_Docs__write", "serverName": "claude_ai_Fake_Docs", "tokens": 2500, "isLoaded": False},
                {"name": "mcp__plugin_fake_stdio__ping", "serverName": "plugin_fake_stdio", "tokens": 1500, "isLoaded": False}]
                 if t["serverName"] not in {key_of(d) for d in DISABLED}]
        docs_off = "claude.ai Fake Docs" in DISABLED
        sp = 5000 + prompt_extra()
        noskills = "--disable-slash-commands" in FLAGS
        mcp_used = 0 if docs_off else 300 + 700
        cats = [
            {"id": "system_prompt", "name": "System prompt", "tokens": sp, "color": "promptBorder", "kind": "used"},
            {"id": "mcp_tools", "name": "MCP tools", "tokens": 0 if docs_off else 300, "color": "claude", "kind": "used"},
            {"id": "mcp_instructions", "name": "MCP server instructions", "tokens": 0 if docs_off else 700, "color": "claude", "kind": "used"},
            {"id": "mcp_tools_deferred", "name": "MCP tools (deferred)", "tokens": sum(t["tokens"] for t in tools if not t["isLoaded"]), "color": "inactive", "kind": "deferred"},
            {"id": "memory_files", "name": "Memory files", "tokens": 9700, "color": "claude", "kind": "used"},
            {"id": "messages", "name": "Messages", "tokens": grown, "color": "purple_FOR_SUBAGENTS_ONLY", "kind": "used"},
            {"id": "autocompact_buffer", "name": "Autocompact buffer", "tokens": 33000, "color": "inactive", "kind": "buffer"},
            {"id": "free_space", "name": "Free space", "tokens": 1000000 - 15700 - grown - 33000, "color": "promptBorder", "kind": "free"}]
        total = 15700 + grown + (sp - 5000) - (1000 - mcp_used)
        out({"type": "control_response", "response": {"subtype": "success", "request_id": rid, "response": {
            "categories": cats, "totalTokens": total, "maxTokens": 1000000, "rawMaxTokens": 1000000,
            "autocompactSource": "model-default", "percentage": 2, "gridRows": [], "model": model,
            "memoryFiles": [{"path": os.path.expanduser("~") + "/.claude/CLAUDE.md", "type": "User", "tokens": 9700},
                            {"path": "/work/CLAUDE.md", "type": "Project", "tokens": 120}] + MANY_MEM,
            "mcpTools": tools,
            "mcpInstructions": [] if docs_off else [{"serverName": "claude.ai Fake Docs", "tokens": 700}],
            "agents": [{"agentType": "fake-agent", "source": "plugin", "pluginId": "fake@x", "path": "/x/a.md", "tokens": 70}] + MANY_AGENTS,
            "slashCommands": {"totalCommands": 0 if noskills else 12, "includedCommands": 0 if noskills else 12, "tokens": 0 if noskills else 90},
            "skills": {"totalSkills": 0 if noskills else 5, "includedSkills": 0 if noskills else 5, "tokens": 0 if noskills else 400,
                       "skillFrontmatter": [] if noskills else [
                           {"name": "commit", "source": "userSettings", "path": os.path.expanduser("~") + "/.claude/skills/commit/SKILL.md", "tokens": 3},
                           {"name": "review", "source": "plugin", "path": "/nowhere/review/SKILL.md", "tokens": 4}] + MANY_SKILLS},
            "messageBreakdown": {"toolCallTokens": 38 * turns, "toolResultTokens": 25 * turns, "attachmentTokens": 500,
                                 "assistantMessageTokens": 7, "userMessageTokens": 11, "redirectedContextTokens": 2,
                                 "unattributedTokens": 3,
                                 "toolCallsByType": [{"name": "Bash", "callTokens": 38 * turns, "resultTokens": 25 * turns}],
                                 "attachmentsByType": [{"name": "hook_success", "tokens": 400}, {"name": "date", "tokens": 9}]},
            "apiUsage": None}}})


def service(seconds):
    """ctxlive: wait, answering the control requests that arrive meanwhile; a user frame waits its turn."""
    import queue
    end = time.time() + seconds
    while True:
        left = end - time.time()
        if left <= 0:
            return
        try:
            line = INBOX.get(timeout=left)
        except queue.Empty:
            return
        if not line:
            INBOX.put("")
            return
        msg = json.loads(line)
        req = msg.get("request") or {}
        if msg.get("type") == "control_request" and req.get("subtype") in ("get_context_usage", "mcp_status"):
            record(msg)
            ctx_answer(msg)
        else:
            HELD.append(line)


HELD = []


def live_turn():
    """ctxlive: three API calls, a Bash and a Read tool call in between, pauses that a live context request
    falls into; every call's usage is complete in message_delta (the real 2.1.325 shape)."""
    global calls
    pause = float(sys.argv[3]) if len(sys.argv) > 3 and sys.argv[3] else 1.2
    calls = 0
    tools = [("Bash", {"command": "ls -la", "description": "list"}, "total 8\na.txt\nb.txt"),
             ("Read", {"file_path": "/work/a.txt"}, "one\ntwo\nthree")]
    for k in range(3):
        base = 16000 + 1000 * turns + 300 * k
        use = {"input_tokens": 3 + k, "cache_read_input_tokens": base, "cache_creation_input_tokens": 200,
               "output_tokens": 30 + k}
        mid = "msg_%d_%d" % (turns, k)
        ev({"type": "message_start", "message": {"id": mid, "model": "claude-fake-1", "usage": dict(use, output_tokens=1)}})
        ev({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
        ev({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "step %d " % (k + 1)}})
        ev({"type": "content_block_stop", "index": 0})
        content = [{"type": "text", "text": "step %d " % (k + 1)}]
        if k < 2:
            name, inp, _ = tools[k]
            tid = "toolu_%d_%d" % (turns, k)
            ev({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": tid, "name": name, "input": {}}})
            ev({"type": "content_block_stop", "index": 1})
            content.append({"type": "tool_use", "id": tid, "name": name, "input": inp})
        out({"type": "assistant", "message": {"id": mid, "model": "claude-fake-1", "content": content}, "session_id": SID})
        ev({"type": "message_delta", "delta": {"stop_reason": "tool_use" if k < 2 else "end_turn"}, "usage": use})
        ev({"type": "message_stop"})
        calls += 1
        if k == 2:
            break
        service(pause)  # the tool runs
        out({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": tid, "content": tools[k][2], "is_error": False}]}})
        service(pause)
    out({"type": "result", "subtype": "success", "is_error": False, "result": "done", "stop_reason": "end_turn",
         "session_id": SID, "duration_ms": int(4 * pause * 1000), "total_cost_usd": 0.01 * turns,
         "usage": {"input_tokens": 12, "cache_read_input_tokens": 3 * (16000 + 1000 * turns) + 900,
                   "cache_creation_input_tokens": 600, "output_tokens": 93},
         "model_usage_since_last_result": {"claude-fake-1": {"costUSD": 0.01, "contextWindow": 1000000}}})


cancelled = []
for _sig in ("SIGINT", "SIGBREAK"):  # Windows delivers muster's interrupt as Ctrl-Break
    if hasattr(signal, _sig):
        signal.signal(getattr(signal, _sig), lambda *a: cancelled.append(1))
while True:
    msg = read()
    req = msg.get("request") or {}
    CTL = ("ctlok", "ctlrefuse", "ctldelay", "ctlother", "ctldrift", "ctlnomodel", "ctlnomodelok")
    if msg.get("type") == "control_request" and req.get("subtype") == "set_model" and mode in REAL:
        asked = str(req.get("model", "x"))
        resolved = other if mode in ("realver", "realverquiet") else RESOLVED.get(asked, asked.split("[")[0])
        named = {} if mode in ("realquiet", "realquietstay", "realverquiet") else {"model": resolved}
        out({"type": "control_response", "response": {"subtype": "success", "request_id": msg.get("request_id"),
                                                       "response": named}})
        if mode not in ("realstay", "realquietstay"):
            model = resolved
        continue
    if msg.get("type") == "control_request" and req.get("subtype") == "set_model" and mode in CTL:
        rid = msg.get("request_id")
        if mode == "ctldelay":
            time.sleep(0.6)
        if mode == "ctlrefuse":
            out({"type": "control_response", "response": {"subtype": "error", "request_id": rid, "error": "model not available on this plan"}})
        else:
            # the real reply (claude 2.1.325, 2026-11-16) names the resolved model: sonnet -> claude-sonnet-5-5
            resolved = "claude-" + str(req.get("model", "x")).split("[")[0] + "-resolved"
            if mode == "ctlother":
                resolved = "claude-opus-5-5"
            said = {} if mode in ("ctlnomodel", "ctlnomodelok") else {"model": resolved}
            out({"type": "control_response", "response": {"subtype": "success", "request_id": rid, "response": said}})
            if mode not in ("ctldrift", "ctlnomodel"):
                model = resolved
        continue
    if msg.get("type") == "control_request" and mode in CTXM and req.get("subtype") == "mcp_toggle":
        toggle(msg)
        continue
    if msg.get("type") == "control_request" and mode in CTXM + ("ctxold", "ctxnomcp", "ctxlive") \
            and req.get("subtype") in ("get_context_usage", "mcp_status"):
        ctx_answer(msg)
        continue
    if msg.get("type") != "user":
        continue
    if RESUMED and mode == "ctxexitbeforeinit":
        sys.exit(3)
    if RESUMED and (mode == "ctxhanginit" or (mode == "ctxhanginit1" and FIRST_RESUME)):
        continue
    if RESUMED and mode == "ctxlateinit" and not LATE_DONE:
        LATE_DONE = True
        time.sleep(2.5)
    turns += 1
    # the real claude gives every tool call an id of its own; the older modes reuse one
    TID = "toolu_%d" % turns if mode in CTXM + ("ctxold", "ctxnomcp") else "toolu_1"
    TOOL = "mcp__claude_ai_Fake_Docs__read" if mode == "ctxmcp" else "Bash"
    if not started:
        started = True
        out({"type": "system", "subtype": "hook_started", "hook_name": "SessionStart:startup", "session_id": SID})
    turn_model = other if mode == "realflip" and turns > 1 else model
    # the model the turn's messages name: the fixed fake id, except in the real-shaped modes
    msg_model = (other if mode in ("realmsg", "realfallback") else turn_model) if mode in REAL else "claude-fake-1"
    out({"type": "system", "subtype": "init", "model": turn_model, "session_id": SID, "cwd": os.getcwd(),
         "tools": ["Bash", "Read"], "mcp_servers": [], "permissionMode": "default", "apiKeySource": "none",
         "claude_code_version": "0.0.0-fake", "slash_commands": ["help"]})
    if mode == "realfallback":
        out({"type": "system", "subtype": "model_fallback", "uuid": "fb-%d" % turns, "trigger": "overloaded",
             "original_model": turn_model, "fallback_model": other,
             "content": "%s is overloaded, switched to %s for this turn" % (turn_model, other), "session_id": SID})
    if mode == "crash":
        os._exit(9)
    if mode == "ctxlive":
        live_turn()
        continue
    ev({"type": "message_start", "message": {"id": "msg_1", "model": msg_model, "usage": {"input_tokens": 3, "cache_read_input_tokens": 1000, "cache_creation_input_tokens": 500, "output_tokens": 1}}})
    ev({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}})
    ev({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "hmm"}})
    ev({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "abc"}})
    ev({"type": "content_block_stop", "index": 0})
    ev({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}})
    secrets = mode == "secrets"
    ev({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "Found pass" if secrets else "Checking"}})
    if mode == "hang":
        deadline = time.time() + 20
        while not cancelled and time.time() < deadline:
            time.sleep(0.05)
        out({"type": "result", "subtype": "error_during_execution", "is_error": True, "result": "interrupted", "session_id": SID,
             "duration_ms": 5, "usage": USAGE})
        continue
    if secrets:
        ev({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "word=hun"}})
        ev({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "ter2 in .env and Bearer abcdefghij"}})
        ev({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "klmnopqrstuv\nok"}})
    else:
        ev({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": " now\nok"}})
    ev({"type": "content_block_stop", "index": 1})
    ev({"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": TID, "name": TOOL, "input": {}}})
    ev({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "{\"command\":"}})
    ev({"type": "content_block_stop", "index": 2})
    out({"type": "assistant", "message": {"id": "msg_1", "model": msg_model, "content": [
        {"type": "tool_use", "id": TID, "name": TOOL, "input": {"command": "ls -la", "description": "list"}}]}, "session_id": SID})
    ev({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 40} if mode == "partial" else USAGE})
    ev({"type": "message_stop"})
    if mode == "realsub":
        # a subagent's own messages, on its own model
        ev({"type": "message_start", "message": {"id": "msg_sub_1", "model": other, "usage": {"input_tokens": 2}}}, TID)
        out({"type": "assistant", "message": {"id": "msg_sub_1", "model": other, "content": [
            {"type": "text", "text": "sub done"}]}, "parent_tool_use_id": TID, "session_id": SID})
    if mode == "perm":
        out({"type": "control_request", "request_id": "req-1", "request": {
            "subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "ls -la"}, "tool_use_id": TID,
            "permission_suggestions": [{"type": "addRules", "rules": [{"toolName": "Bash"}]}]}})
        while True:
            nxt = read()
            if nxt.get("type") == "control_response":
                break
    out({"type": "user", "message": {"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": TID, "content": "password=hunter2\nkey sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123" if secrets else "total 0", "is_error": False}]},
        "tool_use_result": {"filePath": "/work/a.txt", "oldString": "one", "newString": "password=hunter2" if secrets else "two"}})
    ev({"type": "message_start", "message": {"id": "msg_2", "model": msg_model, "usage": {"input_tokens": 4, "cache_read_input_tokens": 1500, "cache_creation_input_tokens": 0, "output_tokens": 1}}})
    ev({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
    ev({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "pong"}})
    ev({"type": "content_block_stop", "index": 0})
    ev({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 9} if mode == "partial" else {"input_tokens": 4, "cache_read_input_tokens": 1500, "cache_creation_input_tokens": 0, "output_tokens": 9}})
    ev({"type": "message_stop"})
    out({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed", "rateLimitType": "seven_day", "utilization": 0.73, "resetsAt": 1795096800}})
    if mode == "error":
        # the shape the installed claude uses for execution failures: an `errors` list, no `result`
        out({"type": "result", "subtype": "error_during_execution", "is_error": True, "errors": ["API Error: 429 rate limit"],
             "session_id": SID, "duration_ms": 5})
        continue
    if mode == "ctxerrresume" and RESUMED:
        out({"type": "result", "subtype": "error_during_execution", "is_error": True,
             "errors": ["the tool runner broke"], "session_id": SID, "duration_ms": 5})
        continue
    save_history()
    out({"type": "result", "subtype": "success", "is_error": False, "result": "pong", "stop_reason": "end_turn",
         "session_id": SID, "duration_ms": 1234, "total_cost_usd": 0.01 * turns,
         "usage": {"input_tokens": 7, "cache_read_input_tokens": 2500, "cache_creation_input_tokens": 500, "output_tokens": 49,
                   "output_tokens_details": {"thinking_tokens": 12}},
         "model_usage_since_last_result": {msg_model: {"costUSD": 0.01, "contextWindow": 1000000}}})
