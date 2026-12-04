"""Runs the offline pty smoke (#109) against the built binary; skipped before a build."""
import contextlib
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import smoke_terminal
from smoke_terminal import calls, reply

BINARY = Path("target/debug/mrpip")


@contextlib.contextmanager
def terminal(replies, args=()):
    """The built binary on a pty against a mock: (pty, the requests it got)."""
    if not BINARY.is_file():
        raise unittest.SkipTest("build the binary first: cargo build --locked")
    server, requests = smoke_terminal.mock(replies)
    url = f"http://127.0.0.1:{server.server_port}/v1"
    with tempfile.TemporaryDirectory(prefix="mrpip-smoke-") as home:
        pty = smoke_terminal.Pty(BINARY.resolve(), url, home, args)
        try:
            pty.expect("smoke-model")
            yield pty, requests
        finally:
            pty.close()
            server.shutdown()
            server.server_close()


def texts(request):
    return [item["content"][0]["text"] for item in request["input"] if item.get("role") == "user"]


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

    def test_esc_stops_the_crew_and_a_typed_correction_reaches_pip_with_the_goals(self):
        brief = {"agent": "socks", "goal": "g", "context": "c", "done": "d", "report": "r"}
        work = calls(
            ("goals", {"goals": [
                {"goal": "Quieter output", "status": "active"},
                {"goal": "Update the docs", "status": "open"},
            ]}),
            ("delegate", {**brief, "task": "Finding the tool lines"}),
            ("delegate", {**brief, "task": "Checking the live region"}),
        )
        with terminal([work, None, None, reply("SKIPPED_DOCS")]) as (pty, requests):
            pty.send("make it quieter\r")
            pty.expect("● Quieter output")
            pty.expect("socks#2  Checking the live region")
            pty.expect("esc to cancel")
            pty.send("skip the docs")
            pty.expect("> skip the docs")
            pty.send("\x1b")
            pty.expect("cancelled;")
            for run in ("socks#1", "socks#2"):
                self.assertRegex(pty.text(), rf"{run}  [^\n]*stopped")
            pty.send("\r")
            pty.expect("SKIPPED_DOCS")
            asked, stopped, correction = texts(requests[-1])
            self.assertEqual((asked, correction), ("make it quieter", "skip the docs"))
            self.assertIn("pressed Esc", stopped)
            self.assertIn("Update the docs", json.dumps(requests[-1]["input"]))
            self.assertEqual(len(requests), 4, "nothing else was sent")

    def test_esc_at_an_approval_prompt_stops_the_turn(self):
        with terminal([calls(("bash", {"command": "touch ran"})), reply("NEVER")]) as (pty, requests):
            pty.send("run it\r")
            pty.expect("[y/N]")
            pty.send("\x1b")
            pty.expect("cancelled; your message is back")
            self.assertEqual(len(requests), 1)

    def test_tool_calls_are_summed_up_until_ctrl_o_shows_them(self):
        edit = {"path": "a.txt", "old_str": "", "new_str": "one\ntwo"}
        work = [
            ("list_files", {}), ("edit_file", edit), ("bash", {"command": "cat a.txt"}),
            ("bash", {"command": "exit 3"}), ("read_file", {"path": "a.txt"}),
        ]
        # Built twice: a call id is never used again.
        replies = [calls(*work), reply("DONE_ONE"), calls(*work), reply("DONE_TWO")]
        with terminal(replies, ["--purr"]) as (pty, _):
            pty.send("go\r")
            pty.expect("DONE_ONE")
            shown = pty.text()
            self.assertIn("⎿ listed 1 folder, ran 1 command, created a.txt +2", shown)
            # A failure is never hidden, nor what failed.
            self.assertIn('tool: bash command="exit 3"', shown)
            self.assertIn("result: failed (exit_code=3)", shown)
            self.assertRegex(shown, r"⎿ read 1 file\s")
            self.assertNotIn("auto-approved", shown)
            self.assertNotIn("result: ok", shown)
            # Afterwards too: the calls of the turn that just ended.
            pty.send("\x0f")
            pty.expect("every tool call is shown")
            self.assertIn("auto-approved (--purr)", pty.text())
            before = len(pty.text())
            pty.send("go\r")
            pty.expect("DONE_TWO")
            self.assertIn("result: ok (exit_code=0)", pty.text()[before:])
            self.assertNotIn("ran 1 command", pty.text()[before:])


if __name__ == "__main__":
    unittest.main()
