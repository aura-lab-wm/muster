#!/usr/bin/env python3
"""A fake `codex app-server` that plays full turns. argv[1] = mode, argv[2] = log path.

  turn      thread/start, turn/start, reasoning + message deltas, a command item with output, a file
            change, a plan, token usage, rate limits and turn/completed
  completedreasoning  adds a reasoning summary that arrives only in the completed item
  approval  asks item/commandExecution/requestApproval first and reports the decision
  crash     starts the turn and dies (exit 5)
  failed    turn/completed with status failed
  reroute   like turn, but right after the turn starts codex reroutes it (model/rerouted, as codex
            0.167.2 sends it) from the thread's model to argv[3] (default gpt-fake-rerouted)
  reroutesame  like reroute, but toModel is the thread's own model
  tools     like turn, plus an MCP tool call (started and completed), a web search and a dynamic tool call
            that arrive only complete, and an item type nobody maps (as codex 0.167.2's schema names them)
  ctx       like turn, but it also answers what muster asks about the context with no model call, in the
            shapes codex-cli 0.167.2 answered on a real login (2026-11-16; every value here is fake):
            `config/read` (an auto-compact limit, and a fake secret in an MCP env muster must never copy),
            `skills/list`, `mcpServerStatus/list` in two pages, `thread/start` with `instructionSources`,
            `mcpServer/startupStatus/updated` notices, a bigger `last` usage, and `skills/changed` after
            the first turn (the next `skills/list` answers one more enabled skill)
  ctxslow   like ctx, but the turn reports a first usage, waits 1.5 s, then goes on
  ctxerr    like turn, but those inventory requests are refused as an older codex would (-32601)
  compact   like ctx, but the turn compacts its context (a `contextCompaction` item: codex 0.167.2
            sends it to v2 clients instead of the deprecated `thread/compacted`)
  ctxcalls  like ctx, but the turn makes two model calls, each reported as Codex does (`total` is
            the thread's cumulative usage, `last` the call's own), with the numbers a real codex turn
            sent on 2026-11-15: the turn's cache read (38144) is more than the second call's context
  live      like turn, with the numbers of a live gpt-6.2-astra turn (2026-11-28, python-slugify):
            inputTokens 205218 of which cachedInputTokens 168960, and NO cacheWriteInputTokens field
  writes    like turn, with OpenAI's documented example: inputTokens 12000 of which 4000 read from the
            cache (cachedInputTokens) and 7000 written to it (cacheWriteInputTokens)
Several turns work; the token totals are cumulative across them, as Codex's are.
"""
import json, os, sys
# Windows would translate "\n" to "\r\n" on stdout; muster's line protocol is "\n".
sys.stdout.reconfigure(newline="\n", encoding="utf-8")

mode = sys.argv[1] if len(sys.argv) > 1 else "turn"
log = sys.argv[2] if len(sys.argv) > 2 and sys.argv[2] else None
TID = "thread-1"


def record(obj):
    if log:
        with open(log, "a", newline="\n") as f:
            f.write(json.dumps(obj) + "\n")


