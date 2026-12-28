"""CL01 W3. Synthetic child processes. No fiscal execution or inherited environment."""
import http.server
import json
import os
from pathlib import Path
import socket
import ssl
import subprocess
import sys
import threading
import time

assert Path('/.dockerenv').exists() and [n for _, n in socket.if_nameindex()] == ['lo']
assert socket.gethostbyname("vt04-sim") == "127.0.0.1"
assert any(line.startswith("tmpfs /etc/ssl/certs tmpfs ") for line in Path("/proc/mounts").read_text().splitlines())
assert not Path('/etc/ssl/certs/ca-certificates.crt').exists()
diag = "--diagnose" in sys.argv
built = subprocess.run(["cargo","test","--locked","--offline","--features","lab","-j2",
                        "--lib","--no-run","--message-format=json"],stdout=subprocess.PIPE,check=True)
program, = [o["executable"] for o in map(json.loads,built.stdout.splitlines())
            if o.get("executable") and o.get("profile",{}).get("test")]

for d in ['/tmp/tokens','/tmp/storage','/tmp/storage/nested']:
    Path(d).mkdir(mode=0o700)
os.symlink('/tmp/storage','/tmp/storage-alias')
base = dict(NODE_ENV="test",USE_REAL_HACIENDA="false",EMAIL_USE_REAL="false",
            BILLING_TRANSPORT="SIMULATOR_TLS",BILLING_TOKEN_DIR="/tmp/tokens",
            LOCAL_STORAGE_PATH="/tmp/storage",BILLING_HACIENDA_CERT_SHA256="f"*64,
            BILLING_STAG_ALLOWED_COMPANY_ID="00000000-0000-0000-0000-000000000006")
failed=[]
def run(label, name="profile", positive=False, **changes):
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

legacy = dict(BILLING_TRANSPORT=None,BILLING_HACIENDA_CERT_SHA256=None,BILLING_SIMULATOR_PORT="8443")
profiles = {
    "missing-pin":{"BILLING_HACIENDA_CERT_SHA256":None},
    "invalid-pin":{"BILLING_HACIENDA_CERT_SHA256":"g"*64},
    "invalid-target":{"BILLING_TRANSPORT":"PRODUCTION"},
    "nonlab-mode":{"BILLING_TRANSPORT":"STAG"},
    "missing-mode":{"BILLING_TRANSPORT":None},
    "mixed-real":{"USE_REAL_HACIENDA":"true"},
    "mixed-email":{"EMAIL_USE_REAL":"true"},
    "missing-issuer":{"BILLING_STAG_ALLOWED_COMPANY_ID":None},
    "protected":{"DEMO_STAG_PROTECTED_COMPANY_ID":base["BILLING_STAG_ALLOWED_COMPANY_ID"]},
    "open-vault":{"BILLING_TOKEN_DIR":"/tmp"},
    "absent-vault":{"BILLING_TOKEN_DIR":None},
    "equal-vault":{"BILLING_TOKEN_DIR":"/tmp/storage"},
    "alias-vault":{"BILLING_TOKEN_DIR":"/tmp/storage-alias"},
    "nested-vault":{"BILLING_TOKEN_DIR":"/tmp/storage/nested"},
    "mixed-port":{"BILLING_SIMULATOR_PORT":"8443"},
    "downgrade":{"BILLING_TRANSPORT":None,"BILLING_SIMULATOR_PORT":"8443"},
    "mixed-order":{"BILLING_STAG_ORDER_IDEMPOTENCY":"cobros-11111111-1111-4111-8111-111111111111"},
}
for key in ['SSLKEYLOGFILE','SSL_CERT_FILE','SSL_CERT_DIR','CURL_CA_BUNDLE','OPENSSL_CONF','CURL_SSL_BACKEND']:
    profiles["trust-"+key]={key:"unused"}
run("tls",positive=True)
run("legacy",positive=True,**legacy)
for profile,env in profiles.items():
    run(profile,**env)
run("restart-cross-mode","legacy_mode",**legacy)
Path('/tmp/xml-only').mkdir(mode=0o700)
base["LOCAL_STORAGE_PATH"]="/tmp/xml-only"
events=[]
stage=""
class Double(http.server.BaseHTTPRequestHandler):
    def log_message(self,*args): pass
    def reply(self,code,data):
        self.send_response(code)
        self.send_header("Content-Length",str(len(data)))
        self.end_headers()
        try:
            self.wfile.write(data)
        except (BrokenPipeError,ConnectionError,ssl.SSLError):
            pass
    def do_GET(self):
        prefix="/recepcion/" if stage=="legacy" else "/recepcion/v1/recepcion/"
        assert self.path==prefix+"506"+"8"*47
        events.append("query")
        self.reply(401,b'{}')
    def do_POST(self):
        self.rfile.read(int(self.headers["Content-Length"]))
        if self.path!="/auth/realms/rut-stag/protocol/openid-connect/token":
            events.append("prohibited")
            self.reply(400,b'{}')
            return
        events.append("auth")
        n=events.count("auth")
        seconds=3 if stage=="isolation" and n==1 else 120
        if stage=="limits" and n==3:
            seconds=1
        body=json.dumps(dict(token_type="Bearer",access_token="synthetic"+str(n),expires_in=seconds)).encode()
        if stage=="limits" and n<=2: body=body.ljust(2*1024*1024+n-1,b" ")
        if stage=="limits" and n==4: time.sleep(30)
        self.reply(200,body)

def cert(file):
    subprocess.run(["openssl","req","-x509","-newkey","rsa:2048","-nodes","-days","1",
                    "-subj","/CN=fixture","-addext","subjectAltName=DNS:vt04-sim",
                    "-keyout",file+".key","-out",file],check=True,stderr=subprocess.DEVNULL)
    ctx=ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(file,file+".key")
    return ctx
trusted = cert("/tmp/trusted.pem")
Path("/etc/ssl/certs/ca-certificates.crt").write_bytes(Path("/tmp/trusted.pem").read_bytes())
untrusted=cert("/tmp/untrusted.pem")

def exercise(name, ctx, expected):
    global stage
    stage=name
    events.clear()
    server=http.server.ThreadingHTTPServer(("127.0.0.1",8443),Double)
    server.socket=ctx.wrap_socket(server.socket,server_side=True)
    thread=threading.Thread(target=server.serve_forever,daemon=True)
    thread.start()
    try: run(name,name)
    finally:
        server.shutdown()
        server.server_close()
    print(name,events,flush=True)
    if events!=expected: failed.append(name+"-receipts")

if not diag:
    stage="legacy"
    server=http.server.ThreadingHTTPServer(("127.0.0.1",8443),Double)
    threading.Thread(target=server.serve_forever,daemon=True).start()
    try:
        run("legacy-repeat","legacy_401",**legacy)
    finally:
        server.shutdown()
        server.server_close()
    if events!=["query","query"]: failed.append("legacy-receipts")
    print("legacy-repeat",events)
if "--legacy" not in sys.argv:
    exercise("wrong_trust",untrusted,[])
    exercise("isolation",trusted,["auth","auth","query","auth","query"])
    if not diag: exercise("limits",trusted,["auth"]*4)
print("unexpected",failed,flush=True)
sys.exit(bool(failed))
