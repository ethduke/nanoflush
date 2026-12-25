//! The fork's opt-in rules as one value: what the flags asked for, with `--method` presets
//! expanded. `RunOptions` is built from it.

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

pub(crate) const METHOD_FORK_AND_FLUSH: &str = "fork-and-flush";
pub(crate) const METHOD_SWARM_EVOLVE: &str = "swarm-evolve";

/// Defaults a `--method` preset uses for a number its flag did not set.
pub(crate) const PRESET_PAIRED_READS: u32 = 4;
pub(crate) const PRESET_PROMOTE_BAR_PCT: f64 = 1.0;
pub(crate) const PRESET_EVALS_PER_LEG: u32 = 8;
pub(crate) const PRESET_MERGE_EVERY: u32 = 3;

/// Every opt-in rule of the fork. The default value is upstream `nanoclimb` behaviour.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent persisted CLI flags"
)]
pub struct ForkSettings {
    /// `--method` presets in force, in canonical order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<String>,
    /// `--kit`, as a canonical path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_reads: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promote_bar_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub verifier: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archive: bool,
    /// RC2 uses exact file fingerprints, a repair window and an archive of failed attempts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rc2: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_every: Option<u32>,
    /// `--fork K`: synchronized rounds of `K` legs from one frozen seed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork: Option<u32>,
    /// `--fork-solo N`: one session with `N` times the session limits after every fork round.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_solo: Option<u32>,
    /// `--fork-keep-context`: every session continues the leader's instead of a cleared chat.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fork_keep_context: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evals_per_leg: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leg_minutes: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eval_budget: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_hint: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules_cmd: Option<String>,
}

impl ForkSettings {
    /// `true` when no fork rule is on: the run behaves like upstream.
    pub fn is_upstream(&self) -> bool {
        *self == Self::default()
    }

    /// Parses the values of `--method` (repeatable, comma-separated) into canonical order.
    pub(crate) fn parse_methods(raw: &[String]) -> Result<Vec<String>> {
        let mut fork_and_flush = false;
        let mut swarm_evolve = false;
        for name in raw.iter().flat_map(|value| value.split(',')) {
            match name.trim().to_lowercase().as_str() {
                METHOD_FORK_AND_FLUSH => fork_and_flush = true,
                METHOD_SWARM_EVOLVE => swarm_evolve = true,
                other => {
                    return Err(Error::Usage(format!(
                        "unknown --method {other:?}; expected {METHOD_FORK_AND_FLUSH} or \
                         {METHOD_SWARM_EVOLVE}"
                    )));
                }
            }
        }
        let mut methods = Vec::new();
        if fork_and_flush {
            methods.push(METHOD_FORK_AND_FLUSH.to_owned());
        }
        if swarm_evolve {
            methods.push(METHOD_SWARM_EVOLVE.to_owned());
        }
        Ok(methods)
    }

    /// Switches on the bundle of each `--method` preset. A number the flags already set is kept;
    /// a preset only fills in what is missing.
    pub(crate) fn expand_presets(&mut self) -> Result<()> {
        self.archive |= self.rc2;
        for method in self.methods.clone() {
            if method == METHOD_FORK_AND_FLUSH {
                if self.kit.is_none() {
                    return Err(Error::Usage(format!(
                        "--method {METHOD_FORK_AND_FLUSH} needs --kit DIR: the kit is what every \
                         fresh branch starts from"
                    )));
                }
                self.no_hint = true;
                if self.evals_per_leg.is_none() && self.leg_minutes.is_none() {
                    self.evals_per_leg = Some(PRESET_EVALS_PER_LEG);
                }
            } else {
                self.archive = true;
                self.verifier = true;
                self.merge_every.get_or_insert(PRESET_MERGE_EVERY);
            }
            self.paired_reads.get_or_insert(PRESET_PAIRED_READS);
            self.promote_bar_pct.get_or_insert(PRESET_PROMOTE_BAR_PCT);
        }
        Ok(())
    }

    /// Checks the rules that depend on each other.
    pub(crate) fn validate(&self) -> Result<()> {
        if self.promote_bar_pct.is_some() && self.paired_reads.is_none() {
            return Err(Error::Usage(
                "--promote-bar requires --paired-reads K".to_owned(),
            ));
        }
        if self.fork_solo.is_some() && self.fork.is_none() {
            return Err(Error::Usage(
                "--fork-solo requires --fork K (it runs between fork rounds)".to_owned(),
            ));
        }
        if self.fork_keep_context && self.fork.is_none() {
            return Err(Error::Usage(
                "--fork-keep-context requires --fork K (it is how the branches start)".to_owned(),
            ));
        }
        if self.fork_keep_context && self.rc2 {
            return Err(Error::Usage(
                "--fork-keep-context cannot be combined with --rc2 (RC2 hands unfinished edits to \
                 a fresh session)"
                    .to_owned(),
            ));
        }
        if self.merge_every.is_some() && !self.archive {
            return Err(Error::Usage(
                "--merge-every requires --archive (merge parents come from the archive)".to_owned(),
            ));
        }
        if self.verifier && self.paired_reads.is_none() {
            return Err(Error::Usage(
                "--verifier requires --paired-reads K (it judges the paired reads)".to_owned(),
            ));
        }
        Ok(())
    }

    /// One line naming every rule that is on, for the run log.
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if !self.methods.is_empty() {
            parts.push(format!("method {}", self.methods.join(" + ")));
        }
        if let Some(kit) = &self.kit {
            parts.push(format!("kit {kit}"));
        }
        if self.rc2 {
            parts.push("RC2".to_owned());
        }
        if let Some(branches) = self.fork {
            parts.push(format!("fork rounds of {branches}"));
        }
        if let Some(factor) = self.fork_solo {
            parts.push(format!("solo phase of {factor}x"));
        }
        if self.fork_keep_context {
            parts.push("context kept".to_owned());
        }
        if self.no_hint {
            parts.push("no hint".to_owned());
        }
        if let Some(evals) = self.evals_per_leg {
            parts.push(format!("{evals} evals per leg"));
        }
        if let Some(minutes) = self.leg_minutes {
            parts.push(format!("{minutes} leg minutes"));
        }
        if let Some(budget) = self.eval_budget {
            parts.push(format!("eval budget {budget}"));
        }
        if let Some(reads) = self.paired_reads {
            parts.push(format!(
                "{reads} paired reads, bar {}%",
                self.promote_bar_pct.unwrap_or(0.0)
            ));
        }
        if self.verifier {
            parts.push("verifier".to_owned());
        }
        if self.rules_cmd.is_some() {
            parts.push("rules command".to_owned());
        }
        if self.archive {
            parts.push("archive".to_owned());
        }
        if let Some(every) = self.merge_every {
            parts.push(format!("merge every {every} legs"));
        }
        if parts.is_empty() {
            "none (upstream behaviour)".to_owned()
        } else {
            parts.join(" · ")
        }
    }
}
