# Roadmap

Where Mr. Pip came from and where it is going. Current behavior is in the [reference](reference.md).

## Project direction

The starting point is [Geoffrey Huntley's workshop](https://ghuntley.com/agent/).
Keep the core **an LLM in a loop with a few tools**: use the smallest
implementation that meets current behavior, safety requirements and tests. This
is not a hard line-count target. Add abstractions, dependencies or operational
complexity only for a concrete need; preserve tested safety invariants.

## Next up

The [firstmate](https://github.com/kunchenguid/firstmate) idea of a lead with workers on different models is now the crew (#76, see [The crew](reference/tools.md#the-crew-delegate-76)). Mr. Pip only coordinates: the crew runs in parallel, can be followed up, and does all commands and edits (#116). Your own crew members are in too (#125). Later: delegations in the background, so you can keep talking to him while the crew works, and several Mittens at once, each in a worktree. The [open issues](https://github.com/brombaut/mr-pip/issues) are the current list.

## Helpful repos for later

- [system-prompts-and-models-of-ai-tools](https://github.com/x1xhlol/system-prompts-and-models-of-ai-tools): a large collection of system prompts, internal tool definitions and model details from AI products such as Cursor, Windsurf, Devin, Claude Code, v0, Lovable, Manus and Perplexity. Useful as a reference for how real harnesses word their prompts and define their tools.
- [how-to-build-a-coding-agent](https://github.com/ghuntley/how-to-build-a-coding-agent): ghuntley's hands-on workshop that goes with the article. It's written in Go and builds the agent step by step, one file per capability: chat, read file, list files, bash, edit and code search. Good for the overall shape, but as noted above, we won't follow it line by line.
