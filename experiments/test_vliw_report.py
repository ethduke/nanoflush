import unittest
from vliw_report import START, curves, worker_cost


class CurveTests(unittest.TestCase):
    def test_meter_counts_cache_at_discount_and_prices_per_call(self):
        calls = [dict(input_tokens=10946, input_tokens_details={"cached_tokens": 0}, output_tokens=7)]
        self.assertEqual(worker_cost(calls), .0010981)
        calls.append(dict(input_tokens=270000, input_tokens_details={"cached_tokens": 260000},
                          output_tokens=200))
        self.assertEqual(worker_cost(calls), .0047981)

    def test_equal_cost_and_gaps(self):
        rows = [dict(tier="solo-3", arm="nanoclimb", rep=i, spent_usd=limit)
                for i, limit in enumerate((.01, .02, .03))]
        observations = [dict(tier="solo-3", arm="nanoclimb", rep=rep, cost_usd=t, best_seen=s)
                        for rep, t, s in [(0,.002,24000),(1,.003,17000),(1,.003,13000),
                                         (2,.01,16000),(2,.021,12000)]]
        points = list(curves(rows, observations, "solo-3"))
        self.assertEqual([p["usd"] for p in points], [0, .002, .003, .01])
        self.assertEqual([p["median"] for p in points], [START, START, 24000, 16000])
        self.assertTrue(all(p["n"] == 3 for p in points))

    def test_meter_rejects_inconsistent_usage(self):
        for cached, writes, output in [(9, 2, 3), (-1, 1, 4), (1, -1, 4), (0, 0, -1)]:
            with self.assertRaises(ValueError):
                worker_cost([dict(input_tokens=10, input_tokens_details={
                    "cached_tokens": cached, "cache_write_tokens": writes}, output_tokens=output)])

    def test_long_context_rate_applies_per_request(self):
        def usage(n):
            return dict(input_tokens=n, input_tokens_details={"cached_tokens": 0}, output_tokens=0)
        self.assertEqual(worker_cost([usage(272000), usage(272001)]), .0816002)

    def test_retained_series_counts_only_decisions_within_shared_budget(self):
        rows = [dict(tier="solo-3", arm=arm, rep=1, spent_usd=budget)
                for arm, budget in (("strict", .02), ("advisory", .03))]
        events = [dict(tier="solo-3", arm=arm, rep=1, cost_usd=cost,
                       best_seen=1000, retained=kept)
                  for arm, cost, kept in [("strict", .01, START), ("advisory", .02, 12500),
                                          ("advisory", .03, 11000)]]
        points = list(curves(rows, events, "solo-3", score_key="retained"))
        self.assertEqual(points[-1]["usd"], .02)
        self.assertEqual({p["arm"]: p["median"] for p in points[-2:]},
                         {"strict": START, "advisory": 12500})

    def test_no_valid_candidate_retains_start(self):
        rows = [dict(tier="solo-3", arm="after-review", rep=1, spent_usd=.005)]
        self.assertEqual([p["median"] for p in curves(rows, [], "solo-3")], [START, START])


if __name__ == "__main__":
    unittest.main()
