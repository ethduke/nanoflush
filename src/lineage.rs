//! `--fork-keep-context`: the leader's session, kept between legs so that every branch can
//! continue it instead of starting with a cleared chat.
//!
//! The agent ties a saved session to the absolute path of its workspace and checksums its log, so
//! a session cannot be resumed anywhere else. All legs of such a run therefore use one folder,
//! one after another, and a lineage is a copy of what has to be put back into it: the working
//! files and the session log. Credentials are never part of it.

use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::{
    error::{Error, Result},
    workspace::{IsolatedAgentHome, KIT_DIR_NAME, copy_clean_tree, remove_tree_force},
};

const SESSIONS_DIR: &str = "sessions";
const SESSION_ID_FILE: &str = "session_id";
const WORK_DIR: &str = "work";

/// The folder every leg runs in, below `scratch/`.
pub(crate) const LINEAGE_LEG_DIR: &str = "leg-lineage";

fn leader_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("lineage")
}

fn leg_dir(state_dir: &Path, leg: u32) -> PathBuf {
    state_dir.join("scratch").join(format!("lineage-{leg:04}"))
}

/// Puts the leader's files and session log into a freshly staged leg. Returns the session to
/// resume, or `None` when there is no leader yet.
pub(crate) fn restore(
    state_dir: &Path,
    work_dir: &Path,
    home: &IsolatedAgentHome,
) -> Result<Option<String>> {
    let leader = leader_dir(state_dir);
    let id_path = leader.join(SESSION_ID_FILE);
    if !id_path.is_file() {
        return Ok(None);
    }
    let session_id = fs::read_to_string(&id_path)
        .map_err(|err| Error::io("read the leader's session id", &id_path, err))?;
    remove_tree_force(work_dir)?;
    copy_clean_tree(&leader.join(WORK_DIR), work_dir, None)?;
    let sessions = leader.join(SESSIONS_DIR);
    if sessions.is_dir() {
        copy_clean_tree(&sessions, &home.nanocode_home.join(SESSIONS_DIR), None)?;
    }
    Ok(Some(session_id))
}

/// Keeps what a finished leg needs to be continued, until the round decides on its leader.
pub(crate) fn save(
    state_dir: &Path,
    leg: u32,
    work_dir: &Path,
    home: &IsolatedAgentHome,
    session_id: &str,
) -> Result<()> {
    let dir = leg_dir(state_dir, leg);
    remove_tree_force(&dir)?;
    // The kit is staged again for every leg.
    remove_tree_force(&work_dir.join(KIT_DIR_NAME))?;
    copy_clean_tree(work_dir, &dir.join(WORK_DIR), None)?;
    let sessions = home.nanocode_home.join(SESSIONS_DIR);
    if sessions.is_dir() {
        copy_clean_tree(&sessions, &dir.join(SESSIONS_DIR), None)?;
    }
    // Written last: a copy without it is not a lineage.
    let id_path = dir.join(SESSION_ID_FILE);
    fs::write(&id_path, session_id).map_err(|err| Error::io("write the session id", &id_path, err))
}

/// Makes `leg` the leader (if it left a session) and drops the other legs' copies. With `None`
/// the leader stays as it was.
pub(crate) fn settle(state_dir: &Path, legs: &[u32], leader: Option<u32>) -> Result<()> {
    if let Some(leg) = leader {
        let from = leg_dir(state_dir, leg);
        if from.join(SESSION_ID_FILE).is_file() {
            let to = leader_dir(state_dir);
            remove_tree_force(&to)?;
            fs::rename(&from, &to).map_err(|err| Error::io("adopt the new leader", &to, err))?;
        }
    }
    for leg in legs {
        remove_tree_force(&leg_dir(state_dir, *leg))?;
    }
    Ok(())
}
