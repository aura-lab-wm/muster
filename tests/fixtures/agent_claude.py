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


def ev(e, parent=None):
    out({"type": "stream_event", "event": e, "session_id": SID, "parent_tool_use_id": parent})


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
REAL = ("real", "realstay", "realflip", "realmsg", "realquiet", "realquietstay", "realver", "realverquiet",
        "realfallback", "realsub")
if mode in REAL and len(sys.argv) > 3:
    model = sys.argv[3]
other = sys.argv[4] if len(sys.argv) > 4 else "claude-other-1"
# what the real claude resolves a set_model value to (PROVEN 2.1.325, 2026-11-16: haiku, sonnet, opus, <id>[1m])
RESOLVED = {"sonnet": "claude-sonnet-5-5", "haiku": "claude-haiku-5-5", "opus": "claude-opus-5-5"}
cancelled = []
for _sig in ("SIGINT", "SIGBREAK"):  # Windows delivers aura's interrupt as Ctrl-Break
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
    if msg.get("type") != "user":
        continue
    turns += 1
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
    ev({"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {}}})
    ev({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "{\"command\":"}})
    ev({"type": "content_block_stop", "index": 2})
    out({"type": "assistant", "message": {"id": "msg_1", "model": msg_model, "content": [
        {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "ls -la", "description": "list"}}]}, "session_id": SID})
    ev({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": USAGE})
    ev({"type": "message_stop"})
    if mode == "realsub":
        # a subagent's own messages, on its own model
        ev({"type": "message_start", "message": {"id": "msg_sub_1", "model": other, "usage": {"input_tokens": 2}}}, "toolu_1")
        out({"type": "assistant", "message": {"id": "msg_sub_1", "model": other, "content": [
            {"type": "text", "text": "sub done"}]}, "parent_tool_use_id": "toolu_1", "session_id": SID})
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
    ev({"type": "message_start", "message": {"id": "msg_2", "model": msg_model, "usage": {"input_tokens": 4, "cache_read_input_tokens": 1500, "cache_creation_input_tokens": 0, "output_tokens": 1}}})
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
         "model_usage_since_last_result": {msg_model: {"costUSD": 0.01, "contextWindow": 1000000}}})
