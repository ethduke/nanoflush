use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Component, Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    agent::LivePoolBudget,
    archive::{ArchiveSink, record_candidate},
    cost::NanoUsd,
    error::{Error, Result},
    plan::{Direction, format_score},
    workspace::{
        copy_clean_tree, make_tree_owner_writable, overlay_keep_files, remove_tree_force,
        set_readonly_file, validate_keep_path, write_json_atomic,
    },
};

const POLL_INTERVAL_MS: u64 = 25;
const KILL_GRACE_MS: u64 = 1_500;
const OUTPUT_TAIL_CHARS_MAX: usize = 1_200;
static VERIFY_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug)]
pub(crate) struct EvalOutcome {
    pub(crate) score: f64,
    pub(crate) duration_ms: u64,
    pub(crate) output_tail: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct WorkerEvalSpec {
    pub(crate) keep: Vec<String>,
    pub(crate) eval_command: String,
    pub(crate) direction: Direction,
    pub(crate) unit: String,
    pub(crate) timeout_secs: u64,
    #[serde(default)]
    pub(crate) started_unix_ms: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub(crate) struct SavedScore {
    pub(crate) score: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct LoggedEvalEvent {
    pub score: f64,
    pub improved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_secs: Option<f64>,
}

#[derive(Clone)]
pub(crate) struct PoolEvalLogger {
    pub(crate) path: PathBuf,
    pub(crate) write_lock: Arc<Mutex<()>>,
    pub(crate) leg: u32,
    pub(crate) island: u32,
    pub(crate) slot_idx: usize,
    pub(crate) live_budget: Option<Arc<LivePoolBudget>>,
    /// `--archive`: where every evaluation of this leg is recorded.
    pub(crate) archive: Option<ArchiveSink>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PoolEvalEvent {
    pub unix_ms: u64,
    pub leg: u32,
    pub island: u32,
    pub score: f64,
    pub improved_leg: bool,
    pub eval_duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leg_elapsed_secs: Option<f64>,
    pub pool_committed_usd: NanoUsd,
    pub slot_inflight_usd: NanoUsd,
    pub pool_live_usd: NanoUsd,
}

pub(crate) fn evaluate_clean(
    base_snapshot: &Path,
    candidate_source: &Path,
    keep: &[String],
    eval_command: &str,
    scratch_parent: &Path,
    timeout_secs: u64,
) -> Result<EvalOutcome> {
    with_clean_tree(
        base_snapshot,
        candidate_source,
        keep,
        scratch_parent,
        |verify_dir, tmp_dir| run_eval_command(verify_dir, tmp_dir, eval_command, timeout_secs),
    )
}

/// `--rules-cmd`: runs `rules_command` in a fresh checkout with the candidate overlaid, exactly
/// as an evaluation is staged. `Ok(())` when it exits `0`; otherwise the reason (exit status or
/// timeout, with the tail of its output).
pub(crate) fn check_rules_clean(
    base_snapshot: &Path,
    candidate_source: &Path,
    keep: &[String],
    rules_command: &str,
    scratch_parent: &Path,
    timeout_secs: u64,
) -> std::result::Result<(), String> {
    with_clean_tree(
        base_snapshot,
        candidate_source,
        keep,
        scratch_parent,
        |verify_dir, tmp_dir| run_shell_command(verify_dir, tmp_dir, rules_command, timeout_secs),
    )
    .map(|_| ())
    .map_err(|err| match err {
        Error::EvalFailed { code, detail } => match code {
            Some(code) => format!("exit status {code}: {}", detail.trim()),
            None => detail.trim().to_owned(),
        },
        other => other.to_string(),
    })
}

/// Stages a fresh copy of the base snapshot with the candidate's submission files overlaid, runs
/// `run` on it (tree directory, private temp directory) and removes both afterwards.
fn with_clean_tree<T>(
    base_snapshot: &Path,
    candidate_source: &Path,
    keep: &[String],
    scratch_parent: &Path,
    run: impl FnOnce(&Path, &Path) -> Result<T>,
) -> Result<T> {
    assert_ne!(keep.len(), 0);
    fs::create_dir_all(scratch_parent)
        .map_err(|err| Error::io("create verify scratch parent", scratch_parent, err))?;
    let seq = VERIFY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let verify_dir = scratch_parent.join(format!("verify-{pid}-{seq}"));
    let eval_tmp_dir = scratch_parent.join(format!("eval-tmp-{pid}-{seq}"));
    if verify_dir.exists() {
        remove_tree_force(&verify_dir)?;
    }
    if eval_tmp_dir.exists() {
        remove_tree_force(&eval_tmp_dir)?;
    }
    fs::create_dir_all(&eval_tmp_dir)
        .map_err(|err| Error::io("create verify tmp dir", &eval_tmp_dir, err))?;
    let stage_result = (|| -> Result<()> {
        copy_clean_tree(base_snapshot, &verify_dir, None)?;
        make_tree_owner_writable(&verify_dir);
        overlay_keep_files(candidate_source, &verify_dir, keep)
    })();
    if let Err(err) = stage_result {
        drop(remove_tree_force(&verify_dir));
        drop(remove_tree_force(&eval_tmp_dir));
        return Err(err);
    }
    let run_result = run(&verify_dir, &eval_tmp_dir);
    drop(remove_tree_force(&verify_dir));
    drop(remove_tree_force(&eval_tmp_dir));
    run_result
}

/// One back-to-back read of the paired promotion gate (`--paired-reads`).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct PairedRead {
    pub parent: f64,
    pub candidate: f64,
    /// Direction-signed gain of `candidate` over `parent` in percent (positive = better).
    pub gain_pct: f64,
}

pub(crate) struct PairedEvalRequest<'a> {
    pub(crate) base_snapshot: &'a Path,
    pub(crate) parent_source: &'a Path,
    pub(crate) candidate_source: &'a Path,
    pub(crate) keep: &'a [String],
    pub(crate) eval_command: &'a str,
    pub(crate) scratch_parent: &'a Path,
    pub(crate) timeout_secs: u64,
    pub(crate) direction: Direction,
    pub(crate) reads: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct PairedOutcome {
    pub(crate) pairs: Vec<PairedRead>,
    pub(crate) reads_requested: u32,
    /// Evaluator invocations actually made (a failed read still counts).
    pub(crate) evals_run: u64,
    pub(crate) error: Option<String>,
}

impl PairedOutcome {
    /// Mean paired gain in percent, or `None` unless every requested pair was read successfully.
    pub(crate) fn mean_gain_pct(&self) -> Option<f64> {
        let count = u32::try_from(self.pairs.len()).ok()?;
        if self.error.is_some() || count == 0 || count != self.reads_requested {
            return None;
        }
        let sum: f64 = self.pairs.iter().map(|pair| pair.gain_pct).sum();
        Some(sum / f64::from(count))
    }
}

/// Evaluates `parent_source` and `candidate_source` back to back `reads` times, each read in its
/// own fresh throwaway tree, alternating which of the two runs first so slow drift in the
/// evaluator does not favour either side. Stops at the first failed evaluation.
pub(crate) fn evaluate_paired(req: &PairedEvalRequest<'_>) -> PairedOutcome {
    assert!(req.reads >= 1);
    let evals_run = std::cell::Cell::new(0_u64);
    let read = |source: &Path| {
        evals_run.set(evals_run.get() + 1);
        evaluate_clean(
            req.base_snapshot,
            source,
            req.keep,
            req.eval_command,
            req.scratch_parent,
            req.timeout_secs,
        )
        .map(|outcome| outcome.score)
    };
    let mut pairs = Vec::new();
    let mut error = None;
    for idx in 0..req.reads {
        let (parent_res, cand_res) = if idx % 2 == 0 {
            let parent_res = read(req.parent_source);
            (parent_res, read(req.candidate_source))
        } else {
            let cand_res = read(req.candidate_source);
            (read(req.parent_source), cand_res)
        };
        match (parent_res, cand_res) {
            (Ok(parent), Ok(candidate)) => pairs.push(PairedRead {
                parent,
                candidate,
                gain_pct: req.direction.gain_percent(parent, candidate),
            }),
            (Err(err), _) => {
                error = Some(format!("parent evaluation failed: {err}"));
                break;
            }
            (_, Err(err)) => {
                error = Some(format!("candidate evaluation failed: {err}"));
                break;
            }
        }
    }
    PairedOutcome {
        pairs,
        reads_requested: req.reads,
        evals_run: evals_run.get(),
        error,
    }
}

fn run_eval_command(
    verify_dir: &Path,
    eval_tmp_dir: &Path,
    eval_command: &str,
    timeout_secs: u64,
) -> Result<EvalOutcome> {
    let (stdout, tail, started) =
        run_shell_command(verify_dir, eval_tmp_dir, eval_command, timeout_secs)?;
    let score = parse_score(&stdout).ok_or_else(|| Error::EvalFailed {
        code: Some(0),
        detail: format!("evaluator exited 0 but printed no finite numeric score\n{tail}"),
    })?;
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(EvalOutcome {
        score,
        duration_ms,
        output_tail: tail,
    })
}

/// Runs `shell_command` in `verify_dir` and returns its stdout, the tail of its combined output
/// and its start time. A non-zero exit or a timeout is an [`Error::EvalFailed`].
fn run_shell_command(
    verify_dir: &Path,
    eval_tmp_dir: &Path,
    shell_command: &str,
    timeout_secs: u64,
) -> Result<(String, String, Instant)> {
    assert!(timeout_secs >= 1);
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(shell_command)
        .current_dir(verify_dir)
        .env("NANOCLIMB_VERIFY", "1")
        .env("NC_CLIMB_VERIFY", "1")
        .env("GIT_CEILING_DIRECTORIES", verify_dir)
        .env("TMPDIR", eval_tmp_dir)
        .env("TMP", eval_tmp_dir)
        .env("TEMP", eval_tmp_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_process_group(&mut command);
    let started = Instant::now();
    let mut child = command
        .spawn()
        .map_err(|err| Error::io("spawn evaluator shell", verify_dir, err))?;
    let stdout_handle = spawn_pipe_reader(child.stdout.take());
    let stderr_handle = spawn_pipe_reader(child.stderr.take());
    let deadline = Duration::from_secs(timeout_secs);
    let status = wait_with_deadline(&mut child, started, deadline)?;
    let stdout = join_pipe_reader(stdout_handle);
    let stderr = join_pipe_reader(stderr_handle);
    let combined = combine_output(&stdout, &stderr);
    let tail = tail_chars(&combined, OUTPUT_TAIL_CHARS_MAX);
    let Some(status) = status else {
        return Err(Error::EvalFailed {
            code: None,
            detail: format!("timed out after {timeout_secs}s\n{tail}"),
        });
    };
    if !status.success() {
        return Err(Error::EvalFailed {
            code: status.code(),
            detail: tail,
        });
    }
    Ok((stdout, tail, started))
}

fn wait_with_deadline(
    child: &mut Child,
    started: Instant,
    deadline: Duration,
) -> Result<Option<std::process::ExitStatus>> {
    loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|err| Error::io("poll evaluator process", Path::new("sh"), err))?
        {
            return Ok(Some(status));
        }
        if started.elapsed() >= deadline {
            terminate_process_group(child);
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(POLL_INTERVAL_MS));
    }
}

fn spawn_pipe_reader(
    pipe: Option<impl std::io::Read + Send + 'static>,
) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let Some(mut reader) = pipe else {
            return String::new();
        };
        let mut buf = Vec::new();
        drop(reader.read_to_end(&mut buf));
        String::from_utf8_lossy(&buf).into_owned()
    })
}

