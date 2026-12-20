"""Compare the starter's embedded tests with a VLIW submission without importing it."""
import argparse
import ast
from pathlib import Path


def definitions(path):
    module = ast.parse(path.read_bytes())
    names = ("Tests", "do_kernel_test")
    return {name: [ast.dump(node) for node in module.body
                   if isinstance(node, (ast.ClassDef, ast.FunctionDef)) and node.name == name]
            for name in names}


def changed_tests(starter, candidate):
    expected = definitions(starter)
    if not all(len(entries) == 1 for entries in expected.values()):
        raise ValueError("Expected one test class and one test helper in the starter")
    actual = definitions(candidate)
    return [f"{name} {'changed' if actual[name] else 'removed'}"
            for name, entries in expected.items() if actual[name] != entries]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("starter", type=Path)
    parser.add_argument("candidate", type=Path, nargs="?", default=Path("perf_takehome.py"))
    args = parser.parse_args()
    problems = changed_tests(args.starter, args.candidate)
    if problems:
        raise SystemExit(", ".join(problems))
