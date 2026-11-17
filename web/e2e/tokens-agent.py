#!/usr/bin/env python3
"""A fake Claude stream-json process for web/e2e/tokens.mjs: a SLOW turn, so the live token count can be watched.
argv[1] = the model every init and message names (default claude-haiku-5-5).

Each user frame plays one turn of two API calls, like the real claude with --include-partial-messages:
  call 1: hidden thinking (a thinking block with only a signature, 0.8 s), 40 text deltas 60 ms apart,
          then a Write tool_use whose input streams as 30 input_json_delta 50 ms apart; message_delta usage
          (output 200, thinking 60); the tool result
  call 2: 20 text deltas 60 ms apart; message_delta usage (output 41)
  result: the turn's total (output 241, thinking 60) with cost
The numbers are the agent's own, as a real report would be: the estimate runs while it streams, then they replace it.
"""
import json, sys, time
sys.stdout.reconfigure(newline="\n", encoding="utf-8")
SID = "22222222-3333-4444-5555-666666666666"
model = sys.argv[1] if len(sys.argv) > 1 and sys.argv[1] else "claude-haiku-5-5"
# "fast": the reply is 200 short deltas 10 ms apart (a fast model: ~100 events a second), no tool call
FAST = len(sys.argv) > 2 and sys.argv[2] == "fast"


def out(o):
    sys.stdout.write(json.dumps(o) + "\n")
    sys.stdout.flush()


def ev(e):
    out({"type": "stream_event", "event": e, "session_id": SID, "parent_tool_use_id": None})


turns = 0
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("type") != "user":
        if msg.get("type") == "control_request":
            out({"type": "control_response", "response": {"subtype": "error", "request_id": msg.get("request_id"), "error": "Unsupported control request subtype: " + str((msg.get("request") or {}).get("subtype"))}})
        continue
    turns += 1
    out({"type": "system", "subtype": "init", "model": model, "session_id": SID, "cwd": ".", "tools": ["Write"], "mcp_servers": [],
         "permissionMode": "bypassPermissions", "apiKeySource": "none", "claude_code_version": "0.0.0-fake", "slash_commands": []})
    ev({"type": "message_start", "message": {"id": "m%d-1" % turns, "model": model, "usage": {"input_tokens": 5, "cache_read_input_tokens": 9000, "cache_creation_input_tokens": 200, "output_tokens": 1}}})
    ev({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}})
    time.sleep(0.8)
    ev({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig"}})
    ev({"type": "content_block_stop", "index": 0})
    ev({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}})
    if FAST:
        for i in range(1, 201):
            ev({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "%d, " % i}})
            time.sleep(0.01)
        ev({"type": "content_block_stop", "index": 1})
        ev({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"input_tokens": 5, "output_tokens": 420}})
        ev({"type": "message_stop"})
        time.sleep(3)
        out({"type": "result", "subtype": "success", "is_error": False, "result": "done", "stop_reason": "end_turn", "session_id": SID,
             "duration_ms": 5000, "total_cost_usd": 0.001 * turns, "usage": {"input_tokens": 5, "output_tokens": 420},
             "model_usage_since_last_result": {model: {"costUSD": 0.001, "contextWindow": 200000}}})
        continue
    for i in range(1, 41):
        ev({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "%d, " % i}})
        time.sleep(0.06)
    ev({"type": "content_block_stop", "index": 1})
    ev({"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": "toolu_w%d" % turns, "name": "Write", "input": {}}})
    ev({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "{\"file_path\": \"/tmp/count.txt\", \"content\": \""}})
    for i in range(30):
        ev({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "line %02d of the file\\n" % i}})
        time.sleep(0.05)
    ev({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "\"}"}})
    ev({"type": "content_block_stop", "index": 2})
    out({"type": "assistant", "message": {"id": "m%d-1" % turns, "model": model, "content": [
        {"type": "tool_use", "id": "toolu_w%d" % turns, "name": "Write", "input": {"file_path": "/tmp/count.txt", "content": "..."}}]}, "session_id": SID})
    ev({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"input_tokens": 5, "cache_read_input_tokens": 9000, "cache_creation_input_tokens": 200, "output_tokens": 200, "output_tokens_details": {"thinking_tokens": 60}}})
    ev({"type": "message_stop"})
    out({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_w%d" % turns, "content": "written", "is_error": False}]}})
    ev({"type": "message_start", "message": {"id": "m%d-2" % turns, "model": model, "usage": {"input_tokens": 3, "cache_read_input_tokens": 9200, "cache_creation_input_tokens": 0, "output_tokens": 1}}})
    ev({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
    for i in range(41, 61):
        ev({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "%d%s" % (i, ", " if i < 60 else ".")}})
        time.sleep(0.06)
    ev({"type": "content_block_stop", "index": 0})
    ev({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"input_tokens": 3, "cache_read_input_tokens": 9200, "cache_creation_input_tokens": 0, "output_tokens": 41}})
    ev({"type": "message_stop"})
    out({"type": "result", "subtype": "success", "is_error": False, "result": "done", "stop_reason": "end_turn", "session_id": SID,
         "duration_ms": 7000, "total_cost_usd": 0.002 * turns,
         "usage": {"input_tokens": 8, "cache_read_input_tokens": 18200, "cache_creation_input_tokens": 200, "output_tokens": 241, "output_tokens_details": {"thinking_tokens": 60}},
         "model_usage_since_last_result": {model: {"costUSD": 0.002, "contextWindow": 200000}}})
