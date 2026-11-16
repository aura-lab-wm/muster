#!/usr/bin/env python3
"""A fake Claude Code status line command. argv[1] = mode, argv[2] = a path (mode-specific).

  echo    reads the JSON on stdin and prints two rows with SGR colours: the model's display name,
          the context percentage, the session id and $COLUMNS
  dump    writes stdin, argv, and the environment to the folder argv[2], prints "dumped"
  hang    starts a grandchild that sleeps 60 s (its pid goes to the file argv[2]), then sleeps itself
  flood   prints 200 KB
  escapes prints SGR colours mixed with OSC, cursor moves and a CR
  count   appends a line to the file argv[2], sleeps 0.6 s, prints how many runs the file shows
  say     prints argv[2] (with SGR colours around it), then a plain second row
  fail    exits 7 after printing a line
"""
import json, os, subprocess, sys, time

sys.stdout.reconfigure(newline="\n", encoding="utf-8")
mode = sys.argv[1] if len(sys.argv) > 1 else "echo"
arg = sys.argv[2] if len(sys.argv) > 2 else None

if mode == "echo":
    d = json.loads(sys.stdin.read() or "{}")
    cw = d.get("context_window") or {}
    print("\x1b[1m\x1b[35m%s\x1b[0m \x1b[2m·\x1b[0m \x1b[38;2;40;200;70m%s%%\x1b[0m" % ((d.get("model") or {}).get("display_name"), cw.get("used_percentage")))
    print("   sid=%s cols=%s" % (d.get("session_id"), os.environ.get("COLUMNS")))
elif mode == "dump":
    os.makedirs(arg, exist_ok=True)
    with open(os.path.join(arg, "stdin.json"), "w") as f:
        f.write(sys.stdin.read())
    with open(os.path.join(arg, "argv.json"), "w") as f:
        json.dump(sys.argv, f)
    with open(os.path.join(arg, "env.json"), "w") as f:
        json.dump(dict(os.environ), f)
    print("dumped")
elif mode == "hang":
    p = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
    with open(arg, "w") as f:
        f.write(str(p.pid))
    time.sleep(60)
elif mode == "flood":
    sys.stdout.write("x" * 200_000)
elif mode == "escapes":
    sys.stdout.write("\x1b]0;pwned\x07\x1b[31mred\x1b[0m\x1b[2J\x1b[Hsafe\rtext\x1b]8;;http://evil.example\x1b\\link\x1b]8;;\x1b\\\n")
elif mode == "count":
    with open(arg, "a") as f:
        f.write("run\n")
    time.sleep(0.6)
    with open(arg) as f:
        print("runs=%d" % len(f.readlines()))
elif mode == "say":
    print("\x1b[31m%s\x1b[0m" % arg)
    print("\x1b[32msecond\x1b[0m")
elif mode == "fail":
    print("partial")
    sys.exit(7)
