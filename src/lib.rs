//! `nanoflush`: a fork of [`nanoclimb`](https://github.com/paradigmxyz/nanoclimb) that adds
//! opt-in Fork-and-Flush search rules as flags; with none set it behaves like upstream.
//!
//! Upstream description — `NanoClimb`: automated clean-reset, qualitative Two-Gate plateau-referee, and asynchronous
//! parallel swarm optimization runner built on [`nanocode`](https://github.com/nanocodexyz/nanocode).
//!
//! `NanoClimb` packages an empirical optimization loop for problems with an objective numeric score:
//! - **Zero-proxy evaluation (`nanoclimb-eval`)**: wraps the repository's ground-truth evaluator in
//!   an isolated throwaway copy outside the worker's directory and promotes new records mid-leg.
//! - **Total amnesia across resets**: every leg runs as an ephemeral `nanocode exec --ephemeral`
//!   session inside a clean workspace stripped of `.git`, ledgers, scratch sweep scripts, and
//!   persistent `HOME` / `~/.claude` / `~/.nanocode` memory.
//! - **Multi-aggression numeric stretch targets**: stateless numeric stretch goals diversify
//!   parallel greedy swarm workers across [`HintTier::Tight`], [`HintTier::Medium`], and
//!   [`HintTier::Bold`] without algorithmic prose anchoring.
//! - **Number-free Two-Gate plateau referee**: polls a stateless same-model referee every `+5%` of
//!   the context window (with a wall-clock fallback for quiet `sleep` loops) and adds `+10%`
//!   mechanical context headroom on stalled waves.

#![cfg(not(target_family = "wasm"))]
#![warn(unreachable_pub)]

pub(crate) mod agent;
pub mod archive;
pub(crate) mod cli;
pub mod cost;
pub mod error;
pub mod eval;
mod lineage;
pub mod plan;
mod promotion;
pub(crate) mod rc2;
pub mod referee;
pub(crate) mod runner;
pub mod settings;
pub(crate) mod setup;
mod usage;
pub mod verifier;
pub mod workspace;

pub use archive::ArchiveRecord;
pub use cli::{dispatch, main_entry};
pub use cost::NanoUsd;
pub use error::{Error, Result};
pub use eval::PairedRead;
pub use plan::{Direction, HintTier, Plan, SwarmMode, select_hint_tier};
pub use referee::{RefereeCheckRecord, min_context_tokens_before_referee};
pub use runner::{IslandState, LegRecord, OpenRound, PairedGateEvent, RulesCheckEvent, RunState};
pub use settings::ForkSettings;
pub use verifier::VerifierOutcome;
