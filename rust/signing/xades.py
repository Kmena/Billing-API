"""Anexo 2, v4.4. The authorized Rust worker supplies one request on stdin."""
import base64
import datetime as dt
import hashlib
import json
import re
import sys
import uuid
from pathlib import Path

import xmlsec
from cryptography import x509
from cryptography.hazmat.primitives import serialization as pem
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.hazmat.primitives.serialization import pkcs12
from lxml import etree

DS = "http://www.w3.org/2000/09/xmldsig#"
XA = "http://uri.etsi.org/01903/v1.3.2#"
POLICY = ("https://cdn.comprobanteselectronicos.go.cr/xml-schemas/"
          "Resoluci%C3%B3n_General_sobre_disposiciones_t%C3%A9cnicas_"
          "comprobantes_electr%C3%B3nicos_para_efectos_tributarios.pdf")


def b64(data):
    return base64.b64encode(data).decode("ascii")


def reject(code):
    print(json.dumps({"error": code}))
    sys.exit(1)


def identity(cert):
    fields = cert.subject.get_attributes_for_oid(x509.NameOID.SERIAL_NUMBER)
    if len(fields) != 1:
        reject("CERTIFICATE_IDENTITY_UNVERIFIED")
    raw = fields[0].value.strip().upper()
    if re.fullmatch(r"CPF-0[1-9]-[0-9]{4}-[0-9]{4}", raw):
        return "01", raw[5:].replace("-", "")
    for code, pattern in (("01", r"CF-[0-9]{9}"), ("02", r"CPJ-[0-9]{10}"),
                          ("03", r"DIMEX-[0-9]{11,12}"), ("04", r"NITE-[0-9]{10}")):
        if re.fullmatch(pattern, raw):
            return code, raw.split("-")[1]
    reject("CERTIFICATE_IDENTITY_UNVERIFIED")


def sign(xml, key, cert, der, now):
    policy = Path("/opt/billing/signature-policy-v4.4.pdf").read_bytes()
    digest = b64(hashlib.sha256(policy).digest())
    if digest != "DWxin1xWOeI8OuWQXazh4VjLWAaCLAA954em7DMh0h8=":
        reject("FISCAL_SIGNATURE_POLICY_INVALID")
    root = etree.fromstring(xml.encode(), etree.XMLParser(resolve_entities=False, no_network=True))
    token = uuid.uuid4().hex
    sid = "id-" + token
    props_id = "xades-" + sid
    sig = xmlsec.template.create(root, xmlsec.Transform.EXCL_C14N,
                                 xmlsec.Transform.RSA_SHA256, id=sid, ns="ds")
    root.append(sig)
    sig.find(f"{{{DS}}}SignatureValue").set("Id", "value-id" + token)
    ref = xmlsec.template.add_reference(sig, xmlsec.Transform.SHA256, id="r-id-1", uri="")
    ref.set("Type", "")
    transform = xmlsec.template.add_transform(ref, xmlsec.Transform.XPATH)
    etree.SubElement(transform, f"{{{DS}}}XPath").text = "not(ancestor-or-self::ds:Signature)"
    xmlsec.template.add_transform(ref, xmlsec.Transform.EXCL_C14N)
    props_ref = xmlsec.template.add_reference(
        sig, xmlsec.Transform.SHA256, uri="#" + props_id,
        type="http://uri.etsi.org/01903#SignedProperties")
    xmlsec.template.add_transform(props_ref, xmlsec.Transform.EXCL_C14N)

    def child(parent, name, value=None, **attributes):
        prefix, local = name.split(":")
        node = etree.SubElement(parent, etree.QName(DS if prefix == "ds" else XA, local),
                                **attributes)
        node.text = value
        return node

    child(child(child(sig, "ds:KeyInfo"), "ds:X509Data"), "ds:X509Certificate", b64(der))
    qp = child(child(sig, "ds:Object"), "x:QualifyingProperties",
               Target="#" + sid, nsmap={"xades": XA})
    props = child(qp, "x:SignedProperties", Id=props_id)
    details = child(props, "x:SignedSignatureProperties")
    child(details, "x:SigningTime", now.strftime("%Y-%m-%dT%H:%M:%SZ"))
    signer = child(child(details, "x:SigningCertificate"), "x:Cert")
    cert_digest = child(signer, "x:CertDigest")
    # Match STAG and Anexo 2 p. 88 only for the leaf identifier.
    child(cert_digest, "ds:DigestMethod", Algorithm=DS + "sha1")
    child(cert_digest, "ds:DigestValue", b64(hashlib.sha1(der, usedforsecurity=False).digest()))
    issuer = child(signer, "x:IssuerSerial")
    child(issuer, "ds:X509IssuerName", cert.issuer.rfc4514_string())
    child(issuer, "ds:X509SerialNumber", str(cert.serial_number))
    policy_id = child(child(details, "x:SignaturePolicyIdentifier"), "x:SignaturePolicyId")
    child(child(policy_id, "x:SigPolicyId"), "x:Identifier", POLICY)
    policy_hash = child(policy_id, "x:SigPolicyHash")
    child(policy_hash, "ds:DigestMethod", Algorithm="http://www.w3.org/2001/04/xmlenc#sha256")
    child(policy_hash, "ds:DigestValue", digest)
    data = child(props, "x:SignedDataObjectProperties")
    child(child(data, "x:DataObjectFormat", ObjectReference="#r-id-1"),
          "x:MimeType", "application/octet-stream")
    context = xmlsec.SignatureContext()
    context.register_id(props, "Id")
    context.key = xmlsec.Key.from_memory(
        key.private_bytes(pem.Encoding.PEM, pem.PrivateFormat.PKCS8, pem.NoEncryption()),
        xmlsec.KeyFormat.PEM, None)
    context.sign(sig)
    # Preserve the original UTF-8 declaration, whitespace and escapes.
    head, end = xml.rsplit("</", 1)
    return head + etree.tostring(sig, encoding="unicode") + "</" + end