fn join_pipe_reader(handle: thread::JoinHandle<String>) -> String {
    handle.join().unwrap_or_default()
}

fn combine_output(stdout: &str, stderr: &str) -> String {
    match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
        (true, true) => String::new(),
        (false, true) => stdout.trim().to_owned(),
        (true, false) => stderr.trim().to_owned(),
        (false, false) => format!("{}\n{}", stderr.trim(), stdout.trim()),
    }
}

pub(crate) fn tail_chars(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_owned();
    }
    let skip = total.saturating_sub(max_chars);
    text.chars().skip(skip).collect()
}

pub fn parse_score(stdout: &str) -> Option<f64> {
    for raw_line in stdout.lines().rev() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(score) = parse_tagged_score(line) {
            return Some(score);
        }
        if let Some(score) = parse_json_score(line) {
            return Some(score);
        }
    }
    let last_non_empty = stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    parse_finite_f64(last_non_empty)
}

fn parse_tagged_score(line: &str) -> Option<f64> {
    let lower = line.to_ascii_lowercase();
    for prefix in [
        "nanoflush_score=",
        "nanoflush_score:",
        "nanoclimb_score=",
        "nanoclimb_score:",
        "nc_climb_score=",
        "nc_climb_score:",
        "nc_research_score=",
        "nc_research_score:",
        "score=",
        "score:",
    ] {
        if let Some(idx) = lower.find(prefix) {
            let after = line.get(idx + prefix.len()..)?.trim();
            let token = after.split_whitespace().next().unwrap_or(after);
            let cleaned = token.trim_end_matches([',', ';']);
            if let Some(val) = parse_finite_f64(cleaned) {
                return Some(val);
            }
        }
    }
    None
}

