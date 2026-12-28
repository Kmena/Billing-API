"""CL02 C4. Only in a disposable PostgreSQL namespace and a network-none runner."""
import base64
import ctypes as c
from concurrent.futures import ThreadPoolExecutor
import datetime as dt
import hashlib
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import uuid

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization as ser
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.hazmat.primitives.serialization import pkcs12

assert Path("/.dockerenv").exists() and [x for _,x in socket.if_nameindex()]==["lo"]
assert Path("/var/run/postgresql/.s.PGSQL.5432").is_socket()
assert any(line.startswith("tmpfs /opt/billing tmpfs ") for line in Path("/proc/mounts").read_text().splitlines())
lib=c.CDLL("libpq.so.5")
def fn(name,result,*args):
    f=getattr(lib,name)
    f.argtypes=args
    f.restype=result
    return f
ptr,cp,i=c.c_void_p,c.c_char_p,c.c_int
connect=fn("PQconnectdb",ptr,cp)
execute=fn("PQexec",ptr,ptr,cp)
status=fn("PQresultStatus",i,ptr)
value=fn("PQgetvalue",cp,ptr,i,i)
clear=fn("PQclear",None,ptr)
end=fn("PQfinish",None,ptr)
db=connect(b"host=/var/run/postgresql dbname=vt06 user=vt06")
def sql(statement):
    result=execute(db,statement.encode())
    assert result
    try:
        assert status(result) in (1,2), "SQL_FAILURE"
        if status(result)==2:
            return value(result,0,0).decode()
    finally:
        clear(result)

# Only a freshly created, unprivileged fixture database.
assert sql("SELECT current_database()='vt06' AND current_user='vt06' AND inet_server_addr() IS NULL AND NOT (SELECT rolsuper FROM pg_roles WHERE rolname=current_user) AND NOT EXISTS(SELECT FROM tenants)")=="t"
cid=str(uuid.uuid4())
stamp=dt.datetime.now(dt.timezone.utc)
config=dict(NODE_ENV="test",BILLING_SETUP_COMPANY=cid,BILLING_SETUP_FROZEN="true")
def certificate(identity):
    key=rsa.generate_private_key(public_exponent=65537,key_size=2048)
    name=x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME,"Synthetic LAB"),
                    x509.NameAttribute(x509.NameOID.SERIAL_NUMBER,"CF-"+identity)])
    cert=(x509.CertificateBuilder().subject_name(name).issuer_name(name).public_key(key.public_key())
          .serial_number(x509.random_serial_number()).not_valid_before(stamp-dt.timedelta(days=1))
          .not_valid_after(stamp+dt.timedelta(days=3)).sign(key,hashes.SHA256()))
    pin=secrets.token_hex(16)
    raw=pkcs12.serialize_key_and_certificates(b"temporary",key,cert,None,ser.BestAvailableEncryption(pin.encode()))
    sha=hashlib.sha256(raw).hexdigest()
    config[f"fiscal-certs/{cid}/sandbox/cert-{sha}"]=json.dumps(dict(pkcs12Base64=base64.b64encode(raw).decode()))
    config[f"fiscal-certs/{cid}/sandbox/pin-{sha}"]=pin
    return sha

def check(label,mode,body,want="SANDBOX_CONFIGURATION_READY",env=None):
    exe="setup_probe" if env and env.get("CL02_RETIRED") else "fiscal_setup"
    result=subprocess.run(["/build/cl02/w5r1b/lab/"+exe,"--"+mode],env=config if env is None else env,
                         input=json.dumps(body).encode(),capture_output=True,timeout=30)
    out=(result.stdout+result.stderr).decode().strip()
    assert out.isascii() and len(out)<90 and all(ch in "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ_" for ch in out)
    assert (out==want if isinstance(want,str) else out in want) and (result.returncode==0)==(out in ("ENROLLED","SANDBOX_CONFIGURATION_READY")),label+" "+out
    print(label,out,flush=True)
    return out

person="199990001"
first=certificate(person)
second=certificate(person)
wrong=certificate("199990002")
base=f"hacienda-conn/{cid}/SANDBOX"
version=str(uuid.uuid4())
nextref=base+"/"+version
for ref in [base,nextref]:
    config[ref]=json.dumps(dict(username="synthetic@invalid.test",password=secrets.token_hex(24)))
