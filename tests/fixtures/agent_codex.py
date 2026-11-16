#!/usr/bin/env python3
"""A fake `codex app-server` that plays full turns. argv[1] = mode, argv[2] = log path.

  turn      thread/start, turn/start, reasoning + message deltas, a command item with output, a file
            change, a plan, token usage, rate limits and turn/completed
  approval  asks item/commandExecution/requestApproval first and reports the decision
  crash     starts the turn and dies (exit 5)
  failed    turn/completed with status failed
  reroute   like turn, but right after the turn starts codex reroutes it (model/rerouted, as codex
            0.167.2 sends it) from the thread's model to argv[3] (default gpt-fake-rerouted)
  reroutesame  like reroute, but toModel is the thread's own model
  tools     like turn, plus an MCP tool call (started and completed), a web search and a dynamic tool call
            that arrive only complete, and an item type nobody maps (as codex 0.167.2's schema names them)
Several turns work; the token totals are cumulative across them, as Codex's are.
"""
import json, os, sys
# Windows would translate "\n" to "\r\n" on stdout; aura's line protocol is "\n".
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


thread_model = "gpt-fake"
total = {"inputTokens": 0, "cachedInputTokens": 0, "cacheWriteInputTokens": 0, "outputTokens": 0, "reasoningOutputTokens": 0, "totalTokens": 0}
turns = 0
while True:
    msg = read()
    m = msg.get("method")
    if m == "initialize":
        out({"id": msg["id"], "result": {"userAgent": "fake-codex/0.0.1", "codexHome": "/x", "platformFamily": "unix", "platformOs": "macos"}})
    elif m == "thread/start":
        thread_model = msg["params"].get("model") or "gpt-fake"
        out({"id": msg["id"], "result": {"thread": {"id": TID}, "model": msg["params"].get("model") or "gpt-fake", "modelProvider": "openai",
                                         "approvalPolicy": "on-request", "sandbox": {"type": "workspaceWrite"}, "cwd": "/work", "reasoningEffort": "high"}})
        note("thread/started", {"thread": {"id": TID}})
    elif m == "turn/start":
        turns += 1
        turn_id = f"turn-{turns}"
        out({"id": msg["id"], "result": {"turn": {"id": turn_id, "status": "inProgress", "items": []}}})
        note("turn/started", {"threadId": TID, "turn": {"id": turn_id, "status": "inProgress"}})
        note("item/started", {"threadId": TID, "turnId": turn_id, "item": {"type": "userMessage", "id": "u1"}})
        if mode == "crash":
            os._exit(5)
        if mode in ("reroute", "reroutesame"):
            to = thread_model if mode == "reroutesame" else (sys.argv[3] if len(sys.argv) > 3 else "gpt-fake-rerouted")
            note("model/rerouted", {"threadId": TID, "turnId": turn_id, "fromModel": thread_model, "toModel": to,
                                    "reason": "highRiskCyberActivity"})
        note("item/started", {"threadId": TID, "turnId": turn_id, "item": {"type": "reasoning", "id": "r1", "content": [], "summary": []}})
        note("item/reasoning/summaryTextDelta", {"threadId": TID, "turnId": turn_id, "itemId": "r1", "summaryIndex": 0, "delta": "thinking"})
        note("item/completed", {"threadId": TID, "turnId": turn_id, "item": {"type": "reasoning", "id": "r1", "content": [], "summary": ["thinking"]}})
        if mode == "approval":
            out({"id": 100, "method": "item/commandExecution/requestApproval", "params": {
                "threadId": TID, "turnId": turn_id, "itemId": "c1", "startedAtMs": 1, "command": "rm -r build", "reason": "needs write"}})
            while True:
                nxt = read()
                if nxt.get("id") == 100:
                    note("item/agentMessage/delta", {"threadId": TID, "turnId": turn_id, "itemId": "m0", "delta": "decision:" + nxt["result"]["decision"]})
                    note("item/completed", {"threadId": TID, "turnId": turn_id, "item": {"type": "agentMessage", "id": "m0", "text": "decision:" + nxt["result"]["decision"]}})
                    break
        note("item/started", {"threadId": TID, "turnId": turn_id, "item": {"type": "agentMessage", "id": "m1", "text": ""}})
        note("item/agentMessage/delta", {"threadId": TID, "turnId": turn_id, "itemId": "m1", "delta": "po"})
        note("item/agentMessage/delta", {"threadId": TID, "turnId": turn_id, "itemId": "m1", "delta": "ng\nline2"})
        note("item/completed", {"threadId": TID, "turnId": turn_id, "item": {"type": "agentMessage", "id": "m1", "text": "pong\nline2"}})
        note("item/started", {"threadId": TID, "turnId": turn_id, "item": {"type": "commandExecution", "id": "c2", "command": "ls", "cwd": "/work", "status": "inProgress", "commandActions": []}})
        note("item/commandExecution/outputDelta", {"threadId": TID, "turnId": turn_id, "itemId": "c2", "delta": "a.txt\n"})
        note("item/completed", {"threadId": TID, "turnId": turn_id, "item": {"type": "commandExecution", "id": "c2", "command": "ls", "cwd": "/work", "status": "completed", "exitCode": 0, "aggregatedOutput": "a.txt\n", "commandActions": []}})
        note("item/started", {"threadId": TID, "turnId": turn_id, "item": {"type": "fileChange", "id": "f1", "status": "inProgress", "changes": [{"path": "/work/a.txt", "kind": {"type": "update"}, "diff": "@@ -1 +1 @@\n-one\n+two\n"}]}})
        note("item/completed", {"threadId": TID, "turnId": turn_id, "item": {"type": "fileChange", "id": "f1", "status": "completed", "changes": [{"path": "/work/a.txt", "kind": {"type": "update"}, "diff": "@@ -1 +1 @@\n-one\n+two\n"}]}})
        if mode == "tools":
            note("item/started", {"threadId": TID, "turnId": turn_id, "item": {"type": "mcpToolCall", "id": "k1-%d" % turns, "server": "fake docs", "tool": "read_page", "status": "inProgress", "arguments": {}}})
            note("item/completed", {"threadId": TID, "turnId": turn_id, "item": {"type": "mcpToolCall", "id": "k1-%d" % turns, "server": "fake docs", "tool": "read_page", "status": "completed", "arguments": {}}})
            note("item/completed", {"threadId": TID, "turnId": turn_id, "item": {"type": "webSearch", "id": "k2-%d" % turns, "query": "aura", "action": None}})
            note("item/completed", {"threadId": TID, "turnId": turn_id, "item": {"type": "dynamicToolCall", "id": "k3-%d" % turns, "tool": "lookup", "namespace": "ns", "status": "failed", "arguments": {}}})
            note("item/completed", {"threadId": TID, "turnId": turn_id, "item": {"type": "sleep", "id": "k4-%d" % turns, "durationMs": 1}})
        note("turn/plan/updated", {"threadId": TID, "turnId": turn_id, "plan": [{"step": "edit", "status": "completed"}, {"step": "test", "status": "inProgress"}, {"step": "ship", "status": "pending"}]})
        note("turn/diff/updated", {"threadId": TID, "turnId": turn_id, "diff": "diff --git"})
        last = {"inputTokens": 1000, "cachedInputTokens": 600, "cacheWriteInputTokens": 0, "outputTokens": 20, "reasoningOutputTokens": 5, "totalTokens": 1020}
        for k in total:
            total[k] += last[k]
        note("thread/tokenUsage/updated", {"threadId": TID, "turnId": turn_id, "tokenUsage": {"total": dict(total), "last": last, "modelContextWindow": 258400}})
        note("account/rateLimits/updated", {"rateLimits": {"limitId": "codex", "primary": {"usedPercent": 98, "windowDurationMins": 10080, "resetsAt": 1794993405}, "secondary": None}})
        note("thread/status/changed", {"threadId": TID, "status": {"type": "idle"}})
        if mode == "failed":
            note("turn/completed", {"threadId": TID, "turn": {"id": turn_id, "status": "failed", "items": [], "error": {"message": "unauthorized: log in again"}}})
        else:
            note("turn/completed", {"threadId": TID, "turn": {"id": turn_id, "status": "completed", "items": [], "durationMs": 777}})
