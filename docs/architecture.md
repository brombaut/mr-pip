# How Mr. Pip works

A system-design tour of Mr. Pip: the parts, what each is responsible for, what state each owns, and how a turn moves through them. It is for understanding the design, not for looking up behavior; exact limits, flags and formats are in [reference.md](reference.md).

## In 60 seconds

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="img/cycle-dark.gif">
  <img src="img/cycle.gif" width="880" alt="Animated turn cycle: you type a message, the agent stages it and asks the model, the model calls a tool, the tool is checked, approved and run, the results are committed, the model is asked again and answers">
</picture>

Both the animation and the still below depict the default session-logging path: each step on the chat-rules path is appended to the session log; stream deltas reach the terminal but aren't persisted. With `sessions = false` (see [Saved sessions](reference/chat.md#saved-sessions-41)), no log is written.

1. **You** type a message.
2. The **agent** stages it with the conversation so far and sends that to the model.
3. The **model** either answers with text (the turn is done) or asks for tools.
4. A **tool round** runs the calls in order. Read-only tools run at once; `bash`, `edit_file`, `web_fetch` and `remember` show the exact action and wait for a yes (see [Tools and authorization](#tools-and-authorization)).
5. The **results** are committed to history and the model is asked again. This repeats until it answers.

The same cycle as a still:

![One turn of Mr. Pip: you, agent, model, then either a reply or a tool round whose results loop back to the agent](img/agent-loop.svg)

When session logging is enabled (the default), each chat-rules event is appended to the session log as it happens; Esc cancels the turn at any point.

The rest of this page goes deeper on each part.

## The shape of it

Mr. Pip is one process with one conversation. A person types a message; the model answers, possibly after asking for tools to be run on its behalf. There is no server, no background work, and no state the provider keeps for us: each inference request carries the whole conversation.

![The parts of Mr. Pip: terminal frontend, chat rules, agent and session log, then model client, tool registry and tools; approval requests travel back up to the terminal](img/layers.svg)

Solid arrows are calls and they only go down. The dashed arrow is an approval request, from a tool that asks first, through the chat rules, to the terminal. Replies come back from the model client, and tool results from the tool registry, both relayed up through the agent; that return path is deliberately omitted from the diagram. From the agent, the chat rules observes each event: it logs the ones that have a session-log shape when sessions are on (not every event is appended), updates the usage counters, and forwards display activity to the terminal. Stream deltas and the rest of the display-only activity are never persisted. Normally the terminal answers an approval by asking the user; with an auto-approve flag it may answer on the user's behalf (see [Auto-approval](#auto-approval)).

Three layers, each knowing only about the one below it:

| Layer | Role | Owns |
| --- | --- | --- |
| **Terminal frontend** | Reads input, draws the input box, spinner and status bar, prints replies and tool activity, answers approval prompts (by asking the user, or itself under an auto-approve flag), decides when to cancel. | The screen, the line being typed, the cancel decision, the answer to each approval. |
| **Chat rules** | Frontend-neutral policy for a chat: how a turn starts and settles, what gets logged, how approvals travel, slash commands, usage counters. | The session log handle, usage stats, the approval channel. |
| **Agent** | The conversation itself: history, the system prompt, and the loop that alternates inference with tool rounds. | History (the only source of truth for what the model has seen). |

Below the agent sit two kinds of leaf: a **model client**, which turns a request into one HTTP call, and the **tool registry**, which turns a model's tool call into a validated call to one handler.

The split between the frontend and the chat rules is deliberate. The frontend supplies four things (input, a way to show events, answers to approval prompts, and a cancel signal) and gets everything else from the core. A different frontend would inherit the same history, logging and approval rules without being able to weaken them.

## Startup: from arguments to a session

Startup is a straight line, ordered so that authority is fixed before anything talks to the network:

| # | Step | What happens |
| --- | --- | --- |
| 1 | **Arguments, then settings** | Settings come from `MRPIP_*` environment variables, then the repo's `.mrpip/config`, then `~/.mrpip/config` (#137). The home file can hold the API key, so it is refused if other users can read it; the repo file can't set the provider or the key. The chat loop rereads it when its mtime changes, and applies only the model and price settings live (#87). |
| 2 | **Tools and their authority** | If tools are on (the default, over either protocol), the registry is built and each tool is registered against the workspace. The workspace directory is opened and *pinned* once: the file tools hold that open directory for the life of the process instead of re-resolving a path on every call. The approval channel is created here too, and handed to the tools as their only way to ask the user anything. |
| 3 | **Credentials** | Only now are the endpoint, key and model required and checked. |
| 4 | **Session** | With sessions on (the default), a new session log is created, or an existing one is opened and replayed into history (see [Persistence](#persistence-and-resume)); set [`sessions = false`](reference/chat.md#saved-sessions-41) to write nothing. The log's first line is the active settings, never the key. |
| 5 | **Agent** | A client for the configured protocol and an agent around it. The system prompt is assembled once (see below). |
| 6 | **Terminal** | The interrupt handler is registered, the terminal goes into raw mode if it is one, an input thread starts, and the chat loop begins. |

The auto-approve flags (`--purr` and `--dangerously-purr`) exist only as arguments. They are never read from the environment, the config file or a saved session, so authority to skip a question is always granted for one run by the person starting it.

The system prompt is the base prompt, the tool rules if tools are on, the environment (workspace, OS, date), a one-time git snapshot, any project instruction files found between the workspace and its git root, and the working skills from `.agents/skills/` (project then user) when one is found. It is stored beside history, not in it, so clearing, compacting or resuming a conversation never loses it. Details are in [system-prompts.md](system-prompts.md#what-mr-pip-does).

![System prompt assembly: five parts joined once at startup (skills only when a working one is found), sent with every request beside the history and the tool list](img/prompt.svg)

Two protocols are supported, chosen by configuration. They are wire formats, not providers: any server speaking one of them works. History is kept in Responses-shaped items in both cases; the Anthropic client translates on the way out and back, tool calls included. A crew can mix the two (#149): one client holds both, for the same `base_url` and key, and each request goes over its role's protocol (`[apis]`), else the crew's `api`.

## A turn, end to end

A turn is everything between the user pressing Enter and the next prompt. The cycle at the top of the page is the short version; this is every message in a turn where the model runs one shell command and then answers.

<details>
<summary>Full sequence, message by message (Mermaid)</summary>

```mermaid
sequenceDiagram
    actor U as User
    participant T as Terminal
    participant C as Chat rules
    participant A as Agent
    participant M as Model client
    participant R as Tool registry
    participant L as Session log

    U->>T: types a message, Enter
    T->>C: turn(message, cancel token)
    C->>L: user
    C->>A: send message
    Note over A: staged history = history + user message
    A->>M: request (system prompt, staged history, tool list)
    M-->>A: reply: text + a web_fetch call
    A-->>C: events: request, response, assistant text
    C->>L: request, response, assistant_text
    C-->>T: show intermediate text
    A->>R: dispatch calls, in order
    R-->>C: event: tool requested
    C->>L: tool_call
    R->>C: approval needed: the exact URL
    C->>T: prompt
    T->>U: shows the URL, asks y/n
    U->>T: y
    T->>C: answer
    C->>L: approval
    C-->>R: approved
    Note over R: web_fetch fetches the page
    R-->>C: event: tool finished
    C->>L: tool_result
    R-->>A: results
    Note over A: commit the whole round:<br/>reply items + one output per call
    A->>M: request (history now includes the round)
    M-->>A: reply: text only
    Note over A: commit user message + reply
    A-->>C: final reply
    T->>C: finish(turn)
    C->>L: turn (status ok, items committed)
    T->>U: prints the reply, token count, next prompt
```

</details>

That is the default path, where the user answers. Under `--purr` or `--dangerously-purr` the terminal may deliver the answer itself, without the "asks y/n" step; everything else, including the `approval` log line, is the same.

The pieces of that, in order:

| Stage | What happens |
| --- | --- |
| **Input** | The line is classified. A slash command runs locally between turns and never reaches the model; anything else is a message. `/compact` is the exception that behaves like a turn: it asks the model for a summary and replaces history with it. |
| **Staging** | The agent does not touch history when a turn starts. It works on a staged copy with the user's message appended. |
| **Inference** | One request, one reply. A 429, a 5xx or a failed connection is retried with backoff before anything is committed (#142); nothing else is. The request carries the system prompt, the full staged history, and the declaration of every registered tool. |
| **Reading the reply** | The reply is a list of items. If none is a tool call, the reply is the answer: the staged history plus the reply becomes the history, and the turn is over. If any is, the agent enters a tool round. |
| **Tool round** | Text that came with the calls is shown immediately. The registry runs the calls one at a time, in the order the model gave them, except that delegations in a row to read-only crew members run together ([the crew](#the-crew), #116). When every call has a result, the model's reply and all the results are committed to history together, and the loop sends the next request. |
| **Settling** | When the agent returns, the chat rules *finish* the turn: decide whether a cancelled turn is kept or undone, write the closing `turn` line to the log, and hand the frontend an outcome to display. |

Three details behind that table:

- **Streaming is for display only.** Both clients ask for a stream (#62, #149) and pass text on as it arrives. The reply is the complete response the stream ends with, so tool calls are never seen in pieces.
- **Shape is checked at the boundary.** The client checks the history before sending (every tool call answered, in order, no reused IDs) and the reply after receiving it. A malformed exchange is an error there, not corrupt history later.
- **A bad call is not a failed turn.** For each call the registry finds the handler by name, parses the arguments, and validates them against the tool's declared input shape. Unknown tool, bad JSON and wrong types all produce an ordinary result that goes back to the model, which can then correct itself.

A tool outcome is one of five kinds. The model sees it as structured data and decides what to do next.

| Outcome | Meaning |
| --- | --- |
| success | It ran. |
| failed | It ran and reported failure. |
| rejected | The user said no, or nobody could be asked. |
| error | It could not run as asked. |
| interrupted | Cancelled, with a flag saying whether side effects may have happened. |

### The history invariant

History is only ever replaced by a complete state: either a finished text reply, or a tool round in which every call has a matching result. Until then the turn lives in a staged copy.

![History during a turn: the message and a tool round are only staged until every call has a result, then committed together; the final reply is committed when it arrives](img/history.svg)

There is no await between collecting a round's results and committing it. If the first request fails, history is exactly as it was and the user's message was never part of it. This is what makes every failure mode below simple: whatever happens, history is something that can be sent to the model again.

## The crew

![Mr. Pip and his crew: you talk to Mr. Pip, who holds the goals and delegates to Socks, Mittens, Garfield, Cheshire, Stan, Chester or your own members; each works in its own context and reports back; Mittens' and Chester's actions ask you first](img/crew.svg)

`delegate` is declared like any tool, but the loop in `src/agent.rs` runs it itself: it starts the same loop again for a crew member (`socks`, `mittens`, `garfield`, `cheshire`, `stan`, `chester`, or [one of your own](reference/tools.md#your-own-crew-members-125)) with a fresh history, that role's prompt, model and tools, and returns the last message as the tool result. The crew member's events are passed up wrapped in `AgentEvent::Crew(name, event)`, so the display nests them, the session log tags them and the token totals include them, while the main history gains only the call and its result. A role's registry never holds `delegate`, so delegation is one level deep. `src/main.rs` builds each registry: `bash` and `edit_file` (`agent::WRITERS`) are in Mittens' only, plus `edit_file` in Chester's for the config (#140), so Mr. Pip coordinates and one writer runs at a time (#116).

Delegations in a row to roles without `bash` or `edit_file` run at the same time (#116): `rounds()` polls them together on the same task (`join_all`), passing their events through one `RefCell`, and puts the results back in call order. Any other call runs alone. Each run gets an id (`socks#1`, `mittens#2`) from `Kept`, which holds every run's history on the `Agent` so `delegate` with `continue: <id>` can follow up with the same crew member. The id is the `name` in `AgentEvent::Crew`, and each run's approvals go through `Confirmation::confirm_for` with it, so a prompt names its asker rather than whoever last started a tool. `set_history` (`/new`, `/resume`) drops `Kept`. See [The crew](reference/tools.md#the-crew-delegate-76) in the reference.

## Tools and authorization

![Tool-call approval: read-only tools run; bash, edit_file, web_fetch and remember ask first, answered by you, by --purr with its command guard, or by --dangerously-purr](img/approvals.svg)

Tools fall into four kinds by trust and by who they talk to:

| Kind | Tools | Boundary |
| --- | --- | --- |
| **Read-only** | `read_file`, `list_files`, `code_search` and, when `web_search = local`, `web_search` | They run without asking in the workspace. `read_file` and `list_files` resolve paths beneath the pinned workspace directory, by the kernel, refusing symlinks and `..`; a `~/…` path outside it resolves the same way beneath the pinned home directory, and asks first (#150). `code_search` checks its path the same way before starting rg in the pinned directory, but rg reopens the path: a concurrent symlink replacement can escape that check. `web_search` reads the web for you and works on any provider, so it has no approval. |
| **Ask first** | `bash`, `edit_file`, `web_fetch`, `remember` | Approval. Each builds the exact text of what it is about to do (the command, the diff, the URL, the note and its file), requests approval, and acts only on an explicit yes. |
| **Held by Mr. Pip** | `goals`, `delegate` | Mr. Pip's own state, not the workspace. `goals` records the user's goals (Mr. Pip holds them and the list of what the crew is doing). `delegate` sends work to a crew member in their own context; their approvals go through `Confirmation::confirm_for` with the run id, so the prompt names the asker. Neither tool touches the workspace and neither asks Mr. Pip's user. |
| **Skill** | `skill` | Loads a skill's instructions (read-only). Only offered when at least one working skill is found. |

For `bash`, approval is the *only* boundary: the workspace is the command's working directory, not a sandbox. `web_fetch` asks even though it only reads, because a fetched URL is a way for content to leave the machine.

Approval travels on a channel that crosses the core/frontend boundary:

1. The tool asks its context to confirm an action and waits.
2. The chat rules turn that into a prompt carrying the action text and a one-shot reply slot, and queue it for the frontend.
3. The terminal discards anything typed before the prompt appeared, shows the action, and reads a fresh answer. Only `y` or `yes` approves. Anything else, or end of input, does not; Esc also stops the turn.
4. The decision is logged alongside the action it answers and who made it (the user, or a flag), then delivered to the waiting tool.

The path fails closed at every step: no confirmation handler, a closed channel, a cancelled turn, or a frontend that goes away all resolve to "not approved", and the tool reports that to the model without acting. If the tool stops waiting, its prompt is invalidated, so a late answer can never approve something.

### Auto-approval

Two run-only flags let an approval be answered without asking. Both act in the terminal, when a prompt arrives:

| Flag | Effect |
| --- | --- |
| `--purr` | Edits, web fetches and notes to memory are approved unasked. A `bash` command is first passed to the **command guard**; if the guard has no objection it is approved unasked, otherwise the user is asked as usual, with the guard's reason shown. |
| `--dangerously-purr` | Every prompt is approved unasked, except a `bash` command on the guard's short floor of catastrophes (`guard::floor`, #113), which asks with the reason. |

The tools do not know these modes exist: `bash`, `edit_file`, `web_fetch` and `remember` request approval exactly as before, and each action is still logged, and shown when the detail is on. Only who answers changes. That keeps the fail-closed path above intact, and means a frontend without this flag would simply ask.

The **command guard** is a pure function from command text to "ask, because …" or "no objection":

- It splits the text the way a shell would (quotes, pipelines, lists, substitutions, heredocs) and looks through wrappers such as `sudo` and nested `bash -c`.
- It matches each command against a short denylist of well-known destructive operations.
- Text it cannot split with confidence, and commands whose program name is computed, are asked about.

It is a guardrail and not a sandbox: it cannot see what a script, build tool or interpreter does, so `bash` under `--purr` still has no boundary beyond the user's trust in the run. The rules are in the [approvals reference](reference/approvals.md#what-the---purr-guard-asks-about).

Web search comes in two forms, chosen by the `web_search` setting. `local` is Mr. Pip's own `web_search` tool: it sends the query to Exa's public endpoint, runs without asking because it only reads, and works with any provider. `hosted` is the provider's web search, which is a different thing: the provider runs it before replying. Mr. Pip only sees that it happened and reports it like a tool call that already finished. See the [tools reference](reference/tools.md#web_search-54-59).

## Trust boundaries

| Boundary | What crosses it | How it is held |
| --- | --- | --- |
| Model → your machine | Tool calls | `read_file` and `list_files` confined to the pinned workspace, and to the pinned home directory after a yes (#150); `code_search` prechecks paths but has the race described above; local `web_search` runs unasked; everything else needs a per-action yes, from the user or, for one run, from an auto-approve flag the user started it with. |
| Model → your terminal | Reply text, tool names, error text | Treated as untrusted: control and escape sequences are neutralized before display. Tool activity is shown from an allowlist of known tool names and input fields, not echoed wholesale; in those fields, values that look like credentials are replaced with `[redacted]`. That redaction is best-effort tidying of the display, not a boundary: the tool, the approval prompt and the session log all keep the real input. Approval prompts are stricter still, so nothing in the action shown can be hidden or reordered. |
| Process → inference service | The whole conversation, the API key | The key goes only to the configured endpoint and is never sent to a redirect target. |
| Process → child processes | Environment | The API key is removed from the environment of every command Mr. Pip starts. |
| Files → model | `read_file` and `code_search` results | Your API key is replaced with `[api key hidden]` in any file the model reads or searches, and `edit_file` can't write the mask back (#151). `bash` output isn't masked. |
| Process → disk | Session logs, config | Logs hold everything the model saw, so the file and directory are private to the user and refused otherwise. The key is never written. |

## Persistence and resume

Every session is one append-only file, one JSON record per line, written as each thing happens: the user's message, each request and reply, tool calls, approvals, tool results, slash commands. A crash leaves a usable log.

Two record types matter for resuming; the rest are an audit trail:

- A **turn** record closes each turn with its status and exactly the history items that turn committed.
- A **compact** record holds the whole history after a `/compact` or an automatic compaction (#112), and supersedes everything before it.

Resuming replays those records in order to rebuild history, and nothing else. The detailed event records are never reinterpreted, so the log can be as verbose as is useful without becoming a second source of truth.

A resumed session:

- must use the same protocol (history is native to one wire format) and must have tools if the original did;
- does not inherit an auto-approve mode. The log records which mode a session ran in and who answered each approval, but only the flags of the current run grant authority.

`/new` and `/resume` swap the session and the agent's history in place; the system prompt, being outside history, carries over.

## Stopping: errors, Esc and Ctrl-C

There is one cancellation token per turn, shared by the frontend, the agent, approval waits and running tools. Cancelling does different things depending on where the turn is:

| Where the turn is | What cancelling does |
| --- | --- |
| Waiting on the model | The request is dropped. Nothing was committed, so nothing needs undoing. |
| Waiting on an approval | The wait resolves as not approved, and the turn stops. |
| Running a tool | The tool is told, cleans up (a shell command's whole process group is killed), and reports an interrupted result. Calls not yet started get a "not executed" result. The round is still committed whole. |

The rule underneath is that dispatch is never abandoned: the frontend signals cancellation and then keeps waiting for the turn to finish. Walking away from a running tool could not truthfully say what happened on disk.

How a turn ends, and what is left behind (the [history diagram](#the-history-invariant) shows the same commit points):

| Ending | Trigger | History | Chat |
| --- | --- | --- | --- |
| Reply | Model answered | Turn committed | Continues |
| Failed | API or validation error | Complete tool rounds so far are kept; a failure on the first request leaves no trace | Error shown; continues |
| Cancelled, nothing to keep | Esc, before `bash`, `edit_file`, `remember` or `goals` ran, with nothing typed meanwhile | Turn removed entirely; the message is put back in the input line | Continues |
| Cancelled, kept | Esc, after `bash`, `edit_file`, `remember` or `goals` ran (or may have), or with the next message already typed or queued (#123) | Kept, with a note that the user stopped it, so the model knows what was asked and what it did. What was typed is in the input line | Continues |
| Interrupted | Ctrl-C during a turn | Whatever was committed is logged | Exits after cleanup |
| Write failure | The log or the display can't be written | Turn is cancelled and settled | Stops with the error |

The last row is a design choice worth noticing: a session log write is treated like a display write. If Mr. Pip cannot record what it is doing, it stops doing it.

## Where things flow on screen

| Stream | What goes there |
| --- | --- |
| Standard output | Replies. |
| Standard error | Tool activity, the spinner, approval prompts, warnings and errors. |

On a terminal, tool calls are summed up by default and Ctrl-O shows them all (#119). In full, each tool call is one line naming the tool and its listed inputs (the command, the search pattern, the path or URL), followed by a result line with a status and a count, never the tool's output.

With a terminal on both ends the frontend adds a live region (input box, spinner, status bar); without one it degrades to plain prompt-and-reply lines suitable for pipes and scripts. The core does not know which is in use.

Input arrives from a dedicated thread, as keystrokes on a terminal or whole lines from a pipe, so the chat loop can watch for Esc while a turn runs. Keys typed during a turn edit the *next* message, and Enter queues it to start when the turn ends; neither the typed keys nor the queue can answer an approval prompt, which reads a fresh line of its own.

## Where to look in the code

Start from the entry point named here rather than reading a whole module; `src/render.rs` alone is over 60 KB.

| Concern | Where |
| --- | --- |
| Startup wiring, tool registry, crew roles | `src/main.rs` (`registry`, `run`), `src/config.rs` |
| Terminal event loop and input queue | `src/terminal.rs::run_chat_with_prompts` |
| Key decoding, paste and line editing | `src/line_editor.rs` (`decode`, `Editor`) |
| Slash-command parsing, completion and dispatch | `src/chat.rs` (`COMMANDS`, `parse`, `completions`, `command`) |
| Banner, wrapping and status bar layout | `src/render.rs` (`banner`, `reply_block`, `status_bar`); the status values come from `src/terminal.rs::status_items` |
| Tool lines and approval prompts | `src/render.rs` (`display_event`, `TOOLS`, `prompt_text`) |
| The goals and crew rows above the input box | `src/view.rs` |
| Skill and memory browser | `src/explorer.rs` |
| Usage counters and session cost | `src/chat.rs` (`Stats`, `cost`) |
| Turn start and settling, system prompt | `src/chat.rs` (`turn`, `finish`, `system_prompt`, `instruction_files`) |
| Command guard for `--purr` | `src/guard.rs` |
| Credential redaction for display | `src/redact.rs` |
| Agent and tool loop, the crew | `src/agent.rs` |
| Skills | `src/skills.rs` |
| Model clients | `src/responses.rs`, `src/api.rs` |
| Tool plumbing | `src/tools.rs` |
| Workspace confinement | `src/workspace.rs` |
| Individual tools | `src/bash.rs`, `src/edit_file.rs`, `src/web_fetch.rs`, `src/web_search.rs`, `src/remember.rs`, `src/goals.rs`, `src/read_file.rs`, `src/list_files.rs`, `src/code_search.rs` |
| Session log | `src/session.rs` |
