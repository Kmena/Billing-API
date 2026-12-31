"""Offline checks of the actual LAB ORDER BY on synthetic candidate fields.

SQLite evaluates only the ordering fragment. PostgreSQL still owns scheduling,
eligibility, permissions and durable leases in the integration exercises.
"""
from pathlib import Path
import sqlite3
import unittest

RANK = Path(__file__).resolve().parents[1]/"rust/src/emission/delivery/worker/rank.sql"
ORDER = "ORDER BY " + RANK.read_text(encoding="utf-8").rsplit("ORDER BY ",1)[1]


class LiveRank(unittest.TestCase):
    def setUp(self):
        self.db=sqlite3.connect(":memory:")
        self.addCleanup(self.db.close)
        self.db.create_function("greatest",2,max)
        self.db.executescript("""
            CREATE TABLE offers(tenant,company_id,id,wake_ms,recovery,last_turn,app_turn,due);
            CREATE TABLE deferred(company_id PRIMARY KEY);
        """)
        # Three issuers share tenant 1, a single issuer belongs to tenant 2.
        self.db.executemany("INSERT INTO offers VALUES (?,?,?,0,0,NULL,NULL,0)",
                            [(1,1,11),(1,2,21),(1,3,31),(2,4,41)])

    def first(self):
        row=self.db.execute(
            "SELECT company_id FROM offers WHERE company_id NOT IN "
            "(SELECT company_id FROM deferred) "+ORDER).fetchone()
        return row[0] if row else None

    def test_deferral_does_not_buy_or_block_a_turn(self):
        self.assertEqual(self.first(),1)
        self.db.execute("INSERT INTO deferred VALUES (1)")
        confirmed=[]
        for now in range(1,7):
            issuer=self.first()
            confirmed.append(issuer)
            self.db.execute("UPDATE offers SET last_turn=? WHERE company_id=?",(now,issuer))
        self.assertEqual(confirmed,[2,3,4,2,3,4])
        self.db.execute("DELETE FROM offers WHERE company_id<>1")
        self.assertIsNone(self.first())
        self.db.execute("DELETE FROM deferred")
        self.assertEqual(self.first(),1)

    def test_precedence_is_not_a_frozen_cohort(self):
        # Document the limit under churn. This is not a fairness gate.
        self.db.execute("UPDATE offers SET last_turn=1")
        self.db.execute("INSERT INTO offers VALUES (1,5,51,0,0,NULL,NULL,0)")
        self.assertEqual(self.first(),5)
        self.db.execute("UPDATE offers SET recovery=1 WHERE company_id=4")
        self.assertEqual(self.first(),4)
        self.db.execute("UPDATE offers SET wake_ms=250 WHERE company_id=4")
        self.assertEqual(self.first(),5)


if __name__=="__main__":
    unittest.main()
