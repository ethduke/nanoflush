# VLIW pilot with GPT-6 Luna

**nanoflush RC0 had the lowest median retained score.** nanoflush RC1
produced the best individual file at 10,534 cycles, but it kept much slower
files on its other two three-session trials. Three repetitions per condition
give a first comparison with substantial uncertainty.

![VLIW search and retained scores](comparison.png)

## What the runners kept

The primary outcome was the median on fresh evaluations after three sessions.
Lower is better. The [trial table](trials.csv) includes every run and records
the model, revision, elapsed time, merge attempts and usage.

| Version | One-session median | Three-session scores in trial order | Three-session median |
| --- | ---: | --- | ---: |
| Upstream `bd6ecb1` | 18,480 | 15,934 · 11,931 · 17,552 | 15,934 |
| nanoflush RC0 `fac7552` | 147,734 | 12,942 · 13,133 · 147,734 | 13,133 |
| nanoflush RC1 `e3c26ca` | 147,734 | 10,534 · 114,966 · 147,734 | 114,966 |

The RC0 median was 17.6% lower than upstream. The RC1 median took
7.22 times as many cycles as upstream and 8.75 times
as many as RC0. Both forks used the same search flags and
both had a verifier. Only the forks received the public machine notes.
This comparison measures the combined effect of each build and its settings.

## Why RC1 lost two runs

nanoflush RC1's best observed scores in those three trials were 10,534,
15,896 and 13,901 cycles. The verifier rejected the latter two because it
anticipated a partial final vector. The benchmark always runs a batch of
256 items, exactly 32 vectors of eight lanes. Both files reproduced their
scores on eight new inputs each with the frozen simulator. These checks
cover the specified benchmark shape only.

The median of the best scores observed by RC1 was 13,901 cycles.
That describes the search history. Disabling the verifier would change the
starting files for later sessions, so it needs its own experiment.

Across both tiers, the RC0 verifier vetoed eight of ten proposals
and RC1 vetoed four of eight. All 18 retained files and the 11
unambiguously identified rejected files matched their scores in
[fresh checks](validation.csv). One RC0 [archive discrepancy](archive_discrepancies.csv)
linked a 23,182-cycle verdict to the hash of a 13,454-cycle file. Both
possible files reproduced their own scores. That veto remains unattributed.

For the next experiment, give the verifier the exact task dimensions and
compare its current veto policy with advisory review on the same build.
Keep the frozen evaluator and task rules mandatory. Record a test case or
a specific rule violation for each veto.

## Method

The [experiment plan](../../arms.vliw.toml) uses one worker per build, medium
reasoning, and either one or three sessions capped at 120 seconds each.
Each of six groups ran the three versions concurrently from separate copies
of the 147,734-cycle starter. Verification and setup can extend elapsed time.
This pilot varies session count at fixed width. It cannot establish a swarm
scaling law.

Following [Paradigm's comparison](https://www.paradigm.xyz/writing/swarm-scaling-laws),
the left panel uses the median best observed score so far at a common
estimated model cost, including rejected candidates. The right panel shows
fresh scores of retained files against actual metered usage for each tier.
The model and budgets differ from Paradigm's. See [setup and scoring](../../README.md)
for the reproducible commands and historical reference.

## Metering and data

The first trial began at 01:21 UTC on December 20, 2026. The last finished
at 01:58 UTC. The runs used the existing ChatGPT login through a local
nanocode build with JSON events enabled. The standard Luna rates in the
pinned runners gave a total estimate of $0.29075 for completed calls,
including auxiliary calls. This is a comparison unit. The experiment used
subscription quota with no additional purchase or API key.

There were 547 completed worker calls and 28 starts without a completion or
failure event. The latter lack final token counts, so the estimate can
understate total use. The [summary](summary.csv) gives the medians. At the
shared endpoint of 1.616 cents, the [curves](curves.csv) show 98,583 cycles
for upstream, 13,454 for RC0 and 16,958 for RC1. The
[114 observed scores](observations.csv) include repeat evaluations. The
weekly account chart and snapshots stay local under
`experiments/out/vliw-luna/` alongside the raw run logs.
