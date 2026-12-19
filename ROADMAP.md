# nanoflush roadmap

`nanoflush` is a local fork of [paradigmxyz/nanoclimb](https://github.com/paradigmxyz/nanoclimb)
v0.4.0. The goal is a same-plumbing comparison between nanoclimb's relay method and the
Fork-and-Flush / SwarmEvolve method, with each rule of the latter behind its own flag. With no
fork flag set, behaviour is upstream's.

## Done

| Rule | Flag | Where |
| :--- | :--- | :--- |
| Curated kit in every fresh branch | `--kit DIR` | `workspace.rs` `stage_readonly_kit`; `runner.rs` `stage_clean_leg`, `build_worker_prompt` |
| Promotion only on a paired gain | `--paired-reads K`, `--promote-bar PERCENT` | `eval.rs` `evaluate_paired`; `runner.rs` `run_paired_gate`, `complete_assigned_leg`, `verify_and_promote_inflight_candidates` |
| Something noisy to test against | — | `examples/toy-schedule-noisy` |

## Not built yet

Each item is meant to stay opt-in and to be testable through the mock-`nanocode` tests in
`tests/end_to_end.rs`. Suggested order is top to bottom: the first three are small and remove
confounds from any arm-against-arm run; the rest build on a shared "promotion pipeline".

### 1. Fixed per-leg budgets instead of the referee: `--evals-per-leg N`, `--leg-minutes M`

- **`src/eval.rs`** — `handle_ipc_eval_request` is the single choke point for worker-initiated
  evaluations. Count requests per leg there (the count belongs next to `spec` in
  `WorkerEvalServer::start`) and answer with a clear "evaluation budget used up" error once `N`
  is reached. Note that the server spawns one thread per request, so a worker may run several
  evaluations at once; the counter has to be atomic and decide before the evaluation starts.
- **`src/runner.rs`** — `execute_single_leg_turn` owns the turn loop. Two changes:
  1. A leg must end when the eval budget is used up. The cheapest signal is a flag the eval
     server sets and `pump_events` polls, next to the existing cost-cap check.
  2. A leg must *not* end early. Today, with `--no-referee`, the loop breaks with `"completed"`
     the first time the worker ends its turn (`if !opts.referee_enabled || session_id.is_none()`),
     and only the referee path resumes the session. A fixed-budget leg needs the
     `--resume` continuation decoupled from `referee_enabled`: resume until evals or minutes run
     out.
- **`src/agent.rs`** — `pump_events` / `StopReason`: add an `EvalBudgetReached` reason.
- **`src/cli.rs`** — `--leg-minutes` can reuse `leg_timeout_secs` (`--leg-timeout` already is a
  wall-clock limit, default 7200 s); the new part is that it becomes the *intended* end of the
  leg rather than a safety net. Both flags should imply `--no-referee`.
- **Prompt** — `build_worker_prompt` should state the budget when one is set (it currently says
  the session "can reset at any moment").

### 2. Global `--eval-budget N`

Evaluations happen in seven places, all through `eval.rs` `evaluate_clean`: the `init` baseline
(`setup.rs`), `--seed-dir` verification (`runner.rs` `ensure_islands_initialized`), the worker shim
(`eval.rs` `execute_worker_eval_against_dirs`), harvest verification (`runner.rs`
`harvest_leg_candidates`), in-flight verification (`verify_and_promote_inflight_candidates`), the
paired reads (`evaluate_paired`) and `nanoflush eval` (`cli.rs`).

- **`src/eval.rs`** — add a shared counter (an `Arc<AtomicU64>` handed to `evaluate_clean` callers,
  or carried inside `PoolEvalLogger`, which already travels to every worker eval server) and
  persist the running total in `state.json` so a resumed run keeps counting.
- **`src/runner.rs`** — `acquire_next_leg` must stop launching legs when the remaining budget
  cannot cover a leg (mirror the `BudgetGrant` logic used for USD), and the paired gate must
  reserve its `2K` reads before it starts.
- Decide up front whether host-side reads (harvest, gate) count against the budget. For a fair
  comparison they should: the gate is exactly where this method spends extra evaluations.

### 3. `--no-hint` (not in the original list; found while reading the code)

Every leg after the first gets a numeric stretch target from a model call
(`plan.rs` `select_target` → `referee.rs` `generate_dynamic_stretch_target`). Fork-and-Flush has
no such hint, so an arm that is meant to isolate one rule still differs from the hand-run method
by this one. A flag that forces `TargetChoice::Unhinted` on every leg is a few lines in
`plan.rs` / `runner.rs` `execute_assigned_leg` and removes that confound.

### 4. Re-baseline the incumbent on the paired mean (follow-on to the gate)

The gate decides on paired reads, but the score *recorded* for a promoted candidate is still the
single harvest read (`complete_assigned_leg` → `guard.state.incumbent_score = score`), and the
baseline is a single read too (`setup.rs`). Under noise a lucky read becomes the bar the next
candidate's single read must beat before the gate is even consulted, so true gains get screened
out more and more often. Options: record the mean of the candidate's `K` reads on promotion, or
drop the single-read screen when the gate is on and gate every new leg-best. Both make
`incumbent_score` non-monotone, which touches the stall counters and the score history fed to
the stretch hint in `runner.rs` `build_slot_assignment`; that is why it was left out of the first
cut.

### 5. `archive.jsonl`: every candidate, including failures, by mechanism

- **`src/eval.rs`** — `execute_worker_eval_against_dirs` is where every worker evaluation passes.
  Today only the leg's single best survives (`maybe_checkpoint_leg_best` overwrites
  `best_candidate/`), other successful reads leave one score line in `eval_events.jsonl`, and a
  failed evaluation returns before anything is logged at all. The archive needs a copy of the
  keep files for every evaluated candidate (keyed by `hash_keep_files`) taken before the staging
  directory is removed, plus the outcome (score or failure tail).
