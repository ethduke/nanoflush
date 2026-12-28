# Why RC2's early lead narrowed

**RC2 is the leading experimental version. RC0 is the control.**

> This is the most interesting finding. RC2 appears substantially better at discovering an effective initial solution. Its advantage shrinks as RC0 catches up.

The strongest evidence is about **how quickly a worker gets feedback on changed code**. Among trials that improved in the first session, RC0 actually finished that session with a slightly lower median. The large overall difference comes from how often workers got past the starting program.

## What happened across 60 sessions

These are two independent groups of ten trials on the guarded VLIW task. Each trial started at 147,734 cycles and had three two-minute sessions with up to eight worker evaluations each. Lower scores are better. Each session starts from the best verified program retained so far.

| Session | RC0 median | RC2 median | RC2 reduction | RC0 trials improving this session | RC2 trials improving this session |
|---|---:|---:|---:|---:|---:|
| 1 | 83,631.5 | 18,690 | 77.7% | 5/10 | 7/10 |
| 2 | 15,480 | 13,154.5 | 15.0% | 9/10 | 9/10 |
| 3 | 14,157.5 | 12,924.5 | 8.7% | 4/10 | 6/10 |

### Session 1: earlier feedback and a median sensitive to stalls

| Opening-session evidence | RC0 | RC2 |
|---|---:|---:|
| Worker evaluations used | 43 | 45 |
| Results in the candidate archive | 41 | 43 |
| Archived evaluations of the unchanged starter | 11 | 0 |
| Distinct changed files graded, summed over trials | 30 | 43 |
| Sessions with a missing Python command | 4 | 0 |
| First changed result by 60 seconds, including failures | 2/10 | 9/10 |
| Median seconds to first changed result where recorded | 76.2 (8 trials) | 47.3 (10 trials) |
| First improvement by 75 seconds | 3/10 | 7/10 |
| First improvement by 90 seconds | 4/10 | 7/10 |
| First improvement by session end | 5/10 | 7/10 |
| Median final cycles among first-session improvers | 15,921 | 16,969 |

RC0 explicitly asked for a baseline check. RC2 tells workers the starter is already verified, rejects the seed and exact repeats before charging a read, and provides a Python alias. With just two more worker reads across ten openings, RC2 graded 13 more distinct changed files. In RC0 trial 4 the unchanged starter was graded twice, the second time after a failed Python command. The first changed result was an indexing error around 114 seconds. In RC2 trial 1 the first changed result failed at 40 seconds, the first gain arrived at 54 seconds and two further gains followed. These are illustrative trials from different runs.

The first changed file contained vector loads and vector arithmetic markers in all ten RC2 openings and all eight RC0 openings with an archived change. The other two RC0 workers tried scalar scheduling and left no completed changed result. The builds often pursued similar ideas. RC2's first gain already arrived by 75 seconds in **every** successful opening, well before repair advice at 105 seconds. Neither cross-session memory nor third-session merges were available to cause those opening gains. The evidence cannot isolate the effects of the prompt, duplicate checks, Python support, model variation or other build changes.

The 77.7% reduction needs context. RC0's middle scores were 19,529 and 147,734. Their average was 83,631.5, a score no RC0 worker actually obtained. RC2's middle scores were 17,878 and 19,502. Just two more successful starts put both middle observations in the improved group. Selecting only successful starts is descriptive because the workers reaching that point differ between cohorts.

### Session 2: RC0 catches up

Four of RC0's five stalled starts improved. Trials 1, 2 and 7 reached 42,228, 14,925 and 23,591 cycles with vector approaches. Trial 4 retained 114,966 with scalar packing. Two of RC2's three stalled starts reached 114,966. Each version now had nine trials off the starter, so the large first-session median effect disappeared.

RC2 still got gains sooner. Among the nine improvers per version, median time to the first gain in session two was 40.1 seconds for RC2 and 78.6 for RC0. RC0 spent 58 worker reads on 39 distinct changed files. RC2 spent 44 on 43. Both produced nine improvements. The verified starting file carried forward, so the largest remaining opportunity was often available to the slower starter.

### Session 3: the middle scores move differently

