"""Audit subscription VLIW results and plot discovery curves separately from retained files."""
import argparse
import csv
import json
import statistics as stats
from pathlib import Path

import run_arms
from vliw_rules import changed_tests

NAMES = {"nanoclimb": "NanoClimb", "before-review": "nanoflush RC0", "after-review": "nanoflush RC1"}
COLORS = {"nanoclimb": "#3E5A8C", "before-review": "#CB6023", "after-review": "#00765B"}
SHAPES = {"nanoclimb": "o", "before-review": "s", "after-review": "D"}
NAMES.update(strict="Strict critic", advisory="Advisory critic")
COLORS.update(strict="#AF5133", advisory="#00765B")
SHAPES.update(strict="s", advisory="D")
START = 147734
TIERS = ("solo-1", "solo-3")


def events(path):
    if path.exists():
        with path.open() as source:
            for line in source:
                if line.strip():
                    yield json.loads(line)


def write_csv(path, rows):
    if rows:
        with path.open("w", newline="") as output:
            writer = csv.DictWriter(output, fieldnames=list(rows[0]), lineterminator="\n")
            writer.writeheader()
            writer.writerows(rows)


def worker_cost(calls):
    """Reprice each standard Luna call using the pinned runners' nano-USD rates."""
    total = 0
    for call in calls:
        inputs = call["input_tokens"]
        cached = call["input_tokens_details"]["cached_tokens"]
        writes = call["input_tokens_details"].get("cache_write_tokens", 0)
        if min(cached, writes, call["output_tokens"]) < 0 or cached + writes > inputs:
            raise ValueError("Invalid token breakdown")
        i, c, w, o = (200, 20, 250, 750) if inputs > 272000 else (100, 10, 125, 500)
        total += (inputs - cached - writes)*i + cached*c + writes*w + call["output_tokens"]*o
    return total / 1e9


def audit(cfg):
    if cfg.model != "gpt-6-luna":
        raise ValueError("This report uses the pinned Luna rates")
    rows, trials = [], []
    for run in run_arms.all_runs(cfg):
        row = run_arms.saved_result(cfg, run)
        if row is None:
            continue
        ws = run.directory(cfg) / "ws"
        state = next(ws / d for d in run_arms.STATE_DIR_NAMES if (ws / d).is_dir())
        calls = []
        failures = starts = call_failures = 0
        for log in sorted((state / "logs").glob("leg-*.jsonl")):
            for event in events(log):
                if event["type"] == "model.call.completed":
                    payload = event["payload"]
                    if payload["model"] != cfg.model or payload.get("speed") in ("fast", "ultrafast"):
                        raise ValueError(f"Unexpected model or speed in {log}")
                    calls.append(payload["usage"])
                elif event["type"] == "model.call.started":
                    starts += 1
                elif event["type"] == "model.call.failed":
                    call_failures += 1
                elif event["type"] == "run.failed":
                    failures += 1
        if not calls or not all(c and c["input_tokens"] > 0 for c in calls):
            raise ValueError(f"Missing worker usage for {run.tag()}")
        if row["baseline_score"] != START:
            raise ValueError(f"Unexpected starter in {run.tag()}")
        workers = worker_cost(calls)
        legs = json.loads((state / "state.json").read_text())["completed_legs"]
        referee = sum(float(c["check_cost_usd"]) for leg in legs
                      for c in leg.get("referee_checks", []))
        residual = round(row["spent_usd"] - workers - referee - row["verifier_usd"], 9)
        if residual < 0 or (run.arm.name != "nanoclimb" and residual != 0):
            raise ValueError(f"Worker and auxiliary model totals disagree for {run.tag()}")
        # Each callback reports cumulative pool usage as of the evaluation.
        # Worker observations include candidates a promotion gate may later reject.
        key = dict(arm=run.arm.name, tier=run.tier.name, rep=run.rep)
        best, peak = START, 0
        observations = list(events(state / "eval_events.jsonl"))
        for e in observations:
            best = min(best, e["score"])
            peak = max(peak, float(e["pool_live_usd"]))
            trials.append(dict(**key, leg=e["leg"], cost_usd=peak, score=e["score"], best_seen=best))
        issues = changed_tests(cfg.workspace / "perf_takehome.py", state / "best/perf_takehome.py")
        reviews = [e["verifier"] for e in events(state / "history.jsonl") if e.get("verifier")]
        rows.append(dict(**key, commit=row["commit"], patch_sha256=row.get("patch_sha256"),
                         model=row["model"], embedded_tests=", ".join(issues) or "unchanged",
                         advisory=sum(v["verdict"] == "advisory" for v in reviews),
                         replay_evals=sum(v.get("replay", {}).get("evals", 0) for v in reviews),
                         objections=sum("replay" in v or (v["verdict"] == "kill" and not v.get("error"))
                                        for v in reviews),
                         legs=row["legs"], worker_calls=len(calls), worker_failures=failures,
                         worker_calls_failed=call_failures,
                         worker_calls_unfinished=starts - len(calls) - call_failures,
                         input_tokens=sum(c["input_tokens"] for c in calls),
                         cached_tokens=sum(c["input_tokens_details"]["cached_tokens"] for c in calls),
                         output_tokens=sum(c["output_tokens"] for c in calls),
                         worker_usd=workers, referee_usd=round(referee, 9),
                         hint_or_other_usd=residual,
                         observations=len(observations), best_seen=best,
                         **{k: row[k] for k in ("final_score", "recorded_score", "elapsed_seconds",
                                               "spent_usd", "merge_legs", "verifier_decisions",
                                               "verifier_kills", "verifier_errors", "verifier_usd")}))
    return rows, trials


