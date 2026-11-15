# Mr. Pip architecture plan

Based on Geoffrey Huntley's [workshop](https://ghuntley.com/agent/)
([code](https://github.com/ghuntley/how-to-build-a-coding-agent)).

## Guiding principle (#29)

A coding agent is **an LLM in a loop with a few tools**. About 300 lines;
**no framework, nothing clever**. Restore that original principle as a design
constraint (option **b**), not a hard LOC cap: use the **smallest implementation
that satisfies the approved behavior, safety requirements, and tests** below.
Do not remove tested safety invariants to meet a line count.

Add abstractions, configuration, dependencies, or operational machinery only for
a concrete need in the current milestone. Prefer a direct loop and small modules;
no generalized provider framework, speculative worker architecture, or production
operations platform. This decision does not remove runtime features or the tested
`MRPIP_MAX_TOKENS` override. Future changes need a direct need and tests.

## Approved direction and current status (#21, #22)

This plan records the approved design constraints and acceptance criteria.
For current behavior and setup, use [docs/reference.md](docs/reference.md); for
a development handoff, see [HANDOFF.md](HANDOFF.md). Historical verification
notes below name the code revisions they tested, not current open issues.
(The earlier DESIGN.md and PLAN_REVIEW.md drafts were removed in #45; they are
in git history.)

**Existing:** tested, non-streaming terminal chat with saved/resumable sessions,
slash commands (including manual `/compact`), a terminal UI, startup git context
and AGENTS.md/CLAUDE.md project instructions.
Inference is configured by wire protocol, not provider (#34): `api`
(`responses` default | `anthropic`), `base_url`, `api_key`, `model`, from
`MRPIP_*` env vars or a private `~/.mrpip/config` (#38). Tools are on by default (since 2026-11-07; `--no-tools` turns them off) for
workspace-confined `read_file`, recursive `list_files` and `code_search` on
the Responses protocol, plus `bash`, `edit_file` and `web_fetch`, which need
approval for every command, change or URL (#14/#15/#16/#59). Hosted
`web_search` is optional and off by default (#54).
Otherwise chat is text-only.
The workspace is the startup working directory (#72 removed `--workspace`).
Linux openat2 (kernel 5.6+) pins/resolves paths without symlinks; no racy fallback.
The library's explicit `Agent::with_tools` supports a nonempty Responses registry.
Actual-agent OpenCode text and read-only tool live smoke tests passed. The latter
used `scripts/smoke_read_file.py --live` with code commit `40d9847` (2026-10-30):
a file-only synthetic marker, native tool continuation, second-turn recall, and
clean EOF exit in a disposable workspace. Direct Anthropic live validation remains
outstanding; offline tests do not prove live access to that backend.
#12 list-then-read actual-agent live acceptance also passed via
`scripts/smoke_list_files.py --live` at `eaa184d`, repeated after the #33 fix at
`86a6401`: both random nested path and file marker withheld from prompts, exact
marker returned and recalled, clean EOF, synthetic-only disposable workspace.
#33's root-listing regression is fixed by listing artifact directories without
recursing into .git/target/node_modules/.venv unless selected explicitly. #32
added visible, sanitized tool/intermediate-text events. Current display
and verbose-output behavior are documented in the reference; this is not a
complete terminal audit trail.

**Required first tool target:** Ben approved OpenCode as the endpoint for now.
OpenCode/Responses is REQUIRED for #9/#10 and actual-agent live verification with
#11 through the existing endpoint. No separate Anthropic key or direct-Anthropic
live test gates this milestone. Anthropic-only staging is not approved;
simultaneous Anthropic tools are not required. Preserve Anthropic text chat,
offline coverage, and the existing CLI/model defaults.

**Shared plumbing (#9, complete):** `src/tools.rs` generates schemas from typed
Rust inputs, rejects duplicate registration, and dispatches calls sequentially
with matched structured outcomes and cooperative cancellation. Context carries
workspace configuration and a cancellable confirmation interface, not workspace
enforcement or terminal permissions. Handlers must finish cleanup before return;
callers must await finalization, not drop side-effecting work to cancel it.
**#10 protocol/loop and read-only live gate complete:** native schemas are attached
only by a registry-enabled Responses agent. Native calls/results, unique call IDs,
reasoning replay, recoverable errors, atomic complete-round history, and cooperative
terminal cancellation are tested with HTTP mocks and fake tools. Actual-binary
mock tests also exercise the real read_file registry with explicit/default workspace,
matched success/path/missing results and next-request native reasoning replay.
Ctrl-C signals cancellation and awaits dispatch/finalization; library callers must
do the same, not drop an active turn. The actual read-only live test passed.
Real permission UI (#14), shell cleanup (#15), and the #24 cancellation gate
are implemented and covered by actual-binary tests; see the acceptance table below.

## Narrow inference boundary (#21, #34)

One small client per protocol (`AnthropicClient`, `ResponsesClient`), each taking
a validated base URL and key; no provider-specific code or provider framework.
OpenCode discovery (`--opencode`, `src/opencode.rs`) was removed in #38; the
local OpenCode router is just another `base_url`. Never print credentials.

Internal types use OpenAI Responses names (#55): `api::Request` has
`instructions` (the system prompt), `max_output_tokens` and `input`, and history
is a list of raw Responses items (`api::Item`), kept whole so reasoning
signatures and unknown fields survive replay. `ResponsesClient` sends them
almost unchanged; `AnthropicClient` renames (`instructions` → `system`, items →
`messages`, `input_text`/`output_text` → `text`) and turns each reply into one
assistant `message` item. History stays bound to its client/route: an Anthropic
session holds Anthropic-only parts (thinking) and a Responses one holds native
items. No provider switching or cross-provider replay. Do not advertise tools on a transport without a complete round-trip.

Requests send no provider-specific headers. The former OpenCode compatibility
identifiers (`User-Agent: opencode/hey-ben`, `originator: opencode`) were removed
in #34 after the configured endpoint answered 200 with and without them, and both
text smoke modes plus a `--tools` read passed live without them.

## Tool loop acceptance (#10)

Keep the loop explicit: stage user input → infer → validate reply → dispatch
calls sequentially → finalize and commit a complete call/result round → infer
again until a final text reply. The conversation is the only in-session memory,
resent through the selected adapter on every inference call.

- Send native Responses function-tool schemas; parse `function_call` items and
  return one `function_call_output` per call, matched by unique, nonempty `call_id`.
  Preserve native output/reasoning metadata and order on the NEXT request without
  flattening reasoning or duplicating display text.
- Unknown tools, malformed arguments, denied/unavailable confirmation, and
  execution failures return truthful recoverable matched outcomes, not success
  strings or Anthropic-only `is_error` semantics. Keep protocol encoding at the
  client boundary and structured success/rejection/error/interruption outcomes.
- Test a full declaration/call/result/final-response round-trip, multiple calls,
  exact IDs/order, native reasoning replay, malformed/API failures, and the
  cancellation/history contract below. Preserve both text backends.
- Live-verify the actual mrpip agent's safe read-only tool round-trip with #11
  through the configured OpenCode `base_url`, including native continuation.
  Text-only smoke tests and fake handlers do not satisfy live tool acceptance.

If Anthropic tools are added later, their separate contract uses user-message
`tool_result` blocks matched by `tool_use_id` (`is_error: true` for failures).
That is not native Responses history or a prerequisite for this milestone.

### History and cancellation acceptance (#24)

#24 is an implementation/test gate for #9/#10/#15, not satisfied by documentation
or existing text-only cancellation tests. It applies to Responses and any later
tool backend.

- Never commit history or send a request containing an unanswered tool call.
  Stage assistant calls until ALL results exist; commit calls and results together,
  including the initial user message if still pending. Invalid model output is
  never committed. Failure/cancellation before a valid call reply leaves prior
  history unchanged if no round has been committed.
- Once a valid call reply enters dispatch/confirmation, finalize the round even
  if no tool started. On cancellation, stop new calls, await cleanup, preserve
  completed results, mark unstarted calls cancelled/not executed, and report
  interrupted output and uncertain side effects. Commit the complete round before
  another request or clean shutdown. Retain it if later inference fails.
- Never automatically retry inference or rerun tools after failure/cancellation.
  Display interruption/uncertainty: cancellation does not undo edits or guarantee
  a remote provider stopped billing. The terminal must await tool finalization;
  it now signals cancellation and awaits the active turn instead of dropping it.
- Test cancellation before dispatch, during confirmation/execution, and between
  calls; multiple calls, denial, unknown/malformed/failed tools; API failure after
  a completed round; NEXT-request validity; and execution counts proving no
  duplicates. Abandoned permission prompts must not authorize later actions.

## Planned tools and safety boundary

Tools use typed inputs with generated schemas and async, cancellation-aware
handlers. Keep tool definitions/dispatch simple; each handler validates its inputs
and returns structured output rather than hiding status in text.

### Required safety policy (#11, #14, #15)

- Confine dedicated file tools to the configured workspace. Reject traversal and
  symlink escapes, including parents of newly created files, and test adversarial
  paths. No external-path override in the first tools. Document filesystem race
  limits rather than claiming a hostile-process sandbox.
- Before EACH shell execution or file change, show the exact command or target
  path/change and require explicit confirmation. Denial/unavailable input executes
  nothing and returns a recoverable error. Validate workspace paths after approval
  too; confirmation never bypasses that check.
- Run shell commands in the workspace, but a cwd is NOT a sandbox: approved shell
  commands can access other paths or the network. Users must trust the workspace
  and review commands; file-tool confinement does not constrain arbitrary shell.
- Keep stdout, stderr, and termination status separate. Nonzero exits are errors
  with captured streams; distinguish spawn errors, signals, cancellation, and
  rejection. An exit code can be absent; never invent exit code zero.

### Required execution/cleanup tests (#24, #15)

Use async shell execution (`tokio::process::Command`), not blocking Tokio polling.
Bound execution time/output, report truncation, and close unused stdin. Cancellation
or timeout must terminate and reap the child and its process-group descendants so
none remain running or hold pipes open; `kill_on_drop(true)` is only a backstop.
Test Ctrl-C with stdin held open and a shell-spawned child: clean exit within five
seconds, neither child nor descendant alive; test timeout cleanup too.

Cancellation must interrupt permission waits and invalidate abandoned prompts.
Use async filesystem operations or bounded blocking work as needed;
`spawn_blocking` alone is not cancellation. Define file mutation boundaries and
report completed/uncertain effects truthfully when cancellation races a write.
Test actual cleanup/finalization, not merely that a future was dropped.

## Build order and tool acceptance

Each step must be tested and runnable by hand before advancing. Safety applies
before enabling the relevant tool, not as a later hardening exercise.

| Step | Tool/milestone | Acceptance |
|------|----------------|------------|
| Done offline | Text chat; #9 plumbing; #10 native loop | Both text backends; registry-enabled Responses rounds, native replay, errors, cancellation/history tests. |
| Done; live verified | #11 `read_file`; #10 live gate | Confined UTF-8 regular files up to 65536 bytes; sanitized errors, adversarial tests, CLI opt-in/workspace wiring. Actual-agent `scripts/smoke_read_file.py --live` passed at `40d9847`. |
| Done; live verified | #12 `list_files(path?)` | Default `.`; recursive sorted workspace-relative files/dirs, marking dirs with `/`. Shared pinned read_file path policy; skip symlinks/special files. List but do not descend into .git/target/node_modules/.venv unless selected explicitly. All-or-error bounds: 4096 scanned entries / 65536 serialized output bytes; no silent truncation. |
| Done; live verified | #14/#15 Confirmation + `bash(command)` | Terminal `y`/`yes`-only approval after the prompt shows (type-ahead discarded; EOF unavailable; Ctrl-C/abandoned prompts never approve). `bash -c` in workspace cwd, stdin closed, own process group, 300 s timeout, 32 KiB/stream cap with truncation flags. `success`/`failed` (nonzero or missing exit code)/`interrupted` with streams and status kept separate. Group killed and reaped on timeout, cancel and after exit. Actual-binary Ctrl-C test: exit <5 s, shell and descendant dead. |
| Done; live verified | #16 `edit_file(path, old_str, new_str)` | Confined (pinned openat2, no symlinks) and confirmed. Exactly one match; empty `old_str` creates only a missing file (O_EXCL, parent must exist). UTF-8 files ≤1 MiB, checked before asking. Re-checked after approval; a change made meanwhile aborts. Single-rename mutation boundary, permissions preserved, no temp file left on failure. |
| Done; live verified | #18 `code_search(pattern, path?, file_type?, case_sensitive?)` | `rg` with no shell, `--no-config`, `--regexp=` and cwd set to the pinned workspace fd; `path` checked by the shared confined policy. rg's walk skips hidden, ignored and binary files and doesn't follow symlinks. 500-column lines, a 32 KiB whole-line cap with `truncated`, 30 s timeout. No match = success with `match_count: 0`; rg errors are recoverable. |
| Done | #19/#20 diagnostics, release checks | Redacted tool/result/error display, opt-in verbose diagnostics, and synthetic end-to-end verification; see the reference. |
| Done | #46 `/compact`; #57 project instructions; #58 git snapshot | Manual summary-based history replacement with session replay support; startup instructions and git context outside conversation history. |
| Done | #59 `web_fetch` | Approval-gated HTTP(S) GET, bounded download/text output, HTML-to-Markdown conversion; see the reference for exact limits and network boundary. |

## Implementation boundaries and later ideas

Rust, one crate/binary. `reqwest` for inference, `serde`/`serde_json` for wire data,
`schemars` for typed tool schemas, Tokio for async work. Split modules only when
needed. Existing modules cover config, API/Responses, agent, terminal,
and tools; individual tool modules can follow as implemented. Configuration comes from
`MRPIP_*` or `~/.mrpip/config`. Preserve the validated
shared output-budget override and existing secret/control-character-safe display.
Verbose output is opt-in and includes private tool data; configured credentials
and auth headers must not be included in diagnostic metadata. Tool-returned secrets
are not filtered.

Use [mini-swe-agent](https://github.com/SWE-agent/mini-swe-agent) for minimal-loop
ideas, [pi](https://github.com/earendil-works/pi) for interaction ideas, and
[Firstmate](https://github.com/kunchenguid/firstmate) for the later lead/worker
product direction. Ideas, not blueprints; check licenses before reusing code.
None requires a generalized provider layer or worker abstractions now.

Deferred until a concrete need: automatic context compaction, MCP, and a web
UI. Manual `/compact`, AGENTS.md/CLAUDE.md loading, notes saved to those files
(#60), saved sessions, and the terminal UI already exist.

Mr. Pip is an orchestrator with a crew (#76): a `delegate` tool runs Socks
(scout), Mittens (worker), Garfield (critic) or Cheshire (advisor) in its own
context, each on a model that can be set per role. See "The crew" in
`docs/reference.md`. Still deferred: parallel workers in worktrees and
user-defined roles.
