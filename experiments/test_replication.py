import unittest

from replication import ARMS, analyze, holm, sign_test


class ReplicationTests(unittest.TestCase):
    def test_exact_sign_test(self):
        self.assertEqual(sign_test(0, 0), 1)
        self.assertEqual(sign_test(5, 5), 1)
        self.assertEqual(sign_test(8, 2), 112 / 1024)
        self.assertEqual(sign_test(1, 9), 22 / 1024)
        self.assertEqual(sign_test(10, 0), 2 / 1024)
        self.assertEqual(holm([.04, .01]), [.04, .02])
        self.assertEqual(holm([.025, .03]), [.05, .05])

    def setUp(self):
        self.rows, self.steps = [], []
        for arm, scores in zip(ARMS, ([100, 200, 300], [200, 200, 200], [100, 150, 220])):
            for i, score in enumerate(scores, 1):
                base = dict(tier="solo-3", arm=arm, rep=i)
                total = .03 if arm != ARMS[-1] else .06
                self.rows.append(dict(**base, final_score=score, both_suites=score, legs=3, spent_usd=total))
                for leg in range(1, 4):
                    saved = score if leg == 3 else 147734
                    self.steps.append(dict(**base, leg=leg, retained=saved, both_suites=saved,
                                           cost_usd=total * leg / 3))

    def test_match_by_group_not_position(self):
        dist, stats, matched = analyze(self.rows[::-1], self.steps, 3)
        self.assertEqual(stats[0]["rc1_wins"], 2)
        self.assertEqual(stats[0]["ties"], 1)
        self.assertEqual(stats[0]["median_reduction_pct"], 25)
        self.assertEqual(stats[0]["sign_p"], .5)
        self.assertEqual(dist[2]["outright_wins"], 1)
        self.assertEqual(dist[2]["q1"], 125)
        self.assertEqual(dist[-1]["median"], 147734)
        self.assertEqual(sum(r["completed_sessions"] for r in matched), 21)

    def test_no_missing_or_duplicate_rows(self):
        for rows, steps in [(self.rows[:-1], self.steps), (self.rows, self.steps[:-1]),
                            (self.rows, self.steps[:-1] + self.steps[:1])]:
            with self.assertRaises(ValueError):
                analyze(rows, steps, 3)


class SeedRecoveryTests(unittest.TestCase):
    def test_exact_listing_with_indentation_change(self):
        import json
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from vliw_verify import logged_seed
        with TemporaryDirectory() as tmp:
            state = Path(tmp)
            (state / "logs").mkdir()
            prefix = b"#" + bytes(range(65, 91)) * 7 + b"\n"
            suffix = b"#" + bytes(range(97, 123)) * 10 + b"\n"
            old = prefix + b"    store()\n" + suffix
            new = prefix + b"  store()\n" + suffix
            def log(data):
                item = {"type": "tool.result", "payload": {"structured_result": {"output": data.decode()}}}
                (state / "logs/leg-0003.jsonl").write_text(json.dumps(item) + "\n")
            log(new + new)
            self.assertIsNone(logged_seed(state, 2, old))
            log(new.replace(b"store()", b"load()"))
            self.assertIsNone(logged_seed(state, 2, old))
            log(new.replace(b"store()", b"store( )"))
            self.assertIsNone(logged_seed(state, 2, old))
            log(b"notes\n" + new + b"diff\n")
            self.assertEqual(logged_seed(state, 2, old), new)
