// Experiment-only adapter for a single worker. Keep upstream's relay, hints,
// referee and scoring. Collect the same four paired reads before review.
fn review_winner(
    opts: &RunOptions<'_>,
    plan: &Plan,
    assignment: &LegAssignment,
    executed: &mut ExecutedLeg,
) -> Result<()> {
    use crate::eval::{PairedEvalRequest, evaluate_paired};
    use crate::verifier::{VerifierRequest, run_verifier};
    let Some((score, dir, _)) = &executed.verified_best else { return Ok(()) };
    if !plan.direction.is_better(*score, assignment.starting_score) {
        return Ok(());
    }
    let parent = opts.state_dir.join("best");
    let base = opts.state_dir.join("base");
    let scratch = opts.state_dir.join("scratch").join(format!("review-{}", assignment.leg_number));
    let reads = evaluate_paired(&PairedEvalRequest {
        base_snapshot: &base, parent_source: &parent, candidate_source: dir,
        keep: &plan.keep, eval_command: &plan.eval_command, scratch_parent: &scratch,
        timeout_secs: plan.eval_timeout_secs, direction: plan.direction, reads: 4,
    });
    let gain = reads.mean_gain_pct();
    let verifier = gain.filter(|x| *x > 0.0).map(|mean_gain_pct| {
        run_verifier(&VerifierRequest {
            base: &base, nc_bin: opts.nc_bin, scratch_parent: &scratch, plan,
            model: choose_leg_model(opts.models, assignment.leg_number.saturating_sub(1)),
            thinking: opts.referee_thinking, extra_nc_args: opts.extra_nc_args,
            parent_dir: &parent, candidate_dir: dir, pairs: &reads.pairs,
            mean_gain_pct, bar_pct: 0.0, rules_cmd: None, tag: "single",
        })
    });
    if let Some(v) = &verifier {
        executed.total_leg_spent = executed.total_leg_spent.saturating_add(v.cost_usd);
    }
    let passed = verifier.as_ref().is_some_and(|v| v.keeps());
    let entry = serde_json::json!({
        "event": "paired_gate", "leg": assignment.leg_number, "stage": "leg_end",
        "candidate_screen_score": score, "pairs": reads.pairs, "mean_gain_pct": gain,
        "verifier": verifier, "passed": passed, "error": reads.error,
    });
    append_history_record(opts.state_dir, &entry)?;
    // Preserve the exact file assessed by the critic for offline checks.
    let archive = opts.state_dir.join("reviewed").join(assignment.leg_number.to_string());
    fs::create_dir_all(&archive).map_err(|err| Error::io("create review directory", &archive, err))?;
    overlay_keep_files(dir, &archive, &plan.keep)?;
    drop(remove_tree_force(&scratch));
    if !passed {
        drop(remove_tree_force(dir));
        executed.verified_best = None;
    }
    Ok(())
}
