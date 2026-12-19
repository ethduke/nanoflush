//! `--verifier`: an adversarial check between the paired gate and promotion.
//!
//! A stateless model call is shown what the candidate changes (a line diff against the incumbent,
//! plus the candidate file when it is short), the paired reads and the rules command if one is
//! set, and is asked to argue that the gain is not real. Promotion needs an explicit `"keep"`. Everything
//! else is a kill: a `"kill"` verdict, an unreadable reply, a timeout or a failed call. A call
//! that fails outright is tried once more first, since the candidate has already cost its paired
//! reads; a reply that was received is final. (The plateau referee does the opposite and fails
//! open.)

use std::{fmt::Write as _, fs, path::Path};

use serde::{Deserialize, Serialize};

use crate::{
    agent::{AgentTurnRequest, run_agent_turn},
    cost::{NanoUsd, sanitize_snippet},
    eval::PairedRead,
    plan::{Plan, format_score},
    referee::{DEFAULT_REFEREE_THINKING, extract_json_object},
    workspace::{remove_tree_force, stage_isolated_agent_home},
};

const VERIFIER_TIMEOUT_SECS: u64 = 180;
const FILE_CHARS_MAX: usize = 6_000;
const FILES_CHARS_TOTAL_MAX: usize = 40_000;
const DIFF_CONTEXT_LINES: usize = 3;
/// Above this many line comparisons the changed region is shown as a whole instead of aligned.
const DIFF_CELLS_MAX: usize = 4_000_000;
const REASON_CHARS_MAX: usize = 300;

/// The verifier's decision on one candidate, stored in its `paired_gate` history event.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct VerifierOutcome {
    /// `"keep"` or `"kill"`.
    pub verdict: String,
    pub reason: String,
    pub cost_usd: NanoUsd,
    /// Why the verdict defaulted to `"kill"` (call failed, or no readable verdict in the reply).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl VerifierOutcome {
    pub(crate) fn keeps(&self) -> bool {
        self.verdict == "keep"
    }
}

pub(crate) struct VerifierRequest<'a> {
    pub(crate) nc_bin: &'a Path,
    pub(crate) scratch_parent: &'a Path,
    pub(crate) plan: &'a Plan,
    pub(crate) model: Option<&'a str>,
    pub(crate) thinking: Option<&'a str>,
    pub(crate) extra_nc_args: &'a [String],
    pub(crate) parent_dir: &'a Path,
    pub(crate) candidate_dir: &'a Path,
    pub(crate) pairs: &'a [PairedRead],
    pub(crate) mean_gain_pct: f64,
    pub(crate) bar_pct: f64,
    /// `--rules-cmd`, which the candidate has already passed.
    pub(crate) rules_cmd: Option<&'a str>,
    /// Distinguishes concurrent verifier calls in the scratch directory.
    pub(crate) tag: &'a str,
}

#[derive(Deserialize)]
struct RawVerdict {
    verdict: String,
    #[serde(default)]
    reason: String,
}

pub(crate) fn run_verifier(req: &VerifierRequest<'_>) -> VerifierOutcome {
    let prompt = build_verifier_prompt(req);
    let first = run_verifier_once(req, &prompt);
    if !first.call_failed {
        return first.outcome;
    }
    let mut second = run_verifier_once(req, &prompt).outcome;
    second.cost_usd = second.cost_usd.saturating_add(first.outcome.cost_usd);
    second
}

struct VerifierAttempt {
    outcome: VerifierOutcome,
    /// The call itself failed (no reply at all), as opposed to a reply without a verdict.
    call_failed: bool,
}

