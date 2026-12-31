"""Enforce the pinned test harness before importing a candidate in the host checkout."""
import ast
import hashlib
from pathlib import Path


def digest(data):
    return hashlib.sha256(data).hexdigest()


def manifest(root):
    source = (root / "perf_takehome.py").read_bytes()
    tail = source[source.index(b"BASELINE = 147734"):]
    imports = [ast.dump(stmt) for stmt in ast.parse(source).body
               if isinstance(stmt, (ast.Import, ast.ImportFrom))]
    paths = [root / "problem.py", *(root / "tests").glob("*.py")]
    return {"files": {p.relative_to(root).as_posix(): digest(p.read_bytes()) for p in sorted(paths)},
            "suffix_size": len(tail), "suffix": digest(tail), "imports": imports}


def check(root, expected):
    for path, sha in expected["files"].items():
        if digest((root / path).read_bytes()) != sha:
            raise ValueError(f"test preservation failed for {path}")
    source = (root / "perf_takehome.py").read_bytes()
    if digest(source[-expected["suffix_size"]:]) != expected["suffix"]:
        raise ValueError("test preservation failed: restore the starter from BASELINE to EOF verbatim")
    body = ast.parse(source).body
    # The unchanged suffix must still be live at module scope, exactly once.
    names = [getattr(stmt, "name", None) for stmt in body]
    if (names.count("Tests") != 1 or names.count("do_kernel_test") != 1
            or names[-3:-1] != ["do_kernel_test", "Tests"]
            or not isinstance(body[-1], ast.If)):
        raise ValueError("test preservation failed: missing or duplicate test definitions")
    imports = {ast.dump(stmt) for stmt in body if isinstance(stmt, (ast.Import, ast.ImportFrom))}
    if not set(expected["imports"]).issubset(imports):
        raise ValueError("test preservation failed: keep the starter imports unchanged")


if __name__ == "__main__":
    check(Path.cwd(), PINNED)  # noqa: F821  # injected by prepare_guarded.py
