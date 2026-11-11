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

## What he can do

- 🐾 **Read and explore your code.** He lists files, reads them and searches with ripgrep, all confined to the directory you start him in.
- 🛠️ **Run commands and edit files.** He uses `bash` and `edit_file`, but only with your permission. Every command and every edit is shown to you first (edits as a coloured diff), and nothing happens until you type `y`.
- 🌐 **Read the web.** He fetches docs, release notes and changelogs with `web_fetch` instead of guessing from memory, after you approve each URL (or pass `--auto-web-fetch` to skip the asking for one run). No search service or API key needed; he just needs to know where to look.
- 🔌 **Bring your own model.** He speaks the OpenAI Responses or Anthropic Messages protocol, so point him at any compatible endpoint. Switch models mid-chat with `/model`.
- 💾 **Never forget a conversation.** Every session is saved, so pick up where you left off with `mrpip --resume last` or `/resume`.
- ⌨️ **Slash commands.** `/help`, `/new`, `/resume`, `/sessions`, `/model`, `/config`, `/usage`, `/tools`, `/compact` and `/exit`.
- 🛑 **Change your mind.** Press **Esc** mid-turn to cancel. Your message comes back to edit and resend.
- 🐈 **Look good doing it.** Pip greets you at startup, a spinner shows what he's up to, and each turn ends with a token count. Markdown replies are styled, and the input line has editing and history.

## Getting started

```sh
cargo install --locked --path .
```

Then create `~/.mrpip/config` with your endpoint, key and model, and run `mrpip` in any project. The [reference docs](docs/reference.md) cover the details, including platform requirements.

## Learn more

- [docs/reference.md](docs/reference.md): setup, configuration, each tool's exact behavior and safety boundary, and the session log format.
- [docs/architecture.md](docs/architecture.md): how it works inside: the components, a turn end to end, and the safety boundaries.
- [PLAN.md](PLAN.md): design decisions and where the project is heading.
- [Geoffrey Huntley's workshop](https://ghuntley.com/agent/): where it all started.

## License

MIT, see [LICENSE](LICENSE).
