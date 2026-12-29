# Working on Mr. Pip

A Rust terminal coding agent. Keep this file short: link to the docs, don't copy them.

## Build and check

What CI runs (`.github/workflows/ci.yml`), in order:

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
python3 -B -m unittest discover -s scripts -p 'test_*.py' -v
```

Offline tests are the default. The live smoke scripts (`scripts/smoke_chat.py`, `smoke_read_file.py`, `smoke_list_files.py`) spend provider quota and only run with `--live`.

## Where things live

- [docs/architecture.md](docs/architecture.md#where-to-look-in-the-code): the code map, by entry point. Start there instead of reading whole modules.
- [docs/reference.md](docs/reference.md): exact behavior (flags, limits, formats, each tool).
- `prompts/`: the system prompt, tool descriptions (`prompts/tools/`) and crew prompts (`prompts/crew/`), compiled in with `include_str!`.
- `book/`: the book (#117), built with `mdbook build book` into `book/book/` (ignored by git).
- `tests/`: integration tests; `tests/binary.rs` drives the built binary against a loopback mock.

## Conventions

- Commit straight to `main`: never open a branch or a pull request. Other sessions share this checkout, so stage explicit paths; never `git add -A` or `commit -a`.
- Cite the issue in doc comments and docs where behavior comes from one: `(#NN)`.
- No backward compatibility before beta: change session, config and log formats freely.
- Versions and releases: [CHANGELOG.md](CHANGELOG.md) has the scheme and the steps. Never bump the version or push a tag unless asked.
- A new slash command or setting goes in `/help`, the README table and its page under `docs/reference/` in the same commit.
- A diagram that shows Mr. Pip uses his existing picture, never a newly drawn cat (Ben, 2026-12-29). An SVG has to embed it: copy the `<image id="cat">` line from `book/src/images/agent-loop.svg`.
- Read a GitHub issue in full on the first call: `gh issue view <n> --json title,body,comments`, or `gh-axi issue view <n> --full`.