# Deliberately unusable M2M material; the example only accepts an Argon2id verifier.
def phc(length):
    return base64.b64encode(os.urandom(length)).decode().rstrip("=")
enroll=dict(issuer=dict(identificationType="FISICA",identificationNumber=person,legalName="Empresa Sintetica",
    codigoActividad="9609.0",proveedorSistemas=person,provincia="1",canton="01",distrito="01",
    barrio="Barrio Prueba",otrasSenas="Local de simulacion",email="fixture@invalid.test"),
    verifiedAt=stamp.isoformat(),apiKeyHash="$argon2id$v=19$m=65536,t=3,p=1$"+phc(16)+"$"+phc(32),
    apiKeyPrefix=secrets.token_hex(6),fingerprint=first,sequence=1,branchCode="001",terminalCode="00006",
    families=["FE","NC","ND","TE","MR"])
check("transport-disallowed","enroll",enroll,"NOT_FROZEN",dict(config,BILLING_TRANSPORT="SIMULATOR_TLS"))
check("forbidden-family","enroll",dict(enroll,families=["FE","ADMIN"]),"FAMILIES")
schema=Path("/opt/billing/xml-schemas/v4.4/TiqueteElectronico.xsd")
stored=schema.read_bytes()
schema.write_bytes(stored+b" ")
check("xsd-drift","enroll",enroll,"PACKAGE_DRIFT")
schema.write_bytes(stored)
check("clean","enroll",enroll,"ENROLLED")
files=sorted(Path("migrations").glob("*.sql"))
for item in files:
    version_id=int(item.name.split("_")[0])
    checksum=sql(f"SELECT encode(checksum,'hex') FROM _sqlx_migrations WHERE version={version_id} AND success")
    assert checksum==hashlib.sha384(item.read_bytes()).hexdigest()
assert int(sql("SELECT count(*) FROM _sqlx_migrations"))==len(files)
print("MIGRATIONS_SHA384",len(files),flush=True)
def packet(value):
    return json.dumps(value,separators=(",",":"))
