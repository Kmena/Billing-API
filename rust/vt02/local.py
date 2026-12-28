"""Inside the private VT02 container. Never print application responses or errors."""
import base64
from datetime import datetime, timedelta
from decimal import Decimal as D
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import sys

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from cryptography.hazmat.primitives.serialization import pkcs12
from lxml import etree

BINARY = "9b1618100a686e7861ef94f89c6daf74f3e5e4e78ac64314dd9ab0c29565fa97"
NAMES = """FE_GENERATION FE_TAX_CALCULATIONS FE_XML_GENERATION FE_XSD_VALIDATION
           FE_SEMANTIC_VALIDATION P12_ACCESS CERTIFICATE_VALIDATION XADES_SIGNATURE
           SIGNATURE_VERIFICATION SIGNED_XML_READY PERSISTENCE ARCHIVE""".split()
steps = {"RUST_" + n: "NOT_EXECUTED" for n in NAMES}


def require(ok, code):
    if not ok:
        raise ValueError(code)


def b64(data):
    return base64.b64encode(data).decode("ascii")


def synthetic():
    pin = secrets.token_hex(12)
    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    name = x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME, "Synthetic"),
                      x509.NameAttribute(x509.NameOID.SERIAL_NUMBER, "CPF-01-2345-6789")])
    now = datetime.utcnow()
    cert = (x509.CertificateBuilder().subject_name(name).issuer_name(name)
            .public_key(key.public_key()).serial_number(x509.random_serial_number())
            .not_valid_before(now - timedelta(days=1)).not_valid_after(now + timedelta(days=1))
            .sign(key, hashes.SHA256()))
    p12 = pkcs12.serialize_key_and_certificates(None, key, cert, None,
                                               serialization.BestAvailableEncryption(pin.encode()))
    point = dict(branchCode="001", terminalCode="00001")
    return dict(p12=b64(p12), pin=pin, sequence=19, **point, expectedTotal="1000.00",
                verifiedAt=now.isoformat() + "Z", archiveKey=b64(secrets.token_bytes(32)),
                issuer=dict(legalName="Synthetic", identificationType="FISICA",
                            identificationNumber="123456789", codigoActividad="9609.0",
                            proveedorSistemas="123456789", provincia="1", canton="01", distrito="01",
                            otrasSenas="Avenida del ensayo, edificio uno", email="synthetic@example.com"),
                invoice=dict(
                    receiver=dict(name="Receiver", identificationType="JURIDICA",
                                  identificationNumber="3101000002", email="receiver@example.com"),
                    issuancePoint=point, currency="CRC", saleCondition="02", creditTermDays=30,
                    lines=[dict(lineNumber=1, cabysCode="9511000000100", description="Servicio",
                                unitMeasure="Sp", quantity="1", unitPrice="1000", taxAmount="0",
                                taxCode="01", taxRateCode="10", taxRate="0")]))


def archive(aes, clear):
    magic = b"VT02\x01"
    nonce = secrets.token_bytes(12)
    payload = magic + nonce + aes.encrypt(nonce, clear, magic)
    dest = Path("/evidence/vt02.aesgcm")
    with dest.open("xb") as file:
        file.write(payload)
        file.flush()
        os.fsync(file.fileno())
    fd = os.open(dest.parent, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)
    saved = dest.read_bytes()
    require(magic == saved[:5] and aes.decrypt(saved[5:17], saved[17:], magic) == clear, "ARCHIVE")
    steps["archiveSha256"] = hashlib.sha256(saved).hexdigest()


def pass_(*names):
    for name in names:
        steps["RUST_" + name] = "PASS"


def invoke(data):
    proc = subprocess.run(["/build/vt02"], input=json.dumps(data).encode(),
                          env={"PATH": "/usr/bin:/bin"}, capture_output=True)
    lines = proc.stdout.decode("ascii").splitlines()
    readings = {
        "MIGRATIONS": (), "PROFILE": (), "CERTIFICATE": (),
        "CREATE": ("P12_ACCESS", "CERTIFICATE_VALIDATION"),
        "UNSIGNED": ("FE_GENERATION",),
        "SIGN": ("FE_XML_GENERATION",),
        "RECOVERY": ("FE_XSD_VALIDATION", "XADES_SIGNATURE", "SIGNATURE_VERIFICATION"),
        "PERSISTED": ("PERSISTENCE",)
    }
    current = "ENTRY"
    for line in lines:
        if line not in readings:
            break
        current = line
        pass_(*readings[line])
    steps["rustStage"] = current
    if proc.returncode or current != "PERSISTED":
        code = lines[-1] if lines[-2:-1] == ["FAIL"] else "RUNTIME"
        if re.fullmatch("[A-Z_0-9]{1,80}", code):
            steps["rustFailure"] = code
        failed = {"CERTIFICATE": "P12_ACCESS", "CREATE": "FE_GENERATION",
                  "UNSIGNED": "FE_XML_GENERATION", "SIGN": "XADES_SIGNATURE",
                  "RECOVERY": "PERSISTENCE"}.get(current)
        if current == "CERTIFICATE" and code in ("CERTIFICATE_EXPIRED", "CERTIFICATE_NOT_YET_VALID",
                                                  "CERTIFICATE_KEY_INVALID", "CERTIFICATE_IDENTITY_MISMATCH"):
            pass_("P12_ACCESS")
            failed = "CERTIFICATE_VALIDATION"
        if "XSD" in code:
            failed = "FE_XSD_VALIDATION"
        if failed:
            steps["RUST_" + failed] = "FAIL"
        raise RuntimeError()
    return Path("/tmp/result.json").read_bytes()


