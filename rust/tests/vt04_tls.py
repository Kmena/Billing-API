"""Run the actual permanent Rust adapter only under a Docker network-none lab."""
import http.server
import json
import os
from pathlib import Path
import socket
import ssl
import subprocess
import threading

def require(ok):
    if not ok:
        raise RuntimeError("Requires private loopback, simulated names and ephemeral trust")

require(Path("/.dockerenv").exists() and [n for _, n in socket.if_nameindex()] == ["lo"])
require(socket.gethostbyname("vt04-sim") == "127.0.0.1")
require(any(line.startswith("tmpfs /etc/ssl/certs tmpfs ") for line in Path("/proc/mounts").read_text().splitlines()))
cert = "/etc/ssl/certs/ca-certificates.crt"
require(not Path(cert).exists())
subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                "-subj", "/CN=fixture", "-addext", "subjectAltName=DNS:vt04-sim",
                "-keyout", "/tmp/synthetic.key", "-out", cert], check=True, stderr=subprocess.DEVNULL)
key = "506" + "8"*47
calls = []
class Provider(http.server.BaseHTTPRequestHandler):
    def log_message(self,*args):
        pass

    def reply(self, code, data=None, cause=None):
        self.send_response(code)
        if cause:
            self.send_header("X-Error-Cause",cause)
        self.end_headers()
        if data is not None:
            self.wfile.write(json.dumps(data).encode())

    def do_POST(self):
        raw=self.rfile.read(int(self.headers["Content-Length"]))
        if self.path=="/auth/realms/rut-stag/protocol/openid-connect/token":
            calls.append("oauth")
            require(raw==b"client_id=api-stag&grant_type=password&username=synthetic&password=a%26b")
            n=calls.count("oauth")
            self.reply(200,dict(token_type="Bearer",access_token="sample"+str(n),expires_in=60 if n<3 else 0))
        else:
            calls.append("post")
            require(self.path=="/recepcion/v1/recepcion" and self.headers["Authorization"]=="Bearer sample1")
            require(json.loads(raw)=={"clave":key})
            self.reply(401)
    def do_GET(self):
        calls.append("get")
        require(self.path=="/recepcion/v1/recepcion/"+key)
        n=calls.count("get")
        require(self.headers["Authorization"]=="Bearer sample"+("1" if n<3 else "2"))
        if n in (1,4):
            self.reply(400,cause=f"El comprobante [{key}] no ha sido recibido.")
        elif n in (2,3):
            self.reply(401)
        elif n==5:
            self.reply(400,cause="Bad request")
        else:
            self.reply(200,{"clave":"506" if n==6 else key,"ind-estado":"aceptado"})

server=http.server.ThreadingHTTPServer(("127.0.0.1",8443),Provider)
ssl_context=ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ssl_context.load_cert_chain(cert,"/tmp/synthetic.key")
server.socket=ssl_context.wrap_socket(server.socket,server_side=True)
threading.Thread(target=server.serve_forever,daemon=True).start()
Path("/tmp/tokens").mkdir(mode=0o700)
env=dict(NODE_ENV="test",USE_REAL_HACIENDA="false",EMAIL_USE_REAL="false",
         BILLING_TRANSPORT="SIMULATOR_TLS",BILLING_TOKEN_DIR="/tmp/tokens",BILLING_HACIENDA_CERT_SHA256="f"*64)
built=subprocess.run(["cargo","test","--release","--locked","--offline","--features","lab","--lib",
                      "--no-run","--message-format=json"],check=True,stdout=subprocess.PIPE)
program,=[item["executable"] for item in map(json.loads,built.stdout.splitlines())
          if item.get("executable") and item.get("profile",{}).get("test")]
# Cargo/rustup can inject TLS trust environment settings when launching tests.
# Run the compiled test with exactly the same clean inputs as an isolated worker.
subprocess.run([program,"vt04_permanent_adapter","--ignored"],env=env,check=True)
server.shutdown()
require(calls==["oauth","get","post","get","oauth","get","get","get","get","get","oauth"])
print("Synthetic TLS", calls)
