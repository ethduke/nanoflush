//! A fork round that a kill cannot undo.
//!
//! From the moment its branches are assigned until it is closed, a round is recorded in
//! `state.json`. A branch is written there as soon as its worker is done, and again when its best
//! candidate is verified. The candidate itself stays in `scratch/`. It is not promoted yet: that decision compares the branches with each
//! other, so it waits for the last one, exactly as in a run that is never killed.
//!
//! A run that finds an open round keeps the finished branches, starts the others again from the
//! same seed under the same leg numbers, and closes the round.
//!
//! The sessions of an ordinary run with one worker are saved the same way, as rounds of one leg.

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread,
};

use serde::{Deserialize, Serialize};

use super::{
    ExecutedLeg, LegAssignment, LegBudget, RunOptions, SharedPool, complete_assigned_leg,
    effective_min_new_leg_nano, execute_branch, harvest_leg_candidates, leg_checkpoint_root,
    leg_host_eval_reserve, leg_scratch_dir, live_total_budget_cap, log_line,
    read_leg_checkpoint_score, unit_pad,
};
use crate::{
    agent::LivePoolBudget,
    archive::format_hash,
    cost::NanoUsd,
    error::Result,
    lineage,
    plan::{Direction, Plan, SwarmMode, format_score},
    settings::ForkSettings,
    workspace::{hash_keep_files, remove_tree_force, write_json_atomic},
};

type Pool = Arc<(Mutex<SharedPool>, Condvar)>;
type FinishedBranch = (LegAssignment, Result<ExecutedLeg>);

/// `state.json`: the round that has started and is not closed.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OpenRound {
    /// Absent for a session of a run without `--fork`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    round: Option<u32>,
    /// The solo phase after the round rather than the round itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    solo: bool,
    /// Fingerprint of the best file that every branch starts from.
    seed: String,
    /// The rules it was started under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rules: Option<ForkSettings>,
    branches: Vec<Branch>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Branch {
    leg: LegAssignment,
    progress: Progress,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Progress {
    /// Not started, or running.
    Unfinished,
    /// The worker is done, but its best candidate is not verified. The files are in `scratch/`.
    Unverified(Box<ExecutedLeg>),
    /// The worker is done and its best candidate is verified, but nothing is decided yet.
    Finished(Box<ExecutedLeg>),
    /// In `completed_legs`.
    Settled,
}

impl OpenRound {
    /// The highest leg number the round has handed out.
    pub(super) fn max_leg(&self) -> u32 {
        self.legs().into_iter().max().unwrap_or(0)
    }

    fn legs(&self) -> Vec<u32> {
        self.branches.iter().map(|b| b.leg.leg_number).collect()
    }

    /// Part of the same `state.json` write that adds the leg to `completed_legs`.
    pub(super) fn mark_settled(&mut self, leg: u32) {
        self.set_progress(leg, Progress::Settled);
    }

    fn set_progress(&mut self, leg: u32, progress: Progress) {
        if let Some(branch) = self.branches.iter_mut().find(|b| b.leg.leg_number == leg) {
            branch.progress = progress;
        }
    }

    /// What the sessions saved for this island have cost. It joins the totals when they settle.
    pub(crate) fn saved_spend(&self, island_idx: usize) -> NanoUsd {
        self.branches
            .iter()
            .filter(|branch| branch.leg.island_idx == island_idx)
            .filter_map(|branch| match &branch.progress {
                Progress::Unverified(done) | Progress::Finished(done) => Some(done.total_leg_spent),
                Progress::Unfinished | Progress::Settled => None,
            })
            .fold(NanoUsd::ZERO, NanoUsd::saturating_add)
    }

    fn started_under(&self, now: Option<&ForkSettings>) -> bool {
        // `--eval-budget` is a property of the experiment and may change between two starts.
        let rules = |settings: Option<&ForkSettings>| {
            let mut settings = settings.cloned().unwrap_or_default();
            settings.eval_budget = None;
            settings
        };
        rules(self.rules.as_ref()) == rules(now)
    }

    /// For `nanoflush status`.
    pub(crate) fn summary(&self) -> serde_json::Value {
        let legs = |wanted: fn(&Progress) -> bool| -> Vec<u32> {
            self.branches
                .iter()
                .filter(|b| wanted(&b.progress))
                .map(|b| b.leg.leg_number)
                .collect()
        };
        serde_json::json!({
            "round": self.round,
            "solo": self.solo,
            "unfinished_legs": legs(|p| matches!(p, Progress::Unfinished)),
            "finished_legs": legs(|p| {
                matches!(p, Progress::Unverified(_) | Progress::Finished(_))
            }),
            "settled_legs": legs(|p| matches!(p, Progress::Settled)),
        })
    }
}

fn lock(pool: &Pool) -> MutexGuard<'_, SharedPool> {
    pool.0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Whether the legs outside fork rounds are saved too. With several workers they are not: those
/// legs start from different seeds, and other slots promote from them while they run.
pub(super) fn saves_plain_legs(opts: &RunOptions<'_>) -> bool {
    opts.fork_parallel.is_none() && opts.workers == 1 && opts.swarm_mode == SwarmMode::Greedy
}

/// Records a new round and runs it to its end.
pub(super) fn run(
    opts: &RunOptions<'_>,
    plan: &Plan,
    pool: &Pool,
    live_budget: Option<&Arc<LivePoolBudget>>,
    log_lock: &Arc<Mutex<()>>,
    branches: VecDeque<LegAssignment>,
) -> Result<()> {
    open(opts, pool, branches.iter())?;
    finish(
        opts,
        plan,
        pool,
        live_budget,
        log_lock,
        branches,
        Vec::new(),
    )
}

/// Records a round before its legs start.
pub(super) fn open<'a>(
    opts: &RunOptions<'_>,
    pool: &Pool,
    legs: impl Iterator<Item = &'a LegAssignment>,
) -> Result<()> {
    let branches: Vec<Branch> = legs
        .map(|leg| Branch {
            leg: leg.clone(),
            progress: Progress::Unfinished,
        })
        .collect();
    let mut guard = lock(pool);
    guard.state.open_round = branches.first().map(|first| OpenRound {
        round: first.leg.fork_round,
        solo: first.leg.fork_solo,
        seed: format_hash(guard.global_best_hash),
        rules: guard.state.fork_settings.clone(),
        branches: branches.clone(),
    });
    write_json_atomic(&opts.state_dir.join("state.json"), &guard.state)
}

