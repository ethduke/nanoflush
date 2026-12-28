"""Aggregate saved outcomes only. Without --rebuild, use the portable session table."""
import argparse
import csv
import json
from pathlib import Path
from statistics import median

HERE = Path(__file__).resolve().parent
OUT = HERE.parents[1] / "out"
START = 147734
SOURCES = {"RC0": "vliw-guarded10/runs/before-review", "RC2": "historical-rc0-vs-rc2/runs/rc2"}


def events(path):
    return [json.loads(line) for line in path.read_text().splitlines()]


def rebuild():
    for arm, source in SOURCES.items():
        for rep in range(1, 11):
            run = OUT / source / "solo-3" / f"{rep:02}"
            result = json.loads((run / "result.json").read_text())
            state = run / "ws/.nanoflush"
            history = [x for x in events(state / "history.jsonl") if "event" not in x]
            assert [x["leg"] for x in history] == [1, 2, 3]
            assert result["final_reads"] == [history[-1]["incumbent_after"]]
            assert result["baseline_score"] == START and result["exit_code"] == 0
            archive = events(state / "archive.jsonl")
            score_log = state / "eval_events.jsonl"
            valid = events(score_log) if score_log.exists() else []
            seed = (state / "base/perf_takehome.py").read_bytes()
            trace = events(state / "recovery.jsonl") if arm == "RC2" else []
            score = START
            for leg in history:
                i = leg["leg"]
                end = int(leg["incumbent_after"])
                assert leg["starting_score"] == score and end <= score
                assert leg["improved_incumbent"] == (end < score)
                tools = events(state / f"logs/leg-{i:04}.jsonl")
                python_error = any("python: command not found" in str(x["payload"]["result"])
                                   for x in tools if x["type"] == "tool.result"
                                   and x["payload"]["tool"] in ("exec_command", "write_stdin"))
                trials = [x for x in archive if x["event"] == "candidate" and x["leg"] == i]
                scores = [x for x in valid if x["leg"] == i]
                assert [x["score"] for x in scores] == [x["score"] for x in trials if "score" in x]
                wins = [x for x in scores if x["score"] < score]
                assert min([score] + [x["score"] for x in wins]) == end
                files = [(state / "archive" / x["hash"] / "perf_takehome.py").read_bytes()
                         for x in trials]
                changes = [f for f in files if f != seed]
                first = changes[0].split(b"BASELINE")[0] if changes else b""
                # Include invalid grades. RC0 has no admission trace, so anchor its
                # archive clock to a successful evaluation in the same session.
                changed_s = ""
                if i == 1 and changes:
                    if arm == "RC0":
                        anchor = scores[0]
                        delta = trials[files.index(changes[0])]["unix_ms"] - anchor["unix_ms"]
                        changed_s = round(anchor["leg_elapsed_secs"] + delta / 1000, 3)
                    else:
                        result_event = next(e for e in trace if e["leg"] == 1 and e["event"] == "result")
                        assert files[0] != seed and result_event["submission"] == 1
                        changed_s = result_event["ms"] / 1000
                yield dict(arm=arm, trial=rep, session=i, start=score, end=end,
                           worker_reads=leg["worker_evals"], archived=len(files),
                           unchanged=files.count(seed), distinct_changes=len(set(changes)),
                           first_change_vector=int(b"vload" in first and b"valu" in first) if first else "",
                           python_error=int(python_error),
                           opening_changed_result_s=changed_s,
                           first_gain_s=wins[0]["leg_elapsed_secs"] if wins else "",
                           first_gain_cycles=int(wins[0]["score"]) if wins else "",
                           merge=int(bool(leg.get("merge_parent"))))
                if end < score:
                    verdict, = [v for v in archive if v["event"] == "verdict"
                                and v["leg"] == i and v["promoted"]]
                    assert verdict["score"] == end
                    seed = (state / "archive" / verdict["hash"] / "perf_takehome.py").read_bytes()
                score = end


def summarize(rows):
    assert len(rows) == 60
    for arm in SOURCES:
        group = [r for r in rows if r["arm"] == arm]
        assert [(r["trial"], r["session"]) for r in group] == [
            (n, i) for n in range(1, 11) for i in range(1, 4)]
        for j in range(0, 30, 3):
            a, b, c = group[j:j+3]
            assert a["start"] == START and a["end"] == b["start"] and b["end"] == c["start"]
        for i in range(1, 4):
            part = [r for r in group if r["session"] == i]
            gains = [r for r in part if r["end"] < r["start"]]
            times = [r["first_gain_s"] for r in gains]
            assert all(bool(r["first_gain_s"]) == (r["end"] < r["start"]) for r in part)
            totals = {k: sum(r[k] for r in part) for k in
                      ("worker_reads", "archived", "unchanged", "distinct_changes", "python_error", "merge")}
            if i == 1:
                changed = [r["opening_changed_result_s"] for r in part if r["opening_changed_result_s"]]
                print(arm, "first changed result", len(changed), median(changed),
                      "by 60s", sum(t <= 60 for t in changed),
                      "90s gains", sum(t <= 90 for t in times))
            print(arm, i, dict(median=median(r["end"] for r in part), gains=len(gains),
                               still_at_start=sum(r["end"] == START for r in part),
                               improved_end=median(r["end"] for r in gains),
                               seconds=median(times), by_75=sum(t <= 75 for t in times),
                               vector=sum(r["first_change_vector"] == 1 for r in part), **totals))
        for prior in (True, False):
            sub = [group[j:j+3] for j in range(0, 30, 3) if (group[j]["end"] < START) == prior]
            print(arm, "initial gain", prior, "n", len(sub), "medians",
                  [median(t[i]["end"] for t in sub) for i in range(3)])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rebuild", action="store_true", help="read private logs and rewrite sessions.csv")
    args = parser.parse_args()
    table = HERE / "sessions.csv"
    if args.rebuild:
        data = list(rebuild())
        summarize(data)
        with table.open("w", newline="") as f:
            writer = csv.DictWriter(f, fieldnames=data[0], lineterminator="\n")
            writer.writeheader()
            writer.writerows(data)
    else:
        with table.open(newline="") as f:
            summarize([{k: float(v) if v and k.endswith("_s") else int(v) if v and k != "arm" else v
                        for k, v in r.items()} for r in csv.DictReader(f)])
