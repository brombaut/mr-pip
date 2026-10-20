# hey-ben

My own coding agent.

Written in Rust.

The starting point is this article: https://ghuntley.com/agent/. We won't follow ghuntley's workshop line by line. It's outdated, so we'll need to research current best practices for building (simple) agent harnesses.

## Next up

After reading through the first blog post, have a look at [firstmate](https://github.com/kunchenguid/firstmate). It looks really cool, and it's closer to what I'd actually like this harness to look like than a single agent.

### Later: model routing

Building on the firstmate idea: the first mate should decide which model each task goes to. It could spin up workers that run on different models, so every task gets a model that suits it.

This is pretty advanced, so it waits until the project is already well along.