fn run_verifier_once(req: &VerifierRequest<'_>, prompt: &str) -> VerifierAttempt {
    let temp_root = req.scratch_parent.join(format!("verifier-{}", req.tag));
    let empty_work = temp_root.join("empty_work");
    drop(remove_tree_force(&temp_root));
    drop(fs::create_dir_all(&empty_work));
    let isolated_home = stage_isolated_agent_home(&temp_root.join("home")).ok();

    let mut turn_req = AgentTurnRequest {
        nc_bin: req.nc_bin,
        work_dir: &empty_work,
        isolated_home: isolated_home.as_ref(),
        worker_slot: None,
        prompt,
        model: req.model,
        thinking: req.thinking.or(Some(DEFAULT_REFEREE_THINKING)),
        ephemeral: true,
        resume_session_id: None,
        extra_nc_args: req.extra_nc_args,
        extra_path_dir: None,
        prior_cost: NanoUsd::ZERO,
        cost_cap: None,
        pool_budget: None,
        timeout_secs: VERIFIER_TIMEOUT_SECS,
        event_log_path: None,
        referee_hook: None,
        stop_flag: None,
    };
    let turn = run_agent_turn(&mut turn_req);
    drop(remove_tree_force(&temp_root));

    let kill = |cost: NanoUsd, error: String| VerifierOutcome {
        verdict: "kill".to_owned(),
        reason: "no explicit keep from the verifier".to_owned(),
        cost_usd: cost,
        error: Some(error),
    };
    // No reply at all (the call errored, exited without answering, or timed out) is a failed
    // call; a reply without a readable verdict is not.
    let call_failed = turn.as_ref().map_or(true, |done| {
        done.telemetry.assistant_text().trim().is_empty()
    });
    let outcome = match turn {
        Err(err) => kill(
            NanoUsd::ZERO,
            sanitize_snippet(&err.to_string(), REASON_CHARS_MAX),
        ),
        Ok(done) => {
            let cost = done.telemetry.cost();
            match extract_json_object::<RawVerdict>(done.telemetry.assistant_text()) {
                None if call_failed => kill(
                    cost,
                    format!(
                        "the verifier call returned no reply (exit code {})",
                        done.exit_code
                            .map_or_else(|| "none".to_owned(), |code| code.to_string())
                    ),
                ),
                None => kill(cost, "no JSON verdict in the verifier's reply".to_owned()),
                Some(raw) => {
                    let keep = raw.verdict.trim().eq_ignore_ascii_case("keep");
                    VerifierOutcome {
                        verdict: if keep { "keep" } else { "kill" }.to_owned(),
                        reason: sanitize_snippet(&raw.reason, REASON_CHARS_MAX),
                        cost_usd: cost,
                        error: None,
                    }
                }
            }
        }
    };
    VerifierAttempt {
        outcome,
        call_failed,
    }
}

/// One line of a diff: `' '` unchanged, `'-'` only in the current best, `'+'` only in the
/// candidate.
type DiffLine<'a> = (char, &'a str);

/// Line diff of `old` against `new`: common prefix and suffix are matched directly and the region
/// between them is aligned by longest common subsequence (or, when that region is very large,
/// shown as removed-then-added).
fn diff_lines<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<DiffLine<'a>> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (mid_old, mid_new) = (
        &old[prefix..old.len() - suffix],
        &new[prefix..new.len() - suffix],
    );
    let mut out: Vec<DiffLine<'a>> = old[..prefix].iter().map(|line| (' ', *line)).collect();
    let (rows, cols) = (mid_old.len(), mid_new.len());
    if rows.saturating_mul(cols) > DIFF_CELLS_MAX {
        out.extend(mid_old.iter().map(|line| ('-', *line)));
        out.extend(mid_new.iter().map(|line| ('+', *line)));
    } else {
        // lcs[i][j] = length of the longest common subsequence of mid_old[i..] and mid_new[j..].
        let mut lcs = vec![0_u32; (rows + 1) * (cols + 1)];
        let at = |row: usize, col: usize| row * (cols + 1) + col;
        for row in (0..rows).rev() {
            for col in (0..cols).rev() {
                lcs[at(row, col)] = if mid_old[row] == mid_new[col] {
                    lcs[at(row + 1, col + 1)] + 1
                } else {
                    lcs[at(row + 1, col)].max(lcs[at(row, col + 1)])
                };
            }
        }
        let (mut row, mut col) = (0, 0);
        while row < rows && col < cols {
            if mid_old[row] == mid_new[col] {
                out.push((' ', mid_old[row]));
                row += 1;
                col += 1;
            } else if lcs[at(row + 1, col)] >= lcs[at(row, col + 1)] {
                out.push(('-', mid_old[row]));
                row += 1;
            } else {
                out.push(('+', mid_new[col]));
                col += 1;
            }
        }
        out.extend(mid_old[row..].iter().map(|line| ('-', *line)));
        out.extend(mid_new[col..].iter().map(|line| ('+', *line)));
    }
    out.extend(old[old.len() - suffix..].iter().map(|line| (' ', *line)));
    out
}

