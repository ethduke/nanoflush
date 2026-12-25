#!/usr/bin/env python3
"""Run the same task under several builds of this repository and compare them.

Each arm is one commit of this repository plus a fixed list of flags. Every run gets a fresh
copy of the task, the same model and the same dollar budget. When a run ends, its final best is
re-read with the arm's own `eval --best` (a fresh evaluation, not the score the run recorded),
and the plot shows the median of those re-reads against the median spend, one line per arm.

    run_arms.py build  CONFIG              build one release binary per arm
    run_arms.py check  CONFIG              verify starter scores offline with each binary
    run_arms.py plan   CONFIG              list the runs still to do and their budgets
    run_arms.py run    CONFIG --max-spend USD [--parallel N] [--dry-run]
    run_arms.py score  CONFIG              re-read final bests again (no model calls)
    run_arms.py plot   CONFIG              write results.csv and comparison.png

`run` consumes quota or money. It refuses to start unless `--max-spend` covers
the planned budgets of the runs still to do, and `--dry-run` only prints the commands.
In-flight calls can overshoot and subscriptions may use different accounting.

Standard library only, except `plot`, which needs matplotlib.
"""
from __future__ import annotations

import argparse
import concurrent.futures
import csv
import hashlib
import json
import math
import os
import shlex
import shutil
import statistics
import subprocess
import sys
import tarfile
import tempfile
import time
import tomllib
from dataclasses import dataclass, replace
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
STATE_DIR_NAMES = (".nanoflush", ".nanoclimb")


@dataclass(frozen=True)
class Arm:
    name: str
    label: str
    commit: str
    flags: tuple[str, ...]
    patch: Path | None = None
    legs: int | None = None

    def patch_id(self):
        return hashlib.sha256(self.patch.read_bytes()).hexdigest() if self.patch else None


@dataclass(frozen=True)
class Tier:
    name: str
    workers: int
    budget_usd: float
    runs: int
    legs: int | None = None


@dataclass(frozen=True)
class Config:
    out: Path
    workspace: Path
    keep: tuple[str, ...]
    eval_cmd: str
    direction: str
    unit: str
    goal: str
    kit: str | None
    nc: str
    model: str
    extra: tuple[str, ...]
    final_reads: int
    arms: tuple[Arm, ...]
    tiers: tuple[Tier, ...]


def fail(message: str) -> "NoReturn":  # noqa: F821
    sys.exit(f"run_arms: {message}")


def load_config(path: Path) -> Config:
    raw = tomllib.loads(path.read_text())
    base = path.resolve().parent
    task, agent = raw["task"], raw["agent"]
    direction = task["direction"]
    if direction not in ("min", "max"):
        fail('task.direction must be "min" or "max"')
    kit = task.get("kit")
    arms = tuple(
        Arm(
            name=arm["name"],
            label=arm.get("label", arm["name"]),
            commit=arm["commit"],
            flags=tuple(arm.get("flags", [])),
            patch=(base / arm["patch"]).resolve() if "patch" in arm else None,
            legs=arm.get("legs"),
        )
        for arm in raw["arm"]
    )
    for arm in arms:
        if any("{kit}" in flag for flag in arm.flags) and not kit:
            fail(f'arm "{arm.name}" uses {{kit}} but task.kit is not set')
        if arm.legs is not None and (type(arm.legs) is not int or arm.legs < 1):
            fail(f"invalid legs for {arm.name}")
    names = [arm.name for arm in arms]
    if len(set(names)) != len(names):
        fail("arm names must be unique")
    tiers = tuple(
        Tier(tier["name"], int(tier["workers"]), float(tier["budget_usd"]), int(tier["runs"]), tier.get("legs"))
        for tier in raw["tier"]
    )
    if len({t.name for t in tiers}) != len(tiers):
        fail("tier names must be unique")
    if int(raw.get("score", {}).get("final_reads", 3)) < 1:
        fail("score.final_reads must be positive")
    for t in tiers:
        if t.legs is not None and (type(t.legs) is not int or t.legs < 1):
            fail(f"invalid legs for {t.name}")
        if t.workers < 1 or t.runs < 0 or not math.isfinite(t.budget_usd) or t.budget_usd <= 0:
            fail(f"invalid workers, runs or budget for {t.name}")
    nc = agent.get("nc", "nanocode")
    if "/" in nc:
        nc = str((base / nc).resolve())
    return Config(
        out=(base / raw.get("out", "out")).resolve(),
        workspace=(base / task["workspace"]).resolve(),
        keep=tuple(task["keep"]),
        eval_cmd=task["eval"],
        direction=direction,
        unit=task.get("unit", "score"),
        goal=task["goal"],
        kit=str((base / kit).resolve()) if kit else None,
        nc=nc,
        model=agent["model"],
        extra=tuple(agent.get("extra_flags", [])),
        final_reads=int(raw.get("score", {}).get("final_reads", 3)),
        arms=arms,
        tiers=tiers,
    )


