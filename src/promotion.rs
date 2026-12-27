//! Replacing a best folder and the `state.json` that describes it in one step.
//!
//! A submission can be several files and its score is in yet another one, so no single rename
//! covers both. The new files are first written to `best.next/` beside `best/`. The `state.json`
//! that names their fingerprint is the one step that decides. Only then are they copied over.
//!
//! A kill can therefore leave `best.next/` behind, and `state.json` tells what it means: if it
//! names those files, the promotion happened and only the copy is unfinished; if not, it never
//! happened.

use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::{
    archive::format_hash,
    error::{Error, Result},
    workspace::{hash_keep_files, overlay_keep_files, remove_tree_force},
};

fn next_dir(best: &Path) -> PathBuf {
    best.with_file_name("best.next")
}

/// Exact bytes, unlike the lineage fingerprint: files that differ only in whitespace are
/// different files here.
fn fingerprint(dir: &Path, keep: &[String]) -> Result<String> {
    hash_keep_files(dir, keep, true).map(format_hash)
}

/// Writes the winner's files next to `best` and returns the fingerprint to record in
/// `state.json`. `best` itself is untouched.
pub(crate) fn stage(best: &Path, winner: &Path, keep: &[String]) -> Result<String> {
    let next = next_dir(best);
    remove_tree_force(&next)?;
    fs::create_dir_all(&next).map_err(|err| Error::io("create best.next", &next, err))?;
    overlay_keep_files(winner, &next, keep)?;
    fingerprint(&next, keep)
}

/// Copies the staged files over `best` (and into `workspace`). Safe to repeat.
pub(crate) fn install(best: &Path, keep: &[String], workspace: Option<&Path>) -> Result<()> {
    let next = next_dir(best);
    fs::create_dir_all(best).map_err(|err| Error::io("create best dir", best, err))?;
    overlay_keep_files(&next, best, keep)?;
    if let Some(workspace) = workspace {
        overlay_keep_files(&next, workspace, keep)?;
    }
    // Last: until it is gone, a restart repeats the copy.
    remove_tree_force(&next)
}

fn is_committed(best: &Path, keep: &[String], recorded: Option<&str>) -> bool {
    recorded.is_some_and(|hash| fingerprint(&next_dir(best), keep).is_ok_and(|next| next == hash))
}

/// Finishes or drops a promotion that a kill interrupted. Returns `true` when it finished one.
pub(crate) fn recover(
    best: &Path,
    keep: &[String],
    recorded: Option<&str>,
    workspace: Option<&Path>,
) -> Result<bool> {
    if is_committed(best, keep, recorded) {
        install(best, keep, workspace)?;
        return Ok(true);
    }
    remove_tree_force(&next_dir(best))?;
    Ok(false)
}

/// Where the files that `state.json` describes are right now. For commands that only read, and
/// so must not repair a folder that a live run may be writing.
pub(crate) fn committed_dir(best: &Path, keep: &[String], recorded: Option<&str>) -> PathBuf {
    if is_committed(best, keep, recorded) {
        next_dir(best)
    } else {
        best.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        root: PathBuf,
        keep: Vec<String>,
    }

    impl Fixture {
        fn new(label: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "nanoflush-promotion-{label}-{}",
                std::process::id()
            ));
            drop(remove_tree_force(&root));
            let this = Self {
                root,
                keep: vec!["a.txt".to_owned(), "sub/b.txt".to_owned()],
            };
            this.write("best", "old");
            this.write("winner", "new");
            this.write("workspace", "old");
            this
        }

        fn dir(&self, name: &str) -> PathBuf {
            self.root.join(name)
        }

        fn write(&self, dir: &str, text: &str) {
            for file in &self.keep {
                let path = self.dir(dir).join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
        }

        fn read(&self, dir: &str) -> Vec<String> {
            self.keep
                .iter()
                .map(|file| fs::read_to_string(self.dir(dir).join(file)).unwrap())
                .collect()
        }

        fn recover(&self, recorded: Option<&str>) -> bool {
            recover(
                &self.dir("best"),
                &self.keep,
                recorded,
                Some(&self.dir("workspace")),
            )
            .unwrap()
        }

        fn assert_all(&self, text: &str) {
            for dir in ["best", "workspace"] {
                assert_eq!(self.read(dir), [text, text], "{dir}");
            }
            assert!(!self.dir("best.next").exists());
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            drop(remove_tree_force(&self.root));
        }
    }

    #[test]
    fn a_kill_before_state_json_is_written_leaves_the_old_best() {
        let fx = Fixture::new("before");
        let before = fingerprint(&fx.dir("best"), &fx.keep).unwrap();
        stage(&fx.dir("best"), &fx.dir("winner"), &fx.keep).unwrap();
        for recorded in [None, Some(before.as_str())] {
            assert_eq!(
                committed_dir(&fx.dir("best"), &fx.keep, recorded),
                fx.dir("best")
            );
        }
        assert!(!fx.recover(Some(&before)));
        fx.assert_all("old");
    }

    #[test]
    fn a_kill_while_staging_leaves_the_old_best() {
        let fx = Fixture::new("staging");
        let files = stage(&fx.dir("best"), &fx.dir("winner"), &fx.keep).unwrap();
        fs::remove_file(fx.dir("best.next").join(&fx.keep[1])).unwrap();
        assert!(!fx.recover(Some(&files)));
        fx.assert_all("old");
    }

    #[test]
    fn a_kill_at_any_point_of_the_copy_is_finished_by_the_next_run() {
        // How many of the four copies (two files, two targets) were done when the kill came.
        for done in 0..=4 {
            let fx = Fixture::new(&format!("copy-{done}"));
            let files = stage(&fx.dir("best"), &fx.dir("winner"), &fx.keep).unwrap();
            for step in 0..done {
                let target = ["best", "workspace"][step / 2];
                fs::write(fx.dir(target).join(&fx.keep[step % 2]), "new").unwrap();
            }
            if done < 4 {
                // The copy under way is torn.
                let target = ["best", "workspace"][done / 2];
                fs::write(fx.dir(target).join(&fx.keep[done % 2]), "").unwrap();
            }
            let current = committed_dir(&fx.dir("best"), &fx.keep, Some(&files));
            assert_eq!(fingerprint(&current, &fx.keep).unwrap(), files);
            assert!(fx.recover(Some(&files)));
            fx.assert_all("new");
            assert!(!fx.recover(Some(&files)), "nothing is left to do");
            fx.assert_all("new");
        }
    }

    #[test]
    fn a_whitespace_only_change_still_counts_as_a_new_version() {
        let fx = Fixture::new("whitespace");
        fx.write("winner", "old\n\n");
        let files = stage(&fx.dir("best"), &fx.dir("winner"), &fx.keep).unwrap();
        assert!(fx.recover(Some(&files)));
        fx.assert_all("old\n\n");
    }
}
