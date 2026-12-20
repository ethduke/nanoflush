//! Opt-in RC2 search policy. Each worker owns its own search history.
use std::{collections::HashSet, fs, path::Path};

use crate::{
    error::{Error, Result},
    plan::Direction,
    workspace::{hash_keep_files, validate_keep_path},
};

pub(crate) const PIVOT: &str = "Try a different structure now. Change the algorithm, data layout or scheduling strategy instead of tuning another constant. Test the smallest working version first.";

pub(crate) const REPAIR: &str = "Final repair window. Stop exploring new designs. Inspect the last evaluation error and repair the most promising unfinished change in this workspace. If it already passed, verify any pending edits. Keep the last valid checkpoint if the repair fails. Use nanoclimb-eval only on changed files. The original evaluation and cost limits still apply.";

/// Leave at most one quarter of a short leg for repairs.
pub(crate) fn repair_seconds(timeout: u64) -> u64 {
    (timeout / 4).min(30)
}

pub(crate) struct Search {
    seen: HashSet<u64>,
    direction: Direction,
    best: f64,
    stalls: u32,
}

impl Search {
    pub(crate) fn new(
        seed: &Path,
        keep: &[String],
        best: f64,
        direction: Direction,
    ) -> Result<Self> {
        Ok(Self {
            seen: HashSet::from([hash_keep_files(seed, keep, true)?]),
            direction,
            best,
            stalls: 0,
        })
    }

    /// Called under the leg lock, including the interval before the first read finishes.
    pub(crate) fn register(
        &mut self,
        dir: &Path,
        keep: &[String],
        admit: impl FnOnce() -> Result<u64>,
    ) -> Result<u64> {
        let hash = hash_keep_files(dir, keep, true)?;
        if self.seen.contains(&hash) {
            return Err(Error::Usage("RC2 skipped unchanged or repeated files. No evaluation used. Check that your edit succeeded before retrying.".to_owned()));
        }
        let sequence = admit()?;
        self.seen.insert(hash);
        Ok(sequence)
    }

    pub(crate) fn seen(&self, hash: u64) -> bool {
        self.seen.contains(&hash)
    }

    pub(crate) fn feedback(&mut self, score: Option<f64>) -> &'static str {
        if let Some(value) = score
            && self.direction.is_better(value, self.best)
        {
            // This threshold only changes the advice. Even tiny gains remain eligible.
            let substantial = (value - self.best).abs() >= self.best.abs() * 0.01;
            self.best = value;
            if substantial {
                self.stalls = 0;
                return "";
            }
        }
        self.stalls = self.stalls.saturating_add(1);
        if self.stalls >= 2 { PIVOT } else { "" }
    }
}

/// Filter only merge suggestions. This heuristic never discards a scored program.
/// Reverting to the base, relabelling a candidate or dropping part of the seed
/// does not supply a new implementation to combine.
pub(crate) fn distinct_parent(base: &Path, seed: &Path, parent: &Path, keep: &[String]) -> bool {
    keep.iter().any(|name| {
        let Ok(path) = validate_keep_path(name) else {
            return false;
        };
        let read = |root: &Path| fs::read(root.join(&path));
        let (Ok(original), Ok(current), Ok(other)) = (read(base), read(seed), read(parent)) else {
            return false;
        };
        if other == current || other == original {
            return false;
        }
        let (Ok(a), Ok(b), Ok(c)) = (
            std::str::from_utf8(&original),
            std::str::from_utf8(&current),
            std::str::from_utf8(&other),
        ) else {
            return true;
        };
        let known: HashSet<_> = a.lines().chain(b.lines()).map(str::trim).collect();
        c.lines().map(str::trim).any(|line| {
            !line.is_empty()
                && !line.starts_with('#')
                && !line.starts_with("//")
                && !known.contains(line)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repair_window_is_bounded_by_both_limits() {
        assert_eq!(repair_seconds(3), 0);
        assert_eq!(repair_seconds(60), 15);
        assert_eq!(repair_seconds(120), 30);
        assert_eq!(repair_seconds(7200), 30);
    }

    #[test]
    fn plateau_feedback_tracks_small_gains_in_both_directions() {
        for (direction, sign) in [(Direction::Maximize, 1.0), (Direction::Minimize, -1.0)] {
            let mut search = Search {
                seen: HashSet::new(),
                direction,
                best: 1000.0,
                stalls: 0,
            };
            assert_eq!(search.feedback(Some(1000.0 + sign)), "");
            assert_eq!(search.feedback(Some(1000.0 + 2.0 * sign)), PIVOT);
            assert_eq!(search.feedback(Some(1000.0 + 50.0 * sign)), "");
            assert_eq!(search.feedback(None), "");
            assert_eq!(search.feedback(Some(1000.0)), PIVOT);
        }
    }
}
