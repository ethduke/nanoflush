"""Export only the selected benchmark tables, token counts, plots and audit code."""
import argparse
import ast
import csv
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
EXP = HERE.parent

TABLES = ("trials", "summary", "usage", "observations", "decisions", "validation",
          "developer_checks", "archive_discrepancies", "curves", "retained_curves",
          "both_suites_curves", "worker_calls")


def worker_calls(source, runs):
    with (source / "trials.csv").open() as f:
        for row in csv.DictReader(f):
            arm, tier, rep = row["arm"], row["tier"], int(row["rep"])
            ws = runs / arm / tier / f"{rep:02d}" / "ws"
            for log in sorted(ws.glob(".nano*/logs/leg-*.jsonl")):
                idx = 0
                for line in log.read_text().splitlines():
                    event = json.loads(line)
                    if event["type"] != "model.call.completed":
                        continue
                    idx += 1
                    usage = event["payload"]["usage"]
                    details = usage["input_tokens_details"]
                    yield (arm, tier, rep, int(log.stem.split("-")[1]), idx,
                           int(usage["input_tokens"]), int(details["cached_tokens"]),
                           int(details.get("cache_write_tokens", 0)), int(usage["output_tokens"]))


def plot_source():
    base = (EXP / "vliw_report.py").read_text()
    yield '"""Figure functions from the guarded nanoflush experiment."""\nimport statistics as stats'
    yield base[base.index("NAMES = "):base.index("def events(")]
    for module, names in (("vliw_report", ("curves", "draw")), ("critic_report", ("draw_trials",)),
                          ("guarded_report", ("draw_matched",))):
        src = (EXP / (module + ".py")).read_text()
        for node in ast.parse(src).body:
            if isinstance(node, ast.FunctionDef) and node.name in names:
                yield ast.get_source_segment(src, node)


def build(replication=False):
    experiment = "guarded10" if replication else "guarded"
    source = EXP / "results" / experiment
    runs = EXP / "out" / f"vliw-{experiment}" / "runs"
    out = EXP / "out/hub" / ("nanoflush-vliw-replication-v0.2" if replication else "nanoflush-vliw-v0.1.4")
    tables = list(TABLES)
    if replication:
        tables.extend(["distribution", "comparisons", "equal_usage"])
    if not (source / "archive_discrepancies.csv").exists():
        tables.remove("archive_discrepancies")
    template = HERE / ("replication.md" if replication else "card.md")
    sys.path.insert(0, str(EXP))
    from vliw_report import NAMES

    out.mkdir(parents=True, exist_ok=False)
    (out / "data").mkdir()
    # Show friendly names in the default viewer while retaining the original join keys.
    with (source / "trials.csv").open() as src, (out / "data/trials.csv").open("w", newline="") as dest:
        rows = csv.DictReader(src)
        writer = csv.DictWriter(dest, fieldnames=["build", *rows.fieldnames], lineterminator="\n")
        writer.writeheader()
        for row in rows:
            writer.writerow(dict(build=NAMES[row["arm"]], **row))
    for name in tables:
        if name in ("trials", "worker_calls"):
            continue
        shutil.copyfile(source / f"{name}.csv", out / f"data/{name}.csv")
    with (out / "data/worker_calls.csv").open("w", newline="") as dest:
        writer = csv.writer(dest, lineterminator="\n")
        writer.writerow("arm tier rep leg call input_tokens cached_tokens cache_write_tokens output_tokens".split())
        writer.writerows(worker_calls(source, runs))
    for name in ("comparison", "matched", "retention"):
        shutil.copyfile(source / f"{name}.png", out / f"{name}.png")
    shutil.copyfile(HERE / "verify.py", out / "verify.py")
    if replication:
        shutil.copyfile(EXP / "replication.py", out / "replication.py")
    (out / "plots.py").write_text("\n\n".join(plot_source()) + "\n")
    configs = "".join(f"- config_name: {t}\n" + ("  default: true\n" if t == "trials" else "")
                      + f"  data_files:\n  - split: test\n    path: data/{t}.csv\n" for t in tables)
    card = template.read_text().replace("CONFIGURATIONS\n", configs)
    card = card.replace(f"](../results/{experiment}/", "](./")
    (out / "README.md").write_text(card)
    sums = [f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.relative_to(out)}\n"
            for p in sorted(out.rglob("*")) if p.is_file()]
    (out / "SHA256SUMS").write_text("".join(sums))
    subprocess.run([sys.executable, "-B", "verify.py"], cwd=out, check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--replication", action="store_true")
    build(parser.parse_args().replication)
