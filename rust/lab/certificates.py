"""Generate only disposable material, inside the disposable Linux container."""
import base64
import datetime as dt
import hashlib
import json
import os
import secrets
import struct
import subprocess
import sys
import tempfile
import shutil

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.hazmat.primitives.serialization import pkcs12


def generate(number="3101000001", start=-1, end=1, wrong_pin=False):
    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    name = x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME, "Synthetic"),
                      x509.NameAttribute(x509.NameOID.SERIAL_NUMBER, "CPJ-" + number)])
    now = dt.datetime.utcnow()
    cert = (x509.CertificateBuilder().subject_name(name).issuer_name(name)
            .public_key(key.public_key()).serial_number(x509.random_serial_number())
            .not_valid_before(now + dt.timedelta(days=start))
            .not_valid_after(now + dt.timedelta(days=end)).sign(key, hashes.SHA256()))
    pin = secrets.token_hex(18)
    data = pkcs12.serialize_key_and_certificates(
        None, key, cert, None, serialization.BestAvailableEncryption(pin.encode()))
    return dict(fingerprint=hashlib.sha256(data).hexdigest(),
                pin=secrets.token_hex(18) if wrong_pin else pin,
                p12=base64.b64encode(data).decode())


def verifier():
    xml = ('<MensajeReceptor xmlns="urn:test" xmlns:ds="http://www.w3.org/2000/09/xmldsig#">'
           '<Clave>506</Clave></MensajeReceptor>')
    request = dict(generate(), number="3101000001", type="02", xml=xml)
    result = json.loads(subprocess.check_output(
        ["/usr/bin/python3", "-I", "/opt/billing/xades.py"],
        input=json.dumps(request).encode(), env={}))
    der = base64.b64decode(result["certificate"])
    signed = result["signed"]

    def verify(original, document, success):
        packet = struct.pack(">I", len(der)) + der
        packet += struct.pack(">I", len(original.encode())) + original.encode() + document.encode()
        run = subprocess.run(["/usr/bin/java", "-cp", "/opt/billing", "Verify"],
                             env={}, input=packet, capture_output=True)
        assert (run.returncode, run.stdout) == ((0, b"VERIFIED") if success else (1, b""))

    verify(xml, signed, True)
    verify(xml.replace("506", "507"), signed, False)
    verify(xml, signed.replace("506</", "507</"), False)
    verify(xml, signed.replace("octet-stream", "xml"), False)
    print("06 JSR 105 positive, different original, changed payload and changed SignedProperties OK",
          flush=True)


def invoice(n):
    sequence = f"0010000101{n:010}"
    return f"""<?xml version="1.0" encoding="UTF-8"?>
<FacturaElectronica xmlns="https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/facturaElectronica" xmlns:ds="http://www.w3.org/2000/09/xmldsig#">
<Clave>506010126003101000002{sequence}100000001</Clave>
<ProveedorSistemas>3101000002</ProveedorSistemas><CodigoActividadEmisor>123456</CodigoActividadEmisor>
<NumeroConsecutivo>{sequence}</NumeroConsecutivo><FechaEmision>2026-01-01T09:00:00-06:00</FechaEmision>
<Emisor><Nombre>Proveedor B</Nombre><Identificacion><Tipo>02</Tipo><Numero>3101000002</Numero></Identificacion>
<Ubicacion><Provincia>1</Provincia><Canton>01</Canton><Distrito>01</Distrito><OtrasSenas>Laboratorio</OtrasSenas></Ubicacion>
<CorreoElectronico>proveedor@example.invalid</CorreoElectronico></Emisor>
<Receptor><Nombre>Compradora A</Nombre><Identificacion><Tipo>02</Tipo><Numero>3101000001</Numero></Identificacion>
<CorreoElectronico>compras@example.invalid</CorreoElectronico></Receptor>
<CondicionVenta>01</CondicionVenta>
<DetalleServicio><LineaDetalle><NumeroLinea>1</NumeroLinea><CodigoCABYS>0313100000100</CodigoCABYS>
<Cantidad>1.000</Cantidad><UnidadMedida>Unid</UnidadMedida><Detalle>Producto verde</Detalle>
<PrecioUnitario>100.00000</PrecioUnitario><MontoTotal>100.00000</MontoTotal>
<SubTotal>100.00000</SubTotal><BaseImponible>100.00000</BaseImponible>
<Impuesto><Codigo>01</Codigo><CodigoTarifaIVA>08</CodigoTarifaIVA><Tarifa>13.00000</Tarifa><Monto>13.00000</Monto></Impuesto>
<ImpuestoAsumidoEmisorFabrica>0.00000</ImpuestoAsumidoEmisorFabrica><ImpuestoNeto>13.00000</ImpuestoNeto>
<MontoTotalLinea>113.00000</MontoTotalLinea></LineaDetalle></DetalleServicio>
<ResumenFactura><CodigoTipoMoneda><CodigoMoneda>CRC</CodigoMoneda><TipoCambio>1.00000</TipoCambio></CodigoTipoMoneda>
<TotalMercanciasGravadas>100.00000</TotalMercanciasGravadas><TotalGravado>100.00000</TotalGravado>
<TotalVenta>100.00000</TotalVenta><TotalVentaNeta>100.00000</TotalVentaNeta>
<TotalDesgloseImpuesto><Codigo>01</Codigo><CodigoTarifaIVA>08</CodigoTarifaIVA><TotalMontoImpuesto>13.00000</TotalMontoImpuesto></TotalDesgloseImpuesto>
<TotalImpuesto>13.00000</TotalImpuesto><MedioPago><TipoMedioPago>01</TipoMedioPago><TotalMedioPago>113.00000</TotalMedioPago></MedioPago>
<TotalComprobante>113.00000</TotalComprobante></ResumenFactura></FacturaElectronica>"""