# --------------------------------------------------------------------------- build


def git(*args: str) -> str:
    return subprocess.run(
        ["git", "-C", str(REPO), *args], check=True, capture_output=True, text=True
    ).stdout.strip()


def arm_binary(cfg: Config, arm: Arm) -> Path:
    marker = cfg.out / "build" / arm.name / "binary.json"
    if not marker.exists():
        fail(f'arm "{arm.name}" is not built; run `build` first')
    data = json.loads(marker.read_text())
    binary = Path(data["binary"])
    if data["commit"] != git("rev-parse", "--verify", f"{arm.commit}^{{commit}}") or not binary.is_file() or data.get("patch_sha256") != arm.patch_id():
        fail(f'arm "{arm.name}" build is stale or missing; run `build` first')
    return binary


def cmd_build(cfg: Config, _args: argparse.Namespace) -> None:
    for arm in cfg.arms:
        commit = git("rev-parse", "--verify", f"{arm.commit}^{{commit}}")
        build_dir = cfg.out / "build" / arm.name
        marker = build_dir / "binary.json"
        data = json.loads(marker.read_text()) if marker.exists() else {}
        if data.get("commit") == commit and Path(data["binary"]).is_file() and data.get("patch_sha256") == arm.patch_id():
            print(f"{arm.name}: already built at {commit[:7]}")
            continue
        src = build_dir / "src"
        shutil.rmtree(build_dir, ignore_errors=True)
        src.mkdir(parents=True)
        # An exported copy of the commit: the working tree and its branches are left alone.
        archive = build_dir / "src.tar"
        with archive.open("wb") as handle:
            subprocess.run(
                ["git", "-C", str(REPO), "archive", "--format=tar", commit],
                check=True,
                stdout=handle,
            )
        with tarfile.open(archive) as tar:
            tar.extractall(src, filter="data")
        archive.unlink()
        patch_id = arm.patch_id()
        if arm.patch:
            subprocess.run(["patch", "-p1", "-i", str(arm.patch)], cwd=src, check=True)

        print(f"{arm.name}: building {commit[:7]} ...", flush=True)
        subprocess.run(["cargo", "build", "--release", "--locked"], cwd=src, check=True)
        meta = json.loads(
            subprocess.run(
                ["cargo", "metadata", "--no-deps", "--format-version", "1"],
                cwd=src,
                check=True,
                capture_output=True,
                text=True,
            ).stdout
        )
        bins = [
            target["name"]
            for package in meta["packages"]
            for target in package["targets"]
            if "bin" in target["kind"]
        ]
        # The crate also ships the worker's evaluation shim; the runner is the other binary.
        main = [name for name in bins if not name.endswith("-eval")]
        if len(main) != 1:
            fail(f'arm "{arm.name}": expected one runner binary, found {bins}')
        binary = src / "target" / "release" / main[0]
        marker.write_text(json.dumps({"commit": commit, "binary": str(binary), "patch_sha256": patch_id}, indent=2))
        print(f"{arm.name}: {binary}")


# --------------------------------------------------------------------------- runs


@dataclass(frozen=True)
class Run:
    arm: Arm
    tier: Tier
    rep: int

    @property
    def legs(self) -> int | None:
        """Session limit: the arm's own, if arms split the same work into sessions differently."""
        return self.arm.legs if self.arm.legs is not None else self.tier.legs

    def directory(self, cfg: Config) -> Path:
        return cfg.out / "runs" / self.arm.name / self.tier.name / f"{self.rep:02d}"

    def tag(self) -> str:
        return f"{self.arm.name}/{self.tier.name}/{self.rep:02d}"