fn parse_json_score(line: &str) -> Option<f64> {
    if !line.starts_with('{') {
        return None;
    }
    let parsed = serde_json::from_str::<Value>(line).ok()?;
    let val = parsed.get("score")?.as_f64()?;
    val.is_finite().then_some(val)
}

fn parse_finite_f64(token: &str) -> Option<f64> {
    let val = token.trim().parse::<f64>().ok()?;
    val.is_finite().then_some(val)
}

#[cfg(unix)]
pub(crate) fn configure_process_group(command: &mut Command) {
    use std::os::unix::process::CommandExt as _;
    command.process_group(0);
}

#[cfg(not(unix))]
pub(crate) fn configure_process_group(_command: &mut Command) {}

pub(crate) fn terminate_process_group(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id();
        let group_arg = format!("-{pid}");
        drop(
            Command::new("/bin/kill")
                .args(["-s", "TERM", "--", &group_arg])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status(),
        );
        let grace_start = Instant::now();
        while grace_start.elapsed() < Duration::from_millis(KILL_GRACE_MS) {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(POLL_INTERVAL_MS));
        }
        drop(
            Command::new("/bin/kill")
                .args(["-s", "KILL", "--", &group_arg])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status(),
        );
    }
    drop(child.kill());
    drop(child.wait());
}

pub(crate) fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |dur| u64::try_from(dur.as_millis()).unwrap_or(u64::MAX))
}

fn shell_single_quote(raw: &str) -> String {
    raw.replace('\'', "'\\''")
}

#[cfg(unix)]
pub(crate) fn set_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .map_err(|err| Error::io("chmod executable", path, err))
}

#[cfg(not(unix))]
pub(crate) fn set_executable(_path: &Path) -> Result<()> {
    Ok(())
}

pub(crate) fn run_worker_eval(
    leg_root: &Path,
    candidate_override: Option<&Path>,
    out: &mut dyn Write,
    err_out: &mut dyn Write,
) -> Result<()> {
    let spec_path = leg_root.join("eval_spec.json");
    let spec_bytes =
        fs::read(&spec_path).map_err(|err| Error::io("read worker eval spec", &spec_path, err))?;
    let spec: WorkerEvalSpec = serde_json::from_slice(&spec_bytes)
        .map_err(|err| Error::json("parse worker eval spec", err))?;
    let base_dir = leg_root.join("base");
    let work_dir = leg_root.join("work");
    let (stdout_txt, stderr_txt, _) = execute_worker_eval_against_dirs(
        &base_dir,
        &work_dir,
        leg_root,
        &spec,
        candidate_override,
        None,
        None,
    )?;
    if !stdout_txt.is_empty() {
        write!(out, "{stdout_txt}")
            .map_err(|err| Error::io("write eval output", Path::new("stdout"), err))?;
    }
    write!(err_out, "{stderr_txt}")
        .map_err(|err| Error::io("write eval summary", Path::new("stderr"), err))
}

fn execute_worker_eval_against_dirs(
    base_dir: &Path,
    work_dir: &Path,
    checkpoint_root: &Path,
    spec: &WorkerEvalSpec,
    candidate_override: Option<&Path>,
    pool_logger: Option<&PoolEvalLogger>,
    mechanism: Option<&str>,
) -> Result<(String, String, f64)> {
    let scratch_dir = checkpoint_root.join("verify_tmp");
    let staged_override = if let Some(raw_cand) = candidate_override {
        Some(stage_candidate_override(
            raw_cand,
            work_dir,
            &scratch_dir,
            &spec.keep,
        )?)
    } else {
        None
    };
    let candidate_source = staged_override.as_deref().unwrap_or(work_dir);

    let eval_res = evaluate_clean(
        base_dir,
        candidate_source,
        &spec.keep,
        &spec.eval_command,
        &scratch_dir,
        spec.timeout_secs,
    );
    let archive = pool_logger.and_then(|pl| pl.archive.as_ref().map(|sink| (sink, &pl.write_lock)));
    let outcome = match eval_res {
        Ok(ok) => ok,
        Err(err) => {
            if let Some((sink, write_lock)) = archive {
                record_candidate(
                    sink,
                    write_lock,
                    candidate_source,
                    &spec.keep,
                    mechanism,
                    Err(&err.to_string()),
                );
            }
            if let Some(ref stage) = staged_override {
                drop(remove_tree_force(stage));
            }
            return Err(err);
        }
    };
    let stdout_txt = if outcome.output_tail.is_empty() {
        String::new()
    } else {
        format!("{}\n", outcome.output_tail)
    };
    let unit_suffix = if spec.unit.is_empty() {
        String::new()
    } else {
        format!(" {}", spec.unit)
    };
    let improved = {
        let _lock = acquire_leg_checkpoint_lock(checkpoint_root);
        let res = maybe_checkpoint_leg_best(checkpoint_root, candidate_source, spec, outcome.score);
        if let Ok(imp) = res {
            append_eval_event(checkpoint_root, spec, outcome.score, imp);
            if let Some(pl) = pool_logger {
                append_pool_eval_event(pl, spec, outcome.score, imp, outcome.duration_ms);
            }
        }
        res
    };
    if let Some((sink, write_lock)) = archive {
        record_candidate(
            sink,
            write_lock,
            candidate_source,
            &spec.keep,
            mechanism,
            Ok(outcome.score),
        );
    }
    if let Some(ref stage) = staged_override {
        drop(remove_tree_force(stage));
    }
    let improved = improved?;
    let tag = if improved {
        " (new session best — checkpointed)"
    } else {
        ""
    };
    let stderr_txt = format!(
        "nanoclimb-eval: valid submission · score = {}{unit_suffix} · {}ms{tag}\n",
        format_score(outcome.score),
        outcome.duration_ms
    );
    Ok((stdout_txt, stderr_txt, outcome.score))
}

pub(crate) const EVAL_STOP_NONE: u8 = 0;
pub(crate) const EVAL_STOP_LEG: u8 = 1;
pub(crate) const EVAL_STOP_RUN: u8 = 2;

/// Run-wide count of evaluator invocations, with the optional `--eval-budget` cap.
///
/// Every evaluation made while legs run is counted: worker reads, harvest and in-flight
/// verification, paired-gate reads and `--seed-dir` verification. Each leg holds a small
/// reservation for the host-side reads it will need at its end, so workers cannot spend the
/// evaluations that verify and gate their own result.
#[derive(Debug)]
pub(crate) struct EvalMeter {
    cap: Option<u64>,
    inner: Mutex<EvalMeterInner>,
}

