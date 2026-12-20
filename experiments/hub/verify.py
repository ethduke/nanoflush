"""Offline audit of the guarded nanoflush VLIW snapshot. Python 3.10+."""
import argparse
import csv
import hashlib
from itertools import product
from pathlib import Path
from statistics import median, stdev

ROOT = Path(__file__).resolve().parent
START = 147734
ARMS = ("nanoclimb", "before-review", "after-review")
IS_REPLICATION = (ROOT / "data/distribution.csv").is_file()
TIERS = ("solo-3",) if IS_REPLICATION else ("solo-1", "solo-3")
REPS = range(1, 11 if IS_REPLICATION else 4)


def check(condition, context):
    if not condition:
        raise ValueError(f"Mismatch: {context}")


def read(name):
    def parse(value):
        try:
            return int(value)
        except ValueError:
            try:
                return float(value)
            except ValueError:
                return value

    with (ROOT / "data" / f"{name}.csv").open(newline="", encoding="utf-8") as source:
        return [{k: parse(v) for k, v in r.items()} for r in csv.DictReader(source)]


def key(row):
    return row["arm"], row["tier"], row["rep"]


def price(call):
    total, cached, writes, out = (call[k] for k in ("input_tokens", "cached_tokens", "cache_write_tokens", "output_tokens"))
    check(min(total-cached-writes, cached, writes, out) >= 0, "token counts")
    i, c, w, o = (200, 20, 250, 750) if total > 272000 else (100, 10, 125, 500)
    return (total-cached-writes)*i + cached*c + writes*w + out*o


def verify_curves(rows, events, metric, filename):
    actual = read(filename)
    expected = []
    for tier in TIERS:
        stop = min(r["spent_usd"] for r in rows if r["tier"] == tier)
        eligible = [e for e in events if e["tier"] == tier and e["cost_usd"] <= stop]
        for usd in sorted({0, stop, *(e["cost_usd"] for e in eligible)}):
            for arm in ARMS:
                scores = [min([START] + [e[metric] for e in eligible
                          if key(e) == (arm, tier, rep) and e["cost_usd"] <= usd])
                          for rep in REPS]
                expected.append(dict(tier=tier, arm=arm, usd=usd, median=median(scores),
                                     best=min(scores), worst=max(scores), n=len(scores)))
    check(actual == expected, filename)
    if metric == "retained":
        print(f"Common cutoff {stop*100:.6f} cents:", {r["arm"]: r["median"] for r in expected[-3:]})


def verify_consistency(rows, steps):
    """Recompute the three-session findings from final files and session decisions."""
    scores = {}
    for arm in ARMS:
        group = [r for r in rows if r["arm"] == arm and r["tier"] == "solo-3"]
        finals = scores[arm] = [r["final_score"] for r in group]
        sessions = [median(d["retained"] for d in steps if d["tier"] == "solo-3"
                           and d["arm"] == arm and d["leg"] == leg) for leg in (1, 2, 3)]
        check(sessions[-1] == median(finals), arm + "/session median")
        print(group[0]["build"], "session medians", sessions,
              f"sample SD {stdev(finals):,.0f} cycles")
    base, rc1 = scores["nanoclimb"], scores["after-review"]
    reduction = 100 * (1 - median(rc1) / median(base))
    if IS_REPLICATION:
        from replication import analyze
        results = analyze(rows, steps)
        for name, table in zip(("distribution","comparisons","equal_usage"), results):
            check(read(name) == table, name)
        for comparison in results[1][:2]:
            print(comparison)
    else:
        check(round(reduction) == 58 and max(rc1) < min(base), "pilot comparison")
    print(f"RC1 median reduction {reduction:.2f}%, slowest RC1 {max(rc1):,.0f}, "
          f"fastest NanoClimb {min(base):,.0f} cycles")