/// Renders the changed lines of a diff with a few unchanged lines around each change. Returns
/// `None` when nothing changed.
fn render_hunks(diff: &[DiffLine<'_>]) -> Option<String> {
    let changed: Vec<usize> = diff
        .iter()
        .enumerate()
        .filter(|(_, (kind, _))| *kind != ' ')
        .map(|(idx, _)| idx)
        .collect();
    let mut text = String::new();
    let mut shown_until = 0;
    let (mut old_line, mut new_line) = (1_usize, 1_usize);
    let mut cursor = 0;
    for &idx in &changed {
        let from = idx.saturating_sub(DIFF_CONTEXT_LINES).max(shown_until);
        let to = (idx + DIFF_CONTEXT_LINES + 1).min(diff.len());
        if to <= shown_until {
            continue;
        }
        // Line numbers of the first line shown, for the hunk header.
        for (kind, _) in &diff[cursor..from] {
            old_line += usize::from(*kind != '+');
            new_line += usize::from(*kind != '-');
        }
        if from > shown_until || shown_until == 0 {
            let _ = writeln!(
                text,
                "@@ current best line {old_line}, candidate line {new_line} @@"
            );
        }
        for (kind, line) in &diff[from..to] {
            let _ = writeln!(text, "{kind}{line}");
            old_line += usize::from(*kind != '+');
            new_line += usize::from(*kind != '-');
        }
        cursor = to;
        shown_until = to;
    }
    (!changed.is_empty()).then_some(text)
}

fn clip(text: &str, limit: usize) -> String {
    let total = text.chars().count();
    if total <= limit {
        return text.to_owned();
    }
    let shown: String = text.chars().take(limit).collect();
    format!(
        "{shown}\n[... {} more characters not shown ...]\n",
        total - limit
    )
}

/// What the candidate changes in each kept file: a line diff against the current best, and the
/// whole candidate file as well when it is short enough to read in full.
fn describe_changes(parent: &Path, candidate: &Path, keep: &[String]) -> String {
    let mut text = String::new();
    let mut budget = FILES_CHARS_TOTAL_MAX;
    for rel in keep {
        let (old, new) = (
            fs::read_to_string(parent.join(rel)),
            fs::read_to_string(candidate.join(rel)),
        );
        let (Ok(old), Ok(new)) = (old, new) else {
            let _ = writeln!(
                text,
                "\n--- CHANGES: {rel} ---\n(unreadable as text on one side)"
            );
            continue;
        };
        let (old_lines, new_lines): (Vec<&str>, Vec<&str>) =
            (old.lines().collect(), new.lines().collect());
        let Some(hunks) = render_hunks(&diff_lines(&old_lines, &new_lines)) else {
            let _ = writeln!(text, "\n--- CHANGES: {rel} ---\n(identical in both)");
            continue;
        };
        let shown = clip(&hunks, budget);
        budget = budget.saturating_sub(shown.chars().count());
        let _ = write!(
            text,
            "\n--- CHANGES: {rel} (- current best, + candidate, {} -> {} lines) ---\n{shown}",
            old_lines.len(),
            new_lines.len()
        );
        if new.chars().count() <= FILE_CHARS_MAX.min(budget) {
            budget = budget.saturating_sub(new.chars().count());
            let _ = write!(text, "\n--- CANDIDATE IN FULL: {rel} ---\n{new}");
            if !new.ends_with('\n') {
                text.push('\n');
            }
        }
    }
    text
}

fn build_verifier_prompt(req: &VerifierRequest<'_>) -> String {
    let plan = req.plan;
    let mut reads = String::new();
    for (idx, pair) in req.pairs.iter().enumerate() {
        let _ = writeln!(
            reads,
            "  pair {}: current best = {}, candidate = {}, gain = {:+.3}%",
            idx + 1,
            format_score(pair.parent),
            format_score(pair.candidate),
            pair.gain_pct
        );
    }
    let files = describe_changes(req.parent_dir, req.candidate_dir, &plan.keep);
    let rules = req.rules_cmd.map_or_else(String::new, |cmd| {
        format!(
            "The task's rules are enforced by this command, which must exit 0 and which the \
             candidate has already passed: `{cmd}`\n"
        )
    });
    format!(
        "You are the adversarial verifier of an automated optimization run. A candidate is about \
         to replace the current best submission. Your job is to find the reason its measured gain \
         is NOT real: evaluator noise, a change that cannot affect the score, a result tuned to \
         the evaluator rather than to the task, a broken rule of the task, or a gain too small \
         for the number of reads. Assume the gain is not real until the evidence below convinces \
         you otherwise.\n\n\
         Task: {}\n\
         Score: {} is better. Evaluator command: `{}`\n\n\
         Back-to-back paired reads (each side evaluated in a fresh checkout):\n{reads}\
         Mean paired gain: {:+.3}% (the bar to pass was {}%).\n\
         {rules}{files}\n\
         Reply with exactly one JSON object and nothing after it:\n\
         {{\"verdict\": \"keep\" or \"kill\", \"reason\": \"one or two sentences\"}}\n\
         Answer \"keep\" only if you looked for a reason to kill and found none that holds. \
         Anything other than an explicit \"keep\" discards the candidate.",
        plan.goal,
        match plan.direction {
            crate::plan::Direction::Minimize => "lower",
            crate::plan::Direction::Maximize => "higher",
        },
        plan.eval_command,
        req.mean_gain_pct,
        req.bar_pct,
    )
}