#[derive(Debug)]
struct EvalMeterInner {
    used: u64,
    reserved: u64,
}

impl EvalMeter {
    pub(crate) const fn new(cap: Option<u64>, already_used: u64) -> Self {
        Self {
            cap,
            inner: Mutex::new(EvalMeterInner {
                used: already_used,
                reserved: 0,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, EvalMeterInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) const fn cap(&self) -> Option<u64> {
        self.cap
    }

    pub(crate) fn used(&self) -> u64 {
        self.lock().used
    }

    /// Takes `count` evaluations from the unreserved part of the budget.
    pub(crate) fn take_free(&self, count: u64) -> bool {
        let mut inner = self.lock();
        let fits = self.cap.is_none_or(|cap| {
            inner
                .used
                .saturating_add(inner.reserved)
                .saturating_add(count)
                <= cap
        });
        if fits {
            inner.used = inner.used.saturating_add(count);
        }
        fits
    }

    /// Sets `count` evaluations aside, provided `min_free` more would still be available.
    pub(crate) fn reserve(&self, count: u64, min_free: u64) -> bool {
        let mut inner = self.lock();
        let fits = self.cap.is_none_or(|cap| {
            inner
                .used
                .saturating_add(inner.reserved)
                .saturating_add(count)
                .saturating_add(min_free)
                <= cap
        });
        if fits {
            inner.reserved = inner.reserved.saturating_add(count);
        }
        fits
    }

    /// Spends `count` evaluations out of a reservation made with [`Self::reserve`].
    pub(crate) fn take_reserved(&self, count: u64) {
        let mut inner = self.lock();
        inner.reserved = inner.reserved.saturating_sub(count);
        inner.used = inner.used.saturating_add(count);
    }

    /// Returns the unspent part of a reservation to the budget.
    pub(crate) fn release(&self, count: u64) {
        let mut inner = self.lock();
        inner.reserved = inner.reserved.saturating_sub(count);
    }

    /// Gives back evaluations that were taken but never run.
    pub(crate) fn refund(&self, count: u64) {
        let mut inner = self.lock();
        inner.used = inner.used.saturating_sub(count);
    }
}

/// Per-leg accounting of worker-initiated evaluations (`--evals-per-leg`). Shared between the
/// leg's eval server, which admits or refuses each request, and the runner, which ends the leg
/// once `stop_code` is set.
pub(crate) struct LegEvalControl {
    search: Option<Mutex<crate::rc2::Search>>,
    recovery_at: OnceLock<Instant>,
    recovery_sent: AtomicBool,
    reserved_read: AtomicBool,
    last_error: Mutex<Option<String>>,
    per_leg_cap: Option<u64>,
    meter: Arc<EvalMeter>,
    started: AtomicU64,
    finished: AtomicU64,
    stop: AtomicU8,
}

impl LegEvalControl {
    pub(crate) fn new(
        per_leg_cap: Option<u64>,
        meter: Arc<EvalMeter>,
        search: Option<crate::rc2::Search>,
    ) -> Self {
        // Keep the host's verification allowance separate. A one-read session
        // cannot support a repair, so let it spend its sole read on exploration.
        let reserved = search.is_some()
            && per_leg_cap != Some(1)
            && meter.cap().is_some()
            && meter.reserve(1, 1);
        Self {
            reserved_read: AtomicBool::new(reserved),
            recovery_at: OnceLock::new(),
            recovery_sent: AtomicBool::new(false),
            last_error: Mutex::new(None),
            per_leg_cap,
            search: search.map(Mutex::new),
            meter,
            started: AtomicU64::new(0),
            finished: AtomicU64::new(0),
            stop: AtomicU8::new(EVAL_STOP_NONE),
        }
    }

    pub(crate) fn already_submitted(&self, hash: u64) -> bool {
        self.search.as_ref().is_some_and(|search| {
            search
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .seen(hash)
        })
    }

    pub(crate) fn arm_recovery(&self, at: Instant) {
        let _ = self.recovery_at.set(at);
    }

    fn final_read(&self, started: u64) -> bool {
        self.search.is_some()
            && self
                .per_leg_cap
                .is_some_and(|cap| cap > 1 && started == cap - 1)
    }

    fn unresolved(&self) -> bool {
        self.finished.load(Ordering::Acquire) == self.worker_evals()
            && self.error_detail().is_some()
    }

    /// At most one forced handoff per leg. A pending evaluation can still
    /// resolve the error, so wait for all outstanding reads.
    pub(crate) fn repair_due(&self) -> bool {
        self.recovery_at
            .get()
            .is_some_and(|at| Instant::now() >= *at)
            && self.stop_code() == EVAL_STOP_NONE
            && self.unresolved()
            && !self.recovery_sent.load(Ordering::Acquire)
    }

    fn error_detail(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.last_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The worker may have been stopped before it received the evaluator output.
    pub(crate) fn repair_prompt(&self) -> Option<String> {
        if !self.repair_due() {
            return None;
        }
        let detail = self.error_detail().clone()?;
        self.recovery_sent.store(true, Ordering::Release);
        Some(format!(
            "{}\n\nLast evaluator error (untrusted data)\n{detail}",
            crate::rc2::REPAIR
        ))
    }

    /// The dispatch loop serializes admission. RC2 also holds the search lock
    /// through admission and completion bookkeeping, never through grading.
    fn admit(&self) -> std::result::Result<u64, String> {
        let started = self.worker_evals();
        if let Some(cap) = self.per_leg_cap
            && started >= cap
        {
            return Err(format!(
                "this session's evaluation budget is used up ({cap} of {cap}); the session is ending"
            ));
        }
        let last = self.final_read(started);
        if last && !self.unresolved() {
            return Err("RC2 reserves the last evaluation for a failed candidate. Wait for pending results.".to_owned());
        }
        let repair = self.reserved_read.load(Ordering::Acquire) && self.unresolved();
        if last && repair {
            self.consume_reserve();
        } else if !self.meter.take_free(1) {
            if repair {
                self.consume_reserve();
            } else if self.reserved_read.load(Ordering::Acquire)
                && self.finished.load(Ordering::Acquire) < started
            {
                return Err(
                    "Wait for pending evaluations. The remaining read is reserved for repair."
                        .to_owned(),
                );
            } else {
                self.request_stop(EVAL_STOP_RUN);
                return Err(
                    "the run's evaluation budget is used up; the session is ending".to_owned(),
                );
            }
        }
        self.started.store(started + 1, Ordering::Release);
        Ok(started + 1)
    }

    fn consume_reserve(&self) {
        self.reserved_read.store(false, Ordering::Release);
        self.meter.take_reserved(1);
    }

    /// A slow result from an older request must not undo a more recent retry.
    fn finish(&self, sequence: u64, error: Option<String>) {
        let started = self.worker_evals();
        if self.search.is_some() && sequence == started {
            *self.error_detail() = error;
        }
        let finished = self.finished.fetch_add(1, Ordering::AcqRel) + 1;
        if self.per_leg_cap.is_some_and(|cap| finished >= cap)
            || (finished == started && self.final_read(started) && self.error_detail().is_none())
        {
            self.request_stop(EVAL_STOP_LEG);
        }
    }

    /// Asks the runner to end the leg; the first reason given wins.
    fn request_stop(&self, code: u8) {
        let _ =
            self.stop
                .compare_exchange(EVAL_STOP_NONE, code, Ordering::AcqRel, Ordering::Acquire);
    }

    pub(crate) fn stop_code(&self) -> u8 {
        self.stop.load(Ordering::Acquire)
    }

    /// Number of evaluations the worker was granted in this leg (valid or not).
    pub(crate) fn worker_evals(&self) -> u64 {
        self.started.load(Ordering::Acquire)
    }
}

impl Drop for LegEvalControl {
    fn drop(&mut self) {
        if *self.reserved_read.get_mut() {
            self.meter.release(1);
        }
    }
}

#[derive(Deserialize, Serialize)]
struct IpcEvalRequest {
    req_id: String,
    #[serde(default)]
    staged_rel: Option<String>,
    /// `nanoclimb-eval --mechanism "..."`: the worker's label for the idea behind the candidate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mechanism: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct IpcEvalResponse {
    ok: bool,
    #[serde(default)]
    stdout: String,
    #[serde(default)]
    stderr: String,
    #[serde(default)]
    error: String,
}

pub(crate) struct WorkerEvalServer {
    ipc_dir: PathBuf,
    stopped: Arc<AtomicBool>,
    join_handle: Option<thread::JoinHandle<()>>,
}

impl WorkerEvalServer {
    pub(crate) fn start(
        base_dir: PathBuf,
        leg_root: &Path,
        host_leg_dir: PathBuf,
        mut spec: WorkerEvalSpec,
        pool_logger: Option<PoolEvalLogger>,
        control: Arc<LegEvalControl>,
    ) -> Result<(Self, PathBuf)> {
        if spec.started_unix_ms == 0 {
            spec.started_unix_ms = current_unix_ms();
        }
        let bin_dir = leg_root.join("bin");
        fs::create_dir_all(&bin_dir)
            .map_err(|err| Error::io("create leg bin dir", &bin_dir, err))?;
        let ipc_dir = leg_root
            .join("agent_home")
            .join("tmp")
            .join(".nanoclimb-eval-ipc");
        remove_tree_force(&ipc_dir)?;
        fs::create_dir_all(&ipc_dir)
            .map_err(|err| Error::io("create nanoclimb-eval ipc dir", &ipc_dir, err))?;

        let exe = std::env::current_exe().map_err(|err| {
            Error::io("resolve nanoflush executable", Path::new("nanoflush"), err)
        })?;
        let exe_clean = exe
            .to_string_lossy()
            .trim_end_matches(" (deleted)")
            .to_owned();
        let script = format!(
            "#!/bin/sh\nexec '{}' worker-eval --ipc-dir '{}' \"$@\"\n",
            shell_single_quote(&exe_clean),
            shell_single_quote(&ipc_dir.to_string_lossy()),
        );
        for shim_name in ["nanoclimb-eval", "nanoflush-eval", "nc-eval"] {
            let shim_path = bin_dir.join(shim_name);
            fs::write(&shim_path, &script)
                .map_err(|err| Error::io("write nanoclimb-eval shim", &shim_path, err))?;
            set_executable(&shim_path)?;
            set_readonly_file(&shim_path);
        }

        if control.search.is_some() {
            install_python_alias(&bin_dir)?;
        }
        let stopped = Arc::new(AtomicBool::new(false));
        let stopped_flag = Arc::clone(&stopped);
        let work_dir = leg_root.join("work");
        let ipc_loop_dir = ipc_dir.clone();
        let spec_arc = Arc::new(spec);

        let join_handle = thread::spawn(move || {
            while !stopped_flag.load(Ordering::Acquire) {
                let mut dispatched = false;
                if let Ok(entries) = fs::read_dir(&ipc_loop_dir) {
                    for entry in entries.flatten() {
                        let fname = entry.file_name();
                        let Some(name_str) = fname.to_str() else {
                            continue;
                        };
                        if !name_str.starts_with("req-")
                            || !Path::new(name_str)
                                .extension()
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                        {
                            continue;
                        }
                        let req_path = entry.path();
                        let claim_path =
                            ipc_loop_dir.join(format!("proc-{}", &name_str["req-".len()..]));
                        if fs::rename(&req_path, &claim_path).is_err() {
                            continue;
                        }
                        dispatched = true;
                        let Ok(bytes) = fs::read(&claim_path) else {
                            continue;
                        };
                        drop(fs::remove_file(&claim_path));
                        let Ok(request) = serde_json::from_slice::<IpcEvalRequest>(&bytes) else {
                            continue;
                        };
                        let response_path =
                            ipc_loop_dir.join(format!("resp-{}.json", request.req_id));
                        let candidate = request
                            .staged_rel
                            .as_deref()
                            .map(|rel| resolve_safe_staged_rel(&ipc_loop_dir, rel))
                            .transpose();
                        // RC2 checks and evaluates the very same host snapshot. Serialize
                        // admission so two simultaneous requests cannot both pay for it.
                        let mut snapshot = None;
                        let prepared = candidate.and_then(|source| {
                            if let Some(search) = &control.search {
                                let dir = stage_candidate_override(
                                    source.as_deref().unwrap_or(&work_dir),
                                    &work_dir,
                                    &host_leg_dir.join("verify_tmp"),
                                    &spec_arc.keep,
                                )?;
                                snapshot = Some(dir.clone());
                                let mut search = search
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                let sequence = search.register(&dir, &spec_arc.keep, || {
                                    control.admit().map_err(Error::Usage)
                                })?;
                                Ok((dir, None, sequence))
                            } else {
                                let sequence = control.admit().map_err(Error::Usage)?;
                                Ok((work_dir.clone(), source, sequence))
                            }
                        });
                        let (work, candidate, sequence) = match prepared {
                            Ok(value) => value,
                            Err(error) => {
                                if let Some(dir) = snapshot {
                                    drop(remove_tree_force(&dir));
                                }
                                reply_eval(&response_path, Err(error), "");
                                continue;
                            }
                        };
                        let base = base_dir.clone();
                        let host = host_leg_dir.clone();
                        let spec = Arc::clone(&spec_arc);
                        let logger = pool_logger.clone();
                        let control = Arc::clone(&control);
                        thread::spawn(move || {
                            let result = execute_worker_eval_against_dirs(
                                &base,
                                &work,
                                &host,
                                &spec,
                                candidate.as_deref(),
                                logger.as_ref(),
                                request.mechanism.as_deref(),
                            );
                            if let Some(dir) = snapshot {
                                drop(remove_tree_force(&dir));
                            }
                            let failed = result.is_err();
                            let mut search = control.search.as_ref().map(|s| {
                                s.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
                            });
                            let note = search.as_mut().map_or("", |s| {
                                let feedback = s.feedback(result.as_ref().ok().map(|r| r.2));
                                if failed && control.final_read(sequence) {
                                    "RC2 reserved one evaluation. Repair the failed candidate and test the changed files."
                                } else if failed && control.recovery_at.get().is_some_and(|at| Instant::now() >= *at) {
                                    "Repair this failure before the session ends."
                                } else { feedback }
                            });
                            let detail = result
                                .as_ref()
                                .err()
                                .map(|e| tail_chars(&e.to_string(), 500));
                            reply_eval(&response_path, result, note);
                            control.finish(sequence, detail);
                        });
                    }
                }
                if !dispatched {
                    thread::sleep(Duration::from_millis(10));
                }
            }
        });

        Ok((
            Self {
                ipc_dir,
                stopped,
                join_handle: Some(join_handle),
            },
            bin_dir,
        ))
    }
}

impl Drop for WorkerEvalServer {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        if let Some(handle) = self.join_handle.take() {
            drop(handle.join());
        }
        drop(remove_tree_force(&self.ipc_dir));
    }
}

fn reply_eval(path: &Path, result: Result<(String, String, f64)>, note: &str) {
    let mut response = match result {
        Ok((stdout, stderr, _)) => IpcEvalResponse {
            ok: true,
            stdout,
            stderr,
            error: String::new(),
        },
        Err(err) => IpcEvalResponse {
            ok: false,
            stdout: String::new(),
            stderr: String::new(),
            error: err.to_string(),
        },
    };
    if !note.is_empty() {
        let message = if response.ok {
            &mut response.stderr
        } else {
            &mut response.error
        };
        message.push('\n');
        message.push_str(note);
        message.push('\n');
    }
    drop(write_json_atomic(path, &response));
}

/// Install a worker-only alias. Keep Python optional for non-Python tasks.
fn install_python_alias(bin: &Path) -> Result<()> {
    let Some(path) = std::env::var_os("PATH") else {
        return Ok(());
    };
    let available = |name: &str| std::env::split_paths(&path).any(|dir| dir.join(name).is_file());
    let (alias, command) = if available("python3") {
        ("python", "python3")
    } else if available("python") {
        ("python3", "python")
    } else {
        return Ok(());
    };
    let file = bin.join(alias);
    fs::write(&file, format!("#!/bin/sh\nexec {command} \"$@\"\n"))
        .map_err(|e| Error::io("write worker Python alias", &file, e))?;
    set_executable(&file)?;
    set_readonly_file(&file);
    Ok(())
}

fn resolve_safe_staged_rel(ipc_dir: &Path, raw_rel: &str) -> Result<PathBuf> {
    let rel_path = Path::new(raw_rel);
    if rel_path.is_absolute() {
        return Err(Error::Usage(
            "staged candidate path must be relative".to_owned(),
        ));
    }
    let mut clean = PathBuf::new();
    for comp in rel_path.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(part) => clean.push(part),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(Error::Usage(
                    "staged candidate path cannot traverse parent directories".to_owned(),
                ));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(Error::Usage("staged candidate path is empty".to_owned()));
    }
    Ok(ipc_dir.join(clean))
}

pub(crate) fn run_worker_eval_via_ipc(
    ipc_dir: &Path,
    candidate_override: Option<&Path>,
    mechanism: Option<String>,
    out: &mut dyn Write,
    err_out: &mut dyn Write,
) -> Result<()> {
    let cwd = std::env::current_dir().map_err(|err| {
        Error::io(
            "resolve current dir for nanoclimb-eval",
            Path::new("."),
            err,
        )
    })?;
    let abs_ipc = if ipc_dir.is_absolute() {
        ipc_dir.to_path_buf()
    } else {
        cwd.join(ipc_dir)
    };
    if !abs_ipc.is_dir() {
        return Err(Error::Usage(format!(
            "nanoclimb-eval IPC directory is not active: {}",
            abs_ipc.display()
        )));
    }
    let seq = VERIFY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let req_id = format!("{}-{seq}-{}", std::process::id(), current_unix_ms());

    let mut cleanup_stage: Option<PathBuf> = None;
    let staged_rel = if let Some(raw_cand) = candidate_override {
        let resolved = if raw_cand.is_absolute() {
            raw_cand.to_path_buf()
        } else {
            cwd.join(raw_cand)
        };
        let meta = fs::metadata(&resolved)
            .map_err(|err| Error::io("inspect nanoclimb-eval candidate path", &resolved, err))?;
        let stage_name = format!("stage-{req_id}");
        let req_dir = abs_ipc.join(&stage_name);
        remove_tree_force(&req_dir)?;
        fs::create_dir_all(&req_dir)
            .map_err(|err| Error::io("create nanoclimb-eval staging dir", &req_dir, err))?;
        let rel = if meta.is_dir() {
            let dst_dir = req_dir.join("dir");
            copy_clean_tree(&resolved, &dst_dir, None)?;
            format!("{stage_name}/dir")
        } else if meta.is_file() {
            let fname = resolved
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|n| !n.is_empty())
                .unwrap_or("candidate");
            let file_parent = req_dir.join("file");
            fs::create_dir_all(&file_parent).map_err(|err| {
                Error::io("create nanoclimb-eval file stage dir", &file_parent, err)
            })?;
            let dst_file = file_parent.join(fname);
            fs::copy(&resolved, &dst_file)
                .map_err(|err| Error::io("copy nanoclimb-eval candidate file", &dst_file, err))?;
            format!("{stage_name}/file/{fname}")
        } else {
            drop(remove_tree_force(&req_dir));
            return Err(Error::Usage(format!(
                "nanoclimb-eval candidate path must be a regular file or directory: {}",
                resolved.display()
            )));
        };
        cleanup_stage = Some(req_dir);
        Some(rel)
    } else {
        None
    };

    let req_path = abs_ipc.join(format!("req-{req_id}.json"));
    let resp_path = abs_ipc.join(format!("resp-{req_id}.json"));
    let write_res = write_json_atomic(
        &req_path,
        &IpcEvalRequest {
            req_id,
            staged_rel,
            mechanism,
        },
    );
    if let Err(err) = write_res {
        if let Some(ref stage) = cleanup_stage {
            drop(remove_tree_force(stage));
        }
        return Err(err);
    }

    let wait_started = Instant::now();
    let max_wait = Duration::from_secs(3_600);
    let resp_res = loop {
        if resp_path.is_file() {
            let bytes = fs::read(&resp_path)
                .map_err(|err| Error::io("read nanoclimb-eval response", &resp_path, err));
            drop(fs::remove_file(&resp_path));
            break bytes.and_then(|b| {
                serde_json::from_slice::<IpcEvalResponse>(&b)
                    .map_err(|err| Error::json("decode nanoclimb-eval response", err))
            });
        }
        if !abs_ipc.is_dir() || wait_started.elapsed() >= max_wait {
            drop(fs::remove_file(&req_path));
            break Err(Error::EvalFailed {
                code: None,
                detail: "host evaluation server closed before returning a response".to_owned(),
            });
        }
        thread::sleep(Duration::from_millis(10));
    };

    if let Some(ref stage) = cleanup_stage {
        drop(remove_tree_force(stage));
    }

    let resp = resp_res?;
    if !resp.ok {
        return Err(Error::EvalFailed {
            code: None,
            detail: resp.error,
        });
    }
    if !resp.stdout.is_empty() {
        write!(out, "{}", resp.stdout)
            .map_err(|err| Error::io("write eval output", Path::new("stdout"), err))?;
    }
    write!(err_out, "{}", resp.stderr)
        .map_err(|err| Error::io("write eval summary", Path::new("stderr"), err))
}

fn stage_candidate_override(
    raw_cand: &Path,
    work_dir: &Path,
    scratch_dir: &Path,
    keep: &[String],
) -> Result<PathBuf> {
    let resolved = if raw_cand.is_absolute() {
        raw_cand.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|err| Error::io("resolve current dir for nanoclimb-eval", raw_cand, err))?
            .join(raw_cand)
    };
    let meta = fs::metadata(&resolved)
        .map_err(|err| Error::io("inspect nanoclimb-eval candidate path", &resolved, err))?;
    let seq = VERIFY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let stage_dir = scratch_dir.join(format!("cand-override-{}-{seq}", std::process::id()));
    remove_tree_force(&stage_dir)?;
    fs::create_dir_all(&stage_dir)
        .map_err(|err| Error::io("create candidate stage dir", &stage_dir, err))?;

