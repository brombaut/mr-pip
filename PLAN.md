# hey-ben architecture plan

Based on Geoffrey Huntley's workshop: https://ghuntley.com/agent/
(code: https://github.com/ghuntley/how-to-build-a-coding-agent)

The big idea: a coding agent is **an LLM in a loop with a few tools**. The workshop
shows a small implementation, not a line-count target. The model requests actions;
the program validates and carries them out within its tool policy.

## Reference projects and long-term direction

Use these projects as sources of ideas, not blueprints to combine wholesale. Study
what each does well, then choose what fits hey-ben. Check licenses before reusing
code.

- [Firstmate](https://github.com/kunchenguid/firstmate) is the reference for the
  long-term product shape: a lead agent coordinating workers. Learn from its
  delegation, worker visibility, and task division. Treat this as a destination,
  not the first implementation; workers introduce lifecycle, context, cancellation,
  failure-handling, and workspace-isolation concerns.
- [pi](https://github.com/earendil-works/pi) is a reference for harness and
  interaction ideas: a unified LLM API, an agent loop, a TUI, and a coding-agent
  CLI. Its breadth can encourage scope creep, so don't build a generalized
  provider layer or polished TUI until the single-agent workflow shows they're
  needed.
- [mini-swe-agent](https://github.com/SWE-agent/mini-swe-agent) is a reference for
  a focused, minimal agent loop. Its benchmark results show that a small harness
  can be effective, but code size alone isn't the lesson: task setup, environment,
  tool behavior, and evaluation matter too.

Build the smallest useful single-agent coding assistant first, while keeping its
boundaries clear enough that it could later run as a worker. The agent owns a
conversation and loop, receives a workspace and tool set, and can return a result
to a future coordinator. Do not build worker routing, shared team state, or model
routing until there's a concrete need for them.

## Approved decisions and current status (#21, #22)

This plan is the source of truth for the approved direction. PLAN_REVIEW.md is
historical review input; its safety and structured-result recommendations below
are adopted, not deferred. These decisions do not mean the tools exist today.

**Existing:** tested, non-streaming, text-only terminal chat with in-memory
history. Direct Anthropic Messages is the default. The explicitly scoped
`--opencode` inference adapter is retained as an exception to the original
Anthropic-only plan, not permission to build a general provider framework.
No model defaults change. No model-facing tools or permission UI exist yet.
A two-turn OpenCode-route live smoke test passed; direct Anthropic live validation
is still outstanding. Offline tests are not evidence of live provider access.

**Approved development target (#21):** Ben explicitly decided, "Yes absolutely,
we'll use opencode as our endpoint for now." **OpenCode/Responses is REQUIRED for
the first tool-enabled milestone (#9/#10)**, including live verification of the
actual hey-ben agent through the existing discovered inference endpoint. No
separate Anthropic key or direct-Anthropic live test gates this milestone.
Anthropic-only tool staging is not approved; simultaneous Anthropic tool support
is not required. Preserve the existing Anthropic text backend and its offline
coverage. This development target does not change the CLI: Anthropic remains the
default and OpenCode still requires `--opencode`.

**Shared plumbing (#9):** `src/tools.rs` now generates input schemas from typed
Rust inputs, rejects duplicate registrations, and dispatches JSON argument strings
sequentially with matched structured outcomes and cooperative cancellation. Its
context carries workspace configuration and a cancellable confirmation interface,
not workspace enforcement or a terminal permission UI. Handlers must finish cleanup
before returning; the future must not be dropped to cancel side-effecting work.
`responses::function_tool_declarations` encodes native declarations but is deliberately
not attached to requests. Offline fake-handler tests are not live tool verification.
No real tools are registered. #10 still owns native calls/results, ID validation,
complete-round history, terminal cancellation integration, and live tool verification
with #11; #24 remains open for those tests and real shell cleanup in #15.

**Planned, not implemented:** add tools incrementally on that target with
workspace-confined file access, confirmation before shell execution or file
changes, structured command results, and cancellation-safe tool/history handling.

Keep both text-chat paths working. Today both reject unsupported tool use.
Responses tools need tested declarations, calls, results, native replay, and
failure/cancellation handling, not an assumed translation from Anthropic history.
Do not advertise tools on a transport that cannot complete their round-trip.

### Narrow OpenCode boundary and identification

`src/opencode.rs` discovers the selected route using
`opencode api get /api/model/default`; hey-ben then calls its inference endpoint
directly. It does not use OpenCode agents, sessions, tools, or permission policy.
Only `@opencode/ai/providers/openai/responses` and
`@opencode/ai/providers/openai-compatible/responses` routes with `baseURL` and
`apiKey` are currently accepted. OAuth-only routes and other protocols remain
unsupported. Discovered credentials must not be printed or persisted.

The shared Rust request shape is Anthropic-oriented, **not portable native
history**. `ResponsesClient` preserves native output/reasoning metadata in
`ContentBlock::Other` wrappers tagged `__hey_ben_responses_item`, and suppresses
its duplicate display text during replay. Those wrappers are private to that
adapter and invalid as Anthropic content. A conversation stays bound to its
client/route; no provider switching or cross-provider history replay is supported.
Any future conversion needs a separate explicit design and tests, not reuse of
these wrappers as if they were a common wire format.

The existing Responses client sends `User-Agent: opencode/hey-ben` (which names
hey-ben under an OpenCode prefix) and `originator: opencode` (which declares an
OpenCode origin). These are compatibility identifiers, not proof that the request
was executed by OpenCode. Source and mock tests confirm the values are sent;
the existing live smoke test does not establish whether either header is required
or whether a provider/plan authorizes third-party use. **Follow-up in #21:** verify
the actual gateway's identification requirements and applicable provider/plan
policy from authoritative evidence, then test any identification change. Do not
claim terms compliance, silently remove potentially required headers, or block
the approved inference support on an unverified assumption.

## Language / deps

- Rust. The workshop is in Go, so its code is a reference for the shape, not something to copy.
- `reqwest` calls Anthropic Messages directly by default, or the explicitly selected
  Responses inference route through the narrow OpenCode adapter (no SDK needed).
- `serde` / `serde_json` handle the request and response JSON.
- `schemars` turns Rust structs into tool input schemas.
- `tokio` as the async runtime (needed by `reqwest`).
- `ANTHROPIC_API_KEY` comes from the environment in default mode; `--opencode`
  discovers its route credential instead.
- Single binary, single crate. Split into a few modules only when one file gets too big.

## The pieces (including the planned tool registry)

```
┌──────────────────────────────────────────────┐
│ Agent                                        │
│   client         -> selected inference route │
│   getUserMessage -> reads a line from stdin  │
│   tools          -> Vec<ToolDefinition>      │
│   conversation   -> Vec<Message> (memory)    │
└──────────────────────────────────────────────┘
```

The `conversation` list is the agent's only in-session memory and is resent on
every API call using its selected adapter. Today `Agent::send_message` stages a
user message and commits only a validated user/assistant pair. API failure or
cancellation leaves history unchanged, and tool requests are rejected entirely.

## Planned tool loop (not implemented)

```
read nonblank user input; stage it in pending history
call the selected client with only its supported tool declarations
validate and stage the structured assistant reply
while reply contains tool calls:
  dispatch calls sequentially through workspace/confirmation policy
  collect one matched result per call, including recoverable errors
  stage protocol-native matched results; commit the complete call/result round
  call the model again with that complete history
  validate and stage the next assistant reply
commit final text reply; return to the prompt
```

For the required OpenCode/Responses target, send Responses function-tool schema
declarations; parse native `function_call` items and return one
`function_call_output` per call, matched by `call_id`. Preserve native output
items, reasoning metadata, and ordering through subsequent requests without
flattening reasoning into text or duplicating displayed text. Test multiple calls,
malformed arguments, unknown tools, denial, execution errors, and cancellation;
encode recoverable error outcomes truthfully in the matched output, not an
Anthropic-only `is_error` field. Never advertise tools before this round-trip works.

If Anthropic tools are added later, their results are a **user** message containing
`tool_result` blocks matched by `tool_use_id`, with `is_error: true` for recoverable
failures. That is a separate wire contract, not portable native Responses history.
Simultaneous implementation is not a prerequisite for the first tool milestone.

### Partial-turn history contract (#24; implementation still required)

#24 is an implementation acceptance gate for #9 (async dispatch), #10 (tool
rounds/history), and #15 (shell cancellation/cleanup), not closed by this plan.
The contracts below apply to the required OpenCode/Responses target and any later
tool backend; a result round may contain multiple native result items rather than
one Anthropic user message.

A committed history or outgoing request must never contain an unanswered tool
call. Stage the assistant call message until all its calls have outcomes, then
commit those calls and all their native results together (including the
initial user message if it has not yet been committed).

- A failure/cancellation before a valid assistant tool-call reply leaves prior
  history unchanged if no round has been committed. Invalid model output is never
  committed. Once a valid call reply enters dispatch/confirmation, finalize its
  round as below even if no tool has started.
- Once a tool round completes, retain it even if the next inference call fails.
  Do not discard evidence of an edit or command merely because final text failed.
- On cancellation during execution/confirmation, stop dispatching new calls,
  finish cleanup, and finalize one result for every pending call: retain completed
  results, mark unstarted calls cancelled/not executed, and report interrupted
  calls with observed output and any uncertain side effects. Commit only the
  complete call/result round before allowing another request or clean shutdown.
- Never automatically rerun tools or retry inference after failure/cancellation.
  Display the interruption and any uncertain effects; cancellation does not undo
  a completed edit or guarantee that a remote provider stopped billing.

This requires explicit cancellation/finalization in the future loop and terminal
integration; simply dropping the current `send_message` future is not sufficient
once tools can have side effects. #24 stays open until tests cover cancellation
before/during/between calls, multiple calls, denied/unknown/failed tools, API
failure after a completed round, valid next-request history, and no duplicate
execution.

## Planned tools and safety boundary

Each definition supplies a name, model-facing description, schema generated from
an input struct via `schemars`, and an **async, cancellation-aware** handler.
The old synchronous `fn(Value) -> Result<String, String>` sketch is superseded.
The handler contract is conceptually `execute(input, context).await -> outcome`;
concrete Rust types belong to the tool plumbing milestone, not this document.

The context carries the configured workspace, confirmation interface, and a
cancellation signal. Outcomes distinguish success, rejection, execution failure,
and interruption, and carry structured output. Protocol encoding belongs at the
client boundary; do not flatten execution status into an ambiguous success string.

### Required safety policy (#11, #14, #15)

- Confine dedicated file tools (`read_file`, `list_files`, `edit_file`, and
  `code_search`) to the configured workspace. Resolve paths against it and reject
  traversal and symlink escapes, including parent paths of newly created files.
  Test adversarial paths; document filesystem race limitations rather than claim
  a hostile-process sandbox. No external-path override is part of the first tools.
- Before **each** shell execution or file change, show the exact command or target
  path/change and require explicit confirmation. Denial or unavailable input must
  not execute the action and must return a recoverable error result. Workspace
  validation is still required after approval; confirmation is not a path bypass.
- Run shell commands in the configured workspace, but **a working directory is
  not a sandbox**. An approved shell can read/write elsewhere or use the network.
  The user must trust the workspace and review commands; file-tool confinement
  does not constrain arbitrary shell behavior.
- Preserve command `stdout`, `stderr`, and termination status separately. A
  nonzero exit is an error outcome with captured streams; spawn errors, signals,
  cancellation, and permission rejection must not be disguised as exit code zero.
  An exit code can be absent when the process did not exit normally or never ran.

### Required async/cancellation policy (#24)

Never execute blocking shell work on Tokio's async polling thread. Use
`tokio::process::Command` with explicit cancellation, bounded execution time, and
child cleanup (`kill_on_drop(true)` is a backstop, not the entire policy). Close
unused stdin so commands cannot wait indefinitely for model-supplied input.
Terminate and reap the child on cancellation/timeout; handle its process group
so shell descendants do not remain running or hold output pipes open. Bound
output capture and report truncation explicitly. Cancellation must also interrupt
permission waits, not leave a prompt capable of authorizing an abandoned call.

Use async filesystem operations or bounded blocking work where necessary. Moving
work to `spawn_blocking` alone does not make it cancellable: started blocking work
continues after its join future is dropped. File changes need a defined mutation
boundary and truthful outcome if cancellation races with a completed write.
Tests must demonstrate prompt shutdown and child/descendant cleanup, not just
that the Rust future was dropped. These requirements are planned, not provided
by the existing text-chat cancellation tests.

Tools, in the order we build them after the shared safety/loop contracts:

| # | Tool          | Input                       | Does                                                                 |
|---|---------------|-----------------------------|----------------------------------------------------------------------|
| 0 | (none)        |                             | Plain chat loop. Proves the API call and conversation history work.   |
| 1 | `read_file`   | `path`                      | Returns workspace-confined contents or a missing/unreadable-file error. |
| 2 | `list_files`  | `path?` (default `.`)       | Lists workspace-confined files/dirs recursively; marks dirs with `/`. |
| 3 | `bash`        | `command`                   | After confirmation, runs `bash -c` in the workspace; returns separate stdout, stderr, and termination status. |
| 4 | `edit_file`   | `path`, `old_str`, `new_str` | After confirmation, edits a workspace-confined path; `old_str` must match exactly once. Empty `old_str` + missing file creates it. |
| 5 | `code_search` | `pattern`, `path?`, `file_type?`, `case_sensitive?` | Wraps `rg` within the workspace boundary. |

Each step should be runnable and tried by hand before moving on (e.g. "read
riddle.txt", "run git status", "create fizzbuzz.js").

## Output / debugging

- Existing terminal output uses `You:`, provider-neutral `Assistant:`, errors, and
  truncation warnings; it sanitizes control characters for display without
  changing stored content.
- Planned tool activity output: `tool: name(input)`, `result:`, `error:`;
  colour and a `--verbose` flag are not implemented. Verbose logs should expose
  calls and conversation length without leaking credentials or private metadata.

## Deliberately NOT doing (yet)

- Streaming responses
- Context window management or summarising long conversations
- System prompt / AGENT.md loading
- Subagents, MCP, or a web UI

All of these are reasonable later additions on top of the same loop.

## UI inspiration for later

Cohere's [Lessons from scaling teams of frontier coding agents](https://cohere.com/blog/lessons-from-scaling-teams-of-frontier-coding-agents)
has a really cool GIF of a UI that would be a nice direction for hey-ben further
down the line, especially once there's a first mate running a team of workers.

## Persistent memory (later)

Some way for the agent to remember things across sessions. It's only a rough
idea for now and it belongs much further down the line, so it's not part of the
first build.

## Layout

Existing: `src/main.rs` wires flags, selected client, input, and shutdown;
`src/config.rs` holds Anthropic settings and the shared validated
`HEY_BEN_MAX_TOKENS` output budget (4,096 by default); `src/api.rs` handles typed Messages;
`src/agent.rs` owns history; `src/terminal.rs` handles input/display;
`src/opencode.rs` discovers the route; `src/responses.rs` handles native replay.

Existing shared plumbing: `src/tools.rs` for definitions, schema, dispatch, and
context. Planned: `src/tools/*.rs` for individual tools. Split further only when needed.

## Build order checklist

- [x] Create the Rust crate, deps, and tested plain chat loop (issues #2–#7).
- [x] Add narrow OpenCode Responses text inference and verify two live turns;
  direct Anthropic live smoke test remains outstanding.
- [x] Resolve #21 backend scope: OpenCode/Responses required for first tools;
  preserve Anthropic text/default, no separate Anthropic key gate.
- [ ] Add Responses schemas/native calls/results and async tool plumbing (#9/#10),
  complete-round history/cancellation tests (#24), workspace validation, and
  confirmation policy (#14) before dangerous tools.
- [ ] Add workspace-confined `read_file` (#11) and its tested tool round-trip;
  live-verify the actual agent via the existing OpenCode endpoint before advancing.
- [ ] Add `list_files`
- [ ] Add `bash`
- [ ] Add `edit_file`
- [ ] Add `code_search`
- [ ] Add the `--verbose` logging throughout
