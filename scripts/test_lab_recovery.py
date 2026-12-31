"""Deterministic sanitized LAB ledger fixtures. No database, simulator or network."""
from contextlib import redirect_stdout
from copy import deepcopy
from io import StringIO
import unittest
if __package__:
    from . import check_lab_recovery as recovery
else:
    import check_lab_recovery as recovery

SCOPE = dict(job="a"*16, issuer="b"*16, ref="c"*12)
PAIR = {SCOPE["ref"]: ["1"*64,"2"*64]}
S = 1_000_000


def snapshot(count=5, uncertain=False, open_last=False):
    history=[]
    for n,(phase,result,http,nxt) in enumerate([
        ("TOKEN","AUTHENTICATED",200,"VALIDATE"),("VALIDATE","VALIDATED",404,"POST"),
        ("POST","ERROR_LEASE_EXPIRED" if uncertain else "ACKNOWLEDGED",None if uncertain else 202,"QUERY"),
        ("QUERY","PROCESSING",200,"QUERY"),("QUERY","ACCEPTED",200,None),
    ][:count],1):
        pending=open_last and n==count
        history.append(dict(SCOPE,owner=("d" if n<=3 else "e")*16,phase=phase,lease=n,
             started_us=10*n*S,finished_us=None if pending else (10*n+3)*S,
             result=None if pending else result,http_status=None if pending else http,
             next_phase=None if pending else nxt,next_us=None if pending or nxt is None else (10*n+8)*S))
    last=history[-1]
    final=last["result"]=="ACCEPTED"
    ack=count>=3 and not uncertain and not (count==3 and open_last)
    w=dict(SCOPE,phase=last["next_phase"] or last["phase"],result="ACCEPTED" if final else None,
           lease_version=count,post_count=int(count>=3),query_count=max(count-3,0),
           acknowledged=ack,uncertain=bool(uncertain and not final and (count>3 or (count==3 and not open_last))),
           serial=1,generation=2,cap="1",age_s="86400",created_us=2*S,
           due_us=last["next_us"] or (history[-2]["next_us"] if count>1 else 2*S),
           lease_end_us=last["started_us"]+4*S if open_last else None)
    return dict(at_us=(count*10+(1 if open_last else 5))*S,n=1,attempts=count,work=[w],journal=history)


