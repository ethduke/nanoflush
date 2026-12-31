"""Run sixteen sessions against immutable checkpoints or replay retained scores."""

import json
from pathlib import Path
from statistics import median
from typing import NamedTuple


class Checkpoint(NamedTuple):
    cycles: int
    session: int


def run(start, strategy, step):
    """step(parent, number) returns verified retained cycles for a fresh copy.

    Session zero identifies the seed. The caller stores snapshots by session
    number, so siblings can read the same parent without sharing edits.
    """
    if strategy not in ("rc2", "rc2-fork", "independent") or start <= 0:
        raise ValueError("invalid schedule or seed")
    seed = parent = best = Checkpoint(start, 0)
    width = 4 if strategy == "rc2-fork" else 1
    history = []
    for offset in range(0, 16, width):
        if offset == 8 and strategy == "independent":
            parent = seed
        choices = []
        for number in range(offset + 1, offset + width + 1):
            score = step(parent, number)
            if type(score) is not int or not 0 < score <= parent.cycles:
                raise ValueError(f"invalid retained score in session {number}")
            choices.append(Checkpoint(score, number))
        parent = min(choices)
        best = min(best, parent)
        history.append(best.cycles)
    return history


def replay(strategy, scores):
    if len(scores) != 17:
        raise ValueError("expected seed and sixteen scores")
    history = run(scores[0], strategy, lambda parent, number: scores[number])
    return history[len(history) // 2 - 1], history[-1]


def halves(strategy, first, second):
    if strategy not in ("rc2", "independent") or len(first) != 9 or len(second) != 9:
        raise ValueError("expected two eight-session halves")
    if second[0] != (first[0] if strategy == "independent" else first[-1]):
        raise ValueError("wrong second start")
    return replay(strategy, first + second[1:])


def results():
    path = Path(__file__).parent / "results/long-runs/scores.json"
    data = json.loads(path.read_text())
    gaps = []
    for key in ("fork1", "fork2", "fork3"):
        group = data[key]
        if group["rc2"][0] != group["rc2-fork"][0]:
            raise ValueError("unmatched starts")
        sequential = replay("rc2", group["rc2"])[1]
        fork = replay("rc2-fork", group["rc2-fork"])[1]
        gaps.append(fork - sequential)
        print(group["rc2"][0], sequential, fork, gaps[-1])
    print("Median extra cycles for forks", median(gaps))
    for name, pair in data["restart"].items():
        midpoint, final = halves(name, *pair)
        print(name, "midpoint", midpoint, "raw", pair[1][-1], "retained", final)


if __name__ == "__main__":
    results()
