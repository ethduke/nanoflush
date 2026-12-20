---
pretty_name: "nanoflush — Preliminary Results v0.1"
language:
- en
size_categories:
- n<1K
tags:
- benchmark
- code-optimization
- evaluation
- coding-agents
- vliw
configs:
CONFIGURATIONS
---

# nanoflush — Preliminary Results v0.1

**VLIW optimization · 18 trials · 36 worker sessions · 101 scored observations**

nanoflush RC1 achieved a **58% reduction in median execution cycles** compared with NanoClimb across three-session VLIW trials, with substantially lower observed variance. The median fell from 31,805 to 13,348 simulated cycles for the same work.

**The most interesting finding is consistency.** In the three-session trials, even RC1’s slowest result (13,901 cycles) beat NanoClimb’s fastest (19,062). This was a small pilot with three trials per build at each session count and the same advisory critic across builds.

The sample standard deviation measures how far the scores spread out
around their mean. It was **1,344 cycles for RC1** and **54,431 for
NanoClimb**. NanoClimb’s 119,062-cycle run accounts for much of that gap.
More trials are needed to estimate how often either build will repeat
these results.

The benchmark uses [Anthropic’s VLIW task](https://github.com/anthropics/original_performance_takehome/tree/5452f74bd977807ac2e74f3d29432b9df6f25197). In three-session trials, RC1’s median API-equivalent usage was 11% higher than NanoClimb’s. RC1’s median cycle count was 83.8% below RC0’s.

| Build with advisory review | 1 session | 3 sessions | 3-session range | Median usage for 3 sessions |
| --- | ---: | ---: | ---: | ---: |
| NanoClimb | 12,592 | 31,805 | 19,062–119,062 | 1.89¢ |
| nanoflush RC0 | 114,966 | 82,209 | 14,416–147,734 | 2.12¢ |
| nanoflush RC1 | 19,001 | **13,348** | 11,347–13,901 | 2.10¢ |

Scores are median retained cycles, lower is better. Usage is estimated in
US cents at API-equivalent rates. The starter took 147,734 cycles.
Each session count has its own independent trials.

![Score discovery and final scores by model use](./comparison.png)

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

## What the workers kept

At the last usage point reached by all nine long trials (1.659795¢), the
median retained scores were **13,901** for RC1, **82,209** for RC0
and **147,734** for NanoClimb. NanoClimb’s median stays flat because
the shared cutoff comes before its final session finishes in all three runs.
A score enters the retained curve only after
the session and review finish. The discovery curve above includes earlier
worker observations. The usage bars below include the entire trial.

![Retained scores at equal usage and usage by role](./matched.png)

## Verify this snapshot

Download the v0.1 results with the consistency analysis. The underlying
trial measurements are unchanged from the original `v0.1` release.

```sh
hf download ethduke/nanoflush-vliw --repo-type dataset --revision v0.1.3 --local-dir nanoflush-vliw
cd nanoflush-vliw
python3 -B verify.py
```

The offline check uses Python 3.10+ and its standard library. It verifies
SHA-256 checksums, recomputes worker prices from token counts, reconciles
role totals, follows promotions through the audit tables, and rebuilds
medians and all three curves. To recreate the PNGs, install Matplotlib
(3.10.8 used here) and run `python3 -B verify.py --plots rebuilt`.

These checks establish internal consistency against the selected revision.
The underlying kernels, model transcripts and account data are withheld.
File hashes identify the submissions. Independent kernel execution and
authentication of the original model calls require separate evidence.

## Protocol and exceptions

The challenge is to reduce simulated cycles on a Very Long Instruction Word
(VLIW) processor. Each run used GPT-6 Luna with medium reasoning, one worker
and up to 120 seconds per worker session, plus grading and review. The three
builds ran concurrently in fresh workspaces with rotating launch order.

- **NanoClimb** uses [NanoClimb bd6ecb1](https://github.com/paradigmxyz/nanoclimb/commit/bd6ecb1)
  with hints, a plateau referee and an experimental review adapter.
- **nanoflush RC0** uses [fac7552](https://github.com/ethduke/nanoflush/commit/fac7552) with advisory review backported.
- **nanoflush RC1** uses [e3c26ca](https://github.com/ethduke/nanoflush/commit/e3c26ca) with the advisory patch. Both builds
  use Fork-and-Flush and SwarmEvolve, the same notes, up to eight worker
  evaluations per session and an archive with a merge opportunity every
  third session. Build revisions and patch hashes are in the trials table.

Each build compares improvements over four paired reads. The critic can
block an improvement only after reproducible failure. Of 22 reviews,
20 raised objections. Each replay passed, so none caused a veto.
The comparison measures the build configurations under a common critic.
It cannot isolate the critic's effect.

All 18 retained files preserved the original tests and passed fresh frozen
checks. The host verified the simulator and test hashes, original imports,
embedded test definitions and source from `BASELINE` to EOF before grading.
One frozen read reports the maximum cycles across eight fresh inputs.

- **Extra developer checks.** One short NanoClimb result (10,193 cycles)
  failed two intermediate debug checks after the run. Using the last
  promotion passing both suites, or the starter if none did, changes
  NanoClimb's one-session median to 21,085. RC1 wins that comparison
  at 19,001. All nine final long-trial files passed both suites.
- **Score correction.** RC0 long trial 1 recorded 14,928. All four
  paired reads and fresh checks of the saved files gave 14,416. Both
  values are preserved in the dataset.

![Individual trials with developer test exception](./retention.png)

## Reading the tables

The [nanoflush repository](https://github.com/ethduke/nanoflush) includes the
[experiment plan](https://github.com/ethduke/nanoflush/blob/main/experiments/arms.guarded.toml) and review adapters.
The trials table shows the build name alongside the original IDs.
`before-review` identifies nanoflush RC0 and `after-review` identifies nanoflush RC1.

Choose a configuration in the dataset viewer. Join trials on `arm`,
`tier` and `rep`. A `leg` is one worker session. The `test` split contains
measurements only.

| Configuration | Unit and purpose |
| --- | --- |
| trials, summary | One row per trial or build × session count. Compare final_score with both_suites. |
| observations, decisions | Worker scores and session outcomes. cost_usd is cumulative within the trial. |
| worker_calls, usage | Completed worker token counts per call and totals by build. Cached tokens are included in input_tokens. |
| curves, retained_curves, both_suites_curves | Best observed, retained and developer-checked scores at common usage points. |
| validation, developer_checks | Frozen rechecks and extra developer tests by submission ID and SHA-256. |
| archive_discrepancies | The score correction and paired readings. |

The estimated total is **$0.24987559**, including $0.01155680 for review.
This is a usage comparison for subscription runs. Thirty unfinished worker
requests may have consumed unmetered quota. Auxiliary role costs come from
runner records, with hints and other usage estimated by residual. The
worker rates in `verify.py` are the pinned experiment rates. No live pricing
or model access is needed to verify these results.
