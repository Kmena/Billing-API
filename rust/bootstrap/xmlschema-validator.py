#!/usr/bin/env python3
"""Offline XML Schema 1.1 validator for pinned Hacienda schemas.

Billing Rust invokes this helper with the packaged v4.4 schemas.
Only local paths or XML on stdin are accepted. Output is bounded JSON.
"""

from __future__ import annotations

import hashlib
import json
import sys
from decimal import Decimal, ROUND_HALF_UP
from io import BytesIO
from pathlib import Path
from tempfile import TemporaryDirectory
from typing import Any
from urllib.parse import unquote, urlparse
from xml.etree.ElementTree import ParseError

try:
    import xmlschema
except ImportError as import_error:
    xmlschema = None
    XMLSCHEMA_IMPORT_ERROR = import_error
else:
    XMLSCHEMA_IMPORT_ERROR = None

MAX_MESSAGE_LENGTH = 300
MAX_ERRORS = 20
FIVE_PLACES = Decimal("0.00001")
DS = "http://www.w3.org/2000/09/xmldsig#"
SIGNATURE = "{" + DS + "}Signature"
DS_FILE = "xmldsig-core-schema.xsd"
# Pin the trust anchor outside the manifest. Only its line endings are normalized.
MANIFEST_SHA = "e41a82b463ff184298a74d773136b3709feb6cbaed0d76168c65139035fea1b0"
DS_ORIGINAL = "d102ad3df7664c307e0c2c776ba4a90513b1969974d8a940bae1a77f9f21e15d"
DS_LOCAL = "60ca42bebd2ace722f54ced9928b63cbf2b08405c66d91163716fc4ae55ef566"
PROFILES = {"INVOICE", "TICKET", "CREDIT_NOTE", "DEBIT_NOTE", "RECEIVER_MESSAGE"}


def sanitize(message: str) -> str:
    normalized = " ".join(message.replace("\r", " ").replace("\n", " ").replace("\t", " ").split())
    if "<" in normalized and ">" in normalized:
        normalized = normalized.replace("<", "&lt;").replace(">", "&gt;")
    return normalized[:MAX_MESSAGE_LENGTH]


def emit(payload: dict[str, Any], exit_code: int) -> None:
    print(json.dumps(payload, ensure_ascii=False))
    raise SystemExit(exit_code)


def assert_local_file(raw_path: str, label: str) -> Path:
    path = Path(raw_path).resolve()
    if not path.is_file():
        emit(
            {
                "valid": False,
                "engine": engine_metadata(),
                "errors": [
                    {
                        "code": "FISCAL_XML_LOCAL_FILE_REQUIRED",
                        "message": f"{label} must be an existing local file.",
                    }
                ],
            },
            2,
        )
    return path


def engine_metadata() -> dict[str, str]:
    return {
        "name": "python-xmlschema",
        "version": getattr(xmlschema, "__version__", "unavailable"),
        "schemaVersion": "XML Schema 1.1",
    }


def assert_engine_available() -> None:
    if XMLSCHEMA_IMPORT_ERROR is None:
        return
    emit(
        {
            "valid": False,
            "engine": engine_metadata(),
            "errors": [
                {
                    "code": "FISCAL_XML_VALIDATOR_CONFIGURATION_INVALID",
                    "message": "Python dependency xmlschema is not installed.",
                }
            ],
        },
        2,
    )


def checked(data: bytes, digest: str) -> bytes:
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError("schema digest")
    return data


def local_dsig(original: bytes) -> bytes:
    """Transform only the byte-pinned W3C asset. Never parse an arbitrary DTD."""
    from lxml import etree

    checked(original, DS_ORIGINAL)
    start = original.index(b"<!DOCTYPE schema\n")
    end = original.index(b"]>", start) + 2
    derived = checked(original[:start] + original[end:], DS_LOCAL)

    def root(data):
        parser = etree.XMLParser(load_dtd=False, resolve_entities=False, no_network=True)
        return etree.tostring(etree.fromstring(data, parser), method="c14n")

    if root(original) != root(derived):
        raise ValueError("XMLDSig root changed")
    return derived


def verify_loaded(schema, expected: Path, digest: str) -> None:
    url = urlparse(schema.url)
    if (url.scheme != "file" or url.netloc or url.query or url.fragment
            or Path(unquote(url.path)) != expected or expected.resolve(strict=True) != expected):
        raise ValueError("unexpected schema location")
    checked(expected.read_bytes(), digest)


