# The 10,616 → 2,734 cycle improvement from one architectural correction

A VLIW search run finished at **10,616 cycles**. During post-run analysis,
we gave each independent block its own scratch word for the value address.
The same scheduler then produced a correct **2,734-cycle** program, a
74.2% reduction. The 2,734 result came from an offline diagnostic edit
after the search. The agent's recorded score remains 10,616.

## Why a single register mattered

The kernel processed 256 elements in 32 blocks of eight. It had separate
workspaces for several blocks, but they all reused a single scratch word
for the address of their values. Each block read that address through its
last store. The scheduler had to delay the next write to the shared word
until those reads finished. This ordering constraint connected blocks
whose data could otherwise be processed independently.

In the retained schedule, scratch word 208 held the value address.
The first write was in bundle 17, the final read of that value was in
bundle 352, and the next write followed in bundle 353. We found 31 such
immediate reuses. A long lifetime alone does not prove that renaming
will help. We tested the hypothesis by changing the allocation.

## Controlled offline check

We started with two saved snapshots from the same run on the guarded
VLIW task. For each snapshot we kept the operations, scheduling algorithm
and grader fixed. Inside the block loop, before computing the input
addresses, we allocated a fresh scalar scratch word for the index address
(`ia`), the value address (`va`), both or neither. The value-only change
was one line, `va = self.alloc_scratch("private_va")`.

| Snapshot | Original | Private index address | Private value address | Both private |
|---|---:|---:|---:|---:|
| Session 8 | 11,097 | 11,097 | 2,854 | 2,854 |
| Session 16 | 10,616 | 10,616 | 2,734 | 2,734 |

All eight cases reproduced on repeat grading and passed the separate
developer tests. The index-only control left both scores unchanged.
The [measurement table](measurements.csv) includes SHA-256 fingerprints
of the exact files. Generated programs and raw worker logs remain local.

| Final snapshot | Original | Private value address |
|---|---:|---:|
| Scratch words allocated | 727 | 759 |
| Load slots used | 4,699 | 4,699 |
| Vector arithmetic slots used | 12,304 | 12,304 |
| Bundles issuing both loads and vector arithmetic | 1,128 | 2,532 |

The corrected schedule overlapped more of the same work at the cost of
32 additional scratch words. These are simulated cycles on one task.
Both snapshots came from the same search trajectory. This experiment
isolates a constraint in that program and leaves open whether agents can
reliably detect it on new starts.
