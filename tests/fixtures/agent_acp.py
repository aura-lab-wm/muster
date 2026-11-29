#!/usr/bin/env python3
"""A fake ACP agent that plays full turns. argv[1] = mode, argv[2] = log path (per child, never env).

  turn      thought + message chunks, a tool call with output and a diff, a plan, usage_update,
            an unknown vendor notification, an fs request muster must refuse, then the prompt result
  perm      like turn, but asks session/request_permission first and reports what muster chose
  nousage   like turn but sends no usage_update and puts token counts in the prompt result _meta
  crash     one chunk, then dies mid-turn (exit 7)
  hang      one chunk, then waits; session/cancel ends the turn with stopReason cancelled
  autherr   session/new answers an auth error
  authreq   session/new answers "Authentication required" (a sign-in failure muster records)
  envecho   reports MUSTER_TEST_LAUNCH_ENV (or "unset") as its agentInfo version and as the one model it offers
  secreterr session/new answers an error that echoes fake credentials
  initerr   initialize answers an error that echoes fake credentials (header, camelCase field, array value)
  nomodel   session/new reports no model
  permpair  requests two independent permissions at once and reports each decision
  permedit  like perm, and like edit: it edits a.txt and new.txt, then asks permission
  shelledit like edit, but the tool call carries no structured diff (a shell edit), so only the snapshot sees the change
  edit      like turn, but rewrites a.txt and creates new.txt in its cwd first
  late      like turn, but sends the usage_update just after the prompt result (kimi does)
  promptfail  session/prompt answers a JSON-RPC error: 429 rate limited
  refused   session/prompt answers qwen's generic "Internal error" with the real reason in error.data.details (a 402 spend guard, plus a key)
  holdend   like grok: the reply is done and `response_completed` arrives, then the prompt result is held 1.5 s (a stop hook / MCP restart)
  leak      session/prompt answers an error that carries a credential-shaped token
  keyerr    session/prompt answers qwen's DashScope refusal: 401 Invalid API-key provided (the start itself succeeds)
  latecost  cumulative usage_update cost: 1.0 trails turn 1's result, 3.0 arrives inside turn 2
  flood     like turn, then 5000 more chunks after the result (a consumer must keep reading)
  slowedit  like turn, but a.txt is written half way through each turn ("turn N partial") and finished 0.6 s later ("turn N final")
  cfgmodel  session/new offers the model as a config option (values ["prov", id]) whose default is argv[3]
            (default-x); session/set_config_option switches it and answers the new state
  cfgdeny   like cfgmodel, but session/set_config_option answers an error
  cfgstick  like cfgmodel, but set_config_option answers ok while the model stays the default
  cfgempty  like cfgmodel, but set_config_option answers {} (no model state at all)
  cfgemptylist  like cfgmodel, but set_config_option answers {"configOptions": []}
  cfgwrongprov  like cfgmodel, but set_config_option answers the right id under another provider
  cfgonlyother  the model is offered only under another provider
  cfglong   like cfgmodel, but set_config_option answers a 3-element identity
  refreshmodels      replaces the available model list during a turn
  plaincfgrefresh    replaces the model selector ID and choices during a turn
  setdeny   (plain agent) session/set_model answers an error
  setwrong  (plain agent) session/set_model answers ok but names another model in its reply
  plaincfg  the model is a config option with plain values (fake-model-1 current, fake-model-2, banned-looking ids excluded);
            set_config_option answers the new state
  plaincfgstick  like plaincfg, but set_config_option answers ok while the model stays fake-model-1
  plaincfgempty  like plaincfg, but set_config_option answers {} (no state)
  withbanned  session/new also offers a model whose id and name carry argv[3] (the test passes the denylisted family)
  gwalias   the only model is argv[3] (current), its display name is argv[4]: a gateway agent's live metadata
  dupname   the current model alias-1 is advertised twice: first with a name carrying argv[3] (the denylisted family), then with an innocent one
  selbanned (plain agent) session/set_model answers ok and names the selected model with a display name carrying argv[3]
  setsecret (plain agent) session/set_model answers an error whose long text carries a fake credential across the 120-character mark
  plaincfgsecret   like plaincfg, but set_config_option answers the same long error
  plaincfgselbanned like plaincfg, but set_config_option's reply names the selected model with a display name carrying argv[3]
  driftcur  like turn, but the prompt starts with a current_model_update naming fake-model-2
  plaincfgdrift  like plaincfg, but the prompt starts with a config_option_update whose model is fake-model-2
  driftbanned    like turn, but the prompt starts with a current_model_update naming an id that carries argv[3]
  levelupd  (plain agent) like agy: the model is fake-model-1-low, and the prompt starts with a config_option_update that splits
            it into a model option fake-model-1 and a thought_level option low
  levelupdhigh  like levelupd, but the thought_level is high (another route)
  cfgbannedname like cfgmodel with the current model argv[3]; the option's display name carries argv[4] (the denylisted family)
  initmeta  like turn, but initialize's agentCapabilities carries _meta.refreshToken = FAKE-RT-1
  metaban   like turn, but the prompt starts with an available_models_update (no current id) naming fake-model-1 with a display name carrying argv[3]
  metaban2  like turn, but the prompt starts with a current_model_update naming fake-model-2 (allowed), then an
            available_models_update (no current id) naming fake-model-2 with a display name carrying argv[3]
  setlate   (plain agent) session/set_model answers ok, but 3 s late (the agent applies it; muster has stopped waiting)
  setother  (plain agent) session/set_model answers ok but its reply names fake-model-9 as the current model
  endpointban  the current model fake-model-1 carries an innocent name, but its _meta.baseUrl names argv[3] (the
            denylisted family): the agent sends it to that family's endpoint (fake-model-2 has no endpoint)
  grokctx   grok's shapes (grok 1.0.88, PROVEN): models with _meta.totalContextTokens, then available_commands_update
            (3 commands, _meta.tools) and _x.ai/mcp/* (fake-mcp ready with 2 tools, "broken one" unavailable); a turn
            sends response_completed usage per model call, a tool_call named only in _meta["x.ai/tool"] (grep) and an
            MCP call through use_tool (fake-mcp__echo), and a prompt result whose _meta has the last call flat and
            the turn's sums under _meta.usage
  qwenctx   qwen's shapes (qwen 0.27.1): models with _meta.contextLimit, available_commands_update with
            _meta.availableSkills, the ext method qwen/status/session/context_usage (its own breakdown; total 0 before
            a reply), usage_update per call and a tool_call named in _meta.toolName (mcp__srv__look)
  qwenctxdeny  like qwenctx, but the ext method answers -32601 (an agent without it)
  dshctx    DSH's shapes: a tool_call titled with the tool's name and kind other, usage_update with used and size
Every cfg mode also offers fake-model-3 (a second allowed model, for SetModel tests).
  bannedcur   the current model has an innocent id but a display name carrying argv[3] (the denylisted family)
  allbanned   every advertised model (the current one included) carries argv[3] in id and name
  deadhs    dies (exit 3) when session/new arrives, after writing to stderr
  stubborn  like turn, but ignores stdin closing (sleeps), so muster must kill it
  pfstub    like stubborn, but session/prompt answers an error (the session ends in error) and the pid is written to <argv[2]>.pid
In the plain modes (not cfg*, plaincfg*, withbanned, bannedcur, allbanned) a non-empty argv[3] is a comma-separated
list of extra models the agent offers, as a real agent's catalogue does (the browser E2E passes "grok-4.7", the
plan route it starts, with an empty argv[2]: no log). Without it the agent offers only fake-model-1/2, so a route
outside them fails closed before ready.
Every prompt is answered, so several turns work. Whatever muster writes is appended to the log.
"""
import json, os, sys, time
# Windows would translate "\n" to "\r\n" on stdout; muster's line protocol is "\n".
sys.stdout.reconfigure(newline="\n", encoding="utf-8")

