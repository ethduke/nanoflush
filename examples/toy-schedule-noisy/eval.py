#!/usr/bin/env python3
"""Noisy variant of the toy-schedule verifier (`examples/toy-schedule/eval.py`).

Same task, same simulator, same correctness checks. The only difference is the printed score:
the true cycle count for n=64 is multiplied by seeded Gaussian jitter, so two evaluations of the
same `schedule.py` print different numbers. It exists so promotion rules can be tested against an
evaluator whose single reads cannot be trusted.

Environment:
  NANOFLUSH_NOISE_PCT      one standard deviation of the jitter, in percent of the score (default 2.0)
  NANOFLUSH_NOISE_SEED     makes the jitter reproducible; unset = fresh OS entropy on every call
  NANOFLUSH_NOISE_COUNTER  path of a call-counter file outside the evaluated tree. With a seed, call
                           number n draws from Random("<seed>:<n>"), so a fixed seed plus a fresh
                           counter file replays the same sequence of reads. Without a counter file a
                           fixed seed prints the same jittered score on every call.

The true cycle count is never printed: a worker sees only what a noisy evaluator would show.
"""

import os
import random
import sys
import schedule

MASK32 = 0xFFFF_FFFF
NUM_REGS = 32
TEST_SIZES = (16, 37, 64)


def simulate(bundles: list[list[tuple]], mem_in: list[int]) -> list[int]:
    if not isinstance(bundles, list) or len(bundles) > 10_000:
        raise ValueError("schedule must be a list of at most 10,000 cycle bundles")
    n = len(mem_in)
    mem_out = [None] * n
    regs = [0] * NUM_REGS
    ready_at = [0] * NUM_REGS

    for cycle, bundle in enumerate(bundles):
        if not isinstance(bundle, (list, tuple)):
            raise ValueError(f"cycle {cycle}: bundle must be a list or tuple")
        alu_used = 0
        mem_used = 0
        pending_writes: list[tuple[int, int, int]] = []
        written_this_cycle: set[int] = set()

        for op in bundle:
            kind = op[0]
            if kind == "LOAD":
                _, dst, idx = op
                mem_used += 1
                if not (0 <= dst < NUM_REGS and 0 <= idx < n):
                    raise ValueError(f"cycle {cycle}: out-of-range LOAD {op}")
                if dst in written_this_cycle:
                    raise ValueError(f"cycle {cycle}: duplicate register write r{dst}")
                written_this_cycle.add(dst)
                pending_writes.append((dst, mem_in[idx] & MASK32, cycle + 2))
            elif kind == "STORE":
                _, idx, src = op
                mem_used += 1
                if not (0 <= src < NUM_REGS and 0 <= idx < n):
                    raise ValueError(f"cycle {cycle}: out-of-range STORE {op}")
                if cycle < ready_at[src]:
                    raise ValueError(f"cycle {cycle}: r{src} read before LOAD latency elapsed")
                mem_out[idx] = regs[src]
            elif kind in ("MUL", "ADD"):
                _, dst, src, imm = op
                alu_used += 1
                if not (0 <= dst < NUM_REGS and 0 <= src < NUM_REGS and isinstance(imm, int)):
                    raise ValueError(f"cycle {cycle}: invalid ALU op {op}")
                if cycle < ready_at[src]:
                    raise ValueError(f"cycle {cycle}: r{src} read before value ready")
                if dst in written_this_cycle:
                    raise ValueError(f"cycle {cycle}: duplicate register write r{dst}")
                written_this_cycle.add(dst)
                val = (regs[src] * imm) & MASK32 if kind == "MUL" else (regs[src] + imm) & MASK32
                pending_writes.append((dst, val, cycle + 1))
            else:
                raise ValueError(f"cycle {cycle}: unknown opcode {kind!r}")

        if alu_used > 2:
            raise ValueError(f"cycle {cycle}: {alu_used} ALU ops exceeds 2-ALU limit")
        if mem_used > 1:
            raise ValueError(f"cycle {cycle}: {mem_used} MEM ops exceeds 1-MEM limit")

        for dst, val, avail in pending_writes:
            regs[dst] = val
            ready_at[dst] = avail

    if any(v is None for v in mem_out):
        raise ValueError("not all output slots were written by STORE")
    return [int(v) for v in mem_out]


def next_call_index() -> int:
    """Reads and advances the optional call counter (sequential evaluations only)."""
    counter_path = os.environ.get("NANOFLUSH_NOISE_COUNTER")
    if not counter_path:
        return 0
    try:
        with open(counter_path, encoding="utf-8") as handle:
            index = int(handle.read().strip() or "0")
    except (FileNotFoundError, ValueError):
        index = 0
    with open(counter_path, "w", encoding="utf-8") as handle:
        handle.write(f"{index + 1}\n")
    return index


def jitter_factor() -> float:
    sigma = float(os.environ.get("NANOFLUSH_NOISE_PCT", "2.0")) / 100.0
    seed = os.environ.get("NANOFLUSH_NOISE_SEED")
    if seed is None:
        noise_rng = random.Random()
    else:
        noise_rng = random.Random(f"{seed}:{next_call_index()}")
    return max(0.01, 1.0 + noise_rng.gauss(0.0, sigma))


def main() -> int:
    rng = random.Random(0xC11B_2026)
    n64_cycles = 0
    for n in TEST_SIZES:
        data = [rng.randrange(0, 1 << 31) for _ in range(n)]
        expected = [(((x * 17 + 29) & MASK32) * 3 + 7) & MASK32 for x in data]
        bundles = schedule.build_schedule(n)
        actual = simulate(bundles, data)
        if actual != expected:
            print(f"verification failed on n={n}", file=sys.stderr)
            return 1
        if n == 64:
            n64_cycles = len(bundles)

    print(f"NANOCLIMB_SCORE={n64_cycles * jitter_factor():.3f}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
