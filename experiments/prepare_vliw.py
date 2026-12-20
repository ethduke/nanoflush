"""Export the pinned Anthropic task into an ignored directory without local edits."""
from pathlib import Path
import shutil
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
SOURCE = "https://github.com/anthropics/original_performance_takehome.git"
REVISION = "5452f74bd977807ac2e74f3d29432b9df6f25197"


def main():
    cache = HERE / "out/reference/anthropic"
    dest = HERE / "out/vliw-task"
    if not cache.exists():
        cache.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(["git", "clone", "--quiet", SOURCE, cache], check=True)
    with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
        root = Path(tmp)
        files = subprocess.check_output(
            ["git", "-C", cache, "ls-tree", "-r", "--name-only", REVISION], text=True
        )
        for name in files.splitlines():
            path = root / name
            path.parent.mkdir(exist_ok=True, parents=True)
            path.write_bytes(subprocess.check_output(["git", "-C", cache, "show", f"{REVISION}:{name}"]))
        shutil.copyfile(HERE / "eval_vliw.py", root / "eval_vliw.py")
        score = subprocess.check_output(["python3", "-B", "eval_vliw.py"], cwd=root, text=True)
        if score.strip() != "147734":
            raise SystemExit(f"Unexpected starter score {score!r}")
        if dest.exists():
            def contents(folder):
                return {f.relative_to(folder): f.read_bytes() for f in folder.rglob("*") if f.is_file()}

            if contents(root) == contents(dest):
                print(f"Starter already present at {dest}")
                return
            raise SystemExit(f"Existing task differs, move {dest} aside before preparing")
        shutil.copytree(root, dest)
    print(f"{REVISION} · 147734 cycles · {dest}")


if __name__ == "__main__":
    main()
