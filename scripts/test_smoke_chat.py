"""Offline checks for the live smoke-test harness; never invokes inference."""
import contextlib
import io
import os
import subprocess
import unittest
from unittest.mock import patch

import smoke_chat


VALID = (
    "You: Assistant: MRPIP_FIRST_OK\n"
    "You: Assistant: mr_pip_live_offline\nYou: \n"
)


class SmokeChatTests(unittest.TestCase):
    def run_smoke(self, stdout=VALID, stderr="", returncode=0, *,
                  live=True, binary_exists=True, error=None):
        completed = subprocess.CompletedProcess([], returncode, stdout, stderr)
        argv = ["smoke_chat.py"] + (["--live"] if live else [])
        env = {"PATH": "/offline", "MRPIP_API_KEY": "offline-secret"}
        out, err = io.StringIO(), io.StringIO()
        with (
            patch("sys.argv", argv),
            patch.dict(os.environ, env, clear=True),
            patch.object(smoke_chat.Path, "is_file", return_value=binary_exists),
            patch.object(smoke_chat.secrets, "token_hex", return_value="offline"),
            patch.object(smoke_chat.subprocess, "run", return_value=completed,
                         side_effect=error) as run,
            contextlib.redirect_stdout(out),
            contextlib.redirect_stderr(err),
        ):
            try:
                status = smoke_chat.main()
            except SystemExit as exit:
                status = exit.code
        self.assertNotIn("offline-secret", out.getvalue() + err.getvalue())
        return status, run, out.getvalue() + err.getvalue()

    def test_runs_binary_with_no_tools_and_inherited_settings(self):
        status, run, _ = self.run_smoke()
        self.assertEqual(status, 0)
        run.assert_called_once()
        self.assertEqual(
            run.call_args.args[0],
            [str(smoke_chat.Path("target/debug/mrpip").resolve()), "--no-tools"],
        )
        self.assertNotIn("env", run.call_args.kwargs)
        self.assertEqual(run.call_args.kwargs["timeout"], 180)
        self.assertIn("mr_pip_live_offline", run.call_args.kwargs["input"])

    def test_requires_explicit_quota_acknowledgement(self):
        status, run, output = self.run_smoke(live=False)
        self.assertEqual(status, 2)
        run.assert_not_called()
        self.assertIn("--live", output)

    def test_rejects_wrong_replies_errors_and_unsuccessful_exit(self):
        cases = [
            (VALID.replace("Assistant:", "Claude:"), "", 0),
            (VALID.replace("MRPIP_FIRST_OK", "wrong"), "", 0),
            (VALID.replace("mr_pip_live_offline", "wrong"), "", 0),
            (VALID.splitlines()[0], "", 0),
            (VALID + "Assistant: extra\n", "", 0),
            (VALID, "offline-secret", 0),
            (VALID, "", 1),
        ]
        for stdout, stderr, returncode in cases:
            with self.subTest(stdout=stdout, returncode=returncode):
                status, run, _ = self.run_smoke(stdout, stderr, returncode)
                self.assertEqual(status, 1)
                run.assert_called_once()

    def test_missing_binary_never_launches(self):
        status, run, output = self.run_smoke(binary_exists=False)
        self.assertEqual(status, 1)
        run.assert_not_called()
        self.assertIn("cargo build --locked", output)

    def test_launch_errors_and_timeouts_never_echo_exception_or_captured_secrets(self):
        for error in [OSError("offline-secret"), subprocess.TimeoutExpired(
                ["offline-secret"], 180, output="offline-secret", stderr="offline-secret")]:
            status, _, _ = self.run_smoke(error=error)
            self.assertEqual(status, 1)
        status, _, _ = self.run_smoke(stdout="offline-secret")
        self.assertEqual(status, 1)


if __name__ == "__main__":
    unittest.main()
