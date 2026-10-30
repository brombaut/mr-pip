# hey-ben

My own coding agent.

Written in Rust.

## Development status

Implemented locally: the typed Anthropic API foundation
([#1](https://github.com/brombaut/hey-ben/issues/1), tasks #2–#4) and multi-turn
terminal chat ([#5](https://github.com/brombaut/hey-ben/issues/5), tasks #6–#7).
**Tools are not implemented yet.** Each non-blank input sends a live API request;
conversation history stays in memory until you exit.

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
endpoint. Responses schemas, native calls/results, reasoning replay, and
error/cancellation history still need implementation and tests. Anthropic-only
tool staging is not approved; simultaneous Anthropic tools are not required.
Preserve Anthropic text chat; no separate Anthropic key or direct-Anthropic live
test gates this milestone. The CLI default remains Anthropic: use `--opencode`
for the development target. This is an approved target, not implemented tools.
Gateway inference can consume your provider quota.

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
- API failures return to the prompt without automatic retry. Only successful
  user/assistant pairs enter history; re-enter a failed message to retry it.
  Unsupported tool calls are rejected without leaving an unanswered call in history.
- Only text blocks are displayed. Terminal control characters in replies and
  errors are replaced for safe display; original content, structured metadata,
  and other blocks remain intact in history. History is not saved or compacted, so long conversations
  consume increasing context and can eventually exceed the model's limit.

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

### Tool plumbing (not enabled in chat)

`src/tools.rs` provides schemars schemas, typed input deserialization, duplicate-safe
registration, and sequential async dispatch with call-ID-matched structured outcomes.
Cancellation is cooperative: handlers must observe the signal and finish cleanup;
callers must await finalization rather than drop the dispatch future. Workspace
configuration and a cancellable confirmation interface are provided, not a sandbox
or terminal permission UI. Input structs should deny unknown fields; handlers must
validate semantic constraints. The native Responses declaration encoder is tested
but not attached to requests. No real tools are registered or advertised on either
transport. #10/#11 still need the native tool round-trip and live read-only test;
#24 still needs agent history/cancellation and real shell-cleanup coverage.

### Safety at this milestone

No shell commands, file reads, or file writes are available to the model.
The approved [tool policy](PLAN.md#planned-tools-and-safety-boundary) requires
workspace-confined file tools, confirmation before shell execution or file changes,
and separate stdout/stderr/termination status. These are requirements for the
upcoming tool milestones, **not implemented protections today**. A shell working
directory alone must never be treated as a sandbox.

## Project direction

The starting point is this article: https://ghuntley.com/agent/ (✅ read). We won't follow ghuntley's workshop line by line. It's outdated, so we'll need to research current best practices for building (simple) agent harnesses.

## Next up

After reading through the first blog post, have a look at [firstmate](https://github.com/kunchenguid/firstmate). It looks really cool, and it's closer to what I'd actually like this harness to look like than a single agent.

### Later: model routing

Building on the firstmate idea: the first mate should decide which model each task goes to. It could spin up workers that run on different models, so every task gets a model that suits it.

This is pretty advanced, so it waits until the project is already well along.

### Later: agents talking to each other

[Band Desktop](https://www.band.ai/use-cases/band-desktop) looks interesting as an agent orchestrator, or at least as a way to get separate agents to communicate with each other. It might be similar to the firstmate setup. Worth a closer look once the harness is more mature, to compare how it coordinates agents with how our first mate would.

## Helpful repos for later

- [system-prompts-and-models-of-ai-tools](https://github.com/x1xhlol/system-prompts-and-models-of-ai-tools): a large collection of system prompts, internal tool definitions and model details from AI products such as Cursor, Windsurf, Devin, Claude Code, v0, Lovable, Manus and Perplexity. Useful as a reference for how real harnesses word their prompts and define their tools.
- [how-to-build-a-coding-agent](https://github.com/ghuntley/how-to-build-a-coding-agent): ghuntley's hands-on workshop that goes with the article. It's written in Go and builds the agent step by step, one file per capability: chat, read file, list files, bash, edit and code search. Good for the overall shape, but as noted above, we won't follow it line by line.
