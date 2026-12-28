use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use serde_json::json;

use crate::{
    agent::resolve_nanocode_binary,
    cost::NanoUsd,
    error::{Error, Result},
    eval::{EvalMeter, current_unix_ms, evaluate_clean, run_worker_eval, run_worker_eval_via_ipc},
    plan::{Direction, Plan, SwarmMode, TargetChoice, format_score},
    promotion,
    referee::{DEFAULT_REFEREE_THINKING, DEFAULT_REFEREE_WALL_INTERVAL_SECS},
    runner::{
        LegBudget, OpenRound, PairedGate, RunOptions, RunState, SwarmRules, append_history_line,
        default_base_threshold, load_or_init_state, run_research_loop, unit_pad,
    },
    settings::ForkSettings,
    setup::{SetupOptions, initialize_research_plan, load_plan},
    usage::{self, UsageLog},
    workspace::write_json_atomic,
};

const DEFAULT_LEG_SAFETY_USD: &str = "45";
const DEFAULT_SOLO_LEGS: u32 = 5;
const DEFAULT_EVAL_TIMEOUT_SECS: u64 = 300;
const DEFAULT_LEG_TIMEOUT_SECS: u64 = 7_200;

const BOOLEAN_FLAGS: [&str; 20] = [
    "change-rules",
    "verifier",
    "archive",
    "rc2",
    "fork-keep-context",
    "no-hint",
    "help",
    "version",
    "yes",
    "no-apply",
    "reinit",
    "best",
    "min",
    "max",
    "no-referee",
    "hint-first-leg",
    "direct-tools",
    "code-mode",
    "no-codesign",
    "codesign",
];

const VERSION_BANNER: &str = concat!("nanoflush ", env!("CARGO_PKG_VERSION"));

const HELP: &str = "\
nanoflush: automated clean-reset & parallel swarm optimization runner for nanocode

usage:
  nanoflush [OPTIONS] [GOAL...]         setup (if needed) and run dynamic clean-reset legs
  nanoflush init [OPTIONS] [GOAL...]    initialize .nanoflush/plan.json (deterministic when --keep/--eval/--min|max given)
  nanoflush run [OPTIONS]               run single-agent or multi-worker swarm legs from .nanoflush/plan.json
  nanoflush eval [OPTIONS]              evaluate workspace (or --best) submission in a clean copy
  nanoflush status [OPTIONS]            print JSON status of incumbent best, slots, and completed legs

options:
  -C, --cd DIR                     workspace root directory (default: .)
      --state-dir DIR              harness state directory (default: <workspace>/.nanoflush)
      --nc BIN                     nanocode binary path (default: $NANOFLUSH_NC, nanocode, or nc)
      --model MODEL                worker/referee/hint model (repeatable to round-robin across legs)
      --setup-model MODEL          model for the upfront Setup Agent if needed (default: first --model)
      --thinking LEVEL             thinking level forwarded to worker nanocode exec
      --referee-thinking LVL       thinking level for stateless referee & stretch-hint calls (default: medium)
      --direct-tools               offer Edit,Write,Read,Bash directly (enabled by default)
      --code-mode                  use nanocode JS Code-Mode instead of direct native tools
      --no-codesign                strip one-shot SWE prompt & wrap-up nudges in nanocode exec (enabled by default)
      --codesign                   keep nanocode's default codesign prompt & finish-check additions
      --nc-arg ARG                 extra flag forwarded to nanocode exec (repeatable)
      --workers N                  parallel worker slots (default: 1; >1 runs asynchronous greedy swarm)
      --swarm-mode MODE            swarm topology: greedy (default, shared global best) or isolated (independent chains)
      --seed-dir DIR               verify and initialize slot lineages from directory containing keep file(s) (repeatable)
      --budget-usd USD             total USD cap across all legs (saved to plan.json; hot-editable mid-run without restart)
      --leg-usd USD                per-leg outer safety USD ceiling (default: 45; referee resets earlier on plateau)
      --legs N                     optional cap on number of legs to launch
      --plateau-threshold N        Two-Gate referee confidence bar 0..100 (default: 80; stalls add +10% context headroom)
      --referee-interval-secs SECS max wall-clock seconds between referee checks on quiet sleep loops (default: 720; 0=off)
      --context-window TOKENS      override model context window for +5% referee check cadence
      --no-referee                 disable live Two-Gate referee checks (run fixed --leg-usd legs)
      --keep PATH                  fix submission file path (repeatable; skips Setup Agent when combined with --eval & --min/--max)
      --eval CMD                   fix read-only evaluator command
      --direction DIR              fix minimize or maximize (also --min or --max)
      --unit NAME                  metric unit label (e.g., cycles, avgEdge)
      --hint-first-leg             generate a stretch target on leg 1 as well (useful when starting from pre-optimized seeds)
      --eval-timeout SECS          per-evaluation timeout in seconds (default: 300)
      --leg-timeout SECS           per-leg wall-clock safety limit in seconds (default: 7200)
      --fork K                     [nanoflush] synchronized rounds: K legs start from the same best file, the round waits for all of them,
                                   and the best verified result seeds the next round. Each leg counts toward --legs. --workers then
                                   limits how many branches run at once (default: all K). Greedy mode only; no preset enables it
      --fork-solo N                [nanoflush] with --fork: after each round, one worker continues alone from the best file in a single
                                   session with N times the limits (--evals-per-leg, --leg-minutes, --leg-timeout, --leg-usd).
                                   It counts as one leg. Set --evals-per-leg or --leg-minutes, or it ends at the first wrap-up
      --fork-keep-context          [nanoflush] with --fork: no flush. Every branch and solo session continues the leader's files and
                                   conversation. Sessions share one folder, so branches run one at a time
      --kit DIR                    [nanoflush] copy DIR read-only into every fresh leg workspace as kit/ and mention it in the worker prompt
      --evals-per-leg N            [nanoflush] fixed leg budget: a leg ends once the worker has used N evaluations (implies --no-referee;
                                   a worker that wraps up early is resumed until the budget is used up)
      --leg-minutes M              [nanoflush] fixed leg budget: a leg ends after M minutes of wall-clock (implies --no-referee; same resume rule)
      --eval-budget N              [nanoflush] stop launching legs and refuse worker evaluations once the run has made N evaluations
                                   (worker reads, verification and paired-gate reads all count; persisted in state.json)
      --rc2                        [nanoflush] enable repair time, exact duplicate checks, structural search and failure notes
                                   (implies --archive). Combine with --merge-every or --method swarm-evolve for selective merges
      --archive                    [nanoflush] record every candidate a worker evaluates (failures included) in archive.jsonl with a copy of
                                   its files, ask workers to label each with `nanoclimb-eval --mechanism NAME`, and give every leg a digest
                                   of the archive as kit/ARCHIVE.md
      --merge-every M              [nanoflush] with --archive: every M-th leg is a merge leg. It also gets the best archived candidate built on a
                                   different mechanism than its seed, read-only in kit/merge_parent/, and is asked to recombine the two
      --no-hint                    [nanoflush] never give a leg a numeric stretch target (skips the stretch-hint model call)
      --paired-reads K             [nanoflush] promotion gate: before a candidate replaces the global or island best, evaluate
                                   parent and candidate back to back K times in fresh trees (default: off = single-eval greedy)
      --method NAME                [nanoflush] switch on a whole method at once; repeat or comma-separate for both. A number set by its own
                                   flag wins over the preset's default.
                                     fork-and-flush  needs --kit; --no-hint, --evals-per-leg 8 (unless a leg budget is given),
                                                     --paired-reads 4, --promote-bar 1
                                     swarm-evolve    --archive, --merge-every 3, --paired-reads 4, --promote-bar 1, --verifier
      --change-rules               [nanoflush] on a resumed run, accept rule flags that differ from the ones it was started with
                                   (without rule flags: drop the recorded rules). Rules are recorded in state.json; a resumed
                                   run with no rule flags reuses them, and one with different flags is refused
      --noise-reads N              [nanoflush] before the first leg, read the current best N times and record how much the evaluator's score
                                   varies (state.json, history.jsonl, run log); with --paired-reads the log also gives the chance that
                                   a no-change candidate clears the gate. Not a rule: it changes no decision
      --rules-cmd CMD              [nanoflush] shell command that must exit 0 on a candidate (run in a fresh checkout, like an evaluation)
                                   before it can be promoted; checked before the paired gate
      --verifier                   [nanoflush] with --paired-reads: a candidate that passed the paired reads is also shown to an adversarial
                                   critic. An objection blocks promotion only on a reproduced evaluator failure
      --promote-bar PERCENT        [nanoflush] with --paired-reads: promote only if the mean paired gain is > 0 and >= PERCENT (default: 0)
      --no-apply                   do not copy new record submissions back into workspace
      --reinit                     re-initialize .nanoflush/plan.json even if it already exists
  -y, --yes                        accepted for compatibility; nanoflush never prompts before starting legs
  -V, --version                    print version banner
  -h, --help                       print this help text";

