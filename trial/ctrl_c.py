"""On Windows: starts a server in a console of its own, waits until it is ready, and presses Ctrl+C there.

python ctrl_c.py <program> [<argument>...]
"""
import os
import signal
import subprocess
import sys
import tempfile
import time
import urllib.request

INNER = "--in-its-own-console"

if sys.argv[1] != INNER:
    # Ctrl+C goes to every program of a console: this one gets a console that holds nothing else.
    ran = subprocess.run(
        [sys.executable, __file__, INNER, *sys.argv[1:]],
        creationflags=subprocess.CREATE_NO_WINDOW,
        capture_output=True,
        text=True,
        timeout=180,
    )
    print(ran.stdout, ran.stderr, sep="")
    sys.exit(ran.returncode)

signal.signal(signal.SIGINT, lambda *_: None)
LOG = os.path.join(tempfile.mkdtemp(), "server.log")
with open(LOG, "wb") as log:
    server = subprocess.Popen(sys.argv[2:], stdout=log, stderr=subprocess.STDOUT)
    ready = False
    for _ in range(60):
        try:
            urllib.request.urlopen("http://localhost:8080/health/ready", timeout=2)
            ready = True
            break
        except OSError:
            time.sleep(1)
    print("ready:", ready)
    os.kill(0, signal.CTRL_C_EVENT)
    try:
        code = server.wait(60)
    except subprocess.TimeoutExpired:
        server.kill()
        code = "nothing: it still ran after a minute"
print("after Ctrl+C the server ended with", code)
print("".join(open(LOG, encoding="utf-8", errors="replace").readlines()[-6:]))
sys.exit(0 if ready and code == 0 else 1)
