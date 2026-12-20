"""Run the frozen submission correctness checks and report cycles, even for the starter."""
import contextlib
import sys

if not __debug__:
    sys.exit("The frozen tests require assertions enabled")

sys.path.insert(0, "tests")
with contextlib.redirect_stdout(sys.stderr):
    from submission_tests import do_kernel_test

    # The official speed thresholds intentionally fail on a correct slow starter.
    counts = [do_kernel_test(10, 16, 256) for _ in range(8)]

if min(counts) <= 0:
    sys.exit("Invalid cycle count")
print(max(counts))