def verify():
    for line in (ROOT / "SHA256SUMS").read_text().splitlines():
        sha, name = line.split("  ", 1)
        check(hashlib.sha256((ROOT / name).read_bytes()).hexdigest() == sha, name)
    rows, observations, steps, calls = map(read, ("trials", "observations", "decisions", "worker_calls"))
    checks = {r["id"]: r for r in read("validation")}
    dev = {r["id"]: r for r in read("developer_checks")}
    check(checks.keys() == dev.keys(), "developer audit IDs")
    for name, record in checks.items():
        check(record["matched"] == "True" and record["score"] == record["fresh"]
              and record["sha256"] == dev[name]["sha256"] and record["embedded_tests"] == "unchanged", name)
    ids = set(product(ARMS, TIERS, REPS))
    check(len(rows) == len(ids) and set(map(key, rows)) == ids, "trial grid")
    for table in (observations, steps, calls):
        check(all(key(r) in ids for r in table), "unknown trial")
    for trial in rows:
        arm, tier, rep = key(trial)
        run = f"{arm}/{tier}/{rep:02d}"
        build, revision = {"nanoclimb": ("NanoClimb", "bd6ecb1"),
                           "before-review": ("nanoflush RC0", "fac7552"),
                           "after-review": ("nanoflush RC1", "e3c26ca")}[arm]
        check(trial["build"] == build and trial["commit"].startswith(revision), run + "/build")
        def group(table):
            return [r for r in table if key(r) == key(trial)]
        logs, decisions, tokens = map(group, (observations, steps, calls))
        check(len(logs) == trial["observations"] and len(tokens) == trial["worker_calls"], run)
        check(len(decisions) == trial["legs"] == int(tier[-1]), run)
        for field in ("input_tokens", "cached_tokens", "output_tokens"):
            check(sum(r[field] for r in tokens) == trial[field], run + "/" + field)
        check(sum(map(price, tokens)) == round(trial["worker_usd"]*1e9), run + "/worker price")
        total = sum(trial[f + "_usd"] for f in ("worker", "referee", "hint_or_other", "verifier"))
        check(round(total, 9) == trial["spent_usd"] == decisions[-1]["cost_usd"], run + "/total")
        check(round(sum(r["verifier_usd"] for r in decisions), 9) == round(trial["verifier_usd"], 9), run)
        for field, count in (("verifier_decisions", sum(bool(d["decision"]) for d in decisions)),
                             ("objections", sum(d["advice"] == "object" for d in decisions)),
                             ("replay_evals", sum(d["replay_evals"] for d in decisions))):
            check(trial[field] == count, run + "/" + field)
        best = retained = both = START
        for event in logs:
            best = min(best, event["score"])
            check(event["best_seen"] == best, run + "/running best")
        check(trial["best_seen"] == best, run + "/best")
        for leg, step in enumerate(decisions, 1):
            check(step["leg"] == leg, run + "/session")
            if step["promoted"] == "True":
                candidate = step["archive_hash"] or f"reviewed-{leg}"
                name = f"{run}/{candidate}"
                score = checks[name]["fresh"]
                check(score < retained and score == step["paired_candidate"], name)
                retained = score
                check(step["developer_tests"] == dev[name]["developer_tests"], name)
                if step["developer_tests"] == "passed":
                    both = score
            check((step["retained"], step["both_suites"]) == (retained, both), run)
        final = run + "/retained"
        check(trial["final_score"] == retained == checks[final]["fresh"], final)
        check(trial["both_suites"] == both and trial["developer_tests"] == dev[final]["developer_tests"], final)
    summary = read("summary")
    check(len(summary) == len(TIERS) * len(ARMS) and len(read("usage")) == len(ARMS), "aggregate tables")
    for item in summary:
        group_rows = [r for r in rows if (r["arm"], r["tier"]) == (item["arm"], item["tier"])]
        check(len(group_rows) == item["n"] == len(REPS), "group size")
        for field, source in (("median", "final_score"), ("both_suites_median", "both_suites"),
                              ("median_usd", "spent_usd"), ("median_seen", "best_seen")):
            check(item[field] == median(r[source] for r in group_rows), field)
        print(item["tier"], item["arm"], item["median"], "cycles,", f'{100*item["median_usd"]:.3f} cents')
    for line in read("usage"):
        for field in line.keys() - {"arm", "trials"}:
            check(round(sum(r[field] for r in rows if r["arm"] == line["arm"]), 9) == line[field], field)
    verify_consistency(rows, steps)
    verify_curves(rows, observations, "score", "curves")
    verify_curves(rows, steps, "retained", "retained_curves")
    verify_curves(rows, steps, "both_suites", "both_suites_curves")
    print(f"OK: {len(rows)} trials, {len(steps)} sessions, {len(observations)} observations,"
          f' {len(calls)} worker calls, ${sum(r["spent_usd"] for r in rows):.8f} API equivalent')
    return rows, steps, summary


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--plots", type=Path, help="Regenerate figures here with Matplotlib")
    args = parser.parse_args()
    trials, decisions, medians = verify()
    if args.plots:
        import plots
        args.plots.mkdir(parents=True, exist_ok=True)
        if IS_REPLICATION:
            from replication import draw_replication
            draw_replication(args.plots, trials, decisions, read("curves"), plots)
        else:
            plots.draw(args.plots, trials, medians, read("curves"))
            plots.draw_trials(args.plots, trials)
        plots.draw_matched(args.plots, decisions, trials)
