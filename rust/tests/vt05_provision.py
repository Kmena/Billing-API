"""Synthetic VT05 enrollment. Only in the disposable, isolated two-container test."""
import base64
import hashlib
import http.client
import json
import os
from pathlib import Path
import runpy
import secrets
import socket
import subprocess
import time
import uuid

assert socket.gethostbyname('db') == '127.0.0.1'
assert set(os.listdir('/sys/class/net')) == {'lo'}
fixture = runpy.run_path('/source/vt02/local.py')['synthetic']()
for key in ['invoice', 'archiveKey', 'expectedTotal']:
    fixture.pop(key)

# Create the fixture only in memory. Use the same Argon2 library as the API.
deps = Path('/build/target/release')
lib = next(deps.rglob('libargon2-*.rlib'))
search = sorted({f'-Ldependency={file.parent}' for file in deps.rglob('*.rlib')})
program = b'''
use argon2::{Argon2, PasswordHasher, password_hash::SaltString};
use std::io::Read;
fn main() {
    let mut bytes = Vec::new();
    std::io::stdin().read_to_end(&mut bytes).unwrap();
    let salt = SaltString::encode_b64(&bytes[..16]).unwrap();
    print!("{}", Argon2::default().hash_password(&bytes[16..], &salt).unwrap());
}
'''
subprocess.run(['rustc','--edition=2024',*search,'--extern',f'argon2={lib}',
                '-o','/tmp/fixture','-'], input=program, check=True)
prefix = secrets.token_hex(6)
raw = f'bk_test_{prefix}_{secrets.token_hex(20)}'
phc = subprocess.check_output(['/tmp/fixture'], input=secrets.token_bytes(16)+raw.encode()).decode()
fixture.update(username='cpf-01-2345-6789@stag.comprobanteselectronicos.go.cr',
               password=secrets.token_hex(19), sequence=1, apiKeyPrefix=prefix, apiKeyHash=phc)
company = str(uuid.uuid4())
url = 'postgresql://vt05@db:5432/vt05'
bin_dir = '/build/final/'
env = dict(BILLING_STAG_ALLOWED_COMPANY_ID=company, DATABASE_URL=url)

def verify(expected, db=url, **changes):
    data = json.dumps({**fixture, **changes}).encode()
    run = subprocess.run([bin_dir+'vt05_provision'], env={**env, 'DATABASE_URL': db}, input=data,
                         capture_output=True, timeout=45)
    if (run.stdout + run.stderr).decode().strip() != expected:
        failure = (run.stdout + run.stderr).decode().strip()
        if failure.replace('_','').isalnum() and len(failure)<60:
            print('Code', failure)
        raise RuntimeError("unexpected provision result")
    assert (run.returncode == 0) == expected.startswith('SANDBOX_PROVISIONED')

verify('DATABASE_SCOPE', db=url+'x')
verify('SANDBOX_IDENTITY', username='cpf-01-2345-6788@stag.comprobanteselectronicos.go.cr')
verify('SANDBOX_IDENTITY', username='cpf-01-2345-6789@invalid.example')
verify('M2M_FORMAT', apiKeyHash='invalid')
verify('UNEXPECTED_INPUT', invoice={})
verify('POINT_OR_SEQUENCE', sequence=2)
verify('SANDBOX_PROVISIONED\nZERO_DOCUMENTS_AND_JOBS')
verify('NOT_FRESH')
print('VT05 provisioning: one blank installation, seven denied cases')

# No network namespace beyond loopback, no invoicing data or request.
fp = hashlib.sha256(base64.b64decode(fixture['p12'])).hexdigest()
base = f'fiscal-certs/{company}/sandbox/'
env[base+'cert-'+fp] = json.dumps(dict(pkcs12Base64=fixture['p12']))
env[base+'pin-'+fp] = fixture['pin']
env[f'hacienda-conn/{company}/SANDBOX'] = json.dumps({k: fixture[k] for k in ['username','password']})
env.update(NODE_ENV='staging', USE_REAL_HACIENDA='true', EMAIL_USE_REAL='false',
           SPEC10_SINGLE_STAG_POST='true', BILLING_TRANSPORT='STAG', BILLING_PROCESS='api',
           BILLING_TOKEN_DIR='/tmp/tokens', BILLING_HACIENDA_CERT_SHA256='f'*64,
           BILLING_STAG_ORDER_IDEMPOTENCY='cobros-'+str(uuid.uuid4()))
Path('/tmp/tokens').mkdir(mode=0o700)
def blocked(name, **changes):
    test = subprocess.run([bin_dir+name], env={**env,**changes}, timeout=8, capture_output=True)
    assert test.returncode != 0 and (b'Explicit fiscal transport required' in test.stderr or
                                   b'Worker configuration invalid' in test.stderr)
blocked('billing-read', BILLING_STAG_ORDER_IDEMPOTENCY='')
blocked('billing-worker', EMAIL_USE_REAL='true')
blocked('billing-worker', BILLING_TRANSPORT='SIMULATOR_TLS')
blocked('billing-worker', SPEC10_SINGLE_STAG_POST='false')
blocked('billing-worker', BILLING_HACIENDA_CERT_SHA256='')
blocked('billing-worker', BILLING_TOKEN_DIR='/tmp')
blocked('billing-worker', SSL_CERT_FILE='/tmp/unused')
api = subprocess.Popen([bin_dir+'billing-read'],env=env,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
worker = subprocess.Popen([bin_dir+'billing-worker'],env=env,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
try:
    time.sleep(2)
    assert api.poll() is None and worker.poll() is None
    # Read an absent document in the empty DB to verify M2M authorization.
    for token, status in [(raw,404), (raw+'x',401)]:
        conn=http.client.HTTPConnection('127.0.0.1',3000,timeout=8)
        conn.request('GET','/api/v1/fiscal-documents/'+str(uuid.uuid4()), headers={'X-API-Key': token})
        response=conn.getresponse()
        assert response.status==status, response.status
        conn.close()
    assert not list(Path('/tmp/tokens').iterdir())
    print('VT05 startup: both processes, seven denied settings, M2M allowed and denied, no tokens')
finally:
    for child in [worker,api]:
        child.terminate()
        child.wait(timeout=8)