mode = sys.argv[1] if len(sys.argv) > 1 else "turn"
log = sys.argv[2] if len(sys.argv) > 2 and sys.argv[2] else None


def record(obj):
    if log:
        with open(log, "a", newline="\n") as f:
            f.write(json.dumps(obj) + "\n")


def out(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


def read():
    line = sys.stdin.readline()
    if not line:
        if mode == "waitclose" and log:
            record({"closing": True})
            deadline = time.monotonic() + 5
            while not os.path.exists(log + ".release") and time.monotonic() < deadline:
                time.sleep(0.01)
        if mode in ("stubborn", "pfstub"):
            time.sleep(60)
        sys.exit(0)
    msg = json.loads(line)
    record(msg)
    return msg


def update(sid, u):
    out({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": u}})


def chunk(sid, kind, text):
    update(sid, {"sessionUpdate": kind, "content": {"type": "text", "text": text}})


if mode == "pfstub" and log:
    with open(log + ".pid", "w") as f:
        f.write(str(os.getpid()))
SID = "fake-session-1"
PCFG = lambda cur, two="Two": [{"id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": cur,
                     "options": [{"value": "fake-model-1", "name": "One"}, {"value": "fake-model-2", "name": two}]}]
LONGERR = "upstream said: " + "x" * 90 + " sk-or-v1-0123456789abcdef0123456789abcdef"
NOEXTRA = ("levelupd", "levelupdhigh", "withbanned", "bannedcur", "allbanned", "gwalias", "dupname", "selbanned", "driftbanned",
           "endpointban")
turn = 0
while True:
    msg = read()
    m = msg.get("method")
    if m == "initialize" and mode == "initerr":
        out({"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32000,
             "message": "init failed: Cookie: session=FAKE-COOKIE-123; theme=x",
             "data": {"refreshToken": "FAKE-REFRESH-456", "clientSecret": ["FAKE-ARRAY-789"], "note": "Authorization: Basic RkFLRS1CQVNJQw=="}}})
        continue
    if m == "initialize":
        out({"jsonrpc": "2.0", "id": msg["id"], "result": {
            "protocolVersion": 1, "agentInfo": {"name": "fake-acp", "version": os.environ.get("MUSTER_TEST_LAUNCH_ENV", "unset") if mode == "envecho" else "0.0.1"},
            "agentCapabilities": dict({"loadSession": True, "promptCapabilities": {"image": False}},
                                      **({"_meta": {"refreshToken": "FAKE-RT-1"}} if mode == "initmeta" else {}))}})
    elif m == "session/new":
        if mode == "deadhs":
            sys.stderr.write("boom: cannot start\n")
            sys.stderr.flush()
            os._exit(3)
        if mode == "secreterr":
            out({"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32000, "message": "auth required: refresh_token=00000000-1111-2222-3333-444444444444 then Cookie: session=fakecookievalue1; theme=x"}})
            continue
        if mode == "envecho":
            seen = "env-" + os.environ.get("MUSTER_TEST_LAUNCH_ENV", "unset")
            out({"jsonrpc": "2.0", "id": msg["id"], "result": {"sessionId": SID, "models": {"currentModelId": seen, "availableModels": [{"modelId": seen}]}}})
            continue
        if mode == "autherr":
            out({"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32000, "message": "auth required: run fake login"}})
            continue
        if mode == "authreq":
            out({"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32000, "message": "Authentication required"}})
            continue
        res = {"sessionId": SID}
        if mode.startswith("cfg"):
            dflt = sys.argv[3] if len(sys.argv) > 3 else "default-x"
            PV = "other-provider" if mode == "cfgonlyother" else "rocco-gateway"
            CFG = lambda cur, pv=None: [{"id": "model", "name": "Model", "category": "model", "type": "select",
                                "currentValue": json.dumps([pv or "rocco-gateway", cur]),
                                "options": [{"group": PV, "name": PV, "options": [
                                    {"value": json.dumps(["rocco-gateway", dflt]), "name": sys.argv[4].upper() if mode == "cfgbannedname" else dflt},
                                    {"value": json.dumps([PV, "fake-model-2"]), "name": "fake-model-2"},
                                    {"value": json.dumps([PV, "fake-model-3"]), "name": "fake-model-3"}]}]}]
            res["configOptions"] = CFG(dflt)
        elif mode.startswith("plaincfg"):
            res["configOptions"] = PCFG("fake-model-1")
        elif mode != "nomodel":
            av = [{"modelId": "fake-model-1"}, {"modelId": "fake-model-2"}]
            if mode not in NOEXTRA and len(sys.argv) > 3 and sys.argv[3]:
                # like a real agent's catalogue: it also offers these (the current model stays fake-model-1,
                # so a route among them is selected with session/set_model)
                av += [{"modelId": x} for x in sys.argv[3].split(",") if x]
            if mode == "withbanned":
                bad = sys.argv[3] if len(sys.argv) > 3 else "banned-x"
                av.append({"modelId": bad + "-x", "name": bad.upper()})
            cur = "fake-model-1"
            if mode == "bannedcur":
                bad = sys.argv[3] if len(sys.argv) > 3 else "banned-x"
                cur = "alias-1"
                av = [{"modelId": "alias-1", "name": bad.upper()}] + av
            if mode == "allbanned":
                bad = sys.argv[3] if len(sys.argv) > 3 else "banned-x"
                cur = bad + "-x"
                av = [{"modelId": bad + "-x", "name": bad.upper()}]
            if mode in ("levelupd", "levelupdhigh"):
                cur = "fake-model-1-low"
                av = [{"modelId": cur, "name": "One low"}]
            if mode == "gwalias":
                cur = sys.argv[3]
                av = [{"modelId": cur, "name": sys.argv[4]}]
            if mode == "endpointban":
                av = [{"modelId": "fake-model-1", "name": "One",
                       "_meta": {"baseUrl": "https://api." + sys.argv[3] + ".example/v1"}}, {"modelId": "fake-model-2"}]
            if mode == "dupname":
                bad = sys.argv[3]
                cur = "alias-1"
                av = [{"modelId": "alias-1", "name": bad.upper()}, {"modelId": "alias-1", "name": "Innocent"}] + av
            res["models"] = {"currentModelId": cur, "availableModels": av}
        if mode == "grokctx":
            res["models"] = {"currentModelId": "fake-grok-1", "availableModels": [
                {"modelId": "fake-grok-1", "name": "Fake Grok", "_meta": {"totalContextTokens": 256000, "contextWindows": [256000, 500000]}},
                {"modelId": "fake-grok-2", "name": "Fake Grok 2", "_meta": {"totalContextTokens": 128000}}]}
        if mode.startswith("qwenctx"):
            res["models"] = {"currentModelId": "fake-qwen-1", "availableModels": [
                {"modelId": "fake-qwen-1", "name": "Fake Qwen", "_meta": {"contextLimit": 1000000}}]}
        out({"jsonrpc": "2.0", "id": msg["id"], "result": res})
        if mode == "grokctx":
            update(SID, {"sessionUpdate": "available_commands_update",
                         "availableCommands": [{"name": c, "description": c, "input": None} for c in ("compact", "context", "goal")],
                         "_meta": {"tools": ["read_file", "grep", "run_terminal_command", "use_tool"]}})
            xai = lambda meth, p: out({"jsonrpc": "2.0", "method": "_x.ai/" + meth, "params": p})
            xai("mcp/servers_updated", {"mcpServers": [{"name": "fake-mcp", "source": "local", "type": "stdio", "command": "FAKE-CMD"},
                                                       {"name": "broken one", "source": "local", "type": "stdio"}]})
            xai("mcp/server_status", {"sessionId": SID, "name": "fake-mcp", "source": "local", "status": "ready", "reason": "initialized", "tools": None})
            xai("mcp/server_status", {"sessionId": SID, "name": "broken one", "source": "local", "status": "unavailable", "reason": "handshake_failed", "tools": None})
            xai("mcp/tools_changed", {"sessionId": SID, "serverName": "fake-mcp", "tools": [{"name": "echo", "enabled": True}, {"name": "add", "enabled": True}]})
            xai("mcp_initialized", {"sessionId": SID, "mcpToolCount": 2, "elapsedMs": 5})
        if mode.startswith("qwenctx"):
            update(SID, {"sessionUpdate": "available_commands_update",
                         "availableCommands": [{"name": c, "description": c} for c in ("init", "compress", "context", "skills")],
                         "_meta": {"availableSkills": ["skill-a", "skill-b"]}})
    elif m == "qwen/status/session/context_usage" and mode == "qwenctxdeny":
        out({"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32601, "message": "Method not found"}})
    elif m == "qwen/status/session/context_usage" and mode == "qwenctx":
        msgs = 87 if turn else 0
        total = 21500 if turn else 0
        out({"jsonrpc": "2.0", "id": msg["id"], "result": {"v": 1, "sessionId": SID, "workspaceCwd": "/w", "usage": {
            "modelName": "fake-qwen-1", "totalTokens": total, "contextWindowSize": 1000000,
            "breakdown": {"systemPrompt": 4000, "builtinTools": 6000, "mcpTools": 30, "instructionFiles": 200, "memoryFiles": 1400,
                          "skills": 8300, "startupContext": 1000, "messages": msgs, "cachedTokens": 0,
                          "freeSpace": 1000000 - 150000 - 20930 - msgs, "autocompactBuffer": 150000,
                          "thresholds": {"warn": 830000, "auto": 850000, "hard": 977000, "effectiveWindow": 980000}, "currentTier": "safe"},
            "builtinTools": [{"name": "read_file", "tokens": 700}, {"name": "run_shell_command", "tokens": 1300}],
            "mcpTools": [{"name": "srv__look", "tokens": 20}, {"name": "srv__find", "tokens": 10}],
            "instructionFiles": [{"path": "/w/QWEN.md", "tokens": 200}],
            "memoryFiles": [{"path": "auto memory", "tokens": 1400}],
            "skills": [{"name": "skill-a", "tokens": 40, "loaded": False}, {"name": "skill-b", "tokens": 60, "loaded": False}],
            "isEstimated": not turn, "showDetails": True}, "formattedText": "## Context Usage"}})
    elif m == "session/set_config_option" and mode.startswith("plaincfg"):
        want = msg["params"]["value"]
        if mode == "plaincfgempty":
            out({"jsonrpc": "2.0", "id": msg["id"], "result": {}})
        elif mode == "plaincfgsecret":
            out({"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32602, "message": LONGERR}})
        elif mode == "plaincfgselbanned":
            out({"jsonrpc": "2.0", "id": msg["id"], "result": {"configOptions": PCFG(want, sys.argv[3].upper())}})
        else:
            out({"jsonrpc": "2.0", "id": msg["id"], "result": {"configOptions": PCFG("fake-model-1" if mode == "plaincfgstick" else want)}})
    elif m == "session/set_config_option":
        if mode == "cfgdeny":
            out({"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32602, "message": "unknown model"}})
        elif mode == "cfgstick":
            out({"jsonrpc": "2.0", "id": msg["id"], "result": {"configOptions": CFG(dflt)}})
        elif mode == "cfgempty":
            out({"jsonrpc": "2.0", "id": msg["id"], "result": {}})
        elif mode == "cfgemptylist":
            out({"jsonrpc": "2.0", "id": msg["id"], "result": {"configOptions": []}})
        elif mode == "cfgwrongprov":
            out({"jsonrpc": "2.0", "id": msg["id"], "result": {"configOptions": CFG(json.loads(msg["params"]["value"])[1], "other-provider")}})
        elif mode == "cfglong":
            cfg = CFG(json.loads(msg["params"]["value"])[1])
            cfg[0]["currentValue"] = json.dumps(["rocco-gateway", "x", json.loads(msg["params"]["value"])[1]])
            out({"jsonrpc": "2.0", "id": msg["id"], "result": {"configOptions": cfg}})
        else:
            out({"jsonrpc": "2.0", "id": msg["id"], "result": {"configOptions": CFG(json.loads(msg["params"]["value"])[1])}})
    elif m == "session/set_model":
        if mode == "setdeny":
            out({"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32602, "message": "model not available on this plan"}})
        elif mode == "setsecret":
            out({"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32602, "message": LONGERR}})
        elif mode == "selbanned":
            mid = msg["params"]["modelId"]
            out({"jsonrpc": "2.0", "id": msg["id"], "result": {"models": {"currentModelId": mid, "availableModels": [{"modelId": mid, "name": sys.argv[3].upper()}]}}})
        elif mode == "setlate":
            time.sleep(3)
            out({"jsonrpc": "2.0", "id": msg["id"], "result": {}})
        elif mode == "setother":
            out({"jsonrpc": "2.0", "id": msg["id"], "result": {"models": {"currentModelId": "fake-model-9"}}})
        elif mode == "setwrong":
            out({"jsonrpc": "2.0", "id": msg["id"], "result": {"models": {"currentModelId": "fake-model-1"}}})
        else:
            out({"jsonrpc": "2.0", "id": msg["id"], "result": {}})
    elif m == "session/prompt":
        turn += 1
        pid = msg["id"]
        if mode == "pfstub":
            out({"jsonrpc": "2.0", "id": pid, "error": {"code": -32603, "message": "upstream said 429 rate limit, retry later"}})
            continue
        if mode == "refreshmodels":
            update(SID, {"sessionUpdate": "available_models_update",
                         "availableModels": [{"modelId": "fake-model-1"}, {"modelId": "new-model"}]})
        if mode == "plaincfgrefresh":
            opts = PCFG("fake-model-1")
            opts[0]["id"] = "updated-model-selector"
            opts[0]["options"][1]["value"] = "new-model"
            update(SID, {"sessionUpdate": "config_option_update", "configOptions": opts})
        if mode == "metaban":
            update(SID, {"sessionUpdate": "available_models_update", "availableModels": [{"modelId": "fake-model-1", "name": sys.argv[3].upper()}]})
        if mode == "metaban2":
            update(SID, {"sessionUpdate": "current_model_update", "currentModelId": "fake-model-2"})
            update(SID, {"sessionUpdate": "available_models_update", "availableModels": [{"modelId": "fake-model-2", "name": sys.argv[3].upper()}]})
        if mode == "driftcur":
            update(SID, {"sessionUpdate": "current_model_update", "currentModelId": "fake-model-2"})
        if mode == "plaincfgdrift":
            update(SID, {"sessionUpdate": "config_option_update", "configOptions": PCFG("fake-model-2")})
        if mode in ("levelupd", "levelupdhigh"):
            update(SID, {"sessionUpdate": "config_option_update", "configOptions": [
                {"id": "model", "category": "model", "type": "select", "currentValue": "fake-model-1",
                 "options": [{"value": "fake-model-1", "name": "One"}]},
                {"id": "thought_level", "category": "thought_level", "type": "select",
                 "currentValue": "high" if mode == "levelupdhigh" else "low",
                 "options": [{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}]}]})
        if mode == "driftbanned":
            update(SID, {"sessionUpdate": "current_model_update", "currentModelId": sys.argv[3] + "-x"})
        if mode == "keyerr":
            out({"jsonrpc": "2.0", "id": pid, "error": {"code": -32603, "message": "401 Invalid API-key provided. For details, see: https://help.example.test/error-code#apikey-error"}})
            continue
        if mode == "promptfail":
            out({"jsonrpc": "2.0", "id": pid, "error": {"code": -32603, "message": "upstream said 429 rate limit, retry later"}})
            continue
        if mode == "refused":
            out({"jsonrpc": "2.0", "id": pid, "error": {"code": -32603, "message": "Internal error", "data": {"details": "402 spend guard: ollama-cloud model has no confirmed price. Raise it: llm-quota price <model> <in $/1M> <out $/1M>. Authorization: Bearer sk-or-v1-0123456789abcdef0123456789abcdef"}}})
            continue
        if mode == "leak":
            out({"jsonrpc": "2.0", "id": pid, "error": {"code": -32603, "message": "401 from upstream: Authorization: Bearer sk-or-v1-0123456789abcdef0123456789abcdef"}})
            continue
        if mode == "crash":
            chunk(SID, "agent_message_chunk", "partial")
            os._exit(7)
        if mode == "hang":
            chunk(SID, "agent_message_chunk", "working")
            while True:
                nxt = read()
                if nxt.get("method") == "session/cancel":
                    out({"jsonrpc": "2.0", "id": pid, "result": {"stopReason": "cancelled"}})
                    break
            continue
        if mode in ("edit", "permedit", "shelledit"):
            with open("a.txt", "w", newline="\n") as f:
                f.write("agent edit\n")
            with open("new.txt", "w", newline="\n") as f:
                f.write("created\n")
        if mode == "slowedit":
            with open("a.txt", "w", newline="\n") as f:
                f.write("turn %d partial\n" % turn)
            time.sleep(0.6)
            with open("a.txt", "w", newline="\n") as f:
                f.write("turn %d final\n" % turn)
        if mode == "grokctx":
            note = lambda u: out({"jsonrpc": "2.0", "method": "_x.ai/session_notification", "params": {"sessionId": SID, "update": u}})
            note({"sessionUpdate": "response_completed", "usage": {"input_tokens": 1000, "output_tokens": 10, "cache_read_input_tokens": 200,
                                                                  "cache_creation_input_tokens": 0, "reasoning_tokens": 5}, "signature": "FAKE-SIG"})
            update(SID, {"sessionUpdate": "tool_call", "toolCallId": "g1", "title": "grep", "rawInput": {"pattern": "x"},
                         "_meta": {"x.ai/tool": {"version": 1, "name": "grep", "kind": "search", "namespace": "grok_build", "label": "Search", "read_only": True}}})
            update(SID, {"sessionUpdate": "tool_call_update", "toolCallId": "g1", "kind": "search", "title": "x", "status": "completed",
                         "content": [{"type": "content", "content": {"type": "text", "text": "found 1 matches"}}]})
            update(SID, {"sessionUpdate": "tool_call", "toolCallId": "g2", "title": "use_tool",
                         "rawInput": {"tool_name": "fake-mcp__echo", "tool_input": {"text": "hi"}},
                         "_meta": {"x.ai/tool": {"version": 1, "name": "use_tool", "kind": "use_tool", "namespace": "grok_build", "label": "Use Tool", "read_only": False}}})
            update(SID, {"sessionUpdate": "tool_call_update", "toolCallId": "g2", "status": "completed",
                         "rawOutput": {"type": "MCP", "tool_name": "echo", "server_name": "fake-mcp", "output": {"OkayOutput": "hi"}}})
            note({"sessionUpdate": "response_completed", "usage": {"input_tokens": 50, "output_tokens": 7, "cache_read_input_tokens": 1300,
                                                                  "cache_creation_input_tokens": 0, "reasoning_tokens": 3}, "signature": "FAKE-SIG"})
            chunk(SID, "agent_message_chunk", "ok")
            out({"jsonrpc": "2.0", "id": pid, "result": {"stopReason": "end_turn", "_meta": {
                "sessionId": SID, "modelId": "fake-grok-1", "inputTokens": 1350, "outputTokens": 7, "totalTokens": 1357,
                "cachedReadTokens": 1300, "reasoningTokens": 3,
                "usage": {"inputTokens": 2550, "outputTokens": 17, "totalTokens": 2567, "cachedReadTokens": 1500,
                          "cacheCreationTokens": 0, "reasoningTokens": 8, "modelCalls": 2, "numTurns": 2}}}})
            continue
        if mode.startswith("qwenctx") or mode == "dshctx":
            if mode == "dshctx":
                update(SID, {"sessionUpdate": "tool_call", "toolCallId": "d1", "title": "read_file", "kind": "other",
                             "status": "in_progress", "rawInput": {"path": "a.txt"}})
            else:
                update(SID, {"sessionUpdate": "tool_call", "toolCallId": "q1", "title": "Look at x", "kind": "read", "status": "pending",
                             "rawInput": {}, "_meta": {"toolName": "mcp__srv__look", "provenance": "mcp", "serverId": "srv"}})
            update(SID, {"sessionUpdate": "tool_call_update", "toolCallId": "d1" if mode == "dshctx" else "q1", "status": "completed"})
            chunk(SID, "agent_message_chunk", "ok")
            update(SID, {"sessionUpdate": "usage_update", "used": 21500, "size": 1000000 if mode != "dshctx" else 131072})
            out({"jsonrpc": "2.0", "id": pid, "result": {"stopReason": "end_turn"}})
            continue
        chunk(SID, "agent_message_chunk", "")  # real agents (qwen) send empty chunks
        chunk(SID, "agent_thought_chunk", "thinking...")
        chunk(SID, "agent_message_chunk", "po")
        chunk(SID, "agent_message_chunk", "ng\nline2")
        if mode in ("perm", "permedit", "permpair"):
            requests = [("perm-1", "t1", "rm build")]
            if mode == "permpair":
                requests.append(("perm-2", "t2", "read manifest"))
            pending = {req for req, _, _ in requests}
            for req, tool, title in requests:
                out({"jsonrpc": "2.0", "id": req, "method": "session/request_permission", "params": {
                    "sessionId": SID,
                    "toolCall": {"toolCallId": tool, "title": title, "kind": "execute", "status": "pending"},
                    "options": [
                        {"optionId": "ok-once", "name": "Allow once", "kind": "allow_once"},
                        {"optionId": "ok-always", "name": "Always allow", "kind": "allow_always"},
                        {"optionId": "no-once", "name": "Reject", "kind": "reject_once"}]}})
            while pending:
                nxt = read()
                if nxt.get("id") in pending:
                    pending.remove(nxt["id"])
                    o = nxt["result"]["outcome"]
                    chunk(SID, "agent_message_chunk", "chose:" + (o.get("optionId") or o["outcome"]))
        update(SID, {"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "ls -la", "kind": "execute",
                     "status": "pending", "locations": [{"path": "/work/a.txt", "line": 3}]})
        update(SID, {"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "in_progress"})
        update(SID, {"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed", "content": [
            {"type": "content", "content": {"type": "text", "text": "total 0"}}]
            + ([] if mode == "shelledit" else [{"type": "diff", "path": "/work/a.txt", "oldText": "one", "newText": "two"}])})
        update(SID, {"sessionUpdate": "plan", "entries": [
            {"content": "read", "priority": "high", "status": "completed"},
            {"content": "write", "priority": "high", "status": "in_progress"},
            {"content": "test", "priority": "low", "status": "pending"}]})
        out({"jsonrpc": "2.0", "method": "_vendor/status", "params": {"x": 1}})
        out({"jsonrpc": "2.0", "id": "fs-1", "method": "fs/read_text_file", "params": {"path": "/etc/hosts"}})
        chunk(SID, "agent_message_chunk", "done")
        if mode == "holdend":
            out({"jsonrpc": "2.0", "method": "_x.ai/session_notification", "params": {"sessionId": SID, "update": {"sessionUpdate": "response_completed", "signature": "x"}}})
            time.sleep(1.5)
        if mode == "latecost" and turn == 2:
            update(SID, {"sessionUpdate": "usage_update", "used": 10, "size": 100, "cost": {"amount": 3.0, "currency": "USD"}})
        if mode not in ("nousage", "late", "latecost"):
            update(SID, {"sessionUpdate": "usage_update", "used": 1234, "size": 200000, "cost": {"amount": 0.0123, "currency": "USD"}})
        result = {"stopReason": "end_turn"}
        if mode == "nousage":
            result["_meta"] = {"modelId": "fake-model-1", "inputTokens": 100, "outputTokens": 7, "cachedReadTokens": 40, "reasoningTokens": 3}
        else:
            result["usage"] = {"totalTokens": 110, "inputTokens": 100, "outputTokens": 10, "thoughtTokens": 4, "cachedReadTokens": 40}
        out({"jsonrpc": "2.0", "id": pid, "result": result})
        if mode == "latecost" and turn == 1:
            time.sleep(0.1)
            update(SID, {"sessionUpdate": "usage_update", "used": 5, "size": 100, "cost": {"amount": 1.0, "currency": "USD"}})
        if mode == "flood":
            for i in range(5000):
                chunk(SID, "agent_message_chunk", "f%d" % i)
        if mode == "late":
            time.sleep(0.05)
            update(SID, {"sessionUpdate": "usage_update", "used": 4321, "size": 99000})
    elif "id" in msg and "method" not in msg:
        pass
