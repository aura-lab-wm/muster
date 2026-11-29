#!/usr/bin/env python3
"""Bare time-to-first-token of one REAL agent (a real turn on its plan route), driven with the same
frames muster writes, without muster: the baseline for web/e2e/ttft.mjs.
Usage: python3 web/e2e/ttft-bare.py <claude|codex|grok> <seconds between the spawn and the prompt> [init]
The prompt is "say ok"; the folder is TTFT_CWD or a fresh temp folder. Prints timings, frame kinds and
ids only (never the agent's text, account or config)."""
import json, os, select, subprocess, sys, tempfile, time
agent, wait = sys.argv[1], float(sys.argv[2])
init = "init" in sys.argv[3:]
cwd = os.environ.get("TTFT_CWD") or tempfile.mkdtemp(prefix="muster-ttft-bare-")
H = os.path.expanduser
ARGV = {
  "claude": [H("~/.local/bin/claude"), "-p", "--verbose", "--input-format", "stream-json", "--output-format", "stream-json",
             "--include-partial-messages", "--permission-prompts", "host", "--permission-prompt-tool", "stdio", "--permission-mode", "default", "--model", "haiku"],
  "codex": [H("~/.local/bin/codex"), "app-server"],
  "grok": [H("~/.grok/bin/grok"), "agent", "stdio"],
}[agent]
t0 = time.time()
p = subprocess.Popen(ARGV, cwd=cwd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, bufsize=0)
print("pid", p.pid)
def ms(): return round((time.time() - t0) * 1000)
def send(o):
    p.stdin.write((json.dumps(o) + "\n").encode()); p.stdin.flush()
buf = b""
def frames(timeout):
    global buf
    end = time.time() + timeout
    while True:
        while b"\n" in buf:
            l, buf = buf.split(b"\n", 1)
            try: yield json.loads(l)
            except Exception: pass
        left = end - time.time()
        if left <= 0: return
        r, _, _ = select.select([p.stdout], [], [], left)
        if not r: return
        c = os.read(p.stdout.fileno(), 65536)
        if not c: return
        buf += c
def kind(o):
    if "method" in o:
        u = (o.get("params") or {}).get("update", {}).get("sessionUpdate") if isinstance(o.get("params"), dict) else None
        return o["method"] + (":" + u if u else "")
    if "id" in o and ("result" in o or "error" in o): return "response:%s%s" % (o["id"], ":ERR" if "error" in o else "")
    t = o.get("type")
    if t == "stream_event":
        e = o.get("event", {}); d = e.get("delta", {}).get("type")
        return "stream_event:" + e.get("type", "?") + (":" + d if d else "")
    return t + ("/" + o["subtype"] if o.get("subtype") else "")
seen = set(); marks = {}
def note(o):
    k = kind(o)
    if k not in seen:
        seen.add(k); print(ms(), k)
    return k
def until(pred, timeout):
    for o in frames(timeout):
        k = note(o)
        if pred(o, k): return o
    return None
nid = [0]
def req(method, params):
    nid[0] += 1; send({"jsonrpc": "2.0", "id": nid[0], "method": method, "params": params}); return nid[0]
def resp(i): return lambda o, k: o.get("id") == i and ("result" in o or "error" in o)
first_delta = lambda o, k: k in ("stream_event:content_block_delta:text_delta", "stream_event:content_block_delta:thinking_delta",
    "item/agentMessage/delta", "item/reasoning/summaryTextDelta", "item/reasoning/textDelta",
    "session/update:agent_message_chunk", "session/update:agent_thought_chunk")
done = lambda o, k: k.startswith("result") or k == "turn/completed"
if agent == "claude":
    if init:
        send({"type": "control_request", "request_id": "i1", "request": {"subtype": "initialize"}})
        until(lambda o, k: o.get("type") == "control_response", 60); print(ms(), "initialize answered")
    until(lambda o, k: False, wait)
    tf = ms(); print(tf, "WRITE user frame")
    send({"type": "user", "message": {"role": "user", "content": "say ok"}})
    until(lambda o, k: k == "system/init", 120); ti = ms()
    until(first_delta, 120); td = ms()
    until(done, 120); te = ms()
elif agent == "codex":
    i = req("initialize", {"clientInfo": {"name": "muster", "title": "muster", "version": "0.1.0"}, "capabilities": {}})
    until(resp(i), 60); send({"jsonrpc": "2.0", "method": "initialized", "params": {}})
    i = req("thread/start", {"cwd": cwd, "approvalPolicy": "on-request", "model": "gpt-6-astra"})
    r = until(resp(i), 60); tid = r["result"]["thread"]["id"]; print(ms(), "ready")
    until(lambda o, k: False, wait)
    tf = ms(); print(tf, "WRITE turn/start")
    req("turn/start", {"threadId": tid, "input": [{"type": "text", "text": "say ok", "text_elements": []}], "model": "gpt-6-astra"})
    until(lambda o, k: k == "turn/started", 120); ti = ms()
    until(first_delta, 120); td = ms()
    until(done, 120); te = ms()
else:
    i = req("initialize", {"protocolVersion": 1, "clientCapabilities": {"fs": {"readTextFile": False, "writeTextFile": False}, "terminal": False}})
    until(resp(i), 60)
    i = req("session/new", {"cwd": cwd, "mcpServers": []})
    r = until(resp(i), 60); sid = r["result"]["sessionId"]
    cur = (r["result"].get("models") or {}).get("currentModelId")
    print(ms(), "session/new; current model is grok-4.7:", cur == "grok-4.7")
    if cur != "grok-4.7":
        i = req("session/set_model", {"sessionId": sid, "modelId": "grok-4.7"}); until(resp(i), 60)
    print(ms(), "ready")
    until(lambda o, k: False, wait)
    tf = ms(); print(tf, "WRITE session/prompt")
    pid = req("session/prompt", {"sessionId": sid, "prompt": [{"type": "text", "text": "say ok"}]})
    ti = tf
    until(first_delta, 120); td = ms()
    until(resp(pid), 120); te = ms()
print(json.dumps({"agent": agent, "wait_s": wait, "init": init, "frame_at_ms": tf, "frame_to_start_ms": ti - tf,
                  "frame_to_first_delta_ms": td - tf, "frame_to_end_ms": te - tf}))
p.stdin.close()
try: p.wait(10)
except Exception: p.kill(); p.wait()
print(ms(), "exit", p.returncode)
