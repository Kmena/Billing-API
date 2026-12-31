"""Run explicitly with --config. Only 'docker compose config' is called."""
from copy import deepcopy
import sys
import unittest
from unittest.mock import patch

if __package__:
    from . import check_lab_profiles as check
else:
    import check_lab_profiles as check


@unittest.skipUnless("--config" in sys.argv, "requires explicit Compose config validation")
class Models(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.models = {p:check.render(p) for p in check.PROFILES}

    def invalid(self, path, value, code, profile="standard"):
        model = deepcopy(self.models[profile])
        obj = model
        for key in path[:-1]:
            obj = obj[key]
        obj[path[-1]] = value
        with self.subTest(profile=profile,field=path),patch.object(check,"render",return_value=model):
            with self.assertRaisesRegex(check.Invalid,"^"+code+"$"):
                check.gate(profile)

    def test_project_budgets_and_no_exposure(self):
        for profile,model in self.models.items():
            result = check.verify(profile, model)
            self.assertEqual(result["status"],"PASS_CONFIG_ONLY")
            self.assertFalse(result["external_access_approved"])
            services = model["services"]
            active = [services[k] for k in ("db","nginx","billing-api","worker")
                      if services[k].get("scale",1)]
            self.assertEqual(sum(float(s["cpus"]) for s in active),6)
            self.assertEqual(sum(int(s["mem_limit"]) for s in active),8*1024**3)
            self.assertEqual(len(active),{"minimal":2,"standard":3,"distributed":4}[profile])

    def test_external_network_ports_or_extras(self):
        for profile in self.models:
            self.invalid(["networks","lab","internal"],False,"EGRESS",profile)
            self.invalid(["services","nginx","ports"],[{"target":8080}],"UNSAFE_SERVICE",profile)
            self.invalid(["services","db","network_mode"],"host","UNSAFE_SERVICE",profile)
            self.invalid(["services","vt04-sim","extra_hosts"],["x"],"UNSAFE_SERVICE",profile)

    def test_health_missing_disabled_or_replaced(self):
        for profile,base in self.models.items():
            active=["db","vt04-sim","billing-api"]
            if profile!="minimal":
                active.append("nginx")
            if profile=="distributed":
                active.append("worker")
            for role in active:
                path=["services",role,"healthcheck"]
                model=deepcopy(base)
                del model["services"][role]["healthcheck"]
                with self.subTest(profile=profile,role=role),self.assertRaisesRegex(check.Invalid,"HEALTH"):
                    check.verify(profile,model)
                self.invalid(path+["disable"],True,"HEALTH",profile)
                for value in ([],["NONE"],["CMD","true"]):
                    self.invalid(path+["test"],value,"HEALTH",profile)

    def test_mandatory_edges_and_default_required(self):
        for profile,base in self.models.items():
            implicit=deepcopy(base)
            for role,service in implicit["services"].items():
                code="PROXY" if role=="nginx" else "STARTUP"
                for dependency,edge in service.get("depends_on",{}).items():
                    path=["services",role,"depends_on",dependency]
                    self.invalid(path+["required"],False,code,profile)
                    self.invalid(path+["condition"],"service_started",code,profile)
                    edge.pop("required",None)
            self.assertEqual(check.verify(profile,implicit)["status"],"PASS_CONFIG_ONLY")

    def test_budget_and_modes(self):
        self.invalid(["services","billing-api","cpus"],4.5,"CPU_BUDGET")
        self.invalid(["services","db","memswap_limit"],"4294967296","MEMORY_BUDGET")
        self.invalid(["services","worker","scale"],1,"ROLE_COUNT")
        self.invalid(["services","worker","scale"],0,"ROLE_COUNT","distributed")
        self.invalid(["services","billing-api","command"],["standalone"],"ROLE","distributed")
        self.invalid(["services","nginx","depends_on"],{},"PROXY")
        self.invalid(["services","client","command"],["python3","-IB","/lab/smoke.py"],"CLIENT","minimal")

    def test_shared_data_and_foreign_bind(self):
        self.invalid(["volumes","artifacts","name"],"shared","SHARED_RESOURCE")
        self.invalid(["volumes","postgres","external"],True,"SHARED_RESOURCE")
        app=["services","worker","volumes"]
        for idx,vol in enumerate(self.models["distributed"]["services"]["worker"]["volumes"]):
            if vol["target"]=="/exchange":
                self.invalid(app+[idx,"read_only"],False,"VOLUME","distributed")
            if vol["target"]=="/store":
                self.invalid(app+[idx,"source"],"foreign","VOLUME","distributed")
            if vol["target"]=="/lab":
                self.invalid(app+[idx,"source"],"elsewhere","FOREIGN_BIND","distributed")

    def test_entry_and_environment(self):
        self.invalid(["services","worker","environment","OTHER"],"1","FLAGS")
        self.invalid(["services","vt04-sim","entrypoint"],["other"],"ENTRY")
        self.invalid(["services","vt04-sim","cap_add"],["ALL"],"RUNTIME")
        self.invalid(["services","billing-api","pull_policy"],"always","IMAGE")
        self.invalid(["services","bootstrap","build"],{"context":"."},"UNSAFE_SERVICE")


if __name__=="__main__":
    unittest.main(argv=[item for item in sys.argv if item!="--config"])
