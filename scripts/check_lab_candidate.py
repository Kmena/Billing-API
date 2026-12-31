"""Read-only BA-01 package validation. No service launch, network, mounts or SQL."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

if __package__:
    from .check_lab_profiles import ROOT, PROFILES, Invalid, check, render, verify
else:
    from check_lab_profiles import ROOT, PROFILES, Invalid, check, render, verify

LAB = ROOT/"qa"/"ba01-lab"
SQL = "0708_association_grants.sql"
SHA = "d80fd5946c75630a90e2888f7761e20bdad093ece3c44d6d753a86790c7105498fd19b070606d49feab35e8fd30444ee"
TAG = "ba01-candidate:lab"


def migrations():
    base = sorted((ROOT/"rust/migrations").glob("*.sql"))
    check([p.name[:4] for p in base]==["0401","0402","0403","0601"]+
          [f"070{n}" for n in range(1,8)],"BASE_MIGRATIONS")
    files = base+[LAB/"migrations"/SQL]
    check(all(p.is_file() and p.resolve()==p for p in files),"MIGRATION_PATH")
    result = {p.name:hashlib.sha384(p.read_bytes()).hexdigest() for p in files}
    check(result[SQL]==SHA,"LAB_MIGRATION_HASH")
    return result


def sources():
    context = (ROOT/".dockerignore").read_text(encoding="utf-8").splitlines()
    exact = "!qa/ba01-lab/migrations/"+SQL
    check([s for s in context if s.startswith("!qa")]==[exact] and
          all(s==exact or s.startswith("!rust/") for s in context if s.startswith("!")),
          "CONTEXT_SCOPE")
    check(all(s in context for s in ("**","**/.env*","**/*.pem","**/*.p12","**/*.key","**/*.sealed")),
          "CONTEXT_EXCLUSIONS")
    dockerfile=(ROOT/"Dockerfile").read_text(encoding="utf-8")
    base,sep,tail=dockerfile.partition("FROM source AS lab-multi-build\n")
    multi,end,qa=tail.partition("FROM source AS qa\n")
    check(sep and end and "--features lab " in base and
          "FROM toolchain AS lab\n" in base and "--features lab-multi --bin billing " in multi
          and ("COPY "+exact[1:]+" /src/migrations/") in multi and SHA in multi and
          "COPY qa/" not in base+qa and "FROM " not in qa,"STAGE_ISOLATION")
    check('lab-multi = ["lab"]' in (ROOT/"rust/Cargo.toml").read_text(),"LAB_FEATURE")
    for path in ("bootstrap.py","check.py","run.py","sim.py","scope_sim.py"):
        src=ROOT/"lab"/path
        check(src.is_file() and src.resolve()==src,"LAB_SCRIPT")
        compile(src.read_bytes(),path,"exec")
    return migrations()


def model():
    args=["docker","compose","--project-name","ba01-candidate","--profile","tools"]
    for file in ("compose.yaml","qa/ba01-lab/compose.private.yaml",
                 "qa/ba01-lab/compose.distributed.yaml","qa/ba01-lab/compose.multi.yaml"):
        args.extend(["-f",file])
    env={k:v for k,v in os.environ.items() if not k.upper().startswith(("BILLING_","COMPOSE_"))}
    env["COMPOSE_DISABLE_ENV_FILE"]="1"
    return json.loads(subprocess.run(args+["config","--format","json"],cwd=ROOT,env=env,
        check=True,capture_output=True,stdin=subprocess.DEVNULL,timeout=90).stdout)


def candidate(m,distributed):
    # Compare against the already validated role topology, not just service names.
    project="ba01-candidate"
    check(m["name"]==project and m["services"].keys()==distributed["services"].keys(),"PROJECT")
    for key in ("volumes","networks"):
        check(m[key].keys()==distributed[key].keys(),"RESOURCE_SET")
        for label,attrs in m[key].items():
            check(attrs==dict(distributed[key][label],name=project+"_"+label),"PRIVATE_RESOURCES")
    for role,s in m["services"].items():
        old=distributed["services"][role]
        expected=old.copy()
        if role not in ("nginx","db"):
            expected["image"]=TAG
        if role in ("billing-api","worker","vt04-sim"):
            expected["environment"]=dict(old.get("environment",{}),BILLING_LAB_SCOPE="ba01-scope")
        if role in ("billing-api","worker"):
            expected["volumes"]=[v for v in old["volumes"] if v["target"]!="/src/migrations"]
        if role=="bootstrap":
            expected["cap_add"]=["DAC_OVERRIDE"]
            expected["volumes"]=[dict(v,read_only=True) for v in old["volumes"]]
            expected["entrypoint"]=["/bin/sh","-ec",
                "test -s /exchange/ready && test -d /exchange/issuers && test -d /mock/issuers && "
                "test -d /client/actors && exec /usr/bin/python3 -IB /lab/bootstrap.py"]
        if role=="db":
            expected["entrypoint"]=["/bin/sh","-ec",
                "test -s /var/lib/postgresql/data/PG_VERSION && exec /usr/local/bin/docker-entrypoint.sh postgres"]
        if role=="init":
            expected["entrypoint"]=["/bin/sh","-ec",
                "test -s /exchange/ready && test -s /exchange/app.json && test -d /exchange/issuers && test -d /client/actors"]
            expected["volumes"]=[dict(v,read_only=True) for v in old["volumes"]
                                 if v["target"] in ("/exchange","/client")]
        if role=="client":
            expected.pop("volumes",None)
            expected.update(scale=0,command=["python3","-IB","-c","raise SystemExit(1)"])
        check(s==expected,"CONTRACT_"+role.upper())


# The image probe checks bytes and linkage. It never runs the fiscal executable.
PROBE=r"""
from pathlib import Path
import os,hashlib,subprocess,json
import xmlsec,cryptography,lxml,xmlschema,elementpath
assert os.getuid()==10001 and xmlschema.__version__=="4.3.2" and elementpath.__version__=="5.1.4"
base=Path("/usr/local/bin")
binary=base/"billing"
assert binary.is_file() and os.access(binary,os.X_OK)
assert all((base/name).is_symlink() and (base/name).resolve()==binary for name in ("billing-read","billing-worker"))
assert all(not (base/name).exists() for name in ("lab_m2m","vt04_seed"))
assert not any(Path(p).exists() for p in ("/exchange","/client","/mock","/tokens","/store","/src/examples"))
assert Path("/opt/billing/Verify.class").is_file()
assert b"not found" not in subprocess.check_output(["ldd",str(binary)])
data=binary.read_bytes()
assert all(word in data for word in (b"vt04-sim:8443/recepcion/v1/recepcion",
    b"vt04-sim:8443/auth/",b"BILLING_LAB_LOCAL_SLOTS",b"billing_lab_grants"))
