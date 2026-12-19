//! `--verifier`: an adversarial check between the paired gate and promotion.
//!
//! A stateless model call is shown the incumbent, the candidate and the paired reads, and is
//! asked to argue that the gain is not real. Promotion needs an explicit `"keep"`. Everything
//! else is a kill: a `"kill"` verdict, an unreadable reply, a timeout or a failed call. (The
//! plateau referee does the opposite and fails open.)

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
        prompt: &prompt,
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
    match turn {
        Err(err) => kill(
            NanoUsd::ZERO,
            sanitize_snippet(&err.to_string(), REASON_CHARS_MAX),
        ),
        Ok(done) => {
            let cost = done.telemetry.cost();
            match extract_json_object::<RawVerdict>(done.telemetry.assistant_text()) {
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
    }
}

fn append_files(text: &mut String, title: &str, root: &Path, keep: &[String], budget: &mut usize) {
    for rel in keep {
        let body = fs::read_to_string(root.join(rel)).unwrap_or_else(|_| "(unreadable)".to_owned());
        let limit = FILE_CHARS_MAX.min(*budget);
        let total = body.chars().count();
        let shown: String = body.chars().take(limit).collect();
        *budget = budget.saturating_sub(shown.chars().count());
        let _ = write!(text, "\n--- {title}: {rel} ---\n{shown}");
        if total > limit {
            let _ = write!(
                text,
                "\n[... {} more characters not shown ...]",
                total - limit
            );
        }
        text.push('\n');
    }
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
    let mut files = String::new();
    let mut budget = FILES_CHARS_TOTAL_MAX;
    append_files(
        &mut files,
        "CURRENT BEST",
        req.parent_dir,
        &plan.keep,
        &mut budget,
    );
    append_files(
        &mut files,
        "CANDIDATE",
        req.candidate_dir,
        &plan.keep,
        &mut budget,
    );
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
         {files}\n\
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
