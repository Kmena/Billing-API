"""CL01 W3-R1. Synthetic child processes. No fiscal execution or inherited environment."""
import http.server
import json
import os
from pathlib import Path
import socket
import ssl
import subprocess
import http.client
import urllib.parse
import threading
import time

assert Path('/.dockerenv').exists() and [n for _, n in socket.if_nameindex()] == ['lo']
assert socket.gethostbyname("vt04-sim") == "127.0.0.1"
assert any(line.startswith("tmpfs /etc/ssl/certs tmpfs ") for line in Path("/proc/mounts").read_text().splitlines())
assert not Path('/etc/ssl/certs/ca-certificates.crt').exists()
assert socket.gethostbyname("vt04-prohibited") == "127.0.0.1"
built = subprocess.run(["cargo","test","--locked","--offline","--features","lab","-j2",
                        "--lib","--no-run","--message-format=json"],stdout=subprocess.PIPE,check=True)
program, = [o["executable"] for o in map(json.loads,built.stdout.splitlines())
            if o.get("executable") and o.get("profile",{}).get("test")]

for d in ['/tmp/tokens','/tmp/storage']:
    Path(d).mkdir(mode=0o700)
base = dict(NODE_ENV="test",USE_REAL_HACIENDA="false",EMAIL_USE_REAL="false",
            BILLING_TRANSPORT="SIMULATOR_TLS",BILLING_TOKEN_DIR="/tmp/tokens",
            LOCAL_STORAGE_PATH="/tmp/storage",BILLING_HACIENDA_CERT_SHA256="f"*64,
            BILLING_STAG_ALLOWED_COMPANY_ID="a0b1c2d3-1234-4567-8abc-abcdef012345")
failed=[]
def run(label, name="r1_guard", positive=False, **changes):
    env={k:v for k,v in dict(base,**changes).items() if v is not None}
    env["W3_EXPECT"]="allowed" if positive else "denied"
    cmd=[program, "emission::delivery::worker::cl01_tests::cl01_"+name, "--exact", "--ignored"]
    now=time.monotonic()
    p=subprocess.run(cmd,env=env,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,timeout=42)
    ok=p.returncode==0 and b"1 passed" in p.stdout
    if not ok:
        failed.append(label)
        for line in p.stdout.decode().splitlines():
            if "panicked at" in line:
                print("assertion",line.split("panicked at")[-1][:100])
    print(label,"PASS" if ok else "FAIL",round(time.monotonic()-now,2),flush=True)

company = base["BILLING_STAG_ALLOWED_COMPANY_ID"]
for label, value, ok in [
    ("absent", None, True), ("different", "1"+company[1:], True),
    ("distinct-upper", ("1"+company[1:]).upper(), True),
    ("same", company, False), ("compact", company.replace("-", ""), False),
    ("upper", company.upper(), False), ("upper-compact", company.upper().replace("-", ""), False),
    ("braced", "{"+company+"}", False), ("empty", "", False), ("invalid", "not-uuid", False),
    ("padding", company+" ", False), ("nonutf", bytes([255]), False),
    ("nil", "00000000-0000-0000-0000-000000000000", False),
]:
    run(label, positive=ok, DEMO_STAG_PROTECTED_COMPANY_ID=value)
for label in ["cut", "restart-cut"]:
    run(label, BILLING_TRANSPORT="OFF")
run("explicit-lab-restart", positive=True)
for age in [0, 1, 604800, 604801]:
    run("age-"+str(age), "r1_age", 1 <= age <= 604800, BILLING_QUEUE_AGE=str(age))
run("single-even-on-override", "r1_uncertain", SPEC10_SINGLE_STAG_POST="false")

# All witnesses must be reachable with the same CA before exercising the adapter.
ca = "/etc/ssl/certs/ca-certificates.crt"
subprocess.run(["openssl","req","-x509","-newkey","rsa:2048","-nodes","-days","1",
                "-subj","/CN=fixture","-addext",
                "subjectAltName=DNS:vt04-sim,DNS:vt04-prohibited,IP:127.0.0.1",
                "-keyout","/tmp/server.key","-out",ca],check=True,stderr=subprocess.DEVNULL)
server = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
server.load_cert_chain(ca,"/tmp/server.key")
client = ssl.create_default_context(cafile=ca)
key = "506"+"8"*47
token = "/auth/realms/rut-stag/protocol/openid-connect/token"
query = "/recepcion/v1/recepcion/"+key
targets = [
    ("production", "vt04-prohibited", 8444, "/production"),
    ("alien", "vt04-sim", 8443, "/auth/realms/alien/protocol/openid-connect/token"),
    ("direct", "127.0.0.1", 8445, "/direct"),
]
events = []
counts = {"auth":0, "query":0}

class Witness(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, code, obj, location=None):
        self.send_response(code)
        if location:
            self.send_header("Location", location)
        encoded = json.dumps(obj).encode()
        self.send_header("Content-Type","application/json")
        self.send_header("Content-Length",str(len(encoded)))
        self.end_headers()
        self.wfile.write(encoded)

    def do_GET(self):
        port = self.server.server_port
        body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        for name, host, dest, path in targets:
            if (port,self.path) == (dest,path):
                events.append(name)
                return self.reply(200, {})
        form = dict(client_id=["api-stag"],grant_type=["password"],username=["sample"],password=["sample"])
        if (port,self.headers.get("Host")) != (8443, "vt04-sim:8443"):
            route = None
        elif (self.command,self.path) == ("POST",token) and urllib.parse.parse_qs(body.decode()) == form:
            route = "auth"
        elif (self.command,self.path) == ("GET",query) and self.headers.get("Authorization") == "Bearer synthetic":
            route = "query"
        else:
            route = None
        if not route:
            events.append("unexpected")
            return self.reply(400, {})
        n = counts[route]
        counts[route] += 1
        if n < len(targets):
            label, host, dest, path = targets[n]
            events.append(route+"-307-"+label)
            return self.reply(307, {}, "https://"+host+":"+str(dest)+path)
        events.append(route+"-200")
        if route == "auth":
            return self.reply(200,dict(token_type="Bearer",access_token="synthetic",expires_in=120))
        return self.reply(200,{"clave":key,"fecha":"2026-01-01T00:00:00Z","ind-estado":"procesando"})

    do_POST = do_GET

servers = []
for port in (8443,8444,8445):
    listener = http.server.ThreadingHTTPServer(("127.0.0.1",port), Witness)
    listener.socket = server.wrap_socket(listener.socket, server_side=True)
    threading.Thread(target=listener.serve_forever, daemon=True).start()
    servers.append(listener)
for label, host, port, path in targets:
    for verb in ("GET","POST"):
        probe = http.client.HTTPSConnection(host,port,context=client,timeout=3)
        probe.request(verb,path)
        response = probe.getresponse()
        assert response.status == 200
        response.read()
        probe.close()
assert events == [item[0] for item in targets for _ in range(2)]
print("controls", events, flush=True)
events.clear()
run("fixed-transport", "r1_fixed")
for listener in servers:
    listener.shutdown()
    listener.server_close()
expected = [kind+"-"+suffix for kind in ("auth","query")
            for suffix in ("307-production","307-alien","307-direct","200")]
print("adapter",events,flush=True)
assert events == expected and not failed, failed
