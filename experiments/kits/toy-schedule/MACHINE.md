# The machine `eval.py` simulates

Facts about the evaluator only. Nothing here says how to schedule.

- 32 registers, 32-bit unsigned wrap-around arithmetic.
- One bundle is one clock cycle. A schedule may have at most 10,000 bundles.
- Per cycle: at most 2 ALU operations (`MUL`, `ADD`) and at most 1 MEM operation (`LOAD` or `STORE`).
- `MUL` and `ADD` results are readable 1 cycle later. A `LOAD` result is readable 2 cycles later.
- `STORE` commits in the cycle it is issued, and reads its register in that cycle.
- A register may be written at most once per cycle.
- Reading a register before its value is ready is an error, not a stale read.
- Every output slot must be written by a `STORE`.
- Outputs are checked bit-exactly for batch sizes 16, 37 and 64 on random inputs.
- The score is the number of cycles for the largest batch size; lower is better.
- An invalid schedule gets no score.
