# What did another eight sessions buy?

Four-way forking finished behind sequential RC2 on all three matched starts.
In a separate pilot, restarting added no improvement to the best score already
found at session eight. Both comparisons used one VLIW task. Lower cycles win.

## Four siblings per round

Each schedule had 16 sessions, with up to two minutes and eight worker
evaluations per session. Sequential RC2 continued from each preceding session.
Forking gave four siblings the same starting state, then carried the best
sibling into the next round. Ties went to the earliest sibling. This allowed
four rounds of refinement.

| Start | Sequential final | Fork final | Extra cycles with forks |
| ---: | ---: | ---: | ---: |
| 15,923 | 2,160 | 3,830 | 1,670 |
| 12,932 | 2,261 | 5,298 | 3,037 |
| 13,906 | 5,723 | 6,718 | 995 |

The median gap was 1,670 cycles. These are three matched comparisons on
related programs. The experiment does not establish a general penalty for
forking or measure wall time with parallel workers.

Two intermediate screening scores disagreed with archived results. In the
first group, either score lost the round. The second group had a stale
sequential screen. The table uses rechecked final scores. The replay below
cannot resolve the original screening discrepancies.

## One fresh start after session eight

Two independent runs began at 15,923 cycles. One continued for eight more
sessions. The other restarted from the original program and kept its earlier
best if the fresh search did worse.

| Schedule | Best at 8 | Second half alone | Retained at 16 | Late savings |
| --- | ---: | ---: | ---: | ---: |
| Continue | 5,399 | 2,172 | 2,172 | 3,227 |
| Restart | 2,133 | 11,440 | 2,133 | 0 |

The restart arm finished 39 cycles ahead, entirely from its first half.
The runs reached different checkpoints before the decision, so this pilot
cannot tell us how continuing from 2,133 would have performed.

## Offline replay

Run from the repository root with Python 3.

```sh
python3 -B experiments/long_runs.py
python3 -B -m unittest discover -s experiments -p 'test_long_runs.py'
```

[The scheduler](../../long_runs.py) takes a session callback. The replay
uses [recorded scores](scores.json) for these selected comparisons only.
Each array begins with its starting score, followed by retained scores in
allocation order. Restart data has a separate array for each half.
The tests exercise parent selection, ties, restart behavior and reported
results. Replay skips model calls and kernel evaluation.

### What the replay verifies

Python 3.12 and its standard library are sufficient. No network, account,
model, Rust build or original worker directories are needed. The first
command prints the three fork comparisons in table order, the median gap
and both restart rows. The second checks the tables and headline differences
against the JSON, including the 1,670-cycle median and 39-cycle lead.

The scheduler allows exactly 16 calls per arm. Each fork reads the same
immutable parent score and session number as its siblings. A callback that
runs real workers would need to isolate their files itself. The replay
rejects missing sessions, invalid scores and inconsistent checkpoint starts.

The score file contains no candidate programs, timings or evaluation logs.
It cannot establish which edits produced a score, verify the historical
time and evaluation limits, or reproduce the search. The Rust integration
suite tests the runner's budget limits separately with local fixtures.

Run the broader checks from a Git checkout with these commands. Cargo
requires the Rust toolchain and cached dependencies for offline use.

```sh
python3 -B -m unittest discover -s experiments
cargo test --offline --all-targets
```
