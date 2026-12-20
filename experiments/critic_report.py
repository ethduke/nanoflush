"""Report the isolated critic comparison. All inputs are local runner artifacts."""
import argparse
import json
import statistics as stats
from pathlib import Path

import run_arms
from vliw_rules import changed_tests
from vliw_report import COLORS, NAMES, START, TIERS, audit, curves, events, write_csv


def ledger(cfg):
    """At every completed leg, count worker and verifier usage and record what survived."""
    rows = []
    for run in run_arms.all_runs(cfg):
        result = run_arms.saved_result(cfg, run)
        if result is None:
            continue
        ws = run.directory(cfg) / "ws"
        state = next(ws / d for d in run_arms.STATE_DIR_NAMES if (ws / d).is_dir())
        legs = list(events(state / "history.jsonl"))
        paired = [e for e in legs if e.get("event") == "paired_gate"]
        archive = [e for e in events(state / "archive.jsonl") if e["event"] == "verdict"]
        fallback = actual = START
        budget = 0
        key = dict(arm=run.arm.name, tier=run.tier.name, rep=run.rep)
        complete = json.loads((state / "state.json").read_text())["completed_legs"]
        for leg in complete:
            gate, = [e for e in paired if e["leg"] == leg["leg"]] or [{}]
            paired_scores = [pair["candidate"] for pair in gate.get("pairs", [])]
            v = gate.get("verifier") or {}
            proof = v.get("replay", {})
            decision = v.get("verdict", "")
            if v.get("error"):
                advice = "unavailable"
            elif proof or decision == "kill":
                advice = "object"
            else:
                advice = decision
            budget = round(budget + float(leg["spent_usd"]), 9)
            record, = [v for v in archive if v["leg"] == leg["leg"]] or [{}]
            issues = []
            if run.arm.name == "nanoclimb" and gate:
                file = state / "reviewed" / str(leg["leg"]) / "perf_takehome.py"
                issues = changed_tests(cfg.workspace / "perf_takehome.py", file)
                record = {"promoted": gate["passed"]}
            elif record:
                file = state / "archive" / record["hash"] / "perf_takehome.py"
                seed = cfg.out / "audit-seeds" / run.tag() / record["hash"] / "perf_takehome.py"
                if seed.is_file():
                    file = seed
                issues = changed_tests(cfg.workspace / "perf_takehome.py", file)
            if leg["improved_incumbent"]:
                if not record.get("promoted"):
                    raise ValueError("Promotion missing from archive")
                # An older runner can retain the screen score while the file
                # verified by all four pairs is a newer checkpoint. The guarded
                # report also validates its archive hash in a fresh checkout.
                actual = leg["incumbent_after"]
                if paired_scores and len(set(paired_scores)) == 1:
                    actual = paired_scores[0]
                if not issues:
                    fallback = actual
            rows.append(dict(**key, leg=leg["leg"], cost_usd=budget,
                             start=leg["starting_score"], screen_score=leg.get("leg_best_score"),
                             paired_candidate=stats.mean(paired_scores) if paired_scores else None,
                             recorded_after=leg["incumbent_after"], retained=actual, promoted=leg["improved_incumbent"],
                             archive_hash=record.get("hash", ""),
                             embedded_tests=(", ".join(issues) or "unchanged") if record else "",
                             last_unchanged_promotion=fallback,
                             advice=advice, decision=decision, replay_evals=proof.get("evals", 0),
                             confirmed=proof.get("confirmed", ""), verifier_usd=v.get("cost_usd", 0),
                             stop=leg["stop_reason"]))
        if abs(budget - result["spent_usd"]) > 1e-9 or rows[-1]["retained"] != result["final_score"]:
            raise ValueError(f"Leg totals disagree with final result for {run.tag()}")
    return rows


