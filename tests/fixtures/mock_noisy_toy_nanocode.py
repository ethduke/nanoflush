#!/usr/bin/env python3
"""Mock `nanocode` worker for the noisy toy-schedule example (`examples/toy-schedule-noisy`).

`NANOFLUSH_TEST_WORKER_MODE` selects what the "agent" does in its one turn:
  noop  append a comment to `schedule.py` (no functional change) and re-read the score six times,
        the way a worker re-rolls a noisy evaluator until a read looks like an improvement
  real  replace `schedule.py` with a genuinely shorter schedule (5 cycles per item instead of 7)
"""
import json
import os
import subprocess
import sys

args = sys.argv[1:]
os.chdir(args[args.index("-C") + 1])
sys.stdin.read()


def emit(seq, kind, payload):
    print(
        json.dumps({"protocol_version": 1, "request_id": "req-noisy", "seq": seq, "type": kind, "payload": payload}),
        flush=True,
    )


def run_eval():
    subprocess.run(["nanoclimb-eval"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


emit(1, "input.accepted", {"session_id": f"s-{os.getpid()}", "turn_id": "t1", "item_id": "i1", "kind": "prompt"})

mode = os.environ["NANOFLUSH_TEST_WORKER_MODE"]
if mode == "noop":
    with open("schedule.py", "a", encoding="utf-8") as handle:
        handle.write("\n# retuned (no functional change)\n")
    for _ in range(6):
        run_eval()
elif mode == "real":
    # ((x * 17 + 29) * 3 + 7) == x * 51 + 94 (mod 2**32): two ALU ops per item instead of four.
    with open("schedule.py", "w", encoding="utf-8") as handle:
        handle.write(
            "def build_schedule(n_items):\n"
            "    bundles = []\n"
            "    for i in range(n_items):\n"
            "        bundles.append([('LOAD', 0, i)])\n"
            "        bundles.append([])\n"
            "        bundles.append([('MUL', 0, 0, 51)])\n"
            "        bundles.append([('ADD', 0, 0, 94)])\n"
            "        bundles.append([('STORE', i, 0)])\n"
            "    return bundles\n"
        )
    run_eval()
else:
    raise SystemExit(f"unknown NANOFLUSH_TEST_WORKER_MODE={mode!r}")

emit(2, "model.call.completed", {"call_index": 1, "model": "claude-opus-5-5", "usage": {"input_tokens": 500, "output_tokens": 50, "cost": 0.25}})
emit(3, "run.completed", {"status": "completed", "cost_usd": 0.25})