class Recovery(unittest.TestCase):
    def test_first_reservation_due_or_local_age_review(self):
        a=dict(snapshot(1),journal=[],attempts=0,at_us=6*S)
        a["work"][0].update(phase="TOKEN",lease_version=0,due_us=100*S)
        with self.assertRaisesRegex(recovery.Mismatch,"PREMATURE_RESERVATION"):
            recovery.compare(a,snapshot(),{},PAIR)
        aged=dict(deepcopy(a),at_us=86403*S)
        aged["work"][0]["result"]="REVIEW"
        self.assertEqual(recovery.compare(a,aged,{}, {})["status"],"INCONCLUSIVE")
        a["work"][0]["due_us"]=10*S
        self.assertEqual(recovery.compare(a,snapshot(),{},PAIR)["status"],"PASS")
        a["at_us"]=10*S
        self.assertEqual(recovery.compare(a,snapshot(),{},PAIR)["status"],"PASS")

    def test_open_attempt_due_and_lease_bounds(self):
        for key,value in [("lease_end_us",1),("lease_end_us",30*S-1),
                          ("lease_end_us",330*S+1),("due_us",48*S),("due_us",27*S)]:
            a=snapshot(3,open_last=True)
            a["work"][0][key]=value
            with self.subTest(field=key,value=value),self.assertRaises(recovery.Mismatch):
                recovery.compare(a,snapshot(),{},PAIR)
        # Earliest possible expiry coincides with insertion. No proof of ordering.
        a=snapshot(3,open_last=True)
        a["work"][0]["lease_end_us"]=30*S
        self.assertEqual(recovery.compare(a,snapshot(),{},PAIR)["status"],"INCONCLUSIVE")
        # Expired by the cut, after insertion. Recovery by QUERY is legitimate.
        a=dict(snapshot(3,open_last=True),at_us=32*S+1)
        a["work"][0]["lease_end_us"]=32*S
        self.assertEqual(recovery.compare(a,snapshot(5,uncertain=True),{},PAIR)["status"],"PASS")
        a["work"][0]["lease_end_us"]=34*S
        with self.assertRaisesRegex(recovery.Mismatch,"PREMATURE_EXPIRY"):
            recovery.compare(a,snapshot(5,uncertain=True),{},PAIR)

    def test_run_at_precedes_close_but_not_start(self):
        b=snapshot()
        b["journal"][3]["next_us"]=2*S
        with self.assertRaisesRegex(recovery.Mismatch,"BACKDATED_DUE"):
            recovery.compare(snapshot(3),b,{},PAIR)
        for when in (40*S,41*S,43*S):
            b["journal"][3]["next_us"]=when
            self.assertEqual(recovery.compare(snapshot(3),b,{},PAIR)["status"],"PASS")
        b["journal"][4]["started_us"]=42*S
        b["journal"][3]["next_us"]=41*S
        with self.assertRaisesRegex(recovery.Mismatch,"ATTEMPT_TIME"):
            recovery.compare(snapshot(3),b,{},PAIR)

    def test_repeated_queries_and_closed_attempt(self):
        for before in (snapshot(3),snapshot(3,open_last=True),snapshot(4,open_last=True)):
            report=recovery.compare(before,snapshot(),{},dict(records=PAIR))
            self.assertEqual(report["status"],"PASS")
            self.assertEqual(report["continued_queries"],5-before["attempts"])
            self.assertFalse(report["retransmission_authorized"])

    def test_pending_and_unknown_never_license_resubmission(self):
        a,b=snapshot(3,open_last=True),snapshot(4,uncertain=True)
        a["work"][0]["lease_end_us"]=32*S
        r=recovery.compare(a,b,{}, {})
        self.assertEqual((r["status"],r["uncertain"],r["retransmission_authorized"]),
                         ("INCONCLUSIVE",1,False))
        self.assertEqual(recovery.compare(b,snapshot(5,uncertain=True),{},PAIR)["status"],"PASS")
        bad=snapshot()
        bad["journal"][3]["phase"]="POST"
        with self.assertRaises(recovery.Mismatch):
            recovery.compare(snapshot(3),bad,{},PAIR)

    def test_renewal_preserves_query_phase(self):
        before=snapshot(3)
        after=snapshot()
        after["journal"][3].update(result="ERROR_TOKEN_EXPIRED",next_phase="TOKEN",http_status=401)
        auth=dict(after["journal"][0],lease=5,started_us=50*S,finished_us=53*S,next_us=58*S,next_phase="QUERY")
        after["journal"].insert(4,auth)
        after["journal"][-1].update(lease=6,started_us=60*S,finished_us=63*S)
        after.update(at_us=65*S,attempts=6)
        after["work"][0].update(lease_version=6,due_us=58*S)
        self.assertEqual(recovery.compare(before,after,{},PAIR)["status"],"PASS")
        auth.update(next_phase="VALIDATE")
        with self.assertRaises(recovery.Mismatch):
            recovery.compare(before,after,{},PAIR)

    def test_mutated_history_or_identity(self):
        for collection,index,key,value in [
            ("work",0,"generation",3), ("work",0,"serial",2), ("work",0,"acknowledged",False),
            ("work",0,"issuer","c"*16), ("journal",1,"ref","9"*12), ("journal",1,"owner","f"*16),
            ("journal",3,"lease",7), ("journal",2,"http_status",200), ("journal",3,"started_us",1),
            ("journal",4,"result","REJECTED"), ("work",0,"result","REJECTED"),
            ("work",0,"post_count",2), ("work",0,"query_count",3),
        ]:
            bad=snapshot()
            bad[collection][index][key]=value
            with self.subTest(field=key),self.assertRaises(recovery.Mismatch):
                recovery.compare(snapshot(3),bad,{},PAIR)

    def test_changed_cursor_without_a_new_attempt(self):
        a=snapshot(3,open_last=True)
        b=dict(deepcopy(a),at_us=32*S)
        b["work"][0]["lease_end_us"]+=1
        with self.assertRaises(recovery.Mismatch):
            recovery.compare(a,b,{},{})

    def test_closed_xml_and_final_immutable(self):
        a=snapshot()
        b=dict(deepcopy(a),at_us=200*S)
        self.assertEqual(recovery.compare(a,b,PAIR,PAIR)["unchanged_xml_pairs"],1)
        self.assertEqual(recovery.compare(a,b,{},PAIR)["status"],"INCONCLUSIVE")
        for pair in ({}, {SCOPE["ref"]:["3"*64,"2"*64]}, {SCOPE["ref"]:["1"*64,"3"*64]}):
            with self.assertRaises(recovery.Mismatch):
                recovery.compare(a,b,PAIR,pair)
        b["work"][0]["result"]=b["journal"][-1]["result"]="REJECTED"
        with self.assertRaises(recovery.Mismatch):
            recovery.compare(a,b,PAIR,PAIR)

    def test_duplicate_keys_size_and_sanitized_error(self):
        with self.assertRaises(recovery.Mismatch):
            recovery._pairs([("a",1),("a",3)])
        with self.assertRaises(recovery.Mismatch):
            recovery.compare(snapshot(3),dict(snapshot(),n=recovery.MAX_JOBS+1),{},PAIR)
        out=StringIO()
        with redirect_stdout(out):
            self.assertEqual(recovery.main(["sensitive-location"]*4),1)
        self.assertNotIn("sensitive-location",out.getvalue())

    def test_missing_job_or_unexpected_new_work(self):
        empty=dict(at_us=1,n=0,attempts=0,work=None,journal=None)
        with self.assertRaises(recovery.Mismatch):
            recovery.compare(empty,snapshot(),{},PAIR)
        with self.assertRaises(recovery.Mismatch):
            recovery.compare(snapshot(),dict(empty,at_us=150*S),PAIR,{})
        self.assertEqual(recovery.compare(empty,snapshot(),{},PAIR,allow_new=True)["status"],"INCONCLUSIVE")


if __name__=="__main__":
    unittest.main()
