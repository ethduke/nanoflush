//! Kills the runner itself (`SIGKILL`) while a mock agent works, starts it again with the same
//! command, and compares the result with a twin run that was never touched. The evaluator and the
//! mock agent keep their own books, which the runner's count of evaluations and dollars must match.
//!
//! `NANOFLUSH_KILL_TRIALS` and `NANOFLUSH_KILL_SEED` make the random part longer or different.
#![cfg(unix)]

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

use nanoflush::workspace::remove_tree_force;
use serde_json::Value;

const KEEP: [&str; 2] = ["solver.py", "table.txt"];

/// The score is only valid when both submission files belong together, so a best folder that mixes
/// two versions fails its evaluation.
const VERIFY: &str = r"
import os, solver, time
cycles = solver.cycles()
assert int(open('table.txt').read()) == cycles, 'the two files are from different versions'
# The baseline is not counted. It is read before there is a plan, again if a kill hits the setup.
if os.path.exists(os.environ.get('NANOFLUSH_TEST_PLAN', '')):
    with open(os.environ['NANOFLUSH_TEST_EVALS'], 'a') as log:
        log.write('x')
if 'NANOFLUSH_TEST_SLOW_VERIFY' in os.environ:
    # The worker has made its own evaluation and is done: this is the runner's read.
    dump = os.environ['NANOFLUSH_TEST_DUMP']
    if os.path.exists(dump + '/worker-done'):
        open(dump + '/verifying', 'w').close()
        time.sleep(20)
print(f'SCORE: {cycles}')
";

/// What a worker submits depends only on the files (and conversation) it starts from and on its
/// slot, so a branch that runs again must reach the same result. A worker that outlives its runner
/// submits an impossible score instead, which no later run may accept.
const MOCK: &str = r#"#!/usr/bin/env python3
import hashlib, json, os, pathlib, re, subprocess, sys, time
runner = os.getppid()
args = sys.argv[1:]
work = args[args.index("-C") + 1]
os.chdir(work)
sys.stdin.read()
slot = os.environ["NANOCLIMB_WORKER_SLOT"]
dump = pathlib.Path(os.environ["NANOFLUSH_TEST_DUMP"])
leg = pathlib.Path(work).parent.name
with open(dump / f"starts-{leg[:8]}", "a") as log:
    log.write("x")
def emit(kind, payload):
    print(json.dumps({"protocol_version": 1, "request_id": "r", "seq": 1, "type": kind, "payload": payload}), flush=True)
def write(cycles):
    open("solver.py", "w").write(f"def cycles():\n    return {cycles}\n")
    open("table.txt", "w").write(f"{cycles}\n")
def note(mark):
    with open(dump / "calls", "a") as log:
        log.write(mark)
def pause(seconds):
    time.sleep(seconds)
    if os.getppid() != runner:
        if leg != "leg-lineage":
            (dump / "outlived").write_text("x")
            write(1)
            subprocess.run(["nanoclimb-eval"], capture_output=True)
        sys.exit(1)
def call(index, seconds):
    note("s")
    emit("model.call.started", {"call_index": index, "model": "claude-opus-5-5"})
    pause(max(seconds, 0.03))
    note("S") # The runner was still alive, so it knows of the call.
    note("c")
    emit("model.call.completed", {"call_index": index, "model": "claude-opus-5-5", "usage": {"input_tokens": 500, "output_tokens": 50, "cost": 0.125}})
    pause(0.03)
    note("C")
seed = int(open("table.txt").read())
resumed = args[args.index("--resume") + 1] if "--resume" in args else None
sessions = pathlib.Path(os.environ["NANOCODE_HOME"]) / "sessions"
sessions.mkdir(exist_ok=True)
history = json.loads((sessions / resumed).read_text()) if resumed else []
draw = hashlib.sha256(json.dumps([seed, slot, history]).encode()).digest()
sid = resumed or f"s-{draw.hex()[:12]}"
emit("input.accepted", {"session_id": sid, "turn_id": "t", "item_id": "i", "kind": "prompt"})
call(1, draw[0] / 1000)
cycles = seed + 20 - draw[1] % 100
write(cycles)
subprocess.run(["nanoclimb-eval"], capture_output=True)
emit("tool.call", {"call_id": "c", "tool": "Bash", "arguments": {"command": "nanoclimb-eval"}, "model_call_index": 1})
call(2, draw[2] / 2000 + float(os.environ.get("NANOFLUSH_TEST_HOLD_" + slot, 0)))
(dump / "worker-done").write_text("x")
(sessions / sid).write_text(json.dumps(history + [cycles]))
emit("run.completed", {"status": "completed", "cost_usd": 0.25})
"#;

