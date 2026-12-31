"""Offline integrity check for two anonymised BA-01 LAB snapshots. No recovery writes."""
from collections import Counter, defaultdict
import json
from pathlib import Path
import re
import sys

MAX_BYTES = 16 * 1024 * 1024
MAX_JOBS = 4096
MAX_ATTEMPTS = 32768
# FE policy bounds in emission/delivery/mod.rs. journal08 has no per-job LEASE.
SECOND = 1_000_000
PHASES = {"TOKEN", "VALIDATE", "POST", "QUERY"}
FINAL = {"ACCEPTED", "REJECTED"}
IDENTITY = "issuer job ref generation serial cap age_s created_us".split()
JOB = set(IDENTITY + "phase result lease_version post_count query_count acknowledged uncertain due_us lease_end_us".split())
ATTEMPT = set("issuer job phase lease ref owner started_us finished_us next_us result next_phase http_status".split())
CLOSURE = {"result", "finished_us", "next_us", "next_phase", "http_status"}


class Mismatch(Exception):
    """Only constant public codes. Never append file names, raw errors or input values."""


def require(valid, code="INVALID_SNAPSHOT"):
    if not valid:
        raise Mismatch(code)


def _pairs(pairs):
    row = dict(pairs)
    require(len(row) == len(pairs), "DUPLICATE_FIELD")
    return row


def _invalid(_):
    raise Mismatch("INVALID_NUMBER")


def read(path):
    source = Path(path)
    require(source.is_file() and not source.is_symlink(), "INVALID_SOURCE")
    with source.open("rb") as stream:
        raw = stream.read(MAX_BYTES + 1)
    require(0 < len(raw) <= MAX_BYTES, "INPUT_SIZE")
    data = json.loads(raw.decode("utf-8"), object_pairs_hook=_pairs, parse_constant=_invalid)
    require(type(data) is dict)
    return data


def number(x, low=0):
    return type(x) is int and low <= x <= 2**63-1


def digest(s, size):
    return type(s) is str and len(s) == size and re.fullmatch("[a-f0-9]+", s) is not None