def all_runs(cfg: Config) -> list[Run]:
    # Rotate the first arm to balance time-of-day and ordering effects over repetitions.
    return [
        Run(cfg.arms[(rep - 1 + i) % len(cfg.arms)], tier, rep)
        for tier in cfg.tiers
        for rep in range(1, tier.runs + 1)
        for i in range(len(cfg.arms))
    ]


def run_command(cfg: Config, run: Run, binary: Path, workspace: Path) -> list[str]:
    command = [str(binary), "--cd", str(workspace), "--nc", cfg.nc, "--model", cfg.model]
    for keep in cfg.keep:
        command += ["--keep", keep]
    command += ["--eval", cfg.eval_cmd, f"--{cfg.direction}", "--unit", cfg.unit]
    command += ["--budget-usd", f"{run.tier.budget_usd:g}", "--workers", str(run.tier.workers)]
    if run.legs is not None:
        command += ["--legs", str(run.legs)]
    command += ["--yes", *cfg.extra]
    command += [flag.replace("{kit}", cfg.kit or "") for flag in run.arm.flags]
    command.append(cfg.goal)
    return command


def saved_result(cfg: Config, run: Run) -> dict | None:
    path = run.directory(cfg) / "result.json"
    if not path.exists():
        return None
    row = json.loads(path.read_text())
    if row["exit_code"] != 0 or not row["legs"] or not row["spent_usd"] > 0:
        return None
    expected = {
        "patch_sha256": run.arm.patch_id(),
        "commit": git("rev-parse", "--verify", f"{run.arm.commit}^{{commit}}"),
        "model": cfg.model, "extra_flags": list(cfg.extra), "flags": list(run.arm.flags),
        "workers": run.tier.workers, "budget_usd": run.tier.budget_usd,
    }
    if run.legs is not None:
        expected["leg_limit"] = run.legs
    for key, value in expected.items():
        if row.get(key) != value:
            fail(f"{run.tag()}: saved {key} differs or is missing; use a separate output folder")
    return row


def pending_runs(cfg: Config) -> tuple[list[Run], list[Run]]:
    """Runs not started yet, and runs that were started but never finished."""
    todo, broken = [], []
    for run in all_runs(cfg):
        directory = run.directory(cfg)
        if saved_result(cfg, run):
            continue
        (broken if directory.exists() else todo).append(run)
    return todo, broken


def cmd_plan(cfg: Config, _args: argparse.Namespace) -> None:
    todo, broken = pending_runs(cfg)
    total = len(all_runs(cfg))
    print(f"{total - len(todo) - len(broken)} of {total} runs finished")
    for tier in cfg.tiers:
        count = sum(1 for run in todo if run.tier == tier)
        if count:
            print(
                f"  {tier.name}: {count} runs to do x ${tier.budget_usd:g} "
                f"= ${count * tier.budget_usd:,.2f}"
            )
    print(f"planned model budget: ${sum(r.tier.budget_usd for r in todo):,.2f} (not a billing limit)")
    for run in broken:
        print(f"  unfinished, skipped: {run.tag()} (delete {run.directory(cfg)} to redo it)")


def read_status(binary: Path, workspace: Path) -> dict:
    out = subprocess.run(
        [str(binary), "status", "--cd", str(workspace)], check=True, capture_output=True, text=True
    )
    return json.loads(out.stdout)


def final_reads(cfg: Config, binary: Path, workspace: Path) -> list[float]:
    reads = []
    for _ in range(cfg.final_reads):
        out = subprocess.run(
            [str(binary), "eval", "--best", "--cd", str(workspace)],
            check=True,
            capture_output=True,
            text=True,
        )
        reads.append(float(json.loads(out.stdout)["score"]))
    return reads


