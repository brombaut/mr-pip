# Setup, flags and settings

Installing Mr. Pip, the config file, and what is a flag versus a setting. [Reference index](../reference.md).

## Install

A release is a static Linux binary (x86_64 or aarch64): `npm i -g mr-pip`, or the
`curl | sh` installer. Both are in the [README](../../README.md#install). You also need
kernel 5.6+ for the tools and [ripgrep](https://github.com/BurntSushi/ripgrep) (`rg`)
on `PATH` for `code_search`. Then [create the config](#the-config-file).

## Build from source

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

## The config file

1. Create `~/.mrpip/config`. It holds your API key, so mrpip refuses to start if
   other users can read or write it (like ssh):
   ```sh
   mkdir -m 700 -p ~/.mrpip
   install -m 600 /dev/null ~/.mrpip/config
   $EDITOR ~/.mrpip/config
   ```
   ```toml
   # ~/.mrpip/config: TOML (https://toml.io); strings in quotes
   base_url = "https://api.openai.com/v1"
   api_key = "sk-..."
   default_model = "gpt-5"
   # api = "anthropic"        # default: responses (OpenAI Responses API)
   # max_tokens = 8192        # default: 4096
   # context_window = 128000  # optional; set to your model's actual context window
   # sessions = false         # default: true (see "Saved sessions")
   # web_search = "local"     # default: off (see "`web_search`")

   # [models]                 # optional; a crew member's model, else the session's
   # socks = "gpt-5-mini"

   # [apis]                   # optional; one member's protocol, else api (#149)
   # pip = "anthropic"

   # [prices]                 # optional; USD per million input, output, cached tokens
   # "gpt-5" = [1.25, 10, 0.125]
   ```
   To keep the key out of the file, replace `api_key` with `api_key_env`, the
   name of an env var that already holds it (e.g. `api_key_env = "ANTHROPIC_API_KEY"`).
   Setting both is an error. `MRPIP_API_KEY` still wins over either.
   `base_url`, `api_key` (or `api_key_env`) and `default_model` are required.
   A missing or blank required setting is named in the startup error. For OpenCode Zen, set
   `base_url = "https://opencode.ai/zen/v1"` and a Zen model ID such as `default_model = "gpt-5.5"`.
2. Run `mrpip` from any directory.

Each setting can also come from an env var, which wins over the file:
`MRPIP_API`, `MRPIP_BASE_URL`, `MRPIP_API_KEY`, `MRPIP_API_KEY_ENV`, `MRPIP_MODEL`, `MRPIP_MAX_TOKENS`,
`MRPIP_SESSIONS`, `MRPIP_CONTEXT_WINDOW`, `MRPIP_WEB_SEARCH`, `MRPIP_MODEL_SOCKS`, `MRPIP_MODEL_MITTENS`, `MRPIP_MODEL_GARFIELD`,
`MRPIP_MODEL_CHESHIRE`, `MRPIP_MODEL_STAN`, `MRPIP_MODEL_CHESTER`, `MRPIP_API_PIP`, `MRPIP_API_SOCKS`,
`MRPIP_API_MITTENS`, `MRPIP_API_GARFIELD`, `MRPIP_API_CHESHIRE`, `MRPIP_API_STAN`, `MRPIP_API_CHESTER`.
`MRPIP_MODEL` overrides `default_model`, and `MRPIP_MODEL_SOCKS` etc. the
`[models]` entries. `MRPIP_SESSIONS` takes `on` or `off`. `/model` switches models
for the current run without editing the file.

`[prices]` is **file only**: there is no `MRPIP_PRICE_*` env var.

A file that isn't valid TOML, or has a key mrpip doesn't know, is an error that
names the file and line, never the text (it may hold your key). The config moved
to TOML in #137; the old `key = value` format without quotes is refused the same way.

### The repo's `.mrpip/config` (#137)

A repo can have its own `.mrpip/config` at its git root (in the startup
directory if there is no git repo), found the way `AGENTS.md` is. It's read
before `~/.mrpip/config`, and each setting it has wins; env vars still win over
both. `[prices]` from both files apply, the repo's winning a tie. A saved crew in
both gets the repo's settings over the home ones.

- **No provider settings.** `api`, `base_url`, `api_key` and `api_key_env` are
  read only from `~/.mrpip/config` and the environment, so a cloned repo can't
  point mrpip at another server with your key. A repo file that sets one (at the
  top or in a crew) is left out whole, with a warning naming the line.
- **A bad repo file doesn't stop mrpip.** One that doesn't parse is left out with a
  warning, and the home config loads as usual.
- It needs no special mode, since it can't hold a key.
- `/config` lists where each setting came from: the file, or `env MRPIP_…`.

Blank env vars are ignored except `MRPIP_MAX_TOKENS`: a blank value is an error. The key is sent only to `base_url` (never to
redirects), which must be HTTP(S) without embedded credentials, query, or
fragment. `.env` files are ignored by Git but are **not** loaded by the
application. During development, `cargo run --locked -- <flags>` runs the same
binary from the checkout.

### Mixing protocols in a crew (#149)

`api` is the crew's protocol. `[apis]` gives Mr. Pip (`pip`) or a built-in
member its own, and a [member of your own](tools.md#your-own-crew-members-125)
takes an `api` key. Each request goes over its role's protocol, to the same
`base_url` with the same key, so the provider has to serve both (`/responses` and
`/messages`), as OpenCode Zen does. A member with no `api` of its own follows
the crew's `api`, not Mr. Pip's, so moving Mr. Pip to another protocol doesn't
move the crew:

```toml
api = "responses"
default_model = "claude-sonnet-5-5"

[apis]
pip = "anthropic"            # Mr. Pip over Anthropic Messages

[models]
socks = "gpt-6-luna"         # Socks stays on the crew's api: Responses
```

Tools work over both. Mr. Pip's history is in his protocol, so `--resume` and
`/crew` only carry a session on to a crew where Mr. Pip uses the same one.
`/crew` and `/crews` show a member's protocol beside its model when it has its
own. `[apis]` can be in a repo's `.mrpip/config` and in a saved crew; changing it
needs a restart. Tools, streaming and hosted `web_search` work the same over both.

### Model IDs are checked at startup (#111)

Before the first turn, mrpip fetches the provider's model list (`GET {base_url}/models`,
as `/model` does) once and checks every model setting against it: `default_model`,
and `[models]`.
Any that aren't listed are named in one warning, with the setting each came from. It's
only a warning, since some providers leave models out of their list. If the list can't
be fetched (no such endpoint, offline), nothing is said. A config edit that changes a
model setting is checked the same way.

### Editing the config mid-session (#87)

Before each line you enter, mrpip checks whether `~/.mrpip/config` or the repo's
`.mrpip/config` has changed (its mtime) and rereads both if so. These settings apply
from the next turn on: `default_model`, `[models]`, [`[members]`](tools.md#your-own-crew-members-125) and `[prices]`. The others
(`api`, `[apis]`, `base_url`, the key, `max_tokens`, `sessions`, `context_window`,
`web_search`) are fixed for the run, so changing one only prints a note to
restart. An env var still wins over the file.

Only settings whose value changed in the file are applied. Editing a price
doesn't undo a model you picked with `/model`, but changing `default_model` itself does.
Removing a model setting keeps the model in use. A broken edit (bad syntax,
permissions) prints a warning and the previous settings stay. Each applied
change is logged as a `config` line in the session log.

### Saved crews (#133)

A `[crews.<name>]` table is a saved crew: a named set of settings, usually stronger
models for harder work, or another provider and key. Its settings override the top
of the file, which is the crew called `default`; everything else comes from the top.
Its `[crews.<name>.prices]` are added after the top's and win a tie. `/crews` lists
crews in file order.

```toml
base_url = "https://opencode.ai/zen/v1"
api_key_env = "ZEN_API_KEY"
default_model = "gpt-6-luna"

[crews.hard]
default_model = "gpt-6.2-sol"

[crews.hard.models]
mittens = "gpt-6.2-sol"
garfield = "claude-sonnet-5-5"

[crews.work]
base_url = "https://api.openai.com/v1"
api_key_env = "OPENAI_API_KEY"
default_model = "gpt-5.5"
```

- `/crews` lists every crew: its API, `base_url`, and the model Mr. Pip and
  each member would use, with what each one does (#148): a built-in's job, or
  the start of your own member's `description`. On a terminal you move through it with ↑↓ and Enter
  picks one. `/crew` names the crew in use.
- `/crew <name>` picks one from the next turn on; `/crew default` goes back
  to the top. Everything is rebuilt from that crew's settings (provider, key, models,
  `max_tokens`, `context_window`, `web_search`), and the conversation,
  goals, usage and session carry over. The switch is logged as a `switch` line.
- A switch is checked first, the same way startup is. It is refused if the crew's
  settings are broken or use the other `api`, since history belongs to one API: start
  that one with `mrpip --crew <name>` instead. `sessions` is fixed for the run.
- `/savecrew <name>` saves the crew in use as `[crews.<name>]` (#139), so you
  don't copy settings by hand: start from a crew, try models with `/model` (for
  Mr. Pip or any crew member), then save the combination that works. It writes
  `default_model` and `models` as they are in use now, `/model` picks included,
  `apis` as the crew has them, and `api`, `base_url` and
  `api_key_env` where they differ from the top of the file. Never a key: a crew's
  own `api_key` is left out, with a note to use `api_key_env`. It goes in
  `~/.mrpip/config` (created 0600 if missing); `/savecrew <name> repo` writes the
  repo's `.mrpip/config` instead, without the provider settings, which a repo
  file can't hold (#137), and says which it left out. A name already in use is
  refused unless you add `overwrite`, which replaces that crew's tables in the
  file you save to. `default` and the built-in names (`pip`, `socks`, `mittens`,
  `garfield`, `cheshire`, `stan`, `chester`) are refused. The block it wrote and the file are
  printed; `/crews` lists it at once and `/crew <name>` picks it.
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

`[prices]` entries, `"<model>" = [<input>, <output>, <cached input>?, <cache write>?]`
(file only), give your rates in USD per million tokens, so the session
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
- A **setting** is a durable preference: `api` (and `[apis]`), `base_url`,
  `api_key` or `api_key_env`, `default_model` (and `[models]`), `max_tokens`,
  `sessions`, `context_window`, `web_search`, `[prices]`, `[members]` and `[crews]`. Settings
  come from `MRPIP_*` environment variables, then the repo's `.mrpip/config`, then
  `~/.mrpip/config` (#137).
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