def main():
    os.umask(0o077)
    os.chmod("/evidence", 0o700)
    os.mkdir("/tmp/store", 0o700)
    require(os.listdir("/sys/class/net") == ["lo"], "NETWORK")
    digest = hashlib.sha256(Path("/build/vt02").read_bytes()).hexdigest()
    require(digest == BINARY, "BUILD")
    steps["binarySha256"] = digest
    steps["stage"] = "INPUT"
    data = synthetic() if sys.argv[1:] == ["--synthetic"] else json.load(sys.stdin.buffer)
    key = base64.b64decode(data.pop("archiveKey"), validate=True)
    require(len(key) == 32, "ARCHIVE_KEY")
    steps["stage"] = "RUST"
    clear = invoke(data)
    steps["stage"] = "ARCHIVE"
    archive(AESGCM(key), clear)
    pass_("ARCHIVE")
    steps["stage"] = "CONTROLS"
    validate(data, json.loads(clear))
    if all(steps["RUST_" + name] == "PASS" for name in NAMES if name != "SIGNED_XML_READY"):
        pass_("SIGNED_XML_READY")
        steps["stage"] = "DONE"


FE = "{https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/facturaElectronica}"
DS = "{http://www.w3.org/2000/09/xmldsig#}"


def field(xml, path):
    return xml.findtext("/".join(FE + part for part in path.split("/")))


def amounts(data, doc, invoices):
    line, = data["invoice"]["lines"]
    expected = D(str(data["expectedTotal"]))
    price = D(line["unitPrice"])
    quantity = D(line["quantity"])
    require(quantity == 1 and price * quantity == expected > 0, "PRICE")
    require(line["taxCode"] == "01" and line["taxRateCode"] == "10"
            and D(line["taxRate"]) == D(line["taxAmount"]) == 0, "TARIFF")
    for key, value in dict(grossAmount=expected, taxAmount=0, discountAmount=0, totalAmount=expected).items():
        require(D(doc["totals"][key]) == value, "TOTALS")
    for xml in invoices:
        detail, = xml.findall(FE + "DetalleServicio/" + FE + "LineaDetalle")
        for name, value in [("PrecioUnitario", price), ("Cantidad", quantity), ("MontoTotal", expected),
                            ("SubTotal", expected), ("BaseImponible", expected), ("Impuesto/Tarifa", 0),
                            ("Impuesto/Monto", 0), ("ImpuestoAsumidoEmisorFabrica", 0), ("ImpuestoNeto", 0),
                            ("MontoTotalLinea", expected)]:
            require(D(field(detail, name)) == value, "DETAIL_AMOUNT")
        require(detail.find(FE + "Descuento") is None and len(detail.findall(FE + "Impuesto")) == 1
                and field(detail, "Impuesto/Codigo") == "01" and field(detail, "Impuesto/CodigoTarifaIVA") == "10"
                and detail.find(FE + "Impuesto/" + FE + "Exoneracion") is None, "EXEMPT")
        summary = xml.find(FE + "ResumenFactura")
        require(len(summary.findall(FE + "TotalDesgloseImpuesto")) == 1
                and field(summary, "TotalDesgloseImpuesto/Codigo") == "01"
                and field(summary, "TotalDesgloseImpuesto/CodigoTarifaIVA") == "10"
                and D(field(summary, "TotalDesgloseImpuesto/TotalMontoImpuesto")) == 0, "BREAKDOWN")
        for name in ("TotalServExentos", "TotalExento", "TotalVenta", "TotalVentaNeta", "TotalComprobante"):
            require(D(field(summary, name)) == expected, "SUMMARY")
        for name in ("TotalServGravados", "TotalGravado", "TotalDescuentos", "TotalImpuesto",
                     "TotalMercanciasGravadas", "TotalMercanciasExentas", "TotalExonerado", "TotalServiciosExonerados"):
            require(D(field(summary, name) or "0") == 0, "ZERO")


