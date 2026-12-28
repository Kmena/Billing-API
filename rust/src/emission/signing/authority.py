"""Verify an authority reply with an independently provisioned DER pin.
The unsigned business fields are read only after verifying the entire document.
No external references, untrusted XPath expression, network or file access.
"""
import base64
import datetime as dt
from decimal import Decimal
import hashlib
import json
import re
import sys
from cryptography import x509
from cryptography.hazmat.primitives.asymmetric import rsa
from lxml import etree
import xmlsec

DS = "http://www.w3.org/2000/09/xmldsig#"
XA = "http://uri.etsi.org/01903/v1.3.2#"
EXC = "http://www.w3.org/2001/10/xml-exc-c14n#"
XPATH = "http://www.w3.org/TR/1999/REC-xpath-19991116"
SHA256 = "http://www.w3.org/2001/04/xmlenc#sha256"
RSA256 = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256"
BASE = "https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/"
NS = {"d": DS, "x": XA, "m": BASE + "mensajeHacienda", "f": BASE + "facturaElectronica"}


def require(ok):
    if not ok:
        raise ValueError()


def only(node, path):
    single, = node.findall(path, NS)
    return single


def field(node, path):
    item = only(node, path)
    require(len(item) == 0 and item.text)
    return item.text


def parse(data, name):
    root = etree.fromstring(data.encode(), etree.XMLParser(resolve_entities=False, no_network=True))
    require(not root.getroottree().docinfo.doctype and root.tag == "{" + NS[name[0]] + "}" + name[2:])
    return root


def verify(root, pin):
    sig = only(root, ".//d:Signature")
    require(sig.getparent() is root and sig.get("Id"))
    info = only(sig, "d:SignedInfo")
    require(only(info, "d:CanonicalizationMethod").get("Algorithm") == EXC)
    require(only(info, "d:SignatureMethod").get("Algorithm") == RSA256)
    doc, props = info.findall("d:Reference", NS)
    require(doc.get("URI") == "" and props.get("Type") == "http://uri.etsi.org/01903#SignedProperties")
    for ref, expected in ((doc, [XPATH, EXC]), (props, [EXC])):
        require(only(ref, "d:DigestMethod").get("Algorithm") == SHA256)
        require([n.get("Algorithm") for n in only(ref, "d:Transforms")] == expected)
    transform = only(doc, "d:Transforms/d:Transform/d:XPath")
    require(transform.nsmap.get("ds") == DS and len(transform) == 0
            and transform.text == "not(ancestor-or-self::ds:Signature)")
    qualifying = only(sig, "d:Object/x:QualifyingProperties")
    require(qualifying.get("Target") == "#" + sig.get("Id"))
    properties = only(qualifying, "x:SignedProperties")
    require(properties.get("Id") and props.get("URI") == "#" + properties.get("Id"))
    ids = root.xpath("//@Id")
    require(len(ids) == len(set(ids)) and not root.xpath("//@xml:id"))
    require(not root.findall(".//d:Manifest", NS) and not root.findall(".//d:RetrievalMethod", NS))
    encoded = field(sig, "d:KeyInfo/d:X509Data/d:X509Certificate")
    require(len(root.findall(".//d:X509Certificate", NS)) == 1)
    der = base64.b64decode("".join(encoded.split()), validate=True)
    require(hashlib.sha256(der).hexdigest() == pin)
    cert = x509.load_der_x509_certificate(der)
    require(isinstance(cert.public_key(), rsa.RSAPublicKey) and cert.public_key().key_size >= 2048)
    signing = only(properties, "x:SignedSignatureProperties")
    when = dt.datetime.fromisoformat(field(signing, "x:SigningTime").replace("Z", "+00:00"))
    require(when.tzinfo is not None)
    utc = when.astimezone(dt.timezone.utc).replace(tzinfo=None)
    require(cert.not_valid_before <= utc <= cert.not_valid_after)
    require(cert.not_valid_before <= dt.datetime.utcnow() <= cert.not_valid_after)
    xmlsec.tree.add_ids(root, ["Id"])
    context = xmlsec.SignatureContext()
    context.key = xmlsec.Key.from_memory(der, xmlsec.KeyFormat.CERT_DER, None)
    context.verify(sig)


def number(value):
    require(re.fullmatch(r"[0-9]+(?:\.[0-9]{1,5})?", value))
    return Decimal(value)


def check(data):
    root = parse(data["xml"], "m:MensajeHacienda")
    verify(root, data["pin"])
    code = data["clave"][29:31]
    root_name = {"01":"FacturaElectronica","02":"NotaDebitoElectronica","03":"NotaCreditoElectronica","04":"TiqueteElectronico"}[code]
    NS["f"] = BASE + root_name[0].lower() + root_name[1:]
    source = parse(data["invoice"], "f:" + root_name)
    require(field(root, "m:Clave") == field(source, "f:Clave") == data["clave"])
    sequence=data.get("receiverSequence")
    if sequence is not None:
        require(code=="01" and re.fullmatch(r"[0-9]{8}0[567][0-9]{10}",sequence))
        require(field(root, "m:NumeroConsecutivoReceptor")==sequence)
    else:
        require(not root.xpath("./*[local-name()='NumeroConsecutivoReceptor']"))
    message = field(root, "m:Mensaje")
    require(message == data["decision"] and message in ("1", "3"))
    if root.findall("m:EstadoMensaje", NS):
        label = field(root, "m:EstadoMensaje").strip().lower()
        require(label == {"1": "aceptado", "3": "rechazado"}[message])
    for party in ("Emisor", "Receptor"):
        if code=="04" and party=="Receptor" and not source.findall("f:Receptor",NS):
            require(not root.xpath("./*[contains(local-name(), 'Receptor')]"))
            continue
        expected = only(source, "f:" + party + "/f:Identificacion")
        require(field(root, "m:TipoIdentificacion" + party) == field(expected, "f:Tipo"))
        digits = field(root, "m:NumeroCedula" + party)
        require(re.fullmatch(r"[0-9]{1,20}", digits)
                and digits.lstrip("0") == field(expected, "f:Numero").lstrip("0"))
    summary = only(source, "f:ResumenFactura")
    require(number(field(root, "m:TotalFactura")) == number(field(summary, "f:TotalComprobante")))
    if summary.findall("f:TotalImpuesto", NS):
        tax = number(field(summary, "f:TotalImpuesto"))
    else:
        tax = Decimal(0)
        lines = only(source, "f:DetalleServicio").findall("f:LineaDetalle", NS)
        groups = summary.findall("f:TotalDesgloseImpuesto", NS)
        require(lines and groups and all(number(field(line, "f:ImpuestoNeto")) == 0 for line in lines)
                and all(number(field(group, "f:TotalMontoImpuesto")) == 0 for group in groups))
    require(number(field(root, "m:MontoTotalImpuesto")) == tax)
    detail = field(root, "m:DetalleMensaje")
    return bool(re.search(r"(?:-|−)53(?![0-9])", detail))


if __name__ == "__main__":
    try:
        print("VERIFIED_53" if check(json.load(sys.stdin.buffer)) else "VERIFIED", end="")
    except Exception:
        sys.exit(1)