def persisted():
    # No credential values from setup enter this test process. Dummy fields
    # satisfy only the structural presence guard. No transport is initialized.
    tenant=sql("SELECT tenant_id::text FROM api_keys")
    actor=sql("SELECT id::text FROM api_keys")
    for origin,kind,variant,prefix in [
        ("AFILIACIONES","INVOICE","FE","cobros"),("BILLING","INVOICE","FE","rust-fe"),
        ("BILLING","CREDIT_NOTE","TOTAL","rust-nc"),("BILLING","CREDIT_NOTE","PARTIAL","rust-nc"),
        ("BILLING","DEBIT_NOTE","INCREASE","rust-nd"),
        ("BILLING","TICKET","IDENTIFIED","rust-te"),("BILLING","TICKET","ANONYMOUS","rust-te"),
        ("BILLING","RECEIVER_ACCEPT","05","rust-mr"),("BILLING","RECEIVER_PARTIAL","06","rust-mr"),
        ("BILLING","RECEIVER_REJECT","07","rust-mr")]:
        line=dict(lineNumber=1,cabysCode="9511000000100",description="Cuota",unitMeasure="Sp",
            quantity="1",unitPrice="113",taxAmount="0",taxCode="01",taxRateCode="10",taxRate="0")
        if kind.startswith("RECEIVER_"):
            body=dict(invoiceXmlBase64="PHRlc3QvPg==",invoiceAcceptanceXmlBase64="PHRlc3QvPg==",
                authorizationId="test",decision=kind[9:],reason="synthetic")
            canonical=json.loads(json.dumps(body,sort_keys=True))
        else:
            canonical=dict(tenantId=tenant,companyId=cid,environment="SANDBOX",type=kind)
            if kind in ("INVOICE","TICKET"):
                body={}
                if variant!="ANONYMOUS":
                    body["receiver"]=dict(name="Synthetic",identificationType="FISICA",
                        identificationNumber="199990002",email="test@invalid.test")
                body.update(currency="CRC",saleCondition="01",paymentMethod="01",lines=[line])
            else:
                body=dict(adjustment=variant,referenceCode="01" if variant=="TOTAL" else "02",
                    referenceReason="Synthetic",sourceDocumentId=str(uuid.uuid4()),lines=[line])
            if kind=="INVOICE":canonical.update(body)
            else:canonical["order"]=json.loads(json.dumps(body,sort_keys=True))
        key=prefix+"-"+str(uuid.uuid4())
        now=int(dt.datetime.now(dt.timezone.utc).timestamp())
        a=dict(tenant=tenant,company=cid,actor=actor,kind=kind,origin=origin,variant=variant,
            environment="SANDBOX",operation="fiscal-document.create."+kind.lower(),order=key,
            total="113",validFrom=now-10,expiresAt=now+60,
            requestSha256=hashlib.sha256(packet(canonical).encode()).hexdigest())
        env=dict(CL02_BODY=packet(body),BILLING_STAG_ALLOWED_COMPANY_ID=cid,
            BILLING_STAG_ORDER_IDEMPOTENCY=key,BILLING_STAG_AUTHORIZATION=packet(a),LOCAL_STORAGE_PATH="/tmp",
            NODE_ENV="staging",BILLING_TRANSPORT="STAG",USE_REAL_HACIENDA="true",EMAIL_USE_REAL="false",
            SPEC10_SINGLE_STAG_POST="true")
        env[base]=packet(dict(username="invalid",password="invalid"))
        env[f"fiscal-certs/{cid}/sandbox/cert-{first}"]=packet(dict(pkcs12Base64="invalid"))
        env[f"fiscal-certs/{cid}/sandbox/pin-{first}"]="invalid"
        run=subprocess.run(["/build/cl02/w5r1b/native/contract","cl02_r1_persisted","--ignored","--nocapture"],
            env=env,capture_output=True,timeout=45)
        if run.returncode or b"1 passed" not in run.stdout:
            import re
            details=re.findall(r"persisted.rs:\d+:\d+|code: \"[A-Z0-9_]+\"|message: \"[a-zA-Z0-9 _.$:-]+\"",run.stderr.decode())
            raise AssertionError(f"V1 {kind} {variant} {details}")
        print("V1",origin,kind,variant,"OK",flush=True)
    assert sql("SELECT NOT EXISTS(SELECT FROM fiscal_documents) AND NOT EXISTS(SELECT FROM receiver_messages) AND NOT EXISTS(SELECT FROM fiscal_jobs) AND NOT EXISTS(SELECT FROM fiscal_attempts)")=="t"
    print("V1_ROLLBACK=10 ATTEMPTS=0",flush=True)
persisted()
check("existing","enroll",enroll,"NOT_EMPTY")
initial=dict(fingerprint=first,revision="initial")
check("fresh-process","check",initial)
assert sql("SELECT count(*)=4 AND max(next_value)=1 FROM fiscal_sequences")=="t"
assert sql("SELECT count(*)=3 AND max(next_value)=1 FROM receiver_sequences")=="t"
assert sql("SELECT count(*)=1 AND bool_and(cardinality(scopes)=10 AND environment='TEST') FROM api_keys")=="t"
check("different-company","check",initial,"DATABASE",dict(config,BILLING_SETUP_COMPANY=str(uuid.uuid4())))
check("identical-value","rotate-credential",dict(initial,nextRevision=version),"REUSED_CREDENTIAL",
      dict(config,**{nextref:config[base]}))
def restricted(*removed):
    dropped=[key for key in config if key in removed or any(key.endswith("-"+item) for item in removed)]
    return dict({key:v for key,v in config.items() if key not in dropped},CL02_RETIRED=",".join(dropped))

for excluded in [base,f"fiscal-certs/{cid}/sandbox/cert-{first}",f"fiscal-certs/{cid}/sandbox/pin-{first}"]:
    positive=subprocess.run(["/build/cl02/w5r1b/lab/setup_probe","--check"],env=dict(config,CL02_RETIRED=excluded),
        input=json.dumps(initial).encode(),capture_output=True,timeout=30)
    assert positive.returncode==0 and b"RETIRED_REFERENCE_READ" in positive.stderr
