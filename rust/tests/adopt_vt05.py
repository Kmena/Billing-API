"""Adoption of VT05, synthetic only.. Only in a disposable PostgreSQL namespace and a network-none runner."""
import base64
import ctypes as c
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
db=connect(b"host=/var/run/postgresql dbname=rf01_sandbox user=rf01_setup")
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
assert sql("SELECT current_database()='rf01_sandbox' AND current_user='rf01_setup' AND inet_server_addr() IS NULL AND NOT (SELECT rolsuper FROM pg_roles WHERE rolname=current_user) AND NOT EXISTS(SELECT FROM tenants)")=="t"
assert sql("SELECT to_regclass('public.rf01_disposable_test_only') IS NOT NULL")=="t"
cid=str(uuid.uuid4())
stamp=dt.datetime.now(dt.timezone.utc)
config=dict(NODE_ENV="maintenance",BILLING_SETUP_COMPANY=cid,BILLING_SETUP_FROZEN="true")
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
    result=subprocess.run(["/build/fiscal_setup","--"+mode],env=config if env is None else env,
                         input=json.dumps(body).encode(),capture_output=True,timeout=30)
    out=(result.stdout+result.stderr).decode().strip()
    assert out.isascii() and len(out)<90 and all(ch in "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ_" for ch in out)
    assert out==want and (result.returncode==0)==(want in ("ENROLLED","SANDBOX_CONFIGURATION_READY")),label+" "+out
    print(label,out,flush=True)

person="199990001"
first=certificate(person)
second=certificate(person)
wrong=certificate("199990002")
base=f"hacienda-conn/{cid}/SANDBOX"
version=str(uuid.uuid4())
nextref=base+"/"+version
for ref in [base,nextref]:
    config[ref]=json.dumps(dict(username="cpf-01-9999-0001@stag.comprobanteselectronicos.go.cr",password=secrets.token_hex(24)))
# Deliberately unusable M2M material; the example only accepts an Argon2id verifier.
def phc(length):
    return base64.b64encode(os.urandom(length)).decode().rstrip("=")
enroll=dict(issuer=dict(identificationType="FISICA",identificationNumber=person,legalName="Empresa Sintetica",
    codigoActividad="9609.0",proveedorSistemas=person,provincia="1",canton="01",distrito="01",
    barrio="Barrio Prueba",otrasSenas="Local de simulacion",email="fixture@invalid.test"),
    verifiedAt=stamp.isoformat(),apiKeyHash="$argon2id$v=19$m=65536,t=3,p=1$"+phc(16)+"$"+phc(32),
    apiKeyPrefix=secrets.token_hex(6),fingerprint=first,sequence=1,branchCode="001",terminalCode="00006",
    families=["FE","NC","ND","TE","MR"])
import shutil
# Manufacture a PRE-704 fixture in a dedicated, empty tmpfs. All identities
# and bytes are disposable. The constants are test inputs only, never proof
# of an actual fiscal exchange.
assert Path.cwd()==Path("/tmp")
Path("migrations").mkdir()
for item in sorted(Path("all").glob("*.sql"))[:7]:
    shutil.copyfile(item,Path("migrations")/item.name)
check("fixture","enroll",enroll,"ENROLLED")
signed="9381d1e4631168ac7b328ec432eb1414b33ab439c17701456e3244fb937d1ddc"
reply="0543e7789d6c3eb812f4bcd799ca0bd91404271a1e587d97f80a141b00497a07"
sql(f"""DROP SCHEMA rf01_maintenance CASCADE;
DELETE FROM receiver_sequences;
DELETE FROM fiscal_sequences WHERE document_type<>'INVOICE';
UPDATE fiscal_sequences SET next_value=2,last_assigned=1;
UPDATE api_keys SET scopes=ARRAY['invoices:read','invoices:write'];
INSERT INTO fiscal_documents(id,tenant_id,company_id,environment,type,status,issuance_point_id,branch_code,
    terminal_code,sequence_value,consecutive,clave,security_code,issue_date,issuer_snapshot,
    currency,exchange_rate,sale_condition,payment_method,lines,totals,idempotency_key,updated_at)
SELECT gen_random_uuid(),tenant_id,company_id,'SANDBOX','INVOICE','ACCEPTED',id,
    branch_code,terminal_code,1,branch_code||terminal_code||'010000000001',repeat('0',50),'00000000',now(),
    '{{}}','CRC',1,'01','01','[]','{{}}','synthetic',now() FROM fiscal_issuance_points;
INSERT INTO fiscal_submissions(id,tenant_id,company_id,fiscal_document_id,environment,document_type,
    clave,signed_xml_sha256,signed_xml_storage_key,status,response_sha256,updated_at)
SELECT gen_random_uuid(),tenant_id,company_id,id,environment,type,clave,'{signed}','synthetic','ACCEPTED',
    '{reply}',now() FROM fiscal_documents;
INSERT INTO fiscal_jobs(id,submission_id,phase,correlation_id,actor_id,post_count,result)
SELECT gen_random_uuid(),s.id,'QUERY',gen_random_uuid(),a.id,1,'ACCEPTED' FROM fiscal_submissions s CROSS JOIN api_keys a;
INSERT INTO fiscal_tls_orders(job_id,document_id,company_id,tenant_id,route,idempotency_key,clave,signed_sha256,
    validated_at,post_reserved_at,post_lease,verified_at,response_sha256,authority_sha256)
SELECT j.id,d.id,d.company_id,d.tenant_id,'STAG',d.idempotency_key,d.clave,'{signed}',now(),now(),1,now(),
    '{reply}',repeat('0',64) FROM fiscal_documents d CROSS JOIN fiscal_jobs j;""")
