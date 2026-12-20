"""Exercise candidate review and replay on each experiment binary without inference."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

import run_arms


def main():
    here = Path(__file__).resolve().parent
    cfg = run_arms.load_config(here / 'arms.guarded.toml')
    for arm in cfg.arms:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            work = root / 'work'
            work.mkdir()
            (work / "solver.py").write_text("def answer(): return 42\ndef cycles(): return 1000\n")
            mock = root / "mock"
            shutil.copyfile(here.parent / 'tests/fixtures/mock_swarm_nanocode.py', mock)
            mock.chmod(0o700)
            env = dict(os.environ, NANOFLUSH_TEST_DUMP=temp, NANOFLUSH_TEST_VERIFIER="kill",
                       NANOFLUSH_TEST_SCRIPT='[[{"cycles":900}]]')
            command = [str(run_arms.arm_binary(cfg, arm)), "--cd", str(work), "--nc", str(mock),
                       "--keep", "solver.py", "--eval", """python3 -c 'import solver;print(solver.cycles())'""",
                       "--min", "--no-referee", "--yes", "--legs", "1", "--workers", "1"]
            if arm.name != "nanoclimb":
                command.extend(["--paired-reads", "4", "--verifier"])
            p = subprocess.run(command + ["Minimize cycles"], env=env, text=True, capture_output=True, timeout=30)
            if p.returncode:
                raise RuntimeError(p.stderr)
            state = next(work / d for d in run_arms.STATE_DIR_NAMES if (work / d).exists())
            history = [json.loads(line) for line in (state / "history.jsonl").read_text().splitlines()]
            gate, = [e for e in history if e.get("event") == "paired_gate"]
            assert len(gate['pairs']) == 4 and gate['passed']
            assert gate['verifier']['verdict'] == 'advisory' and gate['verifier']['replay']['evals'] == 1
            assert json.loads((state / 'state.json').read_text())['incumbent_score'] == 900
            print(arm.name, 'review and replay passed', flush=True)


if __name__ == "__main__":
    main()