# The pre-existing NC readiness check contains a sandbox base URL.
# Check the actual transport paths built by build.rs, not that config value.
assert all(word not in data for word in (b"api-sandbox.comprobanteselectronicos.go.cr/recepcion/v1/recepcion",
    b"idp.comprobanteselectronicos.go.cr",b"api.comprobanteselectronicos.go.cr"))
print(json.dumps(dict(sha256=hashlib.sha256(data).hexdigest(),
    migrations={p.name:hashlib.sha384(p.read_bytes()).hexdigest() for p in Path("/src/migrations").glob("*.sql")})))
"""


def inspect(ref,expected):
    check(ref==TAG or re.fullmatch(r"sha256:[a-f0-9]{64}",ref),"IMAGE_REF")
    info=json.loads(subprocess.run(["docker","image","inspect",ref],capture_output=True,timeout=60,check=True).stdout)[0]
    cfg=info["Config"]
    check(cfg["User"]=="10001:10001" and cfg["Cmd"]==["billing"]
          and cfg["Labels"]["io.qubix.billing.lab-features"]=="lab-multi"
          and cfg["Labels"]["io.qubix.billing.lab-profile"]=="release","LAB_IMAGE")
    probe=json.loads(subprocess.run(["docker","run","--rm","--pull","never","--network","none",
        "--read-only","--cap-drop","ALL","--security-opt","no-new-privileges","--ulimit","core=0:0",
        "--entrypoint","/usr/bin/python3","-i",info["Id"],"-IB","-"],
        input=PROBE.encode(),capture_output=True,timeout=240,check=True).stdout)
    check(probe["migrations"]==expected,"IMAGE_SQL")
    return {"image":info["Id"],"binary":probe["sha256"]}


def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("--config",action="store_true")
    parser.add_argument("--image")
    args=parser.parse_args()
    try:
        hashes=sources()
        output={"sources":"PASS","migrations":len(hashes)}
        if args.config:
            for profile in PROFILES:
                normalized=render(profile)
                output[profile]=verify(profile,normalized)["status"]
                if profile=="distributed":
                    candidate(model(),normalized)
                    output["candidate"]="PASS_CONFIG_ONLY"
        if args.image:
            output.update(inspect(args.image,hashes))
        print(json.dumps(output,sort_keys=True))
        return 0
    except Invalid as err:
        print(str(err))
    except (OSError,ValueError,KeyError,TypeError,SyntaxError,subprocess.SubprocessError):
        print("CANDIDATE_CHECK_FAILED")
    return 1


if __name__=="__main__":
    sys.exit(main())