#[derive(Debug, Default)]
struct ParsedArgs {
    flags: BTreeMap<String, Vec<String>>,
    bools: BTreeMap<String, bool>,
    words: Vec<String>,
}

impl ParsedArgs {
    fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Self> {
        let mut parsed = Self::default();
        let mut iter = args.into_iter();
        while let Some(arg) = iter.next() {
            if arg == "--" {
                parsed.words.extend(iter);
                break;
            }
            if matches!(arg.as_str(), "-h" | "--help") {
                parsed.bools.insert("help".to_owned(), true);
            } else if matches!(arg.as_str(), "-V" | "--version") {
                parsed.bools.insert("version".to_owned(), true);
            } else if arg == "-y" {
                parsed.bools.insert("yes".to_owned(), true);
            } else if arg == "-C" {
                let val = iter
                    .next()
                    .ok_or_else(|| Error::Usage("-C requires a directory".to_owned()))?;
                parsed.flags.entry("cd".to_owned()).or_default().push(val);
            } else if let Some(rest) = arg.strip_prefix("--") {
                parsed.parse_long_flag(rest, &mut iter)?;
            } else {
                parsed.words.push(arg);
            }
        }
        Ok(parsed)
    }

    fn parse_long_flag(
        &mut self,
        rest: &str,
        iter: &mut impl Iterator<Item = String>,
    ) -> Result<()> {
        if let Some((name, inline_val)) = rest.split_once('=') {
            if BOOLEAN_FLAGS.contains(&name) {
                return Err(Error::Usage(format!("--{name} takes no value")));
            }
            self.flags
                .entry(name.to_owned())
                .or_default()
                .push(inline_val.to_owned());
            return Ok(());
        }
        if BOOLEAN_FLAGS.contains(&rest) {
            self.bools.insert(rest.to_owned(), true);
            return Ok(());
        }
        let value = iter
            .next()
            .ok_or_else(|| Error::Usage(format!("--{rest} requires a value")))?;
        self.flags.entry(rest.to_owned()).or_default().push(value);
        Ok(())
    }

    fn allow(&self, allowed_flags: &[&str], allowed_bools: &[&str]) -> Result<()> {
        for key in self.flags.keys() {
            if !allowed_flags.contains(&key.as_str()) {
                return Err(Error::Usage(format!(
                    "unknown or unsupported option --{key}; see nanoflush --help"
                )));
            }
        }
        for key in self.bools.keys() {
            if key != "help" && key != "version" && !allowed_bools.contains(&key.as_str()) {
                return Err(Error::Usage(format!(
                    "option --{key} is not supported for this subcommand; see nanoflush --help"
                )));
            }
        }
        Ok(())
    }