def summarize(rows):
    for tier in TIERS:
        for arm in NAMES:
            group = [r for r in rows if (r["tier"], r["arm"]) == (tier, arm)]
            if group:
                final = [r["final_score"] for r in group]
                yield dict(tier=tier, arm=arm, n=len(final), median=stats.median(final),
                           best=min(final), worst=max(final),
                           median_seen=stats.median(r["best_seen"] for r in group),
                           no_improvement_found=sum(r["best_seen"] == START for r in group),
                           improvements_kept=sum(r["final_score"] < START for r in group),
                           changed_tests=sum(r["embedded_tests"] != "unchanged" for r in group),
                           total_advisory=sum(r["advisory"] for r in group),
                           total_replay_evals=sum(r["replay_evals"] for r in group),
                           median_worker_tokens=stats.median(r["input_tokens"] + r["output_tokens"] for r in group),
                           median_usd=stats.median(r["spent_usd"] for r in group),
                           median_seconds=stats.median(r["elapsed_seconds"] for r in group),
                           total_merges=sum(r["merge_legs"] for r in group),
                           total_kills=sum(r["verifier_kills"] for r in group),
                           total_checks=sum(r["verifier_decisions"] for r in group))


def curves(rows, trials, tier, score_key="best_seen"):
    # Stop all curves at the least spend of any trial in this tier.
    cohort = [r for r in rows if r["tier"] == tier]
    if not cohort:
        return
    stop = min(r["spent_usd"] for r in cohort)
    seen = {(r["arm"], r["rep"]): START for r in cohort}
    changes = sorted((e["cost_usd"], (e["arm"], e["rep"]), e[score_key])
                     for e in trials if e["tier"] == tier and e["cost_usd"] <= stop)
    index = 0
    for cost in sorted({0, stop, *(t for t, _, _ in changes)}):
        while index < len(changes) and changes[index][0] <= cost:
            _, key, score = changes[index]
            seen[key] = min(seen[key], score)
            index += 1
        for arm in NAMES:
            values = [s for (name, _), s in seen.items() if name == arm]
            if values:
                yield dict(tier=tier, arm=arm, usd=cost, median=stats.median(values),
                           best=min(values), worst=max(values), n=len(values))


