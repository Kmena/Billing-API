"""Health checks confined to the local containers."""
import json
import socket
import ssl
import sys
import time
import urllib.request
from pathlib import Path

role = sys.argv[1]
if role in ("api", "standalone"):
    with urllib.request.urlopen("http://127.0.0.1:3000/health/ready", timeout=2) as r:
        data = json.load(r)
    if data["status"] != "ok" or data["details"]["database"]["status"] != "up":
        sys.exit(1)
elif role == "tls":
    context = ssl.create_default_context(cafile="/mock/tls.crt")
    with socket.create_connection(("127.0.0.1", 8443), timeout=2) as sock:
        with context.wrap_socket(sock, server_hostname="vt04-sim"):
            pass
elif role != "worker":
    sys.exit(1)

if role in ("worker", "standalone"):
    if Path("/proc/1/exe").resolve().name != "billing":
        sys.exit(1)
    # Written in private tmpfs after a successful SQL heartbeat.
    try:
        stamp = Path("/tmp/billing-worker.ready").stat()
    except OSError:
        sys.exit(1)
    if stamp.st_size != 36 or not 0 <= time.time() - stamp.st_mtime < 10:
        sys.exit(1)
