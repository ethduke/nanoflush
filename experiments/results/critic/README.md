# Does an advisory critic improve VLIW results?

**Advisory review kept a faster file in all three long comparisons.**
Its three-session median was 13,420 cycles, 90.9% below strict review.
Both policies had the same one-session median of 147,734. Three repetitions
per condition are exploratory, and a high-variance result such as this
needs replication.

![VLIW comparison by model usage](comparison.png)

| Three-session measure | Strict | Advisory |
| --- | ---: | ---: |
| Retained cycles in trial order | 147,734 · 147,734 · 28,343 | 5,439* · 94,486 · 13,420 |
| Median best discovered | 12,865 | 13,420 |
| Median retained | 147,734 | 13,420 |
| Median retained at 1.656¢ of model use | 147,734 | 16,979 |
| Median model use per trial | 2.11¢ | 2.47¢ |
| Median elapsed seconds | 477 | 445 |

The strict workers found fast files. Across both tiers the strict critic
blocked seven of nine proposals. All seven subsequently passed fresh frozen
checks. The advisory critic objected six times in seven reviews. All six
candidate replays passed on their first attempt. No live run demonstrated
a repeated evaluator failure. The rejection path was tested with a mock.

![Trial scores and usage by role](retention.png)

\* One retained submission removed embedded tests. Counting only the last
promotion in each run that preserved the original test definitions gives
a more conservative three-session median of 94,486 for advisory and
147,734 for strict, a 36.0% reduction. The first advisory trial falls back
to the starter in that calculation. The integrity audit below explains why.

## Model usage

These 12 runs and 24 worker sessions used the ChatGPT subscription with no
API key or additional purchase. Standard Luna rates applied to completed calls
gave the following estimates. They include cached input discounts and the
cost of critic calls. The totals exclude unrelated sessions.

| Across both tiers | Strict | Advisory |
| --- | ---: | ---: |
| Worker input tokens, including cache | 3,296,152 | 3,913,132 |
| Cached input tokens | 3,115,060 | 3,717,413 |
| Worker output tokens | 53,544 | 56,877 |
| Worker API equivalent | $0.07603 | $0.08518 |
| Critic API equivalent | $0.00989 | $0.00644 |
| Combined API equivalent | $0.08592 | $0.09162 |

The total was $0.17754 equivalent. There were 362 completed worker calls
and 15 starts without final token counts. The estimate can understate usage
for those interrupted calls. The account-wide meter went from 22% to 27%
used during the comparison. Other sessions contributed to that change.
The local account snapshots and chart remain under
`experiments/out/vliw-critic/`.

## What changed

Both arms used nanoflush `e3c26ca` with the same critic prompt, search
configuration and machine notes. The [strict build](strict.patch) required a
positive verdict. The [advisory build](advisory.patch) replayed objections
using the configured evaluator in clean copies. It vetoed only for two
candidate failures with the same ordinary nonzero exit status separated
by a successful incumbent evaluation. Failed or malformed critic replies
were advisory. The same paired score and rules checks applied to both builds.
The patches and their SHA-256 values in [trials.csv](trials.csv) pin the
experiment independently of subsequent edits to the working tree.

Three pairs each ran with one session and three pairs with three sessions.
Within a pair, strict and advisory used separate workspaces concurrently.
These were fresh model runs with different trajectories, without shared
random seeds. The primary outcome was the median of the retained scores
after three sessions. Every session had one GPT-6 Luna worker, medium
reasoning, up to two minutes and at most eight worker evaluations.
Review and grading could extend wall time. Each fresh evaluation used eight
random cases on the frozen simulator.

## Integrity checks

The [fresh validation](validation.csv) includes each final file and the
archived files associated with promotions or rejections. The
[archive audit](archive_discrepancies.csv) flags cases where the verdict
score differed from the archived hash's score. The audit checked both
candidate files and compared the four paired reads with the frozen grader.
All three conflicts involved promotions. In each case the four paired scores
matched the archived file. The final comparison uses the re-evaluated retained artifact.

The task asked workers to leave tests unchanged. Grading used immutable
tests outside the submission, but the submission file itself also contained
developer tests. After the runs, [a syntax-tree check](../../vliw_rules.py)
compared the embedded test class and helper to the starter. The live runs
did not enforce this additional rule. The trial plot flags any altered
retained file. The [session ledger](decisions.csv) also records the last
promotion that preserved those definitions in each trial. This is a
sensitivity check on the observed files. An enforced rule would change
subsequent search trajectories.

The 5,439-cycle submission in advisory trial 1 removed both definitions.
For a separate check, I copied its kernel into the starter while retaining
the original imports, test helper and test class. It still scored 5,439 on
eight fresh frozen cases, and all three embedded tests passed. This check
did not replace the original submission or alter the trial score.

## Reading the data

The [observations](observations.csv) and [discovery curves](curves.csv)
follow the best worker score available at each logged pool cost, including
rejected files. The [retained curves](retained_curves.csv) credit changes
only at session completion after review. Each tier stops at the lowest
final model use among its trials. Use the [summary](summary.csv) for
full-run medians. The endpoint and the final median answer different questions.

See the [experiment commands](../../README.md#isolate-the-critic-policy)
and the [earlier three-build pilot](../luna-vliw/README.md). The earlier
runs provide context only. Their trials do not enter these estimates.
