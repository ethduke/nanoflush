# VLIW replication protocol

This is a separate test of the [three-session pilot](../guarded/README.md).
We wrote this plan during the first group of trials.
We do not include the pilot trials in the new results.

## Procedure

1. Use the [same three builds and settings](../../arms.guarded10.toml).
2. Start ten groups of three independent trials. Rotate the order of the builds.
3. In each group, run one trial per build in a separate workspace.
4. Start each trial from the original program (147,734 cycles).
5. Use one worker for three sessions per trial. Allow 120 seconds per session.
6. Use the same model, advisory critic, test protection and four paired checks as in the pilot.
7. Check the subscription allowance before each group and during the run.
8. Check the final programs again with the original benchmark and the developer tests.

Keep a trial if the worker does not improve the program. Count the last valid program, including the initial program.
Record incomplete trials and any interruptions separately. Do not repeat a trial because of a poor score.

## Analysis

The primary result is the median cycle count of the ten final programs for each build.
Use a fresh benchmark check for each program. Fewer cycles are better.
Calculate the percentage reduction for RC1 against each other build.
Divide the difference between the two medians by the other build's median.

For each comparison, count wins, ties and losses in the same groups.
Report the two-sided exact sign test for the groups without a tie.
Apply the Holm correction to the two primary comparisons.
Report the range, the middle 50% of results and the sample standard deviation.
Show all ten results. A lower median alone does not establish consistent wins.

Repeat the comparison with the last program in each trial that passed both test suites.
If necessary, use the initial program. This is a separate check of the primary result.

Use the estimated cost of completed model calls at the same API rates as the pilot.
Include cached input discounts and all model roles. Show incomplete calls separately.
For an equal-use comparison, stop each curve at the lowest total estimate of the 30 trials.
Credit a retained program only after the session and review finish.
The weekly account meter includes unrelated tasks. Keep these measurements local.
