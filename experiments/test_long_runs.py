import json
from statistics import median
import io
import unittest
from contextlib import redirect_stdout

from long_runs import REPORT, halves, replay, results, run, summarize


class LongRuns(unittest.TestCase):
    def test_siblings_share_parent_and_first_tie_wins(self):
        parents = []

        def step(parent, number):
            parents.append(parent.session)
            return parent.cycles - (number % 2)

        self.assertEqual(run(100, "rc2-fork", step), [99, 98, 97, 96])
        self.assertEqual(parents, [0] * 4 + [1] * 4 + [5] * 4 + [9] * 4)

    def test_sequential_advances_even_on_ties(self):
        parents = []

        def step(parent, number):
            parents.append(parent.session)
            return parent.cycles

        run(100, "rc2", step)
        self.assertEqual(parents, list(range(16)))

    def test_restart_resets_parent_and_protects_best(self):
        parents = []

        def step(parent, number):
            parents.append(parent.session)
            return 70 if number <= 8 else 90

        self.assertEqual(run(100, "independent", step), [70] * 16)
        self.assertEqual(parents, list(range(8)) + [0] + list(range(9, 16)))

    def test_late_gain_and_wrong_second_start(self):
        first = [1000] * 8 + [700]
        second = [1000] * 7 + [800, 650]
        self.assertEqual(halves("independent", first, second), (700, 650))
        with self.assertRaises(ValueError):
            halves("rc2", first, second)

    def test_invalid_scores_and_incomplete_runs(self):
        for scores in ([10] * 16, [10] * 16 + [0], [10] * 16 + [11]):
            with self.assertRaises(ValueError):
                replay("rc2", scores)

    def test_published_results(self):
        output = io.StringIO()
        with redirect_stdout(output):
            results()
        self.assertEqual(
            output.getvalue().splitlines(),
            [
                "15923 2160 3830 1670",
                "12932 2261 5298 3037",
                "13906 5723 6718 995",
                "Median extra cycles for forks 1670",
                "rc2 midpoint 5399 raw 2172 retained 2172",
                "independent midpoint 2133 raw 11440 retained 2133",
            ],
        )

    def test_exact_session_budget_for_every_schedule(self):
        for strategy in ("rc2", "rc2-fork", "independent"):
            calls = []

            def flat(parent, number):
                calls.append(number)
                return parent.cycles

            run(100, strategy, flat)
            self.assertEqual(calls, list(range(1, 17)))
            for count in (15, 17):
                with self.assertRaises(ValueError):
                    replay(strategy, [100] + [100] * count)

    def test_siblings_cannot_mutate_or_inherit_each_others_checkpoint(self):
        def step(parent, number):
            with self.assertRaises(AttributeError):
                parent.cycles = 1
            self.assertEqual(parent.cycles, 100 - 10 * ((number - 1) // 4))
            return parent.cycles - (10 if number % 4 == 1 else 1)

        self.assertEqual(run(100, "rc2-fork", step), [90, 80, 70, 60])

    def test_bad_scores_stop_before_next_session(self):
        for invalid in (True, False, None, "7", 7.0, -1, 0, 101):
            calls = []

            def broken(parent, number):
                calls.append(number)
                return invalid

            with self.assertRaises(ValueError):
                run(100, "rc2-fork", broken)
            self.assertEqual(calls, [1])
        for invalid in (True, False, None, "101", 101.0, -1, 0):
            with self.assertRaises(ValueError):
                replay("rc2", [invalid] + [100] * 16)

    def test_corrupted_checkpoints_and_missing_arms(self):
        for path, value in [
            (("fork1", "rc2-fork", 0), 20000),
            (("fork2", "rc2"), []),
            (("fork3",), {}),
            (("restart", "rc2", 1, 0), 5399.0),
            (("restart", "rc2", 1, 0), 15923),
            (("restart", "independent", 1, 0), 2133),
            (("restart", "independent"), [[]]),
            (("restart",), None),
        ]:
            data = json.loads((REPORT / "scores.json").read_text())
            node = data
            for key in path[:-1]:
                node = node[key]
            node[path[-1]] = value
            with self.subTest(path=path), self.assertRaises(ValueError):
                summarize(data)

    def test_report_matches_recorded_scores(self):
        data = json.loads((REPORT / "scores.json").read_text())
        forks, restarts = summarize(data)
        report = (REPORT / "README.md").read_text()
        rows = [line for line in report.splitlines() if line.startswith("| ")]
        expected = ["| " + " | ".join(f"{n:,}" for n in row) + " |" for row in forks]
        for label, (_, *scores) in zip(("Continue", "Restart"), restarts):
            expected.append(
                f"| {label} | " + " | ".join(f"{n:,}" for n in scores) + " |"
            )
        self.assertEqual(rows[2:5] + rows[7:], expected)
        gap = median(row[-1] for row in forks)
        self.assertIn(f"The median gap was {gap:,} cycles", report)
        lead = restarts[0][3] - restarts[1][3]
        self.assertIn(f"finished {lead:,} cycles ahead", report)
        self.assertIn(f"began at {data['restart']['rc2'][0][0]:,} cycles", report)