    fn flag(&self, name: &str) -> bool {
        self.bools.get(name).copied().unwrap_or(false)
    }

    fn one(&self, name: &str) -> Result<Option<String>> {
        match self.flags.get(name).map(Vec::as_slice) {
            None => Ok(None),
            Some([single]) => Ok(Some(single.clone())),
            Some(_) => Err(Error::Usage(format!("--{name} given more than once"))),
        }
    }

    fn many(&self, name: &str) -> Vec<String> {
        self.flags.get(name).cloned().unwrap_or_default()
    }

    fn parse_u64(&self, name: &str, default: u64) -> Result<u64> {
        match self.one(name)? {
            None => Ok(default),
            Some(raw) => raw
                .parse::<u64>()
                .map_err(|err| Error::Usage(format!("--{name} {raw:?}: {err}"))),
        }
    }

    fn parse_opt_u64(&self, name: &str) -> Result<Option<u64>> {
        self.one(name)?
            .map(|raw| {
                raw.parse::<u64>()
                    .map_err(|err| Error::Usage(format!("--{name} {raw:?}: {err}")))
            })
            .transpose()
    }

    fn parse_u32(&self, name: &str) -> Result<Option<u32>> {
        self.one(name)?
            .map(|raw| {
                raw.parse::<u32>()
                    .map_err(|err| Error::Usage(format!("--{name} {raw:?}: {err}")))
            })
            .transpose()
    }

    fn parse_u8_range(&self, name: &str, default: u8, max_val: u8) -> Result<u8> {
        let Some(raw) = self.one(name)? else {
            return Ok(default);
        };
        let parsed = raw
            .parse::<u8>()
            .map_err(|err| Error::Usage(format!("--{name} {raw:?}: {err}")))?;
        if parsed > max_val {
            return Err(Error::Usage(format!(
                "--{name} must be between 0 and {max_val}, got {parsed}"
            )));
        }
        Ok(parsed)
    }

    fn direction_override(&self) -> Result<Option<Direction>> {
        if self.flag("min") && self.flag("max") {
            return Err(Error::Usage("cannot set both --min and --max".to_owned()));
        }
        if let Some(explicit) = self.one("direction")? {
            return Direction::parse(&explicit).map(Some);
        }
        if self.flag("min") {
            return Ok(Some(Direction::Minimize));
        }
        if self.flag("max") {
            return Ok(Some(Direction::Maximize));
        }
        Ok(None)
    }

    fn collect_nc_args(&self) -> Result<Vec<String>> {
        if self.flag("direct-tools") && self.flag("code-mode") {
            return Err(Error::Usage(
                "cannot set both --direct-tools and --code-mode".to_owned(),
            ));
        }
        if self.flag("no-codesign") && self.flag("codesign") {
            return Err(Error::Usage(
                "cannot set both --no-codesign and --codesign".to_owned(),
            ));
        }
        let mut args = self.many("nc-arg");
        let already_sets_direct = args
            .iter()
            .any(|arg| arg == "--direct-tools" || arg.starts_with("--direct-tools="));
        if !self.flag("code-mode") && !already_sets_direct {
            args.push("--direct-tools".to_owned());
            args.push("Edit,Write,Read,Bash".to_owned());
        }
        let already_sets_codesign = args.iter().any(|arg| {
            arg == "--no-codesign"
                || arg.starts_with("--no-codesign=")
                || arg == "--codesign"
                || arg.starts_with("--codesign=")
        });
        if !self.flag("codesign") && !already_sets_codesign {
            args.push("--no-codesign".to_owned());
        }
        Ok(args)
    }
}

pub fn main_entry() -> ExitCode {
    let args = std::env::args().skip(1);
    let mut stdout = io::stdout();
    let mut stderr = io::stderr();
    match dispatch(args, &mut stdout, &mut stderr) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            drop(writeln!(stderr, "nanoflush: {err}"));
            ExitCode::FAILURE
        }
    }
}

/// Parses CLI arguments and executes the requested `nanoflush` subcommand.
///
/// # Errors
///
/// Returns [`Error`] on invalid flags, failed setup/evaluation, or I/O failures.
pub fn dispatch<I: IntoIterator<Item = String>>(
    args: I,
    out: &mut dyn Write,
    err_out: &mut dyn Write,
) -> Result<()> {
    let parsed = ParsedArgs::parse(args)?;
    if parsed.flag("help") {
        writeln!(out, "{HELP}").map_err(|err| Error::io("write help", Path::new("stdout"), err))?;
        return Ok(());
    }
    if parsed.flag("version") {
        writeln!(out, "{VERSION_BANNER}")
            .map_err(|err| Error::io("write version", Path::new("stdout"), err))?;
        return Ok(());
    }
    let subcmd = parsed.words.first().map(String::as_str);
    match subcmd {
        Some("worker-eval") => cmd_worker_eval(&parsed, out, err_out),
        Some("init") => cmd_init(&parsed, &parsed.words[1..], out, err_out),
        Some("run") => cmd_run(&parsed, err_out),
        Some("eval") => cmd_eval(&parsed, out),
        Some("status") => cmd_status(&parsed, out),
        _ => cmd_auto(&parsed, &parsed.words, out, err_out),
    }
}

fn cmd_worker_eval(
    parsed: &ParsedArgs,
    out: &mut dyn Write,
    err_out: &mut dyn Write,
) -> Result<()> {
    parsed.allow(&["leg-root", "ipc-dir", "mechanism"], &[])?;
    let mechanism = parsed.one("mechanism")?;
    if parsed.words.len() > 2 {
        return Err(Error::Usage(
            "nanoclimb-eval accepts at most one optional candidate path: `nanoclimb-eval [path/to/candidate]`"
                .to_owned(),
        ));
    }
    let candidate_override = parsed.words.get(1).map(Path::new);
    if let Some(ipc_dir) = parsed.one("ipc-dir")? {
        return run_worker_eval_via_ipc(
            Path::new(&ipc_dir),
            candidate_override,
            mechanism,
            out,
            err_out,
        );
    }
    let leg_root = parsed.one("leg-root")?.ok_or_else(|| {
        Error::Usage("worker-eval requires --ipc-dir DIR or --leg-root DIR".to_owned())
    })?;
    run_worker_eval(Path::new(&leg_root), candidate_override, out, err_out)
}

