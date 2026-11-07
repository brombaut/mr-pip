# Prompts

Every model-facing instruction the harness sends. Each file is compiled in with `include_str!` (trailing newline trimmed), so nothing is read at runtime.

| File | Sent when |
|---|---|
| `compact.md` | `/compact`: appended as the last user message to ask for a summary |
| `compact-note.md` | After `/compact`: the note that replaces the old history, followed by the summary |
| `tools/<name>.md` | Tool description, in every request while tools are on (`read_file`, `list_files`, `code_search`, `bash`, `edit_file`) |

Tool *parameter* descriptions are `///` doc comments on each tool's `Input` struct in `src/` (schemars turns them into the JSON schema; it can't take them from a file).

Tool error messages the model reads stay in code.
