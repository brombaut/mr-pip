"""Runs the offline pty smoke (#109) against the built binary; skipped before a build."""
import contextlib
import io
from pathlib import Path
import unittest
from unittest.mock import patch

import smoke_terminal


class SmokeTerminalTests(unittest.TestCase):
    def test_typed_message_round_trips_through_the_terminal(self):
        if not Path("target/debug/mrpip").is_file():
            self.skipTest("build the binary first: cargo build --locked")
        out, err = io.StringIO(), io.StringIO()
        with (
            patch("sys.argv", ["smoke_terminal.py"]),
            contextlib.redirect_stdout(out),
            contextlib.redirect_stderr(err),
        ):
            status = smoke_terminal.main()
        self.assertEqual(status, 0, err.getvalue())
        self.assertIn("PASS", out.getvalue())


if __name__ == "__main__":
    unittest.main()
