"""Validate each synthetic STAG invoice via the installed pre-sign CLI."""

import json
import subprocess
import sys


def validate(xml):
    process = subprocess.run(
        [
            sys.executable,
            "-I",
            "/opt/billing/xmlschema-validator.py",
            "validate-unsigned",
            "/opt/billing/xml-schemas/v4.4/FacturaElectronica.xsd",
            "-",
        ],
        input=xml.encode("utf-8"),
        capture_output=True,
        timeout=10,
    )
    return {"status": process.returncode, "verdict": json.loads(process.stdout)}


json.dump([validate(xml) for xml in json.load(sys.stdin)], sys.stdout)