def compile_schema(schema_path: Path):
    """Compile a private snapshot of the two approved inputs, with no fallback."""
    folder = schema_path.parent
    if folder.parts[-2:] != ("xml-schemas", "v4.4"):
        raise ValueError("unexpected profile")
    raw = (folder / "manifest.json").read_bytes().replace(b"\r\n", b"\n")
    assets = json.loads(checked(raw, MANIFEST_SHA))["assets"]
    primary = next(a for a in assets if a["documentType"] in PROFILES and a["fileName"] == schema_path.name)
    source = checked(schema_path.read_bytes(), primary["sha256"])
    dsig = local_dsig((folder.parent.parent / DS_FILE).read_bytes())
    with TemporaryDirectory(prefix="billing-xsd-") as temp:
        base = Path(temp).resolve()
        main = base / "xml-schemas" / "v4.4" / schema_path.name
        main.parent.mkdir(parents=True)
        main.write_bytes(source)
        imported = base / DS_FILE
        imported.write_bytes(dsig)
        schema = xmlschema.XMLSchema11(str(main), allow="local", defuse="always", use_fallback=False)
        verify_loaded(schema, main, primary["sha256"])
        signature, = schema.maps.namespaces[DS]
        verify_loaded(signature, imported, DS_LOCAL)
        if (schema.target_namespace != primary["targetNamespace"] or schema.includes
                or list(schema.imports.values()) != [signature] or signature.imports or signature.includes):
            raise ValueError("unexpected schema dependencies")
        return schema


def compile_command(schema_path: Path) -> None:
    pinned_schema(schema_path)
    emit({"valid": True, "engine": engine_metadata(), "errors": []}, 0)


def fiscal_amount_errors(root) -> list[dict[str, str]]:
    """Independent arithmetic check after structural XSD validation, before signing."""
    namespace = root.tag.split("}")[0] + "}" if root.tag.startswith("{") else ""
    def node(parent, path):
        return parent.find("/".join(namespace + segment for segment in path.split("/")))
    def amount(parent, path):
        found = node(parent, path)
        return Decimal(found.text) if found is not None and found.text else Decimal(0)
    def mismatch(label):
        return {"code": "FISCAL_XML_PRE_SIGN_AMOUNT_MISMATCH", "message": label + " does not reconcile."}

    gross_sum = Decimal(0)
    discount_sum = Decimal(0)
    subtotal_sum = Decimal(0)
    tax_sum = Decimal(0)
    line_total_sum = Decimal(0)
    for detail in root.findall("/".join((namespace + "DetalleServicio", namespace + "LineaDetalle"))):
        if len(detail.findall(namespace + "Impuesto")) != 1:
            return [mismatch("Line tax count")]
        gross = amount(detail, "MontoTotal")
        discount = sum((amount(item, "MontoDescuento") for item in detail.findall(namespace + "Descuento")), Decimal(0))
        subtotal = amount(detail, "SubTotal")
        base = amount(detail, "BaseImponible")
        tax_node = node(detail, "Impuesto")
        tax = amount(tax_node, "Monto") if tax_node is not None else Decimal(0)
        assumed = amount(detail, "ImpuestoAsumidoEmisorFabrica")
        net = amount(detail, "ImpuestoNeto")
        line_total = amount(detail, "MontoTotalLinea")
        expected_gross = (amount(detail, "Cantidad") * amount(detail, "PrecioUnitario")).quantize(
            FIVE_PLACES, rounding=ROUND_HALF_UP)
        if gross != expected_gross or subtotal != gross - discount:
            return [mismatch("Line gross/subtotal")]
        if tax_node is not None and amount(tax_node, "Codigo") == Decimal(1) and base != subtotal:
            return [mismatch("BaseImponible")]
        if net != tax - assumed or line_total != subtotal + net:
            return [mismatch("Line net tax/total")]
        gross_sum += gross
        discount_sum += discount
        subtotal_sum += subtotal
        tax_sum += net
        line_total_sum += line_total

    summary = node(root, "ResumenFactura")
    if summary is None:
        return [mismatch("ResumenFactura")]
    if (amount(summary, "TotalVenta") != gross_sum or
        amount(summary, "TotalDescuentos") != discount_sum or
        amount(summary, "TotalVentaNeta") != subtotal_sum or
        amount(summary, "TotalImpuesto") != tax_sum or
        amount(summary, "TotalComprobante") != line_total_sum):
        return [mismatch("ResumenFactura totals")]
    return []


def pinned_schema(schema_path: Path):
    assert_engine_available()
    try:
        return compile_schema(schema_path)
    except Exception:
        emit({"valid": False, "engine": engine_metadata(), "errors": [{
            "code": "FISCAL_XML_VALIDATOR_CONFIGURATION_INVALID",
            "message": "Pinned schema unavailable.",
        }]}, 2)


def missing_final_signature(error, schema, root) -> bool:
    """Only an incomplete root at end of input may omit the signature.

    An unexpected child in that same position also expects ds:Signature.
    Check the actual element, particle and position, never the diagnostic text.
    """
    if not isinstance(error, xmlschema.XMLSchemaChildrenValidationError):
        return False
    name = root.tag.rsplit("}", 1)[-1]
    if name not in ("FacturaElectronica", "TiqueteElectronico",
                    "NotaCreditoElectronica", "NotaDebitoElectronica", "MensajeReceptor"):
        return False
    declaration = schema.elements.get(name)
    return (
        declaration is not None and root.tag == declaration.name
        and error.elem is root and error.index == len(root) and error.invalid_child is None
        and error.particle is declaration.type.content[-1]
        and error.particle.name == SIGNATURE and error.particle.min_occurs == 1
        and error.occurs == 0 and error.expected == [error.particle]
    )


