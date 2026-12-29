"""Health checks confined to the local containers."""
import json
import socket
import ssl
import sys
import urllib.request
from pathlib import Path

if sys.argv[1] == "api":
    with urllib.request.urlopen("http://127.0.0.1:3000/health/ready", timeout=2) as r:
        data = json.load(r)
    if data["status"] != "ok" or data["details"]["database"]["status"] != "up":
        sys.exit(1)
elif sys.argv[1] == "tls":
    context = ssl.create_default_context(cafile="/mock/tls.crt")
    with socket.create_connection(("127.0.0.1", 8443), timeout=2) as sock:
        with context.wrap_socket(sock, server_hostname="vt04-sim"):
            pass
elif sys.argv[1] == "worker":
    if Path("/proc/1/exe").resolve().name != "billing-worker":
        sys.exit(1)
else:
    sys.exit(1)
