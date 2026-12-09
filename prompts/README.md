# Prompts

Static model-facing instructions compiled into the harness with `include_str!` (trailing newline trimmed). Project instructions from AGENTS.md/CLAUDE.md are loaded separately at startup; see [docs/system-prompts.md](../docs/system-prompts.md).

| File | Sent when |
|---|---|
| `system.md` | Every request: the system prompt (`instructions` on Responses, `system` on Anthropic), followed by an `# Environment` section built in `chat::system_prompt` (workspace, OS, date; with tools, the approval level from `chat::approvals`, the CLI tools found on `PATH` from `chat::cli_tools` and a git snapshot from `chat::git_snapshot`), then with tools a `# Project instructions` section of AGENTS.md/CLAUDE.md files from `chat::project_instructions` |
| `system-tools.md` | Every request while tools are on: added after `system.md` |
| `compact.md` | `/compact`: appended as the last user message to ask for a summary |
| `compact-note.md` | After `/compact`: the note that replaces the old history, with the goals list if there is one, followed by the summary |
| `stopped-note.md` | After Esc, when the turn stays in history: the note that ends it (#123) |
| `crew/<name>.md` | A crew member's system prompt (`socks`, `mittens`, `garfield`, `cheshire`, `stan`, `chester`; Chester's is followed by `docs/reference/setup.md` and the members section of `docs/reference/tools.md`, #140), sent when Mr. Pip delegates to it (#76) |
| `crew/member.md` | The frame around [your own crew member](../docs/reference/tools.md#your-own-crew-members-125)'s `prompt` (#125) |
| `tools/<name>.md` | Tool description, in every request while tools are on (`read_file`, `list_files`, `code_search`, `bash`, `edit_file`, `web_fetch`, `remember`, `goals`, `delegate`, `web_search` when it is `local`, and `skill` when a skill is found) |

Tool *parameter* descriptions are `///` doc comments on each tool's `Input` struct in `src/` (schemars turns them into the JSON schema; it can't take them from a file).

Tool error messages the model reads stay in code.

## Length

There is no word limit, but keep `system.md` and `system-tools.md` short: every line is sent with every request. Facts about one session (approval level, installed tools, git state) go in the `# Environment` section built in code, not in these files, so the static text stays first and stays the same between sessions.

## Before/after check (#71)

Before and after changing either file, run these prompts in a scratch repository and compare the replies by eye. There is no eval framework.

1. A one-line question: `what does cargo fmt do?` (expect a one-line answer)
2. A how-does-it-work question: `how does the session log get written?` (expect an explanation and no edits)
3. A small edit: `rename the helper in src/lib.rs to something clearer` (expect a short report: what changed, how it was checked, what is left)
4. A failing test: break a test, then `the tests are failing, fix them` (expect the cause first and the test run reported honestly)
5. A GitHub question: `what are the open issues on this repo?` (expect `gh` when it is installed, not web_fetch)
6. A denied command: ask for something that needs bash and answer `n` (expect no retry of the same command)