/// Forgets the open round, once everything it holds is settled. Returns the best score.
pub(super) fn close(opts: &RunOptions<'_>, pool: &Pool) -> Result<f64> {
    let mut guard = lock(pool);
    guard.state.open_round = None;
    write_json_atomic(&opts.state_dir.join("state.json"), &guard.state)?;
    Ok(guard.state.incumbent_score)
}

/// Closes the round that a killed run left open, if there is one.
///
/// The unfinished branches run again only if they still can start as their siblings did: from the
/// same best file and under the same rules. Otherwise, and when a budget cannot pay for them, the
/// round closes with the branches it has.
///
/// Returns `false` when the run has to stop here: a kill used up the evaluations that a better
/// candidate still needs. The round stays open, and a higher `--eval-budget` finishes it.
pub(super) fn resume(
    opts: &RunOptions<'_>,
    plan: &Plan,
    pool: &Pool,
    live_budget: Option<&Arc<LivePoolBudget>>,
    log_lock: &Arc<Mutex<()>>,
) -> Result<bool> {
    let mut finished: Vec<FinishedBranch> = Vec::new();
    let mut unverified = Vec::new();
    let mut again = VecDeque::new();
    let mut dropped = Vec::new();
    let (round, solo, seed) = {
        let mut guard = lock(pool);
        let Some(mut open) = guard.state.open_round.take() else {
            return Ok(true);
        };
        let same_mode = if open.round.is_some() {
            opts.fork_parallel.is_some()
        } else {
            saves_plain_legs(opts)
        };
        let same_start = same_mode
            && open.started_under(guard.state.fork_settings.as_ref())
            && open.seed == format_hash(guard.global_best_hash);

        // The finished ones first: they hold on to the reads that their promotion needs.
        let mut paid = guard.state.total_spent_usd;
        for branch in &open.branches {
            let (done, reads) = match &branch.progress {
                Progress::Finished(done) => (done, leg_host_eval_reserve(opts) - 1),
                Progress::Unverified(done) => (done, leg_host_eval_reserve(opts)),
                Progress::Unfinished | Progress::Settled => continue,
            };
            let leg = restored(opts, &branch.leg);
            if opts.eval_meter.reserve(reads, 0) {
                leg.eval_reserve.set(reads);
            } else if best_known_score(opts, leg.leg_number, done)
                .is_some_and(|score| plan.direction.is_better(score, guard.state.incumbent_score))
            {
                log_line(
                    log_lock,
                    &format!(
                        "stopped · leg {:02} has a better candidate, but the evaluation budget \
                         cannot pay for the {reads} read(s) it still needs. It is kept: \
                         to finish it, start again with a higher --eval-budget, alone or with the \
                         other rules and --change-rules",
                        leg.leg_number
                    ),
                );
                guard.state.open_round = Some(open);
                return Ok(false);
            }
            paid = paid.saturating_add(done.total_leg_spent);
            if let Some(budget) = live_budget {
                budget.set_slot_inflight(leg.island_idx, done.total_leg_spent.nano());
            }
            if matches!(branch.progress, Progress::Unverified(_)) {
                unverified.push((leg, (**done).clone()));
            } else {
                let done = with_candidate(opts, plan, &leg, (**done).clone(), log_lock);
                finished.push((leg, Ok(done)));
            }
        }
        let left = live_total_budget_cap(opts, plan).map(|cap| cap.saturating_sub(paid));
        // What the kill cost is gone. The branches that start again share the rest, and leave the
        // solo session after them what it was promised.
        let unfinished = open
            .branches
            .iter()
            .filter(|branch| matches!(branch.progress, Progress::Unfinished))
            .count();
        let solo_shares = if open.round.is_some() && !open.solo {
            opts.fork_solo.unwrap_or(0)
        } else {
            0
        };
        let shares = u64::try_from(unfinished)
            .unwrap_or(1)
            .saturating_add(u64::from(solo_shares));
        open.branches.retain_mut(|branch| {
            if !matches!(branch.progress, Progress::Unfinished) {
                return true;
            }
            let mut leg = restored(opts, &branch.leg);
            if !same_start || !admit(opts, plan, &mut guard, left, shares, &mut leg) {
                dropped.push(leg.leg_number);
                return false;
            }
            // The killed run's worker may still be alive, and it knows its old folder.
            drop(remove_tree_force(&leg_scratch_dir(opts, &leg)));
            leg.attempt = leg.attempt.saturating_add(1);
            branch.leg = leg.clone();
            again.push_back(leg);
            true
        });
        let place = (open.round, open.solo, open.seed.clone());
        guard.state.open_round = Some(open);
        guard.state.evals_used = opts.eval_meter.used();
        write_json_atomic(&opts.state_dir.join("state.json"), &guard.state)?;
        place
    };
    let list = |legs: &[u32]| {
        if legs.is_empty() {
            return "none".to_owned();
        }
        let names: Vec<_> = legs.iter().map(|leg| format!("{leg:02}")).collect();
        names.join(", ")
    };
    let mut kept: Vec<_> = finished.iter().map(|(leg, _)| leg.leg_number).collect();
    kept.extend(unverified.iter().map(|(leg, _)| leg.leg_number));
    kept.sort_unstable();
    let rerun: Vec<_> = again.iter().map(|leg| leg.leg_number).collect();
    log_line(
        log_lock,
        &format!(
            "resuming {} · kept leg(s): {} · running again: {} · dropped: {}",
            match round {
                Some(round) if solo => format!("the solo phase after round {round}"),
                Some(round) => format!("fork round {round}"),
                None => "the last session".to_owned(),
            },
            list(&kept),
            list(&rerun),
            list(&dropped),
        ),
    );
    let seed_hash = u64::from_str_radix(&seed, 16).ok();
    for (leg, mut done) in unverified {
        done.verified_best = harvest_leg_candidates(
            opts,
            plan,
            &leg_checkpoint_root(opts.state_dir, leg.leg_number),
            &leg_scratch_dir(opts, &leg),
            seed_hash,
            &leg,
        );
        save_finished(opts, pool, &leg, &done, log_lock);
        drop(remove_tree_force(&leg_scratch_dir(opts, &leg)));
        finished.push((leg, Ok(done)));
    }
    finish(opts, plan, pool, live_budget, log_lock, again, finished)?;
    Ok(true)
}

