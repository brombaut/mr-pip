# Roadmap

Where Mr. Pip came from and where it is going. Current behavior is in the [reference](reference.md).

## Project direction

Mr. Pip started from [Geoffrey Huntley's workshop](https://ghuntley.com/agent/): an LLM
in a loop with a few tools. It has grown into a lead with a crew.

- **You direct, the crew does the work.** You set the goals, make the decisions and judge
  the results; you shouldn't have to read or write code unless you want to. Mr. Pip holds
  the goals and coordinates. Socks scouts, Mittens makes the changes, Garfield and Cheshire
  review, Stan checks each goal is really done, and Chester looks after the config.
- **Small contexts.** Each crew member works in its own context and sends back a report,
  so Mr. Pip's stays small and long sessions stay sharp. A crew member can run on a
  cheaper or stronger model.
- **Ask before acting.** Every command, edit and web fetch is shown to you first; only
  Mr. Pip's own notes and config run without asking. Skipping the questions (`--purr`) is a choice you make for one run, never saved.
- **Any model, any provider.** Mr. Pip speaks a wire protocol, not a vendor's API, and a
  crew can mix providers.
- **Stay small.** Use the smallest implementation that meets current behavior, safety
  requirements and tests. Add abstractions, dependencies or operational complexity only
  for a concrete need.

## Next up

The [open issues](https://github.com/brombaut/mr-pip/issues) are the current list.
The bigger ideas:

- First-run setup: Mr. Pip configures himself and his first crew (#154).
- Approve-for-me: a model reviews approvals and only asks you when unsure (#67).
- Delegations in the background, so you can keep talking while the crew works, and
  several Mittens at once, each in a worktree.
- Better memory than flat notes (#121), and docs kept in sync automatically (#106).

## Helpful repos for later

- [system-prompts-and-models-of-ai-tools](https://github.com/x1xhlol/system-prompts-and-models-of-ai-tools): a large collection of system prompts, internal tool definitions and model details from AI products such as Cursor, Windsurf, Devin, Claude Code, v0, Lovable, Manus and Perplexity. Useful as a reference for how real harnesses word their prompts and define their tools.
- [how-to-build-a-coding-agent](https://github.com/ghuntley/how-to-build-a-coding-agent): ghuntley's hands-on workshop that goes with the article. It's written in Go and builds the agent step by step, one file per capability: chat, read file, list files, bash, edit and code search. Good for the overall shape; Mr. Pip has since grown well past it.
