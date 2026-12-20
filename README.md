# nanoflush

[**nanoflush — Preliminary Results v0.1**](https://huggingface.co/datasets/ethduke/nanoflush-vliw) · [Trial data and analysis](experiments/results/guarded/README.md)

nanoflush RC1 achieved a **58% reduction in median execution cycles** compared with NanoClimb across three-session VLIW trials, with substantially lower observed variance. The median fell from 31,805 to 13,348 simulated cycles for the same work.

**The most interesting finding is consistency.** In the three-session trials, even RC1’s slowest result (13,901 cycles) beat NanoClimb’s fastest (19,062). This was a small pilot with three trials per build at each session count and the same advisory critic across builds. RC1’s median API-equivalent usage for three sessions was 11% higher than NanoClimb’s.

> **This is a fork of [paradigmxyz/nanoclimb](https://github.com/paradigmxyz/nanoclimb)** (upstream `v0.4.0`, MIT OR Apache-2.0 — both licence files are kept unchanged). All credit for the runner, the Two-Gate referee, the host-isolated evaluator and the original NanoClimb results belongs to the upstream authors.
>
> **What the fork adds.** `nanoflush` adds the rules of *Fork-and-Flush* and *SwarmEvolve* as **opt-in flags**, one rule per flag, so each can be switched on alone and compared arm against arm with upstream behaviour on the same plumbing. **With none of the new flags set, `nanoflush` behaves exactly like `nanoclimb` 0.4.0.** The rules still to come, and what in the upstream code they touch, are in [`ROADMAP.md`](ROADMAP.md).
>
> | Fork flag | Default | What it switches on |
> | :--- | :--- | :--- |
> | `--kit DIR` | — | Copies `DIR` read-only (`0444` files, `0555` dirs) into every fresh leg workspace as `kit/`, next to the seeded submission, and appends one paragraph naming its files to the worker prompt. Re-read from `DIR` at each leg start. The kit never reaches an evaluation tree or `best/`. Each leg's ledger record gets `kit_files`. |
> | `--paired-reads K` | off | Promotion gate. A candidate that passes upstream's single-eval better-than screen must also beat the incumbent it would replace (global best, or the island best in `--swarm-mode isolated`) over `K` back-to-back reads: parent and candidate are each evaluated in a fresh tree, `K` times, alternating which runs first. Applies to both promotion paths (end-of-leg harvest and greedy mid-leg seed promotion). Every decision is appended to `history.jsonl` as an `"event": "paired_gate"` line with all pairs; a refused leg's record gets `gate_rejected: true`. A candidate identical to the incumbent never promotes, and one already refused against an incumbent is not read against that same incumbent again (`refused_pairs` in `state.json`). On promotion the recorded incumbent score is the mean of the candidate's `K` paired reads (without the gate it stays upstream's single verified score). |
> | `--promote-bar PERCENT` | `0` | With `--paired-reads`: promote only if the mean paired gain is `> 0` and `>= PERCENT` of the parent's score. |
> | `--method NAME` | off | Switches on a whole method at once: `fork-and-flush` = `--kit` (required), `--no-hint`, `--evals-per-leg 8` (unless a leg budget is given), `--paired-reads 4`, `--promote-bar 1`; `swarm-evolve` = `--archive`, `--merge-every 3`, `--paired-reads 4`, `--promote-bar 1`, `--verifier`. Repeat or comma-separate for both. A number set by its own flag wins over the preset's default. The run log prints the resulting rules in one `rules ·` line. |
> | `--rules-cmd CMD` | off | Shell command that must exit `0` on a candidate before it can be promoted. Runs in a fresh checkout with the candidate overlaid, like an evaluation, before the paired gate, on both promotion paths. Each check is appended to `history.jsonl` as an `"event": "rules_check"` line; a refused leg's record gets `rules_rejected: true`. It is not counted against `--eval-budget`. The command must pass on the current best before any leg starts, so a mistyped command stops the run instead of refusing every candidate. |
> | `--change-rules` | off | The rules a run is started with are recorded in `state.json` (`fork_settings`, also in `status --json`). A resumed run given no rule flags reuses them; one given different rule flags is refused unless `--change-rules` is set, which replaces the recorded rules from that leg on. A run started without rules counts as recorded upstream behaviour. `--eval-budget` given alone only changes the budget and needs no `--change-rules`. Every change is appended to `history.jsonl` as an `"event": "rules_changed"` line. |
> | `--verifier` | off | With `--paired-reads`, a critic reviews the diff, paired scores and any rules command. A `kill` requests a fresh run of your evaluator. Promotion is blocked only if the candidate fails twice with the same ordinary nonzero exit status (1–125) and the incumbent passes in between. The runner never executes commands supplied by the critic. Missing or invalid replies, timeouts and inconclusive replays are advisory. Replays use up to three free evaluations from `--eval-budget`. See `paired_gate.verifier` in history for the verdict, reason, cost and replay evidence. |
> | `--archive` | off | Every candidate a worker evaluates, failed ones included, is appended to `archive.jsonl` (fingerprint, score or error, mechanism label) and its submission files are kept under `archive/<hash>/`. Workers are asked to label candidates with `nanoclimb-eval --mechanism "short name"`. Each leg's promotion decision is appended as a `verdict` line. Every fresh leg gets a digest, one row per mechanism, as `kit/ARCHIVE.md` (next to a `--kit`, or alone). |
> | `--merge-every M` | off | With `--archive`: every `M`-th leg is a merge leg. Besides its seed it gets the best valid archived candidate built on a different mechanism than the seed, read-only in `kit/merge_parent/`, and is asked to recombine the two. The result is promoted through the normal path; the leg record gets `merge_parent` and `merge_parent_mechanism`. A candidate refused by `--rules-cmd` and a former incumbent are never picked. With nothing to merge the leg runs as an ordinary leg. |
> | `--evals-per-leg N` | off | Fixed leg budget. A leg ends once its worker has been granted `N` evaluations (valid or not); further `nanoclimb-eval` calls are refused. Implies `--no-referee`, and a worker that wraps up early is resumed until the budget is used up. Only candidates the worker spent an evaluation on are harvested. Leg records get `worker_evals`; `stop_reason` is `eval_budget_reached`. |
> | `--leg-minutes M` | off | Fixed leg budget in wall-clock minutes (fractions allowed), with the same resume rule; `stop_reason` is `time_budget_reached`. Cannot be combined with `--leg-timeout`. Can be combined with `--evals-per-leg`: whichever comes first ends the leg. |
> | `--eval-budget N` | off | Cap on every evaluation made while legs run: worker reads, harvest and in-flight verification, paired-gate reads and `--seed-dir` verification (the `init` baseline is not counted). Each leg reserves the host reads it needs at its end (`1`, plus `2K` with `--paired-reads K`), so workers cannot spend them; a leg is launched only if that reserve plus one worker evaluation still fits. The count is kept as `evals_used` in `state.json` and `status --json`, with or without the flag. |
> | `--noise-reads N` | off | Before the first leg of this invocation, reads the current best `N` times (each in a fresh tree) and records the mean and the standard deviation in percent as `noise` in `state.json` and `status --json`, and the single scores as an `"event": "noise_calibration"` line in `history.jsonl`. The run log prints it, and with `--paired-reads` also the chance that a candidate which changes nothing would clear the gate. It changes no decision, is not a recorded rule, and its reads are not counted against `--eval-budget`. |
> | `--no-hint` | off | No leg gets a numeric stretch target, and the stretch-hint model call is never made. |
>
> The fork also ships [`examples/toy-schedule-noisy`](examples/toy-schedule-noisy): the bundled toy task behind an evaluator with seeded jitter, used by the test that shows single-eval greedy promoting a comment-only edit and the paired gate refusing it.
>
> **What the rename changed.** The crate, library and binary are `nanoflush`; the default state directory is `.nanoflush/` (so an upstream `nanoclimb` run and a `nanoflush` run can share one repository without touching each other's state; `.nanoclimb/` is still excluded from worker copies); log lines are prefixed `nanoflush:`; `$NANOFLUSH_NC` is read before `$NANOCLIMB_NC`. The default command no longer waits for Enter between setup and the first leg (upstream prompts on a terminal unless `--yes` is given); `-y` / `--yes` is still accepted and does nothing. Everything a worker or an evaluator sees is unchanged: the in-leg shim is still `nanoclimb-eval` (also reachable as `nanoflush-eval` and `nc-eval`), the worker prompt is byte-identical, evaluators may still print `NANOCLIMB_SCORE=<num>` (or `NANOFLUSH_SCORE=<num>`), and `$NANOCLIMB_WORKER_SLOT` / `$NANOCLIMB_VERIFY` are still set.

The rest of this README is upstream's, with command names updated.

# NanoClimb (`nanoflush`)

Automated clean-reset, qualitative Two-Gate plateau-referee, and asynchronous parallel swarm optimization runner for [`nanocode`](https://github.com/nanocodexyz/nanocode).

NanoClimb turns any repository with an objective numeric evaluator into an autonomous single-agent or multi-worker optimization loop (`nanoflush init` + `nanoflush run`), driving `nanocode exec --json --no-codesign --no-subagents` while enforcing clean-artifact amnesia across leg resets, referee-gated `--resume` continuation on premature turn exits, host-isolated ground-truth evaluation, tiered numeric stretch targets, and qualitative plateau resets.

---

## Motivation & Empirical Summary

Across `1,700+` autonomous coding-agent sessions (`100B+` context tokens, `$46.5K+` API compute) on Anthropic's VLIW SIMD scheduling challenge (`perf_takehome.py`) and Paradigm's Rust `Prop-AMM` market-making benchmark, four empirical failure modes dominated continuous single-agent and free-form swarm harnesses:

1. **The `$20` Single-Session Plasticity Cliff**: Continuous coding sessions discover nearly all macro-architectural breakthroughs in their first `~$15–$20`, then spend `~90%` of remaining turns running local parameter/seed sweeps around their initial design.
2. **Non-Code Handoff Poisoning**: Carrying outgoing prose summaries, `results.tsv` / `.git` ledgers, leftover sweep scripts (`sa.py`), or hidden `~/.claude` memory notes across resets collapses structural breakthrough rates (`27.8% -> 0.0%`), whereas passing **only the best verified code artifact(s)** won `14/14` prospective paired trials across `Claude Opus 5.5` on Rust `Prop-AMM` (`6/6`) and `Gemini 4 Neon` on VLIW (`8/8`, combined $p = 0.00012$).
3. **Premature Cross-Generation Satisfaction**: Forgetting alone restores plasticity, and hinting alone without forgetting went `0/75` below `900` VLIW cycles; combining clean-code resets with **stateless numeric stretch targets** (zero algorithmic prose) compounds super-additively (`8x–10x` faster frontier arrival).
4. **Numeric Stall-Clock Failure & Free-Form Swarm Herding**: Fixed dollar cutoffs amputate deep frontier rewrites while numeric drought timers fail to fire on `+1`-cycle sweep trickles, and free-form group chat broadcasts local-sweep lock-in and false theoretical lower-bound proofs. Replacing both with a **number-free Two-Gate qualitative referee** and **asynchronous greedy global-best code sharing** reached **`880` VLIW cycles at `$270` (`K=4`)** and **`873` cycles at `K=16`** from `147,734`-cycle scratch (`~15x–22x` cheaper than a `$4,500` `128`-agent communicating swarm).

---

## Architecture & Enforced Invariants

```text
Host State (.nanoflush/ — strictly outside worker leg_root)
├── base/                 Immutable clean snapshot of repository at `init`
├── best/                 Global-best verified submission (`--keep` files only)
├── plan.json             Goal, keep files, eval command, direction, hot-editable `total_budget_usd`
├── state.json            Incumbent score, per-slot lineages, completed leg telemetry
├── history.jsonl         Append-only completed leg records + referee check verdicts
├── eval_events.jsonl     Durable timestamped evaluation & live pool-spend stream
└── scratch/
    ├── host-leg-XXXX/    Host-only checkpoints, `eval_events.jsonl`, `referee_events.jsonl`
    └── leg-XXXX/         Worker sandbox root (wiped completely on every reset)
        ├── work/         Clean repo copy + current seed `keep` file(s) (no .git/.claude/ledgers)
        ├── bin/          Read-only `nanoclimb-eval` IPC shim (no eval_command or host paths)
        └── agent_home/   Disposable `NANOCODE_HOME`, `TMPDIR`, and `0444` refresh-stripped creds
```

1. **Zero-Proxy Setup & Host-Isolated `nanoclimb-eval` IPC**:
   - When `--keep`, `--eval`, and `--min` / `--max` are passed to `nanoflush init`, setup is 100% deterministic with zero LLM calls and zero agent-authored benchmark scripts. When omitted on an unfamiliar repo, a guarded Setup Agent wraps the repository's existing test command verbatim into a `0555` read-only judge script.
   - Inside a leg, `base/`, `eval_spec.json`, `best_candidate/`, and `referee_events.jsonl` live strictly outside `leg_root`. Workers invoke `nanoclimb-eval [optional_candidate_path]` (which also evaluates out-of-tree `/tmp/candidate.py` files or directories non-destructively without overwriting the working copy). Requests cross a minimal IPC channel to `WorkerEvalServer` on the host, which evaluates in a fresh throwaway tree, atomically checkpoints any new session best, and promotes breakthroughs into the global swarm seed registry **mid-leg** while the discovering worker continues running.
2. **Total Workspace, `HOME`, `/tmp`, and OAuth Isolation + Referee-Gated `--resume` Continuation**:
   - Every leg runs inside a fresh workspace copy stripped of `.git`, `.nanoflush`, `.claude`, `.nanocode`, `.agents`, `nohup.out`, experiment ledgers, and scratch scripts, with `--no-codesign` enabled by default (`--codesign` to opt back in) so one-shot SWE wrap-up nudges do not cause models to clean up scratch files and halt prematurely after a single verification.
   - `stage_isolated_agent_home` stages a disposable per-leg `NANOCODE_HOME`, `CLAUDE_CONFIG_DIR`, and `TMPDIR` (wiped completely on every leg reset) containing **only** read-only (`0444`) regular-file copies of auth credentials—never symlinks to mutable host files—with single-use OAuth `refreshToken` fields stripped whenever an `accessToken` is present so concurrent workers cannot trigger OAuth refresh-token rotation races. If a worker voluntarily wraps up a turn early while leg/pool budget remains, NanoClimb consults the Two-Gate Referee and either ends the leg immediately (`RESET >= threshold`) or resumes the same in-leg session via `nanocode exec --resume <session_id>`.
3. **Multi-Aggression Stateless Numeric Stretch Targets**:
   - Leg 1 from an unoptimized starter baseline runs unhinted (`--hint-first-leg` overrides this when starting from pre-optimized seeds).
   - Subsequent resets run a stateless same-model stretch-hint call that sees only the task summary and verified score trajectory and emits **one concrete numeric target** with zero algorithmic prose.
   - Parallel greedy swarm slots (`--workers K`, `K > 1`) automatically diversify across **`tight` (`~1.5–3%`)**, **`medium` (`~4–6%`)**, and **`bold` (`~8–12%`)** target tiers simultaneously on the shared incumbent (stepping down toward `tight` after stalled waves), while single-agent (`--workers 1`) and `--swarm-mode isolated` lineages stay on `medium` / `tight` without gambling solo generations on `bold` moonshots.
4. **Live `+5%` Context + `12m` Wall-Clock Two-Gate Referee & Mechanical Stall Headroom**:
   - Triggered every `+5%` of the model's context window (automatically re-anchoring across context compaction) *or* every `12` minutes of quiet wall-clock (`sleep` polling loops on background sweep scripts), a stateless same-model referee evaluates two qualitative gates—*(1) past initial build-and-test calibration* and *(2) locked into local tuning on a frozen architecture*—given elapsed time, `[NEW BEST]`-preserving evaluation history with `@Xm` timestamps, per-step durations (including in-flight running time), and worker `Thought:` notes.
   - Resets fire only when `decision == "RESET" && plateau_score >= 80`, reaping the entire process group cleanly.
   - Consecutive stalled waves keep the calibrated `80` bar fixed (avoiding LLM score-quantization ceilings near `~88`) and instead add **`+10%` mechanical context-window headroom** (`0% -> 10% -> 20% -> 30% -> 40%`) before referee checks begin.
5. **Direct Native Tool Orchestration, High-Width Swarm Concurrency & Live Hot-Editable Budgets**:
   - Direct native tools (`--direct-tools Edit,Write,Read,Bash` with `NANOCODE_CLAUDE_ORCHESTRATION=direct` and `NANOCODE_CODEX_ORCHESTRATION=direct`) are enabled by default; pass `--code-mode` to opt into `nanocode` JS Code-Mode (`TurnTelemetry` deduplicates outer `exec` wrappers and parallel tool spans automatically in both modes).
   - `LivePoolBudget` tracks committed and in-flight nano-USD across all worker threads in real time, sizing Wave-1 reservations by empirical rolling spend rather than locking the full `$45` outer per-leg safety cap up front so high-width pools (`K = 12..32+`) launch all workers concurrently. Editing `total_budget_usd` in `.nanoflush/plan.json` updates a live pool's ceiling immediately without restarting.

---

## Quick Start

### Prerequisites

- Rust `1.97+` (`2024` edition)
- [`nanocode`](https://github.com/nanocodexyz/nanocode) (`nanocode` or `nc` on `$PATH`, `~/.nanocode/bin/nanocode`, or specified via `--nc` / `$NANOFLUSH_NC`)

### Install & Try the Bundled Example

```sh
cargo install --path .

# Deterministic zero-LLM setup on the bundled toy VLIW scheduling example (baseline = 448 cycles):
nanoflush init --cd examples/toy-schedule \
  --keep schedule.py \
  --eval "python3 eval.py" \
  --min --unit cycles \
  "Minimize VLIW clock cycles for n=64 in schedule.py"

# Re-verify current workspace or incumbent best in an isolated throwaway copy:
nanoflush eval --cd examples/toy-schedule
nanoflush status --cd examples/toy-schedule
```

### Single-Agent & Parallel Swarm Runs

```sh
# 1. Deterministic setup wrapping a repository's ground-truth evaluator:
nanoflush init \
  --keep perf_takehome.py \
  --eval "python3 eval_official.py" \
  --min --unit cycles \
  "Minimize VLIW SIMD clock cycles in perf_takehome.py"

# 2. Single-agent clean-reset climb ($100 budget):
nanoflush run --budget-usd 100 --model claude-opus-5-5

# 3. 4-worker Asynchronous Greedy Swarm ($400 shared pool budget):
nanoflush run --workers 4 --budget-usd 400 --model claude-opus-5-5

# 4. Inspect live/final JSON telemetry or verify the best saved artifact:
nanoflush status
nanoflush eval --best
```

---

## CLI Reference

```text
usage:
  nanoflush [OPTIONS] [GOAL...]         setup (if needed) and run dynamic clean-reset legs
  nanoflush init [OPTIONS] [GOAL...]    initialize .nanoflush/plan.json (deterministic when --keep/--eval/--min|max given)
  nanoflush run [OPTIONS]               run single-agent or multi-worker swarm legs from .nanoflush/plan.json
  nanoflush eval [OPTIONS]              evaluate workspace (or --best) submission in a clean copy
  nanoflush status [OPTIONS]            print JSON status of incumbent best, slots, and completed legs
```

| Flag | Default | Description |
| :--- | :--- | :--- |
| `-C, --cd DIR` | `.` | Target repository root directory |
| `--state-dir DIR` | `<workspace>/.nanoflush` | Host state directory (always excluded from worker copies) |
| `--nc BIN` | `$NANOFLUSH_NC` / `$NANOCLIMB_NC` / `nanocode` / `nc` | Path to `nanocode` executable |
| `--model MODEL` | `nanocode` default | Worker, referee, and stretch-hint model (repeatable to round-robin across legs) |
| `--thinking LEVEL` | `nanocode` default | Thinking effort forwarded to worker `nanocode exec` |
| `--referee-thinking LVL` | `medium` | Thinking effort for stateless referee & stretch-hint calls |
| `--direct-tools` / `--code-mode` | `--direct-tools` | Offer `Edit,Write,Read,Bash` natively vs. `nanocode` JS Code-Mode |
| `--no-codesign` / `--codesign` | `--no-codesign` | Strip `nanocode` one-shot SWE prompt & wrap-up nudges vs. keeping `codesign` mode |
| `--workers N` | `1` | Parallel worker slots (`>1` runs asynchronous greedy global-best swarm) |
| `--swarm-mode MODE` | `greedy` | `greedy` (shared global best + mid-leg promotion) or `isolated` (independent chains) |
| `--seed-dir DIR` | — | Verify and seed worker slot lineages from external checkpoint directories (repeatable) |
| `--budget-usd USD` | — | Total USD cap across all legs (persisted to `plan.json`; hot-editable mid-run) |
| `--leg-usd USD` | `45` | Outer per-leg USD safety ceiling (Two-Gate referee resets earlier on plateau) |
| `--legs N` | `5 * workers` (if no `--budget-usd`) | Optional cap on total legs launched |
| `--plateau-threshold N` | `80` | Two-Gate referee confidence bar (`0..100`) required alongside `"RESET"` |
| `--referee-interval-secs S` | `720` | Max quiet wall-clock seconds between referee checks (`0` disables wall-clock fallback) |
| `--keep PATH` | Setup Agent | Relative submission file path preserved across resets (repeatable) |
| `--eval CMD` | Setup Agent | Read-only evaluator command (must exit `0` and print `NANOCLIMB_SCORE=<num>`, `SCORE: <num>`, JSON `{"score": <num>}`, or a trailing finite number) |
| `--min` / `--max` | Setup Agent | Optimization direction (`--direction minimize\|maximize`) |
| `--unit NAME` | `""` | Metric unit label for prompts and telemetry (e.g. `cycles`, `avgEdge`) |
| `--hint-first-leg` | `false` | Emit a numeric stretch target on Leg 1 as well (recommended for pre-optimized seeds) |
| `--no-apply` | `false` | Keep winning artifacts in `.nanoflush/best/` without copying back into the working tree |

---

## `nanocode` Workspace Compatibility & Testing

NanoClimb is written in `#![forbid(unsafe_code)]` Rust 2024 (`rust-version = "1.97"`, `clippy::pedantic`) and depends **only** on `serde` and `serde_json` (`default-features = false`). Moving this crate into `bin/nanoflush` inside the [`nanocode`](https://github.com/nanocodexyz/nanocode) workspace requires only switching package metadata and `serde` / `serde_json` in `Cargo.toml` to `.workspace = true`.

Run the full formatting, lint, documentation, and mock-`nanocode` end-to-end test suite locally with:

```sh
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
cargo test --all-targets
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT License](LICENSE-MIT) at your option.
