"""Report the live frozen-grader outcome and a separate audit of embedded tests."""
import argparse
import csv
from pathlib import Path
from statistics import median

import run_arms
from critic_report import draw_trials, ledger
from vliw_report import (COLORS, NAMES, SHAPES, START, TIERS, audit, curves, draw, plot_usage, summarize, write_csv)
from vliw_verify import validate


def read_csv(path):
    with path.open() as source:
        return list(csv.DictReader(source))


def tag(row):
    return f"{row['arm']}/{row['tier']}/{row['rep']:02d}"


def attach_checks(trials, decisions, developer, validation):
    by_id = {r["id"]: r for r in validation}
    tests = {r["id"]: r["developer_tests"] for r in developer}
    previous = {}
    for step in decisions:
        run = tag(step)
        previous.setdefault(run, START)
        if step["promoted"]:
            name = step["archive_hash"] or f"reviewed-{step['leg']}"
            key = f"{run}/{name}"
            if float(by_id[key]["fresh"]) != step["retained"]:
                raise ValueError(f"Rechecked candidate disagrees with promotion for {key}")
            step["developer_tests"] = tests[key]
            if tests[key] == "passed":
                previous[run] = step["retained"]
        else:
            step["developer_tests"] = ""
        step["both_suites"] = previous[run]
    for row in trials:
        run = tag(row)
        key = run + "/retained"
        row["developer_tests"] = tests[key]
        row["both_suites"] = previous[run]
        if row["developer_tests"] == "passed" and row["both_suites"] != row["final_score"]:
            raise ValueError(f"Unexpected score for {run}")


def draw_matched(out, steps, rows):
    """Compare retained files at equal usage, including review cost and incomplete trials."""
    import matplotlib.pyplot as plt
    from matplotlib.ticker import FuncFormatter, MaxNLocator, NullLocator
    from matplotlib.lines import Line2D
    from matplotlib.patches import Patch

    cohort = [r for r in rows if r["tier"] == "solo-3"]
    if not cohort:
        return
    builds = [name for name in NAMES if any(row["arm"] == name for row in cohort)]
    series = list(curves(rows, steps, "solo-3", "retained"))
    end = series[-1]["usd"]
    fig = plt.figure(figsize=(12.9, 6.2), dpi=155, facecolor="#fcfcfb")
    fig.text(.064, .9, "What each build kept at equal usage", fontsize=20, weight="bold")
    fig.text(.065, .848, f"Three-session trials   /   shared endpoint {100*end:.3f}¢   /   completed calls at API-equivalent rates",
             fontsize=11, color="#486272")
    ax = fig.add_axes([.102, .235, .385, .44], facecolor="#fcfcfb")
    bar = fig.add_axes([.627, .235, .315, .44], facecolor="#fcfcfb")
    ax.set_title("Median cycles retained so far", pad=14, loc="left", weight="bold", size=12)
    bar.set_title("Mean usage per full trial", pad=14, loc="left", weight="bold", size=12)
    ax.set_yscale("log")
    low = min(r["median"] for r in series)
    ax.set_yticks([v for v in (2000, 5000, 10000, 20000, 50000, 100000, START) if v >= low*.65])
    ax.set_ylim(low*.68, START*1.2)
    ax.yaxis.set_minor_locator(NullLocator())
    ax.yaxis.set_major_formatter(FuncFormatter(lambda x,_: f"{x:,.0f}"))
    ax.set_xlim(0, end*1.04)
    ax.set_axisbelow(True)
    ax.grid(axis="y", color="#dfe6e7")
    bar.set_yticks(range(len(builds)), [NAMES[b] for b in builds])
    bar.set_ylim(len(builds)-.4, -.6)
    bar.set_axisbelow(True)
    bar.grid(axis="x", color="#dfe6e7")
    roles = [("Worker", "#365b82"), ("Critic", "#c65c2c"), ("Hints and referee", "#539c90")]
    max_total = 0
    for i, name in enumerate(builds):
        pts = [r for r in series if r["arm"] == name]
        ax.step([r["usd"] for r in pts], [r["median"] for r in pts], where="post",
                color=COLORS[name], lw=2.4)
        ax.scatter(end, pts[-1]["median"], s=70, color=COLORS[name], marker=SHAPES[name],
                   edgecolor="white", lw=.9, zorder=5)
        group = [r for r in cohort if r["arm"] == name]
        start = 0
        for (_, color), fields in zip(roles, [("worker_usd",), ("verifier_usd",),
                                              ("referee_usd", "hint_or_other_usd")]):
            amount = sum(r[field] for r in group for field in fields)/len(group)
            bar.barh(i, amount, left=start, height=.42, color=color)
            start += amount
        max_total = max(start, max_total)
        bar.annotate(f"{start*100:.2f}¢", (start,i), xytext=(6,0),
                     textcoords="offset points", va="center", size=10, weight="bold")
    bar.set_xlim(0,max_total*1.22)
    for a in (ax,bar):
        a.xaxis.set_major_locator(MaxNLocator(5))
        a.xaxis.set_major_formatter(FuncFormatter(lambda v,_: f"{v*100:g}¢"))
        a.tick_params(length=0,pad=7)
    ax.legend(handles=[Line2D([], [], marker=SHAPES[n], color=COLORS[n],
                               label=NAMES[n], lw=2) for n in builds],
              loc="upper left", bbox_to_anchor=(-.03,-.16), frameon=False, ncol=3, fontsize=9)
    bar.legend(handles=[Patch(color=color, label=label) for label, color in roles], loc="upper left",
               bbox_to_anchor=(-.18,-.16), frameon=False, ncol=3, fontsize=9)
    fig.text(.065,.045,"Fewer cycles are better. Each downward step marks an improvement after a session. Usage bars include all three sessions, even beyond the shared endpoint.",
             color="#486272", fontsize=9)
    fig.savefig(out / "matched.png")
    plt.close(fig)


