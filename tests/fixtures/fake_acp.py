#!/usr/bin/env python3
"""A fake ACP agent for muster's probe tests. Mode is argv[1]:
  ok        answers initialize, exits when stdin closes
  garbage   prints non-JSON lines before the first frame, then behaves like ok
  hang      reads stdin and never answers
  fsreq     calls fs/read_text_file on muster right after initialize, records muster's reply
  banned    answers with an agentInfo whose name is argv[3]
  stubborn  answers, then ignores stdin close and sleeps (must be killed)
  authreq   answers initialize with an error
Pass the log path as argv[2] (per child, never via the environment) to record what muster sent (one JSON line per message) and the reply to fsreq.
"""
import json, os, sys, time
# Windows would translate "\n" to "\r\n" on stdout; muster's line protocol is "\n".
sys.stdout.reconfigure(newline="\n", encoding="utf-8")

mode = sys.argv[1] if len(sys.argv) > 1 else "ok"
log = sys.argv[2] if len(sys.argv) > 2 and sys.argv[2] else None


def record(obj):
    if log:
        with open(log, "a", newline="\n") as f:
            f.write(json.dumps(obj) + "\n")


def out(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


if mode == "garbage":
    sys.stdout.write("Loading agent v1.2...\n\x1b]0;title\x07not json either\n")
    sys.stdout.flush()

result = {
    "protocolVersion": 1,
    "agentInfo": {"name": "fake-acp", "title": "Fake ACP", "version": "0.0.1"},
    "authMethods": [{"id": "login", "name": "Log in"}],
    "agentCapabilities": {
        "loadSession": True,
        "promptCapabilities": {"image": True, "audio": False, "embeddedContext": True},
        "mcpCapabilities": {"http": True, "sse": False},
        "sessionCapabilities": {"resume": {}, "list": {}},
    },
}
if mode == "banned":
    result["agentInfo"]["name"] = sys.argv[3] if len(sys.argv) > 3 else "x"

for line in sys.stdin:
    try:
        msg = json.loads(line)
    except ValueError:
        continue
    record(msg)
    if mode == "hang":
        continue
    if msg.get("method") == "initialize":
        if mode == "authreq":
            out({"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32000, "message": "auth required: run fake login"}})
            continue
        if mode == "fsreq":
            out({"jsonrpc": "2.0", "id": "agent-1", "method": "fs/read_text_file", "params": {"path": "/etc/passwd"}})
        out({"jsonrpc": "2.0", "id": msg["id"], "result": result})
        if mode == "stubborn":
            # Ignore stdin closing: stay alive until killed.
            time.sleep(60)
    elif "id" in msg and "method" not in msg:
        record({"reply_to_agent": msg})
