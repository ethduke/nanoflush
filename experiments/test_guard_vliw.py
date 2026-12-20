import tempfile
import unittest
from pathlib import Path

import guard_vliw


class GuardTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        (self.root / "tests").mkdir()
        (self.root / "tests/submission_tests.py").write_text("assert True")
        (self.root / "problem.py").write_text("")
        self.file = self.root / "perf_takehome.py"
        self.source = ("import unittest\nclass KernelBuilder: pass\nBASELINE = 147734\n"
                       "def do_kernel_test(): assert True\nclass Tests: pass\n"
                       "if __name__ == '__main__': unittest.main()\n")
        self.file.write_text(self.source)
        self.expected = guard_vliw.manifest(self.root)

    def test_kernel_edit_passes(self):
        self.file.write_text(self.source.replace("KernelBuilder: pass", "KernelBuilder: n = 1"))
        guard_vliw.check(self.root, self.expected)

    def test_embedded_tests_and_imports(self):
        for candidate in [self.source.split("BASELINE")[0], self.source.replace("assert True", "pass"),
                          self.source.replace("import unittest", ""), "class Tests: pass\n" + self.source,
                          self.source.replace("unittest.main()", "pass")]:
            self.file.write_text(candidate)
            with self.assertRaisesRegex(ValueError, "test preservation failed"):
                guard_vliw.check(self.root, self.expected)

    def test_frozen_test_edit_fails(self):
        (self.root / "tests/submission_tests.py").write_text("pass")
        with self.assertRaisesRegex(ValueError, "test preservation failed"):
            guard_vliw.check(self.root, self.expected)