def out(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


def note(method, params):
    out({"method": method, "params": params})


def read():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    msg = json.loads(line)
    record(msg)
    return msg


CTX = mode in ("ctx", "ctxslow", "compact", "ctxcalls")
CTXERR = mode == "ctxerr"
HOME = "/fake-codex-home"
skills_asked = 0


def item_id(base):
    # Keep the first turn's golden IDs. Each new operation has its own ID in the thread.
    return base if turns == 1 else f"{base}-{turns}"


def server(name, runtime, auth, tools, tools_error=None):
    return {"name": name, "runtimeStatus": runtime, "authStatus": auth, "pluginId": None,
            "httpOrigin": "https://FAKE-TOKEN-1@mcp.example.test" if name == "fake docs" else None,
            "serverInfo": None, "serverCapabilities": None, "toolListMeta": None,
            "tools": {t: {"name": t, "inputSchema": {"type": "object"}, "description": "a fake tool"} for t in tools},
            "toolsError": tools_error, "resources": [], "resourceTemplates": []}


def skill(name, enabled, scope="user"):
    return {"name": name, "description": "fake skill " + name, "enabled": enabled, "path": "/x/skills/" + name,
            "scope": scope, "shortDescription": None, "interface": None, "dependencies": None, "pluginId": None}


thread_model = "gpt-fake"
total = {"inputTokens": 0, "cachedInputTokens": 0, "cacheWriteInputTokens": 0, "outputTokens": 0, "reasoningOutputTokens": 0, "totalTokens": 0}
turns = 0
while True:
    msg = read()
    m = msg.get("method")
    if m == "initialize":
        out({"id": msg["id"], "result": {"userAgent": "fake-codex/0.0.1", "codexHome": HOME if CTX else "/x", "platformFamily": "unix", "platformOs": "macos"}})
    elif m == "thread/start":
        thread_model = msg["params"].get("model") or "gpt-fake"
        res = {"thread": {"id": TID}, "model": msg["params"].get("model") or "gpt-fake", "modelProvider": "openai",
               "approvalPolicy": "on-request", "sandbox": {"type": "workspaceWrite"}, "cwd": "/work", "reasoningEffort": "high"}
        if CTX:
            res["instructionSources"] = [HOME + "/AGENTS.md", "/work/AGENTS.md"]
        out({"id": msg["id"], "result": res})
        note("thread/started", {"thread": {"id": TID}})
        if CTX:
            for name in ("fake docs", "needs login", "broken"):
                note("mcpServer/startupStatus/updated", {"threadId": TID, "name": name, "status": "starting", "error": None, "failureReason": None})
            note("mcpServer/startupStatus/updated", {"threadId": TID, "name": "fake docs", "status": "ready", "error": None, "failureReason": None})
            note("mcpServer/startupStatus/updated", {"threadId": TID, "name": "broken", "status": "failed", "error": "spawn failed: FAKE-TOKEN-1", "failureReason": None})
    elif m in ("config/read", "skills/list", "mcpServerStatus/list") and CTXERR:
        out({"id": msg["id"], "error": {"code": -32601, "message": "unknown method " + m}})
    elif m == "config/read" and CTX:
        out({"id": msg["id"], "result": {"config": {"model": "gpt-fake", "model_context_window": None,
                                                    "model_auto_compact_token_limit": 200000,
                                                    "mcp_servers": {"fake docs": {"command": "fake-docs", "env": {"API_KEY": "FAKE-TOKEN-1"}}},
                                                    "developer_instructions": "FAKE-TOKEN-1"},
                                         "origins": {}, "layers": None}})
    elif m == "skills/list" and CTX:
        skills_asked += 1
        skills = [skill("alpha", True), skill("beta", True, "system"), skill("gamma", False)]
        if skills_asked > 1:
            skills.append(skill("delta", True, "repo"))
        out({"id": msg["id"], "result": {"data": [{"cwd": "/work", "errors": [], "skills": skills}]}})
    elif m == "mcpServerStatus/list" and CTX:
        if msg["params"].get("cursor") == "page-2":
            out({"id": msg["id"], "result": {"data": [server("broken", None, "unsupported", [], "spawn failed")], "nextCursor": None}})
        else:
            out({"id": msg["id"], "result": {"data": [server("fake docs", "connected", "bearerToken", ["read_page", "search"]),
                                                      server("needs login", "authenticationRequired", "notLoggedIn", [])],
                                             "nextCursor": "page-2"}})
    elif m == "turn/interrupt" and mode.startswith("earlycancel-"):
        out({"id": msg["id"], "result": {}})
        note("turn/completed", {"threadId": TID, "turn": {"id": msg["params"]["turnId"], "status": "interrupted"}})
    elif m == "turn/start":
        turns += 1
        turn_id = f"turn-{turns}"
        if mode.startswith("earlycancel-") and turns == 1:
            import time
            until = time.monotonic() + 10
            while not os.path.exists(log + ".release") and time.monotonic() < until:
                time.sleep(0.01)
            turn = {"id": turn_id, "status": "inProgress"}
            if mode == "earlycancel-notification":
                note("turn/started", {"threadId": TID, "turn": turn})
            out({"id": msg["id"], "result": {"turn": turn}})
            if mode == "earlycancel-response":
                note("turn/started", {"threadId": TID, "turn": turn})
            continue
        out({"id": msg["id"], "result": {"turn": {"id": turn_id, "status": "inProgress", "items": []}}})
        note("turn/started", {"threadId": TID, "turn": {"id": turn_id, "status": "inProgress"}})
        note("item/started", {"threadId": TID, "turnId": turn_id, "item": {"type": "userMessage", "id": item_id("u1")}})
        if mode == "crash":
            os._exit(5)
        if mode in ("reroute", "reroutesame"):
            to = thread_model if mode == "reroutesame" else (sys.argv[3] if len(sys.argv) > 3 else "gpt-fake-rerouted")
            note("model/rerouted", {"threadId": TID, "turnId": turn_id, "fromModel": thread_model, "toModel": to,
                                    "reason": "highRiskCyberActivity"})
        note("item/started", {"threadId": TID, "turnId": turn_id, "item": {"type": "reasoning", "id": item_id("r1"), "content": [], "summary": []}})
        note("item/reasoning/summaryTextDelta", {"threadId": TID, "turnId": turn_id, "itemId": item_id("r1"), "summaryIndex": 0, "delta": "thinking"})
        note("item/completed", {"threadId": TID, "turnId": turn_id, "item": {"type": "reasoning", "id": item_id("r1"), "content": [], "summary": ["thinking"]}})
        if mode == "completedreasoning":
            note("item/completed", {"threadId": TID, "turnId": turn_id,
                                    "item": {"type": "reasoning", "id": item_id("r2"), "content": [],
                                             "summary": ["first paragraph", "second paragraph"]}})
        if mode == "ctxslow":
            first = {"inputTokens": 19800, "cachedInputTokens": 15000, "cacheWriteInputTokens": 0, "outputTokens": 200, "reasoningOutputTokens": 120, "totalTokens": 20000}
            note("thread/tokenUsage/updated", {"threadId": TID, "turnId": turn_id, "tokenUsage": {"total": dict(first), "last": first, "modelContextWindow": 258400}})
            import time
            time.sleep(1.5)
        if mode == "compact":
            note("item/started", {"threadId": TID, "turnId": turn_id, "item": {"type": "contextCompaction", "id": item_id("cc1")}})
            note("item/completed", {"threadId": TID, "turnId": turn_id, "item": {"type": "contextCompaction", "id": item_id("cc1")}})
        if mode == "approval":
            out({"id": 100, "method": "item/commandExecution/requestApproval", "params": {
                "threadId": TID, "turnId": turn_id, "itemId": item_id("c1"), "startedAtMs": 1, "command": "rm -r build", "reason": "needs write"}})
            while True:
                nxt = read()
                if nxt.get("id") == 100:
                    note("item/agentMessage/delta", {"threadId": TID, "turnId": turn_id, "itemId": item_id("m0"), "delta": "decision:" + nxt["result"]["decision"]})
                    note("item/completed", {"threadId": TID, "turnId": turn_id, "item": {"type": "agentMessage", "id": item_id("m0"), "text": "decision:" + nxt["result"]["decision"]}})
                    break
        note("item/started", {"threadId": TID, "turnId": turn_id, "item": {"type": "agentMessage", "id": item_id("m1"), "text": ""}})
        note("item/agentMessage/delta", {"threadId": TID, "turnId": turn_id, "itemId": item_id("m1"), "delta": "po"})
        note("item/agentMessage/delta", {"threadId": TID, "turnId": turn_id, "itemId": item_id("m1"), "delta": "ng\nline2"})
        note("item/completed", {"threadId": TID, "turnId": turn_id, "item": {"type": "agentMessage", "id": item_id("m1"), "text": "pong\nline2"}})
        shell_start = {"threadId": TID, "turnId": turn_id, "item": {"type": "commandExecution", "id": item_id("c2"), "command": "ls", "cwd": "/work", "status": "inProgress", "commandActions": []}}
        note("item/started", shell_start)
        if mode == "tools":
            # A repeated notification for this item is still one call.
            note("item/started", shell_start)
        note("item/commandExecution/outputDelta", {"threadId": TID, "turnId": turn_id, "itemId": item_id("c2"), "delta": "a.txt\n"})
        note("item/completed", {"threadId": TID, "turnId": turn_id, "item": {"type": "commandExecution", "id": item_id("c2"), "command": "ls", "cwd": "/work", "status": "completed", "exitCode": 0, "aggregatedOutput": "a.txt\n", "commandActions": []}})
        note("item/started", {"threadId": TID, "turnId": turn_id, "item": {"type": "fileChange", "id": item_id("f1"), "status": "inProgress", "changes": [{"path": "/work/a.txt", "kind": {"type": "update"}, "diff": "@@ -1 +1 @@\n-one\n+two\n"}]}})
        note("item/completed", {"threadId": TID, "turnId": turn_id, "item": {"type": "fileChange", "id": item_id("f1"), "status": "completed", "changes": [{"path": "/work/a.txt", "kind": {"type": "update"}, "diff": "@@ -1 +1 @@\n-one\n+two\n"}]}})
        if mode == "tools":
            note("item/started", {"threadId": TID, "turnId": turn_id, "item": {"type": "mcpToolCall", "id": "k1-%d" % turns, "server": "fake docs", "tool": "read_page", "status": "inProgress", "arguments": {}}})
            note("item/completed", {"threadId": TID, "turnId": turn_id, "item": {"type": "mcpToolCall", "id": "k1-%d" % turns, "server": "fake docs", "tool": "read_page", "status": "completed", "arguments": {}}})
            note("item/completed", {"threadId": TID, "turnId": turn_id, "item": {"type": "webSearch", "id": "k2-%d" % turns, "query": "muster", "action": None}})
            note("item/completed", {"threadId": TID, "turnId": turn_id, "item": {"type": "dynamicToolCall", "id": "k3-%d" % turns, "tool": "lookup", "namespace": "ns", "status": "failed", "arguments": {}}})
            note("item/completed", {"threadId": TID, "turnId": turn_id, "item": {"type": "sleep", "id": "k4-%d" % turns, "durationMs": 1}})
        note("turn/plan/updated", {"threadId": TID, "turnId": turn_id, "plan": [{"step": "edit", "status": "completed"}, {"step": "test", "status": "inProgress"}, {"step": "ship", "status": "pending"}]})
        note("turn/diff/updated", {"threadId": TID, "turnId": turn_id, "diff": "diff --git"})
        last = {"inputTokens": 1000, "cachedInputTokens": 600, "cacheWriteInputTokens": 0, "outputTokens": 20, "reasoningOutputTokens": 5, "totalTokens": 1020}
        if CTX:
            last = {"inputTokens": 30000, "cachedInputTokens": 24000, "cacheWriteInputTokens": 0, "outputTokens": 500, "reasoningOutputTokens": 120, "totalTokens": 30500}
        if mode == "compact":
            last = {"inputTokens": 9000, "cachedInputTokens": 0, "cacheWriteInputTokens": 0, "outputTokens": 100, "reasoningOutputTokens": 20, "totalTokens": 9100}
        if mode == "live":
            last = {"inputTokens": 205218, "cachedInputTokens": 168960, "outputTokens": 1830, "reasoningOutputTokens": 704, "totalTokens": 207048}
        if mode == "writes":
            last = {"inputTokens": 12000, "cachedInputTokens": 4000, "cacheWriteInputTokens": 7000, "outputTokens": 50, "reasoningOutputTokens": 0, "totalTokens": 12050}
        if mode == "ctxcalls":
            first = {"inputTokens": 24869, "cachedInputTokens": 13312, "cacheWriteInputTokens": 0, "outputTokens": 90, "reasoningOutputTokens": 0, "totalTokens": 24959}
            for k in total:
                total[k] += first[k]
            note("thread/tokenUsage/updated", {"threadId": TID, "turnId": turn_id, "tokenUsage": {"total": dict(total), "last": first, "modelContextWindow": 258400}})
            last = {"inputTokens": 25015, "cachedInputTokens": 24832, "cacheWriteInputTokens": 0, "outputTokens": 22, "reasoningOutputTokens": 0, "totalTokens": 25037}
        for k in total:
            total[k] += last.get(k, 0)
        # a field the call does not send is absent from the thread's total too (as a live codex sends it)
        note("thread/tokenUsage/updated", {"threadId": TID, "turnId": turn_id, "tokenUsage": {"total": {k: v for k, v in total.items() if k in last}, "last": last, "modelContextWindow": 258400}})
        note("account/rateLimits/updated", {"rateLimits": {"limitId": "codex", "primary": {"usedPercent": 98, "windowDurationMins": 10080, "resetsAt": 1794993405}, "secondary": None}})
        note("thread/status/changed", {"threadId": TID, "status": {"type": "idle"}})
        if mode == "failed":
            note("turn/completed", {"threadId": TID, "turn": {"id": turn_id, "status": "failed", "items": [], "error": {"message": "unauthorized: log in again"}}})
        else:
            note("turn/completed", {"threadId": TID, "turn": {"id": turn_id, "status": "completed", "items": [], "durationMs": 777}})
        if CTX and turns == 1:
            note("skills/changed", {})