print("WITNESS_POSITIVE=3",flush=True)
check("missing-active-cert","rotate-credential",dict(initial,nextRevision=version),
      "FISCAL_SIGNING_CERTIFICATE_SECRET_UNAVAILABLE",{k:v for k,v in restricted(base,first).items() if k!="CL02_RETIRED"})
check("wrong-active-pin","rotate-credential",dict(initial,nextRevision=version),"CERTIFICATE_OR_PIN_INVALID",
      dict(restricted(base),**{f"fiscal-certs/{cid}/sandbox/pin-{first}":"invalid"}))
check("abort-confirmed","check",initial)
check("new-credential","rotate-credential",dict(initial,nextRevision=version),env=restricted(base))
check("old-reference","check",initial,"STALE_CREDENTIAL")
rotated=dict(fingerprint=first,revision=version)
check("old-material-only","check",rotated,"MISSING_REFERENCE",{k:v for k,v in config.items() if k!=nextref})
check("wrong-issuer","rotate-certificate",dict(rotated,nextFingerprint=wrong),"CERTIFICATE_IDENTITY_MISMATCH")
check("previous-preserved","check",rotated)
check("new-certificate","rotate-certificate",dict(rotated,nextFingerprint=second),env=restricted(base,first))
check("old-certificate","check",rotated,"STALE_CERTIFICATE")
active=dict(fingerprint=second,revision=version)
check("previous-rejected","rotate-certificate",dict(active,nextFingerprint=first),"REUSED_CERTIFICATE")
check("active-after-restart","check",active)
assert sql("SELECT count(*)=1 FROM fiscal_signing_certificates old JOIN fiscal_signing_certificates current ON old.replaced_by_id=current.id WHERE old.status='REPLACED' AND current.status='ACTIVE'")=="t"
assert sql("SELECT count(*)=1 FROM audit_logs WHERE action='fiscal-credential.rotated'")=="t"
assert sql("SELECT NOT EXISTS (SELECT FROM fiscal_documents) AND NOT EXISTS(SELECT FROM fiscal_jobs)")=="t"
# V2. A fresh read should reject even a well-formed password substitution.
check("replaced-value","check",active,"CREDENTIAL_MISMATCH",
      dict(config,**{nextref:packet(dict(username="synthetic@invalid.test",password=secrets.token_hex(24)))}))
sql("ALTER SCHEMA rf01_maintenance RENAME TO private_fixture")
check("missing-history","check",active,"CUSTODY_HISTORY")
sql("ALTER SCHEMA private_fixture RENAME TO rf01_maintenance")
sql("GRANT USAGE ON SCHEMA rf01_maintenance TO PUBLIC")
check("shared-history","check",active,"CUSTODY_HISTORY")
sql("REVOKE USAGE ON SCHEMA rf01_maintenance FROM PUBLIC")

third=certificate(person)
latest=str(uuid.uuid4())
lastref=base+"/"+latest
config[lastref]=json.dumps(dict(username="synthetic@invalid.test",password=secrets.token_hex(24)))
both=dict(active,nextRevision=latest,nextFingerprint=third)
retired=restricted(base,nextref,first,second)
check("reused-initial-value","rotate-both",both,"REUSED_CREDENTIAL",dict(retired,**{lastref:config[base]}))
check("missing-new-pair","rotate-both",both,"FISCAL_SIGNING_CERTIFICATE_SECRET_UNAVAILABLE",{k:v for k,v in restricted(base,nextref,first,second,third).items() if k!="CL02_RETIRED"})
def pair_counts(cert,cred):
    assert sql(f"""SELECT
      (SELECT count(*)={cert} AND count(*) FILTER (WHERE status='ACTIVE')=1 FROM fiscal_signing_certificates)
      AND (SELECT count(*)={cred} FROM rf01_maintenance.versions)
      AND (SELECT count(*)={cert} FROM audit_logs WHERE action='fiscal-certificate.activated')
      AND (SELECT count(*)={cert-1} FROM audit_logs WHERE action='fiscal-certificate.replaced')
      AND (SELECT count(*)={cred-1} FROM audit_logs WHERE action='fiscal-credential.rotated')
      AND NOT EXISTS(SELECT FROM audit_logs WHERE coalesce(metadata::text,'') LIKE '%argon2%')
      AND NOT EXISTS(SELECT FROM fiscal_documents) AND NOT EXISTS(SELECT FROM receiver_messages)
      AND NOT EXISTS(SELECT FROM fiscal_jobs) AND NOT EXISTS(SELECT FROM fiscal_attempts)
      AND NOT EXISTS(SELECT FROM fiscal_tls_orders)""")=="t"
