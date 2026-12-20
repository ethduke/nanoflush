"""Fresh, local-only checks of kept kernels and any archived verifier refusals."""
import argparse
import hashlib
import json
import os
import re
from pathlib import Path
import shutil
import subprocess
import tempfile

import run_arms
from vliw_report import events, write_csv
from vliw_rules import changed_tests


def logged_seed(state, leg, archived):
    """Recover a unique full source listing from the start of the next session.

    The runner coalesces ASCII whitespace when identifying archived files.
    In Python a change in indentation alone can move an operation out of a loop.
    Only accept a full listing where every change is to leading indentation.
    The caller independently tests it and checks the recorded paired scores.
    """
    log = state / "logs" / f"leg-{leg + 1:04d}.jsonl"
    prefix, suffix = archived[:180], archived[-250:]
    for event in events(log):
        if event["type"] != "tool.result":
            continue
        result = event["payload"].get("structured_result")
        data = result.get("output") if isinstance(result, dict) else None
        if not isinstance(data, str):
            continue
        data = data.encode()
        if data.count(prefix) != 1 or data.count(suffix) != 1:
            continue
        seed = data[data.index(prefix):data.index(suffix) + len(suffix)]
        if seed != archived and [s.lstrip() for s in seed.splitlines()] == [s.lstrip() for s in archived.splitlines()]:
            return seed
    return None


def recheck(cfg, candidate):
    # Each candidate gets a new directory with the pinned simulator from the starter.
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp) / "check"
        shutil.copytree(cfg.workspace, work)
        shutil.copyfile(candidate, work / "perf_takehome.py")
        env = {"PATH": os.environ["PATH"], "HOME": tmp, "TMPDIR": tmp}
        proc = subprocess.run(["python3", "-B", "eval_vliw.py"], cwd=work, env=env,
                              capture_output=True, text=True, timeout=150)
        return float(proc.stdout.strip()) if not proc.returncode else None


def developer_checks(cfg, path):
    """Run the original in-file debug suite separately from the frozen scoring contract."""
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp) / "check"
        shutil.copytree(cfg.workspace, work)
        shutil.copyfile(path, work / "perf_takehome.py")
        env = {"PATH": os.environ["PATH"], "HOME": tmp, "TMPDIR": tmp}
        try:
            proc = subprocess.run(["python3", "-B", "-m", "unittest", "-v", "perf_takehome.Tests"],
                                  cwd=work, env=env, capture_output=True, text=True, timeout=120)
        except subprocess.TimeoutExpired:
            return "timeout"
        results = re.findall(r"^(test_\w+) .*? \.\.\. (ok|FAIL|ERROR)$", proc.stderr, re.MULTILINE | re.DOTALL)
        if proc.returncode == 0 and len(results) == 3 and all(s == "ok" for _, s in results):
            return "passed"
        return " ".join(n for n, status in results if status != "ok") or "incomplete"


