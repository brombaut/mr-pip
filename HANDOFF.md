# Handoff

State of Mr. Pip (`mrpip`) as of 2026-11-11, for the next agent picking this up.
For the design, read [PLAN.md](PLAN.md). For behavior and safety notes, read
[docs/reference.md](docs/reference.md). Issues are tracked at github.com/brombaut/mr-pip.

The project was renamed from hey-ben on 2026-11-06 (#42): crate `mr-pip`, command
`mrpip`, env vars `MRPIP_*`, home directory `~/.mrpip/`.
The old GitHub URL redirects. Local checkouts may still be in a `hey_ben` folder.

## What exists

Mr. Pip (`mrpip`) is a small Rust terminal coding agent: one crate and one binary, built
on Tokio, reqwest, serde and schemars, with rustix for Linux syscalls and
htmd for `web_fetch`. It's
"an LLM in a loop with a few tools".

- **Config is by wire protocol, not provider** (#34). Settings come from
  `MRPIP_*` env vars, falling back to `~/.mrpip/config` (`key = value` lines,
  #38): `base_url`, `api_key` and `model` are required; `api` (`responses` or
  `anthropic`) defaults to `responses`; `max_tokens` defaults to 4096. Optional
  `context_window` enables context-fullness reporting in `/usage` and the status
  bar; it does not change provider limits. The file
  is refused unless it's private (no group/other bits, like ssh). There's no
  provider default. `--opencode` was removed in #38. See `src/config.rs`.
- **Tools are on by default** (2026-11-07); `--no-tools` turns them off and
  `api = anthropic` is always text-only. The loop works only on the Responses protocol
  and needs Linux with openat2 (kernel 5.6+). Six tools are registered in
  `src/main.rs`, in this order:
  - `read_file` and `list_files`: read-only. They're confined by a pinned
    openat2 workspace descriptor with `RESOLVE_BENEATH|NO_SYMLINKS`
    (`src/workspace.rs`).
  - `code_search` (`src/code_search.rs`): ripgrep with no shell and
    `--no-config`. Its cwd is `/proc/self/fd/<pinned root>`, and output is capped
    at 32 KiB. No match counts as a success.
  - `bash` (`src/bash.rs`): needs approval. It runs in its own process group,
    which is killed on timeout, on cancel and after exit. 300 s timeout, 32 KiB
    per stream.
  - `edit_file` (`src/edit_file.rs`): needs approval. `old_str` must match
    exactly once, or an empty `old_str` creates a new file. The file is re-checked
    after approval, then written with a temp file and a single rename.
  - `web_fetch` (`src/web_fetch.rs`, #59): needs approval (a URL can exfiltrate).
    One reqwest GET, http(s) only, 30 s timeout, 2 MiB download cap, 32 KiB
    text cap. HTML goes through `htmd` to Markdown, links inline. No search:
    finding URLs needs a search index someone hosts, deferred on purpose.
- **Hosted `web_search`** (#54): `web_search = on` makes `ResponsesClient`
  also declare `{"type":"web_search"}` in tool rounds. The provider runs it;
  `validate_item` accepts `web_search_call` items with tools on, and
  `agent::web_search_events` reports each one as a finished `web_search` tool
  call, so display (redacted), `/tools` counts and session logs reuse the tool
  paths. Off by default; the OpenCode router drops it silently today.
- **Approval prompt** (`Approvals`/`Prompt` in `src/chat.rs`,
  `Approval::from_answer` in `src/tools.rs`, `prompt_text` in `src/render.rs`):
  only `y`/`yes` approves. Type-ahead is discarded and EOF denies. Every payload line is prefixed with `  | `, and
  control and bidi characters show as `�` (#36).
- **`--verbose`** (`display_event` in `src/render.rs`): opt-in raw tool
  inputs/outcomes plus API request/response metadata, as one JSON line each on
  stderr. `bash` and `rg` children run without `MRPIP_API_KEY`
  (`tests/tool_env.rs`, a separate binary because it mutates the env).
- **Release automation** (#52): cargo-dist 0.34 (`dist-workspace.toml`,
  generated `.github/workflows/release.yml`; regenerate with `dist generate`,
  don't hand-edit). Pushing a `vX.Y.Z` tag matching `Cargo.toml` builds static
  `x86_64`/`aarch64-unknown-linux-musl` binaries on native runners and makes a
  GitHub Release with a shell installer, and CI publishes the unscoped `mr-pip`
  npm package (needs the `NPM_TOKEN` repo secret). Prerelease tags
  (`v0.2.0-rc.1`) make a GitHub prerelease and skip npm. MIT licensed.
  `mrpip --version` prints the version. Check GitHub Releases/npm before
  documenting a public install command; publication is not established by this file.
- **Saved sessions** (#41, `src/session.rs`): every chat is appended live to
  `~/.mrpip/sessions/<id>.jsonl` (dir `0700`, files `0600`, never the key), one
  JSON event per line, recorded by `chat::turn`/`chat::finish`. `turn` lines carry
  committed history; `--resume ID|last` replays them. `sessions = off` disables
  it. Tests that don't cover sessions set `MRPIP_SESSIONS=off`.
- **Terminal UI** (#39; `Style`, `banner`, `markdown` in `src/render.rs`):
  Pip start screen (half-block art, ASCII without color), spinner with elapsed
  time, colored labels, a token footer per turn, markdown styling, and a line
  diff in the edit_file prompt (`diff` in `src/edit_file.rs`). Only when all
  three streams are TTYs; `NO_COLOR` removes color. Plain output is
  byte-for-byte unchanged, so the existing exact-output tests still apply.
- **Line editing** (`src/line_editor.rs`): on a TTY, `RawMode` (ICANON/ECHO off,
  ISIG kept, restored on drop) plus `spawn_keys` deliver `Input::Key`s; the chat
  loop owns an `Editor` and draws it. Pipes and tests send `Input::Line`. Keys
  typed mid-turn edit the next message; approvals use a fresh editor. During a
  turn the live region is the spinner row, the same input box and the bar
  (`draw_live` in `src/terminal.rs`), with the cursor in the box; `live_rows`
  is how far up its top is, for erasing it before anything prints.
- **Command input** (#80, #81): `chat::COMMANDS` is the one list of names.
  `chat::command_len` tells the box what to color, `chat::completions` what Tab
  can finish; the matches show in the status bar hint (`idle_hint`, `edit` in
  `src/terminal.rs`). There are no skills in Mr. Pip, so only commands complete.
- **Queued messages** (#82): Enter mid-turn pushes the editor's line onto
  `queue` in `run_chat_with_prompts`; the loop pops it instead of drawing the
  prompt. Esc drops the queue into the editor's history. Terminal only.
- **Ctrl-C** (#79): on a terminal `main.rs` hands the SIGINT stream to the chat
  loop (`ChatOptions::interrupts`). At the prompt `Editor::interrupt` clears the
  line and a second in a row exits; mid-turn one Ctrl-C still interrupts and
  exits. On pipes SIGINT is the `shutdown` future, as before.
- **Esc** (#40): mid-turn `Key::Esc` cancels via the turn's `Cancellation`. If no
  bash/edit_file side effect happened (`changed` in `chat::turn`),
  `Agent::truncate_history` drops the turn and the message goes back in the
  editor; the session log gets a `cancelled` turn.
- **Frontend-neutral core** (#45, `src/chat.rs`): `chat::turn` and
  `chat::finish` own the turn lifecycle (session logging, the Esc rollback rule,
  token counts), and `Prompt::answer` logs approvals. `src/terminal.rs` is the
  only frontend: input, spinner, prompts and printing. A second frontend (e.g. a
  GUI) would call the same functions; there's no server or protocol yet.
- **Slash commands** (#44, `parse`/`command` in `src/chat.rs`): `/help`, `/new`,
  `/resume`, `/sessions`, `/model`, `/config`, `/usage`, `/tools`, `/compact`, `/exit`; `//` sends a literal `/`.
  Each is logged as a `command` line. `ChatOptions` owns the session, so `/new`
  and `/resume` can replace it; `chat::resume` holds the api/tools checks shared
  with `--resume`. `/usage` and `/tools` (#47) read
  `chat::Stats`, which `chat::turn` fills from events (tokens per answering
  model, tool outcomes); `/new` and `/resume` reset it, and a resumed session's
  logged `response` usage is shown separately. Per-model totals are there for #49.
- **Compaction** (#46): `/compact` asks the current model for a summary in
  one request and replaces history only on a complete, nonempty text reply. It
  executes no tool calls and leaves history unchanged on failure or cancellation.
  System instructions stay outside history. A session `compact` event stores the
  replacement history for resume; earlier log records remain on disk. There is no
  automatic compaction. See `Agent::compact` and the reference docs.
- **System prompt and history types** (#55, `src/api.rs`): internal types use
  OpenAI Responses names. History is a list of raw Responses items
  (`api::Item`), and `api::Request` has `instructions`, `max_output_tokens` and
  `input`. `ResponsesClient` sends them almost unchanged; `AnthropicClient`
  renames them and turns each reply into one assistant `message` item. The system
  prompt (`prompts/system.md`, plus `prompts/system-tools.md` with tools, plus
  workspace/OS/date from `chat::system_prompt`, plus with tools the approval
  level and the CLI tools found on `PATH` from `chat::approvals` and
  `chat::cli_tools`, #71, plus a startup git snapshot
  from `chat::git_snapshot` with tools, #58, plus AGENTS.md/CLAUDE.md from the
  workspace up to the git root and `~/.mrpip/AGENTS.md` via
  `chat::project_instructions` with tools, #57) is `instructions`, so it lives
  outside history. Research notes are in `docs/system-prompts.md`.
- **Display rules**: tool activity goes to stderr. Paths are shown only for
  `read_file`, `list_files` and `edit_file`; `web_fetch` shows its URL. Other
  inputs are redacted and outputs show only counts or status. Keep it that way
  without `--verbose`: tests check that private tool contents are not displayed.
  Paths, URLs and ordinary assistant text may still contain sensitive data.

## How to build and check

The toolchain may not be on PATH. On Ben's machine it's in `~/.cargo/bin`
(`export PATH=$HOME/.cargo/bin:$PATH`); in the OpenCode sandbox use:

```sh
export RUSTUP_HOME=/tmp/opencode/hey-ben-rustup
export PATH=/tmp/opencode/hey-ben-rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin:$PATH
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --check
(cd scripts && python3 -m unittest)
```

For a live check, use only a synthetic workspace in a scratch directory, never
real files. Settings come from `~/.mrpip/config` (or `MRPIP_*`); for the local
OpenCode router that's `base_url = "http://127.0.0.1:8787/v1"`, `model = "auto"`:

```sh
printf 'Use code_search to find X\n' | (cd /tmp/scratch-ws && /path/to/mr-pip/target/debug/mrpip)
```

Historical live checks are recorded in [docs/reference/verification.md](docs/reference/verification.md).
Do not infer live verification of newer tools from those earlier checks.

## Open work, in suggested order

Epic 5 (#17) is done: #37 (CI ripgrep), #20 (setup docs + live smoke) and #19
(`--verbose`) closed on 2026-11-04. #23 (live Anthropic test) was closed as
not planned: there's no key, and the OpenCode router has no `/v1/messages`. The
Anthropic client has still never handled a real response. #42 (rename to Mr. Pip)
merged on 2026-11-06, and #38 (installable CLI,
`~/.mrpip/config`, `--opencode` removed), #41 (saved and resumable sessions),
#39 (terminal UI and line editing) and #40 (Esc cancels) landed the same day.
#45 (review pass) landed on 2026-11-07: `src/chat.rs` is now the
frontend-neutral core and rendering lives in `src/render.rs`. #44's first set of
slash commands landed the same day.

- **#31: subagents.** Future work; design notes only. `/compact` (#46) is
  implemented; see above. Check the issue tracker for current priorities.

## Conventions and gotchas

- **Process**:
  - Work goes straight to `main`, and each commit references its issue. (The
    #42 rename went through a PR because it renamed the GitHub repo.)
  - Close an issue with a comment that names the commit.
  - Issues labelled `monitor` come from an automated build monitor, which
    re-reads them about every 10 minutes. If one says "needs Ben's decision", ask
    Ben; don't decide it yourself.
- **Code**:
  - The style is deliberately minimal ("ponytail"). A known shortcut is marked
    with a `ponytail:` comment that names its limit (see `src/bash.rs`,
    `src/edit_file.rs` and `src/code_search.rs`).
  - Every safety-relevant branch has a test. The adversarial tests (symlinks,
    traversal, prompt spoofing, Ctrl-C) are the point; don't weaken them.
- **Tool count**: adding a tool means updating the declared-tool assertions in
  `tests/binary.rs` (currently 6, or 7 with `web_search = on`), the `TOOLS` list in `src/render.rs`, and
  the usage text in `src/main.rs`.
- **Credentials**: never print, echo or log them.
