---
pretty_name: "nanoflush — VLIW replication v0.2"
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

# nanoflush — VLIW replication v0.2

**RC1 did not consistently beat NanoClimb or RC0.**
The [pilot](https://huggingface.co/datasets/ethduke/nanoflush-vliw) found a 58% reduction in median cycles for RC1 against NanoClimb.
In 10 new trials per build, RC1 used 0.05% more cycles than NanoClimb and 7.02% more than RC0 at the median.
RC1’s median usage estimate at API rates was 14.8% lower than NanoClimb’s.

![Worker progress and final scores by API-equivalent usage](../results/guarded10/comparison.png)

## Final programs

Each group had one trial per build. Each trial had three sessions.
Fewer simulated clock cycles mean that the program completes the same work faster.
The median is the mean of the two middle values after we sort the 10 results.
A build wins a group if its program takes fewer cycles than both other programs.

| Build | Median cycles | Best to worst | Middle 50% | Sample standard deviation | Group wins | Median use at API rates |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| NanoClimb | 15,144 | 11,853–110,871 | 13,021–16,845 | 36,807 | 3 | 2.48¢ |
| nanoflush RC0 | **14,157.5** | 2,245–147,734 | 12,301–36,289 | 50,313 | 4 | **1.78¢** |
| nanoflush RC1 | 15,151.5 | 11,913–147,734 | 13,393–75,096 | 50,128 | 3 | 2.11¢ |

RC1 took more than 90,000 cycles in three groups. Its scores varied more than NanoClimb’s.
In group 8, both forks kept the initial program. In group 10, RC0 produced the fastest program of all 30 trials.
These results apply to one Very Long Instruction Word (VLIW) task.

| Comparison | RC1 wins | Ties | RC1 losses | Two-sided sign test p | Holm-adjusted p |
| --- | ---: | ---: | ---: | ---: | ---: |
| RC1 vs NanoClimb | 4 | 0 | 6 | 0.754 | 1.000 |
| RC1 vs RC0 | 4 | 1 | 5 | 1.000 | 1.000 |

The exact sign test excludes ties. We applied the Holm correction to these two comparisons.
Ten groups give limited evidence about how often each build will win.

![All ten groups and the differences in cycle counts](../results/guarded10/retention.png)

## Progress at the same usage

The first chart shows the best worker scores before review on the left and the final programs on the right.
The chart below counts a new program only after its session and review finish.
The curves stop at 1.386089 US cents, the smallest total usage estimate of the 30 trials.

| Build | Median cycles after session 1 | After session 2 | After session 3 | At 1.386089¢ |
| --- | ---: | ---: | ---: | ---: |
| NanoClimb | 66,737.5 | 16,693.5 | 15,144 | 66,737.5 |
| nanoflush RC0 | 83,631.5 | 15,480 | 14,157.5 | 15,978 |
| nanoflush RC1 | 38,071.5 | 17,203 | 15,151.5 | 31,929 |

At this limit, RC1 had a lower median than NanoClimb but beat it in only four groups.
Only one NanoClimb trial had finished a second session. Four RC1 trials and six RC0 trials had finished at least two.
The time of each review can change the result at this limit.

![Median cycles after review and mean usage by model role](../results/guarded10/matched.png)

## Model usage

We used the Codex subscription for all 90 sessions. There was no extra purchase.
The estimated total at the pilot’s nanocode API rates was **$0.63084320**.
This value includes completed worker, critic, hint and referee calls and discounts for cached input.
We use it to compare builds. The shared account meter includes other work.

| Build | Completed worker calls | Unfinished worker calls | Worker tokens | All roles at API rates |
| --- | ---: | ---: | ---: | ---: |
| NanoClimb | 489 | 27 | 9,441,735 | $0.23916322 |
| nanoflush RC0 | 380 | 22 | 7,316,004 | $0.17969745 |
| nanoflush RC1 | 454 | 25 | 8,969,438 | $0.21198253 |

The workers reported 25,313,027 input tokens, including 24,047,457 cached tokens, and 414,150 output tokens.
The 74 unfinished calls had no final usage report. They may have used additional quota.

## Procedure and checks

We recorded the [protocol](https://github.com/ethduke/nanoflush/blob/9038580/experiments/results/guarded10/PLAN.md) during the first group.
We kept the pilot separate. We kept all 30 new trials, including trials with no improvement.
We rotated the launch order. Each build ran in a separate workspace with one worker.
Each trial started at 147,734 cycles. We used GPT-6 Luna with medium reasoning and a limit of 120 seconds per worker session.
Review and scoring took additional time.

The [configuration](https://github.com/ethduke/nanoflush/blob/9038580/experiments/arms.guarded10.toml) identifies NanoClimb (`bd6ecb1`), RC0 (`fac7552`, `before-review`) and RC1 (`e3c26ca`, `after-review`).
We adapted the builds to use the same advisory critic and four paired checks before acceptance.
The critic raised 55 objections in 64 reviews. All 55 repeat checks passed. No objection blocked a change.
The comparison tests the complete configurations. It cannot identify the effect of a single rule.

All 30 final programs preserved the protected tests and passed a fresh benchmark check on eight inputs.
The NanoClimb program in group 1 failed two additional developer tests, `test_kernel_cycles` and `test_kernel_trace`.
For a separate check, we used the last program that passed both suites or the initial program.
This changed that score from 90,433 to 147,734. All three medians and the win counts stayed the same.

Two session 2 archive entries had different indentation from the accepted programs.
The archive identifier ignores indentation. The first copy for RC1 in group 4 took 13,973 cycles.
The first copy for RC0 in group 5 failed to run.
We recovered the accepted files from the next session’s starting records.
Fresh checks gave 12,533 and 12,081 cycles, respectively. These scores agreed with all four paired checks.
Neither discrepancy changed a final score. The archive limitation remains in the tested builds.

## Check the results

Download the [replication dataset](https://huggingface.co/datasets/ethduke/nanoflush-vliw-replication) with the Hugging Face CLI.
Use Python 3.10 or later.

```sh
hf download ethduke/nanoflush-vliw-replication --repo-type dataset --revision v0.2 --local-dir nanoflush-replication
python3 -B nanoflush-replication/verify.py
```

To draw the charts again, install Matplotlib and run `python3 -B nanoflush-replication/verify.py --plots rebuilt`.

The check uses file hashes, worker token counts, session decisions and validation records to recalculate the results.
It cannot authenticate the original logs or run the candidate programs. The public files exclude prompts, source files from workers and account records.