def draw(out, rows, summary, series):
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt
    from matplotlib.ticker import FuncFormatter, NullFormatter, NullLocator
    from matplotlib.lines import Line2D

    plt.rcParams.update({"font.size": 10, "axes.spines.top": False, "axes.spines.right": False,
                         "axes.spines.left": False, "axes.spines.bottom": False,
                         "text.color": "#102a39", "axes.labelcolor": "#38505E",
                         "xtick.color": "#38505E", "ytick.color": "#38505E"})
    fig = plt.figure(figsize=(13, 8.4), dpi=160, facecolor="#fcfcfb")
    builds = [arm for arm in NAMES if any(r["arm"] == arm for r in rows)]
    critic = "strict" in builds or "advisory" in builds
    guarded = any(r["arm"] == "nanoclimb" and r.get("patch_sha256") for r in rows)
    title = "VLIW optimization with strict and advisory critics" if critic else "VLIW optimization under a Codex subscription"
    if guarded:
        title = "VLIW with preserved tests and advisory review"
    fig.text(.066, .924, title, size=21, weight="bold")
    fig.text(.067, .886, f"GPT-6 Luna  /  medium reasoning  /  one worker per build  /  {len(rows)} independent trials  /  up to 120 s per session",
             color="#526773", size=11)
    fig.legend(handles=[Line2D([], [], marker=SHAPES[a], color=COLORS[a], markeredgecolor="white",
                               markersize=9, lw=2.3, label=NAMES[a]) for a in builds],
               loc="upper left", bbox_to_anchor=(.06,.864), ncol=3, frameon=False,
               columnspacing=2, fontsize=11)
    left = fig.add_axes([.092,.414,.38,.307])
    right = fig.add_axes([.578,.414,.38,.307])
    for ax in [left, right]:
        ax.set_facecolor("#fcfcfb")
        ax.grid(axis="y", color="#dfe6e7", lw=.85)
        ax.tick_params(length=0, pad=6)
        ax.set_axisbelow(True)
        ax.set_yscale("log")
        ax.yaxis.set_minor_locator(NullLocator())
        ax.yaxis.set_major_formatter(FuncFormatter(lambda v, _: f"{v:,.0f}"))
        ax.xaxis.set_minor_formatter(NullFormatter())
        ax.xaxis.set_major_formatter(FuncFormatter(lambda v, _: f"{v*100:g}¢"))
        ax.set_xlabel("API-equivalent usage (US cents)", labelpad=11)
    left.set_title("Best score at equal model use", loc="left", pad=24, size=12, weight="bold")
    right.set_title("Final score of the retained file", loc="left", pad=24, size=12, weight="bold")
    left.text(0, 1.04, "Three-session trials   ·   median best worker score so far", transform=left.transAxes, color="#526773", size=9)
    right.text(0, 1.04, "Faint points are trials   ·   lines connect the two group medians", transform=right.transAxes, color="#526773", size=9)
    tier = "solo-3" if any(r["tier"] == "solo-3" for r in rows) else "solo-1"
    depths = [p["median"] for p in series if p["tier"] == tier]
    min_score = min(depths + [r["final_score"] for r in rows])
    for ax in (left, right):
        ticks = [n for n in [500,1000,2000,5000,10000,20000,50000,100000, START] if n >= min_score*.70]
        ax.set_yticks(ticks)
        ax.set_ylim(START*1.23, max(1,min_score*.73))
        ax.axhline(START, color="#9caab0", ls="--", lw=.9)
    left.set_ylabel("Cycles   /   lower is better", labelpad=8)
    left.set_xlim(0, max(p["usd"] for p in series if p["tier"] == tier)*1.035)
    right.margins(x=.09)
    for arm in builds:
        color = COLORS[arm]
        group = [r for r in rows if r["arm"] == arm]
        pts = [p for p in series if p["arm"] == arm and p["tier"] == tier]
        if pts:
            x, y = [p["usd"] for p in pts], [p["median"] for p in pts]
            left.step(x, y, where="post", lw=2.2, color=color, alpha=.9)
            left.scatter([x[-1]], [y[-1]], color=color, marker=SHAPES[arm], zorder=5, s=60,
                         linewidth=.9, edgecolor="white")
        right.scatter([r["spent_usd"] for r in group], [r["final_score"] for r in group],
                      s=40, color=color, marker=SHAPES[arm], alpha=.35, linewidth=0)
        means = [p for p in summary if p["arm"] == arm]
        right.plot([p["median_usd"] for p in means], [p["median"] for p in means], color=color,
                   marker=SHAPES[arm], ms=9, markeredgewidth=1, markeredgecolor="white", lw=2.2)
    for ax in (left, right):
        ax.xaxis.set_major_locator(matplotlib.ticker.MaxNLocator(6))
    xcols = (.068,.31,.463,.605,.765,.897)
    last = "OBJECTIONS" if guarded else "VETOES"
    crosscheck = guarded and all("both_suites_median" in row for row in summary)
    fifth = "BOTH SUITES" if crosscheck else "BEST KEPT"
    for x, label in zip(xcols, ("BUILD", "1 SESSION", "3 SESSIONS", "3-SESSION USE", fifth, last)):
        fig.text(x, .285, label, size=9, weight="bold", color="#617582", ha="left" if x == xcols[0] else "right")
    for i, name in enumerate(builds):
        y = .243 - i*.049
        group = [r for r in rows if r["arm"] == name]
        if not group:
            continue
        medians = {r["tier"]:r for r in summary if r["arm"] == name}
        count = sum(r["objections" if guarded else "verifier_kills"] for r in group)
        values = [NAMES[name], *[f"{medians[t]['median']:,.0f}" if t in medians else "—" for t in TIERS],
                  f"{medians['solo-3']['median_usd']*100:.2f}¢" if "solo-3" in medians else "—",
                  f"{min(r['final_score'] for r in group):,.0f}",
                  f"{count} / {sum(r['verifier_decisions'] for r in group)}" if guarded or name != "nanoclimb" else "—"]
        if crosscheck:
            values[4] = f"{medians['solo-3']['both_suites_median']:,.0f}" if "solo-3" in medians else "—"
        fig.add_artist(Line2D([.067,.958],[y+.03,y+.03], transform=fig.transFigure,lw=.7,color="#d7e0e4"))
        for j,(x,value) in enumerate(zip(xcols,values)):
            fig.text(x,y,value,ha="left" if j == 0 else "right",size=11, color=COLORS[name] if not j else "#102a39",
                     weight="bold" if j in (0,2) else "normal")
    if critic:
        changed = sum(r["embedded_tests"] != "unchanged" for r in rows)
        fig.text(.067, .148, "Strict requires a keep. Advisory vetoes only when the evaluator reproduces a failure. Both critics see the same prompt.", size=10)
        fig.text(.067, .114, f"Retained files with changed or missing embedded tests  ·  {changed} of {len(rows)}. The trial plot marks these scores with an asterisk.",
                 size=9, color="#884221")
    note = ("Table shows median cycles by session limit, median three-session use, best retained score and verifier vetoes / decisions across both tiers.")
    if guarded:
        note = "All builds use four paired reads and advisory review. Scores are medians. Best kept and objections / reviews cover both tiers."
    if crosscheck:
        note = "Table shows medians. The both-suites column uses each long trial’s last promotion passing both sets of tests. Objections cover all reviews."
    fig.text(.067,.08, note, size=9, color="#526773")
    fig.text(.067,.05, "Curves stop at the lowest three-session total. Cycles use a log scale. Estimates cover completed calls across all roles.",
             size=9, color="#526773")
    fig.savefig(out / "comparison.png")
    plt.close(fig)