def draw_trials(out, rows):
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt
    from matplotlib.lines import Line2D
    from matplotlib.ticker import FuncFormatter, NullLocator

    guarded = any(r["arm"] == "nanoclimb" for r in rows)
    rows = sorted(rows, key=lambda r: (r["tier"], r["rep"], list(NAMES).index(r["arm"])))
    fig = plt.figure(figsize=(13.2, 10.3 if guarded else 8.5), dpi=155, facecolor="#fcfcfb")
    dark, muted = "#102a39", "#486272"
    def label(x, y, value, size=10, color=dark, align="left", bold=False):
        fig.text(x, y, value, color=color, fontsize=size, ha=align, va="center",
                 weight="bold" if bold else "normal")
    label(.052, .931, "VLIW scores and model use by trial" if guarded else "Which improvements survived review?", 21, bold=True)
    label(.053, .88, "Found is the best logged worker score. Kept is the final file after host checks, including work recovered at timeout." if guarded else
          "Each row is a fresh VLIW trial. A line to the right shows how many cycles were lost between discovery and retention.", 11, muted)
    label(.053, .817, "SESSIONS", 9, muted, bold=True)
    label(.142, .817, "TRIAL", 9, muted, bold=True)
    label(.207, .817, "BUILD" if guarded else "POLICY", 9, muted, bold=True)
    label(.341, .817, "CYCLES   /   LOWER IS BETTER", 9, muted, bold=True)
    for x, text in [(.736, "FOUND"), (.809, "KEPT"), (.891, "TOTAL" if guarded else "WORKER"), (.96, "CRITIC")]:
        label(x, .817, text, 9, muted, "right", True)
    low, high = .195, .792
    ax = fig.add_axes([.341, low, .307, high-low], facecolor="#fcfcfb")
    step = (high-low)/len(rows)
    ax.set_xscale("log")
    ax.set_ylim(len(rows)-.5, -.5)
    ax.set_yticks([])
    ax.set_xticks([10000, 20000, 50000, 100000, START])
    ax.xaxis.set_major_formatter(FuncFormatter(lambda x,_: f"{x/1000:g}k" if x!=START else "Starter"))
    ax.xaxis.set_minor_locator(NullLocator())
    ax.set_xlim(min(8500,min(r["best_seen"] for r in rows)*.9), START*1.12)
    ax.tick_params(axis="x", colors=muted, length=0, pad=6, labelsize=9)
    ax.grid(axis="x", color="#e1e6e7", linewidth=.75)
    ax.set_axisbelow(True)
    for spine in ax.spines.values():
        spine.set_visible(False)
    for i, row in enumerate(rows):
        color = COLORS[row["arm"]]
        y = high-(i+.5)*step
        if i == 0 or rows[i-1]["tier"] != row["tier"] or rows[i-1]["rep"] != row["rep"]:
            group_start = i == 0 or rows[i-1]["tier"] != row["tier"]
            fig.add_artist(Line2D([.052,.96], [y+step/2]*2, transform=fig.transFigure,
                                  color="#94a4af" if group_start else "#d6dee1", lw=1 if group_start else .7))
            if group_start:
                label(.053, y, row["tier"].split("-")[1], 11, bold=True)
            label(.151, y, str(row["rep"]), 10)
        label(.207, y, NAMES[row["arm"]] if guarded else row["arm"].title(), 10, color, bold=True)
        best, kept = row["best_seen"], row["final_score"]
        ax.plot([best,kept], [i,i], lw=2.2, color=color, alpha=.7)
        ax.scatter(best, i, s=65, edgecolor=color, facecolor="#fcfcfb", lw=1.6, zorder=4)
        ax.scatter(kept, i, s=30 if kept==best else 70, color=color, lw=0, zorder=5)
        label(.736, y, f"{best:,.0f}", 10, muted, "right")
        label(.809, y, f"{kept:,.0f}", 10, dark, "right", True)
        if row["embedded_tests"] != "unchanged" or row.get("developer_tests", "passed") != "passed":
            label(.812, y, "*", 13, "#984324", bold=True)
        usage = row["spent_usd" if guarded else "worker_usd"]
        label(.891, y, f"{usage*100:.2f}¢", 10, muted, "right")
        label(.96, y, f"{row['verifier_usd']*100:.2f}¢", 10, muted, "right")
    foot = "Embedded developer tests failed" if guarded else "Embedded tests changed or removed"
    label(.053,.098, f"Open circle = best observed    /    Filled circle = retained    /    Rings indicate equal scores    /    * {foot}", 9, dark)
    label(.053,.057, "API-equivalent US cents for completed calls. Total includes the critic, worker and any hint or referee calls. The x-axis is logarithmic." if guarded else "Worker and critic columns show estimated API-equivalent US cents for completed calls. The starter takes 147,734 cycles.", 9, muted)
    fig.savefig(out / "retention.png")
    plt.close(fig)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("config", type=Path)
    cfg = run_arms.load_config(parser.parse_args().config)
    guarded = {a.name for a in cfg.arms} == {"nanoclimb", "before-review", "after-review"} and all(a.patch for a in cfg.arms)
    if not guarded and ({a.name for a in cfg.arms} != {"strict","advisory"} or len({a.flags for a in cfg.arms}) != 1):
        raise SystemExit("Expected matching strict and advisory search settings")
    rows, _ = audit(cfg)
    if not rows:
        raise SystemExit("No finished trials yet")
    decisions = ledger(cfg)
    write_csv(cfg.out / "decisions.csv", decisions)
    series = [p for tier in TIERS for p in curves(rows, decisions, tier, score_key="retained")]
    write_csv(cfg.out / "retained_curves.csv", series)
    draw_trials(cfg.out, rows)
    for arm in cfg.arms:
        group = [r for r in rows if r["arm"] == arm.name]
        if group:
            print(arm.label, len(group), "trials", round(sum(r["spent_usd"] for r in group), 6), "USD equivalent")


if __name__ == "__main__":
    main()