const fn common_allowed_flags() -> &'static [&'static str] {
    &[
        "cd",
        "state-dir",
        "nc",
        "model",
        "setup-model",
        "thinking",
        "referee-thinking",
        "nc-arg",
        "workers",
        "swarm-mode",
        "seed-dir",
        "leg-usd",
        "budget-usd",
        "legs",
        "plateau-threshold",
        "referee-interval-secs",
        "context-window",
        "keep",
        "eval",
        "direction",
        "unit",
        "eval-timeout",
        "leg-timeout",
        "kit",
        "paired-reads",
        "promote-bar",
        "evals-per-leg",
        "leg-minutes",
        "eval-budget",
        "merge-every",
        "fork",
        "fork-solo",
        "rules-cmd",
        "method",
        "noise-reads",
    ]
}

const fn init_and_auto_allowed_bools() -> &'static [&'static str] {
    &[
        "yes",
        "no-apply",
        "reinit",
        "min",
        "max",
        "no-referee",
        "change-rules",
        "verifier",
        "archive",
        "rc2",
        "fork-keep-context",
        "no-hint",
        "hint-first-leg",
        "direct-tools",
        "code-mode",
        "no-codesign",
        "codesign",
    ]
}

const fn run_allowed_bools() -> &'static [&'static str] {
    &[
        "yes",
        "no-apply",
        "no-referee",
        "change-rules",
        "verifier",
        "archive",
        "rc2",
        "fork-keep-context",
        "no-hint",
        "hint-first-leg",
        "direct-tools",
        "code-mode",
        "no-codesign",
        "codesign",
    ]
}

fn resolve_paths(parsed: &ParsedArgs) -> Result<(PathBuf, PathBuf)> {
    let raw_cd = parsed.one("cd")?.unwrap_or_else(|| ".".to_owned());
    let workspace = fs::canonicalize(&raw_cd)
        .map_err(|err| Error::io("resolve workspace --cd", &raw_cd, err))?;
    let state_dir = match parsed.one("state-dir")? {
        Some(custom) => PathBuf::from(custom),
        None => workspace.join(".nanoflush"),
    };
    Ok((workspace, state_dir))
}

fn cmd_init(
    parsed: &ParsedArgs,
    goal_words: &[String],
    out: &mut dyn Write,
    err_out: &mut dyn Write,
) -> Result<()> {
    parsed.allow(common_allowed_flags(), init_and_auto_allowed_bools())?;
    let (workspace, state_dir) = resolve_paths(parsed)?;
    let (plan, setup_cost) = execute_setup(parsed, &workspace, &state_dir, goal_words, err_out)?;
    let state = RunState::initial(plan.baseline_score, setup_cost);
    write_json_atomic(&state_dir.join("state.json"), &state)?;
    print_plan_summary(&plan, &state_dir, setup_cost, err_out)?;
    let rendered =
        serde_json::to_string_pretty(&plan).map_err(|err| Error::json("format plan", err))?;
    writeln!(out, "{rendered}").map_err(|err| Error::io("write plan", Path::new("stdout"), err))
}

fn cmd_run(parsed: &ParsedArgs, err_out: &mut dyn Write) -> Result<()> {
    parsed.allow(common_allowed_flags(), run_allowed_bools())?;
    if parsed.words.len() > 1 {
        return Err(Error::Usage(
            "`nanoflush run` takes no positional arguments; \
             pass GOAL to `init` or default `nanoflush`"
                .to_owned(),
        ));
    }
    let (workspace, state_dir) = resolve_paths(parsed)?;
    let mut plan = load_plan(&state_dir)?;
    let mut plan_changed = false;
    if parsed.flag("hint-first-leg") && !plan.hint_first_leg {
        plan.hint_first_leg = true;
        plan_changed = true;
    }
    if let Some(raw_budget) = parsed.one("budget-usd")? {
        let cap = parse_positive_usd("budget-usd", &raw_budget)?;
        if plan.total_budget_usd != Some(cap) {
            plan.total_budget_usd = Some(cap);
            plan_changed = true;
        }
    }
    if plan_changed {
        plan.validate()?;
        write_json_atomic(&state_dir.join("plan.json"), &plan)?;
    }
    let mut state = load_or_init_state(&state_dir, plan.baseline_score, NanoUsd::ZERO)?;
    execute_legs(parsed, &workspace, &state_dir, &plan, &mut state, err_out)
}

fn cmd_auto(
    parsed: &ParsedArgs,
    goal_words: &[String],
    _out: &mut dyn Write,
    err_out: &mut dyn Write,
) -> Result<()> {
    parsed.allow(common_allowed_flags(), init_and_auto_allowed_bools())?;
    let (workspace, state_dir) = resolve_paths(parsed)?;
    let plan_exists = state_dir.join("plan.json").is_file();
    let (mut plan, mut state) = if !plan_exists || parsed.flag("reinit") {
        let (plan, setup_cost) =
            execute_setup(parsed, &workspace, &state_dir, goal_words, err_out)?;
        let state = RunState::initial(plan.baseline_score, setup_cost);
        write_json_atomic(&state_dir.join("state.json"), &state)?;
        print_plan_summary(&plan, &state_dir, setup_cost, err_out)?;
        (plan, state)
    } else {
        let plan = load_plan(&state_dir)?;
        let state = load_or_init_state(&state_dir, plan.baseline_score, NanoUsd::ZERO)?;
        (plan, state)
    };
    let mut plan_changed = false;
    if parsed.flag("hint-first-leg") && !plan.hint_first_leg {
        plan.hint_first_leg = true;
        plan_changed = true;
    }
    if let Some(raw_budget) = parsed.one("budget-usd")? {
        let cap = parse_positive_usd("budget-usd", &raw_budget)?;
        if plan.total_budget_usd != Some(cap) {
            plan.total_budget_usd = Some(cap);
            plan_changed = true;
        }
    }
    if plan_changed {
        plan.validate()?;
        write_json_atomic(&state_dir.join("plan.json"), &plan)?;
    }
    execute_legs(parsed, &workspace, &state_dir, &plan, &mut state, err_out)
}

