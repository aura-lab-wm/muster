#!/usr/bin/env python3
"""A fake ACP agent for web/e2e/perf.mjs. argv[1] is ignored. The prompt text picks the turn:
  STREAM n  a long reply: n (default 2000) message chunks about 1 ms apart (a fast model), a tool card every 100 chunks, then END-OF-STREAM
  anything else (SHORT n)  a small turn: two chunks, one read tool card, a plan-free end
"""
import json, sys, time
sys.stdout.reconfigure(newline="\n", encoding="utf-8")
SID = "perf-session-1"


def out(o):
    sys.stdout.write(json.dumps(o) + "\n")
    sys.stdout.flush()


def update(u):
    out({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": SID, "update": u}})


def chunk(text, kind="agent_message_chunk"):
    update({"sessionUpdate": kind, "content": {"type": "text", "text": text}})


def tool(tid, title, kind, text, diff=False):
    update({"sessionUpdate": "tool_call", "toolCallId": tid, "title": title, "kind": kind, "status": "pending", "locations": [{"path": "/work/src/mod.rs", "line": 3}]})
    update({"sessionUpdate": "tool_call_update", "toolCallId": tid, "status": "in_progress"})
    content = [{"type": "content", "content": {"type": "text", "text": text}}]
    if diff:
        content.append({"type": "diff", "path": "/work/src/mod.rs", "oldText": "one\ntwo\n", "newText": "one\nthree\nfour\n"})
    update({"sessionUpdate": "tool_call_update", "toolCallId": tid, "status": "completed", "content": content})


WORDS = "the agent reads src and then writes `code` with care while the build keeps going and tests run".split()
turn = 0
for line in sys.stdin:
    msg = json.loads(line)
    m = msg.get("method")
    if m == "initialize":
        out({"jsonrpc": "2.0", "id": msg["id"], "result": {"protocolVersion": 1, "agentInfo": {"name": "perf-acp", "version": "0.0.1"},
             "agentCapabilities": {"loadSession": True, "promptCapabilities": {"image": False}}}})
    elif m == "session/new":
        out({"jsonrpc": "2.0", "id": msg["id"], "result": {"sessionId": SID, "models": {"currentModelId": "fake-model-1", "availableModels": [{"modelId": "fake-model-1"}, {"modelId": "grok-4.7"}]}}})
    elif m == "session/set_model":
        out({"jsonrpc": "2.0", "id": msg["id"], "result": {}})
    elif m == "session/prompt":
        turn += 1
        text = "".join(p.get("text", "") for p in msg["params"].get("prompt", []))
        if text.startswith("STREAM"):
            n = int(text.split()[1]) if len(text.split()) > 1 and text.split()[1].isdigit() else 2000
            chunk("planning the change", "agent_thought_chunk")
            for i in range(n):
                chunk(" ".join(WORDS[(i + j) % len(WORDS)] for j in range(5)) + (".\n" if i % 25 == 24 else " "))
                time.sleep(0.001)
                if i % 100 == 99:
                    tool("s%d" % i, "cat src/mod.rs", "read", "line\n" * 12)
                    if i % 300 == 299:
                        tool("e%d" % i, "edit src/mod.rs", "edit", "ok", diff=True)
            chunk("END-OF-STREAM")
        else:
            chunk("Reading the file for turn %d. " % turn)
            tool("t%d" % turn, "cat src/mod.rs", "read", "a\nb\nc\n")
            chunk("Done with turn %d." % turn)
        update({"sessionUpdate": "usage_update", "used": 1000 + turn * 40, "size": 200000, "cost": {"amount": 0.001, "currency": "USD"}})
        out({"jsonrpc": "2.0", "id": msg["id"], "result": {"stopReason": "end_turn", "usage": {"totalTokens": 110, "inputTokens": 100, "outputTokens": 10, "thoughtTokens": 4, "cachedReadTokens": 40}}})
