"""Run sixteen sessions against immutable checkpoints or replay retained scores."""

import json
from pathlib import Path
from statistics import median
from typing import NamedTuple


SESSIONS = 16
REPORT = Path(__file__).parent / "results/long-runs"


def valid_score(value):
    return type(value) is int and value > 0


class Checkpoint(NamedTuple):
    cycles: int
    session: int


def run(start, strategy, step):
    """step(parent, number) returns verified retained cycles for a fresh copy.

    Session zero identifies the seed. The caller stores snapshots by session
    number, so siblings can read the same parent without sharing edits.
    """
    if strategy not in ("rc2", "rc2-fork", "independent") or not valid_score(start):
        raise ValueError("invalid schedule or seed")
    seed = parent = best = Checkpoint(start, 0)
    width = 4 if strategy == "rc2-fork" else 1
    history = []
    for offset in range(0, SESSIONS, width):
        if offset == 8 and strategy == "independent":
            parent = seed
        choices = []
        for number in range(offset + 1, offset + width + 1):
            score = step(parent, number)
            if not valid_score(score) or score > parent.cycles:
                raise ValueError(f"invalid retained score in session {number}")
            choices.append(Checkpoint(score, number))
        parent = min(choices)
        best = min(best, parent)
        history.append(best.cycles)
    return history


def replay(strategy, scores):
    if not isinstance(scores, list) or len(scores) != SESSIONS + 1:
        raise ValueError("expected seed and sixteen scores")
    history = run(scores[0], strategy, lambda parent, number: scores[number])
    return history[len(history) // 2 - 1], history[-1]


def halves(strategy, first, second):
    if strategy not in ("rc2", "independent") or any(
        not isinstance(part, list) or len(part) != 9 or not valid_score(part[0])
        for part in (first, second)
    ):
        raise ValueError("expected two eight-session halves")
    if second[0] != (first[0] if strategy == "independent" else first[-1]):
        raise ValueError("wrong second start")
    return replay(strategy, first + second[1:])


def require_keys(obj, keys):
    if not isinstance(obj, dict) or set(obj) != set(keys):
        raise ValueError(f"expected keys {keys}")


def summarize(data):
    require_keys(data, ("fork1", "fork2", "fork3", "restart"))
    forks = []
    for key in ("fork1", "fork2", "fork3"):
        group = data[key]
        require_keys(group, ("rc2", "rc2-fork"))
        sequential = replay("rc2", group["rc2"])[1]
        fork = replay("rc2-fork", group["rc2-fork"])[1]
        start = group["rc2"][0]
        if start != group["rc2-fork"][0]:
            raise ValueError("unmatched starts")
        forks.append((start, sequential, fork, fork - sequential))

    group = data["restart"]
    require_keys(group, ("rc2", "independent"))
    restarts = []
    for name in ("rc2", "independent"):
        pair = group[name]
        if not isinstance(pair, list) or len(pair) != 2:
            raise ValueError("expected two halves")
        midpoint, final = halves(name, *pair)
        restarts.append((name, midpoint, pair[1][-1], final, midpoint - final))
    if group["rc2"][0][0] != group["independent"][0][0]:
        raise ValueError("unmatched restart seeds")
    return forks, restarts


def results():
    forks, restarts = summarize(json.loads((REPORT / "scores.json").read_text()))
    for row in forks:
        print(*row)
    print("Median extra cycles for forks", median(row[-1] for row in forks))
    for name, midpoint, raw, final, _ in restarts:
        print(name, "midpoint", midpoint, "raw", raw, "retained", final)


if __name__ == "__main__":
    results()