def cmd_check(cfg: Config, _args: argparse.Namespace) -> None:
    if cfg.kit and not Path(cfg.kit).is_dir():
        fail(f"missing kit: {cfg.kit}")
    for arm in cfg.arms:
        binary = arm_binary(cfg, arm)
        with tempfile.TemporaryDirectory() as temp:
            workspace = Path(temp) / "ws"
            shutil.copytree(cfg.workspace, workspace, ignore=shutil.ignore_patterns(*STATE_DIR_NAMES))
            # Never invoke the configured model, even if setup tries to infer a plan.
            command = [str(binary), "init", "--cd", str(workspace), "--nc", "/usr/bin/false"]
            for keep in cfg.keep:
                command += ["--keep", keep]
            command += ["--eval", cfg.eval_cmd, f"--{cfg.direction}", "--unit", cfg.unit, cfg.goal]
            subprocess.run(command, check=True, stdout=subprocess.DEVNULL)
            status = read_status(binary, workspace)
            reads = final_reads(cfg, binary, workspace)
            print(f"{arm.name}: starter {status['baseline_score']:g}, best reads {reads}", flush=True)


def write_result(cfg: Config, run: Run, binary: Path, exit_code: int, elapsed: float) -> dict:
    directory = run.directory(cfg)
    workspace = directory / "ws"
    status = read_status(binary, workspace)
    if exit_code or not status["completed_legs"] or not float(status["total_spent_usd"]) > 0:
        raise ValueError("failed run, no completed legs or no model spend")
    state = next(workspace / name for name in STATE_DIR_NAMES if (workspace / name).is_dir())
    history = state / "history.jsonl"
    events = [json.loads(line) for line in history.read_text().splitlines()] if history.exists() else []
    checks = [e["verifier"] for e in events if e.get("verifier")]
    reads = final_reads(cfg, binary, workspace)
    result = {
        "arm": run.arm.name,
        "tier": run.tier.name,
        "rep": run.rep,
        "workers": run.tier.workers,
        "budget_usd": run.tier.budget_usd,
        "commit": json.loads((cfg.out / "build" / run.arm.name / "binary.json").read_text())["commit"],
        "flags": list(run.arm.flags),
        "patch_sha256": run.arm.patch_id(),
        "model": cfg.model,
        "extra_flags": list(cfg.extra),
        "elapsed_seconds": elapsed,
        "merge_legs": sum(bool(leg.get("merge_parent")) for leg in status["completed_legs"]),
        "verifier_decisions": len(checks),
        "verifier_kills": sum(c["verdict"] == "kill" for c in checks),
        "verifier_errors": sum(bool(c.get("error")) for c in checks),
        "verifier_usd": sum(float(c["cost_usd"]) for c in checks),
        "exit_code": exit_code,
        "spent_usd": float(status["total_spent_usd"]),
        "legs": len(status["completed_legs"]),
        "leg_limit": run.legs,
        "evals_used": status.get("evals_used"),
        "baseline_score": status.get("baseline_score"),
        "recorded_score": status["incumbent_score"],
        "final_reads": reads,
        "final_score": statistics.median(reads),
    }
    (directory / "result.json").write_text(json.dumps(result, indent=2))
    return result


def execute(cfg: Config, run: Run) -> str:
    binary = arm_binary(cfg, run.arm)
    directory = run.directory(cfg)
    workspace = directory / "ws"
    directory.mkdir(parents=True)
    shutil.copytree(
        cfg.workspace, workspace, symlinks=True, ignore=shutil.ignore_patterns(*STATE_DIR_NAMES)
    )
    command = run_command(cfg, run, binary, workspace)
    (directory / "command.txt").write_text(shlex.join(command) + "\n")
    with (directory / "run.log").open("wb") as log:
        start = time.monotonic()
        code = subprocess.run(command, stdout=log, stderr=subprocess.STDOUT).returncode
    elapsed = time.monotonic() - start
    if code:
        fail(f"{run.tag()}: exit {code}, see {directory / 'run.log'}")
    try:
        result = write_result(cfg, run, binary, code, elapsed)
    except (subprocess.CalledProcessError, KeyError, ValueError) as err:
        fail(f"{run.tag()}: no result ({err}); see {directory / 'run.log'}")
    return (
        f"{run.tag()}: exit {code}, final {result['final_score']:g} {cfg.unit}, "
        f"${result['spent_usd']:.4f} estimated model use, {result['legs']} legs"
    )


