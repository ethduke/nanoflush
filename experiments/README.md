# Comparing builds on a real task

`run_arms.py` runs one task under several builds of this repository and plots the final score
against the money spent, one line per build. It exists to compare three things:

| Arm | Commit | Flags |
| :--- | :--- | :--- |
| nanoclimb, the base we forked from | `bd6ecb1` | none |
| nanoflush before the critic/defender review | `fac7552` | `--method fork-and-flush,swarm-evolve --kit DIR` |
| nanoflush after the review | `cc2ddbd` | the same, plus `--noise-reads 5` |

Arms, tiers and the task are set in a TOML file; start from `arms.example.toml`.

## Steps

```sh
python3 experiments/run_arms.py build my-arms.toml
```

```sh
python3 experiments/run_arms.py plan my-arms.toml
```

```sh
python3 experiments/run_arms.py run my-arms.toml --max-spend 1200
```

```sh
python3 experiments/run_arms.py plot my-arms.toml
```

- `build` exports each arm's commit into `out/build/<arm>/` and builds a release binary there.
  The working tree and its branches are not touched.
- `plan` lists the runs still to do and the most they can cost. It spends nothing.
- `run` calls the real agent and **spends real money**. It refuses to start unless `--max-spend`
  covers the budget of every run still to do. `--dry-run` prints the commands instead, and
  `--parallel N` runs N at a time. Runs are interleaved across arms, so stopping early leaves
  the arms balanced. A finished run is never repeated; a run that was interrupted is skipped
  and reported until its folder is deleted.
- `score` re-reads the final bests again without calling the agent.
- `plot` writes `out/results.csv` and `out/comparison.png` (needs `matplotlib`).

## What is measured

- **Final score**: when a run ends, its final best is evaluated again `final_reads` times with
  the arm's own `eval --best`; the median is the run's score. The score the run itself recorded
  is kept as `recorded_score` but not plotted, because the arms record it differently (a single
  read, or the mean of the paired reads).
- **Spend**: `total_spent_usd` from the run's `status`.
- **Evaluations**: `evals_used`, for the nanoflush arms (the base build does not count them).

Each plotted point is the median over a tier's runs; the faint dots are the single runs.

## Before spending

- **Check the base arm first.** It should land near the published nanoclimb numbers for the
  task; if it does not, the set-up differs and the other arms mean nothing yet.
- **Deterministic evaluator:** set `--promote-bar 0` (as the example does) or drop the gate. The
  presets' 1% bar would refuse small real steps.
- **Before against after the review** differ mostly in how they handle a noisy evaluator. On a
  deterministic task expect them to be close; a few runs per arm will not separate them.
- **The Fork-and-Flush preset needs a kit folder** (`task.kit`).

## Ready-made configs

| Config | Task | Most it can spend | State |
| :--- | :--- | :--- | :--- |
| `arms.toy.toml` | `examples/toy-schedule` (deterministic, 448 cycles to start) | $27 | ready |
| `arms.toy-noisy.toml` | `examples/toy-schedule-noisy` (2% jitter per read) | $27 | ready |
| `arms.vliw.toml` | Anthropic's VLIW SIMD challenge | $1,200 pilot | three `TODO` lines: task checkout, evaluator command, kit |

The toy configs use `kits/toy-schedule/`, which states the simulated machine's rules and nothing
about how to schedule. The noisy one keeps the presets' 1% bar and 4 paired reads, so it is the
one where the builds before and after the review can differ.
