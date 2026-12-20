# VLIW comparison with protected tests and advisory review

nanoflush RC1 achieved a **58% reduction in median execution cycles** compared with NanoClimb across three-session VLIW trials, with substantially lower observed variance. The median fell from 31,805 to 13,348 simulated cycles for the same work.

**The most interesting finding is consistency.** In the three-session trials, even RC1’s slowest result (13,901 cycles) beat NanoClimb’s fastest (19,062). This was a small pilot with three trials per build at each session count and the same advisory critic across builds.

The sample standard deviation measures how far the scores spread out
around their mean. It was **1,344 cycles for RC1** and **54,431 for
NanoClimb**. NanoClimb’s 119,062-cycle run accounts for much of that gap.
More trials are needed to estimate how often either build will repeat
these results.

In three-session trials, RC1’s median API-equivalent usage was 11% higher than NanoClimb’s. RC1’s median cycle count was 83.8% below RC0’s.

| Build with advisory review | 1 session | 1 session, both suites | 3 sessions | 3 sessions, both suites | Median use for 3 sessions |
| --- | ---: | ---: | ---: | ---: | ---: |
| NanoClimb | 12,592 | 21,085 | 31,805 | 31,805 | 1.89¢ |
| nanoflush RC0 | 114,966 | 114,966 | 82,209 | 82,209 | 2.12¢ |
| nanoflush RC1 | 19,001 | 19,001 | 13,348 | 13,348 | 2.10¢ |

Scores are median cycles, lower is better. Each trial started fresh at
147,734 cycles. The [session records](decisions.csv) track each trial separately.

![Best logged worker scores and rechecked final scores against API-equivalent model usage](comparison.png)

## How to read the charts

Lower points mean fewer simulated cycles and a faster kernel. Each
downward step on the left shows an improvement in the median best score.
The right panel connects medians from **separate groups of trials**.
NanoClimb led the one-session group on frozen grading. Its higher cycle
count in the three-session group does not mean it lost progress.

To follow the same runs over time, the table below shows the median
retained score after each session of the nine three-session trials.

| Build | After session 1 | After session 2 | After session 3 |
| --- | ---: | ---: | ---: |
| NanoClimb | 147,734 | 147,734 | 31,805 |
| nanoflush RC0 | 147,734 | 86,337 | 82,209 |
| nanoflush RC1 | 98,583 | 13,901 | 13,348 |

RC1 kept an improvement in all three runs by the end of session one.
NanoClimb first improved in session three in all three runs. These
records show when each build improved. They cannot isolate which search
rule caused the difference.

## What was available at equal usage?

At **1.659795¢** of API-equivalent use, the smallest total among the nine
long trials, the median retained scores were **13,901** for RC1,
**82,209** for RC0 and **147,734** for NanoClimb. NanoClimb’s median
stays flat because the shared cutoff comes before its final session
finishes in all three runs. The curves below
credit a promotion only once its session and review have finished.
Requiring both test suites gives the same medians at this cutoff.

![Confirmed scores by usage and full-trial mean usage by role](matched.png)

We ran 18 trials comprising 36 worker sessions on the Codex subscription.
The [usage totals](usage.csv) cover completed worker, critic, hint and
referee calls at nanocode's model rates with cached input discounts.
The estimated **$0.24988** total includes **$0.01156** for the critic.
These are comparison units. There was no additional purchase or API charge.
Thirty worker requests were unfinished and may have consumed unmetered
quota. The shared weekly account meter includes unrelated activity, so
it does not enter the plots or per-build estimates.

## What we enforced and what we rechecked

The [host guard](../../guard_vliw.py) runs before grading in a fresh
checkout. Only the candidate's `perf_takehome.py` is overlaid. The guard
checks the simulator and frozen test hashes, original imports, exact source
from `BASELINE` through EOF, and unique module-level test definitions.
Changing or dropping the protected tests prevents scoring and promotion.
Each frozen read checks eight fresh inputs and reports the maximum cycles.

All 18 retained files preserved the tests and passed a fresh frozen read.
We also ran the embedded developer tests separately after the experiment.
NanoClimb's 10,193-cycle file in one-session trial 2 failed
`test_kernel_cycles` and `test_kernel_trace` on an intermediate debug
value. The frozen grader checks final output. The both-suites columns use
the latest promotion passing both checks, falling back to the starter if
necessary. That changes the one-session winner from NanoClimb to RC1.
All nine three-session files passed both suites.

One [recorded score](archive_discrepancies.csv) differed from the file
on disk. In RC0 three-session trial 1, the runner reported 14,928.
All four paired reads and fresh checks of the archived and retained files
gave 14,416. The table uses 14,416 and [trials.csv](trials.csv) keeps
both values.

![Individual trial scores, developer test exception and usage](retention.png)

## What the comparison measures

The [plan](../../arms.guarded.toml) used GPT-6 Luna with medium reasoning,
one worker per build and up to 120 seconds per worker session. Grading
and review took additional time. Each group ran all three builds in
separate workspaces, rotating launch order across repetitions.

All three builds used four paired reads and the same advisory critic.
The critic raised 20 objections in 22 reviews. Every replay passed, so
no objection blocked a promotion. A veto requires a reproducible failure.
The [build adapters](../../prepare_guarded.py) added that policy to the
two older versions for this experiment.

* NanoClimb `bd6ecb1` kept its hints and plateau referee.
* nanoflush RC0 `fac7552` and nanoflush RC1 `e3c26ca` used Fork-and-Flush
  and SwarmEvolve, the same kit, up to eight worker evaluations per
  session, an archive and a merge opportunity every third session.

This compares the three search configurations under a common review
policy. The [earlier critic experiment](../critic/README.md) varied the
review policy itself and used different test protection.

## Data and reproduction

The [experiment instructions](../../README.md#three-builds-with-protected-tests-and-a-common-advisory-critic)
describe the pinned builds and offline checks. The [summary](summary.csv)
and [trials](trials.csv) link results to their build and patch identities.
The [worker observations](observations.csv) and [promotion decisions](decisions.csv)
underlie the [worker](curves.csv), [retained](retained_curves.csv) and
[both-suites](both_suites_curves.csv) curves. The [frozen audit](validation.csv)
and [developer checks](developer_checks.csv) include intermediate candidates.
Solutions and raw model transcripts stay local.
