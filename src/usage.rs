//! What a run has spent, on disk before it is spent.
//!
//! `state.json` is written when a session gets somewhere. Between two of its writes a run makes
//! evaluations and model calls, and a kill used to hand all of those back to the budgets. While a
//! run is going, `usage.json` holds its totals so far: an evaluation is added before the evaluator
//! starts, the cost of a model call as soon as nanocode reports it.
//!
//! The totals are absolute, not differences. Adding what `state.json` lacks can therefore be
//! repeated at any point without counting anything twice, and the file is deleted when a run ends
//! by itself.
//!
//! The price of a model call is known only after the call. One that was running when the runner was
//! killed is counted, but not priced.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};

use serde::{Deserialize, Serialize};

use crate::{
    cost::NanoUsd,
    error::{Error, Result},
    runner::RunState,
    workspace::write_json_atomic,
};

pub(crate) const USAGE_FILE: &str = "usage.json";

/// `usage.json`.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
struct Totals {
    evals_used: u64,
    /// Per island, sessions that are still running included.
    spent_usd: Vec<NanoUsd>,
    /// Calls cut off by earlier kills, plus those running now.
    unpriced_calls: u32,
}

#[derive(Debug)]
pub(crate) struct UsageLog {
    path: PathBuf,
    inner: Mutex<Inner>,
    warned: AtomicBool,
}

#[derive(Debug)]
struct Inner {
    written: Totals,
    evals_used: u64,
    unpriced_calls: u32,
    /// Per island, what is in `state.json` or belongs to a session saved there.
    settled: Vec<NanoUsd>,
    turns: Vec<Turn>,
}

/// One call of nanocode: a worker's turn, or a helper's.
#[derive(Debug)]
struct Turn {
    slot: usize,
    cost: NanoUsd,
    calling: bool,
}

impl UsageLog {
    /// Starts from `state`, which [`recover`] has brought up to date.
    pub(crate) fn start(state_dir: &Path, state: &RunState) -> Self {
        let settled: Vec<_> = (0..state.islands.len())
            .map(|slot| recorded(state, slot))
            .collect();
        Self {
            path: state_dir.join(USAGE_FILE),
            inner: Mutex::new(Inner {
                written: Totals::default(),
                evals_used: state.evals_used,
                unpriced_calls: state.unpriced_calls,
                settled,
                turns: Vec::new(),
            }),
            warned: AtomicBool::new(false),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Returns once `used` is on disk, so the caller can start the evaluation.
    pub(crate) fn record_evals(&self, used: u64) {
        let mut inner = self.lock();
        inner.evals_used = used;
        self.write(&mut inner);
    }

    pub(crate) fn open_turn(&self, slot: usize) -> usize {
        let mut inner = self.lock();
        inner.turns.push(Turn {
            slot,
            cost: NanoUsd::ZERO,
            calling: false,
        });
        inner.turns.len() - 1
    }

    /// The turn has cost `cost` so far, and is waiting for a model or not.
    pub(crate) fn record_turn(&self, turn: usize, cost: NanoUsd, calling: bool) {
        let mut inner = self.lock();
        if let Some(turn) = inner.turns.get_mut(turn) {
            turn.cost = cost;
            turn.calling = calling;
        }
        self.write(&mut inner);
    }

    /// What the turns of `slot` have cost since they were last settled. The caller adds it to
    /// `state.json`.
    pub(crate) fn settle(&self, slot: usize) -> NanoUsd {
        let mut inner = self.lock();
        let mut spent = NanoUsd::ZERO;
        for turn in inner.turns.iter_mut().filter(|turn| turn.slot == slot) {
            spent = spent.saturating_add(std::mem::take(&mut turn.cost));
            turn.calling = false;
        }
        inner.settle(slot, spent);
        spent
    }

    fn write(&self, inner: &mut Inner) {
        let now = inner.totals();
        if now == inner.written {
            return;
        }
        match write_json_atomic(&self.path, &now) {
            Ok(()) => inner.written = now,
            // The run itself still counts right. It stops at its next write of state.json if the
            // disk stays full.
            Err(err) => {
                if !self.warned.swap(true, Ordering::Relaxed) {
                    eprintln!("nanoflush: warning: a kill now would lose track of spending: {err}");
                }
            }
        }
    }
}

impl Inner {
    fn settle(&mut self, slot: usize, spent: NanoUsd) {
        if self.settled.len() <= slot {
            self.settled.resize(slot + 1, NanoUsd::ZERO);
        }
        self.settled[slot] = self.settled[slot].saturating_add(spent);
    }

    fn totals(&self) -> Totals {
        let mut spent_usd = self.settled.clone();
        let mut unpriced_calls = self.unpriced_calls;
        for turn in &self.turns {
            if spent_usd.len() <= turn.slot {
                spent_usd.resize(turn.slot + 1, NanoUsd::ZERO);
            }
            spent_usd[turn.slot] = spent_usd[turn.slot].saturating_add(turn.cost);
            unpriced_calls = unpriced_calls.saturating_add(u32::from(turn.calling));
        }
        Totals {
            evals_used: self.evals_used,
            spent_usd,
            unpriced_calls,
        }
    }
}

/// What `state` accounts for on this island, sessions it has saved but not settled included.
fn recorded(state: &RunState, slot: usize) -> NanoUsd {
    let settled = state
        .islands
        .get(slot)
        .map_or(NanoUsd::ZERO, |island| island.spent_usd);
    let saved = state
        .open_round
        .as_ref()
        .map_or(NanoUsd::ZERO, |open| open.saved_spend(slot));
    settled.saturating_add(saved)
}

/// What a kill had kept out of `state.json`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Recovered {
    pub(crate) evals: u64,
    pub(crate) spent: NanoUsd,
    pub(crate) unpriced_calls: u32,
}

fn read(state_dir: &Path) -> Result<Option<Totals>> {
    let path = state_dir.join(USAGE_FILE);
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|err| Error::json("parse usage.json", err)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(Error::io("read usage.json", &path, err)),
    }
}