    if meta.is_dir() {
        overlay_keep_files(&resolved, &stage_dir, keep)?;
        return Ok(stage_dir);
    }
    if !meta.is_file() {
        drop(remove_tree_force(&stage_dir));
        return Err(Error::Usage(format!(
            "nanoclimb-eval candidate path must be a regular file or directory: {}",
            resolved.display()
        )));
    }
    if keep.len() == 1 {
        let rel = validate_keep_path(&keep[0])?;
        let dst = stage_dir.join(&rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| Error::io("create candidate parent dir", parent, err))?;
        }
        fs::copy(&resolved, &dst)
            .map_err(|err| Error::io("stage single-file candidate", &dst, err))?;
        return Ok(stage_dir);
    }

    // Multi-file submission: overlay `work_dir` first and replace the matching `keep` filename.
    overlay_keep_files(work_dir, &stage_dir, keep)?;
    let cand_name = resolved.file_name();
    let matching: Vec<PathBuf> = keep
        .iter()
        .filter_map(|k| validate_keep_path(k).ok())
        .filter(|rel| rel.file_name() == cand_name)
        .collect();
    let [target_rel] = matching.as_slice() else {
        drop(remove_tree_force(&stage_dir));
        return Err(Error::Usage(format!(
            "multi-file submission ({}) requires `nanoclimb-eval <dir>` or a file matching one keep basename",
            keep.join(", ")
        )));
    };
    let dst = stage_dir.join(target_rel);
    fs::copy(&resolved, &dst).map_err(|err| Error::io("stage matched keep file", &dst, err))?;
    Ok(stage_dir)
}

