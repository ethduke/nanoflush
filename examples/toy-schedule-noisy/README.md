# Noisy Toy VLIW Schedule Example

The same task as [`../toy-schedule`](../toy-schedule) (`schedule.py` is identical; the starter
baseline is `448` true cycles), but `eval.py` multiplies the printed score by seeded Gaussian
jitter (default one sigma = `2%`). Two evaluations of the same file print different numbers, so a
single read cannot tell a real improvement from luck. It is here so promotion rules have
something to prove themselves on. `nanoflush` adds it; it is not part of upstream nanoclimb.

| Variable | Default | Meaning |
| :--- | :--- | :--- |
| `NANOFLUSH_NOISE_PCT` | `2.0` | One standard deviation of the jitter, in percent of the score |
| `NANOFLUSH_NOISE_SEED` | unset | Reproducible jitter; unset draws fresh OS entropy on every call |
| `NANOFLUSH_NOISE_COUNTER` | unset | Path of a call-counter file outside the evaluated tree; with a seed, call `n` draws from `Random("<seed>:<n>")`, so the sequence of reads replays exactly (sequential evaluations only) |

## Try It

```sh
# Arm A: upstream behaviour (single-eval greedy promotion).
nanoflush init --cd examples/toy-schedule-noisy \
  --keep schedule.py --eval "python3 eval.py" --min --unit cycles \
  "Minimize VLIW clock cycles for n=64 in schedule.py"
nanoflush run --cd examples/toy-schedule-noisy --budget-usd 10

# Arm B: the same run with the paired-read promotion gate.
nanoflush run --cd examples/toy-schedule-noisy --budget-usd 10 \
  --paired-reads 8 --promote-bar 2
```

## What the test shows

`noisy_evaluator_fools_single_eval_greedy_but_not_the_paired_gate` in `tests/end_to_end.rs` runs a
mock worker that only appends a comment to `schedule.py` and re-reads the score six times:

- with no fork flags, the single verification read lands below the (also noisy) recorded baseline
  and the comment-only file is promoted as a new global best;
- with `--paired-reads 6 --promote-bar 1`, the same reads are followed by six parent/candidate
  pairs whose mean gain is about zero, and the file is refused;
- a genuinely shorter schedule (`320` true cycles, about `-29%`) passes the same gate.

## Choosing `K` and the bar

With per-read noise `s` (in percent), the mean paired gain of `K` pairs has a standard deviation
of about `s * sqrt(2 / K)`. A bar below roughly two of those still lets noise through: at
`s = 2`, `K = 6` the standard deviation is about `1.15%`, and a `1%` bar passed a comment-only
edit for 3 of the 7 seeds (out of 30 tried) on which single-eval greedy was fooled. Raise `K`,
raise the bar, or both.
