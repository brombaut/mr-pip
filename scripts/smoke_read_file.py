#!/usr/bin/env python3
"""Opt-in real hey-ben/OpenCode read_file test in a disposable synthetic workspace."""
import argparse
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--live", action="store_true", required=True,
                        help="Allow real inference requests, consuming provider quota.")
    parser.add_argument("--binary", type=Path, default=Path("target/debug/hey-ben"))
    args = parser.parse_args()
    binary = args.binary.resolve()
    if not binary.is_file():
        print("Build the binary first: cargo build --locked", file=sys.stderr)
        return 1
    env = dict(os.environ)
    env.pop("ANTHROPIC_API_KEY", None)
    base = "/tmp/opencode" if Path("/tmp/opencode").is_dir() else None
    marker = "hey_ben_read_" + secrets.token_hex(16)
    # The marker appears ONLY in this synthetic file, never in the model prompt.
    prompts = (
        "Use read_file to read fixture.txt in the configured workspace. "
        "Reply with only its exact contents, no explanation. Do not read other files.\n"
        "Without reading any file again, repeat the exact contents from the previous turn. "
        "Reply with only those contents.\n"
    )
    try:
        with tempfile.TemporaryDirectory(prefix="hey-ben-live-read-", dir=base) as directory:
            workspace = Path(directory)
            (workspace / "fixture.txt").write_text(marker, encoding="utf-8")
            command = [str(binary), "--opencode", "--tools", "--workspace", str(workspace)]
            result = subprocess.run(command, input=prompts, text=True, capture_output=True,
                                    env=env, cwd=workspace, timeout=180)
    except (OSError, subprocess.TimeoutExpired):
        print("FAIL: could not run read-only smoke or exceeded 180 seconds.", file=sys.stderr)
        return 1
    # Never echo captured provider diagnostics, credentials, or exception details.
    replies = [line.partition("Assistant: ")[2] for line in result.stdout.splitlines()
               if "Assistant: " in line]
    diagnostics = ('tool: read_file path="fixture.txt"\n'
                   f'result: ok ({len(marker.encode("utf-8"))} bytes)\n')
    if result.returncode != 0 or result.stderr != diagnostics or replies != [marker, marker]:
        print("FAIL: expected exact file-only marker, native tool continuation, recall, and clean EOF.",
              file=sys.stderr)
        return 1
    print("PASS (OpenCode read_file): file-only synthetic marker returned after tool continuation; "
          "second-turn recall and clean EOF exit. Disposable workspace removed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
