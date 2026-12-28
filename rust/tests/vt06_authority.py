"""No network. Fresh local certificate and independent signed resolutions."""
import datetime as dt
import hashlib
from pathlib import Path
import runpy
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import rsa

check = runpy.run_path(str(Path(__file__).parents[1]/"src/emission/signing/authority.py"))["check"]
sign = runpy.run_path("/opt/billing/xades.py")["sign"]
now = dt.datetime.utcnow()
key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
name = x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME, "Synthetic VT06")])
cert = (x509.CertificateBuilder().subject_name(name).issuer_name(name)
        .public_key(key.public_key()).serial_number(x509.random_serial_number())
        .not_valid_before(now-dt.timedelta(hours=1)).not_valid_after(now+dt.timedelta(hours=1))
        .sign(key, hashes.SHA256()))
der = cert.public_bytes(serialization.Encoding.DER)
pin = hashlib.sha256(der).hexdigest()
base = "https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/"
checks = [0,0]

def verify(packet, ok):
    try:
        warning=check(packet)
    except Exception:
        if ok:
            raise
        checks[1] += 1
        return
    assert ok and warning is False, "unexpected successful verification"
    checks[0] += 1

def scenario(root, code, buyer=True, sequence=None):
    clave="50627122600012345678900100006"+code+"0000000001100000001"
    assert len(clave)==50
    other='<Receptor><Identificacion><Tipo>02</Tipo><Numero>3101000002</Numero></Identificacion></Receptor>' if buyer else ''
    other_ack='<TipoIdentificacionReceptor>02</TipoIdentificacionReceptor><NumeroCedulaReceptor>003101000002</NumeroCedulaReceptor>'
    source=f"""<{root} xmlns="{base}{root[0].lower()+root[1:]}"><Clave>{clave}</Clave>
    <Emisor><Identificacion><Tipo>01</Tipo><Numero>123456789</Numero></Identificacion></Emisor>
    {other}<ResumenFactura><TotalImpuesto>0</TotalImpuesto><TotalComprobante>113.00</TotalComprobante></ResumenFactura></{root}>"""
    chain=f'<NumeroConsecutivoReceptor>{sequence}</NumeroConsecutivoReceptor>' if sequence else ''
    message=f"""<MensajeHacienda xmlns="{base}mensajeHacienda"><Clave>{clave}</Clave>
    <TipoIdentificacionEmisor>01</TipoIdentificacionEmisor><NumeroCedulaEmisor>000123456789</NumeroCedulaEmisor>
    {other_ack if buyer else ''}{chain}<Mensaje>1</Mensaje><EstadoMensaje>Aceptado</EstadoMensaje>
    <DetalleMensaje>Prueba local</DetalleMensaje><MontoTotalImpuesto>0</MontoTotalImpuesto>
    <TotalFactura>113.00</TotalFactura></MensajeHacienda>"""
    def packet(response):
        return dict(invoice=source,xml=sign(response,key,cert,der,now),clave=clave,
                    receiverSequence=sequence,decision="1",pin=pin)
    valid=packet(message)
    verify(valid,True)
    for change in [dict(decision='3'),dict(pin='0'*64),dict(invoice=source.replace(root,'Otro')),
                   dict(xml=valid['xml'].replace('Prueba local','Cambio')),
                   dict(receiverSequence='00100006050000000002')]:
        verify({**valid,**change},False)
    verify(packet(message.replace('113.00','113.01')),False)
    if not buyer:
        verify(packet(message.replace('<Mensaje>',other_ack+'<Mensaje>')),False)

for code,root in [('01','FacturaElectronica'),('02','NotaDebitoElectronica'),('03','NotaCreditoElectronica'),('04','TiqueteElectronico')]:
    scenario(root,code)
scenario('TiqueteElectronico','04',False)
for code in ('05','06','07'):
    scenario('FacturaElectronica','01',True,'00100006'+code+'0000000001')
assert checks==[8,49]
print('VT06_AUTHORITY_POSITIVE=8 NEGATIVE=49')