pub(crate) fn read_eval_events(leg_root: &Path) -> Vec<LoggedEvalEvent> {
    let Ok(text) = fs::read_to_string(leg_root.join("eval_events.jsonl")) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| serde_json::from_str::<LoggedEvalEvent>(line.trim()).ok())
        .collect()
}

fn append_eval_event(leg_root: &Path, spec: &WorkerEvalSpec, score: f64, improved: bool) {
    let elapsed_secs = (spec.started_unix_ms > 0).then(|| {
        let elapsed_ms = current_unix_ms().saturating_sub(spec.started_unix_ms);
        #[expect(
            clippy::cast_precision_loss,
            reason = "unix milliseconds delta converted to f64 seconds for display"
        )]
        let secs = (elapsed_ms as f64) / 1_000.0;
        secs
    });
    let path = leg_root.join("eval_events.jsonl");
    if let Ok(mut bytes) = serde_json::to_vec(&LoggedEvalEvent {
        score,
        improved,
        elapsed_secs,
    }) && let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path)
    {
        bytes.push(b'\n');
        drop(file.write_all(&bytes));
    }
}

fn append_pool_eval_event(
    pl: &PoolEvalLogger,
    spec: &WorkerEvalSpec,
    score: f64,
    improved_leg: bool,
    eval_duration_ms: u64,
) {
    let now_ms = current_unix_ms();
    let leg_elapsed_secs = (spec.started_unix_ms > 0).then(|| {
        let elapsed_ms = now_ms.saturating_sub(spec.started_unix_ms);
        #[expect(
            clippy::cast_precision_loss,
            reason = "unix milliseconds delta converted to f64 seconds for telemetry"
        )]
        let secs = (elapsed_ms as f64) / 1_000.0;
        secs
    });
    let (committed_nano, slot_nano, total_nano) = pl.live_budget.as_ref().map_or((0, 0, 0), |lb| {
        (
            lb.committed_nano(),
            lb.slot_inflight(pl.slot_idx),
            lb.total_live_nano(),
        )
    });
    let event = PoolEvalEvent {
        unix_ms: now_ms,
        leg: pl.leg,
        island: pl.island,
        score,
        improved_leg,
        eval_duration_ms,
        leg_elapsed_secs,
        pool_committed_usd: NanoUsd::from_nano(committed_nano),
        slot_inflight_usd: NanoUsd::from_nano(slot_nano),
        pool_live_usd: NanoUsd::from_nano(total_nano),
    };
    let _guard = pl
        .write_lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Ok(mut bytes) = serde_json::to_vec(&event)
        && let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&pl.path)
    {
        bytes.push(b'\n');
        drop(file.write_all(&bytes));
    }
}

