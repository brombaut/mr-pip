# Setup, flags and settings

Building and installing Mr. Pip, the config file, and what is a flag versus a setting. [Reference index](../reference.md).

## Build and verify

1. Install the prerequisites:
   - The stable [Rust toolchain](https://rustup.rs/), with edition 2024 support.
   - Linux or macOS for chat (the signal handler uses Unix APIs). Tools need
     Linux, kernel 5.6+ (openat2); elsewhere pass `--no-tools`.
   - [ripgrep](https://github.com/BurntSushi/ripgrep) (`rg`) on `PATH` for
     `code_search`, and `bash` for the `bash` tool.
   - Python 3 for the smoke scripts in `scripts/` only.
2. Run the offline test suite (no API key required):
   ```sh
   cargo test --locked
   ```
3. Install the binary into `~/.cargo/bin` (make sure that's on your `PATH`). It
   doesn't need the repo afterwards:
   ```sh
   cargo install --locked --path .
   ```
4. Create `~/.mrpip/config`. It holds your API key, so mrpip refuses to start if
   other users can read or write it (like ssh):
   ```sh
   mkdir -m 700 -p ~/.mrpip
   install -m 600 /dev/null ~/.mrpip/config
   $EDITOR ~/.mrpip/config
   ```
   ```toml
   # ~/.mrpip/config: `key = value` lines, `#` comments, quotes optional
   base_url = "https://api.openai.com/v1"
   api_key = "sk-..."
   default_model = "gpt-5"
   # api = "anthropic"   # default: responses (OpenAI Responses API)
   # max_tokens = 8192    # default: 4096
   # context_window = 128000  # optional; set to your model's actual context window
   # sessions = off       # default: on (see "Saved sessions")
   # web_search = local   # default: off (see "`web_search`")
   # price.gpt-5 = 1.25 10 0.125  # optional; USD per million input, output, cached tokens
   ```
   To keep the key out of the file, replace `api_key` with `api_key_env`, the
   name of an env var that already holds it (e.g. `api_key_env = ANTHROPIC_API_KEY`).
   Setting both is an error. `MRPIP_API_KEY` still wins over either.
   `base_url`, `api_key` (or `api_key_env`) and `default_model` are required (except that `router = auto` can supply the starting model).
   A missing or blank required setting is named in the startup error. For OpenCode Zen, set
   `base_url = "https://opencode.ai/zen/v1"` and a Zen model ID such as `default_model = "gpt-5.5"`.
5. Run `mrpip` from any directory.

Each setting can also come from an env var, which wins over the file:
`MRPIP_API`, `MRPIP_BASE_URL`, `MRPIP_API_KEY`, `MRPIP_API_KEY_ENV`, `MRPIP_MODEL`, `MRPIP_MAX_TOKENS`,
`MRPIP_SESSIONS`, `MRPIP_CONTEXT_WINDOW`, `MRPIP_WEB_SEARCH`, `MRPIP_ROUTER`, `MRPIP_MODEL_STRONG`,
`MRPIP_MODEL_WEAK`, `MRPIP_MODEL_SOCKS`, `MRPIP_MODEL_MITTENS`, `MRPIP_MODEL_GARFIELD`,
`MRPIP_MODEL_CHESHIRE`, `MRPIP_MODEL_SUMMARIZE`.
`MRPIP_MODEL` still overrides `default_model`. The old file key `model` is a
legacy alias: a non-blank `default_model` wins if both are present, regardless of
line order. `/model` switches models for the current run without editing the file.

`price.<model>` is **file only**: there is no `MRPIP_PRICE_*` env var, so prices
have to come from `~/.mrpip/config`.

Blank env vars are ignored except `MRPIP_MAX_TOKENS`: a blank value is an error. The key is sent only to `base_url` (never to
redirects), which must be HTTP(S) without embedded credentials, query, or
fragment. `.env` files are ignored by Git but are **not** loaded by the
application. During development, `cargo run --locked -- <flags>` runs the same
binary from the checkout.

### Model IDs are checked at startup (#111)

Before the first turn, mrpip fetches the provider's model list (`GET {base_url}/models`,
as `/model` does) once and checks every model setting against it: `default_model`,
`model.<crew>`, `model.summarize`, and `model.strong`/`model.weak` when the router is on.
Any that aren't listed are named in one warning, with the setting each came from. It's
only a warning, since some providers leave models out of their list. If the list can't
be fetched (no such endpoint, offline), nothing is said. A config edit that changes a
model setting is checked the same way.

### Editing the config mid-session (#87)

Before each line you enter, mrpip checks whether `~/.mrpip/config` has changed
(its mtime) and rereads it if so. These settings apply from the next turn on:
`default_model`, `model.<crew>`, `model.summarize` and the `price.*` lines. The others
(`api`, `base_url`, the key, `max_tokens`, `sessions`, `context_window`,
`web_search`, `router`, `model.strong`, `model.weak`) are fixed for the run, so changing one only prints a note to
restart. An env var still wins over the file.

Only settings whose value changed in the file are applied. Editing a price line
doesn't undo a model you picked with `/model`, but changing `default_model` itself does.
Removing a model setting keeps the model in use. A broken edit (bad syntax,
permissions) prints a warning and the previous settings stay. Each applied
change is logged as a `config` line in the session log.

### Saved crews (#133)

A `[name]` line starts a saved crew: a named set of settings, usually stronger
models for harder work, or another provider and key. Its lines override the top
of the file, which is the crew called `default`; everything else comes from the top. Price
lines in a section are added after the top's and win a tie.

```toml
base_url = "https://opencode.ai/zen/v1"
api_key_env = ZEN_API_KEY
default_model = gpt-6-luna

[hard]
default_model = gpt-6.2-sol
model.mittens = gpt-6.2-sol
model.garfield = claude-sonnet-5-5

[work]
base_url = "https://api.openai.com/v1"
api_key_env = OPENAI_API_KEY
default_model = gpt-5.5
```

- `/crews` lists every crew: its API, `base_url`, and the model Mr. Pip and
  each member would use. On a terminal you move through it with ↑↓ and Enter
  picks one. `/crew` names the crew in use.
- `/crew <name>` picks one from the next turn on; `/crew default` goes back
  to the top. Everything is rebuilt from that crew's settings (provider, key, models,
  router, `max_tokens`, `context_window`, `web_search`), and the conversation,
  goals, usage and session carry over. The switch is logged as a `switch` line.
- A switch is checked first, the same way startup is. It is refused if the crew's
  settings are broken or use the other `api`, since history belongs to one API: start
  that one with `mrpip --crew <name>` instead. `sessions` is fixed for the run.
- `--crew <name>` starts with a crew. `--resume` (and `/resume`) come back with
  the crew the session last used, unless `--crew` names another.
- `MRPIP_*` env vars still win over every crew, so `MRPIP_MODEL` pins the model
  whichever is in use.
- Edits to the file mid-session (#87) apply as the crew in use sees them.

`context_window` is an optional positive decimal token count used by `/usage`
and the terminal status bar to show context fullness as a share (the bar shows
the token count either way). A message sent when the
latest request used 80% or more of it compacts history first
([automatic compaction](chat.md#chat-behavior), #112). It does not change the provider's limit.

`price.<model> = <input> <output> [<cached input> [<cache write>]]` (file only,
any number of lines) gives your rates in USD per million tokens, so the session
cost can be estimated when the provider doesn't report one. `<model>` is a
prefix of the model id the provider replies with; the longest match wins.
Cached input and cache writes default to the input rate. mrpip ships no price
table: prices change and depend on the provider. See
[session cost](chat.md#session-cost-84).

The Responses client replays native output (including reasoning metadata) without
duplicating displayed text, and rejects unsupported tool calls. Encrypted reasoning
only goes back to the model that wrote it: after a model switch (`/model`), the new
model doesn't get the old one's, because providers such as Zen reject it (#90).
Native history is
bound to that client; it is not portable across protocols. Inference can consume
your provider quota.

### The strong/weak router (#85)

Off by default. With it on, mrpip picks one of two models for each of your
messages, on the same `base_url` and key:

```toml
router = auto            # off (default) | auto
model.strong = gpt-5.5
model.weak = gpt-5-mini
```

- `router = auto` needs both models and `api = responses`; otherwise mrpip
  won't start, and says why. `default_model` becomes optional (it starts on strong).
- Each message is scored like agent-scaffold-router does: over 2,000
  characters +2; up to two of `architect design refactor debug investigate why
  "root cause" race deadlock performance security migrate plan` +2 each; three
  or more file paths +1; a fenced block over 50 lines +1; up to two of `rename
  typo format lint "run the tests" commit list "show me"` -1 each. 3 or more
  goes to strong. Keywords match whole words, any case.
- `!strong` or `!weak` at the start of a message forces that turn; the token
  is removed before the message enters history.
- The tier holds for every request in the turn (so the prompt cache keeps
  working), except that a weak turn chosen by the score moves to strong after
  three failing tool results in a row, or the same tool call three times. It
  never moves back within the turn. A forced `!weak` turn doesn't escalate.
- The crew keeps its own models: a crew member with `model.<role>` set always
  uses it; one without follows the orchestrator's model for that turn.
  `model.<role>` and `model.summarize` may say `strong` or `weak` for that
  tier's model. `/compact` uses `model.summarize`, else strong.
- `/model` shows `auto → weak (heuristic:score=-1[weak:rename])`.
  `/model strong`, `/model weak` or `/model <id>` pins a model and turns
  routing off; `/model auto` turns it back on. The status bar shows the tier
  before the model while routing, e.g. `weak gpt-5-mini`.
- Each decision and escalation is a `route` line in the session log, and
  `session_start` records `router`, `model.strong` and `model.weak`. `/usage`
  already splits spend by model.
- The keyword lists, threshold and escalation counts are fixed for now. The
  router's own benchmarks don't show that routing pays off, which is why it is
  off by default.

## Flags and settings (#72)

```
mrpip [--no-tools] [--purr | --dangerously-purr] [--resume ID] [--crew NAME] [--verbose]
```

The rule for which a choice is:

- A **flag** is a choice for this run: `--no-tools`, `--purr`,
  `--dangerously-purr`, `--resume`, `--crew`, `--verbose`. Flags are never saved.
  Anything that skips a question (`--purr`, `--dangerously-purr`) is only
  ever a flag: it is never read from the environment,
  the config file or a saved session, so that authority is always granted for
  one run by the person starting it.
- A **setting** is a durable preference: `api`, `base_url`, `api_key`,
  `default_model` (and `model.<role>`), `router`, `model.strong`, `model.weak`, `max_tokens`, `sessions`, `context_window`,
  `web_search`, `price.<model>`. Settings
  come from `MRPIP_*` environment variables, then `~/.mrpip/config`.
- The **workspace** is neither: it is the directory mrpip is started in.

A flag's value may be written `--flag VALUE` or `--flag=VALUE`. `--help`/`-h`
and `--version`/`-V` are recognised anywhere on the command line (help first).
Giving a flag twice is an error that names the flag. Flags are checked before
settings are loaded, so a bad command line fails without needing credentials.

Removed in #72, each with an error that says so: `--tools` (tools are on by
default), `--workspace PATH` (`cd PATH` first) and `--auto-web-fetch` (web
fetches ask first unless `--purr` or `--dangerously-purr` is given).

## `--verbose` (#19)

`--verbose` is an explicit opt-in that adds the raw, unredacted data to the [tool lines](chat.md#tool-activity-on-screen-70). Each
inference request logs its history length, and each reply logs its `status`,
token usage and item count. Every tool call's raw arguments and full outcome are
logged as one JSON line (`verbose: tool input …` / `verbose: tool output …`).
That means bash commands and output, file contents, edit text and search results
**are printed** to stderr. Control characters show as `�`. The normal `tool:` and
`result:` lines still appear.

The harness does not include the configured API key or auth headers in its
diagnostics. `bash` and `code_search` run without `MRPIP_API_KEY` (or the var `api_key_env` names) in their
environment. This is not credential isolation or secret filtering: an approved
shell command can still read credentials from accessible files or other sources,
and verbose output prints whatever a tool reads or returns.
