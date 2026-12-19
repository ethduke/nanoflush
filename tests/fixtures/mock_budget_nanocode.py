#!/usr/bin/env python3
"""Mock `nanocode` worker for the leg-budget and eval-budget tests (sample `solver.py` repo).

`NANOFLUSH_TEST_DUMP` names a directory where each turn records what it saw and did.
`NANOFLUSH_TEST_WORKER_MODE` selects the behaviour of every turn (fresh or `--resume`):
  step    one improving candidate, one evaluation, then wrap up
  greedy  up to eight improving candidates, one evaluation each, in a single turn
  sleep   one evaluation, then idle for a minute
"""
import json
import os
import re
import subprocess
import sys
import time

args = sys.argv[1:]
os.chdir(args[args.index("-C") + 1])
prompt = sys.stdin.read()
dump = os.environ["NANOFLUSH_TEST_DUMP"]
mode = os.environ["NANOFLUSH_TEST_WORKER_MODE"]


def emit(seq, kind, payload):
    print(
        json.dumps({"protocol_version": 1, "request_id": "req-budget", "seq": seq, "type": kind, "payload": payload}),
        flush=True,
    )


def bump(name):
    path = os.path.join(dump, name)
    try:
        value = int(open(path).read())
    except (FileNotFoundError, ValueError):
        value = 0
    open(path, "w").write(str(value + 1))
    return value


def current_cycles():
    return int(re.search(r"return (\d+)\s*$", open("solver.py").read()).group(1))


def try_candidate(cycles):
    open("solver.py", "w").write(f"def answer():\n    return 42\n\ndef cycles():\n    return {cycles}\n")
    res = subprocess.run(["nanoclimb-eval"], capture_output=True, text=True)
    with open(os.path.join(dump, "evals.log"), "a") as log:
        log.write(json.dumps({"cycles": cycles, "rc": res.returncode, "stderr": res.stderr.strip()}) + "\n")
    return res.returncode


emit(1, "input.accepted", {"session_id": "sess-budget", "turn_id": "t1", "item_id": "i1", "kind": "prompt"})
if "numeric stretch goal" in prompt:
    emit(2, "assistant.message", {"model_call_index": 1, "text": json.dumps({"target": 60, "direction": "below"})})
    emit(3, "run.completed", {"status": "completed", "cost_usd": 0.01})
    sys.exit(0)

turn = bump("turns")
open(os.path.join(dump, f"prompt-{turn}.txt"), "w").write(prompt)
with open(os.path.join(dump, "turns.log"), "a") as log:
    log.write(json.dumps({"turn": turn, "resumed": "--resume" in args}) + "\n")

seq = 2
steps = {"step": 1, "greedy": 8, "sleep": 1}[mode]
for _ in range(steps):
    try_candidate(current_cycles() - 50)
    emit(seq, "tool.call", {"call_id": f"c{seq}", "tool": "Bash", "arguments": {"command": "nanoclimb-eval"}, "model_call_index": 1})
    seq += 1
if mode == "sleep":
    time.sleep(60)
emit(seq, "model.call.completed", {"call_index": 1, "model": "claude-opus-5-5", "usage": {"input_tokens": 500, "output_tokens": 50, "cost": 0.25}})
emit(seq + 1, "run.completed", {"status": "completed", "cost_usd": 0.25})
