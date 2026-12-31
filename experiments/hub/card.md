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

In trials with three sessions, **nanoflush RC1 reduced the median cycle count by 58%** compared with NanoClimb.
A lower cycle count means that the program does the same work in less simulated time.

**The most interesting finding is consistency.**
In these trials, the slowest RC1 program took 13,901 cycles.
The fastest NanoClimb program took 19,062 cycles.
The sample standard deviation was 1,344 cycles for RC1 and 54,431 for NanoClimb.

## Results

We tested three builds on [one task](https://github.com/anthropics/original_performance_takehome/tree/5452f74bd977807ac2e74f3d29432b9df6f25197) for a Very Long Instruction Word (VLIW) processor.
Each build had three trials with one session and three other trials with three sessions.
The initial program took 147,734 cycles.

| Build | Median cycles, 1 session | Median cycles, 3 sessions | Range, 3 sessions | Median cost estimate, 3 sessions |
| --- | ---: | ---: | ---: | ---: |
| NanoClimb | **12,592** | 31,805 | 19,062–119,062 | 1.89¢ |
| nanoflush RC0 | 114,966 | 82,209 | 14,416–147,734 | 2.12¢ |
| nanoflush RC1 | 19,001 | **13,348** | 11,347–13,901 | 2.10¢ |

The cost estimates use API rates in US cents.
For three sessions, the median estimate for RC1 was 11% higher than for NanoClimb.
The total estimate was $0.24988 for all 18 trials.
The estimate excludes 30 incomplete calls.
We used a subscription with no extra charge.

![Cycle counts and cost estimates for the three builds](../results/guarded/comparison.png)

A downward step in the left graph shows a decrease in the cycle count.
The right graph connects the medians of two different groups of trials.

## Progress in the same trials

The table shows the median cycle count after each session in the nine trials with three sessions.

| Build | Session 1 | Session 2 | Session 3 |
| --- | ---: | ---: | ---: |
| NanoClimb | 147,734 | 147,734 | 31,805 |
| nanoflush RC0 | 147,734 | 86,337 | 82,209 |
| nanoflush RC1 | 98,583 | 13,901 | 13,348 |

The left graph stops at 1.66 US cents, the lowest total estimate for these trials.
At this point, the median was 13,901 cycles for RC1 and 82,209 for RC0.
NanoClimb still had the initial program in each trial.

![Cycle counts at equal cost estimates and mean cost per trial](../results/guarded/matched.png)

## Test conditions

Each trial used one worker with GPT-6 Luna at medium reasoning effort.
Each session had a time limit of 120 seconds.
This limit excluded the time for tests and review.

All builds used the same advisory critic.
We added the critic to [NanoClimb](https://github.com/paradigmxyz/nanoclimb/commit/bd6ecb1) for this test.
[RC0](https://github.com/ethduke/nanoflush/commit/fac7552) and [RC1](https://github.com/ethduke/nanoflush/commit/e3c26ca) used Fork-and-Flush and SwarmEvolve.
The evaluator compared each proposed improvement with the best program four times.
The critic made 20 objections in 22 reviews.
Each repeat test passed.

All 18 final programs kept the original tests and passed the benchmark checks.
One NanoClimb program from a trial with one session failed two additional checks.
The second analysis uses the last program that passed both sets of checks.
This changes the NanoClimb median for one session to 21,085 cycles.
All nine final programs from trials with three sessions passed both sets of checks.

In the first RC0 trial with three sessions, the runner recorded 14,928 cycles.
Four comparisons and a separate test gave 14,416 cycles.
The table uses 14,416 cycles.
The dataset contains both values.

![Results for each trial](../results/guarded/retention.png)

## Data verification

This procedure requires Python 3.10 or later and the Hugging Face CLI.

1. Download the dataset.

   ```sh
   hf download ethduke/nanoflush-vliw --repo-type dataset --revision v0.1.4 --local-dir nanoflush-vliw
   ```

2. Run the verification script.

   ```sh
   python3 -B nanoflush-vliw/verify.py
   ```

The script checks the file hashes, scores, cost estimates and graph data.
The dataset excludes the programs and model transcripts.
The script cannot repeat the original tests.

## Optional graph check

1. Install Matplotlib.
2. Make the graphs again.

   ```sh
   python3 -B nanoflush-vliw/verify.py --plots rebuilt
   ```

The [test report](https://github.com/ethduke/nanoflush/blob/main/experiments/results/guarded/README.md) gives the procedure and the limits of this comparison.
The build ID `before-review` identifies RC0.
The build ID `after-review` identifies RC1.
