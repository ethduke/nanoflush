# nanoflush roadmap

`nanoflush` is a fork of [paradigmxyz/nanoclimb](https://github.com/paradigmxyz/nanoclimb)
v0.4.0. The goal is a same-plumbing comparison between nanoclimb's relay method and the
Fork-and-Flush / SwarmEvolve method, with each rule of the latter behind its own flag. With no
fork flag set, behaviour is upstream's.

## Done

| Rule | Flag | Where |
| :--- | :--- | :--- |
| Curated kit in every fresh branch | `--kit DIR` | `workspace.rs` `stage_readonly_kit`; `runner.rs` `stage_clean_leg`, `build_worker_prompt` |
| Promotion only on a paired gain | `--paired-reads K`, `--promote-bar PERCENT` | `eval.rs` `evaluate_paired`; `runner.rs` `run_paired_gate`, `complete_assigned_leg`, `verify_and_promote_inflight_candidates` |
| Fixed leg budgets instead of the referee | `--evals-per-leg N`, `--leg-minutes M` | `eval.rs` `LegEvalControl`; `agent.rs` `stop_flag`; `runner.rs` `execute_single_leg_turn`, `harvest_leg_candidates` |
| One evaluation budget for the whole run | `--eval-budget N` | `eval.rs` `EvalMeter`; `runner.rs` `acquire_next_leg`, `hold_leg_evals`, `leg_host_eval_reserve` |
| No numeric stretch target | `--no-hint` | `runner.rs` `execute_assigned_leg` |
| Every candidate kept, by mechanism | `--archive` | `archive.rs`; `eval.rs` `execute_worker_eval_against_dirs`; `runner.rs` `stage_clean_leg`, `complete_assigned_leg` |
| Merge legs | `--merge-every M` | `archive.rs` `pick_merge_parent`; `runner.rs` `execute_assigned_leg`, `build_merge_prompt_block`; `workspace.rs` `KitExtra` |
| Advisory critic with evaluator replay | `--verifier` | `verifier.rs`; `runner.rs` `run_paired_gate` |
| Rules command before promotion | `--rules-cmd CMD` | `eval.rs` `check_rules_clean`; `runner.rs` `run_rules_check`, both promotion sites |
| One switch per method | `--method fork-and-flush`, `--method swarm-evolve` | `settings.rs` `ForkSettings::expand_presets`; `cli.rs` `fork_settings_from_flags` |
| Synchronized fork rounds | `--fork K` | `runner.rs` `run_fork_rounds`, `execute_branch`; `cli.rs` `check_fork_mode` |
| Solo phase between fork rounds | `--fork-solo N` | `runner.rs` `run_solo_phase` |
| Forks that keep the conversation | `--fork-keep-context` | `lineage.rs`; `runner.rs` `stage_clean_leg`; `agent.rs` `AgentLine::InterruptedTurn` |
| Finished legs kept across a kill | — (always on) | `runner/round.rs`; `runner.rs` `RunState::open_round` |
| Best files and `state.json` change in one step | — (always on) | `promotion.rs`; `runner.rs` `finish_interrupted_writes` |
| Rules recorded and kept across resumes | `--change-rules` | `settings.rs`; `cli.rs` `resolve_fork_settings`; `runner.rs` `RunState::fork_settings` |
| Evaluator noise measured, not guessed | `--noise-reads N` | `runner.rs` `calibrate_noise`, `NoiseEstimate` |
| Something noisy to test against | — | `examples/toy-schedule-noisy` |

## Not built yet

Each item is meant to stay opt-in and to be testable through the mock-`nanocode` tests in
`tests/end_to_end.rs`. Suggested order is top to bottom.

### Known limits of the budgets that are built

- `--eval-budget` counts invocations, not evaluator seconds. An evaluator with very uneven run time still makes arms unequal in wall-clock.
- A gate round beyond the first in one leg (the incumbent moved while the reads ran) and a second harvest source are paid from the free part of the budget; when none is left the candidate is not promoted.
- An in-flight seed promotion is skipped, not queued, when the free budget cannot pay for it; the owning leg's reservation still covers the candidate at leg end.
- `--eval-budget` is recorded with the other rules and reused on resume. Given alone on a resumed run it changes the budget and keeps every recorded rule (no `--change-rules` needed).
- Under `--evals-per-leg`, a leg whose only evaluated candidate is its unchanged seed spends no verification read on it.

### 1. Re-read the incumbent itself (rest of the paired-mean work)

With the gate on, the score recorded for a promoted candidate is now the mean of its `K` paired
reads (`runner.rs` `promoted_score`), on both promotion paths; `leg_best_score` in the leg record
stays the single screen read. What is left:

- **The baseline is still one read** (`setup.rs`), so until the first promotion the single-eval
  screen compares against one read. `--noise-reads` measures the spread but does not replace the
  recorded score with the mean.
- **The single-eval screen is still there.** A candidate must beat the recorded score on one read
  before the gate is consulted; with the recorded score now a mean this is roughly a coin flip
  for a no-change candidate, and a small true gain can still lose it. A screen that allows for
  the measured noise is the next step.
- **`incumbent_score` is no longer monotone under the gate**: a promoted candidate's mean can be
  worse than the lucky single read it replaces. The stall counters treat any promotion as
  progress, but the score history fed to the stretch hint (`build_slot_assignment`) can now go
  the wrong way; use `--no-hint` with the gate on a noisy evaluator.
- **The final comparison between arms** still needs both bests re-read the same number of times;
  `nanoflush eval --best` gives one read.

### Known limits of the fork rounds

- **The schedule approximates the paper.** The Fork-and-Flush paper (arXiv 2610.07447) forks at 0%,
  33% and 66% of the budget, and one leader works alone between forks. `--fork-solo N` adds that
  phase, but the length of a cycle comes from the session limits, not from a share of the budget.
  For three cycles with `--fork 4`, use `--legs 15` (four branches and one solo session each).
- **The leader starts with a clean context.** It gets the winning file, not the winning branch's
  conversation. The paper does not settle this point in the parts we read.
- **`--fork-solo` needs a session budget.** Without `--evals-per-leg` or `--leg-minutes`, the solo
  session can end at the worker's first wrap-up. With one, the worker is resumed, but a resumed
  turn without any tool call still ends the session early. Check `worker_evals` in `state.json`.
- **A solo session counts as one leg.** It can use `N` times the evaluations and dollars of a branch,
  so compare arms by `--eval-budget` or `--budget-usd`, not by `--legs`.
- **No preset enables it.** `--method fork-and-flush` keeps its meaning, so recorded runs and
  published arms stay comparable. Pass `--fork K` as well.
- **Branches are ranked by one verified read.** With `--paired-reads` the best one is then read
  against the seed. If it is refused, the next one is tried. On a noisy evaluator a lucky read can
  still decide the order.
- **A round can be short.** It starts with the branches that the leg, dollar and evaluation budgets
  can pay for. Under `--budget-usd` each branch gets at most an equal share of what is left.
  The coming solo session counts as `N` shares.
- **Evaluations are not shared out.** Under `--eval-budget` alone an early branch can use reads that
  a later one needed. Set `--evals-per-leg` as well.
- Greedy mode only. `fork_round` in `state.json` and `history.jsonl` groups the legs of a round,
  listed from the best verified score down.

### What survives a kill

`state.json` is replaced by one rename, and that rename decides everything else.

- **Finished branches.** `open_round` in `state.json` holds a round from its first branch until it
  closes. A branch is saved when its worker is done, and again when its best candidate is verified; the
  files stay in `scratch/`. A kill during the verification repeats only that read. A
  resumed run starts only the unfinished branches again, from the same seed and with the same leg
  numbers. Promotion still waits for the whole round. A solo phase is saved the same way.
- **Plain sessions.** With one worker and no `--fork`, every session is saved like a round of one leg,
  so a kill leaves no gap in the leg numbers.
- **Promotions.** The new files are written to `best.next/`, then `state.json` records their
  fingerprint (`incumbent_files`), then they are copied to `best/` and the workspace. The next run
  finishes or drops an interrupted copy. `nanoflush eval --best` reads the right files either way.
- **Budgets.** While a run goes on, `usage.json` holds what it has spent. An evaluation is written
  there before the evaluator starts, and the cost of a model call as soon as nanocode reports it. The
  next start adds what `state.json` lacks, so `--eval-budget` and `--budget-usd` also hold for a run
  that is killed again and again, in every mode. RC2's repair read is a reservation: it is written
  down when it is used, and a kill before that frees it.
- `nanoflush status` lists the finished and unfinished legs of an open round, and counts everything
  spent so far, running sessions included. `unfinished_spend_usd` is the part of `total_spent_usd` that
  belongs to killed or failed sessions and is in no leg record.

Known limits:

- **A model call that the kill cut off has no price.** nanocode announces a call when it starts and
  gives the cost when it ends. `unpriced_calls` says how many are missing from `total_spent_usd`,
  usually one per running worker and kill. A session stopped by its own time limit loses its last
  call in the same way, and that is not listed.
- **Dollars are as good as nanocode's events.** Without a reported cost the price is estimated from the
  tokens. Failed calls carry no cost, and nanoflush does not read those of context compactions, so
  a kill in the middle of a turn misses what they cost.
- **An evaluation can be counted and not made** if the kill comes between the two.
- **A kill costs budget.** A branch that runs again gets its full `--evals-per-leg`, but the run has less
  left than one that was never killed, and can end with fewer legs. The dollars that are left are
  shared among the branches that start again. If a better candidate still needs reads that the budget
  no longer has, the run stops and keeps it for a start with a higher `--eval-budget`.
- **`--legs` counts launches of one invocation.** Branches that run again count, kept ones do not.
  To repeat an exact total, pass what is left. If only the closing of a round is left, add a
  `--budget-usd` that is already spent.
- **A round closes with the branches it has** if the best file or the rules changed since the kill, or
  if a budget cannot pay for the others.
- **Swarm legs are not saved.** With `--workers 2` or more and no `--fork`, or with
  `--swarm-mode isolated`, a leg is lost if the kill comes before it is settled, also while its
  finished candidate is verified. The best file stays as it was, and the leg number is skipped in
  the ledger.
- **The worker can outlive the runner** and keep spending until it stops by itself, which nobody
  counts. A leg that runs again gets a new folder, so the old worker cannot submit to it. With
  `--fork-keep-context` the folder is always the same: stop the old worker before you resume.
- **An archive verdict can be missing** if the kill comes between `state.json` and `archive.jsonl`.
  With `--archive`, a branch that runs again also sees what its siblings have tried.
- **A process kill, not a power cut.** Nothing is flushed to disk with `fsync`.

### Known limits of `--fork-keep-context`

It exists for the fork-only arm of an ablation, not as a better way to search.

- **One branch at a time.** nanocode ties a session to the absolute path of its workspace and
  checksums the session log, so a copy cannot be resumed in another folder. All sessions of the run
  use `scratch/leg-lineage`, and `.nanoflush/lineage` holds the leader's files and session log.
- **Sessions continue the leader's files, not the best file.** The conversation describes the
  former. They differ when the last edit was worse, or was not evaluated.
- **A round without an improvement keeps the old leader.** The solo session always becomes the
  leader, even if it improved nothing.
- **An interrupted turn is finished first.** A session killed at its limit completes that turn when
  it is resumed, before it reads the new prompt. nanocode reports it on stderr. The runner counts
  its cost, and the session limits apply to it.
- Not available with `--rc2`.

### Known limits of the archive, merge legs and verifier

- **Mechanism labels are the worker's own words.** Two workers can name one idea differently, and
  an unlabelled candidate lands in `unlabelled`. A model call that normalises labels would fix
  this; nothing does today.
- **A merge parent need not have passed the gate.** In greedy mode only the incumbent line ever
  passes it, so the second parent is the best single-read candidate of another mechanism.
- **Merge scheduling is a fixed period** (`leg % M == 0`); it does not look at stalls.
- **The archive is never pruned**, and the digest is rebuilt from the whole file at every leg start.
- **The verifier sees a line diff** of each kept file against the incumbent (3 lines of context),
  the candidate in full when it is under 6,000 characters, and the `--rules-cmd` text when set;
  40,000 characters in all. A call that returns no reply is tried once more; a reply is final.
- **The verifier is tested on the end-of-leg path only.** The in-flight promotion path calls the
  same function but has no test of its own with `--verifier`.

### Known limits of the presets, the rules command and the recorded rules

- **The preset defaults are placeholders** (`K = 4`, bar `1%`, `8` evaluations per leg, merge
  every `3` legs), and so is the split of rules between the two methods. Both are one edit in
  `settings.rs` once the author confirms them.
- **A preset cannot be contradicted, only overridden by number.** There are no "off" flags, so
  `--method swarm-evolve` without the verifier is not expressible; use the per-rule flags.
- **`--rules-cmd` is not an evaluation**: it is not counted against `--eval-budget`, and it shares
  the evaluator's timeout.
- **Changing rules mid-run is all-or-nothing.** `--change-rules` replaces the whole recorded set
  with what the flags say; a rule not repeated is switched off. Every change (also a new
  `--eval-budget`) is appended to `history.jsonl` as an `"event": "rules_changed"` line with
  `after_leg`, `from` and `to`.
- **`--rules-cmd` must pass on the current best** before any leg starts; otherwise the run stops
  with a usage error. This catches a mistyped command, which would look like a violation on
  every leg. The worker is still not told that a rules command exists.
- **`--noise-reads` changes no decision.** It records the spread of `N` reads of the current best
  and, with the gate on, prints the chance that a no-change candidate clears it (normal
  approximation, given that the candidate reached the gate). Choosing `K` and the bar from it is
  left to the operator; the presets ignore it. Its reads are not counted against `--eval-budget`.
- **Gate refusals are remembered** in `state.json` (`refused_pairs`: candidate and incumbent
  fingerprints). The same candidate is not read against the same incumbent again, at leg end,
  mid-leg or as a copy handed in by a later leg. A refusal counts when complete paired reads fail the gain
  threshold or a critic objection reproduces an evaluator failure. Inconclusive objections
  do not count. Existing runs keep their historical refusals. Start fresh to compare policies.
- **A merge leg's second parent** is never a candidate the rules command refused, nor a former
  incumbent. A candidate refused by the paired gate can still serve as a merge parent. Check replay evidence before reusing it.
- **Archive verdicts** now come from both promotion paths and keep `gate_rejected` and
  `rules_rejected` apart. The digest still ranks mechanisms by their best single worker read.
- **A fixed-budget leg whose worker never evaluates** is resumed until the leg timeout or its
  cost cap, because only evaluations or minutes end such a leg. Found while writing the preset
  test; pair `--evals-per-leg` with `--leg-minutes` on real runs.

### 2. One promotion pipeline (refactor)

Promotion is decided in two places with slightly different bookkeeping
(`complete_assigned_leg` and `verify_and_promote_inflight_candidates`). The paired gate is wired
into both by hand (the verifier rides inside `run_paired_gate`, so it needed no third wiring).
The rules command is now wired into both by hand as well. Pull the sequence
"screen → rules → paired reads → verifier → verdict" into one function that both call, returning a
verdict tied to the parent fingerprint as `GateVerdict` does now.

## Surprises in the upstream code

- **Three single reads decide everything.** A candidate is read once by the worker shim, once
  more at harvest, and that second number becomes the incumbent score. There is no repeat, no
  tolerance beyond `1e-9`, and the baseline is one read as well.
- **Worker evaluations are unmetered.** There is no count limit and no cost; a worker can call
  the shim as often and as concurrently as it likes.
- **Without the referee a leg is one turn.** `--no-referee` does not mean "run to the cap"; the
  leg ends when the worker stops talking.
- **Greedy island directories go stale.** In greedy mode a global promotion (and every in-flight
  promotion) updates the island's `best_score` / `best_hash` in `state.json` without copying the
  files into `islands/island-NN/best/`. Nothing reads those directories in greedy mode, so it is
  harmless upstream, but they cannot be trusted as "this slot's best" for merge legs. The paired
  gate therefore only uses island directories as parents in isolated mode.
- **Only the best file survives a leg.** Everything else, including why a candidate failed, is
  gone when the leg is wiped; failed evaluations are not logged anywhere.
- **Candidate identity is a whitespace-insensitive 64-bit FNV hash of the keep files**
  (`workspace.rs` `hash_keep_files`), and a failed hash is silently `0`. A comment changes it.
- **`history.jsonl` used to hold only leg records.** With the gate on it now also holds
  `"event": "paired_gate"` lines; anything that parses it should skip lines with an `event` key.
- **Leg numbers are not tied to slots.** Which slot draws leg 1 depends on thread start order, so
  tests must identify legs by island, not number.
- **Dead read-only helper.** `workspace.rs` `make_tree_readonly` is compiled only on non-unix, and
  its directory helper sits behind `cfg(all(unix, not(unix)))`, which is never true. The kit uses
  its own sealer (`stage_readonly_kit`).
- **`init` accepts run-only flags and ignores them** (the allowed-flag list is shared), so
  `--kit` or `--paired-reads` on `nanoflush init` does nothing and says nothing.

## RC2

Use `--rc2` on a new run. The flag enables the archive. All other search flags keep their existing meanings.
For an isolated comparison, use the same build, task, model, budget and review settings for both arms.
Enable `--rc2` in only one arm. Start each arm in a separate workspace.

- The worker gets a local Python alias in its session folder. The host installation stays unchanged.
- The evaluator takes a snapshot before it checks for duplicates. The fingerprint includes file lengths and all bytes, including indentation. The check covers the seed and all attempts in that session. A failed attempt also counts as a repeat. For a noisy score, use paired checks at promotion. The 64-bit fingerprints can collide.
- The archive lists the last error for up to three different methods. A later valid evaluation with the same label clears the error. The worker can inspect one failed program in `kit/failed_attempt/` if its exact fingerprint matches the record. The runner never promotes that copy directly.
- For text files, a merge parent must contribute a line missing from both the initial program and the current seed. This check ignores blank lines, leading and trailing whitespace and lines that start with `#` or `//`. It can miss useful changes in line order or indentation. It does not establish that a merge will help.
- Two consecutive evaluations that each fail to improve the session best by at least 1% trigger a request for a different design. This advice does not change the promotion threshold.

### Adaptive recovery

- RC2 checks for unresolved failures in the final quarter of a session, up to 30 seconds. A valid result clears the failure even if the score did not improve. The runner waits for pending evaluations. For parallel calls it uses the most recently submitted result.
- A worker with a valid result can continue through the time limit. If a failure remains, the runner can interrupt the worker once and resume the same session with the evaluator error. This requires a session ID, time and model budget. An interrupted model call can lack a final usage report.
- With `--evals-per-leg N` and N greater than one, the last evaluation is available only if the previous evaluation failed. A valid result on attempt N−1 ends the session. A one-evaluation limit still permits one normal attempt. Without a session limit the worker has no fixed attempt count.
- With `--eval-budget`, RC2 sets aside a repair read per active worker when the pool has room for that read and at least one search attempt. It releases unused reservations. This does not increase the run budget or use the allowance for host verification.
- The next session on the same island can inspect an unsubmitted edit in `kit/unfinished/`. Only regular submission files are copied. This draft is separate from scored candidates and cannot replace the verified seed through this handoff. The next session replaces or clears the draft.