def plot_usage(out):
    from datetime import datetime
    import matplotlib.pyplot as plt
    import matplotlib.dates as dates
    from matplotlib.ticker import MaxNLocator, PercentFormatter

    data = list(events(out / "weekly.jsonl"))
    if len(data) < 2:
        return
    times = [datetime.strptime(p["at"], "%Y-%m-%d %H:%M:%S UTC") for p in data]
    usage = [p["weekly"]["usedPercent"] for p in data]
    write_csv(out / "weekly.csv", [dict(utc=p["at"], used_percent=p["weekly"]["usedPercent"],
                                        stage=p["stage"]) for p in data])
    comparison = next((i for i, p in enumerate(data) if p["stage"].startswith("solo-1")), 0)
    fig, ax = plt.subplots(figsize=(10, 4.2), dpi=150, facecolor="#fcfcfb")
    fig.subplots_adjust(left=.084, right=.94, top=.74, bottom=.25)
    ax.set_facecolor("#fcfcfb")
    fig.text(.06, .875, "Weekly Codex allowance used", fontsize=17, weight="bold")
    fig.text(.06, .798,
             f"At start  {usage[comparison]}%      Latest reading  {usage[-1]}%      Remaining  {100-usage[-1]}%",
             fontsize=11, color="#335663")
    for t, p in zip(times, data):
        if p["stage"] in ("solo-1 rep 1 start", "solo-3 rep 1 start"):
            ax.axvline(t, lw=1, color="#aac0c4", linestyle="--")
            ax.text(t, .95, "   " + ("1 session" if "solo-1" in p["stage"] else "3 sessions"),
                    va="top", color="#38505E", transform=ax.get_xaxis_transform())
    ax.set_ylim(min(usage)-.7, max(usage)+1.4)
    ax.set_xlim(times[0], times[-1])
    ax.step(times, usage, where="post", color="#00765B", lw=2.1)
    ax.scatter(times, usage, s=17, zorder=4, color="#00765B", edgecolors="white", linewidths=.5, clip_on=False)
    ax.xaxis.set_major_locator(dates.AutoDateLocator(minticks=4, maxticks=10))
    ax.xaxis.set_major_formatter(dates.DateFormatter("%H:%M"))
    ax.yaxis.set_major_locator(MaxNLocator(integer=True, nbins=6))
    ax.yaxis.set_major_formatter(PercentFormatter(xmax=100, decimals=0))
    ax.grid(axis="y", color="#dfe6e7", lw=.85)
    ax.tick_params(length=0, pad=7)
    fig.text(.06, .073, "UTC   /   Account-wide snapshots include this chat and other activity. Values are reported in whole percentages.",
             size=9, color="#526773")
    fig.savefig(out / "weekly.png")
    plt.close(fig)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("config", type=Path)
    parser.add_argument("--csv-only", action="store_true")
    args = parser.parse_args()
    cfg = run_arms.load_config(args.config)
    rows, trials = audit(cfg)
    if not rows:
        raise SystemExit("No final runs yet")
    summary = list(summarize(rows))
    series = [point for tier in TIERS for point in curves(rows, trials, tier)]
    write_csv(cfg.out / "trials.csv", rows)
    write_csv(cfg.out / "observations.csv", trials)
    write_csv(cfg.out / "summary.csv", summary)
    write_csv(cfg.out / "curves.csv", series)
    for line in summary:
        print(line["tier"], line["arm"], line["n"], "runs,", line["median"], "cycles,",
              round(line["median_usd"], 5), "model USD")
    if not args.csv_only:
        draw(cfg.out, rows, summary, series)
        plot_usage(cfg.out)


if __name__ == "__main__":
    main()
