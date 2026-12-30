"""No filesystem fixtures, network, API calls or production configuration."""
import json
from pathlib import Path
import runpy
import unittest
from unittest.mock import patch


class ScopeTest(unittest.TestCase):
    def setUp(self):
        self.module = runpy.run_path(str(Path(__file__).resolve().parents[1] / "lab" / "scope_sim.py"))
        self.scope = self.module["Scope"]()
        self.form = dict(username=["synthetic1@ba01.invalid"],password=["fixture"],
                         client_id=["api-stag"],grant_type=["password"])
        self.ref = "506010101" + "160000001".zfill(12) + "0" * 29
        self.fixture = dict(username=self.form["username"][0],password="fixture",number="160000001")
        self.public = b"fixture-public"
        def load(path):
            return json.dumps(self.fixture).encode() if path.name == "auth.json" else self.public
        stub = patch.dict(self.scope.issue.__globals__, fixture=load)
        stub.start()
        self.addCleanup(stub.stop)

    def test_bearer_is_limited_to_the_issuer_and_first_document(self):
        header="Bearer " + self.scope.issue(self.form)
        self.assertFalse(self.scope.bound(header, self.ref.replace("160000001","160000002")))
        self.assertTrue(self.scope.bound(header, self.ref))
        self.assertFalse(self.scope.bound(header, self.ref[:-1]+"1"))
        self.assertIsNone(self.scope.certificate(header, self.ref, "160000002"))
        self.assertEqual(self.scope.certificate(header, self.ref, "160000001"),self.public)
        self.public = b"changed"
        self.assertIsNone(self.scope.certificate(header,self.ref,"160000001"))
        with patch("time.monotonic",return_value=float("inf")):
            self.assertFalse(self.scope.bound(header,self.ref))

    def test_only_explicit_fixture_identity(self):
        for change in [dict(client_id=["other"]),dict(password=["other"]),dict(username=["other"]),
                       dict(username=self.form["username"]*2),dict(extra=["1"])]:
            self.assertIsNone(self.scope.issue({**self.form,**change}))
        self.assertFalse(self.scope.bound("Bearer unknown",self.ref))


if __name__ == "__main__":
    unittest.main()