/// Adds to `state`, in memory, what `usage.json` holds beyond it.
pub(crate) fn add_missing(state_dir: &Path, state: &mut RunState) -> Result<Recovered> {
    let Some(totals) = read(state_dir)? else {
        return Ok(Recovered::default());
    };
    let mut found = Recovered {
        evals: totals.evals_used.saturating_sub(state.evals_used),
        spent: NanoUsd::ZERO,
        unpriced_calls: totals.unpriced_calls.saturating_sub(state.unpriced_calls),
    };
    state.evals_used = state.evals_used.max(totals.evals_used);
    state.unpriced_calls = state.unpriced_calls.max(totals.unpriced_calls);
    for (slot, spent) in totals.spent_usd.iter().enumerate() {
        let missing = spent.saturating_sub(recorded(state, slot));
        state.add_unfinished_spend(slot, missing);
        found.spent = found.spent.saturating_add(missing);
    }
    Ok(found)
}

/// For `nanoflush status`: everything spent so far, sessions that are running or saved but not
/// settled included.
pub(crate) fn add_unsettled(state_dir: &Path, state: &mut RunState) -> Result<()> {
    add_missing(state_dir, state)?;
    for slot in 0..state.islands.len() {
        let saved = state
            .open_round
            .as_ref()
            .map_or(NanoUsd::ZERO, |open| open.saved_spend(slot));
        state.add_spend(slot, saved);
    }
    Ok(())
}

/// Brings `state.json` up to date after a kill.
pub(crate) fn recover(state_dir: &Path, state: &mut RunState) -> Result<Recovered> {
    let found = add_missing(state_dir, state)?;
    if found != Recovered::default() {
        write_json_atomic(&state_dir.join("state.json"), state)?;
    }
    Ok(found)
}