fn execute_setup(
    parsed: &ParsedArgs,
    workspace: &Path,
    state_dir: &Path,
    goal_words: &[String],
    err_out: &mut dyn Write,
) -> Result<(Plan, NanoUsd)> {
    let nc_override = parsed.one("nc")?.map(PathBuf::from);
    let nc_bin = resolve_nanocode_binary(nc_override.as_deref());
    let models = parsed.many("model");
    let setup_model = parsed
        .one("setup-model")?
        .or_else(|| models.first().cloned());
    let thinking = parsed.one("thinking")?;
    let extra_nc_args = parsed.collect_nc_args()?;
    let keep_override = parsed.many("keep");
    let eval_override = parsed.one("eval")?;
    let direction_override = parsed.direction_override()?;
    let unit_override = parsed.one("unit")?;
    let hint_first_override = parsed.flag("hint-first-leg").then_some(true);
    let leg_usd_raw = parsed
        .one("leg-usd")?
        .unwrap_or_else(|| DEFAULT_LEG_SAFETY_USD.to_owned());
    let leg_budget_usd = parse_positive_usd("leg-usd", &leg_usd_raw)?;
    let total_budget_cap = parsed
        .one("budget-usd")?
        .map(|raw| parse_positive_usd("budget-usd", &raw))
        .transpose()?;
    let eval_timeout_secs = parsed.parse_u64("eval-timeout", DEFAULT_EVAL_TIMEOUT_SECS)?;
    if eval_timeout_secs == 0 {
        return Err(Error::Usage("--eval-timeout must be >= 1".to_owned()));
    }
    let joined_goal = goal_words.join(" ");
    let goal_opt = (!joined_goal.trim().is_empty()).then_some(joined_goal.trim());

    initialize_research_plan(
        &SetupOptions {
            workspace,
            state_dir,
            nc_bin: &nc_bin,
            goal: goal_opt,
            keep_override: &keep_override,
            eval_override: eval_override.as_deref(),
            direction_override,
            unit_override: unit_override.as_deref(),
            hint_first_leg_override: hint_first_override,
            model: setup_model.as_deref(),
            thinking: thinking.as_deref(),
            extra_nc_args: &extra_nc_args,
            leg_budget_usd,
            total_budget_usd: total_budget_cap,
            setup_budget_cap: total_budget_cap,
            eval_timeout_secs,
        },
        err_out,
    )
}

