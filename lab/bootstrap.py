"""One synthetic identity per new Compose project. No external credentials."""
import json, os, secrets, sys, base64, datetime as dt
from pathlib import Path
from cryptography import x509
from cryptography.hazmat.primitives import serialization as pem, hashes
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.hazmat.primitives.serialization import pkcs12
from cryptography.x509.oid import ExtendedKeyUsageOID

def generate(cn,serial=None,server=False):
    k=rsa.generate_private_key(65537,2048)
    attrs=[x509.NameAttribute(x509.NameOID.COMMON_NAME,cn)]
    if serial: attrs.append(x509.NameAttribute(x509.NameOID.SERIAL_NUMBER,serial))
    name=x509.Name(attrs)
    now=dt.datetime.utcnow()
    b=(x509.CertificateBuilder().subject_name(name).issuer_name(name).public_key(k.public_key())
        .serial_number(x509.random_serial_number()).not_valid_before(now-dt.timedelta(minutes=5))
        .not_valid_after(now+dt.timedelta(days=365))
        .add_extension(x509.BasicConstraints(ca=server,path_length=None),critical=True)
        .add_extension(x509.KeyUsage(True,False,True,False,False,server,server,False,False),critical=True))
    if server:
        b=b.add_extension(x509.SubjectAlternativeName([x509.DNSName("vt04-sim")]),critical=False)
        b=b.add_extension(x509.ExtendedKeyUsage([ExtendedKeyUsageOID.SERVER_AUTH]),critical=False)
    return k,b.sign(k,hashes.SHA256())

def key_bytes(k):
    return k.private_bytes(pem.Encoding.PEM,pem.PrivateFormat.PKCS8,pem.NoEncryption())

if __name__=='__main__':
    os.umask(0o077)
    folders = [Path('/'+n) for n in ('mock','exchange','store','tokens','client','db-init')]
    # Each volume must belong to the same installation. Never regenerate over
    # a partially restored set of credentials, XMLs or simulator receipts.
    if Path('/exchange/ready').exists():
        tag = Path('/exchange/ready').read_text()
        if not tag or not all((p/'.lab-id').read_text()==tag for p in folders):
            sys.exit("LAB_VOLUME_MISMATCH")
        sys.exit(0)
    if any(any(p.iterdir()) for p in folders):
        sys.exit("LAB_NOT_EMPTY")
    tag = secrets.token_hex(32)
    for p in folders:
        (p/'.lab-id').write_text(tag)
    # postgres:15-alpine uses uid 70. Mount only these two files in db.
    pwd = secrets.token_hex(32)
    Path('/db-init/root').write_text(secrets.token_hex(32))
    Path('/db-init/app').write_text(pwd)
    Path('/exchange/db').write_text(pwd)
    for label in ['answer','tls']:
        k,c=generate('vt04-sim' if label=='tls' else 'VT06 LAB '+label,server=label=='tls')
        Path('/mock/'+label+'.key').write_bytes(key_bytes(k))
        Path('/mock/'+label+'.crt').write_bytes(c.public_bytes(pem.Encoding.PEM))
        if label=='tls':
            Path('/exchange/ca.pem').write_bytes(c.public_bytes(pem.Encoding.PEM))
        if label=='answer':
            Path('/exchange/pin').write_text(c.fingerprint(hashes.SHA256()).hex())
    credentials=dict(username="ficticio@vt06.invalid",password=secrets.token_hex(24))
    Path('/mock/auth.json').write_text(json.dumps(credentials))
    k,c=generate('Emisor VT06','CPF-01-2345-6789')
    pin=secrets.token_hex(12)
    raw=pkcs12.serialize_key_and_certificates(None,k,c,None,pem.BestAvailableEncryption(pin.encode()))
    Path('/mock/issuer.der').write_bytes(c.public_bytes(pem.Encoding.DER))
    issuer=dict(legalName='Emisor VT06',identificationType="FISICA",identificationNumber="123456789",
        codigoActividad="9609.0",proveedorSistemas="123456789",provincia="1",canton="01",distrito="01",
        otrasSenas="Dirección de laboratorio, edificio uno",email="emisor@vt06.test")
    params=dict(**credentials,p12=base64.b64encode(raw).decode(),pin=pin,issuer=issuer,branchCode='001',
        terminalCode='00006',sequence=1,verifiedAt=dt.datetime.utcnow().isoformat()+'Z')
    Path('/exchange/seed.json').write_text(json.dumps(params))
    for folder in folders:
        uid = 70 if folder.name == 'db-init' else 10001
        for file in folder.iterdir():
            os.chown(file, uid, uid)
        os.chmod(folder,0o700)
        os.chown(folder,uid,uid)
    ready=Path('/exchange/ready')
    ready.write_text(tag)
    os.chown(ready,10001,10001)
    print('VT06 synthetic identities ready')
