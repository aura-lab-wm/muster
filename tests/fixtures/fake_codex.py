#!/usr/bin/env python3
"""A fake `codex app-server`: initialize, then initialized, then model/list. Records what aura sent."""
import json, os, sys
# Windows would translate "\n" to "\r\n" on stdout; aura's line protocol is "\n".
sys.stdout.reconfigure(newline="\n", encoding="utf-8")

log = sys.argv[2] if len(sys.argv) > 2 and sys.argv[2] else None
for line in sys.stdin:
    msg = json.loads(line)
    if log:
        with open(log, "a", newline="\n") as f:
            f.write(json.dumps(msg) + "\n")
    m = msg.get("method")
    if m == "initialize":
        print(json.dumps({"id": msg["id"], "result": {"userAgent": "fake-codex/0.0.1"}}), flush=True)
    elif m == "model/list":
        print(json.dumps({"id": msg["id"], "result": {"data": [{"id": "gpt-fake"}, {"id": "gpt-fake-mini"}], "nextCursor": None}}), flush=True)