fn execute_legs(
    parsed: &ParsedArgs,
    workspace: &Path,
    state_dir: &Path,
    plan: &Plan,
    state: &mut RunState,
    err_out: &mut dyn Write,
) -> Result<()> {
    let nc_override = parsed.one("nc")?.map(PathBuf::from);
    let nc_bin = resolve_nanocode_binary(nc_override.as_deref());
    let models = parsed.many("model");
    let thinking = parsed.one("thinking")?;
    let referee_thinking = parsed
        .one("referee-thinking")?
        .unwrap_or_else(|| DEFAULT_REFEREE_THINKING.to_owned());
    let extra_nc_args = parsed.collect_nc_args()?;
    let explicit_workers = parsed.parse_u32("workers")?;
    if explicit_workers == Some(0) {
        return Err(Error::Usage("--workers must be at least 1".to_owned()));
    }
    let swarm_mode = match parsed.one("swarm-mode")? {
        Some(raw) => SwarmMode::parse(&raw)?,
        None => SwarmMode::Greedy,
    };
    // Before the rules are recorded, so a refused command leaves no trace in state.json.
    if parsed.one("fork")?.is_some() {
        check_fork_mode(
            swarm_mode,
            parsed.flag("fork-keep-context"),
            explicit_workers,
        )?;
    }
    let seed_dirs: Vec<PathBuf> = parsed
        .many("seed-dir")
        .into_iter()
        .map(PathBuf::from)
        .collect();
    let leg_budget_override = parsed
        .one("leg-usd")?
        .map(|raw| parse_positive_usd("leg-usd", &raw))
        .transpose()?;
    let total_budget_cap = parsed
        .one("budget-usd")?
        .map(|raw| parse_positive_usd("budget-usd", &raw))
        .transpose()?
        .or(plan.total_budget_usd);
    let explicit_legs = parsed.parse_u32("legs")?;
    if explicit_legs == Some(0) {
        return Err(Error::Usage("--legs must be at least 1".to_owned()));
    }
    let base_plateau_threshold =
        parsed.parse_u8_range("plateau-threshold", default_base_threshold(), 100)?;
    let referee_wall_interval_secs =
        parsed.parse_u64("referee-interval-secs", DEFAULT_REFEREE_WALL_INTERVAL_SECS)?;
    let context_window_override = parsed.parse_opt_u64("context-window")?;
    if context_window_override == Some(0) {
        return Err(Error::Usage("--context-window must be >= 1".to_owned()));
    }
    let mut leg_timeout_secs = parsed.parse_u64("leg-timeout", DEFAULT_LEG_TIMEOUT_SECS)?;
    if leg_timeout_secs == 0 {
        return Err(Error::Usage("--leg-timeout must be >= 1".to_owned()));
    }
    let settings = resolve_fork_settings(parsed, state_dir, state, err_out)?;
    recover_usage(state_dir, state, err_out)?;
    if !settings.is_upstream() {
        writeln!(err_out, "nanoflush: rules · {}", settings.describe())
            .map_err(|err| Error::io("write rules summary", Path::new("stderr"), err))?;
    }
    if settings.fork.is_some() {
        check_fork_mode(swarm_mode, settings.fork_keep_context, explicit_workers)?;
    }
    // Every branch of a round owns a slot, even when fewer of them run at the same time.
    let workers = settings.fork.or(explicit_workers).unwrap_or(1);
    let fork_parallel = settings.fork.map(|branches| {
        if settings.fork_keep_context {
            1
        } else {
            explicit_workers.unwrap_or(branches).min(branches)
        }
    });
    let max_legs = match (explicit_legs, total_budget_cap) {
        (Some(n), _) => Some(n),
        (None, Some(_)) => None,
        (None, None) => Some(DEFAULT_SOLO_LEGS.saturating_mul(workers)),
    };
    let leg_budget = (settings.evals_per_leg.is_some() || settings.leg_minutes.is_some())
        .then_some(LegBudget {
            evals: settings.evals_per_leg,
            minutes: settings.leg_minutes,
        });
    if let Some(minutes) = settings.leg_minutes {
        if parsed.one("leg-timeout")?.is_some() {
            return Err(Error::Usage(
                "cannot set both --leg-minutes and --leg-timeout".to_owned(),
            ));
        }
        leg_timeout_secs = minutes_to_whole_secs(minutes);
    }
    let usage = std::sync::Arc::new(UsageLog::start(state_dir, state));
    let eval_meter = std::sync::Arc::new(EvalMeter::logged(
        settings.eval_budget,
        state.evals_used,
        std::sync::Arc::clone(&usage),
    ));
    let paired_gate = settings.paired_reads.map(|reads| PairedGate {
        reads,
        bar_pct: settings.promote_bar_pct.unwrap_or(0.0),
    });
    if settings.no_hint && parsed.flag("hint-first-leg") {
        return Err(Error::Usage(
            "cannot set both --no-hint and --hint-first-leg".to_owned(),
        ));
    }
    let kit_dir = settings.kit.as_deref().map(PathBuf::from);
    let noise_reads = parsed.parse_u32("noise-reads")?;
    if noise_reads.is_some_and(|reads| !(2..=1000).contains(&reads)) {
        return Err(Error::Usage(
            "--noise-reads must be between 2 and 1000".to_owned(),
        ));
    }

    run_research_loop(
        &RunOptions {
            workspace,
            state_dir,
            nc_bin: &nc_bin,
            models: &models,
            thinking: thinking.as_deref(),
            referee_thinking: Some(referee_thinking.as_str()),
            extra_nc_args: &extra_nc_args,
            workers,
            fork_parallel,
            fork_solo: settings.fork_solo,
            fork_keep_context: settings.fork_keep_context,
            swarm_mode,
            seed_dirs: &seed_dirs,
            max_legs,
            leg_budget_override,
            total_budget_cap,
            base_plateau_threshold,
            referee_enabled: !parsed.flag("no-referee") && leg_budget.is_none(),
            referee_wall_interval_secs,
            context_window_override,
            leg_timeout_secs,
            apply_to_workspace: !parsed.flag("no-apply"),
            kit_dir: kit_dir.as_deref(),
            paired_gate,
            no_hint: settings.no_hint,
            leg_budget,
            eval_meter,
            usage: &usage,
            swarm: SwarmRules {
                archive: settings.archive,
                rc2: settings.rc2,
                merge_every: settings.merge_every,
                verifier: settings.verifier,
            },
            rules_cmd: settings.rules_cmd.as_deref(),
            noise_reads,
        },
        plan,
        state,
        err_out,
    )
}

/// Counts what a killed run had spent since it last wrote `state.json`.
fn recover_usage(state_dir: &Path, state: &mut RunState, err_out: &mut dyn Write) -> Result<()> {
    let found = usage::recover(state_dir, state)?;
    if found == usage::Recovered::default() {
        return Ok(());
    }
    let unpriced = match found.unpriced_calls {
        0 => String::new(),
        count => format!(" · {count} model call(s) cut off before their cost was known"),
    };
    writeln!(
        err_out,
        "nanoflush: the last run was cut short · also counting its {} evaluation(s) and {}{unpriced}",
        found.evals,
        found.spent.display_cents(),
    )
    .map_err(|err| Error::io("write usage notice", Path::new("stderr"), err))
}

fn check_fork_mode(
    swarm_mode: SwarmMode,
    keep_context: bool,
    explicit_workers: Option<u32>,
) -> Result<()> {
    if keep_context && explicit_workers.is_some_and(|workers| workers > 1) {
        return Err(Error::Usage(
            "--fork-keep-context runs one branch at a time: a saved session only resumes in the \
             folder it was started in. Use --workers 1 or leave it out"
                .to_owned(),
        ));
    }
    if swarm_mode == SwarmMode::Isolated {
        return Err(Error::Usage(
            "--fork needs --swarm-mode greedy: every branch of a round starts from the shared best"
                .to_owned(),
        ));
    }
    Ok(())
}

