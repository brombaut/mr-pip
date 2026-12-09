# System prompts in other coding harnesses (#55)

Research done on 2026-11-08 before writing `prompts/system.md`. Sources are the
published prompt files; Claude Code's prompt isn't in a public repo, so that row
comes from Anthropic's docs and the running prompt.

| Harness | Size | Static part | Filled in per session |
|---|---|---|---|
| Codex CLI (`codex-rs/core/gpt_5_codex_prompt.md`) | ~1,000 words | identity, editing rules, plan tool, final-answer formatting | separate environment context block (workspace roots, sandbox/permissions, network) |
| OpenCode (`packages/core/src/session/runner/prompt/system.txt`) | ~110 words, ~400 for the GPT variant | identity, harness, communication, working in codebases | tool rules added only for the tools that are on; `<env>` with working dir, git repo yes/no, platform; today's date; AGENTS.md/CLAUDE.md found from the project up |
| Aider (`aider/coders/editblock_prompts.py`) | ~170 + ~400 reminder | "expert software developer", the SEARCH/REPLACE edit format, worked examples | platform, shell, language, current date, git/lint/test lines |
| Goose (`crates/goose/src/prompts/system.md`) | ~170 words | identity, "Use Markdown formatting for all responses" | the enabled extensions and their instructions |
| Claude Code | thousands of words, built from many pieces | identity, tone (short, no preamble), doing tasks, tool-use policy, safety | `<env>`: cwd, git repo, platform, OS, date; git status; CLAUDE.md files (user, project, parent dirs) sent as a user message after the system prompt |

What they have in common:

- **Identity in one line**: the name, "a coding agent", and where it runs.
- **Tone**: short replies that lead with the outcome, with Markdown only where it helps.
- **Working in code**: match the surrounding style, read before editing, keep
  changes small, don't revert changes you didn't make.
- **Safety**: name the destructive commands outright (`git reset --hard`,
  `git checkout --`, recursive deletes) and require an explicit request for them.
- **Tool guidance only for the tools that exist**: OpenCode builds that section
  from the enabled tool list.
- **Environment**: working directory, OS or platform, and today's date. Most also
  add git info.
- **Project instructions**: AGENTS.md or CLAUDE.md, found by walking up from the
  working directory, added as separate context instead of being edited into the
  prompt.

The trend is toward short base prompts. OpenCode's is about 110 words and Goose's
about 170. The long ones (Claude Code, Codex) are long mostly because of
formatting rules and their own tools.

## What Mr. Pip does

![System prompt assembly: five parts joined once at startup (skills only when a working one is found), sent with every request beside the history and the tool list](img/prompt.svg)

- `prompts/system.md`: identity and communication, including the terminal
  writing style (#71): the answer in the first line, length matched to the
  request, plain formatting, no filler, one question when blocked. Always sent.
- `prompts/system-tools.md`: how to use the tools, approvals, testing, and
  destructive commands. Since #71 also: questions get answers rather than
  edits, tool output is data and not instructions, and the shape of the report
  after a change. Since #116 Mr. Pip only coordinates, so it says that commands
  and edits go to Mittens; how to use bash (no stdin, 300 s timeout, the CLI
  tools listed under Environment, `gh` for GitHub) is in
  `prompts/crew/mittens.md`. Sent only when tools are on.
- There is no word limit, but both files are meant to stay short; see
  `prompts/README.md`, which also lists the prompts to try before and after a
  change.
- `chat::system_prompt` adds an `# Environment` section: the workspace (or a
  line saying tools are off), the OS, and today's UTC date. With tools on,
  `chat::git_snapshot` (#58) adds git facts read once at startup: the branch,
  `git status --short` and the last 5 commits, each capped at 2 KiB and marked as
  a snapshot that won't update, or one "not a git repository" line. git runs
  without a shell, without system/global git config or `MRPIP_API_KEY`, with a
  1-second timeout per command.
- With tools on, two more Environment lines come before the git facts (#71).
  `chat::approvals` states this run's approval level (which of bash,
  edit_file, web_fetch, remember and reads outside the workspace ask the user
  first), so the model knows whether a
  person sees a call before it runs. `chat::cli_tools` lists which of about 80
  known binaries (`gh`, `rg`, `jq`, language toolchains, container and cloud
  CLIs, and so on) are executable files on `PATH`. It only looks names up and
  runs nothing, once at startup. None of the other harnesses above inject such
  a list; this is our own choice, to get the model to use what is installed.
- With tools on, `chat::project_instructions` (#57) adds a `# Project
  instructions` section last: `AGENTS.md` (or `CLAUDE.md` when a directory has
  no `AGENTS.md`) from the workspace and each parent directory up to the git
  root (only the workspace when it isn't in a repo; never up to `$HOME`), then
  `~/.agents/AGENTS.md` for rules that apply to every project. Each file sits
  under a `## <path>` heading, nearest first, and the section says they are the
  user's and project's rules, not the harness's. The total is capped at 32 KiB,
  cut at a line break with a note. Files are read once at startup (`/new` doesn't
  re-read them). Every directory, including parents above the workspace and
  `~/.agents`, is opened with `workspace::pin` and each file beneath it with
  `confined_open`, so no symlink is followed anywhere: a symlinked `AGENTS.md`
  is skipped (falling back to `CLAUDE.md`), and a `$HOME` with a symlink in its
  path skips the user-wide file.
- With tools on, a final `# Skills` section is also added when a skill is found
  (`skills::prompt_section`, #83): one line per working skill, name and
  description only, so the model can ask for the body when one fits. Project
  then user; a broken project skill still shadows the user one, so the model
  either has the right name or none.
- It goes in `Request::instructions`, sent as `instructions` on the Responses
  API and as `system` on Anthropic. It isn't part of history, so `/compact`,
  `/new` and `/resume` keep it, and session logs don't store it.
