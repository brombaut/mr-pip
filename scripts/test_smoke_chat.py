"""Offline checks for the live smoke-test harness; never invokes inference."""
import contextlib
import io
import subprocess
import unittest
from unittest.mock import patch

import smoke_chat


class SmokeChatTests(unittest.TestCase):
    def run_smoke(self, stdout, stderr="", returncode=0):
        completed = subprocess.CompletedProcess([], returncode, stdout, stderr)
        with (
            patch("sys.argv", ["smoke_chat.py", "--live"]),
            patch.object(smoke_chat.Path, "is_file", return_value=True),
            patch.object(smoke_chat.secrets, "token_hex", return_value="offline"),
            patch.object(smoke_chat.subprocess, "run", return_value=completed) as run,
            contextlib.redirect_stdout(io.StringIO()),
            contextlib.redirect_stderr(io.StringIO()),
        ):
            status = smoke_chat.main()
        run.assert_called_once()
        self.assertEqual(run.call_args.args[0][-1], "--opencode")
        self.assertNotIn("ANTHROPIC_API_KEY", run.call_args.kwargs["env"])
        return status

    def test_accepts_two_neutrally_labeled_replies_with_exact_recall(self):
        self.assertEqual(self.run_smoke(
            "You: Assistant: HEY_BEN_FIRST_OK\n"
            "You: Assistant: hey_ben_live_offline\nYou: \n"
        ), 0)

    def test_rejects_old_labels_wrong_recall_errors_and_unsuccessful_exit(self):
        valid = (
            "You: Assistant: HEY_BEN_FIRST_OK\n"
            "You: Assistant: hey_ben_live_offline\nYou: \n"
        )
        cases = [
            (valid.replace("Assistant:", "Claude:"), "", 0),
            (valid.replace("hey_ben_live_offline", "wrong"), "", 0),
            (valid, "warning: test error\n", 0),
            (valid, "", 1),
        ]
        for stdout, stderr, returncode in cases:
            with self.subTest(stdout=stdout, stderr=stderr, returncode=returncode):
                self.assertEqual(self.run_smoke(stdout, stderr, returncode), 1)


if __name__ == "__main__":
    unittest.main()
