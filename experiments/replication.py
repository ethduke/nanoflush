"""Statistics for the independent three-session VLIW replication. No model access."""
from math import comb
from statistics import median, quantiles, stdev

ARMS = ("nanoclimb", "before-review", "after-review")
RC1 = ARMS[-1]


def sign_test(wins, losses):
    """Exact two-sided probability under equal win chances, conditional on non-ties."""
    n = wins + losses
    tail = sum(comb(n, k) for k in range(min(wins, losses) + 1))
    return min(1.0, 2 * tail / (2 ** n))


def holm(values):
    """Step-down family-wise adjustment, returned in the original order."""
    result = [0.] * len(values)
    last = 0.
    for k, i in enumerate(sorted(range(len(values)), key=values.__getitem__)):
        last = max(last, min(1., values[i] * (len(values) - k)))
        result[i] = last
    return result


def analyze(rows, steps, n=10):
    """Pair by launch group. No imputation across missing trials or unfinished sessions."""
    indexed = {(r["arm"], r["rep"]): r for r in rows}
    keys = {(arm, rep) for arm in ARMS for rep in range(1, n + 1)}
    if (len(rows) != len(keys) or indexed.keys() != keys or
            any(r["tier"] != "solo-3" or r["legs"] != 3 for r in rows)):
        raise ValueError(f"Expected {n} complete three-session trials per build")
    visits = {(r["arm"], r["rep"], r["leg"]): r for r in steps}
    if len(steps) != 3 * len(keys) or visits.keys() != {
            (*k, leg) for k in keys for leg in (1, 2, 3)}:
        raise ValueError("Incomplete or duplicate session records")
    cutoff = min(r["spent_usd"] for r in rows)
    groups = range(1, n + 1)
    matched = []
    for arm, rep in sorted(keys):
        item = indexed[arm, rep]
        records = [visits[arm, rep, i] for i in (1, 2, 3)]
        if (records[-1]["retained"] != item["final_score"] or
                records[-1]["both_suites"] != item["both_suites"] or
                round(records[-1]["cost_usd"], 9) != round(item["spent_usd"], 9)):
            raise ValueError(f"Session totals differ from trial {arm}/{rep}")
        eligible = [d for d in records if d["cost_usd"] <= cutoff]
        matched.append(dict(arm=arm, rep=rep, cutoff_usd=cutoff,
                            completed_sessions=len(eligible),
                            cycles=eligible[-1]["retained"] if eligible else 147734))
    budgets = {(r["arm"], r["rep"]): r["cycles"] for r in matched}
    distributions, comparisons = [], []
    for metric in ("final_score", "both_suites", "equal_usage"):
        scores = {
            arm: [budgets[arm, i] if metric == "equal_usage" else indexed[arm, i][metric]
                  for i in groups] for arm in ARMS
        }
        for arm, values in scores.items():
            q1, mid, q3 = quantiles(values, n=4, method="inclusive")
            wins = sum(v < min(scores[other][i] for other in ARMS if other != arm)
                       for i, v in enumerate(values))
            distributions.append(dict(metric=metric, arm=arm, n=n, best=min(values),
                                      q1=q1, median=mid, q3=q3, worst=max(values),
                                      sample_sd=round(stdev(values), 4), outright_wins=wins))
        pair = []
        for arm in ARMS[:-1]:
            diffs = [a-b for a, b in zip(scores[arm], scores[RC1])]
            wins, losses = sum(d > 0 for d in diffs), sum(d < 0 for d in diffs)
            reduction = 100 * (1 - median(scores[RC1]) / median(scores[arm]))
            pair.append(dict(metric=metric, reference=arm, rc1_wins=wins, ties=n-wins-losses,
                             rc1_losses=losses, median_reduction_pct=round(reduction, 5),
                             median_paired_cycles_saved=median(diffs),
                             sign_p=sign_test(wins, losses) if metric == "final_score" else ""))
        adjusted = holm([c["sign_p"] for c in pair]) if metric == "final_score" else ["", ""]
        for c, p in zip(pair, adjusted):
            comparisons.append(dict(**c, holm_p=p))
    return distributions, comparisons, matched