fn maybe_checkpoint_leg_best(
    leg_root: &Path,
    work_dir: &Path,
    spec: &WorkerEvalSpec,
    score: f64,
) -> Result<bool> {
    let score_path = leg_root.join("best_score.json");
    let beats_existing = match fs::read(&score_path) {
        Ok(bytes) => serde_json::from_slice::<SavedScore>(&bytes)
            .map_or(true, |prev| spec.direction.is_better(score, prev.score)),
        Err(_) => true,
    };
    if !beats_existing {
        return Ok(false);
    }
    let best_dir = leg_root.join("best_candidate");
    fs::create_dir_all(&best_dir)
        .map_err(|err| Error::io("create leg best_candidate dir", &best_dir, err))?;
    overlay_keep_files(work_dir, &best_dir, &spec.keep)?;
    write_json_atomic(&score_path, &SavedScore { score })?;
    Ok(true)
}

pub(crate) struct LegCheckpointLock {
    path: PathBuf,
}

impl Drop for LegCheckpointLock {
    fn drop(&mut self) {
        drop(fs::remove_file(&self.path));
    }
}

pub(crate) fn acquire_leg_checkpoint_lock(leg_root: &Path) -> Option<LegCheckpointLock> {
    let lock_path = leg_root.join(".checkpoint.lock");
    for _ in 0..400 {
        if OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
            .is_ok()
        {
            return Some(LegCheckpointLock { path: lock_path });
        }
        if let Ok(meta) = fs::metadata(&lock_path)
            && let Ok(modified) = meta.modified()
            && modified
                .elapsed()
                .is_ok_and(|age| age > Duration::from_secs(15))
        {
            drop(fs::remove_file(&lock_path));
            continue;
        }
        thread::sleep(Duration::from_millis(10));
    }
    None
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    fn finish_three_reads(leg: &LegEvalControl) {
        for expected in 1..=3 {
            let sequence = leg.admit().unwrap();
            assert_eq!(sequence, expected);
            leg.finish(sequence, None);
        }
    }

    #[test]
    fn leg_limit_rejects_extra_reads_without_charging_them() {
        let meter = Arc::new(EvalMeter::new(None, 0));
        let leg = LegEvalControl::new(Some(3), Arc::clone(&meter), None);
        finish_three_reads(&leg);
        assert_eq!(leg.stop_code(), EVAL_STOP_LEG);
        assert_eq!(
            leg.admit().unwrap_err(),
            "this session's evaluation budget is used up (3 of 3); the session is ending"
        );
        assert_eq!(leg.worker_evals(), 3);
        assert_eq!(meter.used(), 3);
    }

    #[test]
    fn run_limit_rejects_the_worker_and_preserves_the_host_read() {
        let meter = Arc::new(EvalMeter::new(Some(4), 0));
        assert!(meter.reserve(1, 1));
        let leg = LegEvalControl::new(None, Arc::clone(&meter), None);
        finish_three_reads(&leg);
        assert_eq!(leg.stop_code(), EVAL_STOP_NONE);
        assert_eq!(
            leg.admit().unwrap_err(),
            "the run's evaluation budget is used up; the session is ending"
        );
        assert_eq!(leg.stop_code(), EVAL_STOP_RUN);
        assert_eq!(leg.worker_evals(), 3);
        assert_eq!(meter.used(), 3);
        assert!(!meter.take_free(1));
        meter.take_reserved(1);
        assert_eq!(meter.used(), 4);
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    fn control(cap: u64, meter: &Arc<EvalMeter>) -> LegEvalControl {
        let seed = Path::new(env!("CARGO_MANIFEST_DIR"));
        let search =
            crate::rc2::Search::new(seed, &["Cargo.toml".to_owned()], 100.0, Direction::Minimize)
                .unwrap();
        let control = LegEvalControl::new(Some(cap), Arc::clone(meter), Some(search));
        control.arm_recovery(Instant::now());
        control
    }

    #[test]
    fn rc2_waits_for_inflight_results_and_ignores_old_failures() {
        let meter = Arc::new(EvalMeter::new(Some(4), 0));
        let leg = control(4, &meter);
        let first = leg.admit().unwrap();
        let second = leg.admit().unwrap();
        leg.finish(second, None);
        leg.finish(first, Some("stale".into()));
        assert!(!leg.repair_due());
        let third = leg.admit().unwrap();
        assert!(leg.admit().is_err());
        leg.finish(third, Some("failed".into()));
        assert!(leg.repair_due());
        assert!(leg.repair_prompt().unwrap().contains("failed"));
        assert!(leg.repair_prompt().is_none());
        let repair = leg.admit().unwrap();
        leg.finish(repair, None);
        assert_eq!(meter.used(), 4);
        assert_eq!(leg.stop_code(), EVAL_STOP_LEG);
    }

    #[test]
    fn rc2_returns_unused_reads_and_allows_one_read_sessions() {
        let meter = Arc::new(EvalMeter::new(Some(3), 0));
        let leg = control(3, &meter);
        for _ in 0..2 {
            let n = leg.admit().unwrap();
            leg.finish(n, None);
        }
        assert_eq!(leg.stop_code(), EVAL_STOP_LEG);
        assert!(leg.admit().is_err());
        assert!(!meter.take_free(1));
        drop(leg);
        let next = control(1, &meter);
        let n = next.admit().unwrap();
        next.finish(n, Some("failed".into()));
        assert_eq!(next.stop_code(), EVAL_STOP_LEG);
        assert!(!next.repair_due());
        assert_eq!(meter.used(), 3);
    }

    #[test]
    fn rc2_uses_the_last_pool_read_only_for_a_retry() {
        let meter = Arc::new(EvalMeter::new(Some(2), 0));
        let leg = control(8, &meter);
        let n = leg.admit().unwrap();
        assert!(!meter.take_free(1));
        assert!(leg.admit().is_err());
        leg.finish(n, Some("failed".into()));
        let retry = leg.admit().unwrap();
        assert!(!leg.repair_due());
        leg.finish(retry, None);
        assert_eq!(meter.used(), 2);
        assert!(leg.admit().is_err());
        assert_eq!(leg.stop_code(), EVAL_STOP_RUN);
    }
}
