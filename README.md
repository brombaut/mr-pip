# hey-ben

My own coding agent.

Written in Rust.

## Development status

Implemented locally: the typed Anthropic API foundation
([#1](https://github.com/brombaut/hey-ben/issues/1), tasks #2–#4) and multi-turn
terminal chat ([#5](https://github.com/brombaut/hey-ben/issues/5), tasks #6–#7).
**Read-only `read_file` and recursive `list_files` are available with `--opencode --tools`** on Linux
(kernel 5.6+). Both default modes remain text-only. Each non-blank input sends live
inference requests; conversation history stays in memory until you exit.

### Build and verify

1. On Linux or macOS, install the stable [Rust toolchain](https://rustup.rs/)
   (edition 2024 support required). The current signal handler uses Unix APIs.
2. Run the offline test suite (no API key required):
   ```sh
   cargo test --locked
   ```
3. Build the binary:
   ```sh
   cargo build --locked
   ```
4. Start chat from Bash, entering the key without storing it in shell history:
   ```sh
   read -rsp 'Anthropic API key: ' ANTHROPIC_API_KEY; echo
   export ANTHROPIC_API_KEY
   cargo run --locked
   ```
   Missing or blank `ANTHROPIC_API_KEY` produces a clear error and a nonzero exit.
   `.env` files are ignored by Git but are **not** loaded by the application.

### Use your OpenCode inference endpoint

With OpenCode installed and a default Responses-compatible route configured:

```sh
cargo run --locked -- --opencode
```

hey-ben discovers the selected model, endpoint, and credential using
`opencode api get /api/model/default`. It then calls that inference endpoint
**directly** through its own agent loop—not an OpenCode agent or session.
No separate Anthropic key is needed, and discovered credentials are neither
printed nor saved. The Responses client identifies requests with
`User-Agent: opencode/hey-ben` and `originator: opencode` as compatibility
identifiers. The former names hey-ben under an OpenCode prefix; the latter declares
an OpenCode origin even though hey-ben executes the inference request. Whether
these headers are required, and whether third-party use is authorized by the
actual provider/plan, remains unverified (follow-up [#21](https://github.com/brombaut/hey-ben/issues/21)).
This is not a claim of provider terms compliance.

This initial adapter requires the selected model's settings to include `baseURL`
and `apiKey`, and its package to be `@opencode/ai/providers/openai/responses` or
`@opencode/ai/providers/openai-compatible/responses`. OAuth-only routes and
other OpenCode provider protocols are not supported. It replays native Responses
output (including reasoning metadata) without duplicating displayed text, and
rejects unsupported tool calls. Native history stays bound to that client/route;
it is not portable to Anthropic or other providers. **Approved development target
(#21): OpenCode/Responses is REQUIRED for the first tool-enabled milestone
(#9/#10)**, with actual hey-ben agent live verification through this existing
endpoint. The library now supports registry-enabled native Responses calls/results,
reasoning replay, and complete-round cancellation/history, with offline tests.
`--opencode --tools` explicitly registers only read-only `read_file` and `list_files`;
without `--tools`, no tool definitions are sent. Anthropic remains text-only.
No separate Anthropic key or direct-Anthropic live test gates this milestone.
The CLI default remains Anthropic: use `--opencode` for the development target.
Gateway inference can consume your provider quota.

### Enable workspace-confined reads

```sh
cargo run --locked -- --opencode --tools --workspace /absolute/path/to/project
```

`--tools` requires `--opencode`. The workspace defaults to the **startup working
directory** if `--workspace` is omitted. A relative `--workspace` is resolved from
that directory; `..` and symlink components (including ancestor components) are
rejected. The selected directory is validated and pinned before route discovery;
invalid workspaces fail without inference. `--workspace` without `--tools` is an
error. Tools are never enabled implicitly by selecting OpenCode.

**Selected workspace data is sent to the remote inference provider:** successful
file reads and directory listings enter tool results and subsequent requests.
Choose a workspace whose contents you authorize sending, including hidden files
such as `.env`, credentials, or keys. Reads need no per-call confirmation.
No file-change or shell tools are registered; future shell/file changes still
require #14's explicit confirmation policy. The directory is a file-tool path
boundary, **not a shell sandbox**.

Tool activity is always visible on **stderr**: one `tool:` line per requested call,
followed by a `result:` or `error:` line. `read_file`/`list_files` show only the
requested path (JSON-quoted, terminal controls neutralized); success shows a byte
or entry count, never file contents or listing entries. Other inputs and unknown
tool names are redacted. Failures/rejections show status with details withheld;
interruptions distinguish not-executed calls and report uncertain side effects,
without printing partial output or free-form reasons. This is a path/result-only
display, **not complete auditing, secret detection, or approval**: paths themselves
may be sensitive, and ordinary assistant text may quote private data. Intermediate
assistant text appears on stdout before tool dispatch; the final reply follows as
usual. Raw tool inputs/results and native metadata are not dumped to the terminal.

To live-test the actual binary safely, using only a fresh synthetic fixture:

```sh
cargo build --locked
python3 scripts/smoke_read_file.py --live
```

The harness passes `--opencode --tools --workspace` with a disposable directory,
runs the binary from that directory, and removes it afterward. A random marker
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

### Chat behavior

- Type a message at `You:` and press Enter; replies appear as `Assistant:` text in both inference modes.
  Blank lines are ignored. Input is one line per turn, without multiline editing.
- Ctrl-C exits, including during a pending request. EOF (Ctrl-D at an empty
  Unix terminal prompt) also exits. Cancelling locally does not guarantee the
  provider stops processing or billing a request that already reached its server.
- In default Anthropic mode, the model is `claude-sonnet-4-6`; set
  `ANTHROPIC_MODEL` to override it. `--opencode` uses the selected route's wire
  model ID instead. Both backends default to 4,096 output tokens; set
  `HEY_BEN_MAX_TOKENS=8192` for an optional per-request override. Values must be
  positive decimal integers fitting `u32`; blank, zero, signed, non-digit, and
  overflowing values fail before discovery/chat. The provider may impose a lower
  model-specific limit. Anthropic receives `max_tokens`; Responses receives
  `max_output_tokens` (which can include reasoning tokens). Truncated replies
  produce a warning. Higher budgets do not extend either client's 120-second
  request timeout and can increase latency/cost; large non-streaming outputs are
  not validated. Tool/edit output limits and timeout policy remain follow-up work
  before #16, not a reason to raise the default speculatively.
- API failures return to the prompt without automatic retry. Text-only turns enter
  history only after a valid reply. Registry-enabled library turns also retain
  completed call/output rounds if later inference fails; replay sends their results
  without re-executing them. A model call with a new ID is a new action, not deduplicated
  by its arguments. Unsupported or incomplete calls are rejected without execution.
  Ctrl-C signals cancellation and awaits active tool cleanup before exit; it does
  not undo side effects. Unstarted calls receive matched interrupted outcomes.
- All assistant text blocks are displayed, including intermediate tool-call replies.
  Terminal control characters in replies and errors are replaced for safe display;
  tool diagnostics use the path/result-only policy above. Original content,
  structured metadata, and other blocks remain intact in history. History is not
  saved or compacted, so long conversations consume increasing context and can
  eventually exceed the model's limit.

The client uses the Messages API directly, sets timeouts, refuses redirects, and
returns typed errors. Offline tests use local mocks and injected clients to cover
HTTP handling, complete chat turns, failures, and cancellation without an API key.
A live two-turn session has been verified through the configured OpenCode
Responses gateway, including recall of prior input and clean EOF exit.
Direct Anthropic access has not been live-tested.

To repeat that test (Python 3 required; **two real requests consume provider quota**):

```sh
cargo build --locked
python3 scripts/smoke_chat.py --live
```

The default mode runs the real `hey-ben --opencode` binary without an Anthropic
key. To test direct Anthropic instead, with `ANTHROPIC_API_KEY` already exported:

```sh
python3 scripts/smoke_chat.py --live --mode anthropic
```

Both modes require `--live` to acknowledge quota use, use a fresh synthetic marker,
verify the same exact two-turn recall and clean EOF exit, and fail on stderr output
or a 180-second harness timeout. Anthropic mode fails before launching the binary
if its key is missing or blank; it passes the key only through the environment.
The script never reads OpenCode credentials or echoes captured binary output,
errors, or keys. Live tests are not run by `cargo test` or CI. Run the harness's
offline tests with `python3 -m unittest discover -s scripts -p 'test_*.py'`.

### Tool plumbing

`src/tools.rs` provides schemars schemas, typed input deserialization, duplicate-safe
registration, and sequential async dispatch with call-ID-matched structured outcomes.
Cancellation is cooperative: handlers must observe the signal and finish cleanup;
callers must await finalization rather than drop the dispatch future. Workspace
configuration and a cancellable confirmation interface are provided, not a sandbox
or terminal permission UI. Input structs should deny unknown fields; handlers must
validate semantic constraints.

`Agent::with_tools(ResponsesClient, model, max_tokens, registry, context)` explicitly
connects a nonempty registry to the native loop. `Agent::new` stays text-only;
Anthropic never advertises tools. Calls execute sequentially once, and assistant
calls/results commit together before continuation. Native reasoning and output
ordering survive replay. Malformed arguments, unknown names, denial/unavailable
approval, and handler errors return JSON outcomes inside `function_call_output`,
not success strings. Incomplete/truncated call replies never dispatch.

For library cancellation, call `send_message_with_cancellation` with a fresh token,
cancel that token, and **await the turn**. The token replaces the context's template
token; dropping the turn during tool execution is not safe cancellation. Handlers
must observe cancellation, finalize cleanup, and report partial/uncertain effects.
The terminal follows this contract and reports interruption without claiming rollback.
`send_message_with_events` adds a synchronous observer for intermediate text and
per-call request/outcome events; the final response is still returned normally.
These library events contain private data: consumers must filter before displaying
or storing them. The terminal cancels on event-output failure and awaits tool/history
finalization before returning the IO error.

The binary registers only `read_file` and `list_files`, and only with `--opencode --tools`.
Actual-binary mock tests exercise recursive listings followed by real file reads,
recoverable traversal/missing/non-directory errors, optional listing paths,
exact call-ID pairing, and native reasoning replay in subsequent requests with both
explicit and default workspaces. Actual-agent OpenCode read-only live acceptance
also passed with the disposable-fixture harness above. Fake permission handlers
do not establish real terminal approval or shell process
cleanup; those remain #14/#15/#24 acceptance.

### `read_file` boundary

`read_file::register_read_file(registry, workspace)` pins the selected directory
at registration. On Linux (kernel 5.6+), `rustix` exposes `openat2` so each lookup
is resolved beneath that directory with **all symlinks forbidden**, including
symlinks in the workspace path or its ancestors. Unsupported/blocked `openat2`
fails closed; there is no canonicalize-then-open fallback. Only nonempty relative
paths without `.`/`..` segments are accepted. Errors contain no requested or
resolved filenames. No confirmation is required for this read-only capability.

Only regular UTF-8 files up to **65,536 bytes** are returned. Oversized, binary,
missing, or unreadable files produce recoverable errors, never partial content.
The actual read is bounded as well as the metadata check. Linux `O_PATH` pins the
inode without activating devices or blocking on FIFOs; after verifying its type,
the tool reopens that still-live descriptor through trusted `/proc/self/fd`.
Blocking IO runs off the async executor and is awaited on cancellation (kernel IO
on a stalled filesystem is not guaranteed to stop promptly).

This is a path-lookup boundary, **not a filesystem snapshot or OS sandbox**.
The pinned workspace remains the same directory if renamed/replaced; context
path changes do not retarget it. Concurrent writes can change returned content;
renaming an already-open file cannot revoke that descriptor. Hard links and
mounted files already reachable inside the workspace are readable. The host's
mount namespace, `/proc`, and process fd table are trusted. Choose a workspace
that contains only files you authorize sending to the inference endpoint.

### `list_files` boundary

`list_files::register_list_files(registry, workspace)` reuses `read_file`'s shared
pinned Linux `openat2` policy in `src/workspace.rs`, including ancestor-symlink
rejection and fail-closed behavior. Listing is read-only and needs no confirmation.
The optional `path` defaults to `.` (workspace root). Other paths follow the same
strict relative-path rules as `read_file`: no absolute paths, empty paths,
`.`/`..` segments, doubled separators, or trailing separators. The selected path
must be an accessible directory, never a symlink.

Success returns `{"entries":[...],"truncated":false}`. Entries are relative to the
**workspace root**, even for a subdirectory selection. The selected directory itself
is omitted; descendants include empty directories with trailing `/`, hidden files,
and regular files, sorted lexicographically. To keep root listings useful in built
projects, `.git/`, `target/`, `node_modules/`, and `.venv/` are listed but their
descendants are omitted at any depth. Explicitly select one as `path` to inspect it
under the same limits. Other hidden directories remain recursive. This fixed
exclusion rule is not gitignore support and does not grant extra authority.
Symlinks (including internal, dangling, and cyclic links) and special files are
skipped, never followed. Names must be UTF-8;
unreadable directories, invalid names, or concurrent lookup failures return sanitized
recoverable errors with **no partial entries** or external/resolved names.

Work is bounded to **4,096 scanned entries** across all visited directories,
including skipped symlinks/special files (but not unvisited artifact descendants),
and **65,536 serialized output bytes**
(including JSON escaping). Exceeding either limit returns an error with no entries;
select a smaller subdirectory. There is **no silent truncation or arbitrary
filesystem-order prefix**. Iterative traversal avoids stack recursion. Blocking IO
runs off the async executor, checks cancellation between entries/directories, and
is awaited before returning a read-only interruption with no listing. Stalled
kernel filesystem IO still cannot be guaranteed to stop promptly. As with reads,
this is not a snapshot: pinned descriptors survive rename, concurrent directory
changes may cause errors or different results, and mount namespace/fd-table trust
and the existing mount/hard-link caveats remain unchanged.

Run the synthetic-only actual-binary list-then-read smoke (consumes provider quota):

```sh
cargo build --locked
python3 scripts/smoke_list_files.py --live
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

### Safety at this milestone

Only workspace-confined `read_file` and `list_files` are available, with explicit tool opt-in.
No shell commands or file writes are available to the model. The approved
[tool policy](PLAN.md#planned-tools-and-safety-boundary) requires confirmation
before EACH future shell execution or file change, plus separate
stdout/stderr/termination status and tested cancellation/cleanup. Those future
protections are **not implemented today**. A shell working directory alone must
never be treated as a sandbox.

## Project direction

The starting point is [Geoffrey Huntley's workshop](https://ghuntley.com/agent/).
The design constraint is **an LLM in a loop with a few tools; about 300 lines;
no framework, nothing clever**. This is not a hard LOC cap: use the smallest
implementation that meets the approved behavior, safety requirements, and tests.
[PLAN.md](PLAN.md) records the #29 option (b) decision alongside the unchanged
OpenCode-first tool target and workspace/confirmation/cancellation/history gates.
Add complexity only for a concrete need in the current milestone.

## Next up

After reading through the first blog post, have a look at [firstmate](https://github.com/kunchenguid/firstmate). It looks really cool, and it's closer to what I'd actually like this harness to look like than a single agent.

### Later: model routing

Building on the firstmate idea: the first mate should decide which model each task goes to. It could spin up workers that run on different models, so every task gets a model that suits it.

This is pretty advanced, so it waits until the project is already well along.

## Helpful repos for later

- [system-prompts-and-models-of-ai-tools](https://github.com/x1xhlol/system-prompts-and-models-of-ai-tools): a large collection of system prompts, internal tool definitions and model details from AI products such as Cursor, Windsurf, Devin, Claude Code, v0, Lovable, Manus and Perplexity. Useful as a reference for how real harnesses word their prompts and define their tools.
- [how-to-build-a-coding-agent](https://github.com/ghuntley/how-to-build-a-coding-agent): ghuntley's hands-on workshop that goes with the article. It's written in Go and builds the agent step by step, one file per capability: chat, read file, list files, bash, edit and code search. Good for the overall shape, but as noted above, we won't follow it line by line.
