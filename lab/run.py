"""One-shot VT06 enrollment, then API/worker boot on synthetic TLS only."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys


def check_signer():
    """Warm both executable paths before readiness, without a fiscal order."""
    import base64
    import hashlib
    import runpy
    import secrets
    from cryptography.hazmat.primitives import serialization
    from cryptography.hazmat.primitives.serialization import pkcs12

    generate = runpy.run_path("/lab/bootstrap.py")["generate"]
    key, cert = generate("LAB startup self-check", "CPF-01-2345-6789")
    der = cert.public_bytes(serialization.Encoding.DER)
    pin = secrets.token_hex(16)
    p12 = pkcs12.serialize_key_and_certificates(
        None, key, cert, None, serialization.BestAvailableEncryption(pin.encode())
    )
    xml = b"<LabCheck>ready</LabCheck>"
    request = dict(p12=base64.b64encode(p12).decode(), pin=pin,
                   fingerprint=hashlib.sha256(p12).hexdigest(),
                   number="123456789", type="01", xml=xml.decode())

    # Only the startup check allows extra time for cold container I/O.
    # The production Rust signer and its timeouts remain unchanged.
    def invoke(args, packet):
        return subprocess.run(args, input=packet, env={}, check=True, timeout=45,
                              stdout=subprocess.PIPE, stderr=subprocess.DEVNULL).stdout

    result = json.loads(invoke(["/usr/bin/python3", "-IB", "/opt/billing/xades.py"],
                               json.dumps(request).encode()))
    if base64.b64decode(result["certificate"], validate=True) != der:
        raise ValueError()
    packet = b"".join(len(x).to_bytes(4, "big") + x for x in (der, xml))
    packet += result["signed"].encode()
    if invoke(["/usr/bin/java", "-Xmx256m", "-cp", "/opt/billing", "Verify"], packet) != b"VERIFIED":
        raise ValueError()


os.umask(0o077)
base = Path("/exchange")
company = "00000000-0000-4000-8000-000000000606"
if not (base / "ready").is_file():
    sys.exit("LAB_NOT_INITIALIZED")
password = (base / "db").read_text()
if not re.fullmatch("[a-f0-9]{64}", password):
    sys.exit("LAB_DB_CONFIG")

# Never inherit a real transport, grant, proxy or secret from the host.
env = dict(
    PATH="/usr/local/bin:/usr/bin:/bin",
    LANG="C.UTF-8",
    DATABASE_URL=f"postgresql://vt06:{password}@db:5432/vt06",
    NODE_ENV="test",
    EMAIL_USE_REAL="false",
    USE_REAL_HACIENDA="false",
    SPEC10_SINGLE_STAG_POST="true",
    BILLING_TRANSPORT="SIMULATOR_TLS",
    BILLING_SIMULATED_ADJUSTMENTS="true",
    BILLING_STAG_ALLOWED_COMPANY_ID=company,
    BILLING_HACIENDA_CERT_SHA256=(base / "pin").read_text(),
    BILLING_TOKEN_DIR="/tokens",
    BILLING_QUEUE_DELAY_MS="500",
    BILLING_QUEUE_CAP_MS="2000",
    BILLING_QUEUE_LEASE="30",
    LOCAL_STORAGE_PATH="/store",
)

role = sys.argv[1]
app = base / "app.json"
if role == "init":
    seed = "/usr/local/bin/vt04_seed"
    client = Path("/client/api-key")
    if app.exists():
        if not client.is_file() or not client.stat().st_size:
            sys.exit("LAB_CLIENT_MISSING")
        subprocess.run([seed, "--migrate-only"], env=env, check=True)
    else:
        # This helper refuses an existing key. Never silently replace a
        # client's credential on startup, even if the database was lost.
        params = json.loads((base / "seed.json").read_bytes())
        verifier = subprocess.check_output(["/usr/local/bin/lab_m2m"], env=env)
        params.update(json.loads(verifier))
        subprocess.run([seed], input=json.dumps(params).encode(), env=env, check=True)
    (base / "seed.json").unlink(missing_ok=True)
    sys.exit(0)

if role not in ("api", "worker", "standalone"):
    sys.exit("LAB_PROCESS_CONFIG")
if "BILLING_LAB_SCOPE" in os.environ:
    if role not in ("api","worker") or os.environ["BILLING_LAB_SCOPE"] != "ba01-scope":
        sys.exit("LAB_SCOPE_CONFIG")
    env["BILLING_LAB_SCOPE"] = "ba01-scope"
    if role == "worker" and os.environ.get("BILLING_LAB_SLOT_TRACE") == "1":
        env["BILLING_LAB_SLOT_TRACE"] = "1"
if "BILLING_LAB_ADMISSION" in os.environ:
    if (role != "worker" or "BILLING_LAB_SCOPE" not in env
            or os.environ["BILLING_LAB_ADMISSION"] != "2"):
        sys.exit("LAB_ADMISSION_CONFIG")
    env["BILLING_LAB_ADMISSION"] = "2"
if "BILLING_LAB_LOCAL_SLOTS" in os.environ:
    if "BILLING_LAB_ADMISSION" not in env or os.environ["BILLING_LAB_LOCAL_SLOTS"] != "1":
        sys.exit("LAB_LOCAL_SLOTS_CONFIG")
    env["BILLING_LAB_LOCAL_SLOTS"] = "1"
for name in ("BILLING_LAB_ACT_TRACE", "BILLING_LAB_JOIN_ONE", "BILLING_LAB_API_JOIN_ONE"):
    if name in os.environ:
        if "BILLING_LAB_SCOPE" not in env or os.environ[name] != "1":
            sys.exit("LAB_TRACE_CONFIG")
        if ((name == "BILLING_LAB_JOIN_ONE" and role != "worker") or
                (name == "BILLING_LAB_API_JOIN_ONE" and role != "api")):
            sys.exit("LAB_PLAN_CONFIG")
        env[name] = "1"
if role == "standalone":
    fault = os.environ.get("BILLING_LAB_WORKER_FAULT", "off")
    if fault not in ("off", "usr1"):
        sys.exit("LAB_FAULT_CONFIG")
    if fault == "usr1":
        env["BILLING_LAB_WORKER_FAULT"] = fault
elif "BILLING_LAB_WORKER_FAULT" in os.environ:
    sys.exit("LAB_FAULT_CONFIG")
if role in ("worker", "standalone"):
    env["BILLING_LAB_HEALTH"] = "1"
    wake = os.environ.get("BILLING_WORKER_WAKE", "events")
    if wake not in ("events", "poll") or ("BILLING_LAB_SCOPE" in env and wake != "events"):
        sys.exit("LAB_WORKER_WAKE_CONFIG")
    env["BILLING_WORKER_WAKE"] = wake
# Pass just the fixed glibc option to Rust. Never forward allocator settings
# from the host, and leave initialization and signer self-checks unchanged.
mode = os.environ.get("BILLING_LAB_MMAP", "default")
if mode == "128k":
    env["MALLOC_MMAP_THRESHOLD_"] = "131072"
elif mode != "default":
    sys.exit("LAB_MMAP_CONFIG")
if role in ("api", "standalone"):
    prepare = os.environ.get("BILLING_LAB_PREPARE", "atomic")
    if prepare not in ("atomic", "split"):
        sys.exit("LAB_PREPARE_CONFIG")
    env["BILLING_LAB_PREPARE"] = prepare
    try:
        check_signer()
    except Exception:
        sys.exit("LAB_SIGNER_SELF_CHECK_FAILED")
# The scoped worker resolves each synthetic issuer under the job locks.
# The ordinary issuer ID remains only as the existing health channel.
if not (role == "worker" and "BILLING_LAB_SCOPE" in env):
    app_data = json.loads(app.read_bytes())
    if app_data["companyId"] != company:
        sys.exit("LAB_COMPANY_MISMATCH")
    for key, value in app_data["env"].items():
        if not key.startswith((f"hacienda-conn/{company}/", f"fiscal-certs/{company}/")):
            sys.exit("LAB_REFERENCE")
        env[key] = value
env["BILLING_PROCESS"] = role
# libcurl uses the system trust path. This mount is private tmpfs and
# contains only the public certificate of this installation's simulator.
Path("/etc/ssl/certs/ca-certificates.crt").write_bytes((base / "ca.pem").read_bytes())
os.execve("/usr/local/bin/billing", ["billing", role], env)