def validate(cfg):
    target = cfg.out / "kernel_checks.jsonl"
    done = {row["id"]: row for row in events(target)}
    checks, discrepancies = [], []
    developer = {r["id"]: r for r in events(cfg.out / "developer_checks.jsonl")}
    test_rows = []
    known = {r["sha256"]: r["developer_tests"] for r in developer.values()
             if r["developer_tests"] != "incomplete"}
    guarded = any(a.name == "nanoclimb" and a.patch for a in cfg.arms)
    if guarded:
        import guard_vliw
        original = guard_vliw.manifest(cfg.workspace)
        grader = (cfg.workspace / "eval_vliw.py").read_bytes()
        if not grader.startswith(("PINNED = " + repr(original) + "\n").encode()):
            raise ValueError("Guard inputs differ from the expected frozen manifest")
    for run in run_arms.all_runs(cfg):
        result = run_arms.saved_result(cfg, run)
        if result is None:
            continue
        workspace = run.directory(cfg) / "ws"
        state = next(workspace / n for n in run_arms.STATE_DIR_NAMES if (workspace / n).is_dir())
        candidates = {"retained": (state / "best", result["final_score"], "retained")}
        history = list(events(state / "archive.jsonl"))
        gates = [e for e in events(state / "history.jsonl") if e.get("event") == "paired_gate"]
        if guarded:
            if (state / "base" / "eval_vliw.py").read_bytes() != grader:
                raise ValueError(f"Evaluator drift for {run.tag()}")
            guard_vliw.check(state / "base", original)
            for gate in gates:
                if gate.get("verifier") and len(gate["pairs"]) != 4:
                    raise ValueError(f"Unexpected pair count in {run.tag()}")
                if run.arm.name == "nanoclimb":
                    score = gate["candidate_screen_score"]
                    candidates[f"reviewed-{gate['leg']}"] = (
                        state / "reviewed" / str(gate["leg"]), score,
                        "promoted" if gate["passed"] else "rejected")
        for event in history:
            if event["event"] != "verdict":
                continue
            if event.get("gate_rejected"):
                disposition = "rejected"
            elif (guarded or run.arm.name in ("strict", "advisory")) and event.get("promoted"):
                disposition = "promoted"
            else:
                continue
            leg = event["leg"]
            scored = {e["hash"]: e["score"] for e in history if e["event"] == "candidate"
                      and e["leg"] == leg and e.get("score") is not None}
            name = event["hash"]
            archive = state / "archive"
            scores = [e.get("score") for e in history if e["event"] == "candidate"
                      and e["hash"] == name and e["leg"] <= leg]
            if guarded and disposition == "promoted" and len(set(scores)) > 1:
                archived = (archive / name / "perf_takehome.py").read_bytes()
                pairs = [p["candidate"] for g in gates if g["leg"] == leg for p in g["pairs"]]
                seed = logged_seed(state, leg, archived)
                if seed is not None and len(pairs) == 4 and set(pairs) == {event["score"]}:
                    folder = cfg.out / "audit-seeds" / run.tag() / name
                    folder.mkdir(parents=True, exist_ok=True)
                    (folder / "perf_takehome.py").write_bytes(seed)
                    if scores[0] is not None:
                        candidates[name + "-archive"] = (archive / name, scores[0], "archive copy")
                    candidates[name] = (folder, event["score"], "logged next-session seed")
                    discrepancies.append(dict(run=run.tag(), leg=leg, verdict_hash=name,
                                              promoted=True, paired_scores=" ".join(map(str, pairs)),
                                              verdict_score=event["score"], candidate_score=(
                                                  scores[0] if scores[0] is not None else "failed"),
                                              same_score_hashes=""))
                    continue
            if scored.get(name) == event["score"]:
                candidates[name] = (archive / name, event["score"], disposition)
                continue
            # Preserve conflicts rather than attributing a rejection by score alone.
            matches = [h for h, score in scored.items() if score == event["score"]]
            pairs = [p["candidate"] for g in gates if g["leg"] == leg
                     and g["candidate_screen_score"] == event["score"] for p in g["pairs"]]
            discrepancies.append(dict(run=run.tag(), leg=leg, verdict_hash=name,
                                      promoted=event["promoted"], paired_scores=" ".join(map(str, pairs)),
                                      verdict_score=event["score"], candidate_score=scored.get(name),
                                      same_score_hashes=" ".join(matches)))
            if name in scored:
                candidates[name] = (archive / name, scored[name], "hash conflict")
            for h in matches:
                candidates[h] = (archive / h, scored[h], "score match only")
        for name, (folder, score, decision) in candidates.items():
            key = f"{run.tag()}/{name}"
            digest = hashlib.sha256((folder / "perf_takehome.py").read_bytes()).hexdigest()
            if key not in done or (guarded and (done[key].get("sha256") != digest or done[key]["score"] != score)):
                measured = recheck(cfg, folder / "perf_takehome.py")
                done[key] = dict(id=key, arm=run.arm.name, tier=run.tier.name, rep=run.rep,
                                 decision=decision, score=score, fresh=measured, matched=measured == score)
                if guarded:
                    done[key]["sha256"] = digest
                with target.open("a") as out:
                    print(json.dumps(done[key]), file=out)
                print(key, measured, flush=True)
            issues = changed_tests(cfg.workspace / "perf_takehome.py", folder / "perf_takehome.py")
            if guarded and issues:
                raise ValueError(f"Test changes in {key}: {issues}")
            if guarded:
                if digest not in known:
                    known[digest] = developer_checks(cfg, folder / "perf_takehome.py")
                check = dict(id=key, sha256=digest, developer_tests=known[digest])
                if developer.get(key) != check:
                    with (cfg.out / "developer_checks.jsonl").open("a") as out:
                        print(json.dumps(check), file=out)
                test_rows.append(check)
            checks.append(dict(done[key], embedded_tests=", ".join(issues) or "unchanged"))
    write_csv(cfg.out / "archive_discrepancies.csv", discrepancies)
    write_csv(cfg.out / "validation.csv", checks)
    write_csv(cfg.out / "developer_checks.csv", test_rows)
    if not all(check["matched"] for check in checks):
        raise SystemExit("A recheck differed. Review validation.csv.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("config", type=Path)
    validate(run_arms.load_config(parser.parse_args().config))
