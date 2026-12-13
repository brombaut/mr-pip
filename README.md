<p align="center">
  <img src="assets/mr-pip.png" alt="Mr. Pip: a ginger cat with a pirate eye patch and a terminal-prompt bandana" width="280">
</p>

<h1 align="center">Mr. Pip</h1>

<p align="center">
  A terminal coding agent, written in Rust and named after my one-eyed cat.<br>
  <i>He only needs one eye to review your diffs.</i>
</p>

---

The real Pip is a ginger cat with one eye, firm opinions, and no interest in your deadlines. His namesake is a barebones agent harness that lives in your terminal. It reads your code, searches it, runs commands and edits files, and it asks before doing anything with claws.

You shouldn't have to read or write code to develop software with Mr. Pip. You set the goals, make the decisions, and judge the results; his crew handles the code. The thinking behind it is in [Project direction](docs/roadmap.md#project-direction).

## How he works

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/crew-dark.gif">
  <img src="docs/img/crew.gif" width="880" alt="Animated: you ask Mr. Pip to fix a flaky test. He sets four goals, sends Socks to scout the code and Cheshire for a second opinion at the same time, then Mittens alone to make the fix (asking you before each command and edit), Garfield to review it and Stan to confirm the goal is met, ticking each goal off, then reports back to you">
</picture>

You talk to Mr. Pip; he holds the goals and hands the work to his crew. Each crew member works in a context of its own, on its own model if you set one, and sends back only a report, so his context stays small. Crew members who only read work at the same time; Mittens, who runs commands and edits files, works alone. The full tour, with diagrams, is in [docs/architecture.md](docs/architecture.md).

## What he can do

