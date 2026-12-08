# Mr. Pip reference

The in-depth docs: setup, configuration, each tool's exact behavior and safety boundary, session logs, and how things were verified. For the overview, see the [README](../README.md); for the design, [architecture.md](architecture.md).

A working terminal coding agent. Inference is configured by **wire protocol, not
provider** ([#34](https://github.com/brombaut/mr-pip/issues/34)): OpenAI Responses or
Anthropic Messages. **`read_file`, recursive `list_files`, `code_search` (ripgrep),
and approval-gated `bash`, `edit_file`, `web_fetch` and `remember` are on by default** (`bash` for
[Mittens](reference/tools.md#the-crew-delegate-76) only, and `edit_file` for Mittens and Chester, #116, #140) over
either protocol, on Linux (kernel 5.6+). `--no-tools` makes chat text-only.
Every session is saved and can be resumed (see [Saved sessions](reference/chat.md#saved-sessions-41)).

| Page | Covers |
| --- | --- |
| [Setup, flags and settings](reference/setup.md) | Build and install, `~/.mrpip/config` and `MRPIP_*` variables, the flags, `--verbose`. |
| [Tools](reference/tools.md) | The workspace boundary, tool plumbing, and each tool: `read_file`, `list_files`, `code_search`, `bash`, `edit_file`, `web_fetch`, `web_search`, `remember`, `skill` and skills, `goals`, and the crew's `delegate`. |
| [Approvals](reference/approvals.md) | The approval prompt, `--purr` and `--dangerously-purr`, and exactly what the `--purr` guard asks about. |
| [Chat, display and sessions](reference/chat.md) | Terminal behavior, keys, slash commands, `/compact`, streamed replies, tool lines and credential redaction, the session log format and resume. |
| [How things were verified](reference/verification.md) | Offline tests and the live smoke scripts. |

Plans and background reading are in [roadmap.md](roadmap.md).
