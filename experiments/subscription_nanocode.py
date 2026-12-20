#!/usr/bin/env python3
"""Launch the VLIW pilot only with nanocode's own ChatGPT login and standard Luna."""
import json
import os
from pathlib import Path
import sys


def check_auth():
    home = Path(os.environ.get("NANOCODE_HOME") or Path.home() / ".nanocode")
    try:
        auth = json.loads((home / "auth.json").read_text())
    except (OSError, ValueError):
        raise SystemExit("No usable nanocode login. Run /login codex in nanocode.") from None
    if (auth.get("auth_mode") != "chatgpt" or not auth.get("tokens", {}).get("access_token")
            or auth.get("OPENAI_API_KEY")):
        raise SystemExit("A ChatGPT-only nanocode login is required.")


def main():
    binary = Path(__file__).resolve().parent / "out/bin/nanocode-metered"
    check_auth()
    args = sys.argv[1:]
    if args == ["--check"]:
        print("ChatGPT login present locally. No inference or token validity check performed.")
        return
    if args[:1] != ["exec"]:
        sys.exit("Expected nanocode exec.")
    # Accept only the arguments the three runners use. Do not allow gateway,
    # service tier, home, provider, alternate model or paid tool overrides.
    flags = {"--json", "--no-subagents", "--ephemeral", "--no-codesign", "--no-tempo-tools"}
    options = {"-C", "--resume", "--model", "--thinking"}
    it = iter(args[1:])
    seen = {}
    for key in it:
        if key in flags:
            continue
        if key not in options or key in seen:
            sys.exit("Unexpected subscription runner option.")
        value = next(it, "")
        if not value or value.startswith("-"):
            sys.exit("Missing option value.")
        seen[key] = value
    if seen.get("--model") != "gpt-6-luna" or "--no-subagents" not in args:
        sys.exit("Expected gpt-6-luna with subagents disabled.")
    if "--no-tempo-tools" not in args:
        args.append("--no-tempo-tools")
    if not binary.is_file():
        sys.exit("Run experiments/build_metered.sh first.")
    # In this version --json would be consumed as the positional prompt.
    # The patched event printer takes its mode from the environment instead.
    args = [a for a in args if a != "--json"]
    args.extend(["--hedge-cap-percent", "0"])
    args.extend(["--harness", "codex", "--tier", "standard"])
    env = {k: os.environ[k] for k in ("HOME", "PATH", "LANG", "LC_ALL", "USER", "TMPDIR",
           "NANOCODE_HOME", "NANOCLIMB_WORKER_SLOT", "NC_WORKER_SLOT", "GIT_CEILING_DIRECTORIES")
           if k in os.environ}
    env.update(NANOFLUSH_JSON_EVENTS="1", NANOCODE_SKIP_VERSION_CHECK="1", NANOCODE_TELEMETRY="off")
    os.execve(binary, [binary, *args], env)


if __name__ == "__main__":
    main()