/// Reads every fork flag into one [`ForkSettings`], checking each value on its own. Presets are
/// not expanded here.
fn fork_settings_from_flags(parsed: &ParsedArgs) -> Result<ForkSettings> {
    let evals_per_leg = parsed.parse_u32("evals-per-leg")?;
    if evals_per_leg == Some(0) {
        return Err(Error::Usage(
            "--evals-per-leg must be at least 1".to_owned(),
        ));
    }
    let leg_minutes = match parsed.one("leg-minutes")? {
        None => None,
        Some(raw) => match raw.trim().parse::<f64>() {
            Ok(val) if val.is_finite() && val > 0.0 && val <= 100_000.0 => Some(val),
            _ => {
                return Err(Error::Usage(format!(
                    "--leg-minutes must be a positive number of minutes, got {raw:?}"
                )));
            }
        },
    };
    let paired_reads = parsed.parse_u32("paired-reads")?;
    if paired_reads == Some(0) {
        return Err(Error::Usage(
            "--paired-reads must be at least 1 (omit the flag to disable the gate)".to_owned(),
        ));
    }
    let promote_bar_pct = match parsed.one("promote-bar")? {
        None => None,
        Some(raw) => match raw.trim().trim_end_matches('%').parse::<f64>() {
            Ok(val) if val.is_finite() && val >= 0.0 => Some(val),
            _ => {
                return Err(Error::Usage(format!(
                    "--promote-bar must be a non-negative percentage, got {raw:?}"
                )));
            }
        },
    };
    let eval_budget = parsed.parse_opt_u64("eval-budget")?;
    if eval_budget == Some(0) {
        return Err(Error::Usage("--eval-budget must be at least 1".to_owned()));
    }
    let merge_every = parsed.parse_u32("merge-every")?;
    if merge_every == Some(0) {
        return Err(Error::Usage("--merge-every must be at least 1".to_owned()));
    }
    let fork = parsed.parse_u32("fork")?;
    if fork.is_some_and(|branches| branches < 2) {
        return Err(Error::Usage("--fork must be at least 2".to_owned()));
    }
    let fork_solo = parsed.parse_u32("fork-solo")?;
    if fork_solo == Some(0) {
        return Err(Error::Usage("--fork-solo must be at least 1".to_owned()));
    }
    let rules_cmd = parsed.one("rules-cmd")?;
    if rules_cmd
        .as_deref()
        .is_some_and(|cmd| cmd.trim().is_empty())
    {
        return Err(Error::Usage("--rules-cmd must not be empty".to_owned()));
    }
    let kit = parsed
        .one("kit")?
        .map(|raw| {
            fs::canonicalize(&raw)
                .map(|path| path.to_string_lossy().into_owned())
                .map_err(|err| Error::io("resolve --kit directory", &raw, err))
        })
        .transpose()?;
    Ok(ForkSettings {
        methods: ForkSettings::parse_methods(&parsed.many("method"))?,
        kit,
        paired_reads,
        promote_bar_pct,
        verifier: parsed.flag("verifier"),
        archive: parsed.flag("archive"),
        rc2: parsed.flag("rc2"),
        merge_every,
        fork,
        fork_solo,
        fork_keep_context: parsed.flag("fork-keep-context"),
        evals_per_leg,
        leg_minutes,
        eval_budget,
        no_hint: parsed.flag("no-hint"),
        rules_cmd,
    })
}

/// Works out the rules of this run and records them in `state.json`.
///
/// - Rule flags given: they are used (presets expanded). If the run was started with different
///   rules, that is an error unless `--change-rules` is set.
/// - No rule flag given: a run that was started with rules is resumed with those same rules.
///
/// A run with completed legs and no recorded rules was started as upstream, and that counts as
/// its recorded rules.
fn resolve_fork_settings(
    parsed: &ParsedArgs,
    state_dir: &Path,
    state: &mut RunState,
    err_out: &mut dyn Write,
) -> Result<ForkSettings> {
    let explicit = fork_settings_from_flags(parsed)?;
    let change_rules = parsed.flag("change-rules");
    let recorded = state
        .fork_settings
        .clone()
        .or_else(|| (!state.completed_legs.is_empty()).then(ForkSettings::default));
    // `--eval-budget` is a property of the experiment, not a rule of the method: given alone, it
    // changes the budget and keeps every recorded rule.
    let only_eval_budget = explicit.eval_budget.is_some()
        && ForkSettings {
            eval_budget: None,
            ..explicit.clone()
        }
        .is_upstream();
    let before = recorded.clone();
    let settings = match recorded {
        Some(prev) if only_eval_budget && !change_rules => ForkSettings {
            eval_budget: explicit.eval_budget,
            ..prev
        },
        Some(prev) if explicit.is_upstream() && !change_rules => {
            if !prev.is_upstream() {
                writeln!(
                    err_out,
                    "nanoflush: resuming with the rules this run was started with"
                )
                .map_err(|err| Error::io("write rules summary", Path::new("stderr"), err))?;
            }
            prev
        }
        prev => {
            let mut given = explicit;
            given.expand_presets()?;
            given.validate()?;
            if let Some(prev) = prev
                && prev != given
                && !change_rules
            {
                return Err(Error::Usage(format!(
                    "this run was started with other rules.\n  recorded: {}\n  given:    {}\n\
                     Repeat the recorded rules, pass no rule flags to reuse them, add \
                     --change-rules to switch from here on, or use --reinit to start over.",
                    prev.describe(),
                    given.describe()
                )));
            }
            given
        }
    };
    if let Some(prev) = before
        && prev != settings
    {
        // Leave a trace in the ledger, so legs can be matched to the rules they ran under.
        append_history_line(
            state_dir,
            &json!({
                "event": "rules_changed",
                "unix_ms": current_unix_ms(),
                "after_leg": state.completed_legs.iter().map(|rec| rec.leg).max().unwrap_or(0),
                "from": prev,
                "to": settings,
            }),
        )?;
    }
    let to_record = (!settings.is_upstream()).then(|| settings.clone());
    if state.fork_settings != to_record {
        state.fork_settings = to_record;
        write_json_atomic(&state_dir.join("state.json"), state)?;
    }
    Ok(settings)
}

/// Rounds a validated `--leg-minutes` value up to whole seconds (at least one).
fn minutes_to_whole_secs(minutes: f64) -> u64 {
    std::time::Duration::try_from_secs_f64(minutes * 60.0).map_or(1, |dur| {
        (dur.as_secs() + u64::from(dur.subsec_nanos() > 0)).max(1)
    })
}

