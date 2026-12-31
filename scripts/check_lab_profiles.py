"""Offline structural QA of private LAB Compose profiles. Never starts services."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
PROFILES = ("minimal", "standard", "distributed")
VOLUMES = {"postgres","db-init","signing","mock","client","artifacts","tokens"}
SERVICES = {"bootstrap","db","init","vt04-sim","billing-api","worker","nginx","client"}
DENY = ("build", "ports", "expose", "network_mode", "privileged", "container_name",
        "external_links", "links", "dns", "extra_hosts", "secrets", "configs", "volumes_from",
        "pid", "ipc", "devices", "env_file", "deploy", "provider", "develop", "post_start")


class Invalid(Exception):
    """Only fixed checks are exposed to operators."""


def check(condition, code):
    if not condition:
        raise Invalid(code)


def render(profile):
    check(profile in PROFILES, "UNKNOWN_PROFILE")
    files = ["compose.yaml"]
    if profile != "distributed":
        files.append("compose.standalone.yaml")
    files.extend(["qa/ba01-lab/compose.private.yaml", f"qa/ba01-lab/compose.{profile}.yaml"])
    args = ["docker","compose","--project-name","ba01-check-"+profile,"--profile","tools"]
    for item in files:
        args.extend(["-f",item])
    # Fixed paths, validated profile, no arbitrary Docker/Compose arguments.
    env = {k:v for k,v in os.environ.items() if not k.upper().startswith(("BILLING_","COMPOSE_"))}
    env["COMPOSE_DISABLE_ENV_FILE"]="1"
    data = subprocess.run(args+["config","--format","json"],cwd=ROOT,env=env,
                          stdin=subprocess.DEVNULL,capture_output=True,timeout=60,check=True)
    check(0 < len(data.stdout) <= 256*1024, "CONFIG_SIZE")
    return json.loads(data.stdout)


def budget(service,cpu,gib,cpuset="0-5"):
    check(float(service["cpus"])==cpu and service["cpuset"]==cpuset,"CPU_BUDGET")
    check(int(service["mem_limit"])==int(service["memswap_limit"])==gib*1024**3,"MEMORY_BUDGET")


def health(service, expected):
    probe=service.get("healthcheck")
    check(isinstance(probe,dict) and probe.get("disable",False) is False
          and probe.get("test")==expected, "HEALTH")


def dependencies(service,expected,code="STARTUP"):
    edges=service.get("depends_on",{})
    check(isinstance(edges,dict) and set(edges)==set(expected) and
          all(isinstance(edge,dict) and edge.get("required",True) is True and
              edge.get("condition")==expected[dep] for dep,edge in edges.items()),code)


def verify(profile,model):
    name = "ba01-check-"+profile
    check(profile in PROFILES and model["name"]==name, "PROJECT")
    multi = profile=="distributed"
    minimal = profile=="minimal"
    services = model["services"]
    check(set(services)==SERVICES and not model.get("configs") and not model.get("secrets"), "SERVICE_SET")
    for key,allowed in [("networks",{"lab","ingress"}),("volumes",VOLUMES)]:
        entries = model[key]
        check(set(entries)==allowed or key=="networks" and set(entries)=={"lab"}, "RESOURCE_SET")
        for resource,attrs in entries.items():
            check(attrs["name"]==name+"_"+resource and not attrs.get("external")
                  and not attrs.get("driver_opts"), "SHARED_RESOURCE")
            if key=="networks":
                check(attrs.get("internal") and attrs.get("driver","bridge")=="bridge", "EGRESS")
            else:
                check(attrs.get("driver","local")=="local", "VOLUME_DRIVER")
    for role,s in services.items():
        check(not any(s.get(k) for k in DENY), "UNSAFE_SERVICE")
        scale = int(role!="worker" or multi) * int(not (minimal and role in ("nginx","client")))
        check(s.get("scale",1)==scale, "ROLE_COUNT")
        check(s.get("profiles",[])==(["tools"] if role=="client" else []), "PROFILES")
        check(set(s["networks"])=={"lab"} and not s["networks"]["lab"], "NETWORK")
        image = {"nginx":"nginx:stable-alpine","db":"postgres:15-alpine"}.get(role,"ba01-profile:lab")
        check(s["image"]==image and s.get("pull_policy")=="never", "IMAGE")
        if role not in ("db","nginx","bootstrap"):
            check(s["user"]=="10001:10001" and s.get("read_only") and "ALL" in s["cap_drop"]
                  and not s.get("cap_add") and "no-new-privileges:true" in s["security_opt"], "RUNTIME")
        mounts(role,s["volumes"])
        if role not in ("billing-api","worker"):
            expected = {"POSTGRES_DB":"vt06","POSTGRES_PASSWORD_FILE":"/db-init/root"} if role=="db" else {}
            check(s.get("environment",{})==expected,"FLAGS")
            entry = {"bootstrap":["bootstrap.py"],"init":["run.py","init"],"vt04-sim":["sim.py"]}.get(role)
            if entry:
                check(s["entrypoint"]==["/usr/bin/python3","-IB","/lab/"+entry[0]]+entry[1:],"ENTRY")
            else:
                check(not s.get("entrypoint"),"ENTRY")
            if role!="client":
                check(not s.get("command"),"COMMAND")
    # Pin the existing routing and zero-retry policy. Re-review on any change.
    for file,digest in {
        "delivery.conf":"f88c91dfaa7d7e8a27b46eb70d565827c2065c2024adafd7dc310d729a130dc3",
        "proxy.inc":"db8ff51637426a598e82302e28c602f1a43e8aa016ff9c0b105023e19bae26d3",
    }.items():
        data=(ROOT/"rust"/file).read_bytes().replace(b"\r\n",b"\n")
        check(hashlib.sha256(data).hexdigest()==digest,"PROXY_POLICY")
    api,worker,nginx = (services[k] for k in ("billing-api","worker","nginx"))
    budget(services["db"],2,3)
    budget(services["vt04-sim"],1,1,"6-7")
    budget(services["client"],1,1,"6-7")
    budget(api,4 if minimal else 2 if multi else 3.5,5 if minimal else 2 if multi else 4)
    budget(nginx,0.5,1)
    budget(worker,1.5,2)
    health(services["db"],["CMD-SHELL","pg_isready -h 127.0.0.1 -U vt06 -d vt06"])
    health(services["vt04-sim"],["CMD","/usr/bin/python3","-IB","/lab/check.py","tls"])
    if not minimal:
        health(nginx,["CMD","wget","-q","-O","/dev/null","http://127.0.0.1:8080/health/live"])
    for role in ("bootstrap","client"):
        dependencies(services[role],{})
    for role in ("db","vt04-sim"):
        dependencies(services[role],{"bootstrap":"service_completed_successfully"})
    dependencies(services["init"],{"db":"service_healthy"})
    for service,role in [(api,"api" if multi else "standalone"),(worker,"worker")]:
        check(service["entrypoint"]==["/usr/bin/python3","-IB","/lab/run.py"]
              and service["command"]==[role],"ROLE")
        health(service,["CMD","/usr/bin/python3","-IB","/lab/check.py",role])
        env = {"BILLING_LAB_MMAP":"default"}
        if role!="worker":
            env["BILLING_LAB_PREPARE"]="atomic"
        if role!="api":
            env["BILLING_WORKER_WAKE"]="events"
        if role=="standalone":
            env["BILLING_LAB_WORKER_FAULT"]="off"
        check(service["environment"]==env,"FLAGS")
        dependencies(service,{"db":"service_healthy","vt04-sim":"service_healthy",
                              "init":"service_completed_successfully"})
    dependencies(nginx,{role:"service_healthy" for role in
                        (["billing-api","worker"] if multi else ["billing-api"])},"PROXY")
    check(services["client"]["command"]==["python3","-IB"]+(
          ["-c","raise SystemExit(1)"] if minimal else ["/lab/smoke.py"]), "CLIENT")
    check(services["vt04-sim"]["entrypoint"]==["/usr/bin/python3","-IB","/lab/sim.py"],"SIMULATOR")
    return dict(profile=profile,status="PASS_CONFIG_ONLY",service_cpus=6,service_gib=8,
                dedicated_worker=multi,proxy=not minimal,ports=0,external_access_approved=False)

def mounts(role,entries):
    # Named volumes must be exactly the private volumes of this project.
    lab = {"/lab":"lab"}
    app = {**lab,"/src/migrations":"rust/migrations"}
    shared = {"/store":"artifacts","/tokens":"tokens"}
    expected = {
      "bootstrap":(lab,{**shared,"/db-init":"db-init","/mock":"mock","/exchange":"signing","/client":"client"}),
      "db":({"/docker-entrypoint-initdb.d/10-billing.sql":"lab/init.sql",
             "/lab/baseline.sql":"rust/bootstrap/baseline.sql"},{"/db-init":"db-init","/var/lib/postgresql/data":"postgres"}),
      "init":(app,{**shared,"/exchange":"signing","/client":"client"}),
      "billing-api":(app,{**shared,"/exchange":"signing"}),
      "worker":(app,{**shared,"/exchange":"signing"}),
      "vt04-sim":(lab,{"/mock":"mock"}),
      "client":(lab,{"/client":"client"}),
      "nginx":({"/etc/nginx/nginx.conf":"rust/delivery.conf","/src/proxy.inc":"rust/proxy.inc"},{}),
    }
    binds,volumes=expected[role]
    check(len(entries)==len(binds)+len(volumes) and
          {v["target"] for v in entries}==binds.keys() | volumes.keys(), "MOUNT_SET")
    for v in entries:
        target=v["target"]
        src=v["source"]
        if target in binds:
            path=Path(src)
            check(v["type"]=="bind" and v["read_only"] and path==ROOT/binds[target] and
                  path.resolve(strict=True)==path, "FOREIGN_BIND")
        else:
            readonly=(role,target) in {("db","/db-init"),("client","/client"),
                                       ("worker","/exchange"),("billing-api","/exchange")}
            check(v["type"]=="volume" and src==volumes[target] and
                  v.get("read_only",False)==readonly and not v.get("volume"), "VOLUME")


def gate(profile):
    model=render(profile)
    try:
        return verify(profile,model)
    except (AttributeError,TypeError,KeyError,ValueError,OverflowError):
        raise Invalid("MALFORMED_PROFILE") from None


def main():
    try:
        results=[gate(p) for p in PROFILES]
    except Invalid as e:
        print(json.dumps(dict(status="FAIL",reason=str(e))))
        return 1
    except (subprocess.SubprocessError,OSError,ValueError):
        print(json.dumps(dict(status="FAIL",reason="CONFIG_UNAVAILABLE")))
        return 1
    print(json.dumps(results,sort_keys=True))
    return 0


if __name__=="__main__":
    sys.exit(main())
