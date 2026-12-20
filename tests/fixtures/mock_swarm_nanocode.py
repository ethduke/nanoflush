#!/usr/bin/env python3
"""Mock `nanocode` for the archive, merge-leg and verifier tests (sample `solver.py` repo).

`NANOFLUSH_TEST_DUMP`     directory where each worker turn records what it saw.
`NANOFLUSH_TEST_SCRIPT`   JSON list with one entry per leg; each entry is a list of steps:
    {"cycles": 900, "mech": "label", "answer": 42,   write a candidate and evaluate it
     "note": "text"}                                 ("note" becomes its first comment line)
    {"merge_minus": 100, "mech": "label"}            candidate = best of seed and
                                                     kit/merge_parent, minus 100 cycles
`NANOFLUSH_TEST_VERIFIER` reply of the adversarial verifier: keep | kill | garbage | fail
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


def emit(seq, kind, payload):
    print(
        json.dumps({"protocol_version": 1, "request_id": "req-swarm", "seq": seq, "type": kind, "payload": payload}),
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


def cycles_in(path):
    return int(re.search(r"return (\d+)\s*$", open(path).read()).group(1))


emit(1, "input.accepted", {"session_id": "sess-swarm", "turn_id": "t1", "item_id": "i1", "kind": "prompt"})

if "You are the adversarial verifier" in prompt:
    call = bump("verifier_calls")
    open(os.path.join(dump, f"verifier-prompt-{call}.txt"), "w").write(prompt)
    reply = os.environ.get("NANOFLUSH_TEST_VERIFIER", "keep")
    if reply == "fail":
        sys.exit(3)
    text = {
        "keep": '{"verdict": "keep", "reason": "gain is consistent across pairs"}',
        "kill": 'Thinking it over.\n{"verdict": "kill", "reason": "change only touches a comment"}',
        "garbage": "I think this is probably fine.",
    }[reply]
    emit(2, "assistant.message", {"model_call_index": 1, "text": text})
    emit(3, "model.call.completed", {"call_index": 1, "model": "claude-opus-5-5", "usage": {"input_tokens": 100, "output_tokens": 10, "cost": 0.03}})
    emit(4, "run.completed", {"status": "completed", "cost_usd": 0.03})
    sys.exit(0)

leg = bump("legs")
open(os.path.join(dump, f"prompt-{leg}.txt"), "w").write(prompt)
kit = {}
for root, _dirs, files in os.walk("kit"):
    for name in files:
        path = os.path.join(root, name)
        kit[os.path.relpath(path, "kit")] = open(path).read()
json.dump(kit, open(os.path.join(dump, f"kit-{leg}.json"), "w"))
json.dump({"seed_cycles": cycles_in("solver.py")}, open(os.path.join(dump, f"seed-{leg}.json"), "w"))

script = json.loads(os.environ["NANOFLUSH_TEST_SCRIPT"])
steps = script[leg] if leg < len(script) else []
seq = 2
for step in steps:
    if step.get("delay"):
        time.sleep(step["delay"])
    if step.get("python_alias"):
        for name in ("python", "python3"):
            subprocess.run([name, "-c", "import sys; assert sys.version_info.major == 3"], check=True)
        open(os.path.join(dump, "python-ok"), "w").close()
    if step.get("repair"):
        assert "--resume" in args and "Final repair window" in prompt and "wrong answer" in prompt
        assert "return 41" in open("solver.py").read()
        open(os.path.join(dump, "resumed"), "w").close()
    if "merge_minus" in step:
        cycles = min(cycles_in("solver.py"), cycles_in("kit/merge_parent/solver.py")) - step["merge_minus"]
    else:
        cycles = step["cycles"]
    if not step.get("untouched"):
        open("solver.py", "w").write(
            f"# {step.get('note', 'candidate')}\n"
            f"def answer():\n    return {step.get('answer', 42)}\n\ndef cycles():\n    return {cycles}\n"
        )
    if step.get("indent"):
        source = open("solver.py").read().replace("    return", "        return")
        open("solver.py", "w").write(source)
    if step.get("draft"):
        continue
    cmd = ["nanoclimb-eval"]
    if step.get("override"):
        cmd.append("solver.py")
    if step.get("mech") is not None:
        cmd += ["--mechanism", step["mech"]]
    res = subprocess.run(cmd, capture_output=True, text=True)
    with open(os.path.join(dump, "evals.log"), "a") as log:
        log.write(json.dumps({"leg": leg, "cycles": cycles, "rc": res.returncode, "stderr": res.stderr.strip()}) + "\n")
    emit(seq, "tool.call", {"call_id": f"c{seq}", "tool": "Bash", "arguments": {"command": "nanoclimb-eval"}, "model_call_index": 1})
    seq += 1
    if step.get("wait"):
        time.sleep(30)
emit(seq, "model.call.completed", {"call_index": 1, "model": "claude-opus-5-5", "usage": {"input_tokens": 500, "output_tokens": 50, "cost": 0.25}})
emit(seq + 1, "run.completed", {"status": "completed", "cost_usd": 0.25})
