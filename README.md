# hey-ben

My own coding agent.

Written in Rust.

The starting point is this article: https://ghuntley.com/agent/ (✅ read). We won't follow ghuntley's workshop line by line. It's outdated, so we'll need to research current best practices for building (simple) agent harnesses.

## Next up

After reading through the first blog post, have a look at [firstmate](https://github.com/kunchenguid/firstmate). It looks really cool, and it's closer to what I'd actually like this harness to look like than a single agent.

### Later: model routing

Building on the firstmate idea: the first mate should decide which model each task goes to. It could spin up workers that run on different models, so every task gets a model that suits it.

This is pretty advanced, so it waits until the project is already well along.

## Helpful repos for later

- [system-prompts-and-models-of-ai-tools](https://github.com/x1xhlol/system-prompts-and-models-of-ai-tools): a large collection of system prompts, internal tool definitions and model details from AI products such as Cursor, Windsurf, Devin, Claude Code, v0, Lovable, Manus and Perplexity. Useful as a reference for how real harnesses word their prompts and define their tools.
- [how-to-build-a-coding-agent](https://github.com/ghuntley/how-to-build-a-coding-agent): ghuntley's hands-on workshop that goes with the article. It's written in Go and builds the agent step by step, one file per capability: chat, read file, list files, bash, edit and code search. Good for the overall shape, but as noted above, we won't follow it line by line.
