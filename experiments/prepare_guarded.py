"""Build advisory-critic overlays for pinned NanoClimb and nanoflush RC0."""
import difflib
import shutil
import guard_vliw
import prepare_vliw
from pathlib import Path
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
PATCHES = HERE / "out/guarded-patches"
LATEST = HERE / "results/critic/advisory.patch"


def source(rev, path):
    return subprocess.check_output(["git", "show", f"{rev}:src/{path}.rs"], cwd=HERE, text=True)


def edit(text, before, after):
    if text.count(before) != 1:
        raise ValueError(f"Expected a unique match for {before!r}")
    return text.replace(before, after)


def write_patch(rev, name, sources):
    lines = []
    for module, body in sources.items():
        new = rev == "bd6ecb1" and module == "verifier"
        original = "" if new else source(rev, module)
        file = f"src/{module}.rs"
        lines.extend(difflib.unified_diff(original.splitlines(True), body.splitlines(True),
                                        "/dev/null" if new else f"a/{file}", f"b/{file}"))
    PATCHES.mkdir(parents=True, exist_ok=True)
    (PATCHES / (name + ".patch")).write_text("".join(lines))


def prepare_task():
    prepare_vliw.main()  # verify every input against the pinned public revision
    starter = HERE / "out/vliw-task"
    expected = guard_vliw.manifest(starter)
    guard_vliw.check(starter, expected)
    evaluator = ("PINNED = " + repr(expected) + "\n"
                 + (HERE / "guard_vliw.py").read_text() + "\n"
                 + (HERE / "eval_vliw.py").read_text())
    dest = HERE / "out/vliw-guarded-task"
    if dest.exists():
        if (dest / "eval_vliw.py").read_text() != evaluator:
            raise SystemExit("Guarded evaluator has changed. Use a new task directory.")
        for f in starter.rglob("*"):
            if f.is_file() and f.name != "eval_vliw.py" and (dest / f.relative_to(starter)).read_bytes() != f.read_bytes():
                raise SystemExit(f"Staged starter differs at {f.name}")
    else:
        shutil.copytree(starter, dest)
        (dest / "eval_vliw.py").write_text(evaluator)


def prepare():
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp) / "src"
        root.mkdir()
        for module in ("runner", "cli", "verifier"):
            (root / f"{module}.rs").write_text(source("e3c26ca", module))
        subprocess.run(["patch", "-p1", "-i", str(LATEST)], cwd=tmp, check=True)
        verifier = (root / "verifier.rs").read_text()

    old = source("fac7552", "runner")
    old = edit(old, "run_verifier(&VerifierRequest {", """run_verifier(&VerifierRequest {
            meter: &opts.eval_meter,
            base: &opts.state_dir.join("base"),
            rules_cmd: opts.rules_cmd,""")
    write_patch("fac7552", "before-review", {"runner": old, "verifier": verifier})

    # Upstream lacks the optional evaluation cap and worker stop flag. All
    # three builds run with uncapped host evaluations in this experiment.
    verifier = edit(verifier, "EvalMeter, PairedRead", "PairedRead")
    verifier = edit(verifier, "    pub(crate) meter: &'a EvalMeter,\n", "")
    verifier = edit(verifier, "        stop_flag: None,\n", "")
    verifier = edit(verifier, '''        if !req.meter.take_free(1) {
            evidence.detail.push_str("No free evaluation budget.");
            break;
        }
''', "")
    paired = source("e3c26ca", "eval")
    paired = paired[paired.index("/// One back-to-back read"):paired.index("fn run_eval_command(")]
    runner = source("bd6ecb1", "runner")
    runner = edit(runner, "assert!(opts.workers >= 1);", "assert_eq!(opts.workers, 1);")
    runner = edit(runner, "let executed = match leg_res {", "let mut executed = match leg_res {")
    anchor = "    guard.state.total_spent_usd = guard\n        .state\n        .total_spent_usd\n        .saturating_add(executed.total_leg_spent);"
    runner = edit(runner, anchor, "    review_winner(opts, plan, assignment, &mut executed)?;\n" + anchor)
    runner = edit(runner, "fn append_history_record(state_dir: &Path, record: &LegRecord)",
                  "fn append_history_record(state_dir: &Path, record: &impl Serialize)")
    runner += "\n" + (HERE / "upstream_review.rs").read_text()
    write_patch("bd6ecb1", "nanoclimb", {
        "lib": source("bd6ecb1", "lib") + "\npub(crate) mod verifier;\n",
        "plan": source("e3c26ca", "plan"),  # adds Direction::gain_percent only
        "eval": source("bd6ecb1", "eval") + "\n" + paired,
        "verifier": verifier, "runner": runner,
    })


if __name__ == "__main__":
    prepare()
    prepare_task()
