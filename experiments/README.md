# Comparing three builds on Anthropic VLIW

See [Preliminary Results v0.1](https://huggingface.co/datasets/ethduke/nanoflush-vliw) for the comparison with protected tests and advisory review. The original trial IDs `before-review` and `after-review` refer to nanoflush RC0 and nanoflush RC1 respectively.

The pilot tests whether nanoflush RC1 finds a faster **correct** kernel at a
similar model cost. Every run starts from the original 147,734-cycle kernel.
See the [Luna pilot results](results/luna-vliw/README.md) for the measured
scores, usage curves and verifier audit.

| Build | Revision | Search rules |
| --- | --- | --- |
| Upstream nanoclimb | `bd6ecb1` | Original relay, hints and referee |
| nanoflush RC0 | `fac7552` | Fork-and-Flush and SwarmEvolve |
| nanoflush RC1 | `e3c26ca` | Same flags as RC0 |

Both forks already include the verifier. The comparison measures the review
changes together, including refusal tracking, merge parent selection, paired
means and verifier changes. It cannot isolate the verifier's effect. Only the
forks receive the [machine notes](kits/vliw/MACHINE.md), which restate the public
rules. All builds use the same task, goal, worker model, thinking effort and
budget per run. The two fork builds use 8 evaluations or 2 minutes per leg,
4 paired reads, a strictly positive gain with a 0% minimum, and a merge attempt
every third leg. Noise calibration is off. VLIW has little score noise, so a
difference from paired averaging alone is unlikely.

## Prepare and check without inference

Run these commands from the repository root with Python 3.12+, Git and Rust
1.97+. Plotting also needs matplotlib.

```sh
sh experiments/build_metered.sh
python3 experiments/prepare_vliw.py
cfg=experiments/arms.vliw.toml
python3 experiments/run_arms.py build "$cfg"
python3 experiments/run_arms.py check "$cfg"
python3 experiments/run_arms.py plan "$cfg"
python3 experiments/run_arms.py run "$cfg" --dry-run
```

The preparation script exports [the original task at a pinned revision](https://github.com/anthropics/original_performance_takehome/tree/5452f74bd977807ac2e74f3d29432b9df6f25197)
under `experiments/out/`. Only `perf_takehome.py` is kept. The wrapper calls the
frozen submission test's kernel check on eight fresh random inputs and takes
the largest cycle count. A wrong output fails the evaluation. The official
speed thresholds would reject the starter, so they are omitted. The wrapper
is local because Paradigm's plans refer to an external `nc-vliw-eval` binary.
Review winning code for test manipulation before claiming a result.

`build` exports Git commits and builds separate release binaries. `check` uses
a disabled agent in disposable workspaces and prints each starter and fresh
`eval --best` result. Expect 147734 throughout. `plan` and `--dry-run` do not
call models. Model authentication is outside these checks.

## Low-cost pilot

The [metering patch](nanocode-events.patch) restores a JSON event stream
in a local copy of nanocode at `ef8a70531bbd`. The stock client emits plain
text and fails to report usage for the runner's `exec --json` invocation.
`build_metered.sh` downloads the pinned source into `out/reference`, applies
only the event printer patch, fetches locked dependencies and builds offline.
It writes `out/bin/nanocode-metered` separately from the login client. All
three unmodified Rust runner revisions use this same binary. The launcher
removes the unsupported CLI argument, enables the event printer, disables
duplicate requests and passes the original session, model, tool, text and
terminal events through. The usage stream includes input, cached input and
output token counts. `run_arms.py` excludes unmetered trials.

[arms.vliw.toml](arms.vliw.toml) uses `gpt-6-luna`, the least expensive Codex
model listed by the tested nanocode CLI according to the three runners'
built-in token rates. The amounts below are **model-equivalent USD**. They
do not predict a subscription invoice, available quota or model entitlement.

| Tier | Workers per run | Sessions | Model USD ceiling | Repeats per build |
| --- | ---: | ---: | ---: | ---: |
| solo-1 | 1 | 1 | $1 | 3 |
| solo-3 | 1 | 3 | $3 | 3 |
| 2-agent, disabled | 2 | 3 | $3 shared | 0 |

Each session gets up to 120 seconds of worker time. Both forks also have
an eight-evaluation limit. Referee and verifier calls, final checks and
setup can extend elapsed time. The budget numbers are fallback limits.
Interpret comparisons by the actual usage and session count. A short
session can end without a valid candidate. In that case the starter or
previous incumbent counts. A merge requires an eligible archived parent.
The common $1.25 per-leg ceiling lowers the minimum budget to launch a
new session to $0.25, allowing the two small budget tiers to start.

The tested nanocode binary reports 0.7.0 (artifact `ef8a70531bbd`). Its CLI
rejects the runners' default `--direct-tools` argument. All three use
`--code-mode` to suppress it and pass `--no-tempo-tools`. The staged Mac
binary can be selected with `export PATH="$PWD/experiments/out/bin:$PATH"`.
Other machines need a compatible [nanocode installation](https://github.com/nanocodexyz/nanocode).
It is a third-party client with [its own sign-in](https://github.com/nanocodexyz/nanocode/blob/ef8a70531bbd/crates/backends/codex/client/src/auth/mod.rs).
Check provider terms and model availability before using `/login codex` in
nanocode. A signed-in Codex CLI alone does not establish this access.

The VLIW config uses [subscription_nanocode.py](subscription_nanocode.py).
It checks for a ChatGPT login, pins Luna at standard speed, rejects gateway
flags, excludes API keys from the child environment and disables Tempo tools.
Run `experiments/subscription_nanocode.py --check` to verify the local login
format without sending a request. This cannot verify the account's remaining
allowance, token validity or automatic credit reload settings. Check those in
ChatGPT Settings → Usage before starting a batch. If a request hits a limit,
wait for the allowance to reset.

### Live commands consume quota or money

Only run a tier once its budget and account have been approved. The runner
checks planned budgets against `--max-spend` before launch. In-flight calls,
verifier calls and provider accounting can cause overshoot. The check is
not a provider-side billing cap. The measured pilot ran each repetition as
a concurrent group of three, one independent trial per build. A serial run
stops on the first error. A partial run directory is skipped on restart.
Inspect its log and account for any spend before retrying. Use a fresh output
directory when changing the model, task, kit or search rules.

```sh
cfg=experiments/arms.vliw.toml
for tier in solo-1 solo-3; do
  for rep in 1 2 3; do
    python3 -B experiments/run_arms.py run "$cfg" --tier "$tier" --rep "$rep" --parallel 3 --max-spend 9 || break 2
  done
done
python3 -B experiments/run_arms.py plot "$cfg"
python3 -B experiments/vliw_verify.py "$cfg"
python3 -B experiments/vliw_report.py "$cfg"
```

Weekly usage must be checked separately. The ChatGPT account display has
whole-percent resolution and includes activity outside the benchmark.
The Codex session logged usage before each group, approximately once per
minute while running, and at completion. Only groups with available included
usage, at least 15% weekly headroom and no purchased credit balance started.
The shell loop above cannot query those account settings.

## Decide what the results mean

Use the median fresh final score at solo-3 as the primary outcome. Report
RC1's percentage reduction against **each** other build as
`100 * (other median - RC1 median) / other median`. Show all repetitions,
actual estimated spend, elapsed time, completed legs, merges and verifier
kills/errors. Compare the two forks separately from the upstream result.
Treat a lower median against both at comparable spend as a reason to repeat
on independent runs. Three trials are exploratory. Inspect failures, large
spend differences and invalid kernels before interpreting a ranking.

`plot` writes `results.csv` and `comparison.png` under the configured output
directory. The VLIW-specific report replaces that generic plot with two panels.
The left panel uses the best valid worker observation so far for each
three-session trial, including rejected proposals. It aligns trials by
running maximum of logged pool spend, stopping at the lowest final spend.
The right panel uses rechecked retained files. `trials.csv` separates worker
token counts from runner-estimated total spend, which also includes auxiliary
calls. `worker_calls_unfinished` counts starts without a completion or failure
event. These calls lack final token counts. `observations.csv`, `curves.csv`
and `summary.csv` support the figure. `vliw_verify.py` rechecks retained
kernels and rejected archive entries in clean directories. Results are
cached in `kernel_checks.jsonl` and summarized in `validation.csv`. Conflicts
between verdict hashes and logged scores go in `archive_discrepancies.csv`.
When `weekly.jsonl` is present, the report also creates `weekly.png` and
`weekly.csv` with the time, percentage used and stage of each observation.
`score` rechecks completed runs without model calls. Rechecking overwrites previous
final reads. Failed, empty or unmetered runs cannot become successful results.
`evals_used` is available on the forks only. Per-run folders retain commands,
logs, metadata and best files. Keep generated solutions local.

## Reproduce the historical reference

[Paradigm's article](https://www.paradigm.xyz/writing/swarm-scaling-laws)
used Opus 5.5. Download `experimental-runs.zip` from the
[public release](https://github.com/paradigmxyz/nanoclimb/releases/tag/experimental-runs-v1)
and run `python3 experiments/vliw_reference.py /path/to/experimental-runs.zip`.
The script verifies the release SHA-256 and reads the unified evaluation table
without extracting transcripts. It writes `out/reference/reference.csv` and
`reference.png`. The cohorts are the 20 SS short relays and 8 W04 swarms
in `04-v4-scaling-law-opus55`. Each point takes the best valid evaluation
within budget for each pool, then the median across pools.

| Shared budget | One worker | Four workers |
| --- | ---: | ---: |
| $20 | 954.5 | 978 |
| $40 | 924 | 960.5 |
| $80 | 907.5 | 952 |

These historical checkpoints motivate starting with one worker. They use a
different model and reflect the best observed evaluation. The local primary
outcome is the rechecked file retained after promotion gates. Do not pool
the historical scores with local trials.

## Other tasks

Copy [arms.example.toml](arms.example.toml) for another task. Paths are
relative to the config. The deterministic and noisy toy configurations
each target $27. The noisy toy is useful for investigating paired reads.
Those older configurations use their own pinned builds and model settings.

## Isolate the critic policy

The [critic experiment](arms.critic.toml) compares two policies at the same
commit. The [strict patch](results/critic/strict.patch) changes the last
sentence of the critic prompt to describe a recommendation. The
[advisory patch](results/critic/advisory.patch) uses that identical prompt
and changes how the host handles the answer. Build and trial metadata
record the SHA-256 of the applied patch. The test uses the same public
machine notes, goal, model, worker limits and search settings on both sides.

Prepare the pinned task and metered client as above. Use a new output
directory for each new batch and check subscription availability before
each pair. The live loop below consumes model quota. Its model-equivalent
budget parameter cannot enforce a provider billing limit.

```sh
cfg=experiments/arms.critic.toml
python3 -B experiments/run_arms.py build "$cfg"
python3 -B experiments/run_arms.py check "$cfg"
python3 -B experiments/run_arms.py plan "$cfg"
for tier in solo-1 solo-3; do
  for rep in 1 2 3; do
    python3 -B experiments/run_arms.py run "$cfg" --tier "$tier" --rep "$rep" --parallel 2 --max-spend 6 || break 2
  done
done
```

To audit and plot existing runs without invoking models, use the following.

```sh
cfg=experiments/arms.critic.toml
python3 -B experiments/vliw_verify.py "$cfg"
python3 -B experiments/vliw_report.py "$cfg"
python3 -B experiments/critic_report.py "$cfg"
```

The primary outcome is the three-session median retained score. Each
trial begins with the same starter. Keep trials with no improvement in
the median. Report aggregate completed-call estimates including the
critic. Worker token counts exclude the critic. Cached inputs are already
part of the input total. Weekly percentages include unrelated sessions
and are unsuitable for allocating usage by trial.

The supplementary report reconstructs the incumbent after each completed
session in `decisions.csv`. The `retained_curves.csv` series credits changes
at the end of that session, including its review cost. Both these curves
and the discovery curves stop at the smallest completed trial total for
the tier. See the [critic results](results/critic/README.md) for the
per-trial scores and usage.

### Embedded test integrity

The frozen evaluator imports `KernelBuilder` from `perf_takehome.py`. It
runs its own tests, so it cannot detect deletion of the separate developer
tests inside that file. The audit checks the syntax trees of `Tests` and
`do_kernel_test` against the pinned starter. This detects changed or missing
definitions, including duplicates. It does not establish that dependencies
are unchanged or that those tests pass at runtime.

For future VLIW runs, the same check can be enforced with `--rules-cmd`.
From the nanoflush repository root the rule command can be constructed as

```sh
rules="python3 -I -B '$PWD/experiments/vliw_rules.py' '$PWD/experiments/out/vliw-task/perf_takehome.py'"
```

Pass `--rules-cmd "$rules"` to each build using this guard. Both builds in
the critic comparison ran without it. The additional check is post-run
only, and does not change a recorded score.

## Three builds with protected tests and a common advisory critic

See the [guarded VLIW comparison](results/guarded/README.md). The
[plan](arms.guarded.toml) puts the same test checks in the host evaluator
for every build. A candidate that removes the tests cannot receive a
score, reach the critic, or seed another session. The host restores the
pinned task on every evaluation and overlays only `perf_takehome.py`.
The guard checks the frozen files and simulator, the original imports,
and the exact bytes of the embedded tests from `BASELINE` through EOF.
The compiler must still see the original test class and helper at module
scope. These checks enforce source preservation. They do not prove that
arbitrary Python code is safe or that intermediate debug values agree.

[prepare_guarded.py](prepare_guarded.py) uses the pinned advisory patch
from the critic experiment to generate the older builds' review adapters.
Files in the original repositories remain unchanged. NanoClimb lacks a
critic, so [its adapter](upstream_review.rs) runs only in the one-worker
experiment binary. It supplies the same four paired reads and runs the
same advisory review before an improvement is promoted. nanoflush
RC0 receives the newer critic and replay logic in its existing gate.
RC1 reuses the original advisory experiment patch. Patches are
identified by SHA-256 in [the trial data](results/guarded/trials.csv).

After building the metered client as described above, prepare and test
without any model calls.

```sh
cfg=experiments/arms.guarded.toml
python3 -B experiments/prepare_guarded.py
python3 -B experiments/run_arms.py build "$cfg"
python3 -B experiments/run_arms.py check "$cfg"
python3 -B experiments/check_guarded.py
python3 -B experiments/run_arms.py plan "$cfg"
python3 -B experiments/run_arms.py run "$cfg" --dry-run
```

The live command below starts one matched group and consumes quota.
For a new experiment choose a fresh output folder, check the account
before each group, and use repetitions 1 through 3 for each of `solo-1`
and `solo-3`. The respective group budget parameters are 3 and 9 in
runner units. They are safety limits on estimated model use.

```sh
python3 -B experiments/run_arms.py run "$cfg" --tier solo-1 --rep 1 --parallel 3 --max-spend 3
```

The following command rechecks archived and retained submissions and
creates the plots and tables without inference.

```sh
python3 -B experiments/guarded_report.py "$cfg"
```

The report uses the account snapshots in `weekly.jsonl` when present.
The runner does not provide these. During this batch the Codex host
sampled the account limits before each group, every minute during
execution, and on completion. Only aggregate usage from the runner
enters the score plots. Keep raw model logs and solutions local.

## VLIW replication with ten trials per build

The [replication protocol](results/guarded10/PLAN.md) defines the primary score.
This [configuration](arms.guarded10.toml) uses the same model, builds and tests as the pilot.
It starts ten new groups. Each group has one three-session trial per build.
The new analysis excludes all pilot trials.

Prepare the task and the metered client as for the pilot. Check the builds without model calls.

```sh
cfg=experiments/arms.guarded10.toml
python3 -B experiments/prepare_guarded.py
python3 -B experiments/run_arms.py build "$cfg"
python3 -B experiments/run_arms.py check "$cfg"
python3 -B experiments/run_arms.py plan "$cfg"
python3 -B experiments/run_arms.py run "$cfg" --dry-run
```

A live run uses model quota. The command below starts one group.
Check the account limits before each group. Use a different repetition number from 1 to 10 for each group.

```sh
python3 -B experiments/run_arms.py run "$cfg" --tier solo-3 --rep 1 --parallel 3 --max-spend 9
```

After all ten groups finish, check the saved programs and make the plots.

```sh
python3 -B experiments/guarded_report.py "$cfg"
```

The [analysis code](replication.py) pairs results by group number.
It checks for incomplete trials and duplicate sessions.
The two-sided sign tests exclude ties. The Holm correction covers both primary comparisons.
The middle 50% uses the inclusive quartiles in the Python statistics library.

The offline verification script in the separate replication dataset checks the published tables.
It also makes the plots without model calls. The client logs, account snapshots and programs stay local.

## Four arms: is it the fork, the flush, or both?

[arms.fourway.toml](arms.fourway.toml) follows the ablation of the Fork-and-Flush paper
(arXiv 2610.07447) on the guarded VLIW task. One build runs all arms with different flags.
No live run has been made yet.

| Arm | Sessions | Chat | Branches |
| --- | --- | --- | --- |
| `single` | 1 of 18 units | kept | no |
| `flush` | 3 of 6 units | cleared before each session | no |
| `fork` | 3 rounds of 4 branches (1 unit) and a solo session (2 units) | winner's chat continues | yes |
| `both` | as `fork` | cleared before each session | yes |

One unit is 8 evaluations or 2 minutes, whichever comes first. Every arm has a limit of 144
evaluations and 36 minutes. An arm sets its own session count with `legs`, which overrides the tier.

```sh
cfg=experiments/arms.fourway.toml
python3 -B experiments/prepare_guarded.py
python3 -B experiments/run_arms.py build "$cfg"
python3 -B experiments/run_arms.py check "$cfg"
python3 -B experiments/run_arms.py plan "$cfg"
python3 -B experiments/run_arms.py run "$cfg" --dry-run
```

Read this before a live run.

- **The arms have equal work limits, not equal cost.** A long conversation costs more per call.
  Dollars cannot be the unit here, because the runner starts no session with less than $0.25 left
  and a unit costs about a cent. Report `spent_usd` next to the score.
- **A session can end early.** A resumed turn without any tool call ends it. This hurts `single` most,
  because it has no second session. Compare `evals_used`, `elapsed_seconds` and `stop_reason`.
- **`both` clears the chat before the solo session too.** The paper does not say whether its leader
  keeps the winner's chat.
- **The schedule differs from the paper.** Its branches get about 72% of the budget. Here they get
  12 of 18 units, or 67%.
- **Ten runs per arm detect only large effects.** With the spread of the earlier trials, a 20% gain
  would be found about one time in three. Forty runs per arm would find it about four times in five.
