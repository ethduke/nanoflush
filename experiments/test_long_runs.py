import io
import unittest
from contextlib import redirect_stdout

from long_runs import halves, replay, results, run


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
        self.assertEqual(output.getvalue().splitlines(), [
            "15923 2160 3830 1670",
            "12932 2261 5298 3037",
            "13906 5723 6718 995",
            "Median extra cycles for forks 1670",
            "rc2 midpoint 5399 raw 2172 retained 2172",
            "independent midpoint 2133 raw 11440 retained 2133",
        ])
