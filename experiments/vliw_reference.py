"""Reproduce the VLIW cost checkpoints from Paradigm's experimental-runs-v1 ZIP."""
import argparse
import csv
import gzip
import hashlib
import json
import statistics
import zipfile
from pathlib import Path

SHA256 = "8bece3894ca4191442431cd66759ecef80fea520efbfba133fe260417910b19d"
STUDY = "04-v4-scaling-law-opus55"
COHORTS = {1: [f"SS{i:02}" for i in range(1, 21)], 4: [f"W04_{i:02}" for i in range(1, 9)]}
BUDGETS = (20, 30, 40, 50, 60, 70, 80, 90, 100)


def read_release(path):
    with path.open("rb") as f:
        if hashlib.file_digest(f, "sha256").hexdigest() != SHA256:
            raise SystemExit("Expected the original experimental-runs-v1 archive")
    traces = {name: [] for names in COHORTS.values() for name in names}
    with zipfile.ZipFile(path) as z, z.open("experimental-runs/unified/evaluations.jsonl.gz") as raw:
        for e in map(json.loads, gzip.open(raw)):
            if e["study_id"] == STUDY and e["unit_id"] in traces and e["is_valid"]:
                traces[e["unit_id"]].append((e["cumulative_cost_usd"], e["score"], e["leg"]))
    if not all(traces.values()):
        raise SystemExit("Missing VLIW runs")
    return traces


def checkpoints(traces):
    for workers, names in COHORTS.items():
        for budget in BUDGETS:
            scores, legs = [], []
            for name in names:
                events = [(s, leg) for cost, s, leg in traces[name] if cost <= budget]
                scores.append(min([147734] + [s for s, _ in events]))
                legs.append(len({leg for _, leg in events}))
            low, median, high = statistics.quantiles(scores, n=4, method="inclusive")
            yield dict(workers=workers, usd=budget, runs=len(names), q25=low,
                       median=median, q75=high, median_legs_with_evals=statistics.median(legs),
                       below_950=sum(s < 950 for s in scores))


def plot(rows, out):
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt

    fig, ax = plt.subplots(figsize=(9, 5), dpi=165)
    fig.subplots_adjust(left=.1, right=.81, top=.77, bottom=.2)
    fig.text(.07, .9, "One relay leads at early VLIW budgets", weight="bold", fontsize=17)
    fig.text(.07, .835, "Published NanoClimb runs  /  Opus 5.5 high  /  Median cycles, lower is better",
             color="#455568", fontsize=10)
    for k, color in [(1, "#006a63"), (4, "#9d4815")]:
        group = [r for r in rows if r["workers"] == k]
        x = [r["usd"] for r in group]
        y = [r["median"] for r in group]
        ax.fill_between(x, [r["q25"] for r in group], [r["q75"] for r in group],
                        color=color, alpha=.13, linewidth=0)
        ax.plot(x, y, color=color, marker="o", ms=5, lw=2)
        ax.text(102, y[-1], f"{k} worker{'s' if k > 1 else ''}\nn = {len(COHORTS[k])}",
                color=color, va="center", weight="bold", fontsize=10)
        for cost in (20, 40, 80):
            score = y[x.index(cost)]
            ax.annotate(f"{score:g}", (cost, score), xytext=(0, 9 if k == 4 else -16),
                        textcoords="offset points", ha="center", color=color, weight="bold")
    ax.set_xticks(BUDGETS, [f"${n}" for n in BUDGETS])
    ax.set_xlim(18, 101)
    ax.set_ylim(882, 995)
    ax.grid(axis="y", color="#dde4ea")
    ax.set_axisbelow(True)
    ax.spines[:].set_visible(False)
    ax.tick_params(length=0, colors="#455568", pad=5)
    fig.text(.07, .085, "Shared model spend per run  ·  Bands show the middle 50% of runs at each budget.",
             fontsize=9, color="#455568")
    fig.text(.07, .04, "Source  ·  Paradigm experimental-runs-v1  /  SS01–20 and W04_01–08  /  Historical data only",
             fontsize=8, color="#455568")
    fig.savefig(out / "reference.png")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    args = parser.parse_args()
    out = Path(__file__).resolve().parent / "out/reference"
    out.mkdir(parents=True, exist_ok=True)
    rows = list(checkpoints(read_release(args.archive)))
    with (out / "reference.csv").open("w", newline="") as handle:
        writer = csv.DictWriter(handle, fieldnames=list(rows[0]))
        writer.writeheader()
        writer.writerows(rows)
    plot(rows, out)
    print(out)