original=sql("SELECT md5(row_to_json(d)::text) FROM fiscal_documents d")
adopt=dict(revision="initial",fingerprint=first,nextRevision=version,nextFingerprint=second,
           apiKeyPrefix=secrets.token_hex(6),apiKeyHash="$argon2id$v=19$m=65536,t=3,p=1$"+phc(16)+"$"+phc(32),
           families=["FE","NC","ND","TE"])
only_new={k:v for k,v in config.items() if k!=base and not k.endswith(first)}
check("no-mr","adopt-vt05",dict(adopt,families=["FE","NC","ND","TE","MR"]),"VT05_INPUT",only_new)
sql("UPDATE fiscal_tls_orders SET response_sha256=repeat('a',64)")
check("negative-digest","adopt-vt05",adopt,"VT05_EVIDENCE",only_new)
sql(f"UPDATE fiscal_tls_orders SET response_sha256='{reply}'")
check("post-migration-abort","adopt-vt05",dict(adopt,nextFingerprint=wrong),"CERTIFICATE_IDENTITY_MISMATCH",only_new)
assert sql("""SELECT to_regnamespace('rf01_maintenance') IS NULL
    AND (SELECT count(*)=7 FROM _sqlx_migrations)
    AND (SELECT count(*)=1 FROM api_keys WHERE status='ACTIVE')
    AND (SELECT count(*)=1 FROM api_keys)
    AND (SELECT count(*)=1 FROM fiscal_sequences)
    AND (SELECT count(*)=0 FROM receiver_sequences)
    AND NOT EXISTS(SELECT FROM audit_logs WHERE action='fiscal-credential.adopted-vt05')""")=="t"
check("adoption","adopt-vt05",adopt,env=only_new)
check("second-adoption","adopt-vt05",adopt,"STALE_CREDENTIAL",only_new)
check("post-adoption","check",dict(revision=version,fingerprint=second),env=only_new)
assert sql("SELECT md5(row_to_json(d)::text) FROM fiscal_documents d")==original
for item in Path("all").glob("*.sql"):
    n=int(item.name.split("_")[0])
    assert sql(f"SELECT encode(checksum,'hex') FROM _sqlx_migrations WHERE version={n} AND success")==hashlib.sha384(item.read_bytes()).hexdigest()
assert sql(f"""SELECT
  (SELECT count(*)=1 AND bool_and(ordinal=1 AND revision='{version}') FROM rf01_maintenance.versions)
  AND (SELECT count(*)=1 FROM audit_logs WHERE action='fiscal-credential.adopted-vt05' AND metadata->>'previousVerifier'='UNAVAILABLE')
  AND NOT EXISTS(SELECT FROM audit_logs WHERE action='fiscal-credential.rotated')
  AND (SELECT count(*)=1 FROM api_keys WHERE status='REVOKED')
  AND (SELECT count(*)=1 AND bool_and(cardinality(scopes)=8 AND 'receiver-messages:write'<>ALL(scopes)) FROM api_keys WHERE status='ACTIVE')
  AND (SELECT count(*)=4 AND sum(next_value)=5 FROM fiscal_sequences)
  AND (SELECT count(*)=0 FROM receiver_sequences)
  AND (SELECT count(*)=1 FROM fiscal_sequences WHERE document_type='INVOICE' AND last_assigned=1 AND next_value=2)
  AND (SELECT count(*)=1 FROM fiscal_jobs) AND NOT EXISTS(SELECT FROM fiscal_attempts)""")=="t"
end(db)
print("SYNTHETIC_ADOPTION_OK CHECKSUMS=9 SERIES=4 MR=0 FE_UNCHANGED=1 HISTORY=1 ATTEMPTS=0")
