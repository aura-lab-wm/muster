#!/usr/bin/env python3
"""A fake Claude stream-json process. Mode is argv[1]:
  init     prints a system/init event at once, before any user message
  late     prints init only after the first user message (so a probe must see none)
  silent   prints nothing
Pass the log path as argv[2] (per child, never via the environment) to record every line muster wrote to stdin (the test asserts there are none).
"""
import json, os, sys, time
# Windows would translate "\n" to "\r\n" on stdout; muster's line protocol is "\n".
sys.stdout.reconfigure(newline="\n", encoding="utf-8")

mode = sys.argv[1] if len(sys.argv) > 1 else "init"
log = sys.argv[2] if len(sys.argv) > 2 and sys.argv[2] else None
INIT = {"type": "system", "subtype": "init", "model": "fake-model", "permissionMode": "default",
        "claude_code_version": "0.0.0-fake", "session_id": "00000000-0000-0000-0000-000000000000",
        "tools": ["Read", "Edit"], "mcp_servers": [], "slash_commands": ["help"]}

if mode == "init":
    print(json.dumps(INIT), flush=True)
for line in sys.stdin:
    if log:
        with open(log, "a", newline="\n") as f:
            f.write(line)
    if mode == "late":
        print(json.dumps(INIT), flush=True)
if mode == "silent":
    pass