- **Mechanism label** — nothing in the current protocol carries one. Either the worker passes it
  (`nanoclimb-eval --mechanism "..." [path]`, parsed in `cli.rs` `cmd_worker_eval` and added to
  `IpcEvalRequest` in `eval.rs`) or a model call labels candidates afterwards (see item 7 for the
  call pattern). The first is free and testable with the mock.
- **`src/runner.rs`** — append one record per candidate to `<state>/archive.jsonl` and keep the
  files under `<state>/archive/<hash>/`. `history.jsonl` already mixes leg records with
  `paired_gate` events, so gate verdicts can be joined to archive entries by leg and hash.
- **Digest into the kit** — `stage_clean_leg` already re-reads `--kit` at every leg start; add a
  generated file (for example `kit/ARCHIVE.md`: mechanism, best paired gain, verdict, count)
  written into the staged copy, not into the user's kit directory.

### 6. Merge legs

A leg that receives two candidates from different mechanisms and is asked to recombine them.

- **`src/runner.rs`** — `LegAssignment` has exactly one `seed_dir`, and in greedy mode
  `build_slot_assignment` always points it at the global best. A merge leg needs a second parent:
  stage it read-only beside the kit (`work/parents/b/…`, reusing `stage_readonly_kit`), add a
  merge variant of `build_worker_prompt`, and record both parent hashes in `LegRecord`.
- **Scheduling** — add a policy in `acquire_next_leg` (for example every `M`-th leg, when the
  archive holds two gate-passing candidates with different mechanism labels).
- **Depends on** item 5 (the archive is the only place a second, non-incumbent candidate and its
  mechanism can come from) and on the gate (the merged result is promoted against the better
  parent).
- **Blocker to be aware of** — in greedy mode the per-island `best/` directories cannot serve as
  merge parents; see "Surprises" below.

### 7. Adversarial verifier (defaults to kill)

A stateless model call that sees the parent, the candidate and the paired reads and must argue
the gain is not real; promotion needs an explicit "keep".

- **`src/referee.rs`** — follow `evaluate_two_gate_referee`: build a prompt, run
  `agent.rs` `run_agent_turn` with `ephemeral: true`, parse with `extract_json_object`. Any parse
  failure, timeout or missing field must count as "kill" (the referee does the opposite: it
  fails open to "continue").
- **`src/runner.rs`** — call it after the paired gate passes, in the same two places. Its cost
  must be added to the leg's spend (`LivePoolBudget::set_slot_inflight`) like referee cost is.
- **Tests** — the mock recognises helper calls by a marker sentence in the prompt
  (`tests/fixtures/mock_nanocode.py`); add one for the verifier.

### 8. `--rules-cmd CMD`

A user command that must exit `0` on the candidate before promotion (licence headers, banned
imports, size limits…).

- **`src/eval.rs`** — `run_eval_command` insists on a parseable score. Split out the part that
  stages a fresh tree and runs a shell command, and add a variant that only checks the exit
  status. Run it in a fresh tree with the candidate overlaid, like an evaluation.
- **`src/runner.rs`** — same two promotion sites, before the paired gate (it is cheaper).
- Rejections should be written to `history.jsonl` as their own event, like `paired_gate`.

### Shared refactor worth doing before items 7 and 8

Promotion is decided in two places with slightly different bookkeeping
(`complete_assigned_leg` and `verify_and_promote_inflight_candidates`). The paired gate is wired
into both by hand. Before adding the rules command and the verifier, pull the sequence
"screen → rules → paired reads → verifier → verdict" into one function that both call, returning a
verdict tied to the parent fingerprint as `GateVerdict` does now.

### Persist the fork flags

Run options are not stored: only the goal, keep files, evaluator, direction and budget live in
`plan.json`. A run resumed without repeating `--kit` / `--paired-reads` silently continues as the
upstream arm. Storing the fork settings in `plan.json` (or refusing to resume when they differ
from the ones recorded in `state.json`) would make arms hard to mix up. Touches `plan.rs`,
`setup.rs`, `cli.rs` `execute_legs`.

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
