"""Single synthetic sale through Nginx. --check only reads an existing sale."""
import argparse
import hashlib
import http.client
import json
import time
from pathlib import Path
from uuid import UUID, uuid4

COMPANY = "00000000-0000-4000-8000-000000000606"
INVOICES = f"/api/v1/companies/{COMPANY}/fiscal-documents/SANDBOX/invoices"
KEY = Path("/client/api-key").read_text().strip()


def check(condition, message):
    if not condition:
        raise SystemExit(message)


def call(method, path, expected=200, body=None, idem=None, anonymous=False):
    headers = {"X-Correlation-Id": str(uuid4())}
    if not anonymous:
        headers["X-API-Key"] = KEY
    if idem:
        headers["Idempotency-Key"] = idem
    if body is not None:
        headers["Content-Type"] = "application/json"
    # Fixed LAB DNS and no redirects or system HTTP proxies.
    conn = http.client.HTTPConnection("nginx", 8080, timeout=65)
    try:
        conn.request(method, path, body=body, headers=headers)
        response = conn.getresponse()
        data = response.read()
        if response.status != expected:
            raise SystemExit(f"{method} {path}: HTTP {response.status}, expected {expected}")
        if expected == 401:
            return
        return data if path.endswith("/download") else json.loads(data)
    finally:
        conn.close()


def create():
    body = Path("/lab/invoice.json").read_bytes()
    idem = "sim-cobros-" + str(uuid4())
    sale = call("POST", INVOICES, 201, body, idem)
    doc = str(UUID(sale["id"]))
    check(sale["environment"] == "SANDBOX" and sale["companyId"] == COMPANY, "Wrong scope")
    check(call("POST", INVOICES, 201, body, idem)["id"] == doc, "Duplicate identity")
    print(f"LAB documentId={doc}", flush=True)
    art = call("POST", f"/api/v1/fiscal-documents/{doc}/prepare-xml", 201)
    check(art["status"] == "READY_TO_SUBMIT" and art["signatureVerifiedAt"], "Signing failed")
    sub = call("POST", f"{INVOICES}/{doc}/submit", 202)
    check(sub["documentId"] == doc, "Unexpected submission")
    return doc, art["signedXmlSha256"]


def verify(doc, signed):
    path = f"{INVOICES}/{doc}"
    deadline = time.monotonic() + 120
    while True:
        status = call("GET", path + "/submission")
        check(status["documentId"] == doc and status["environment"] == "SANDBOX", "Wrong identity")
        state = status["status"]
        if state == "ACCEPTED":
            break
        check(state not in ("REJECTED", "MANUAL_REVIEW_REQUIRED", "SUPERSEDED")
              and time.monotonic() < deadline, f"LAB status: {state}")
        time.sleep(2)
    check(status["attemptCount"] == 1, "Unexpected POST count")
    items = call("GET", path + "/artifacts")
    for kind, digest in [("SIGNED_XML", signed), ("HACIENDA_RESPONSE_XML", status["responseSha256"])]:
        matches = [a for a in items if a["type"] == kind]
        check(len(matches) == 1, f"Missing or ambiguous {kind}")
        item = matches[0]
        uri = f"{path}/artifacts/{item['id']}/download"
        call("GET", uri, 401, anonymous=True)
        actual = hashlib.sha256(call("GET", uri)).hexdigest()
        check(actual == item["sha256"] and (digest is None or digest == actual), f"Bad {kind}")
    print("PASS_LAB simulator=TLS status=ACCEPTED posts=1 xml=2 anonymous=401")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", type=UUID, help="Read-only verification of an existing LAB invoice")
    args = parser.parse_args()
    ready = call("GET", "/health/ready", anonymous=True)
    check(ready["status"] == "ok" and ready["details"]["database"]["status"] == "up", "DB unavailable")
    verify(*((str(args.check), None) if args.check else create()))
