"""Offline checks for the live smoke-test harness; never invokes inference."""
import contextlib
import io
import subprocess
import unittest
from unittest.mock import patch

import smoke_chat


VALID = (
    "You: Assistant: HEY_BEN_FIRST_OK\n"
    "You: Assistant: hey_ben_live_offline\nYou: \n"
)


class SmokeChatTests(unittest.TestCase):
    def run_smoke(self, stdout=VALID, stderr="", returncode=0, *, mode=None,
                  key="offline-secret", live=True, binary_exists=True, error=None):
        completed = subprocess.CompletedProcess([], returncode, stdout, stderr)
        argv = ["smoke_chat.py"] + (["--live"] if live else [])
        if mode is not None:
            argv += ["--mode", mode]
        env = {"PATH": "/offline", "ANTHROPIC_MODEL": "test-model"}
        if key is not None:
            env["ANTHROPIC_API_KEY"] = key
        out, err = io.StringIO(), io.StringIO()
        with (
            patch("sys.argv", argv),
            patch.dict(smoke_chat.os.environ, env, clear=True),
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

    def test_default_and_explicit_opencode_remove_anthropic_key(self):
        for mode in [None, "opencode"]:
            with self.subTest(mode=mode):
                status, run, _ = self.run_smoke(mode=mode)
                self.assertEqual(status, 0)
                run.assert_called_once()
                self.assertEqual(run.call_args.args[0][-1], "--opencode")
                self.assertNotIn("ANTHROPIC_API_KEY", run.call_args.kwargs["env"])
                self.assertEqual(run.call_args.kwargs["timeout"], 180)

    def test_anthropic_uses_no_flag_and_preserves_key_and_model_only_in_env(self):
        status, run, _ = self.run_smoke(mode="anthropic")
        self.assertEqual(status, 0)
        run.assert_called_once()
        self.assertEqual(len(run.call_args.args[0]), 1)
        self.assertEqual(run.call_args.kwargs["env"]["ANTHROPIC_API_KEY"], "offline-secret")
        self.assertEqual(run.call_args.kwargs["env"]["ANTHROPIC_MODEL"], "test-model")
        self.assertNotIn("offline-secret", repr(run.call_args.args))
        self.assertIn("hey_ben_live_offline", run.call_args.kwargs["input"])

    def test_anthropic_missing_or_blank_key_fails_without_launching_binary(self):
        for key in [None, "", " \t\n"]:
            with self.subTest(key=key):
                status, run, output = self.run_smoke(mode="anthropic", key=key)
                self.assertEqual(status, 1)
                run.assert_not_called()
                self.assertIn("non-empty ANTHROPIC_API_KEY", output)

    def test_opencode_does_not_require_anthropic_key(self):
        status, run, _ = self.run_smoke(key=None)
        self.assertEqual(status, 0)
        run.assert_called_once()

    def test_both_modes_require_explicit_quota_acknowledgement(self):
        for mode in ["opencode", "anthropic"]:
            status, run, output = self.run_smoke(mode=mode, live=False)
            self.assertEqual(status, 2)
            run.assert_not_called()
            self.assertIn("--live", output)

    def test_both_modes_reject_wrong_replies_errors_and_unsuccessful_exit(self):
        cases = [
            (VALID.replace("Assistant:", "Claude:"), "", 0),
            (VALID.replace("HEY_BEN_FIRST_OK", "wrong"), "", 0),
            (VALID.replace("hey_ben_live_offline", "wrong"), "", 0),
            (VALID.splitlines()[0], "", 0),
            (VALID + "Assistant: extra\n", "", 0),
            (VALID, "offline-secret", 0),
            (VALID, "", 1),
        ]
        for mode in ["opencode", "anthropic"]:
            for stdout, stderr, returncode in cases:
                with self.subTest(mode=mode, stdout=stdout, returncode=returncode):
                    status, run, _ = self.run_smoke(stdout, stderr, returncode, mode=mode)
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
            status, _, _ = self.run_smoke(mode="anthropic", error=error)
            self.assertEqual(status, 1)
        status, _, _ = self.run_smoke(stdout="offline-secret", mode="anthropic")
        self.assertEqual(status, 1)


if __name__ == "__main__":
    unittest.main()