def report(cfg):
    if len(cfg.arms) != 3 or not all(a.patch for a in cfg.arms):
        raise ValueError("Expected all three advisory builds")
    rows, observations = audit(cfg)
    if not rows:
        raise ValueError("No completed trials")
    ids = {tag(r) for r in rows}
    validate(cfg)
    steps = [d for d in ledger(cfg) if tag(d) in ids]
    out = cfg.out
    attach_checks(rows, steps, read_csv(out / "developer_checks.csv"), read_csv(out / "validation.csv"))
    summary = list(summarize(rows))
    for line in summary:
        group = [r for r in rows if (r["arm"], r["tier"]) == (line["arm"], line["tier"])]
        line.update(both_suites_median=median(r["both_suites"] for r in group),
                    developer_tests_passed=sum(r["developer_tests"] == "passed" for r in group),
                    total_objections=sum(r["objections"] for r in group),
                    total_usd=round(sum(r["spent_usd"] for r in group), 9))
        print(line["arm"], line["tier"], line["n"], line["median"], line["both_suites_median"])
    usage = []
    for arm in cfg.arms:
        group = [r for r in rows if r["arm"] == arm.name]
        if group:
            totals = {field: round(sum(r[field] for r in group), 9) for field in (
                "legs", "worker_calls", "worker_calls_unfinished", "worker_calls_failed",
                "input_tokens", "cached_tokens", "output_tokens", "worker_usd", "referee_usd",
                "hint_or_other_usd", "verifier_usd", "spent_usd", "verifier_decisions",
                "objections", "replay_evals", "verifier_errors", "verifier_kills")}
            usage.append(dict(arm=arm.name, trials=len(group), **totals))
    write_csv(out / "usage.csv", usage)
    write_csv(out / "observations.csv", observations)
    write_csv(out / "trials.csv", rows)
    write_csv(out / "decisions.csv", steps)
    write_csv(out / "summary.csv", summary)
    series = [p for t in TIERS for p in curves(rows, observations, t)]
    write_csv(out / "curves.csv", series)
    for score in ("retained", "both_suites"):
        write_csv(out / f"{score}_curves.csv", [p for t in TIERS for p in curves(rows, steps, t, score)])
    if len(cfg.tiers) == 1 and cfg.tiers[0].name == "solo-3":
        from replication import analyze, draw_replication
        results = analyze(rows, steps, cfg.tiers[0].runs)
        for name, table in zip(("distribution", "comparisons", "equal_usage"), results):
            write_csv(out / f"{name}.csv", table)
        draw_replication(out, rows, steps, series)
    else:
        draw(out, rows, summary, series)
        draw_trials(out, rows)
    draw_matched(out, steps, rows)
    plot_usage(out)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("config", type=Path)
    report(run_arms.load_config(parser.parse_args().config))
