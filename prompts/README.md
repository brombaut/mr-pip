# Prompts

Every model-facing instruction the harness sends. Each file is compiled in with `include_str!` (trailing newline trimmed), so nothing is read at runtime.

| File | Sent when |
|---|---|
| `system.md` | Every request: the system prompt (`instructions` on Responses, `system` on Anthropic), followed by an `# Environment` section built in `chat::system_prompt` (workspace, OS, date; with tools, a git snapshot from `chat::git_snapshot`), then with tools a `# Project instructions` section of AGENTS.md/CLAUDE.md files from `chat::project_instructions` |
| `system-tools.md` | Every request while tools are on: added after `system.md` |
| `compact.md` | `/compact`: appended as the last user message to ask for a summary |
| `compact-note.md` | After `/compact`: the note that replaces the old history, followed by the summary |
| `tools/<name>.md` | Tool description, in every request while tools are on (`read_file`, `list_files`, `code_search`, `bash`, `edit_file`) |

Tool *parameter* descriptions are `///` doc comments on each tool's `Input` struct in `src/` (schemars turns them into the JSON schema; it can't take them from a file).

Tool error messages the model reads stay in code.
