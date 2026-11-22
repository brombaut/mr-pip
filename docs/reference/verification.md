# How things were verified

Offline tests, the live smoke scripts and what each has been run against. Live runs consume provider quota. [Reference index](../reference.md).

Set `MRPIP_SESSIONS=off` for every live run below to avoid saved-session output
and persisting test conversations or tool results.

## Chat

Offline tests use local
mocks and injected clients to cover HTTP handling, complete chat turns, failures, and cancellation without an API key.
A live two-turn session has been verified on the Responses protocol (OpenCode
router), including recall of prior input and clean EOF exit. The Anthropic protocol has not been
live-tested against a real server.

To repeat that test (Python 3 required; **two real requests consume provider quota**):

```sh
cargo build --locked
MRPIP_SESSIONS=off python3 scripts/smoke_chat.py --live
```

It runs the real binary with `--no-tools` (so it cannot read the caller's workspace)
and your configured settings (`~/.mrpip/config` and any `MRPIP_*` overrides).
It requires `--live` to acknowledge quota use, uses a fresh synthetic marker, verifies exact two-turn recall and clean EOF exit, and fails
on stderr output or a 180-second harness timeout. The script never reads
credentials itself or echoes captured binary output, errors, or keys. Live tests are not run by `cargo test` or CI. Run the harness's
offline tests with `python3 -m unittest discover -s scripts -p 'test_*.py'`.

## `read_file`

To live-test the actual binary safely, using only a fresh synthetic fixture:

```sh
cargo build --locked
MRPIP_SESSIONS=off python3 scripts/smoke_read_file.py --live
```

The harness uses your configured settings, runs the binary from a disposable directory
(which is therefore the workspace), and removes it afterward. A random marker
appears **only in the fixture, never in the prompt**; exact first-turn return
therefore requires reading it and continuing inference with the native tool result.
A second turn verifies recall. It fails on wrong/extra/missing replies, unexpected
stderr (only exact synthetic path/byte-count events are allowed), nonzero exit,
or a 180-second timeout; captured provider diagnostics are never
printed. Real requests consume provider quota. Initially verified on 2026-10-30
with the actual binary built from `40d9847`. Repeated at `95f5704` after the #32
display change: file-only marker return through native tool continuation,
second-turn recall, exact path/byte-count-only diagnostics, and clean EOF all passed.
Native call-ID pairing and reasoning replay are additionally inspected in mocked wire requests;
this smoke deliberately does not log live credentials, prompts, or native metadata.

## `list_files`

Run the synthetic-only actual-binary list-then-read smoke (consumes provider quota):

```sh
cargo build --locked
MRPIP_SESSIONS=off python3 scripts/smoke_list_files.py --live
```

The random nested file path and file-only marker are both withheld from the prompt.
The model must discover the path through listing before it can read the marker;
a second turn checks recall. The harness uses only a disposable synthetic workspace,
checks exact replies and synthetic path/count-only stderr events, exit/timeout,
removes the workspace, and never prints captured provider diagnostics.
Offline mocks separately inspect native list/read
call-ID pairing, reasoning replay, and subsequent-turn history. Verified on
2026-10-30 with the actual binary at `eaa184d`, and repeated after the #33
artifact-directory fix at `86a6401`: hidden-path discovery, exact file-only marker
return, second-turn recall, and clean EOF all passed. Repeated at `95f5704` after
the #32 display change, additionally requiring exact list/read invocation paths
and entry/byte counts on stderr with no file contents in diagnostics. Both live
read-only smokes passed; no repository/private files were used. Intermediate text,
error/interruption privacy, and output-before-execution ordering are verified by
offline tests, not these exact-marker live prompts. This does not test shell
descendants, mutation, or real permission UI.

## Tools through the real binary

Actual-binary mock tests exercise recursive listings followed by real file reads,
recoverable traversal/missing/non-directory errors, optional listing paths,
exact call-ID pairing, and native reasoning replay in subsequent requests with both
explicit and default workspaces. Actual-agent OpenCode read-only live acceptance
also passed with the disposable-fixture harness above. `tests/bash.rs` drives the
real `bash` tool through the real terminal prompt (approve, deny, type-ahead, EOF,
Ctrl-C at the prompt). It also checks that Ctrl-C on the actual binary, while an
approved command and a backgrounded descendant run with stdin open, exits within
5 seconds and leaves neither alive. A live approved `bash` round trip against the
configured endpoint passed. `tests/edit_file.rs` covers single, zero and
multiple matches, create-only semantics, permission preservation, denial and
cancellation, changes made while the prompt is open, and symlink/traversal escapes.
A live approved edit plus create round trip passed.

## End-to-end smoke (#20)

On 2026-11-04, the actual binary at `ea46630` ran with `--tools` against the OpenCode router in a
disposable synthetic git repo, one task per tool. Every call showed up on stderr as
documented, and both prompts were approved with `y`:
1. `read_file` read a file and the model reported its value.
2. `bash` ran `git status --short` (exit 0).
3. `edit_file` replaced one line in a test file. The file on disk changed.
4. `code_search` found the file that defines a function.

Ctrl-D then exited cleanly. To repeat it, start the current binary with
`MRPIP_SESSIONS=off` in a disposable synthetic repo (tools are now on by default;
omit the removed `--tools` flag). Drive it through a pty, because approvals
ignore type-ahead and piped `y` lines are discarded.

## Terminal UI, offline (#109)

`scripts/smoke_terminal.py` runs the built binary in a 120x40 pty with a
throwaway `$HOME`, `MRPIP_SESSIONS=off`, a 20-second limit and a loopback
Responses mock, so it needs no credentials and sends nothing to a provider. It
types one message, waits for the mock's reply on screen, and exits with `/exit`:

```sh
cargo build --locked
python3 scripts/smoke_terminal.py
```

CI runs it through `scripts/test_smoke_terminal.py`. For another terminal check,
import `mock`, `reply` and `Pty` from it instead of writing a new pty driver:
queue the mock's replies, `send` keys and `expect` text on screen.
