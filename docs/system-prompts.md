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

- `prompts/system.md`: identity and communication. Always sent.
- `prompts/system-tools.md`: how to use the tools, approvals, testing, and
  destructive commands. Sent only when tools are on.
- `chat::system_prompt` adds an `# Environment` section: the workspace (or a
  line saying tools are off), the OS, and today's UTC date.
- It goes in `Request::instructions`, sent as `instructions` on the Responses
  API and as `system` on Anthropic. It isn't part of history, so `/compact`,
  `/new` and `/resume` keep it, and session logs don't store it.

Not done yet: loading AGENTS.md/CLAUDE.md, and git status in the environment section.
