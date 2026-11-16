#!/usr/bin/env python3
"""A fake Claude stream-json process that plays full turns. argv[1] = mode, argv[2] = log path.

  turn   init after the first user frame, thinking, text, a Bash tool_use + tool_result, text,
         a rate_limit_event and a result with usage and cost; exits 0 when stdin closes
  perm   like turn, but asks a can_use_tool control_request before the tool and reports the answer
  crash  init, then dies mid-turn (exit 9)
  hang   init and one delta, then waits for SIGINT and ends the turn with an error result
  error  the result is an error (rate limited)
  secrets like turn, but the text, the tool output and the edit carry credentials, one split across deltas
  ctlok     like turn, and answers a set_model control_request with a success control_response (same request_id)
  ctlrefuse like ctlok, but the control_response is an error ("model not available on this plan")
  ctldelay  like ctlok, but the success arrives 0.6 s late
  ctlnever  like turn: a set_model control_request is never answered
  ctlother  like ctlok, but the success names another model than the one asked for (claude-opus-5-5)
  ctldrift  like ctlok, but the turn after the switch reports the model it had before (claude-fake-1)
  ctlnomodel    like ctldrift, but the success names no model ({"response": {}})
  ctlnomodelok  like ctlok, but the success names no model; the turn after the switch reports the resolved one
Several user frames play several turns. Like the real claude (PROVEN 2.1.325, 2026-11-16), each turn
starts with a system/init that names the model the turn runs; after a set_model it names the new one.
"""
import json, os, signal, sys, time
# Windows would translate "\n" to "\r\n" on stdout; aura's line protocol is "\n".
sys.stdout.reconfigure(newline="\n", encoding="utf-8")

mode = sys.argv[1] if len(sys.argv) > 1 else "turn"
log = sys.argv[2] if len(sys.argv) > 2 and sys.argv[2] else None
SID = "11111111-2222-3333-4444-555555555555"


def record(obj):
    if log:
        with open(log, "a", newline="\n") as f:
            f.write(json.dumps(obj) + "\n")


def out(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


def ev(e):
    out({"type": "stream_event", "event": e, "session_id": SID, "parent_tool_use_id": None})


def read():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    msg = json.loads(line)
    record(msg)
    return msg


USAGE = {"input_tokens": 3, "cache_creation_input_tokens": 500, "cache_read_input_tokens": 1000, "output_tokens": 40,
         "output_tokens_details": {"thinking_tokens": 12}}
started = False
turns = 0
model = "claude-fake-1"  # the model the next turn runs (and its init names)
cancelled = []
for _sig in ("SIGINT", "SIGBREAK"):  # Windows delivers aura's interrupt as Ctrl-Break
    if hasattr(signal, _sig):
        signal.signal(getattr(signal, _sig), lambda *a: cancelled.append(1))
while True:
    msg = read()
    req = msg.get("request") or {}
    CTL = ("ctlok", "ctlrefuse", "ctldelay", "ctlother", "ctldrift", "ctlnomodel", "ctlnomodelok")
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
    if msg.get("type") != "user":
        continue
    turns += 1
    if not started:
        started = True
        out({"type": "system", "subtype": "hook_started", "hook_name": "SessionStart:startup", "session_id": SID})
    out({"type": "system", "subtype": "init", "model": model, "session_id": SID, "cwd": os.getcwd(),
         "tools": ["Bash", "Read"], "mcp_servers": [], "permissionMode": "default", "apiKeySource": "none",
         "claude_code_version": "0.0.0-fake", "slash_commands": ["help"]})
    if mode == "crash":
        os._exit(9)
    ev({"type": "message_start", "message": {"id": "msg_1", "model": "claude-fake-1", "usage": {"input_tokens": 3, "cache_read_input_tokens": 1000, "cache_creation_input_tokens": 500, "output_tokens": 1}}})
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
    ev({"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {}}})
    ev({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "{\"command\":"}})
    ev({"type": "content_block_stop", "index": 2})
    out({"type": "assistant", "message": {"id": "msg_1", "model": "claude-fake-1", "content": [
        {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "ls -la", "description": "list"}}]}, "session_id": SID})
    ev({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": USAGE})
    ev({"type": "message_stop"})
    if mode == "perm":
        out({"type": "control_request", "request_id": "req-1", "request": {
            "subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "ls -la"}, "tool_use_id": "toolu_1",
            "permission_suggestions": [{"type": "addRules", "rules": [{"toolName": "Bash"}]}]}})
        while True:
            nxt = read()
            if nxt.get("type") == "control_response":
                break
    out({"type": "user", "message": {"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": "toolu_1", "content": "password=hunter2\nkey sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123" if secrets else "total 0", "is_error": False}]},
        "tool_use_result": {"filePath": "/work/a.txt", "oldString": "one", "newString": "password=hunter2" if secrets else "two"}})
    ev({"type": "message_start", "message": {"id": "msg_2", "model": "claude-fake-1", "usage": {"input_tokens": 4, "cache_read_input_tokens": 1500, "cache_creation_input_tokens": 0, "output_tokens": 1}}})
    ev({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
    ev({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "pong"}})
    ev({"type": "content_block_stop", "index": 0})
    ev({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"input_tokens": 4, "cache_read_input_tokens": 1500, "cache_creation_input_tokens": 0, "output_tokens": 9}})
    ev({"type": "message_stop"})
    out({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed", "rateLimitType": "seven_day", "utilization": 0.73, "resetsAt": 1795096800}})
    if mode == "error":
        # the shape the installed claude uses for execution failures: an `errors` list, no `result`
        out({"type": "result", "subtype": "error_during_execution", "is_error": True, "errors": ["API Error: 429 rate limit"],
             "session_id": SID, "duration_ms": 5})
        continue
    out({"type": "result", "subtype": "success", "is_error": False, "result": "pong", "stop_reason": "end_turn",
         "session_id": SID, "duration_ms": 1234, "total_cost_usd": 0.01 * turns,
         "usage": {"input_tokens": 7, "cache_read_input_tokens": 2500, "cache_creation_input_tokens": 500, "output_tokens": 49,
                   "output_tokens_details": {"thinking_tokens": 12}},
         "model_usage_since_last_result": {"claude-fake-1": {"costUSD": 0.01, "contextWindow": 1000000}}})
