"""Offline CLI regression. Only synthetic structure, no cryptographic signing."""
import hashlib
import json
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[1] / "bootstrap"
CLI = ROOT / "xmlschema-validator.py"
MR = b"""<MensajeReceptor xmlns="https://cdn.comprobanteselectronicos.go.cr/xml-schemas/v4.4/mensajeReceptor">
<Clave>50601012600310100000200100001010000000001100000001</Clave>
<NumeroCedulaEmisor>3101000002</NumeroCedulaEmisor>
<FechaEmisionDoc>2026-01-02T00:01:00-06:00</FechaEmisionDoc><Mensaje>1</Mensaje>
<TotalFactura>113.00000</TotalFactura><NumeroCedulaReceptor>3101000001</NumeroCedulaReceptor>
<NumeroConsecutivoReceptor>00100001050000000001</NumeroConsecutivoReceptor></MensajeReceptor>"""
SIGNATURE = b"""<Signature xmlns="http://www.w3.org/2000/09/xmldsig#"><SignedInfo>
<CanonicalizationMethod Algorithm="urn:test"/><SignatureMethod Algorithm="urn:test"/>
<Reference URI=""><DigestMethod Algorithm="urn:test"/><DigestValue>AA==</DigestValue></Reference>
</SignedInfo><SignatureValue>AA==</SignatureValue></Signature>"""
WITH_DS = MR.replace(b"</MensajeReceptor>", SIGNATURE + b"</MensajeReceptor>")
CONFIG = "FISCAL_XML_VALIDATOR_CONFIGURATION_INVALID"
INVALID = "FISCAL_XML_VALIDATION_FAILED"


class OfflineSchema(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        shutil.copytree(ROOT / "xml-schemas", self.root / "xml-schemas")
        self.ds = self.root / "xmldsig-core-schema.xsd"
        shutil.copyfile(ROOT / self.ds.name, self.ds)
        self.folder = self.root / "xml-schemas/v4.4"
        self.mr = self.folder / "MensajeReceptor.xsd"
        self.manifest = self.folder / "manifest.json"

    def cli(self, mode, data=None, *, file=False, code=0, error=None, schema=None):
        args = [sys.executable, "-IB", str(CLI), mode, str(schema or self.mr)]
        if data is not None:
            if file:
                path = self.root / "fixture.xml"
                path.write_bytes(data)
                args.append(str(path))
                data = None
            else:
                args.append("-")
        p = subprocess.run(args, input=data, capture_output=True, timeout=12)
        self.assertEqual(p.returncode, code, (args, p.stdout, p.stderr))
        result = json.loads(p.stdout)
        self.assertIs(result["valid"], code == 0)
        self.assertEqual(result["errors"][0]["code"] if result["errors"] else None, error)

    def test_profiles_and_both_inputs(self):
        schemas = list(self.folder.glob("*.xsd"))
        self.assertEqual(len(schemas), 5)
        for schema in schemas:
            self.cli("compile", schema=schema)
        self.manifest.write_bytes(self.manifest.read_bytes().replace(b"\r\n", b"\n").replace(b"\n", b"\r\n"))
        for file in (True, False):
            self.cli("validate-unsigned", MR, file=file)
            self.cli("validate", WITH_DS, file=file)
            self.cli("validate", MR, file=file, code=1, error=INVALID)
            self.cli("validate-unsigned", WITH_DS, file=file, code=1,
                     error="FISCAL_XML_UNSIGNED_PAYLOAD_CONTAINS_SIGNATURE")
        self.assertEqual(self.ds.read_bytes(), (ROOT / self.ds.name).read_bytes())

    def test_untrusted_document(self):
        for data in (b"<broken", b"<!DOCTYPE MensajeReceptor>" + MR,
                     MR.replace(b"<MensajeReceptor ", b'<MensajeReceptor xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="outside.xsd" '),
                     MR.replace(b"<Mensaje>1", b"<Mensaje>4")):
            self.cli("validate-unsigned", data, code=1, error=INVALID)
        self.cli("validate", WITH_DS.replace(b"<DigestValue>AA==", b"<DigestValue>!"), code=1, error=INVALID)

    def test_missing_dsig(self):
        self.ds.unlink()
        self.cli("compile", code=2, error=CONFIG)
        for file in (False, True):
            self.cli("validate", WITH_DS, file=file, code=2, error=CONFIG)
            self.cli("validate-unsigned", MR, file=file, code=2, error=CONFIG)

    def test_package_tampering(self):
        other = self.folder / "Other.xsd"
        shutil.copyfile(self.mr, other)
        self.cli("compile", schema=other, code=2, error=CONFIG)
        for path in (self.mr, self.ds):
            original, manifest = path.read_bytes(), self.manifest.read_bytes()
            altered = original + b"\n"
            path.write_bytes(altered)
            self.cli("compile", code=2, error=CONFIG)
            digest = lambda data: hashlib.sha256(data).hexdigest().encode()
            self.manifest.write_bytes(manifest.replace(digest(original), digest(altered)))
            self.cli("validate", WITH_DS, file=True, code=2, error=CONFIG)
            self.cli("validate-unsigned", MR, code=2, error=CONFIG)
            path.write_bytes(original)
            self.manifest.write_bytes(manifest)

    def test_effective_import(self):
        api = runpy.run_path(str(CLI))
        derived = api["local_dsig"](self.ds.read_bytes())
        self.assertNotIn(b"<!DOCTYPE", derived)
        self.assertEqual(hashlib.sha256(derived).hexdigest(),
                         "60ca42bebd2ace722f54ced9928b63cbf2b08405c66d91163716fc4ae55ef566")
        other = self.root / "substitute.xsd"
        other.write_bytes(derived)
        self.ds.write_bytes(derived)
        verify = api["verify_loaded"]
        with self.assertRaises(ValueError):
            verify(SimpleNamespace(url=other.as_uri()), self.ds, api["DS_LOCAL"])
        with self.assertRaises(ValueError):
            verify(SimpleNamespace(url=other.as_uri()), other, api["DS_ORIGINAL"])


if __name__ == "__main__":
    unittest.main()