fn parse_positive_usd(flag_name: &str, raw: &str) -> Result<NanoUsd> {
    let parsed = NanoUsd::parse_decimal(raw)?;
    if parsed.is_zero() {
        return Err(Error::Usage(format!(
            "--{flag_name} must be greater than $0"
        )));
    }
    Ok(parsed)
}

fn cmd_eval(parsed: &ParsedArgs, out: &mut dyn Write) -> Result<()> {
    parsed.allow(&["cd", "state-dir", "eval-timeout"], &["best"])?;
    if parsed.words.len() > 1 {
        return Err(Error::Usage(
            "`nanoflush eval` takes no positional arguments (evaluates workspace or --best)"
                .to_owned(),
        ));
    }
    let (workspace, state_dir) = resolve_paths(parsed)?;
    let plan = load_plan(&state_dir)?;
    let timeout = parsed.parse_u64("eval-timeout", plan.eval_timeout_secs)?;
    if timeout == 0 {
        return Err(Error::Usage("--eval-timeout must be >= 1".to_owned()));
    }
    let candidate_dir = if parsed.flag("best") {
        let state = load_or_init_state(&state_dir, plan.baseline_score, NanoUsd::ZERO)?;
        promotion::committed_dir(
            &state_dir.join("best"),
            &plan.keep,
            state.incumbent_files.as_deref(),
        )
    } else {
        workspace
    };
    let outcome = evaluate_clean(
        &state_dir.join("base"),
        &candidate_dir,
        &plan.keep,
        &plan.eval_command,
        &state_dir.join("scratch").join("cli-eval"),
        timeout,
    )?;
    let report = json!({
        "score": outcome.score,
        "formatted_score": format_score(outcome.score),
        "unit": plan.unit,
        "direction": plan.direction,
        "duration_ms": outcome.duration_ms,
        "source": if parsed.flag("best") { "best" } else { "workspace" },
    });
    let text = serde_json::to_string_pretty(&report)
        .map_err(|err| Error::json("serialize eval report", err))?;
    writeln!(out, "{text}").map_err(|err| Error::io("write eval report", Path::new("stdout"), err))
}

fn cmd_status(parsed: &ParsedArgs, out: &mut dyn Write) -> Result<()> {
    parsed.allow(&["cd", "state-dir"], &[])?;
    if parsed.words.len() > 1 {
        return Err(Error::Usage(
            "`nanoflush status` takes no positional arguments".to_owned(),
        ));
    }
    let (_workspace, state_dir) = resolve_paths(parsed)?;
    let plan = load_plan(&state_dir)?;
    let mut state = load_or_init_state(&state_dir, plan.baseline_score, NanoUsd::ZERO)?;
    usage::add_unsettled(&state_dir, &mut state)?;
    let next_idx = u32::try_from(state.completed_legs.len()).unwrap_or(u32::MAX);
    let next_target_policy = match plan.select_target(next_idx, state.incumbent_score) {
        TargetChoice::Unhinted => json!("unhinted"),
        TargetChoice::Milestone(val) => json!(val),
        TargetChoice::DynamicStretch => json!("multi_tier_llm_stretch_hint"),
    };
    let status = json!({
        "goal": plan.goal,
        "keep": plan.keep,
        "direction": plan.direction,
        "unit": plan.unit,
        "baseline_score": plan.baseline_score,
        "incumbent_score": state.incumbent_score,
        "incumbent_leg": state.incumbent_leg,
        "pool_consecutive_stalls": state.pool_consecutive_stalls,
        "next_leg": next_idx.saturating_add(1),
        "next_target_policy": next_target_policy,
        "targets": plan.targets,
        "leg_safety_budget_usd": plan.leg_budget_usd,
        "total_budget_usd": plan.total_budget_usd,
        "total_spent_usd": state.total_spent_usd,
        "unfinished_spend_usd": state.unfinished_spend_usd,
        "unpriced_calls": state.unpriced_calls,
        "evals_used": state.evals_used,
        "fork_settings": state.fork_settings,
        "noise": state.noise,
        "islands": state.islands,
        "open_round": state.open_round.as_ref().map(OpenRound::summary),
        "completed_legs": state.completed_legs,
    });
    let text =
        serde_json::to_string_pretty(&status).map_err(|err| Error::json("format status", err))?;
    writeln!(out, "{text}").map_err(|err| Error::io("write status", Path::new("stdout"), err))
}

fn print_plan_summary(
    plan: &Plan,
    state_dir: &Path,
    setup_cost: NanoUsd,
    err_out: &mut dyn Write,
) -> Result<()> {
    let unit = unit_pad(&plan.unit);
    let hint_mode = if !plan.targets.is_empty() {
        let rungs: Vec<String> = plan.targets.iter().copied().map(format_score).collect();
        format!("fixed ladder [{}]", rungs.join(" -> "))
    } else if plan.hint_first_leg {
        "multi-tier stateless LLM stretch hint on every leg (tight / medium / bold)".to_owned()
    } else {
        "unhinted leg 1, multi-tier stateless LLM stretch hint on leg 2+ (tight / medium / bold)"
            .to_owned()
    };
    writeln!(
        err_out,
        "nanoflush: plan saved to {} (setup {}):\n  \
         goal:         {}\n  \
         keep:         {}\n  \
         baseline:     {}{unit} ({})\n  \
         hint policy:  {hint_mode}\n  \
         referee:      +5% context / 12m wall-clock Two-Gate referee (bar {}; +10% token headroom per stall)\n  \
         leg ceiling:  {}\n  \
         rationale:    {}",
        state_dir.join("plan.json").display(),
        setup_cost.display_cents(),
        plan.goal,
        plan.keep.join(", "),
        format_score(plan.baseline_score),
        plan.direction.as_str(),
        default_base_threshold(),
        plan.leg_budget_usd.display_cents(),
        if plan.rationale.is_empty() {
            "(none)"
        } else {
            &plan.rationale
        },
    )
    .map_err(|err| Error::io("write plan summary", Path::new("stderr"), err))
}