pair_counts(2,2)
sql("""CREATE FUNCTION synthetic_abort() RETURNS trigger LANGUAGE plpgsql AS $fixture$
    BEGIN
    IF NEW.action='fiscal-certificate.activated' THEN
      UPDATE company_fiscal_profiles SET email='invalid';
    END IF;
    RETURN NEW;
    END; $fixture$;
    CREATE TRIGGER after_pair AFTER INSERT ON audit_logs FOR EACH ROW EXECUTE PROCEDURE synthetic_abort()""")
check("after-swap-failure","rotate-both",both,"COMPANY_FISCAL_PROFILE_INCOMPLETE",retired)
sql("DROP TRIGGER after_pair ON audit_logs; DROP FUNCTION synthetic_abort()")
pair_counts(2,2)
check("rollback-on-restart","check",active)
with ThreadPoolExecutor(max_workers=2) as pool:
    results=list(pool.map(lambda n:check(f"exclusive-{n}","rotate-both",both,
        ("SANDBOX_CONFIGURATION_READY","SETUP_SCOPE","STALE_CREDENTIAL"),retired),range(2)))
assert results.count("SANDBOX_CONFIGURATION_READY")==1
pair_counts(3,3)
check("stale-pair","check",active,"STALE_CREDENTIAL",retired)
active=dict(fingerprint=third,revision=latest)
check("replacement-only","check",active,env=retired)
check("restart-uninstrumented","check",active,env={k:v for k,v in retired.items() if k!="CL02_RETIRED"})
check("retired-revision","rotate-credential",dict(active,nextRevision=version),"REUSED_REVISION",retired)
check("retired-certificate","rotate-certificate",dict(active,nextFingerprint=second),"REUSED_CERTIFICATE",retired)
print("V2_PRIVATE_HISTORY=3 AUDIT_MATCHED=1 CONCURRENT_WINNERS=1",flush=True)
# Poison fixture only. No API, worker, signed material or callable destination.
sql("""WITH item AS (INSERT INTO receiver_messages(id,tenant_id,company_id,environment,api_key_id,issuance_point_id,
    invoice_key,receiver_sequence,decision,authorization_id,order_body,total,tax,request_hash)
    SELECT gen_random_uuid(),p.tenant_id,p.company_id,'SANDBOX',k.id,p.id,
    '506'||repeat('0',26)||'01'||repeat('0',19),'00100006050000000001','ACCEPT','fixture','{}',113,13,repeat('a',64)
    FROM fiscal_issuance_points p JOIN api_keys k ON k.tenant_id=p.tenant_id RETURNING id,api_key_id)
    INSERT INTO fiscal_jobs(id,receiver_message_id,actor_id,phase,correlation_id)
    SELECT gen_random_uuid(),id,api_key_id,'PREPARE_MR',gen_random_uuid() FROM item""")
check("pending-certificate","rotate-certificate",dict(active,nextFingerprint=wrong),"PENDING")
check("pending-credential","rotate-credential",dict(active,nextRevision=str(uuid.uuid4())),"PENDING")
assert sql("SELECT count(*)=1 FROM fiscal_jobs WHERE result IS NULL AND owner_id IS NULL")=="t"
assert sql("SELECT NOT EXISTS (SELECT FROM fiscal_attempts) AND NOT EXISTS(SELECT FROM fiscal_tls_orders)")=="t"
end(db)
print("C4_PASS_LAB SERIES=7 DOCUMENTS=0 RESERVATIONS=0 ATTEMPTS=0")