def check_job(w, history, at):
    require(set(w) == JOB and w["phase"] in PHASES and w["result"] in FINAL | {"REVIEW", None})
    require(all(number(w[k], 1) for k in ("generation", "serial", "created_us", "due_us")))
    require(all(number(w[k]) for k in ("lease_version", "post_count", "query_count")))
    require(all(isinstance(w[k], str) and re.fullmatch("[1-9][0-9]{0,9}",w[k]) for k in ("age_s","cap")))
    require(all(type(w[k]) is bool for k in ("acknowledged","uncertain")))
    require(w["created_us"] <= at and (w["lease_end_us"] is None or number(w["lease_end_us"],1)))
    require(len(history) == w["lease_version"], "LEASE_GAP")
    previous = w["created_us"]
    next_phase, continuation = "TOKEN", "VALIDATE"
    ack = uncertain = False
    posts = queries = 0
    final = None
    for n, a in enumerate(history, 1):
        p, r = a["phase"], a["result"]
        require(set(a) == ATTEMPT and all(w[k] == a[k] for k in ("issuer","job","ref")), "ATTEMPT_SCOPE")
        require(h(a["owner"]) and number(a["lease"],1) and a["lease"] == n, "LEASE_GAP")
        require(number(a["started_us"],1) and previous <= a["started_us"] <= at, "ATTEMPT_TIME")
        require(p in PHASES and p == next_phase, "PHASE_CHAIN")
        if p == "POST":
            require(not posts and not ack and not uncertain, "RETRANSMISSION")
            posts += 1
        if p == "QUERY":
            continuation = "QUERY"
            queries += 1
        if r is None:
            require(n == len(history) and all(a[k] is None for k in CLOSURE)
                    and w["lease_end_us"] is not None, "OPEN_ATTEMPT")
            # UPDATE acquires the lease before INSERT timestamps the attempt.
            # Do not treat started_us as the exact time of acquisition.
            require(w["due_us"] <= a["started_us"] and
                    (n == 1 or history[-2]["next_us"] == w["due_us"]), "OPEN_DUE")
            earliest = max(previous,w["due_us"])
            require(earliest + 2*SECOND <= w["lease_end_us"] <= a["started_us"] + 300*SECOND,
                    "LEASE_WINDOW")
            continue
        require(type(r) is str and re.fullmatch("[A-Z0-9_]{1,64}",r))
        require(number(a["finished_us"],1) and a["started_us"] <= a["finished_us"] <= at, "ATTEMPT_TIME")
        http = a["http_status"]
        require(http is None or (number(http,100) and http < 600))
        nxt = a["next_phase"]
        require(nxt is None or nxt in PHASES)
        if r == "ACKNOWLEDGED":
            require(p == "POST" and http == 202 and nxt == "QUERY", "ACK_MISMATCH")
            ack = True
        elif p == "POST":
            # A reserved write without a confirmed receipt is not proof of non-delivery.
            require(nxt in ("QUERY",None) and r.startswith("ERROR_"), "UNCERTAIN_POST")
            uncertain = nxt == "QUERY"
        elif r in FINAL:
            require(p == "QUERY" and http == 200 and nxt is None and n == len(history), "FINAL_MISMATCH")
            final = r
        elif r == "PROCESSING":
            require(p == "QUERY" and http == 200 and nxt == "QUERY", "QUERY_MISMATCH")
        elif r == "AUTHENTICATED":
            require(p == "TOKEN" and http == 200 and nxt == continuation, "TOKEN_MISMATCH")
        elif r == "VALIDATED":
            require(p == "VALIDATE" and http in (400,404) and nxt == "POST", "VALIDATION_MISMATCH")
        else:
            # Deliberately narrow: do not assume an unrecognised positive outcome.
            require(r.startswith("ERROR_") and (nxt in (None,p,"TOKEN") or
                    (p=="VALIDATE" and r=="ERROR_EXISTING_DOCUMENT" and http==200 and nxt=="QUERY")),
                    "UNSUPPORTED_TRANSITION")
        if posts:
            require(nxt in ("TOKEN","QUERY",None), "RETURN_TO_SEND")
        if nxt is not None:
            require(number(a["next_us"],1), "MISSING_DUE")
            require(a["next_us"] >= a["started_us"], "BACKDATED_DUE")
            previous = max(a["finished_us"],a["next_us"])
            next_phase = nxt
        else:
            require(n == len(history) and a["next_us"] is None, "AFTER_FINAL")
            require(final or w["result"]=="REVIEW", "MISSING_FINAL")
    require(w["post_count"] == posts and w["query_count"] == queries,"ATTEMPT_COUNTS")
    require(w["acknowledged"] == ack, "ACK_MISMATCH")
    require(w["uncertain"] == (uncertain and final is None), "UNCERTAINTY_MISMATCH")
    require(w["phase"] == next_phase, "CURSOR_PHASE")
    if not history or history[-1]["result"] is not None:
        require(w["lease_end_us"] is None, "ORPHAN_LEASE")
    if final:
        require(w["result"] == final, "FINAL_MISMATCH")
    elif history and history[-1]["result"] and history[-1]["next_phase"] is None:
        require(w["result"] == "REVIEW", "MISSING_REVIEW")
    else:
        # Age review can close a local cursor without reserving an attempt.
        # REVIEW never receives credit as a completed fiscal operation.
        age_review = (w["result"]=="REVIEW" and w["lease_end_us"] is None
                      and at >= w["created_us"] + int(w["age_s"])*SECOND)
        require(w["result"] is None or age_review, "EARLY_FINAL")
        if history and history[-1]["result"]:
            require(w["due_us"] == history[-1]["next_us"], "CURSOR_DUE")
    return final is None and (uncertain or (posts and not ack))


def h(value):
    return digest(value, 16)


def snapshot(data, hashes):
    data = data.get("ledger",data)
    require(set(data) == {"at_us","n","attempts","work","journal"} and number(data["at_us"],1))
    require(number(data["n"]) and data["n"] <= MAX_JOBS and
            number(data["attempts"]) and data["attempts"] <= MAX_ATTEMPTS, "COUNT_LIMIT")
    work = [] if data["work"] is None else data["work"]
    journal = [] if data["journal"] is None else data["journal"]
    require(type(work) is list and type(journal) is list and
            len(work)==data["n"] and len(journal)==data["attempts"], "INVENTORY")
    by_job = {}
    refs,series = set(),set()
    attempts = defaultdict(list)
    for w in work:
        require(h(w["job"]) and h(w["issuer"]) and digest(w["ref"],12))
        serial = (w["issuer"],w["serial"])
        require(w["job"] not in by_job and w["ref"] not in refs and serial not in series, "IDENTITY_COLLISION")
        refs.add(w["ref"])
        series.add(serial)
        by_job[w["job"]] = w
    for a in journal:
        require(a["job"] in by_job, "ORPHAN_ATTEMPT")
        attempts[a["job"]].append(a)
    uncertain = 0
    for job,w in by_job.items():
        uncertain += check_job(w,attempts[job],data["at_us"])
    records = hashes.get("records",hashes)
    require(type(records) is dict and len(records)<=MAX_JOBS and records.keys()<=refs, "UNKNOWN_REFERENCE")
    seen = set()
    for ref,pair in records.items():
        require(type(pair) is list and len(pair)==2 and all(digest(v,64) for v in pair), "HASH_FORMAT")
        require(not any(v in seen for v in pair) and pair[0]!=pair[1], "HASH_COLLISION")
        seen.update(pair)
    gaps = sum(w["result"] in FINAL and w["ref"] not in records for w in work)
    return data["at_us"],by_job,attempts,records,uncertain,gaps