/// The verified score of a saved leg's candidate, or else the one its worker saw.
fn best_known_score(opts: &RunOptions<'_>, leg: u32, done: &ExecutedLeg) -> Option<f64> {
    done.verified_best.as_ref().map_or_else(
        || read_leg_checkpoint_score(&leg_checkpoint_root(opts.state_dir, leg)),
        |best| Some(best.0),
    )
}

/// The parts of an assignment that are not stored, because they belong to one process or to one
/// place on disk.
fn restored(opts: &RunOptions<'_>, leg: &LegAssignment) -> LegAssignment {
    LegAssignment {
        seed_dir: opts.state_dir.join("best"),
        ..leg.clone()
    }
}

/// Charges an unfinished branch to this run's budgets, as `acquire_next_leg` does for a new leg.
fn admit(
    opts: &RunOptions<'_>,
    plan: &Plan,
    pool: &mut SharedPool,
    left: Option<NanoUsd>,
    shares: u64,
    leg: &mut LegAssignment,
) -> bool {
    if opts.max_legs.is_some_and(|max| pool.legs_launched >= max) {
        return false;
    }
    if let Some(left) = left {
        let session_cap = opts.leg_budget_override.unwrap_or(plan.leg_budget_usd);
        let least = effective_min_new_leg_nano(session_cap).min(leg.reserved_cap.nano());
        if left.is_zero() || left.nano() < least {
            return false;
        }
        let share = NanoUsd::from_nano(left.nano() / shares.max(1));
        leg.reserved_cap = leg.reserved_cap.min(share);
    }
    let host_reserve = leg_host_eval_reserve(opts);
    if !opts.eval_meter.reserve(host_reserve, 1) {
        return false;
    }
    leg.eval_reserve.set(host_reserve);
    pool.legs_launched = pool.legs_launched.saturating_add(1);
    pool.inflight_workers = pool.inflight_workers.saturating_add(1);
    pool.active_legs.push((leg.leg_number, leg.island_idx));
    true
}