def cmd_run(cfg: Config, args: argparse.Namespace) -> None:
    if not cfg.workspace.is_dir():
        fail(f"task.workspace {cfg.workspace} is not a directory")
    todo, broken = pending_runs(cfg)
    for run in broken:
        print(f"unfinished, skipped: {run.tag()} (delete {run.directory(cfg)} to redo it)")
    if not todo:
        print("nothing to run")
        return
    if getattr(args, "rep", None) is not None:
        todo = [run for run in todo if run.rep == args.rep]
        if not todo:
            fail("no pending trials for this repetition")
    if args.dry_run:
        for run in todo:
            binary = arm_binary(cfg, run.arm)
            print(shlex.join(run_command(cfg, run, binary, run.directory(cfg) / "ws")))
        return
    ceiling = sum(run.tier.budget_usd for run in todo)
    if args.max_spend is None or not math.isfinite(args.max_spend) or args.max_spend < ceiling:
        fail(
            f"{len(todo)} runs have a planned budget of ${ceiling:,.2f}; "
            f"pass --max-spend {ceiling:g} (or more) to start them"
        )
    for arm in cfg.arms:
        arm_binary(cfg, arm)
    if not shutil.which(cfg.nc):
        fail(f"{cfg.nc} not found on PATH")
    print(f"starting {len(todo)} runs, planned budget ${ceiling:,.2f}", flush=True)
    if args.parallel == 1:
        for run in todo:
            print(execute(cfg, run), flush=True)
        return
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.parallel) as pool:
        for line in pool.map(lambda run: execute(cfg, run), todo):
            print(line, flush=True)


def cmd_score(cfg: Config, _args: argparse.Namespace) -> None:
    for run in all_runs(cfg):
        directory = run.directory(cfg)
        if not (directory / "ws").is_dir():
            continue
        prior = saved_result(cfg, run)
        if not prior:
            continue
        result = write_result(cfg, run, arm_binary(cfg, run.arm), 0, prior.get("elapsed_seconds"))
        print(f"{run.tag()}: final {result['final_score']:g} from reads {result['final_reads']}")


# --------------------------------------------------------------------------- plot


def collect(cfg: Config) -> list[dict]:
    rows = []
    for run in all_runs(cfg):
        row = saved_result(cfg, run)
        if row:
            rows.append(row)
    return rows


def summarise(cfg: Config, rows: list[dict]) -> list[dict]:
    summary = []
    for arm in cfg.arms:
        for tier in cfg.tiers:
            group = [row for row in rows if row["arm"] == arm.name and row["tier"] == tier.name]
            if not group:
                continue
            scores = [row["final_score"] for row in group]
            summary.append(
                {
                    "arm": arm.name,
                    "label": arm.label,
                    "tier": tier.name,
                    "runs": len(group),
                    "median_score": statistics.median(scores),
                    "best_score": (min if cfg.direction == "min" else max)(scores),
                    "median_spent_usd": statistics.median(row["spent_usd"] for row in group),
                }
            )
    return summary


# Three categorical slots that stay apart for colour-blind readers; a fourth arm and beyond are
# told apart by marker shape as well.
SERIES_COLORS = ["#257de0", "#f47230", "#00b894", "#f2a600", "#ee7fac", "#008a17"]
SERIES_MARKERS = ["o", "s", "^", "D", "v", "P"]
TEXT, MUTED, GRID = "#191919", "#666666", "#e4e4e4"


