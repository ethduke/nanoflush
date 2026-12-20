# Anthropic VLIW task

Only changes to `perf_takehome.py` survive. The host uses the frozen single-core
machine and reference in `tests/`. Leave the simulator and tests unchanged.
Generate a correct kernel for height 10, 16 rounds and batch size 256 on
fresh random data. The score is the cycle count, lower is better.

The machine has 1,536 scratch words and 8 lanes. Per cycle the limits are
12 ALU, 6 vector ALU, 2 load, 2 store and 1 flow slot. Writes take effect at
the end of the cycle. See `problem.py` for instruction semantics.