def semantic(data, doc, invoices):
    issuer, request = data["issuer"], data["invoice"]
    receiver = request["receiver"]
    line, = request["lines"]
    consecutive = data["branchCode"] + data["terminalCode"] + "01" + str(data["sequence"]).zfill(10)
    require(doc["type"] == "INVOICE" and doc["environment"] == "SANDBOX"
            and doc["consecutive"] == consecutive, "IDENTITY")
    require(request["saleCondition"] == "02" and request["creditTermDays"] == 30
            and request["currency"] == "CRC", "CONDITION")
    require(issuer["identificationType"] in ("01", "FISICA") and receiver["identificationType"] in ("02", "JURIDICA")
            and issuer["identificationNumber"] == issuer.get("proveedorSistemas"), "PROVIDER")
    require(line["unitMeasure"] == "Sp" and line["cabysCode"] == "9511000000100", "SERVICE")
    for xml in invoices:
        require(xml.tag == FE + "FacturaElectronica", "NAMESPACE")
        issued = datetime.fromisoformat(field(xml, "FechaEmision"))
        require(issued.utcoffset() == timedelta(hours=-6)
                and issued == datetime.fromisoformat(doc["issueDate"].replace("Z", "+00:00")).replace(microsecond=0), "DATE")
        prefix = "506" + issued.strftime("%d%m%y") + issuer["identificationNumber"].zfill(12) + consecutive + "1"
        require(re.fullmatch(prefix + r"[0-9]{8}", doc["clave"]), "KEY")
        for path, value in {
            "NumeroConsecutivo": consecutive, "Clave": doc["clave"],
            "CodigoActividadEmisor": issuer["codigoActividad"], "ProveedorSistemas": issuer["proveedorSistemas"],
            "Emisor/Identificacion/Tipo": "01", "Emisor/Identificacion/Numero": issuer["identificationNumber"],
            "Emisor/Nombre": issuer["legalName"], "Emisor/CorreoElectronico": issuer["email"],
            "Emisor/Ubicacion/Provincia": issuer["provincia"], "Emisor/Ubicacion/Canton": issuer["canton"],
            "Emisor/Ubicacion/Distrito": issuer["distrito"], "Emisor/Ubicacion/OtrasSenas": issuer["otrasSenas"],
            "Receptor/Identificacion/Tipo": "02", "Receptor/Identificacion/Numero": receiver["identificationNumber"],
            "Receptor/Nombre": receiver["name"], "Receptor/CorreoElectronico": receiver["email"],
            "CondicionVenta": "02", "PlazoCredito": "30", "ResumenFactura/CodigoTipoMoneda/CodigoMoneda": "CRC",
            "DetalleServicio/LineaDetalle/NumeroLinea": "1", "DetalleServicio/LineaDetalle/CodigoCABYS": line["cabysCode"],
            "DetalleServicio/LineaDetalle/UnidadMedida": "Sp", "DetalleServicio/LineaDetalle/Detalle": line["description"],
        }.items():
            require(field(xml, path) == str(value), "FIELDS")
        require(D(field(xml, "ResumenFactura/CodigoTipoMoneda/TipoCambio")) == 1
                and xml.find(FE + "ResumenFactura/" + FE + "MedioPago") is None, "PAYMENT")
    original, signed = invoices
    require(not original.findall(".//" + DS + "Signature") and len(signed.findall(DS + "Signature")) == 1
            and signed.find(".//{http://uri.etsi.org/01903/v1.3.2#}SignedProperties") is not None, "XADES")


def validate(data, result):
    doc = result["document"]
    invoices = []
    for name in ("unsigned", "signed"):
        raw = result[name].encode("utf8")
        require(hashlib.sha256(raw).hexdigest() == result[name + "Sha256"], "DIGEST")
        invoices.append(etree.fromstring(raw, etree.XMLParser(resolve_entities=False, no_network=True)))
    for name, check in [("FE_TAX_CALCULATIONS", amounts), ("FE_SEMANTIC_VALIDATION", semantic)]:
        try:
            check(data, doc, invoices)
            pass_(name)
        except Exception as err:
            steps["RUST_" + name] = "FAIL"
            if type(err) == ValueError and str(err) in {
                "IDENTITY", "CONDITION", "PROVIDER", "SERVICE", "NAMESPACE", "DATE", "KEY",
                "FIELDS", "PAYMENT", "XADES", "PRICE", "TARIFF", "DETAIL_AMOUNT", "TOTALS",
                "EXEMPT", "BREAKDOWN", "SUMMARY", "ZERO"
            }:
                steps[name + "_failure"] = str(err)


if __name__ == "__main__":
    try:
        main()
    except Exception:
        if steps.get("stage") == "ARCHIVE":
            steps["RUST_ARCHIVE"] = "FAIL"
    if steps["RUST_SIGNED_XML_READY"] != "PASS":
        steps["RUST_SIGNED_XML_READY"] = "FAIL" if "FAIL" in steps.values() else "BLOCKED"
        for name in ("FE_TAX_CALCULATIONS", "FE_SEMANTIC_VALIDATION"):
            if steps["RUST_" + name] == "NOT_EXECUTED":
                steps["RUST_" + name] = "BLOCKED"
    print(json.dumps(steps))
