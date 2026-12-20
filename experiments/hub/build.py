"""Export only the selected benchmark tables, token counts, plots and audit code."""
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
SOURCE = EXP / "results/guarded"
OUT = EXP / "out/hub/nanoflush-vliw-v0.1.1"
TABLES = ("trials", "summary", "usage", "observations", "decisions", "validation",
          "developer_checks", "archive_discrepancies", "curves", "retained_curves",
          "both_suites_curves", "worker_calls")


def worker_calls():
    with (SOURCE / "trials.csv").open() as f:
        for row in csv.DictReader(f):
            arm, tier, rep = row["arm"], row["tier"], int(row["rep"])
            ws = EXP / "out/vliw-guarded/runs" / arm / tier / f"{rep:02d}" / "ws"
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


def build():
    sys.path.insert(0, str(EXP))
    from vliw_report import NAMES

    OUT.mkdir(parents=True, exist_ok=False)
    (OUT / "data").mkdir()
    # Show friendly names in the default viewer while retaining the original join keys.
    with (SOURCE / "trials.csv").open() as src, (OUT / "data/trials.csv").open("w", newline="") as dest:
        rows = csv.DictReader(src)
        writer = csv.DictWriter(dest, fieldnames=["build", *rows.fieldnames], lineterminator="\n")
        writer.writeheader()
        for row in rows:
            writer.writerow(dict(build=NAMES[row["arm"]], **row))
    for name in TABLES[1:-1]:
        shutil.copyfile(SOURCE / f"{name}.csv", OUT / f"data/{name}.csv")
    with (OUT / "data/worker_calls.csv").open("w", newline="") as dest:
        writer = csv.writer(dest, lineterminator="\n")
        writer.writerow("arm tier rep leg call input_tokens cached_tokens cache_write_tokens output_tokens".split())
        writer.writerows(worker_calls())
    for name in ("comparison", "matched", "retention"):
        shutil.copyfile(SOURCE / f"{name}.png", OUT / f"{name}.png")
    shutil.copyfile(HERE / "verify.py", OUT / "verify.py")
    (OUT / "plots.py").write_text("\n\n".join(plot_source()) + "\n")
    configs = "".join(f"- config_name: {t}\n" + ("  default: true\n" if t == "trials" else "")
                      + f"  data_files:\n  - split: test\n    path: data/{t}.csv\n" for t in TABLES)
    card = (HERE / "card.md").read_text().replace("CONFIGURATIONS\n", configs)
    (OUT / "README.md").write_text(card)
    sums = [f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.relative_to(OUT)}\n"
            for p in sorted(OUT.rglob("*")) if p.is_file()]
    (OUT / "SHA256SUMS").write_text("".join(sums))
    subprocess.run([sys.executable, "-B", "verify.py"], cwd=OUT, check=True)


if __name__ == "__main__":
    build()