def compare(before, after, old_hashes, new_hashes, *, allow_new=False):
    t0,old,left,prior,_,missing = snapshot(before, old_hashes)
    t1,new,right,current,uncertain,gaps = snapshot(after, new_hashes)
    require(t0<t1,"SNAPSHOT_TIME")
    require(old.keys()<=new.keys(),"JOB_DISAPPEARED")
    require(allow_new or old.keys()==new.keys(),"NEW_JOB")
    require(all(new[k]["created_us"]>=t0 for k in new.keys()-old.keys()),"BACKDATED_JOB")
    require(all(current.get(ref)==pair for ref,pair in prior.items()),"XML_CHANGED")
    resumed = fresh = 0
    for job,w in old.items():
        v=new[job]
        require(all(w[k]==v[k] for k in IDENTITY),"JOB_BINDING")
        require(not w["acknowledged"] or v["acknowledged"], "ACK_REGRESSION")
        if w["result"] is not None:
            require(v==w, "FINAL_CHANGED")
        a,b = left[job],right[job]
        require(len(b)>=len(a), "ATTEMPT_DISAPPEARED")
        require(a!=b or w==v or (w["result"] is None and dict(w,result="REVIEW")==v),
                "CURSOR_CHANGED_WITHOUT_ATTEMPT")
        for x,y in zip(a,b):
            if x["result"] is None:
                require(all(x[k]==y[k] for k in ATTEMPT-CLOSURE), "OPEN_CHANGED")
                require(y["finished_us"] is None or y["finished_us"]>=t0,"BACKDATED_CLOSE")
                if y["result"]=="ERROR_LEASE_EXPIRED":
                    require(y["finished_us"]>=w["lease_end_us"],"PREMATURE_EXPIRY")
            else:
                require(x==y, "JOURNAL_CHANGED")
        extra=b[len(a):]
        require(all(x["started_us"]>=t0 for x in extra), "BACKDATED_ATTEMPT")
        if extra and w["result"] is None and w["lease_end_us"] is None:
            require(extra[0]["started_us"]>=max(t0,w["due_us"]), "PREMATURE_RESERVATION")
        if w["post_count"] or w["acknowledged"] or w["uncertain"]:
            require(all(x["phase"]!="POST" for x in extra), "RETRANSMISSION")
        resumed += sum(x["phase"]=="QUERY" for x in extra)
        fresh += len(extra)
    states=Counter(w["result"] or "PENDING" for w in new.values())
    # The lease can expire after its UPDATE but before the INSERT. Without
    # a positive interval at INSERT the order of these events is unproven.
    unproven = any(w["lease_end_us"] is not None and w["lease_end_us"] <= left[job][-1]["started_us"]
                   for job,w in old.items())
    hold=states["PENDING"] or states["REVIEW"] or missing or gaps or not old or unproven
    return dict(status="INCONCLUSIVE" if hold else "PASS", before=len(old), after=len(new),
                added_jobs=len(new)-len(old),continued_attempts=fresh,continued_queries=resumed,
                states=dict(states),uncertain=uncertain,unchanged_xml_pairs=len(prior),
                missing_pairs=missing+gaps,retransmission_authorized=False)


def main(args):
    try:
        allow=args[:1]==["--allow-new"]
        args=args[int(allow):]
        require(len(args)==4,"EXPECTED_BEFORE_AFTER_HASHES_BEFORE_HASHES_AFTER")
        result=compare(*(read(f) for f in args),allow_new=allow)
    except Mismatch as err:
        result=dict(status="FAIL",reason=str(err),retransmission_authorized=False)
    except (OSError,ValueError,TypeError,KeyError,IndexError,RecursionError,AttributeError,OverflowError):
        result=dict(status="FAIL",reason="INVALID_INPUT",retransmission_authorized=False)
    print(json.dumps(result,sort_keys=True))
    return {"PASS":0,"FAIL":1,"INCONCLUSIVE":2}[result["status"]]


if __name__=="__main__":
    sys.exit(main(sys.argv[1:]))