def validate_command(schema_path: Path, xml_path: Path | None, unsigned_structure: bool = False) -> None:
    schema = pinned_schema(schema_path)
    # BytesIO prevents file contents from being interpreted as a path or URL.
    data = xml_path.read_bytes() if xml_path else sys.stdin.buffer.read()
    data.decode("utf-8")
    if b"\x00" in data or b"<!DOCTYPE" in data:
        raise ValueError("unsupported document")
    xml_resource = xmlschema.XMLResource(BytesIO(data), allow="local", defuse="always")
    if xml_resource.root.tag != "{" + schema.target_namespace + "}" + schema_path.stem:
        raise ValueError("unexpected root")
    for node in xml_resource.root.iter():
        if (node.tag.startswith("{http://www.w3.org/2001/XInclude}")
                or "{http://www.w3.org/2001/XMLSchema-instance}schemaLocation" in node.attrib
                or "{http://www.w3.org/2001/XMLSchema-instance}noNamespaceSchemaLocation" in node.attrib):
            raise ValueError("external XML dependency")
    if unsigned_structure and any(
        element.tag == SIGNATURE
        for element in xml_resource.root.iter()
    ):
        emit({"valid": False, "engine": engine_metadata(), "errors": [{
            "code": "FISCAL_XML_UNSIGNED_PAYLOAD_CONTAINS_SIGNATURE",
            "message": "Pre-sign validation requires an unsigned XML document.",
        }]}, 1)
    errors = []
    signature_errors = 0
    for error in schema.iter_errors(xml_resource, use_location_hints=False):
        reason = getattr(error, "reason", None) or str(error)
        if unsigned_structure and missing_final_signature(error, schema, xml_resource.root):
            signature_errors += 1
            continue
        errors.append(
            {
                "code": "FISCAL_XML_VALIDATION_FAILED",
                "message": sanitize(reason),
                "line": getattr(error, "sourceline", None),
                "column": None,
            }
        )
        if len(errors) >= MAX_ERRORS:
            break
    if unsigned_structure and signature_errors != 1:
        errors.append({
            "code": "FISCAL_XML_PRE_SIGN_SIGNATURE_EXPECTATION_FAILED",
            "message": "Official v4.4 XSD must report exactly one missing root signature.",
        })
    # MR confirms an external invoice. The connector reconciles amounts with
    # both originals before serialization. Only sales have lines and a summary.
    if unsigned_structure and not errors and xml_resource.root.tag != (
        "{https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/mensajeReceptor}MensajeReceptor"
    ):
        try:
            errors.extend(fiscal_amount_errors(xml_resource.root))
        except (ValueError, ArithmeticError, AttributeError, TypeError):
            errors.append({
                "code": "FISCAL_XML_PRE_SIGN_AMOUNT_MISMATCH",
                "message": "Fiscal amounts could not be reconciled.",
            })
    if errors:
        emit({"valid": False, "engine": engine_metadata(), "errors": errors}, 1)
    emit({"valid": True, "engine": engine_metadata(), "errors": []}, 0)


def main() -> None:
    if len(sys.argv) not in (3, 4) or sys.argv[1] not in ("compile", "validate", "validate-unsigned"):
        emit(
            {
                "valid": False,
                "engine": engine_metadata(),
                "errors": [
                    {
                        "code": "FISCAL_XML_VALIDATOR_USAGE_ERROR",
                        "message": "Usage: xmlschema-validator.py compile <schema> | validate[ -unsigned] <schema> <xml>",
                    }
                ],
            },
            2,
        )

    command = sys.argv[1]
    schema_path = assert_local_file(sys.argv[2], "schema")
    try:
        if command == "compile":
            compile_command(schema_path)
        else:
            xml_path = None if sys.argv[3] == "-" else assert_local_file(sys.argv[3], "xml")
            validate_command(schema_path, xml_path, command == "validate-unsigned")
    except Exception as error:
        if isinstance(error, (ValueError, ParseError)) or (
                xmlschema is not None and isinstance(error, xmlschema.XMLSchemaException)):
            emit(
                {
                    "valid": False,
                    "engine": engine_metadata(),
                    "errors": [
                        {
                            "code": "FISCAL_XML_VALIDATION_FAILED",
                            "message": "Invalid fiscal XML document.",
                        }
                    ],
                },
                1,
            )
        emit(
            {
                "valid": False,
                "engine": engine_metadata(),
                "errors": [
                    {
                        "code": "FISCAL_XML_VALIDATOR_FAILED",
                        "message": "XML validation failed.",
                    }
                ],
            },
            2,
        )


if __name__ == "__main__":
    main()
