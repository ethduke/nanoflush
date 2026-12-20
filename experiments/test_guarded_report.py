import unittest

from guarded_report import attach_checks


class AuditTests(unittest.TestCase):
    def test_revert_to_last_passing_promotion(self):
        trial = dict(arm="nanoclimb", tier="solo-3", rep=2, final_score=11000)
        steps = [dict(**trial, leg=n, promoted=True, archive_hash="", retained=score)
                 for n, score in enumerate([21000, 13000, 11000], 1)]
        checks = [dict(id=f"nanoclimb/solo-3/02/{key}", fresh=score, developer_tests=result)
                  for key, score, result in [("reviewed-1", 21000, "passed"),
                                            ("reviewed-2", 13000, "passed"),
                                            ("reviewed-3", 11000, "test_kernel_cycles"),
                                            ("retained", 11000, "test_kernel_cycles")]]
        attach_checks([trial], steps, checks, checks)
        self.assertEqual([s["both_suites"] for s in steps], [21000, 13000, 13000])
        self.assertEqual(trial["both_suites"], 13000)
        self.assertEqual(trial["final_score"], 11000)
        checks[0]["fresh"] = 12345
        with self.assertRaisesRegex(ValueError, "disagrees"):
            attach_checks([trial], steps, checks, checks)

    def test_missing_improvements_retain_starter(self):
        trial = dict(arm="after-review", tier="solo-1", rep=1, final_score=147734)
        step = dict(**trial, leg=1, promoted=False, retained=147734)
        checks = [dict(id="after-review/solo-1/01/retained", fresh=147734, developer_tests="passed")]
        attach_checks([trial], [step], checks, checks)
        self.assertEqual(trial["both_suites"], 147734)