const CALL_USD: f64 = 0.125;

fn usd(value: &Value) -> f64 {
    value.as_str().map_or(0.0, |raw| raw.parse().unwrap())
}

fn float(count: impl TryInto<u32, Error: std::fmt::Debug>) -> f64 {
    f64::from(count.try_into().unwrap())
}

fn write_script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    fs::write(path, body).expect("write script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod script");
}

struct Arm {
    root: PathBuf,
    rules: Vec<&'static str>,
    legs: usize,
    hold: Option<(u32, f64)>,
    slow_verify: bool,
}

impl Arm {
    fn new(label: &str, rules: &[&'static str], legs: usize) -> Self {
        let root =
            std::env::temp_dir().join(format!("nanoflush-kill-{label}-{}", std::process::id()));
        drop(remove_tree_force(&root));
        let repo = root.join("repo");
        fs::create_dir_all(root.join("dump")).expect("create dump");
        fs::create_dir_all(&repo).expect("create repo");
        fs::write(repo.join("solver.py"), "def cycles():\n    return 100000\n").unwrap();
        fs::write(repo.join("table.txt"), "100000\n").unwrap();
        fs::write(repo.join("verify.py"), VERIFY).unwrap();
        write_script(&root.join("agent.py"), MOCK);
        Self {
            root,
            rules: rules.to_vec(),
            legs,
            hold: None,
            slow_verify: false,
        }
    }

    fn repo(&self) -> PathBuf {
        self.root.join("repo")
    }

    fn state_dir(&self) -> PathBuf {
        self.repo().join(".nanoflush")
    }

    /// Starts the runner for the legs that are still to do.
    fn start(&self) -> Child {
        let left = self.legs - self.done();
        let log = fs::File::options()
            .create(true)
            .append(true)
            .open(self.root.join("run.log"))
            .unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_nanoflush"));
        command
            .env("NANOFLUSH_TEST_DUMP", self.root.join("dump"))
            .env("NANOFLUSH_TEST_EVALS", self.root.join("evals"))
            .env("NANOFLUSH_TEST_PLAN", self.state_dir().join("plan.json"))
            .arg("--cd")
            .arg(self.repo())
            .arg("--nc")
            .arg(self.root.join("agent.py"))
            .args(["--keep", KEEP[0], "--keep", KEEP[1]])
            .args(["--eval", "PYTHONDONTWRITEBYTECODE=1 python3 verify.py"])
            .args(["--min", "--no-hint", "--no-referee", "--leg-usd", "5"])
            .args(&self.rules)
            .args(["--legs", &left.max(1).to_string()]);
        if left == 0 {
            // Nothing may be launched any more; only what the kill interrupted is finished.
            command.args(["--budget-usd", "0.01"]);
        }
        if self.slow_verify {
            command.env("NANOFLUSH_TEST_SLOW_VERIFY", "1");
        }
        if let Some((slot, seconds)) = self.hold {
            command.env(format!("NANOFLUSH_TEST_HOLD_{slot}"), seconds.to_string());
        }
        command
            .arg("Minimize cycles")
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .expect("start the runner")
    }

    fn finish(&self) {
        let status = self.start().wait().expect("wait for the runner");
        assert!(status.success(), "{}", self.log());
    }

    fn log(&self) -> String {
        fs::read_to_string(self.root.join("run.log")).unwrap_or_default()
    }

    fn command(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_nanoflush"))
            .args(args)
            .arg("--cd")
            .arg(self.repo())
            .output()
            .expect("run a nanoflush command")
    }

    fn json(&self, args: &[&str]) -> Value {
        let out = self.command(args);
        assert!(
            out.status.success(),
            "{args:?}: {}\n{}",
            String::from_utf8_lossy(&out.stderr),
            self.log()
        );
        serde_json::from_slice(&out.stdout).expect("json output")
    }

    fn status(&self) -> Option<Value> {
        // A kill during setup leaves no plan, and the next start sets the run up again.
        self.state_dir()
            .join("plan.json")
            .is_file()
            .then(|| self.json(&["status"]))
    }

    fn finished_legs(&self) -> Vec<u64> {
        self.status().map_or_else(Vec::new, |status| {
            let legs = &status["open_round"]["finished_legs"];
            legs.as_array()
                .map(|legs| legs.iter().map(|leg| leg.as_u64().unwrap()).collect())
                .unwrap_or_default()
        })
    }

    /// Settled legs, plus finished ones whose round is still open.
    fn done(&self) -> usize {
        self.status().map_or(0, |status| {
            status["completed_legs"].as_array().unwrap().len() + self.finished_legs().len()
        })
    }

    fn starts(&self, leg: u64) -> usize {
        fs::read(self.root.join(format!("dump/starts-leg-{leg:04}"))).map_or(0, |log| log.len())
    }

    /// The promise of a one-step promotion: whatever moment the kill hit, the best files are the
    /// ones that `state.json` gives the score of.
    fn assert_best_matches_state(&self) {
        if let Some(status) = self.status() {
            let best = self.json(&["eval", "--best"]);
            assert_eq!(best["score"], status["incumbent_score"], "{}", self.log());
        }
    }

    /// Everything a finished run leaves that must not depend on kills.
    fn result(&self) -> BTreeMap<String, Value> {
        let state: Value =
            serde_json::from_slice(&fs::read(self.state_dir().join("state.json")).unwrap())
                .unwrap();
        assert!(state.get("open_round").is_none(), "{state}");
        assert!(!self.state_dir().join("best.next").exists());
        assert!(!self.state_dir().join("usage.json").exists());
        let mut result = BTreeMap::new();
        for key in [
            "incumbent_score",
            "incumbent_leg",
            "incumbent_files",
            "completed_legs",
            "islands",
        ] {
            result.insert(key.to_owned(), state[key].clone());
        }
        // Killed sessions cost extra, which is kept apart from what the finished ones cost.
        for island in result
            .get_mut("islands")
            .and_then(Value::as_array_mut)
            .unwrap()
        {
            island["spent_usd"].take();
        }
        let finished = usd(&state["total_spent_usd"]) - usd(&state["unfinished_spend_usd"]);
        result.insert("spent on finished legs".to_owned(), Value::from(finished));
        let history: Vec<Value> = fs::read_to_string(self.state_dir().join("history.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("whole history line"))
            .filter(|line| line.get("event").is_none())
            .collect();
        assert_eq!(state["completed_legs"], Value::from(history), "the ledger");
        for name in KEEP {
            let best = fs::read_to_string(self.state_dir().join("best").join(name)).unwrap();
            let applied = fs::read_to_string(self.repo().join(name)).unwrap();
            assert_eq!(best, applied, "{name} in the workspace");
            result.insert(name.to_owned(), Value::from(best));
        }
        let sessions = self.state_dir().join("lineage/sessions");
        for file in fs::read_dir(sessions).into_iter().flatten().flatten() {
            result.insert(
                file.file_name().to_string_lossy().into_owned(),
                Value::from(fs::read_to_string(file.path()).unwrap()),
            );
        }
        result
    }

    fn makes_its_next_call_after(&self, spent_usd: &Value) -> bool {
        let usage = fs::read(self.state_dir().join("usage.json")).unwrap_or_default();
        serde_json::from_slice::<Value>(&usage)
            .is_ok_and(|usage| usage["unpriced_calls"] == 1 && usage["spent_usd"] == *spent_usd)
    }

    fn evals_made(&self) -> u64 {
        fs::read(self.root.join("evals")).map_or(0, |log| log.len() as u64)
    }

    fn evals_counted(&self) -> u64 {
        self.status().unwrap()["evals_used"].as_u64().unwrap()
    }

    /// The runner's books against those of the evaluator and the mock agent, after `kills` kills
    /// of a runner with `workers` workers. Returns the evaluations counted but not made.
    fn assert_books_match(&self, kills: u64, workers: u64) -> u64 {
        let status = self.status().unwrap();
        let context = format!("{status}\n{}", self.log());
        // Counted first, made second: a kill in between costs one evaluation, and never gives one.
        let (made, counted) = (self.evals_made(), self.evals_counted());
        assert!(made <= counted, "{made} made, {counted} counted: {context}");
        assert!(counted <= made + kills * workers, "{made} made: {context}");

        let calls = fs::read_to_string(self.root.join("dump/calls")).unwrap_or_default();
        let count = |mark| float(calls.matches(mark).count());
        let priced = usd(&status["total_spent_usd"]) / CALL_USD;
        let unpriced = status["unpriced_calls"].as_f64().unwrap();
        assert!(count('C') <= priced && priced <= count('c'), "{context}");
        let known = priced + unpriced;
        assert!(count('S') <= known && known <= count('s'), "{context}");
        assert!(unpriced <= float(kills * workers), "{context}");
        counted - made
    }
}

impl Drop for Arm {
    fn drop(&mut self) {
        if !thread::panicking() {
            // Workers that outlived a killed runner stop once their folder is gone.
            drop(remove_tree_force(&self.root));
        }
    }
}

fn kill(mut runner: Child) {
    runner.kill().expect("SIGKILL the runner");
    runner.wait().expect("reap the runner");
}

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let started = Instant::now();
    while !ready() {
        assert!(started.elapsed() < Duration::from_secs(60), "{what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// `splitmix64`.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % limit
    }
}

fn setting(name: &str, default: u64) -> u64 {
    std::env::var(name).map_or(default, |raw| raw.parse().expect(name))
}

/// Kills each trial up to four times at random moments.
fn killed_runs_match_their_twin(label: &str, rules: &[&'static str], legs: usize) {
    let twin = Arm::new(&format!("{label}-twin"), rules, legs);
    let started = Instant::now();
    twin.finish();
    let length = u64::try_from(started.elapsed().as_millis()).unwrap();
    let expected = twin.result();
    assert_eq!(twin.assert_books_match(0, 1), 0);

    let seed = setting("NANOFLUSH_KILL_SEED", 1);
    let (mut kills, mut kept, mut unused) = (0, 0, 0);
    for trial in 0..setting("NANOFLUSH_KILL_TRIALS", 3) {
        let mut random = Random(seed.wrapping_mul(1_000_003).wrapping_add(trial));
        let arm = Arm::new(&format!("{label}-{trial}"), rules, legs);
        let context = format!("{label} seed {seed} trial {trial}");
        let before_trial = kills;
        for _ in 0..=random.below(4) {
            let mut runner = arm.start();
            thread::sleep(Duration::from_millis(random.below(length)));
            if runner.try_wait().unwrap().is_some() {
                break;
            }
            kill(runner);
            kills += 1;
            arm.assert_best_matches_state();
            // A finished branch is never paid for twice.
            let finished = arm.finished_legs();
            let before: Vec<_> = finished.iter().map(|leg| arm.starts(*leg)).collect();
            kept += finished.len();
            let runner = arm.start();
            thread::sleep(Duration::from_millis(random.below(length)));
            kill(runner);
            kills += 1;
            arm.assert_best_matches_state();
            let after: Vec<_> = finished.iter().map(|leg| arm.starts(*leg)).collect();
            assert_eq!(before, after, "{context}: {finished:?}\n{}", arm.log());
        }
        arm.finish();
        assert_eq!(arm.result(), expected, "{context}\n{}", arm.log());
        unused += arm.assert_books_match(kills - before_trial, 3);
    }
    println!(
        "{label}: {kills} kills, {kept} finished branches kept, {unused} evaluations counted but \
         cut off before they started"
    );
}

#[test]
fn fork_rounds_killed_at_random_end_like_their_twin() {
    killed_runs_match_their_twin("fork", &["--fork", "3", "--paired-reads", "1"], 9);
}

#[test]
fn fork_rounds_run_one_by_one_with_a_solo_phase_end_like_their_twin() {
    killed_runs_match_their_twin(
        "solo",
        &["--fork", "2", "--fork-solo", "2", "--workers", "1", "--rc2"],
        6,
    );
}

#[test]
fn forks_that_keep_their_conversation_end_like_their_twin() {
    killed_runs_match_their_twin(
        "lineage",
        &["--fork", "2", "--fork-solo", "1", "--fork-keep-context"],
        6,
    );
}

#[test]
fn plain_sessions_killed_at_random_end_like_their_twin() {
    killed_runs_match_their_twin("plain", &["--rc2", "--paired-reads", "1"], 5);
}

/// In a swarm a killed leg is lost and its successor has another number, so there is no
/// twin to compare with. The best files must still match their score at every moment.
#[test]
fn best_files_match_their_score_after_a_kill_in_every_swarm_mode() {
    let seed = setting("NANOFLUSH_KILL_SEED", 1);
    for mode in ["greedy", "isolated"] {
        for trial in 0..setting("NANOFLUSH_KILL_TRIALS", 3) {
            let mut random = Random(seed.wrapping_mul(7_000_003).wrapping_add(trial));
            let arm = Arm::new(
                &format!("{mode}-{trial}"),
                &["--workers", "2", "--swarm-mode", mode],
                8,
            );
            for _ in 0..4 {
                let runner = arm.start();
                thread::sleep(Duration::from_millis(random.below(1_500)));
                kill(runner);
                arm.assert_best_matches_state();
            }
            arm.finish();
            arm.result();
            arm.assert_best_matches_state();
            arm.assert_books_match(4, 2);
        }
    }
}

const MODES: [(&str, &[&str]); 4] = [
    ("fork", &["--fork", "3", "--paired-reads", "1"]),
    ("plain", &["--rc2", "--paired-reads", "1"]),
    ("greedy", &["--workers", "3"]),
    ("isolated", &["--workers", "3", "--swarm-mode", "isolated"]),
];

/// Kills a run with a budget again and again, then lets it end.
fn spend_with_kills(label: &str, rules: &[&'static str], trial: u64) -> (Arm, u64) {
    let seed = setting("NANOFLUSH_KILL_SEED", 1);
    let mut random = Random(seed.wrapping_mul(9_000_011).wrapping_add(trial));
    let arm = Arm::new(&format!("{label}-{trial}"), rules, 500);
    let mut kills = 0;
    for _ in 0..10 {
        let mut runner = arm.start();
        thread::sleep(Duration::from_millis(random.below(1_200)));
        if runner.try_wait().unwrap().is_some() {
            break;
        }
        kill(runner);
        kills += 1;
    }
    arm.finish();
    (arm, kills)
}

#[test]
fn kills_do_not_stretch_the_evaluation_budget() {
    for (mode, rules) in MODES {
        let rules = [rules, &["--eval-budget", "30"]].concat();
        for trial in 0..setting("NANOFLUSH_KILL_TRIALS", 3).div_ceil(3) {
            let (arm, kills) = spend_with_kills(&format!("evals-{mode}"), &rules, trial);
            arm.assert_books_match(kills, 3);
            let counted = arm.evals_counted();
            assert!((20..=30).contains(&counted), "{counted}: {}", arm.log());
            println!("{mode}: {kills} kills, {counted} of 30 evaluations");
        }
    }
}

#[test]
fn kills_do_not_stretch_the_dollar_budget() {
    for (mode, rules) in MODES {
        let rules = [rules, &["--budget-usd", "4"]].concat();
        for trial in 0..setting("NANOFLUSH_KILL_TRIALS", 3).div_ceil(3) {
            let (arm, kills) = spend_with_kills(&format!("usd-{mode}"), &rules, trial);
            arm.assert_books_match(kills, 3);
            // Three workers can each finish one more call than the budget pays for.
            let spent = usd(&arm.status().unwrap()["total_spent_usd"]);
            assert!(spent <= 4.0 + 3.0 * CALL_USD, "{spent}: {}", arm.log());
            println!("{mode}: {kills} kills, ${spent} of $4");
        }
    }
}

/// `status` answers for a killed run before it is resumed, and asking changes nothing.
#[test]
fn status_counts_what_a_killed_run_had_not_saved() {
    let mut arm = Arm::new("status", &["--fork", "2"], 2);
    arm.hold = Some((1, 30.0));
    let runner = arm.start();
    wait_until("branch 1 finishes, branch 2 calls again", || {
        arm.finished_legs() == [1]
            && arm.makes_its_next_call_after(&serde_json::json!(["0.25", "0.125"]))
            && arm.evals_counted() == 3
    });
    kill(runner);
    let before = fs::read(arm.state_dir().join("state.json")).unwrap();
    for _ in 0..2 {
        let status = arm.status().unwrap();
        assert_eq!(status["evals_used"], 3, "two worker reads and one check");
        assert_eq!(status["total_spent_usd"], "0.375");
        assert_eq!(status["unfinished_spend_usd"], "0.125");
        assert_eq!(status["unpriced_calls"], 1);
    }
    assert_eq!(
        fs::read(arm.state_dir().join("state.json")).unwrap(),
        before
    );

    arm.hold = None;
    arm.finish();
    assert!(
        arm.log().contains(
            "evaluation(s) and $0.13 · 1 model call(s) cut off before their cost was known"
        ),
        "{}",
        arm.log()
    );
    let status = arm.status().unwrap();
    assert_eq!(status["total_spent_usd"], "0.625");
    assert_eq!(status["unfinished_spend_usd"], "0.125");
    assert_eq!(status["unpriced_calls"], 1);
}

#[test]
fn only_the_unfinished_branch_runs_again() {
    let rules = ["--fork", "2", "--paired-reads", "1"];
    let twin = Arm::new("one-twin", &rules, 2);
    twin.finish();

    let mut arm = Arm::new("one", &rules, 2);
    arm.hold = Some((1, 30.0));
    let runner = arm.start();
    wait_until("branch 1 finishes", || arm.finished_legs() == [1]);
    let status = arm.status().unwrap();
    assert_eq!(
        status["open_round"]["unfinished_legs"],
        serde_json::json!([2])
    );
    assert_eq!(
        status["incumbent_score"], 100_000.0,
        "nothing is promoted before the round is complete"
    );
    kill(runner);

    arm.hold = None;
    arm.finish();
    assert_eq!((arm.starts(1), arm.starts(2)), (1, 2));
    assert!(
        arm.log().contains(
            "resuming fork round 1 · kept leg(s): 01 · running again: 02 · dropped: none"
        ),
        "{}",
        arm.log()
    );
    assert_eq!(arm.result(), twin.result());
}

#[test]
fn a_kill_while_a_finished_candidate_is_verified_does_not_cost_the_session() {
    killed_during_verification("fork", &["--fork", "2", "--workers", "1"]);
    killed_during_verification("plain", &["--rc2"]);
}

fn killed_during_verification(label: &str, rules: &[&'static str]) {
    let twin = Arm::new(&format!("verify-{label}-twin"), rules, 2);
    twin.finish();

    let mut arm = Arm::new(&format!("verify-{label}"), rules, 2);
    arm.slow_verify = true;
    let runner = arm.start();
    wait_until("the runner verifies a candidate", || {
        arm.root.join("dump/verifying").exists()
    });
    kill(runner);
    assert_eq!(arm.finished_legs(), [1]);

    arm.slow_verify = false;
    arm.finish();
    assert_eq!(arm.starts(1), 1, "the worker is not paid for twice");
    assert_eq!(arm.result(), twin.result());
}

#[test]
fn branches_that_start_again_share_what_the_kill_left() {
    let rules = ["--fork", "2", "--workers", "1", "--budget-usd", "4"];
    let mut arm = Arm::new("share", &rules, 2);
    arm.hold = Some((0, 30.0));
    let runner = arm.start();
    wait_until("branch 1 has paid for a call", || {
        arm.makes_its_next_call_after(&serde_json::json!(["0.125"]))
    });
    kill(runner);
    arm.hold = None;
    arm.finish();
    let caps: Vec<_> = arm
        .log()
        .lines()
        .filter_map(|line| line.split_once(" · cap = "))
        .map(|(_, cap)| cap.to_owned())
        .collect();
    assert_eq!(caps, ["$2.00", "$1.94", "$1.94"], "{}", arm.log());
}

/// Without the kill the budget would have been just enough.
#[test]
fn a_better_candidate_waits_when_the_kill_used_up_its_verification() {
    let rules = ["--rc2", "--eval-budget", "2"];
    let twin = Arm::new("wait-twin", &rules, 1);
    twin.finish();

    let mut arm = Arm::new("wait", &rules, 1);
    arm.slow_verify = true;
    let runner = arm.start();
    wait_until("the runner verifies a candidate", || {
        arm.root.join("dump/verifying").exists()
    });
    kill(runner);

    arm.slow_verify = false;
    for _ in 0..2 {
        arm.finish();
        assert!(
            arm.log()
                .contains("start again with a higher --eval-budget"),
            "{}",
            arm.log()
        );
        assert_eq!(arm.finished_legs(), [1]);
        assert_eq!(arm.evals_counted(), 2);
        assert_eq!(arm.status().unwrap()["incumbent_score"], 100_000.0);
    }
    arm.rules = vec!["--rc2", "--eval-budget", "3", "--change-rules"];
    arm.finish();
    assert_eq!(arm.starts(1), 1, "the worker is not paid for twice");
    assert_eq!(arm.result(), twin.result());
}

/// The limit of the above: the legs of a swarm are not saved before they are settled.
#[test]
fn a_swarm_leg_killed_during_verification_is_lost_and_leaves_the_old_best() {
    let mut arm = Arm::new("swarm-verify", &["--workers", "2"], 1);
    arm.slow_verify = true;
    let runner = arm.start();
    wait_until("the runner verifies a candidate", || {
        arm.root.join("dump/verifying").exists()
    });
    kill(runner);
    let status = arm.status().unwrap();
    assert_eq!(status["incumbent_score"], 100_000.0);
    assert_eq!(status["completed_legs"], serde_json::json!([]));
    arm.assert_best_matches_state();

    arm.slow_verify = false;
    arm.finish();
    let status = arm.status().unwrap();
    assert_eq!(status["completed_legs"][0]["leg"], 2, "leg 1 leaves a gap");
}

#[test]
fn a_round_that_cannot_start_as_before_closes_with_what_it_has() {
    let mut arm = Arm::new("rules", &["--fork", "2"], 2);
    arm.hold = Some((1, 30.0));
    let runner = arm.start();
    wait_until("branch 1 finishes", || arm.finished_legs() == [1]);
    kill(runner);

    // A sibling under other rules would not be comparable.
    arm.hold = None;
    arm.rules = vec!["--fork", "2", "--evals-per-leg", "1", "--change-rules"];
    arm.finish();
    assert!(
        arm.log()
            .contains("kept leg(s): 01 · running again: none · dropped: 02"),
        "{}",
        arm.log()
    );
    assert_eq!(arm.starts(2), 1);
    let status = arm.status().unwrap();
    let legs = status["completed_legs"].as_array().unwrap();
    assert_eq!(legs[0]["leg"], 1);
    assert_eq!(legs[0]["fork_round"], 1);
    assert_eq!(legs[1]["fork_round"], 2, "the next round is a new one");
}

#[test]
fn a_worker_that_outlives_the_runner_cannot_submit_to_the_next_one() {
    let mut arm = Arm::new("orphan", &["--fork", "2"], 2);
    arm.hold = Some((1, 1.5));
    let runner = arm.start();
    wait_until("branch 1 finishes", || arm.finished_legs() == [1]);
    kill(runner);
    // The next run is still going when the old worker wakes up and submits its score of 1.
    arm.hold = Some((1, 3.0));
    arm.finish();
    assert!(arm.root.join("dump/outlived").exists(), "{}", arm.log());
    let status = arm.status().unwrap();
    assert!(status["incumbent_score"].as_f64().unwrap() > 1_000.0);
}