RC2 improved in six trials and RC0 in four. RC2's smaller median change does not imply that all its workers stalled. RC2 trial 2 jumped from 12,438 to 6,309, moving out of the middle. The new middle scores were 11,978 and 13,871. RC0 trial 6 moved from 16,035 to 11,951, shifting its middle scores down to 13,390 and 14,925. RC0 also produced the fastest individual solution at 2,245 cycles. The shrinking difference reflects both catch-up and which trials determined each median.

Among trials that improved immediately, the session-three medians were 11,951 for RC0 and 11,377 for RC2. Three sessions provide little evidence about performance over a much longer search. We tested longer refinement separately below.

## Reliability and scope

- The ten historical RC0 trials used the advisory build at `fac7552`. The RC2 source snapshot was `worktree:3f6175604891dbb4623f46a3bca7f33f91c1786ed5edbe98283d2a039480c60e`. RC2 had a 51-read total cap. Historical RC0 had no total cap and used 11–51 reads. Model settings matched, but runs were collected at different times and RC0 informed development. Trial numbers are not pairs.
- The frozen grader reproduced all final scores in the earlier verification. The separate developer suite passed 10/10 RC0 and 9/10 RC2 programs. Replacing RC2 trial 10 with the unchanged starter leaves the final median unchanged. RC2 trial 2 restarted after disk exhaustion before its first leg committed. Counting that trial at the starter instead reduces the final lead to 271.5 cycles.
- RC2 trials 9 and 10 had incomplete recovery traces. Both have three saved history entries and verified scores. Opening result timestamps survived in both. Across the other eight trials, two repair resumes produced zero repair evaluations. Missing trace details stay unknown.
- First gain means the first valid evaluation below the session's starting score. Final session scores come from host history. For RC0 the first changed result time is estimated by aligning candidate timestamps to a successful evaluation's elapsed time in the same session. RC2 uses the first result event on the session clock. Missing results are excluded from timing medians and counted as no observed success in deadline counts. The 60, 75 and 90 second checkpoints are exploratory.
- Distinct changes count unique archived file contents per session after excluding the starting file. Historical RC0 archive keys could collapse whitespace changes. Unarchived reads are not classified. Vector markers are a source heuristic, not proof of the executed path. The missing Python count uses shell errors in worker tool results.

## Refining one verified solution for 16 sessions

A later matched pilot gave all three workers the same 14,925-cycle program,
a first-session RC2 result. Its SHA-256 was
`14513099c7a9927994dd3cf2ce99cf68a2883ba1511be46e48dd6abb3cf14304`.
Each arm had up to 16 two-minute sessions, eight worker evaluations per
session and 272 total metered evaluations including host checks.

| Matched pilot | Session 3 | Session 8 | Session 16 |
|---|---:|---:|---:|
| NanoClimb | 12,355 | 9,722 | 5,187 |
| RC0 | 13,900 | 11,308 | 10,828 |
| RC2 | 11,899 | 4,939 | 4,382 |

RC2 finished ahead on this start. It saved 557 more cycles between
sessions eight and sixteen, while NanoClimb saved 4,535. A narrowing lead
can coexist with a steadily improving retained program.

### How often did RC2 repeat that result?

Three other pilots used the same starting bytes for plain RC2. Their
final scores were 2,187, **2,139** and 4,032 cycles. In the best run,
the worker kept multiple blocks in scratch memory across rounds and
scheduled independent work together. The score fell from 11,894 to
2,141 in session five. Session six was interrupted during verification
and counted against the limit. Session seven started at 2,141 and
reached 2,139. The [session histories](long-run.csv) leave the
interrupted score blank.

All six final programs reproduced on the frozen grader and passed the
separate developer suite. These selected runs share one starting file.
Only the matched pilot compared all three systems. The range of RC2
scores illustrates variability and does not establish a general ranking.

## Reproduce offline

[Session table](sessions.csv) · [Analysis script](analyze.py) · [Historical trial table](../guarded10/trials.csv)

Run `python3 -B experiments/results/rc0-rc2-history/analyze.py` for the aggregate counts. With the original private logs available, add `--rebuild` to regenerate the CSV and check score continuity against archived evaluations. Blank timing and vector fields indicate missing observations. Neither mode executes candidate code or contacts a model.
