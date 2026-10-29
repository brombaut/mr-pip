#!/usr/bin/env python3
"""Opt-in live test of the real binary and configured OpenCode inference route."""
import argparse
import os
from pathlib import Path
import secrets
import subprocess
import sys


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--live", action="store_true", required=True,
        help="Allow two real inference requests, consuming configured provider quota.",
    )
    parser.add_argument("--binary", type=Path, default=Path("target/debug/hey-ben"))
    args = parser.parse_args()
    binary = args.binary.resolve()
    if not binary.is_file():
        print("Build the binary first: cargo build --locked", file=sys.stderr)
        return 1
    marker = "hey_ben_live_" + secrets.token_hex(6)
    prompts = (
        f"Remember the code {marker} for my next question. Reply exactly HEY_BEN_FIRST_OK.\n"
        "What code did I ask you to remember? Reply with only the code.\n"
    )
    env = dict(os.environ)
    env.pop("ANTHROPIC_API_KEY", None)
    try:
        result = subprocess.run(
            [str(binary), "--opencode"], input=prompts, text=True,
            capture_output=True, env=env, timeout=180,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        print(f"Live smoke test failed: {error}", file=sys.stderr)
        return 1
    print(result.stdout, end="")
    if result.stderr:
        print(result.stderr, end="", file=sys.stderr)
    replies = [line.partition("Assistant: ")[2] for line in result.stdout.splitlines() if "Assistant: " in line]
    if result.returncode != 0 or result.stderr or replies != ["HEY_BEN_FIRST_OK", marker]:
        print("FAIL: expected two successful replies and exact recall of the first turn.", file=sys.stderr)
        return 1
    print("PASS: two live turns, conversation recall, and EOF exit; no Anthropic key used.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