- 🐾 **Read and explore your code.** He lists files, reads them and searches with ripgrep in the directory you start him in, without asking. Files elsewhere in your home directory (`~/…`) he reads only after asking (#150); anything outside it is refused. Search paths are checked before ripgrep runs, with a [concurrent symlink-swap caveat](docs/reference/tools.md#code_search-18).
- 🛠️ **Run commands and edit files.** Mr. Pip plans and checks; Mittens, the worker on his crew, has `bash` and `edit_file`, and uses them only with your permission. Every `bash` command, file edit, web fetch and note to memory is shown to you first (edits as a coloured diff), and nothing happens until you type `y` (unless you start him with `--purr` or `--dangerously-purr`).
- 🎯 **Keep your goals in sight.** For bigger jobs he works out what you're after and keeps the list on screen, checking goals off as he goes, with what each of his crew is working on. If he has it wrong, press Esc and tell him.
- 🐈 **Delegate to his crew.** He coordinates and leaves the work to them: Socks scouts, Mittens runs the commands and makes the changes, Garfield picks holes in a plan, Cheshire gives a second opinion, Stan checks each goal is really done before Mr. Pip ticks it off, and Chester knows Mr. Pip's own config: ask him to add a crew member or move a setting and Chester makes the edit. Each works in a separate context, on its own model if you set one, so Mr. Pip's stays small.
- 🧠 **Remember.** Tell him once and he offers to save a note to the repo's `AGENTS.md` or to `~/.agents/AGENTS.md`, asking first unless you started him with `--purr`. `/memory` browses what is loaded.
- 📜 **Skills.** Keep a workflow in `.agents/skills/<name>/SKILL.md` (or `~/.agents/skills/`). He sees each skill's name and description and loads one when it fits; `/<name>` (or `/skill <name>`) runs it yourself.
- 🌐 **Read the web.** He fetches docs, release notes and changelogs with `web_fetch` instead of guessing from memory, after you approve each URL. Set `web_search = local` and he can search too, with no API key.
- 🔌 **Bring your own model.** He speaks the OpenAI Responses or Anthropic Messages protocol, so point him at any compatible endpoint. Tools work over either, and each crew member can use its own. Switch models mid-chat with `/model`.
- 💾 **Never forget a conversation.** Every session is saved, so pick up where you left off with `mrpip --resume last` or `/resume`.
- ⌨️ **Slash commands.** Start a new session, switch models, check token usage or compact the conversation without leaving the chat.
- 🛑 **Change your mind.** Press **Esc** mid-turn to stop him and his crew. If he'd barely started, your message comes back to edit; otherwise he remembers what you asked, so just say what to change.
- 🐈 **Look good doing it.** Pip greets you at startup, a spinner shows what he's up to, and each turn ends with a token count. Markdown replies are styled, and the input line has editing and history.

## Install

Prebuilt static binaries for x86_64 and aarch64 Linux, from npm:

```sh
npm i -g mr-pip        # update: npm update -g mr-pip
```

npm 11 may warn that `mr-pip`'s install script isn't covered by `allowScripts`. The install still works: the script only downloads the binary, and `mrpip` fetches it on its first run if it was skipped.

or with the installer script, which puts `mrpip` in `~/.cargo/bin`:

```sh
curl -LsSf https://github.com/brombaut/mr-pip/releases/latest/download/mr-pip-installer.sh | sh
```

You need:

- **Linux, kernel 5.6+** for the tools. On macOS, chat works text-only with `--no-tools` (build from source).
- [ripgrep](https://github.com/BurntSushi/ripgrep) (`rg`) on your `PATH` for code search.

To build from a checkout instead (`cargo install` puts `mrpip` in `~/.cargo/bin`):

```sh
git clone https://github.com/brombaut/mr-pip
cd mr-pip
cargo install --locked --path .
```

That needs the stable [Rust toolchain](https://rustup.rs/) (edition 2024).

## Configure

Settings live in `~/.mrpip/config`, a [TOML](https://toml.io) file. It holds your API key, so mrpip refuses to start if other users can read it:

```sh
mkdir -m 700 -p ~/.mrpip
install -m 600 /dev/null ~/.mrpip/config
$EDITOR ~/.mrpip/config
```

```toml
base_url = "https://api.openai.com/v1"
api_key = "sk-..."
default_model = "gpt-5"
```

Those three are required. To keep the key out of the file, use `api_key_env = "ANTHROPIC_API_KEY"` (any env var that already holds it) instead of `api_key`. The optional ones:

| Setting | Default | What it does |
|---|---|---|
| `api` | `responses` | Wire protocol: `responses` (OpenAI Responses) or `anthropic` (Anthropic Messages). |
| `max_tokens` | `4096` | Output budget per request. |
| `[models]` `socks`, `mittens`, `garfield`, `cheshire`, `stan`, `chester` | session's model | The model for one crew member, e.g. a cheaper one for Socks and a stronger one for Cheshire. |
| `[apis]` `pip`, `socks`, `mittens`, `garfield`, `cheshire`, `stan`, `chester` | `api` | One member's protocol, so a crew can mix them, e.g. Mr. Pip on a Claude model over `anthropic` and Socks on a GPT model over `responses`. Same `base_url` and key. Needs a restart. |
| `context_window` | unset | Your model's context window in tokens, so `/usage` and the status bar can show how full it is as a share; at 80% the next message compacts history first. |
| `[members.<name>]` | none | A crew member of your own beside the built-in ones: `description` (what Mr. Pip reads to pick it), `prompt` (its instructions), optional `model`, `api` and `tools` (`"read-only"` or `"none"`). In either config file. See [your own crew members](docs/reference/tools.md#your-own-crew-members-125). |
| `[prices]` | unset | Your rates for a model, so the session cost can be estimated when the provider doesn't report it: `"gpt-5" = [1.25, 10, 0.125]` is USD per million input, output, cached-input (and optionally cache-write) tokens. Matches any model id starting with `<model>`. File only. See [session cost](docs/reference/chat.md#session-cost-84). |
| `sessions` | `true` | Save every session to `~/.mrpip/sessions/`. `false` disables saving and `--resume`. |
| `web_search` | `off` | `local` adds a `web_search` tool that works with any provider (no key; queries go to [Exa](https://exa.ai)). `hosted` uses the provider's own web search, on providers that run one. |

A fuller example:

```toml
default_model = "gpt-5"
context_window = 400000

[models]
socks = "gpt-5-mini"
cheshire = "gpt-5"

[prices]
"gpt-5" = [1.25, 10, 0.125]
```

A repo can have its own `.mrpip/config` at its git root, read before `~/.mrpip/config`: each setting it has wins. It can't set `api`, `base_url`, `api_key` or `api_key_env`, so a cloned repo can't send your key elsewhere; a repo file that tries, or doesn't parse, is left out with a warning. `/config` shows where each setting came from.

Environment variables override both files; the one for `default_model` is `MRPIP_MODEL`. `/model` changes the model for the current run without editing the file.

## Run

Start him in the project you want to work on:

```sh
cd ~/code/my-project
mrpip
```

The directory you start in is the **workspace**: he can read anything in it without asking, and what he reads is sent to your model provider. Start him where you mean to work.

| Flag | What it does |
|---|---|
| `--resume ID` | Continue a saved session. `ID` is a session id, or `last` for the newest one. It comes back with the crew the session last used. |
| `--crew NAME` | Start with a [saved crew](docs/reference/setup.md#saved-crews-133). |
| `--no-tools` | Text-only chat: no file access, commands or web fetches. |
| `--purr` | For this run only, stop asking before file edits, web fetches and `bash` commands, except commands a guard flags as destructive. See below. |
| `--dangerously-purr` | For this run only, never ask, except about a few catastrophic commands. See below. |
| `--verbose` | Also log API request metadata and raw, unredacted tool inputs and outputs to stderr. |
| `--version`, `-V` | Print the version and exit. |
| `--help`, `-h` | Print the full usage text and exit. |

Flags are choices for one run; anything you want on every run is a [setting](docs/reference/setup.md#flags-and-settings-72) in `~/.mrpip/config`.

Some common combinations:

```sh
mrpip --resume last                    # pick up the last conversation
cd ~/code/other-repo && mrpip          # work on a different directory
mrpip --purr                           # only ask about destructive-looking commands (read the warning below)
mrpip --dangerously-purr               # almost no approval prompts (read the warning below)
mrpip --no-tools                       # just chat
```

By default he asks before every `bash` command, file edit and web fetch. Notes to memory and edits to his own config [don't ask](docs/reference/approvals.md#mr-pips-own-notes-and-config). Two flags skip the asking. What runs unasked is summed up on screen (Ctrl-O shows every command and edit in full), and each flag trades safety for convenience:

| Flag | `web_fetch` | `edit_file` | `bash` |
|---|---|---|---|
| (none, the default) | asks | asks | asks |
| `--purr` | runs unasked | runs unasked | runs unasked, unless the guard flags the command |
| `--dangerously-purr` | runs unasked | runs unasked | runs unasked, except a few catastrophic commands |

- `--purr`: a convenience guardrail, **not a sandbox and not a promise of safety**. Before a `bash` command runs unasked, a guard looks for a short list of well-known destructive commands (recursive `rm`, disk formatting and raw-device writes, `git reset --hard`, `git clean -f`, force pushes, recursive `chmod`/`chown` of system or home directories, shutdown and reboot, fork bombs) and asks you about those, and about anything it cannot analyse, with the reason. It cannot see what a script, a build tool or an interpreter such as `python -c` does, so plenty of harmful commands pass. File edits and network access are not checked at all, and anything he reads can steer him. The exact rules are in [docs/reference/approvals.md](docs/reference/approvals.md#what-the---purr-guard-asks-about).
- `--dangerously-purr`: **almost nothing is checked.** Only a recursive `rm` of `/` or the home directory, `mkfs`, writing onto a device, and a force push to `main` or `master` still ask ([the list](docs/reference/approvals.md#what-still-asks-under---dangerously-purr-113)). `bash` is not sandboxed (the workspace limits the file tools, not the shell), so he can run any command, reach outside the workspace, change or delete any file you can, and reach the network. Anything he reads can steer him. Use it only where a mistake is cheap to undo, such as a throwaway container or VM.

Both flags need tools and are never saved: a resumed session asks again unless you pass the flag again. Give one or the other, not both.

### In the chat

Type a message and press Enter. For a newline inside a message, use Shift+Enter, Alt+Enter, or `\` then Enter. Pasted text keeps its newlines and waits for your Enter.

| Key | What it does |
|---|---|
| `y` or `yes` at an approval prompt | Run the command, apply the edit or fetch the URL. Anything else denies it; Esc also stops the turn. |
| Enter while a turn runs | Queue the message you typed; it waits above the input box and is sent when the turn ends. |
| Ctrl+Enter while a turn runs | Steer: Mr. Pip gets the message as soon as the tool calls running now finish, and carries on with it. Ctrl-G does the same where a terminal sends Ctrl+Enter as Enter. |
| **Esc** | Stop the running turn, crew included, also at an approval prompt. Whatever you typed or queued stays in the input box; with nothing typed and nothing done yet, your message comes back to edit. |
| Ctrl-O | Show every tool call in full, starting with this turn's (or the last one's). Press it again to go back to summaries. |
| Tab | Complete the slash command you are typing, shown dim after the cursor; the status bar lists the other matches. |
| Up / Down | Step through this session's earlier messages. |
| Ctrl-C | At the prompt: clear the input; press it again to quit. During a turn: stop and quit. |
| Ctrl-D on an empty line | Quit. |

| Command | What it does |
|---|---|
| `/help` | List the commands. |
| `/new` (`/clear`) | Start a fresh session with empty history. |
| `/resume [id]` | Switch to a saved session (the newest one if no id is given). |
| `/sessions` | List the 10 newest saved sessions. |
| `/model [member] [id]` | Pick a model from the provider's list (type to filter), then who gets it: Mr. Pip, or anyone on the crew. For this session; `/savecrew` keeps the combination. |
| `/config` | Show the active settings (never the API key). |
| `/usage` | Show this session's turns, requests, tokens and cost. |
| `/context` | Show what fills the context window: the system prompt, each tool, each instruction file, the skills listing, the conversation and what is free (estimated). |
| `/crew [name]` | Show each crew member's job, model, tools, delegations, requests, tokens and cost this session, or pick a [saved crew](docs/reference/setup.md#saved-crews-133) from the next turn on. |
| `/savecrew <name>` | Save the crew in use, models and all, as a saved crew in your config (`repo` for the repo's). |
| `/crews` | Pick a saved crew from a list (↑↓, Enter) that shows each one's provider, and the model and job of every member. |
| `/tools` | List the tools, whether each asks first, and this session's calls. |
| `/memory` | Browse the instruction files loaded as memory, or just the notes in them. |
| `/skill [name] [task]` | Browse your skills, or send one's instructions with a task. |
| `/<skill> [task]` | The same as `/skill <skill> [task]`, unless a command has that name. |
| `/compact` | Summarize the conversation to free up context, on the session's model. |
| `/exit` (`/quit`) | Quit. |

To send a message that starts with `/`, type `//`.

By default you see what matters: your goals, who is working on what, Mr. Pip's last few calls while he works, and then one line such as `read 6 files, ran 3 commands, edited src/chat.rs +12 −3`. Failures always show. With Ctrl-O, or when output is piped, each tool call shows as a dim `tool:` line with its inputs, such as `tool: bash command="cargo test"` or `tool: code_search pattern="fn main" path="src"`. Values that look like credentials are replaced with `[redacted]`: anything after a name ending in `KEY`, `TOKEN`, `SECRET` or `PASSWORD` (so `MRPIP_API_KEY=…` and `.env` lines), authorization headers, and well-known token formats. This is best-effort tidying of the display, not a security boundary: a secret it does not recognize is shown, approval prompts always show the exact command, and the session log keeps the real inputs. `--verbose` adds the raw inputs and outputs. The rules are in [docs/reference/chat.md](docs/reference/chat.md#tool-activity-on-screen-70).

## Learn more

- [docs/reference.md](docs/reference.md): an index to setup, configuration, each tool's exact behavior and safety boundary, and the session log format.
- [docs/architecture.md](docs/architecture.md): how it works inside: the components, a turn end to end, and the safety boundaries.
- [docs/roadmap.md](docs/roadmap.md): project direction and ideas for later.
- [AGENTS.md](AGENTS.md): working on Mr. Pip: build and test commands, conventions, how to read an issue in full, and a link to the [code map](docs/architecture.md#where-to-look-in-the-code).
- [Geoffrey Huntley's workshop](https://ghuntley.com/agent/): where it all started.

## License

MIT, see [LICENSE](LICENSE).