def supplier(request):
    # Inspect the public leaf only. The caller still must validate both
    # references with JSR 105 against the exact bytes supplied to SQL.
    parser = etree.XMLParser(resolve_entities=False, no_network=True, encoding="UTF-8")
    root = etree.fromstring(request["xml"].encode(), parser)
    if root.getroottree().docinfo.doctype:
        reject("SUPPLIER_SIGNATURE_INVALID")
    signatures = root.findall(f".//{{{DS}}}Signature")
    if not signatures:
        reject("SUPPLIER_SIGNATURE_MISSING")
    if len(signatures) != 1 or signatures[0].getparent() != root:
        reject("SUPPLIER_SIGNATURE_INVALID")
    signature = signatures[0]
    path = f"{{{DS}}}KeyInfo/{{{DS}}}X509Data/{{{DS}}}X509Certificate"
    leaves = signature.findall(path)
    if len(leaves) != 1:
        reject("SUPPLIER_SIGNATURE_INVALID")
    der = base64.b64decode("".join((leaves[0].text or "").split()), validate=True)
    if hashlib.sha256(der).hexdigest() not in request["pins"]:
        reject("SUPPLIER_CERTIFICATE_UNTRUSTED")
    leaf = x509.load_der_x509_certificate(der)
    if (not isinstance(leaf.public_key(), rsa.RSAPublicKey)
            or leaf.public_key().key_size not in (2048, 4096)):
        reject("SUPPLIER_SIGNATURE_INVALID")
    fiscal_type, number = identity(leaf)
    root.remove(signature)
    print(json.dumps(dict(certificate=b64(der), type=fiscal_type, number=number,
                          original=etree.tostring(root, encoding="unicode"))))


def main():
    request = json.load(sys.stdin)
    if sys.argv[1:] == ["supplier"]:
        try:
            return supplier(request)
        except (ValueError, etree.XMLSyntaxError):
            reject("SUPPLIER_SIGNATURE_INVALID")
    raw = base64.b64decode(request["p12"], validate=True)
    if len(raw) > 1048576 or hashlib.sha256(raw).hexdigest() != request["fingerprint"]:
        reject("CERTIFICATE_FINGERPRINT_MISMATCH")
    try:
        key, cert, _chain = pkcs12.load_key_and_certificates(raw, request["pin"].encode())
    except ValueError:
        reject("CERTIFICATE_OR_PIN_INVALID")
    if (not isinstance(key, rsa.RSAPrivateKey) or key.key_size not in (2048, 4096)
            or cert is None or key.public_key().public_numbers() != cert.public_key().public_numbers()):
        reject("CERTIFICATE_KEY_INVALID")
    if identity(cert) != (request["type"], request["number"]):
        reject("CERTIFICATE_IDENTITY_MISMATCH")
    now = dt.datetime.utcnow()
    if now >= cert.not_valid_after:
        reject("CERTIFICATE_EXPIRED")
    if now < cert.not_valid_before:
        reject("CERTIFICATE_NOT_YET_VALID")
    result = {"serial": format(cert.serial_number, "x"), "subject": cert.subject.rfc4514_string(),
              "issuer": cert.issuer.rfc4514_string(), "from": cert.not_valid_before.isoformat(),
              "to": cert.not_valid_after.isoformat()}
    if "xml" in request:
        der = cert.public_bytes(pem.Encoding.DER)
        result["certificate"] = b64(der)
        result["signed"] = sign(request["xml"], key, cert, der, now)
    print(json.dumps(result, ensure_ascii=False))


if __name__ == "__main__":
    main()
