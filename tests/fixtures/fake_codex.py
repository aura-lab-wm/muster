#!/usr/bin/env python3
"""A fake `codex app-server`: initialize, then initialized, then model/list or
account/rateLimits/read. Records what muster sent. argv[1] `rl-error` answers the rate-limit read
with an error; argv[2] is the log path."""
import json, os, sys
# Windows would translate "\n" to "\r\n" on stdout; muster's line protocol is "\n".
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
        # the shape of codex-cli 0.167.2's answer (id, model, displayName, isDefault); names are fake
        print(json.dumps({"id": msg["id"], "result": {"data": [
            {"id": "gpt-fake", "model": "gpt-fake", "displayName": "GPT Fake", "isDefault": False},
            {"id": "gpt-fake-mini", "model": "gpt-fake-mini", "displayName": "GPT Fake Mini", "isDefault": True}],
            "nextCursor": None}}), flush=True)
    elif m == "account/rateLimits/read":
        if len(sys.argv) > 1 and sys.argv[1] == "rl-error":
            print(json.dumps({"id": msg["id"], "error": {"code": -32600, "message": "not signed in with ChatGPT"}}), flush=True)
            continue
        # the shape codex-cli 0.167.2 answered with on a real login (2026-11-15); every value is fake
        snap = {"credits": {"balance": "0", "hasCredits": False, "unlimited": False}, "individualLimit": None,
                "limitId": "codex", "limitName": None, "normalModelSlug": None, "planType": "pro",
                "primary": {"usedPercent": 41, "windowDurationMins": 10080, "resetsAt": 1795300000},
                "rateLimitReachedType": None, "secondary": None, "spendControlReached": False}
        print(json.dumps({"id": msg["id"], "result": {"accountId": "FAKE-ACCT-A", "ordinaryUsageAllowed": True,
              "rateLimitResetCredits": {"availableCount": 0, "credits": None}, "rateLimitUpsell": None,
              "rateLimits": snap, "rateLimitsByLimitId": {"codex": snap}}}), flush=True)
