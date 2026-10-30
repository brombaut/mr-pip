"""Offline listing harness tests: subprocess and inference always mocked."""
import contextlib
import io
from pathlib import Path
import subprocess
import unittest
from unittest.mock import patch

import smoke_list_files

MARKER = "hey_ben_list_offline"
VALID = f"You: Assistant: {MARKER}\nYou: Assistant: {MARKER}\nYou: \n"
DIAGNOSTICS = ('tool: list_files path="."\nresult: ok (3 entries)\n'
               'tool: read_file path="nested_offline/fixture_offline.txt"\n'
               f'result: ok ({len(MARKER.encode("utf-8"))} bytes)\n')


class SmokeListFilesTests(unittest.TestCase):
    def run_smoke(self, *, stdout=VALID, stderr=DIAGNOSTICS, returncode=0, live=True,
                  exists=True, error=None):
        completed = subprocess.CompletedProcess([], returncode, stdout, stderr)
        output = io.StringIO()
        workspaces = []

        def run(command, **kwargs):
            workspace = Path(command[-1])
            workspaces.append(workspace)
            self.assertEqual(command[1:4], ["--opencode", "--tools", "--workspace"])
            self.assertEqual(Path(kwargs["cwd"]), workspace)
            files = list(workspace.rglob("*.txt"))
            self.assertEqual(len(files), 1)
            self.assertEqual(files[0].read_text(), MARKER)
            self.assertNotEqual(files[0].parent, workspace)
            self.assertEqual(sorted(p.relative_to(workspace).as_posix()
                                    for p in workspace.rglob("*")),
                             ["empty", "nested_offline", "nested_offline/fixture_offline.txt"])
            for hidden in [MARKER, "nested_offline", "fixture_offline.txt"]:
                self.assertNotIn(hidden, kwargs["input"])
            self.assertIn("list_files", kwargs["input"])
            self.assertIn("read_file", kwargs["input"])
            self.assertNotIn("ANTHROPIC_API_KEY", kwargs["env"])
            self.assertEqual(kwargs["timeout"], 180)
            if error:
                raise error
            return completed

        with (
            patch("sys.argv", ["smoke_list_files.py"] + (["--live"] if live else [])),
            patch.dict(smoke_list_files.os.environ, {"ANTHROPIC_API_KEY": "private-key"}),
            patch.object(smoke_list_files.Path, "is_file", return_value=exists),
            patch.object(smoke_list_files.secrets, "token_hex", return_value="offline"),
            patch.object(smoke_list_files.subprocess, "run", side_effect=run) as mocked,
            contextlib.redirect_stdout(output), contextlib.redirect_stderr(output),
        ):
            try:
                status = smoke_list_files.main()
            except SystemExit as exit:
                status = exit.code
        for workspace in workspaces:
            self.assertFalse(workspace.exists(), "disposable workspace must be removed")
        self.assertNotIn("private-key", output.getvalue())
        return status, mocked, output.getvalue()

    def test_hidden_random_nested_path_and_file_marker_then_cleanup(self):
        status, run, output = self.run_smoke()
        self.assertEqual(status, 0)
        run.assert_called_once()
        self.assertIn("PASS", output)

    def test_requires_live_and_built_binary_before_launch(self):
        for kwargs in [{"live": False}, {"exists": False}]:
            status, run, _ = self.run_smoke(**kwargs)
            self.assertNotEqual(status, 0)
            run.assert_not_called()

    def test_rejects_missing_wrong_extra_replies_stderr_and_nonzero_exit(self):
        for kwargs in [{"stdout": ""}, {"stdout": VALID.replace(MARKER, "wrong")},
                       {"stdout": VALID + "Assistant: extra\n"},
                       {"stderr": "private-key"}, {"stderr": ""},
                       {"stderr": DIAGNOSTICS + MARKER},
                       {"stderr": DIAGNOSTICS.replace("3 entries", "4 entries")},
                       {"stderr": DIAGNOSTICS.replace("read_file", "bash")},
                       {"returncode": 1}]:
            status, run, _ = self.run_smoke(**kwargs)
            self.assertEqual(status, 1)
            run.assert_called_once()

    def test_failure_timeout_and_oserror_cleanup_without_secret_diagnostics(self):
        for error in [OSError("private-key"), subprocess.TimeoutExpired(
                ["private-key"], 180, output="private-key", stderr="private-key")]:
            status, run, _ = self.run_smoke(error=error)
            self.assertEqual(status, 1)
            run.assert_called_once()


if __name__ == "__main__":
    unittest.main()
