#!/usr/bin/env python3
"""Opt-in two-turn live test of the real binary (OpenCode by default)."""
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
    parser.add_argument(
        "--mode", choices=("opencode", "env"), default="opencode",
        help="opencode: discover the route; env: use HEY_BEN_* settings (default: opencode).",
    )
    args = parser.parse_args()
    env = dict(os.environ)
    if args.mode == "env":
        if not env.get("HEY_BEN_API_KEY", "").strip():
            print("env smoke requires a non-empty HEY_BEN_API_KEY.", file=sys.stderr)
            return 1
    else:
        env.pop("HEY_BEN_API_KEY", None)
    binary = args.binary.resolve()
    if not binary.is_file():
        print("Build the binary first: cargo build --locked", file=sys.stderr)
        return 1
    marker = "hey_ben_live_" + secrets.token_hex(6)
    prompts = (
        f"Remember the code {marker} for my next question. Reply exactly HEY_BEN_FIRST_OK.\n"
        "What code did I ask you to remember? Reply with only the code.\n"
    )
    command = [str(binary)]
    if args.mode == "opencode":
        command.append("--opencode")
    try:
        result = subprocess.run(
            command, input=prompts, text=True,
            capture_output=True, env=env, timeout=180,
        )
    except (OSError, subprocess.TimeoutExpired):
        print("Live smoke test failed: could not run binary or exceeded 180 seconds.", file=sys.stderr)
        return 1
    # Do not echo captured output or exception details: provider errors or a
    # misconfigured binary could contain credentials. Assertions still inspect it.
    replies = [line.partition("Assistant: ")[2] for line in result.stdout.splitlines() if "Assistant: " in line]
    if result.returncode != 0 or result.stderr or replies != ["HEY_BEN_FIRST_OK", marker]:
        print("FAIL: expected two successful replies and exact recall of the first turn.", file=sys.stderr)
        return 1
    print(f"PASS ({args.mode}): two live turns, exact conversation recall, and EOF exit.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
