"""Run offline from the repository root. Compose config never starts services."""
import json
import os
from pathlib import Path, PurePosixPath
import runpy
import subprocess
import sys
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[1]
SELECTOR = "BILLING_LAB_MMAP"
THRESHOLD = "MALLOC_MMAP_THRESHOLD_"


class LabPath(PurePosixPath):
    """No access to /exchange, /client or the system trust store."""

    def is_file(self):
        return True

    def exists(self):
        return True

    def stat(self):
        return os.stat_result((0,) * 6 + (1,) + (0,) * 3)

    def read_text(self):
        return "a" * 64

    def read_bytes(self):
        if self.name == "app.json":
            return b'{"companyId":"00000000-0000-4000-8000-000000000606","env":{}}'
        if self.name == "ca.pem":
            return b"synthetic"
        raise AssertionError("unexpected LAB file")

    def write_bytes(self, data):
        assert self.name == "ca-certificates.crt" and data == b"synthetic"

    def unlink(self, **kwargs):
        assert self.name == "seed.json"


class MmapTest(unittest.TestCase):
    def launch(self, mode, role="worker", error=None, wake=None, prepare=None, fault=None, scope=None, trace=None, flags=None):
        host = {THRESHOLD: "1", "GLIBC_TUNABLES": "ignored", "MALLOC_ARENA_MAX": "1"}
        host.update(flags or {})
        if trace is not None:
            host["BILLING_LAB_SLOT_TRACE"] = trace
        if scope is not None:
            host["BILLING_LAB_SCOPE"] = scope
        if fault is not None:
            host["BILLING_LAB_WORKER_FAULT"] = fault
        if prepare is not None:
            host["BILLING_LAB_PREPARE"] = prepare
        if wake is not None:
            host["BILLING_WORKER_WAKE"] = wake
        if mode is not None:
            host[SELECTOR] = mode
        script = str(ROOT / "lab/run.py")
        with (
            patch.dict(os.environ, host, clear=True),
            patch.object(sys, "argv", [script, role]),
            patch("pathlib.Path", LabPath),
            patch("os.umask"),
            patch("os.execve") as execute,
            patch("subprocess.run") as seed,
        ):
            if role == "init" or error:
                with self.assertRaises(SystemExit) as stop:
                    runpy.run_path(script)
                execute.assert_not_called()
                self.assertEqual(stop.exception.code, error or 0)
                if error:
                    seed.assert_not_called()
                    return None
                seed.assert_called_once()
                return seed.call_args.kwargs["env"]
            runpy.run_path(script)
            execute.assert_called_once()
            binary, args, config = execute.call_args.args
            self.assertEqual((binary, args), ("/usr/local/bin/billing", ["billing", role]))
            return config

    def test_worker_opt_in_and_reversal(self):
        baseline = self.launch(None)
        for k in (SELECTOR, THRESHOLD, "GLIBC_TUNABLES", "MALLOC_ARENA_MAX"):
            self.assertNotIn(k, baseline)
        self.assertEqual(baseline["BILLING_TRANSPORT"], "SIMULATOR_TLS")
        self.assertEqual(baseline["USE_REAL_HACIENDA"], "false")
        self.assertEqual(self.launch("128k"), {**baseline, THRESHOLD: "131072"})
        self.assertEqual(self.launch("default"), baseline)

    def test_activation_probe_and_planning_are_independent(self):
        trace, plan = "BILLING_LAB_ACT_TRACE", "BILLING_LAB_JOIN_ONE"
        base = self.launch(None, scope="ba01-scope")
        for flags in ({trace:"1"}, {plan:"1"}, {trace:"1",plan:"1"}):
            self.assertEqual(self.launch(None, scope="ba01-scope", flags=flags), {**base, **flags})
            self.launch(None, error="LAB_TRACE_CONFIG", flags=flags)
        for name in (trace, plan):
            for value in ("0", "true", "2", "1 "):
                self.launch(None, error="LAB_TRACE_CONFIG", scope="ba01-scope", flags={name:value})
        self.launch(None, role="api", error="LAB_PLAN_CONFIG", scope="ba01-scope", flags={plan:"1"})
        self.assertEqual(self.launch(None, scope="ba01-scope", flags={"PGOPTIONS":"other"}), base)

    def test_one_local_slot_restricts_only_scoped_worker(self):
        flag="BILLING_LAB_LOCAL_SLOTS"
        primary={"BILLING_LAB_ADMISSION":"2"}
        opts={**primary,flag:"1"}
        base=self.launch(None,scope="ba01-scope",flags=primary)
        self.assertNotIn(flag,base)
        self.assertEqual(self.launch(None,scope="ba01-scope",flags=opts),{**base,flag:"1"})
        self.assertNotIn(flag,self.launch(None,"init",flags=opts))
        for value in ("","0","2","3","01","1 ","true"):
            self.launch(None,scope="ba01-scope",flags={**primary,flag:value},
                        error="LAB_LOCAL_SLOTS_CONFIG")
        for role in ("api","worker","standalone"):
            self.launch(None,role,flags={flag:"1"},error="LAB_LOCAL_SLOTS_CONFIG")
        self.launch(None,scope="ba01-scope",flags={flag:"1"},error="LAB_LOCAL_SLOTS_CONFIG")
        self.launch(None,"api",scope="ba01-scope",flags=opts,error="LAB_ADMISSION_CONFIG")
        self.launch(None,scope="ba01-scope",flags=opts,wake="poll",error="LAB_WORKER_WAKE_CONFIG")

    def test_worker_bounded_admission_exact_opt_in(self):
        flag = "BILLING_LAB_ADMISSION"
        config = {flag:"2"}
        base = self.launch(None, scope="ba01-scope")
        self.assertNotIn(flag,base)
        self.assertEqual(self.launch(None,scope="ba01-scope",flags=config),{**base,**config})
        self.assertNotIn(flag,self.launch(None,"init",flags=config))
        for value in ("","yes","0","1","2 ","3","99"):
            self.launch(None,error="LAB_ADMISSION_CONFIG",scope="ba01-scope",flags={flag:value})
        for role in ("worker","api","standalone"):
            self.launch(None,role,error="LAB_ADMISSION_CONFIG",flags=config)
        self.launch(None,"api",error="LAB_ADMISSION_CONFIG",scope="ba01-scope",flags=config)
        self.launch(None,error="LAB_WORKER_WAKE_CONFIG",scope="ba01-scope",flags=config,wake="poll")

    def test_api_plan_never_reaches_worker(self):
        flag = "BILLING_LAB_API_JOIN_ONE"
        self.launch(None, error="LAB_PLAN_CONFIG", scope="ba01-scope", flags={flag:"1"})
        self.launch(None, role="api", error="LAB_TRACE_CONFIG", flags={flag:"1"})
        for invalid in ("", "yes", "0", "2", "1 "):
            self.launch(None, role="api", error="LAB_TRACE_CONFIG", scope="ba01-scope",
                        flags={flag:invalid})
        self.assertNotIn(flag, self.launch(None, scope="ba01-scope"))
        self.assertNotIn(flag, self.launch(None, scope="ba01-scope", flags={"BILLING_LAB_JOIN_ONE":"1"}))

    def test_slot_trace_only_for_explicit_lab_worker(self):
        flag = "BILLING_LAB_SLOT_TRACE"
        base = self.launch(None, scope="ba01-scope")
        self.assertNotIn(flag, base)
        self.assertEqual(self.launch(None, scope="ba01-scope", trace="1"), {**base, flag:"1"})
        for value in ("", "yes", "on", "1 ", "2", "0", None):
            self.assertEqual(base, self.launch(None, scope="ba01-scope", trace=value))
        for role in ("worker", "init"):
            self.assertNotIn(flag, self.launch(None, role, trace="1"))
        self.launch(None, "standalone", "LAB_SCOPE_CONFIG", scope="ba01-scope", trace="1")
        self.launch(None, "api", "LAB_SCOPE_CONFIG", scope="bad", trace="1")

    def test_invoice_scope_is_explicit_on_separate_api_and_worker_only(self):
        name = "BILLING_LAB_SCOPE"
        self.assertNotIn(name, self.launch(None))
        self.assertNotIn(name, self.launch(None, "init", scope="ba01-scope"))
        self.launch(None, "standalone", "LAB_SCOPE_CONFIG", scope="ba01-scope")
        worker = self.launch(None, "worker", scope="ba01-scope")
        self.assertEqual(worker[name], "ba01-scope")
        self.assertEqual(worker["BILLING_TRANSPORT"], "SIMULATOR_TLS")
        self.assertEqual(worker["USE_REAL_HACIENDA"], "false")
        self.assertEqual(worker["BILLING_WORKER_WAKE"], "events")
        self.launch(None, "worker", "LAB_WORKER_WAKE_CONFIG", scope="ba01-scope", wake="poll")
        for malformed in ("", "on", "BA01-SCOPE", "ba01-scope "):
            for role in ("api", "worker"):
                self.launch(None, role, "LAB_SCOPE_CONFIG", scope=malformed)
        self.assertNotIn(name, self.launch(None))

    def test_wake_selector_is_strict_and_worker_only(self):
        name = "BILLING_WORKER_WAKE"
        self.assertEqual(self.launch(None)[name], "events")
        for mode in ("events", "poll"):
            env = self.launch("128k", wake=mode)
            self.assertEqual((env[name], env[THRESHOLD]), (mode, "131072"))
            self.assertNotIn(name, self.launch(None, role="init", wake=mode))
        for invalid in ("", "disabled", "EVENTS", "poll "):
            self.launch(None, error="LAB_WORKER_WAKE_CONFIG", wake=invalid)

    def test_prepare_selector_is_strict_and_api_only(self):
        for mode in ("atomic", "split"):
            for role in ("init", "worker"):
                self.assertNotIn("BILLING_LAB_PREPARE", self.launch(None, role, prepare=mode))
        for mode in ("", "SPLIT", "atomic ", "1"):
            self.launch(None, "api", "LAB_PREPARE_CONFIG", prepare=mode)

    def test_no_arbitrary_input(self):
        for role in ("api", "worker"):
            for mode in ("", "131072", "128K", "128k ", "auto"):
                with self.subTest(role=role, mode=mode):
                    self.launch(mode, role, "LAB_MMAP_CONFIG")

    def test_only_standalone_can_request_the_lab_signal(self):
        for role in ("api", "worker"):
            self.launch(None, role, "LAB_FAULT_CONFIG", fault="usr1")
        for invalid in ("", "on", "SIGUSR1"):
            self.launch(None, "standalone", "LAB_FAULT_CONFIG", fault=invalid)
        self.assertEqual(self.launch(None)["BILLING_LAB_HEALTH"], "1")

    def test_compose_standard_has_one_consumer(self):
        for fault in ("off", "usr1"):
            env = dict(os.environ, COMPOSE_DISABLE_ENV_FILE="1", BILLING_LAB_WORKER_FAULT=fault)
            config = subprocess.check_output(
                ["docker", "compose", "-f", "compose.yaml", "-f", "compose.standalone.yaml",
                 "config", "--format", "json"], cwd=ROOT, env=env,
            )
            services = json.loads(config)["services"]
            app = services["billing-api"]
            self.assertEqual(services["worker"]["scale"], 0)
            self.assertEqual(app["command"], ["standalone"])
            self.assertEqual(app["healthcheck"]["test"][-1], "standalone")
            self.assertEqual(app["image"], services["worker"]["image"])
            self.assertEqual(app["environment"]["BILLING_LAB_WORKER_FAULT"], fault)
            self.assertEqual(list(services["nginx"]["depends_on"]), ["billing-api"])
            self.assertEqual(app["networks"], services["worker"]["networks"])
            self.assertNotIn("ports", app)
            for name, service in services.items():
                if name != "billing-api":
                    self.assertNotIn("BILLING_LAB_WORKER_FAULT", service.get("environment", {}))

    def test_init_unchanged(self):
        self.assertEqual(self.launch(None, "init"), self.launch("128k", "init"))

    def test_compose_passes_only_the_selector_to_servers(self):
        for mode, wake, prepare in [
            (None, None, None), ("default", "poll", "atomic"),
            ("128k", "events", "split"), ("", "", ""),
        ]:
            env = dict(os.environ, COMPOSE_DISABLE_ENV_FILE="1", MALLOC_MMAP_THRESHOLD_="1")
            env.pop(SELECTOR, None)
            env.pop("BILLING_WORKER_WAKE", None)
            env.pop("BILLING_LAB_PREPARE", None)
            if prepare is not None:
                env["BILLING_LAB_PREPARE"] = prepare
            if wake is not None:
                env["BILLING_WORKER_WAKE"] = wake
            if mode is not None:
                env[SELECTOR] = mode
            config = subprocess.check_output(
                ["docker", "compose", "-f", "compose.yaml", "config", "--format", "json"],
                cwd=ROOT, env=env,
            )
            for name, service in json.loads(config)["services"].items():
                variables = service.get("environment", {})
                self.assertNotIn(THRESHOLD, variables)
                self.assertNotIn("BILLING_LAB_WORKER_FAULT", variables)
                if name == "billing-api":
                    self.assertEqual(variables["BILLING_LAB_PREPARE"], "atomic" if prepare is None else prepare)
                else:
                    self.assertNotIn("BILLING_LAB_PREPARE", variables)
                if name == "worker":
                    self.assertEqual(variables["BILLING_WORKER_WAKE"], "events" if wake is None else wake)
                else:
                    self.assertNotIn("BILLING_WORKER_WAKE", variables)
                if name in ("billing-api", "worker"):
                    self.assertEqual(variables[SELECTOR], "default" if mode is None else mode)
                else:
                    self.assertNotIn(SELECTOR, variables)


if __name__ == "__main__":
    unittest.main()
