import tempfile
import unittest
from pathlib import Path

from vliw_rules import changed_tests


class TestIntegrity(unittest.TestCase):
    def test_check_definitions_without_executing_kernel(self):
        with tempfile.TemporaryDirectory() as root:
            base = Path(root) / "base.py"
            candidate = Path(root) / "candidate.py"
            helper = "def do_kernel_test(): assert True\n"
            tests = "class Tests: pass\n"
            base.write_text(helper + tests)
            candidate.write_text("raise RuntimeError()\n# Comment\n" + helper + tests)
            self.assertEqual(changed_tests(base, candidate), [])
            candidate.write_text(helper.replace("assert True", "pass"))
            self.assertEqual(changed_tests(base, candidate), ["Tests removed", "do_kernel_test changed"])
            candidate.write_text(helper + tests + tests)
            self.assertEqual(changed_tests(base, candidate), ["Tests changed"])