def cmd_plot(cfg: Config, _args: argparse.Namespace) -> None:
    rows = collect(cfg)
    if not rows:
        fail("no finished runs to plot")
    with (cfg.out / "results.csv").open("w", newline="") as handle:
        fields = [
            "arm", "tier", "rep", "workers", "budget_usd", "spent_usd", "legs", "evals_used",
            "baseline_score", "recorded_score", "final_score", "exit_code", "commit",
            "model", "elapsed_seconds", "merge_legs", "verifier_decisions", "verifier_kills",
            "verifier_errors", "verifier_usd",
        ]
        writer = csv.DictWriter(handle, fieldnames=fields, extrasaction="ignore")
        writer.writeheader()
        writer.writerows(rows)
    summary = summarise(cfg, rows)
    for line in summary:
        print(
            f"{line['label']:<28} {line['tier']:<10} n={line['runs']:<3} "
            f"median {line['median_score']:g} {cfg.unit}, best {line['best_score']:g}, "
            f"median spend ${line['median_spent_usd']:.2f}"
        )

    import matplotlib

    matplotlib.use("Agg")
    import matplotlib.pyplot as plt
    from matplotlib.ticker import FuncFormatter, NullFormatter

    fig, ax = plt.subplots(figsize=(10, 5.6), dpi=160)
    for index, arm in enumerate(cfg.arms):
        color = SERIES_COLORS[index % len(SERIES_COLORS)]
        marker = SERIES_MARKERS[index % len(SERIES_MARKERS)]
        mine = [row for row in rows if row["arm"] == arm.name]
        ax.scatter(
            [row["spent_usd"] for row in mine],
            [row["final_score"] for row in mine],
            s=14, color=color, alpha=0.3, linewidths=0, zorder=2,
        )
        points = sorted(
            (line for line in summary if line["arm"] == arm.name),
            key=lambda line: line["median_spent_usd"],
        )
        ax.plot(
            [p["median_spent_usd"] for p in points],
            [p["median_score"] for p in points],
            color=color, linewidth=2, marker=marker, markersize=8,
            markeredgecolor="white", markeredgewidth=1.5, label=arm.label, zorder=3,
        )
    ax.set_xscale("log")
    ax.set_xticks(sorted({statistics.median(r["spent_usd"] for r in rows if r["tier"] == tier)
                          for tier in {r["tier"] for r in rows}}))
    ax.xaxis.set_major_formatter(FuncFormatter(lambda value, _pos: f"${value:.3g}"))
    ax.xaxis.set_minor_formatter(NullFormatter())
    better = "lower" if cfg.direction == "min" else "higher"
    ax.set_xlabel("Runner-estimated model spend per run (USD, log scale)", color=MUTED)
    ax.set_ylabel(f"Median final {cfg.unit} ({better} is better)", color=MUTED)
    ax.set_title(
        f"Final {cfg.unit} against spend, by build",
        loc="left", fontsize=13, color=TEXT, pad=26,
    )
    ax.text(
        0, 1.03,
        f"{cfg.model} · each point is the median of that tier's runs, faint dots are single runs · "
        f"final best re-read {cfg.final_reads}x",
        transform=ax.transAxes, fontsize=8, color=MUTED,
    )
    ax.grid(True, which="major", color=GRID, linewidth=0.8)
    ax.set_axisbelow(True)
    for side in ("top", "right"):
        ax.spines[side].set_visible(False)
    for side in ("left", "bottom"):
        ax.spines[side].set_color(GRID)
    ax.tick_params(colors=MUTED, labelsize=9)
    ax.legend(frameon=False, fontsize=9, loc="best", labelcolor=TEXT)
    fig.tight_layout()
    target = cfg.out / "comparison.png"
    fig.savefig(target)
    print(f"wrote {cfg.out / 'results.csv'} and {target}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)
    for name, handler in [
        ("build", cmd_build), ("check", cmd_check), ("plan", cmd_plan), ("run", cmd_run),
        ("score", cmd_score), ("plot", cmd_plot),
    ]:
        command = sub.add_parser(name)
        command.add_argument("config", type=Path)
        if name in ("plan", "run"):
            command.add_argument("--tier", help="select one budget tier")
        command.set_defaults(handler=handler)
        if name == "run":
            command.add_argument("--max-spend", type=float, metavar="USD")
            command.add_argument("--rep", type=int, help="run only the given repetition")
            command.add_argument("--parallel", type=int, default=1, metavar="N")
            command.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()
    cfg = load_config(args.config)
    if getattr(args, "tier", None):
        cfg = replace(cfg, tiers=tuple(t for t in cfg.tiers if t.name == args.tier))
        if not cfg.tiers:
            fail(f"unknown tier: {args.tier}")
    cfg.out.mkdir(parents=True, exist_ok=True)
    os.environ.setdefault("CARGO_TERM_COLOR", "never")
    args.handler(cfg, args)


if __name__ == "__main__":
    main()
