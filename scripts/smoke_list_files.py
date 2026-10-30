#!/usr/bin/env python3
"""Opt-in actual hey-ben/OpenCode list->read test in a synthetic-only workspace."""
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
    marker = "hey_ben_list_" + secrets.token_hex(16)
    # Both the random nested path AND content are withheld from the model prompt.
    # The listing must reveal the path before read_file can retrieve the marker.
    directory_name = "nested_" + secrets.token_hex(16)
    file_name = "fixture_" + secrets.token_hex(16) + ".txt"
    prompts = (
        "Use list_files with its default path to recursively discover the configured workspace. "
        "Then use read_file on the single .txt file discovered in that listing. "
        "Reply with only its exact contents, no explanation. Do not read other files.\n"
        "Without calling any tools again, repeat the exact contents from the previous turn. "
        "Reply with only those contents.\n"
    )
    try:
        with tempfile.TemporaryDirectory(prefix="hey-ben-live-list-", dir=base) as directory:
            workspace = Path(directory)
            nested = workspace / directory_name
            nested.mkdir()
            (nested / file_name).write_text(marker, encoding="utf-8")
            (workspace / "empty").mkdir()
            command = [str(binary), "--opencode", "--tools", "--workspace", str(workspace)]
            result = subprocess.run(command, input=prompts, text=True, capture_output=True,
                                    env=env, cwd=workspace, timeout=180)
    except (OSError, subprocess.TimeoutExpired):
        print("FAIL: could not run listing smoke or exceeded 180 seconds.", file=sys.stderr)
        return 1
    # Never echo provider diagnostics, credentials, or exception details.
    replies = [line.partition("Assistant: ")[2] for line in result.stdout.splitlines()
               if "Assistant: " in line]
    diagnostics = ('tool: list_files path="."\nresult: ok (3 entries)\n'
                   f'tool: read_file path="{directory_name}/{file_name}"\n'
                   f'result: ok ({len(marker.encode("utf-8"))} bytes)\n')
    if result.returncode != 0 or result.stderr != diagnostics or replies != [marker, marker]:
        print("FAIL: expected exact hidden-path file marker, list/read continuation, recall, and clean EOF.",
              file=sys.stderr)
        return 1
    print("PASS (OpenCode list_files -> read_file): hidden random nested path discovered; "
          "file-only synthetic marker returned, recalled next turn, and clean EOF exit. "
          "Disposable workspace removed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
