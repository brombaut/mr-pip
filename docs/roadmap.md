# Roadmap

Where Mr. Pip came from and where it is going. Current behavior is in the [reference](reference.md).

## Project direction

The starting point is [Geoffrey Huntley's workshop](https://ghuntley.com/agent/).
The design constraint is **an LLM in a loop with a few tools; about 300 lines;
no framework, nothing clever**. This is not a hard LOC cap: use the smallest
implementation that meets the approved behavior, safety requirements, and tests.
[PLAN.md](../PLAN.md) records the #29 option (b) decision alongside the unchanged
OpenCode-first tool target and workspace/confirmation/cancellation/history gates.
Add complexity only for a concrete need in the current milestone.

## Next up

The [firstmate](https://github.com/kunchenguid/firstmate) idea of a lead with workers on different models is now the crew (#76, see [The crew](reference/tools.md#the-crew-delegate-76)). Later: parallel workers in worktrees, and user-defined roles.

## Helpful repos for later

- [system-prompts-and-models-of-ai-tools](https://github.com/x1xhlol/system-prompts-and-models-of-ai-tools): a large collection of system prompts, internal tool definitions and model details from AI products such as Cursor, Windsurf, Devin, Claude Code, v0, Lovable, Manus and Perplexity. Useful as a reference for how real harnesses word their prompts and define their tools.
- [how-to-build-a-coding-agent](https://github.com/ghuntley/how-to-build-a-coding-agent): ghuntley's hands-on workshop that goes with the article. It's written in Go and builds the agent step by step, one file per capability: chat, read file, list files, bash, edit and code search. Good for the overall shape, but as noted above, we won't follow it line by line.