def supplier_orders():
    # Only the configured public leaf pins and the invoice bytes cross into
    # the Rust process. The supplier credentials remain in this launcher.
    seller = generate("3101000002")
    pins = set()
    transition = os.environ.get("QX_TRANSITION") == "true"
    reverse = generate("3101000001") if transition else None
    for n in (1, 2, 3, 11, 12, 13, 14, *((4, 5, 6) if transition else ())):
        number = "3101000003" if n == 13 else "3101000002"
        material = generate(number) if n in (13, 14) else seller
        unsigned = invoice(n)
        if 4 <= n <= 6:
            number = "3101000001"
            material = reverse
            unsigned = unsigned.replace("3101000001", "3101000000").replace(
                "3101000002", "3101000001").replace("3101000000", "3101000002")
        request = dict(material, number=number, type="02", xml=unsigned)
        result = json.loads(subprocess.check_output(
            ["/usr/bin/python3", "-I", "/opt/billing/xades.py"],
            input=json.dumps(request).encode(), env={}))
        der = base64.b64decode(result["certificate"])
        if n != 14:
            pins.add(hashlib.sha256(der).hexdigest())
        signed = result["signed"]
        if n == 1:
            run = subprocess.run(
                ["/usr/bin/python3", "-I", "/opt/billing/xmlschema-validator.py",
                 "validate", "/opt/billing/xml-schemas/v4.4/FacturaElectronica.xsd", "-"],
                env={}, input=signed.encode(), capture_output=True)
            assert run.returncode == 0 and json.loads(run.stdout)["valid"]
        if n == 11:
            signed = unsigned
        if n == 12:
            signed = signed.replace("Producto verde", "Producto negro")
            assert signed != result["signed"]
        os.environ[f"QX_INVOICE_{n}"] = base64.b64encode(signed.encode()).decode()
    assert len(pins) == (3 if transition else 2)
    os.environ["BILLING_SUPPLIER_CERT_SHA256"] = ",".join(sorted(pins))
    print("VA supplier fixtures ready, signed FE XSD OK", flush=True)


if __name__ == "__main__":
    verifier()
    supplier_orders()
    if len(sys.argv) > 1:
        transition = os.environ.get("QX_TRANSITION") == "true"
        store = "/qx-store" if transition else tempfile.mkdtemp(prefix="billing-evidence-")
        shutil.copyfile("tests/sample.xml", os.path.join(store, "sample.xml"))
        os.environ["LOCAL_STORAGE_PATH"] = store
        if os.environ.get("QX_DELIVERY") == "true":
            os.environ["BILLING_TOKEN_DIR"] = tempfile.mkdtemp(prefix="qx-vault-")
        for label, material in (("FIRST", generate()), ("NEXT", generate()),
                                ("EXPIRED", generate(start=-2, end=-1)),
                                ("FUTURE", generate(start=1, end=2)),
                                ("OTHER", generate(number="3101000002")),
                                ("BAD_PIN", generate(wrong_pin=True))):
            fp = material["fingerprint"]
            base = "fiscal-certs/aaaaaaaa-0000-4000-a000-000000000001/sandbox/"
            os.environ["QX_" + label] = fp
            os.environ[base + "cert-" + fp] = json.dumps({"pkcs12Base64": material["p12"]})
            os.environ[base + "pin-" + fp] = material["pin"]
            if transition and label == "OTHER":
                base = base.replace("aaaaaaaa", "bbbbbbbb")
                os.environ[base + "cert-" + fp] = json.dumps({"pkcs12Base64": material["p12"]})
                os.environ[base + "pin-" + fp] = material["pin"]
        os.execvp(sys.argv[1], sys.argv[1:])