/// The run ended by itself and `state.json` holds everything.
pub(crate) fn finish(state_dir: &Path) -> Result<()> {
    let path = state_dir.join(USAGE_FILE);
    match fs::remove_file(&path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
            Err(Error::io("remove usage.json", &path, err))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{eval::EvalMeter, runner::IslandState, workspace::remove_tree_force};

    const CENT: NanoUsd = NanoUsd::from_nano(10_000_000);

    struct Run {
        dir: PathBuf,
        state: RunState,
    }

    impl Run {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("nanoflush-usage-{label}-{}", std::process::id()));
            drop(remove_tree_force(&dir));
            fs::create_dir_all(&dir).unwrap();
            let mut state = RunState::initial(1.0, CENT);
            for island in 1..=2 {
                state.islands.push(IslandState {
                    island,
                    best_score: 1.0,
                    best_hash: 0,
                    legs_completed: 0,
                    consecutive_stalls: 0,
                    spent_usd: NanoUsd::ZERO,
                    score_history: Vec::new(),
                    best_files: None,
                });
            }
            Self { dir, state }
        }

        fn start(&self) -> UsageLog {
            UsageLog::start(&self.dir, &self.state)
        }

        fn cents(&self) -> [u64; 4] {
            [
                self.state.total_spent_usd,
                self.state.islands[0].spent_usd,
                self.state.islands[1].spent_usd,
                self.state.unfinished_spend_usd,
            ]
            .map(|usd| usd.nano() / CENT.nano())
        }
    }

    impl Drop for Run {
        fn drop(&mut self) {
            drop(remove_tree_force(&self.dir));
        }
    }

    #[test]
    fn a_kill_loses_nothing_and_recovering_twice_counts_once() {
        let mut run = Run::new("twice");
        let log = run.start();
        let (worker, helper) = (log.open_turn(1), log.open_turn(1));
        log.record_turn(worker, CENT, false);
        log.record_turn(worker, CENT.saturating_add(CENT), true);
        log.record_turn(helper, CENT, false);
        log.record_evals(5);
        drop(log);

        for found in [(5, 3, 1), (0, 0, 0)] {
            let now = recover(&run.dir, &mut run.state).unwrap();
            let spent = now.spent.nano() / CENT.nano();
            assert_eq!((now.evals, spent, now.unpriced_calls), found);
            assert_eq!(run.cents(), [4, 0, 3, 3]);
            assert_eq!((run.state.evals_used, run.state.unpriced_calls), (5, 1));
        }
        let saved = fs::read(run.dir.join("state.json")).unwrap();
        let saved: RunState = serde_json::from_slice(&saved).unwrap();
        assert_eq!(saved.total_spent_usd, run.state.total_spent_usd);

        // The next run goes on from there, and is killed as well.
        let log = run.start();
        let worker = log.open_turn(0);
        log.record_turn(worker, CENT, true);
        recover(&run.dir, &mut run.state).unwrap();
        assert_eq!(run.cents(), [5, 1, 3, 4]);
        assert_eq!(run.state.unpriced_calls, 2);
    }

    #[test]
    fn a_settled_session_is_counted_once_wherever_the_kill_comes() {
        let mut run = Run::new("settled");
        let log = run.start();
        let worker = log.open_turn(0);
        log.record_turn(worker, CENT, false);
        let spent = log.settle(0);
        assert_eq!(log.settle(0), NanoUsd::ZERO);
        // Before state.json is written.
        let mut killed = run.state.clone();
        add_missing(&run.dir, &mut killed).unwrap();
        assert_eq!(killed.total_spent_usd, CENT.saturating_add(CENT));
        // After it.
        run.state.add_spend(0, spent);
        assert_eq!(
            add_missing(&run.dir, &mut run.state).unwrap(),
            Recovered::default()
        );
        assert_eq!(run.cents(), [2, 1, 0, 0]);
    }

    #[test]
    fn an_evaluation_is_on_disk_before_it_starts_and_a_reservation_never_is() {
        let run = Run::new("meter");
        let meter = EvalMeter::logged(Some(4), 0, Arc::new(run.start()));
        let on_disk = || read(&run.dir).unwrap().map(|totals| totals.evals_used);
        assert!(meter.reserve(2, 0));
        assert_eq!(on_disk(), None);
        assert!(meter.take_free(1));
        assert_eq!(on_disk(), Some(1));
        meter.take_reserved(1);
        assert_eq!(on_disk(), Some(2));
        meter.release(1);
        assert_eq!((on_disk(), meter.used()), (Some(2), 2));
        assert!(!meter.take_free(3));
        assert_eq!(on_disk(), Some(2));
    }
}
