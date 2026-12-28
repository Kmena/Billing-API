"""Synthetic authorities only. Exercises the verifier independently of the worker."""
from pathlib import Path
import datetime as dt
import hashlib
import runpy
from cryptography import x509
from cryptography.hazmat.primitives import hashes,serialization
from cryptography.hazmat.primitives.asymmetric import rsa

check=runpy.run_path(str(Path(__file__).parents[1]/"src/emission/signing/authority.py"))["check"]
sign=runpy.run_path("/opt/billing/xades.py")["sign"]
now=dt.datetime.utcnow()
key=rsa.generate_private_key(public_exponent=65537,key_size=2048)
name=x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME,"Synthetic authority")])
cert=(x509.CertificateBuilder().subject_name(name).issuer_name(name)
      .public_key(key.public_key()).serial_number(x509.random_serial_number())
      .not_valid_before(now-dt.timedelta(hours=1)).not_valid_after(now+dt.timedelta(hours=1))
      .sign(key,hashes.SHA256()))
der=cert.public_bytes(serialization.Encoding.DER)
pin=hashlib.sha256(der).hexdigest()
clave="506"+"1"*47
base="https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/"
invoice=f"""<FacturaElectronica xmlns="{base}facturaElectronica">
<Clave>{clave}</Clave>
<Emisor><Identificacion><Tipo>01</Tipo><Numero>123456789</Numero></Identificacion></Emisor>
<Receptor><Identificacion><Tipo>02</Tipo><Numero>3101000002</Numero></Identificacion></Receptor>
<DetalleServicio><LineaDetalle><ImpuestoNeto>0</ImpuestoNeto></LineaDetalle></DetalleServicio>
<ResumenFactura><TotalDesgloseImpuesto><TotalMontoImpuesto>0</TotalMontoImpuesto></TotalDesgloseImpuesto>
<TotalComprobante>123.45</TotalComprobante></ResumenFactura></FacturaElectronica>"""
authority=f"""<MensajeHacienda xmlns="{base}mensajeHacienda"><Clave>{clave}</Clave>
<TipoIdentificacionEmisor>01</TipoIdentificacionEmisor><NumeroCedulaEmisor>000123456789</NumeroCedulaEmisor>
<TipoIdentificacionReceptor>02</TipoIdentificacionReceptor><NumeroCedulaReceptor>003101000002</NumeroCedulaReceptor>
<Mensaje>1</Mensaje><EstadoMensaje>Aceptado</EstadoMensaje><DetalleMensaje>Alerta -53</DetalleMensaje>
<MontoTotalImpuesto>0</MontoTotalImpuesto><TotalFactura>123.45</TotalFactura></MensajeHacienda>"""
def sealed(raw):
    return sign(raw,key,cert,der,now)

def packet(raw, **changes):
    return {**dict(xml=raw,invoice=invoice,pin=pin,clave=clave,decision="1"),**changes}

good=sealed(authority)
assert check(packet(good))
reject=sealed(authority.replace("Mensaje>1","Mensaje>3").replace("Aceptado","Rechazado").replace("-53","-21"))
assert not check(packet(reject,decision="3"))
def blocked(data):
    try:
        check(data)
    except Exception:
        return
    raise AssertionError("Unsafe acceptance")
for data in (packet(good,pin="0"*64),packet(good,decision="3"),packet(authority),
             packet(good.replace("Alerta","Cambio")),packet(good,clave=clave[:-1]+"0"),
             packet(good.replace('URI=""','URI="file:///forbidden"')),
             packet(good,invoice=invoice.replace("Neto>0","Neto>1"))):
    blocked(data)
for old,new in [
        ("000123456789","000123456788"),("003101000002","003101000001"),
        ("123.45","123.44"),("Impuesto>0","Impuesto>1"),("Aceptado","Rechazado"),
        ("<Mensaje>1","<Mensaje>3</Mensaje><Mensaje>1"),
        ("<Mensaje>1","<NumeroConsecutivoReceptor>1</NumeroConsecutivoReceptor><Mensaje>1")]:
    blocked(packet(sealed(authority.replace(old,new))))
print("authority: 2 positive and 14 negative controls")