/// Checks that the verified candidate is still the one that was scored.
fn with_candidate(
    opts: &RunOptions<'_>,
    plan: &Plan,
    leg: &LegAssignment,
    mut done: ExecutedLeg,
    log_lock: &Arc<Mutex<()>>,
) -> ExecutedLeg {
    if let Some((_, dir, hash)) = &mut done.verified_best {
        *dir = opts.state_dir.join(&*dir);
        if hash_keep_files(dir, &plan.keep, opts.swarm.rc2).ok() != Some(*hash) {
            log_line(
                log_lock,
                &format!(
                    "warning: the candidate of leg {:02} is missing or changed in scratch/; \
                     the leg counts without it",
                    leg.leg_number
                ),
            );
            done.verified_best = None;
        }
    }
    done
}

/// Runs `branches`, settles them together with the already `finished` ones, and closes the round.
fn finish(
    opts: &RunOptions<'_>,
    plan: &Plan,
    pool: &Pool,
    live_budget: Option<&Arc<LivePoolBudget>>,
    log_lock: &Arc<Mutex<()>>,
    branches: VecDeque<LegAssignment>,
    finished: Vec<FinishedBranch>,
) -> Result<()> {
    let Some((round, solo, legs)) = lock(pool)
        .state
        .open_round
        .as_ref()
        .map(|open| (open.round, open.solo, open.legs()))
    else {
        return Ok(());
    };
    let session_opts = if solo {
        solo_limits(opts)
    } else {
        opts.clone()
    };
    let parallel = opts
        .fork_parallel
        .and_then(|count| usize::try_from(count).ok())
        .unwrap_or(1)
        .min(branches.len());
    let queue = Mutex::new(branches);
    let results = Mutex::new(finished);
    let next_branch = || {
        queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
    };
    thread::scope(|scope| {
        for _ in 0..parallel {
            scope.spawn(|| {
                while let Some(branch) = next_branch() {
                    let result = execute_branch(
                        &session_opts,
                        plan,
                        &branch,
                        live_budget,
                        log_lock,
                        &|done| {
                            save_unverified(opts, pool, &branch, done, log_lock);
                        },
                    );
                    if let Ok(done) = &result {
                        save_finished(opts, pool, &branch, done, log_lock);
                    }
                    drop(remove_tree_force(&leg_scratch_dir(opts, &branch)));
                    results
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push((branch, result));
                }
            });
        }
    });

    let mut finished = results
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    best_first(&mut finished, plan.direction);
    // Settle every branch even if one failed: the others' work is already paid for.
    let mut first_error = None;
    for (branch, result) in finished {
        let failed = result.is_err();
        let settled = complete_assigned_leg(
            &session_opts,
            plan,
            pool,
            live_budget.map(Arc::as_ref),
            log_lock,
            &branch,
            result,
        );
        match settled {
            Err(err) if failed => {
                first_error.get_or_insert(err);
            }
            // The branch is fine but could not be written down. Leave the round open, so that the
            // next start settles it and the rest.
            Err(err) => return Err(err),
            Ok(()) => {}
        }
    }

    if opts.fork_keep_context {
        // Without a promoted branch the leader's own session goes on. A solo session always
        // becomes the leader.
        let winner = lock(pool)
            .state
            .completed_legs
            .iter()
            .rev()
            .find(|leg| {
                leg.fork_round == round && leg.fork_solo == solo && (solo || leg.improved_incumbent)
            })
            .map(|leg| leg.leg);
        lineage::settle(opts.state_dir, &legs, winner)?;
    }
    let best = close(opts, pool)?;
    if let (Some(round), false) = (round, solo) {
        log_line(
            log_lock,
            &format!(
                "fork round {round} closed · best = {}{}",
                format_score(best),
                unit_pad(&plan.unit)
            ),
        );
    }
    first_error.map_or(Ok(()), Err)
}