def draw_replication(out, rows, decisions, observed, style_module=None):
    """Plot independent trials, matched scores and usage. Numeric axes increase upwards."""
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt
    from matplotlib.ticker import FuncFormatter, MaxNLocator, NullLocator
    from matplotlib.lines import Line2D

    if style_module is None:
        import vliw_report as style_module
    COLORS, NAMES, SHAPES = style_module.COLORS, style_module.NAMES, style_module.SHAPES
    START, curves = style_module.START, style_module.curves
    n = len(rows) // len(ARMS)
    dist, comparisons, _ = analyze(rows, decisions, n)
    retained = list(curves(rows, decisions, "solo-3", "retained"))
    stop = retained[-1]["usd"]
    foreground, muted, grid, paper = "#102a39", "#486272", "#dae3e6", "#fcfcfb"
    plt.rcParams.update({"font.size": 10, "axes.spines.top": False, "axes.spines.right": False,
                         "axes.spines.left": False, "axes.spines.bottom": False,
                         "text.color": foreground, "axes.labelcolor": muted, "axes.titlecolor": foreground,
                         "xtick.color": muted, "ytick.color": muted, "axes.facecolor": paper})
    fig = plt.figure(figsize=(13.6, 8.3), dpi=155, facecolor=paper)
    fig.text(.06,.926,"VLIW replication    /    Three sessions per trial",size=21,weight="bold")
    fig.text(.061,.882,f"{n} new trials per build    ·    GPT-6 Luna    ·    One worker    ·    Four paired checks    ·    Advisory critic",
             color=muted, size=11)
    fig.legend(handles=[Line2D([], [], marker=SHAPES[a], color=COLORS[a], markeredgecolor="white",
                               markersize=9, lw=2.3, label=NAMES[a]) for a in ARMS],
               loc="upper left", bbox_to_anchor=(.054,.86), ncol=3, frameon=False, columnspacing=2, fontsize=11)
    left, right = [fig.add_axes([x,.415,.376,.292]) for x in (.091,.578)]
    low = min([r["final_score"] for r in rows] + [r["median"] for r in observed + retained])
    for ax in (left, right):
        ax.set_yscale("log")
        ax.set_yticks([v for v in (1000,2000,5000,10000,20000,50000,100000,START) if v >= low*.71])
        ax.set_ylim(low*.7,START*1.25)
        ax.yaxis.set_minor_locator(NullLocator())
        ax.yaxis.set_major_formatter(FuncFormatter(lambda v,_: f"{v:,.0f}"))
        ax.grid(axis="y",color=grid,lw=.85)
        ax.set_axisbelow(True)
        ax.tick_params(length=0,pad=6)
        ax.xaxis.set_major_locator(MaxNLocator(5))
        ax.xaxis.set_major_formatter(FuncFormatter(lambda v,_: f"{100*v:g}¢"))
        ax.set_xlabel("API-equivalent usage (US cents)",labelpad=10)
    left.set_ylabel("Cycles   /   lower is better", labelpad=9)
    left.set_title("Best score at equal usage",pad=25,loc="left",size=12,weight="bold")
    right.set_title("Final score of each saved program",pad=25,loc="left",size=12,weight="bold")
    left.text(0,1.045,"Median best worker score before review",transform=left.transAxes,color=muted,size=9)
    right.text(0,1.045,"Each large mark shows median usage and median cycles.",transform=right.transAxes,color=muted,size=9)
    left.set_xlim(0, stop*1.05)
    right.margins(x=.1)
    for arm in ARMS:
        pts = [r for r in observed if r["arm"] == arm]
        group = [r for r in rows if r["arm"] == arm]
        style = dict(color=COLORS[arm], marker=SHAPES[arm], edgecolors="white")
        left.step([p["usd"] for p in pts],[p["median"] for p in pts], where="post",color=COLORS[arm],lw=2.1)
        left.scatter(stop,pts[-1]["median"],s=74,**style,zorder=5)
        right.scatter([r["spent_usd"] for r in group],[r["final_score"] for r in group],
                      alpha=.50,s=52,linewidths=.35,**style)
        right.scatter(median(r["spent_usd"] for r in group), median(r["final_score"] for r in group),
                      s=148,linewidths=1.25,**style,zorder=5)
    xcols=(.061,.325,.50,.655,.798,.931)
    for j,(x,word) in enumerate(zip(xcols,("BUILD","MEDIAN CYCLES","MIDDLE 50%","BOTH SUITES","MEDIAN USE","WINS"))):
        fig.text(x,.278,word,ha="right" if j else "left",color=muted,size=9,weight="bold")
    def number(x):
        return f"{x:,.1f}".removesuffix(".0")
    for i,arm in enumerate(ARMS):
        result, both = [next(r for r in dist if r["arm"] == arm and r["metric"] == m)
                        for m in ("final_score","both_suites")]
        use = median(r["spent_usd"] for r in rows if r["arm"] == arm)
        values = (NAMES[arm], number(result["median"]), f'{result["q1"]:,.0f}–{result["q3"]:,.0f}',
                  number(both["median"]), f"{use*100:.2f}¢", f'{result["outright_wins"]} / {n}')
        y = .233 - i*.049
        fig.add_artist(Line2D([.06,.94],[y+.031]*2,transform=fig.transFigure,lw=.7,color=grid))
        for j,(x,value) in enumerate(zip(xcols,values)):
            fig.text(x,y,value,ha="right" if j else "left",color=foreground if j else COLORS[arm],
                     size=11,weight="bold" if j in (0,1) else "normal")
    fig.text(.06,.075,"A win requires fewer cycles than both other builds. “Both suites” shows the median for the last programs that passed both checks.",size=9,color=muted)
    fig.text(.06,.045,f"Curves stop at {stop*100:.3f}¢. The cycle scale is logarithmic. Usage includes completed calls across all roles.",size=9,color=muted)
    fig.savefig(out/"comparison.png")
    plt.close(fig)

    # Use a common row for each launch group. Never join points across independent runs.
    fig = plt.figure(figsize=(13.6, 7.8), dpi=155, facecolor=paper)
    fig.text(.06,.921,"How often did RC1 finish ahead?",size=21,weight="bold")
    fig.text(.061,.877,"Each row is a new group of three trials. Fewer cycles are better. Bold values mark the lowest cycle count.",size=10.5,color=muted)
    xcols = (.062,.23,.38,.53,.748,.937)
    for j,(x,title) in enumerate(zip(xcols,("GROUP",*(NAMES[a] for a in ARMS),"RC1 vs NanoClimb","RC1 vs RC0"))):
        fig.text(x,.797,title,weight="bold",size=10.5,ha="right" if j else "left",color=COLORS[ARMS[j-1]] if j in (1,2,3) else muted)
    for rep in range(1,n+1):
        y=.742-(rep-1)*.495/max(1,n-1)
        if rep%2:
            fig.add_artist(plt.Rectangle((.05,y-.016),.9,.05,transform=fig.transFigure,facecolor="#f0f4f5",edgecolor="none",zorder=-1))
        fig.text(xcols[0],y,f"{rep:02d}",size=11,color=muted)
        group = {r["arm"]:r for r in rows if r["rep"]==rep}
        best = min(r["final_score"] for r in group.values())
        rc1 = group[RC1]["final_score"]
        for j,arm in enumerate(ARMS):
            row = group[arm]
            final = row["final_score"]
            fail = "*" if row["developer_tests"] != "passed" else ""
            fig.text(xcols[j+1],y,f"{final:,.0f}{fail}",size=11,ha="right",weight="bold" if final==best else "normal")
            if arm != RC1:
                delta = 100*(rc1/final-1)
                label = "Tie" if not delta else f"{abs(delta):,.1f}% " + ("fewer" if delta<0 else "more")
                fig.text(xcols[j+4],y,label,size=10.5,ha="right",color=("#00765B" if delta<0 else "#994720" if delta else muted))
    for x,c in zip((.06,.53),comparisons[:2]):
        fig.text(x,.144, f'RC1 vs {NAMES[c["reference"]]}     {c["rc1_wins"]} wins    /    {c["ties"]} ties    /    {c["rc1_losses"]} losses',
                 weight="bold",size=11)
    fig.text(.06,.073,"Percentages compare RC1 with the other build in that group. The starting program took 147,734 cycles.",color=muted,size=9)
    note = "* The program passed benchmark checks but failed an additional developer check." if any(r["developer_tests"]!="passed" for r in rows) else "All final programs passed the benchmark and developer checks."
    fig.text(.06,.044,note,color=muted,size=9)
    fig.savefig(out/"retention.png")
    plt.close(fig)
