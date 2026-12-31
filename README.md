# nanoflush

`nanoflush` uses [nanocode](https://github.com/nanocodexyz/nanocode) to improve a file that has a numerical score.
An agent changes the file in a clean copy of your repository.
Your test command measures the score.
The agent starts the next session with the best file.

This fork of [NanoClimb 0.4.0](https://github.com/paradigmxyz/nanoclimb/tree/bd6ecb1) adds two optional search methods.
The default search uses the NanoClimb rules.

## Leading experiment

**RC2 is our leading experimental version. RC0 remains the control.**
Use `--rc2` to opt in. The default CLI behavior is unchanged.

RC2 found a working improvement earlier on the VLIW task. By 75 seconds,
seven of ten RC2 trials had beaten the starter, compared with three of ten
historical RC0 trials. Four of RC0's five stalled starts improved in session two.

| Median cycles after | RC0 | RC2 | RC2 reduction |
|---|---:|---:|---:|
| Session 1 | 83,631.5 | 18,690 | 77.7% |
| Session 2 | 15,480 | 13,154.5 | 15.0% |
| Session 3 | 14,157.5 | 12,924.5 | 8.7% |

Lower scores are better. The first median gap looks especially large because
exactly half of RC0's trials stayed at the starter. All final scores reproduced
on the frozen grader. One RC2 program failed the separate developer tests.
This historical comparison covers one task and ten trials per version.

[Why the gap narrowed across 60 sessions](experiments/results/rc0-rc2-history/README.md)
· [16-session refinement and the 2,139-cycle result](experiments/results/rc0-rc2-history/README.md#refining-one-verified-solution-for-16-sessions)
· [Where forking and restarting fell short over 16 sessions](experiments/results/long-runs/README.md)

## The 10,616 → 2,734 cycle improvement from one architectural correction

In a separate VLIW run, a shared address register serialized independent
blocks. Allocating a private value address per block reduced simulated
cycles by 74.2% in a post-run diagnostic. The agent finished at 10,616.
[See the controlled experiment and measurements](experiments/results/register-reuse/README.md).

## Preliminary results

**RC1 did not repeat the 58% reduction in cycles from the pilot.**
We ran 10 new trials per build on one Very Long Instruction Word (VLIW) task.
Each trial had three sessions and the same advisory review.
Fewer simulated cycles are better.

![VLIW cycle counts by API-equivalent usage and final scores for all 30 trials](experiments/results/guarded10/comparison.png)

RC0 had the lowest median at 14,157.5 cycles.
NanoClimb took 15,144 cycles and RC1 took 15,151.5 cycles at the median.
RC1 beat NanoClimb in four of ten groups.
Its median model usage at API rates was 15% lower than NanoClimb’s.

[Replication report](experiments/results/guarded10/README.md) · [Data and checks on Hugging Face](https://huggingface.co/datasets/ethduke/nanoflush-vliw-replication) · [Original pilot](https://huggingface.co/datasets/ethduke/nanoflush-vliw)

## Installation

1. Install Rust 1.97 or later.
2. Install [nanocode](https://github.com/nanocodexyz/nanocode).
3. From the root of this repository, install `nanoflush`.

   ```sh
   cargo install --path .
   ```

## Example

Use the root of this repository as the working directory.
The [example](examples/toy-schedule) requires Python 3.
The first two steps do not use a model.

1. Make a plan to decrease the cycle count.

   ```sh
   nanoflush init --cd examples/toy-schedule \
     --keep schedule.py --eval "python3 eval.py" --min --unit cycles \
     "Minimize the cycle count for n=64 in schedule.py"
   ```

2. Check the initial score. The expected result is 448 cycles.

   ```sh
   nanoflush eval --cd examples/toy-schedule
   ```

3. Start the search. This step uses your model account.

   ```sh
   nanoflush run --cd examples/toy-schedule --legs 3 --budget-usd 10 \
     --method fork-and-flush,swarm-evolve --kit "$PWD/experiments/kits/toy-schedule" \
     --no-apply
   ```

4. Check the result.

   ```sh
   nanoflush status --cd examples/toy-schedule
   ```

The best file is in `examples/toy-schedule/.nanoflush/best/`.
The option `--no-apply` keeps the original file in your workspace.
The runner estimates model cost after each call.
The total cost can exceed the budget.

## Search methods

| Option | Function |
| --- | --- |
| `--method fork-and-flush` | Gives each session the notes from `--kit DIR`. Sets a limit of eight evaluations per session. Omits the target score. |
| `--method swarm-evolve` | Saves each candidate. Every third session can combine two candidates. A critic checks each proposed improvement. |

By default, both methods compare each candidate with the best file four times.
The mean score must improve by at least 1%.
An objection from the critic stops a replacement only if the evaluator confirms the failure twice.
The best file must pass the test between these two failures.

Use `nanoflush --help` for all options.
See the [experiment instructions](experiments/README.md) to compare builds.

## RC2 (experimental)

Add `--rc2` to the run command for a new experiment.
Use `--leg-minutes 2 --evals-per-leg 8` for the session limits in the comparison.
The runner saves this choice when you continue a run.

- The worker can use `python` or `python3` if Python 3 is on the search path.
- The runner skips the starting files and exact repeats in the same session. These checks use no evaluations.
- After two attempts with less than 1% gain each, the runner asks the worker to try a different design.
- A merge needs a second program with a distinct change. Use `--merge-every` or `--method swarm-evolve` to enable merges.
- The next session gets up to three unresolved errors and one failed program for inspection.
- During the last 30 seconds of a two-minute session, a failed evaluation can trigger a repair. A worker with a valid result continues without interruption.
- With a limit of eight evaluations, the worker can use seven for search. The eighth is for a repair if the seventh fails.
- The next session on the same island can inspect the last unfinished edit in `kit/unfinished/`. The verified file remains the starting point.

RC2 enables `--archive`. It keeps the same critic rules.
The [implementation notes](ROADMAP.md#rc2) give the limits of these checks.
The preliminary results above cover RC0 and RC1 only.

## Tests

```sh
cargo test --all-targets
```

The tests use a mock agent.

## License

[MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE).