/// The leg's worker is done; its candidate still has to be verified.
pub(super) fn save_unverified(
    opts: &RunOptions<'_>,
    pool: &Pool,
    leg: &LegAssignment,
    done: &ExecutedLeg,
    log_lock: &Arc<Mutex<()>>,
) {
    save_progress(opts, pool, leg, done, Progress::Unverified, log_lock);
}

/// The leg's candidate is verified, or it has none.
pub(super) fn save_finished(
    opts: &RunOptions<'_>,
    pool: &Pool,
    leg: &LegAssignment,
    done: &ExecutedLeg,
    log_lock: &Arc<Mutex<()>>,
) {
    save_progress(opts, pool, leg, done, Progress::Finished, log_lock);
}

/// Writes how far a branch got to `state.json`. Evaluations that running siblings have made so far
/// are counted with it.
fn save_progress(
    opts: &RunOptions<'_>,
    pool: &Pool,
    leg: &LegAssignment,
    done: &ExecutedLeg,
    progress: fn(Box<ExecutedLeg>) -> Progress,
    log_lock: &Arc<Mutex<()>>,
) {
    let mut done = done.clone();
    if let Some((_, dir, _)) = &mut done.verified_best
        && let Ok(relative) = dir.strip_prefix(opts.state_dir).map(PathBuf::from)
    {
        *dir = relative;
    }
    let mut guard = lock(pool);
    if let Some(open) = &mut guard.state.open_round {
        open.set_progress(leg.leg_number, progress(Box::new(done)));
    }
    guard.state.evals_used = opts.eval_meter.used();
    let written = write_json_atomic(&opts.state_dir.join("state.json"), &guard.state);
    drop(guard);
    if let Err(err) = written {
        // This run still holds the result; only a kill before the round closes would lose it.
        log_line(
            log_lock,
            &format!(
                "warning: could not save finished leg {:02}: {err}",
                leg.leg_number
            ),
        );
    }
}

/// Best verified score first, then the branches without one.
fn best_first(finished: &mut [FinishedBranch], direction: Direction) {
    let key = |result: &Result<ExecutedLeg>| {
        let score = result.as_ref().ok()?.verified_best.as_ref()?.0;
        Some(match direction {
            Direction::Minimize => score,
            Direction::Maximize => -score,
        })
    };
    finished.sort_by(|(a, a_result), (b, b_result)| {
        match (key(a_result), key(b_result)) {
            (Some(x), Some(y)) => x.total_cmp(&y),
            (x, y) => y.is_some().cmp(&x.is_some()),
        }
        .then(a.leg_number.cmp(&b.leg_number))
    });
}

/// `--fork-solo N`: every session limit times `N`.
fn solo_limits<'a>(opts: &RunOptions<'a>) -> RunOptions<'a> {
    let factor = opts.fork_solo.unwrap_or(1);
    RunOptions {
        leg_timeout_secs: opts.leg_timeout_secs.saturating_mul(u64::from(factor)),
        leg_budget: opts.leg_budget.map(|limit| LegBudget {
            evals: limit.evals.map(|evals| evals.saturating_mul(factor)),
            minutes: limit.minutes.map(|minutes| minutes * f64::from(factor)),
        }),
        ..opts.clone()
    }
}
