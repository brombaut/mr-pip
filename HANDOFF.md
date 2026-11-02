# Handoff

State of `hey-ben` as of 2026-11-01, for the next agent picking this up.
For the design, read [PLAN.md](PLAN.md). For behavior and safety notes, read
[README.md](README.md). Issues are tracked at github.com/brombaut/hey-ben.

## What exists

`hey-ben` is a small Rust terminal coding agent: one crate and one binary, built
on Tokio, reqwest, serde and schemars, with rustix for Linux syscalls. It's
"an LLM in a loop with a few tools".

- **Config is by wire protocol, not provider** (#34). All four of these are
  required: `HEY_BEN_API` (`anthropic` or `responses`), `HEY_BEN_BASE_URL`,
  `HEY_BEN_API_KEY` and `HEY_BEN_MODEL`. There's no provider default (#35 was
  decided as option (a)). `--opencode` is only a helper: it fills that same
  config from `opencode api get /api/model/default`. See `src/config.rs` and
  `src/opencode.rs`.
- **`--tools`** turns on the tool loop. It works only on the Responses protocol
  and needs Linux with openat2 (kernel 5.6+). Five tools are registered in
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
- **Approval prompt** (`src/terminal.rs`, `TerminalConfirmation` and
  `prompt_text`): only `y`/`yes` approves. Type-ahead is discarded and EOF
  denies. Every payload line is prefixed with `  | `, and control and bidi
  characters show as `�` (#36).
- **Display rules**: tool activity goes to stderr. Paths are shown only for
  `read_file`, `list_files` and `edit_file`. All other inputs and outputs show as
  `[redacted]` or as counts. Keep it that way: tests assert that nothing private
  leaks.

## How to build and check

The toolchain isn't on PATH in this environment:

```sh
export RUSTUP_HOME=/tmp/opencode/hey-ben-rustup
export PATH=/tmp/opencode/hey-ben-rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin:$PATH
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --check
(cd scripts && python3 -m unittest)
```

For a live check, use only a synthetic workspace in a scratch directory, never
real files:

```sh
printf 'Use code_search to find X\n' | ./target/debug/hey-ben --opencode --tools --workspace /tmp/scratch-ws
```

The OpenCode route was verified live for chat and for each of the five tools.

## Open work, in suggested order

1. **#20: setup docs and the end-to-end smoke test.** This finishes Epic 5 (#17).
   Write down the prerequisites, including `rg`. Then run each tool by hand:
   read a file, `git status` through bash, edit a test file, search code.
2. **#19: `--verbose`.** Log API calls, tool inputs and outputs, and history
   length to stderr. Watch out: the current display deliberately redacts tool
   inputs and outputs. Verbose output has to be explicitly opt-in, and it must
   never print `HEY_BEN_API_KEY`.
3. **#23: live Anthropic Messages smoke test.** This needs a real Anthropic key,
   so it's Ben's to run. `src/api.rs` has never handled a real response.
4. **Close #17** once #19 and #20 are done.
5. **#31: subagents.** Future work; design notes only.

## Conventions and gotchas

- **Process**:
  - Work goes straight to `main`, and each commit references its issue.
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
  `tests/opencode_cli.rs` (currently 5), the name list in `terminal.rs`'s
  `display_event`, and the usage text in `src/main.rs`.
- **Credentials**: never print, echo or log them.
