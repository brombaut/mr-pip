#!/usr/bin/env python3
"""Offline smoke test of the terminal UI: the built binary in a fixed-size pty
against a loopback Responses mock (#109). No credentials, no provider traffic.

Reuse `mock` and `Pty` for other checks: queue the replies, drive keys, expect text.
"""
import argparse
import fcntl
import http.server
import json
import os
from pathlib import Path
import re
import select
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time

ROWS, COLS = 40, 120
ANSI = re.compile(rb"\x1b(\[[0-?]*[ -/]*[@-~]|\][^\x07]*\x07|.)")


def reply(text, input_tokens=10, output_tokens=5):
    """A non-streamed Responses body with one assistant message, like tests/binary.rs."""
    return {
        "id": "resp_smoke", "object": "response", "model": "smoke-model", "status": "completed",
        "output": [{
            "id": "msg_smoke", "type": "message", "status": "completed", "role": "assistant",
            "content": [{"type": "output_text", "text": text}],
        }],
        "usage": {"input_tokens": input_tokens, "output_tokens": output_tokens},
    }


def calls(*tools):
    """A body like `reply`'s with these (name, arguments) tool calls instead of text."""
    body = reply("")
    calls.made = getattr(calls, "made", 0) + 1
    body["output"] = [{
        "id": f"fc_{calls.made}_{i}", "type": "function_call", "call_id": f"call_{calls.made}_{i}",
        "name": name, "arguments": json.dumps(arguments),
    } for i, (name, arguments) in enumerate(tools)]
    return body


def mock(replies):
    """Serve `replies` in order on 127.0.0.1, repeating the last; returns (server, requests).

    A reply of None never comes: that request hangs until the client goes away.
    """
    requests = []

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            requests.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
            answer = replies[min(len(requests), len(replies)) - 1]
            if answer is None:
                self.connection.recv(1)
                return
            body = json.dumps(answer).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, requests


class Pty:
    """The binary on a ROWS x COLS pty, with a throwaway $HOME and only mock settings."""

    def __init__(self, binary, base_url, home, args=(), timeout=20):
        self.deadline = time.monotonic() + timeout
        self.master, slave = os.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
        env = {
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": home, "TERM": "xterm-256color",
            "MRPIP_BASE_URL": base_url, "MRPIP_API_KEY": "offline-key",
            "MRPIP_MODEL": "smoke-model", "MRPIP_SESSIONS": "off",
        }
        self.child = subprocess.Popen(
            [str(binary), *args], cwd=home, env=env, stdin=slave, stdout=slave, stderr=slave,
            start_new_session=True,
        )
        os.close(slave)
        self.raw = b""

    def text(self):
        """Everything shown so far, escape sequences stripped."""
        return ANSI.sub(b"", self.raw).decode(errors="replace")

    def expect(self, needle, after=0):
        """Read until `needle` is shown past `after` characters; AssertionError at the deadline."""
        while needle not in self.text()[after:]:
            left = self.deadline - time.monotonic()
            if left <= 0 or not select.select([self.master], [], [], left)[0]:
                raise AssertionError(f"timed out waiting for {needle!r}")
            try:
                chunk = os.read(self.master, 65536)
            except OSError:
                chunk = b""
            if not chunk:
                raise AssertionError(f"exited before showing {needle!r}")
            self.raw += chunk

    def send(self, keys):
        os.write(self.master, keys.encode())

    def close(self):
        if self.child.poll() is None:
            self.child.kill()
        self.child.wait()
        os.close(self.master)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--binary", type=Path, default=Path("target/debug/mrpip"))
    parser.add_argument("--timeout", type=float, default=20)
    args = parser.parse_args()
    binary = args.binary.resolve()
    if not binary.is_file():
        print("Build the binary first: cargo build --locked", file=sys.stderr)
        return 1
    server, requests = mock([reply("PIP_SMOKE_OK")])
    with tempfile.TemporaryDirectory(prefix="mrpip-smoke-") as home:
        pty = Pty(binary, f"http://127.0.0.1:{server.server_port}/v1", home, timeout=args.timeout)
        try:
            pty.expect("smoke-model")  # the status bar: the input box is up
            pty.send("hello pip\r")
            pty.expect("PIP_SMOKE_OK")
            pty.send("/exit\r")
            pty.child.wait(timeout=max(1, pty.deadline - time.monotonic()))
            assert pty.child.returncode == 0, f"exit status {pty.child.returncode}"
            assert requests and requests[-1]["input"][-1]["content"][0]["text"] == "hello pip", \
                "the typed message did not reach the mock"
        except (AssertionError, subprocess.TimeoutExpired) as error:
            print(f"FAIL: {error}\n--- screen (last 2000 chars) ---\n{pty.text()[-2000:]}",
                  file=sys.stderr)
            return 1
        finally:
            pty.close()
            server.shutdown()
    print("PASS: typed a message, saw the mock reply, exited cleanly")
    return 0


if __name__ == "__main__":
    sys.exit(main())
