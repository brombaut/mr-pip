# How Mr. Pip works

A system-design tour of Mr. Pip: the parts, what each is responsible for, what state each owns, and how a turn moves through them. It is for understanding the design, not for looking up behavior; exact limits, flags and formats are in [reference.md](reference.md).

## In 60 seconds

![Animated: a Mr. Pip turn, from typed message through the model, approval and a tool, back to the model and a reply](img/cycle.gif)

![Flow of one turn: you, agent, model, then either a reply or a tool round that loops back](img/agent-loop.svg)

1. You type a message.
2. The agent adds it to the conversation and sends it to the model.
3. The model either answers (done) or asks for tools.
4. Read-only tools run at once. `bash`, `edit_file` and `web_fetch` show the exact action and wait for a yes (see [Tools and authorization](#tools-and-authorization)).
5. The results go back to the model, and it is asked again. This repeats until it answers.

Every step is appended to a session log, and Esc cancels the turn at any point.

The rest of this page goes deeper on each part.

## The shape of it

Mr. Pip is one process with one conversation. A person types a message; the model answers, possibly after asking for tools to be run on its behalf; everything is appended to a log as it happens. There is no server, no background work, and no state the provider keeps for us: each inference request carries the whole conversation.

![Layered architecture: terminal frontend, chat rules, agent, then model client and tool registry](img/layers.svg)

<details>
<summary>Detailed wiring (Mermaid)</summary>

```mermaid
flowchart TB
    user([User])
    subgraph frontend [Terminal frontend]
        input[Input thread<br/>keys or lines]
        term[Chat loop<br/>draws, prompts, cancels]
        render[Display rules<br/>sanitize, allowlist, redact secrets]
        guard["Command guard<br/>denylist for --purr"]
    end
    subgraph core [Core]
        chat[Chat rules<br/>turn, finish, commands, approvals]
        agent[Agent<br/>history + tool loop]
        registry[Tool registry<br/>validate + dispatch]
    end
    subgraph tools [Tools]
        ro[read_file, list_files, code_search]
        rw[bash, edit_file, web_fetch]
    end
    client[Model client<br/>Responses or Anthropic]
    api[(Inference service)]
    log[(Session log<br/>~/.mrpip/sessions)]
    ws[(Workspace)]

    user --> input --> term
    term --> render --> user
    term -. "under --purr: may this bash command run unasked?" .-> guard
    term <--> chat
    chat <--> agent
    chat --> log
    agent <--> client <--> api
    agent --> registry --> ro & rw
    ro --> ws
    rw --> ws
    rw -. "approval request" .-> chat
    chat -. "prompt / answer" .-> term
```

</details>

In the detailed diagram, the dotted lines are the approval path. Normally the terminal answers a prompt by asking the user; with an auto-approve flag it may answer on the user's behalf (see [Auto-approval](#auto-approval)).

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

1. **Arguments, then settings.** Settings come from `MRPIP_*` environment variables, falling back to `~/.mrpip/config`. The auto-approve flags (`--purr` and `--dangerously-purr`) exist only as arguments: they are never read from the environment, the config file or a saved session, so authority to skip a question is always granted for one run by the person starting it. The config file can hold the API key, so it is refused if other users can read it.
2. **Tools and their authority.** If tools are on (the default with the Responses protocol), the registry is built and each tool is registered against the workspace. The workspace directory is opened and *pinned* here, once: the file tools hold that open directory for the life of the process rather than re-resolving a path on every call. The approval channel is created at the same time and handed to the tools as their only way to ask the user anything.
3. **Credentials.** Only now are the endpoint, key and model required and checked.
4. **Session.** A new session log is created, or an existing one is opened and replayed into history (see [Persistence](#persistence-and-resume)). The log's first line is the active settings, never the key.
5. **Agent.** A client for the configured protocol and an agent around it. The system prompt is assembled once (diagram in [system-prompts.md](system-prompts.md#what-mr-pip-does)): the base prompt, the tool rules if tools are on, the environment (workspace, OS, date), a one-time git snapshot, and any project instruction files found between the workspace and its git root. It is stored beside history, not in it, so clearing, compacting or resuming a conversation never loses it.
6. **Terminal.** The interrupt handler is registered, the terminal goes into raw mode if it is one, an input thread starts, and the chat loop begins.

Two protocols are supported, chosen by configuration. They are wire formats, not providers: any server speaking one of them works. History is kept in Responses-shaped items in both cases; the Anthropic client translates on the way out and back and is text-only, so tools require the Responses protocol.

## A turn, end to end

A turn is everything between the user pressing Enter and the next prompt. Here is one where the model runs a shell command and then answers:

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
    M-->>A: reply: text + a bash call
    A-->>C: events: request, response, assistant text
    C->>L: request, response, assistant_text
    C-->>T: show intermediate text
    A->>R: dispatch calls, in order
    R-->>C: event: tool requested
    C->>L: tool_call
    R->>C: approval needed: the exact command
    C->>T: prompt
    T->>U: shows command, asks y/n
    U->>T: y
    T->>C: answer
    C->>L: approval
    C-->>R: approved
    Note over R: bash runs in the workspace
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

This is the default path, where the user answers. Under `--purr` or `--dangerously-purr` the terminal may deliver the answer itself, without the "asks y/n" step; everything else in the diagram, including the `approval` log line, is the same.

The pieces of that, in order:

**Input.** A line is first classified: a slash command runs locally between turns and never reaches the model; anything else is a message. (`/compact` is the exception that behaves like a turn: it asks the model for a summary and replaces history with it.)

**Staging.** The agent does not touch history when a turn starts. It works on a staged copy with the user's message appended. If the first request fails, history is exactly as it was and the user's message was never part of it.

**Inference.** One request, one reply, no automatic retry. The Responses client asks for a stream (#62) and passes text on as it arrives, for display only; the reply is the complete response the stream ends with, so tool calls are never seen in pieces. The request carries the system prompt, the full staged history, and the declarations of every registered tool. The client checks the history's shape before sending (every tool call answered, in order, no reused IDs) and checks the reply's shape after receiving it, so a malformed exchange is an error at the boundary rather than corrupt history later.

**Recognizing tool calls.** The reply is a list of items. If none is a tool call, the reply is the answer: the staged history plus the reply becomes the history, and the turn is over. If any is, the agent enters a tool round.

**A tool round.** Text that came with the calls is shown immediately. The calls go to the registry, which runs them one at a time in the order the model gave them. For each call the registry finds the handler by name, parses the arguments, and validates them against the tool's declared input shape. Every way this can go wrong (unknown tool, bad JSON, wrong types) produces an ordinary result that goes back to the model, which can then correct itself; none of them ends the turn. When every call has a result, the model's reply and all the results are committed to history together, and the loop sends the next request.

**Results.** A tool outcome is one of five kinds: success; failed (it ran and reported failure); rejected (the user said no, or nobody could be asked); error (it could not run as asked); interrupted (cancelled, with a flag saying whether side effects may have happened). The model sees the outcome as structured data and decides what to do next.

**Settling.** When the agent returns, the chat rules *finish* the turn: decide whether a cancelled turn should be kept or undone, write the closing `turn` line to the log, and hand the frontend an outcome to display.

### The history invariant

History is only ever replaced by a complete state: either a finished text reply, or a tool round in which every call has a matching result. There is no await between collecting a round's results and committing it. This is what makes every failure mode below simple: whatever happens, history is something that can be sent to the model again.

## Tools and authorization

Tools fall into two groups with different trust.

**Read-only tools** (`read_file`, `list_files`, `code_search`) run without asking. What keeps them safe is confinement: paths are resolved beneath the pinned workspace directory, by the kernel, refusing symlinks and `..`. A path that would leave the workspace cannot be opened, whatever the model asks for.

**Tools that ask first** (`bash`, `edit_file`, `web_fetch`) each build the exact text of what they are about to do (the command, the diff, the URL), request approval, and act only on an explicit yes. Approval is the boundary here, and for `bash` it is the *only* one: the workspace is the command's working directory, not a sandbox. `web_fetch` asks even though it only reads, because a fetched URL is a way for content to leave the machine.

Approval travels on a channel that crosses the core/frontend boundary:

- The tool asks its context to confirm an action and waits.
- The chat rules turn that into a prompt carrying the action text and a one-shot reply slot, and queue it for the frontend.
- The terminal discards anything typed before the prompt appeared, shows the action, and reads a fresh answer. Only `y` or `yes` approves. Esc, anything else, or end of input does not.
- The decision is logged alongside the action it answers and who made it (the user, or a flag), then delivered to the waiting tool.

The path fails closed at every step: no confirmation handler, a closed channel, a cancelled turn, or a frontend that goes away all resolve to "not approved", and the tool reports that to the model without acting. If the tool stops waiting, its prompt is invalidated, so a late answer can never approve something.

![Approval flow: read-only tools run; others show the action, then you, --purr or --dangerously-purr answer](img/approvals.svg)

### Auto-approval

Two run-only flags let an approval be answered without asking. Both act in the terminal, when a prompt arrives:

| Flag | Effect |
| --- | --- |
| `--purr` | Edits and web fetches are approved unasked. A `bash` command is first passed to the **command guard**; if the guard has no objection it is approved unasked, otherwise the user is asked as usual, with the guard's reason shown. |
| `--dangerously-purr` | Every prompt is approved unasked. Nothing is checked. |

The tools do not know these modes exist: `bash`, `edit_file` and `web_fetch` request approval exactly as before, and each action is still shown and logged. Only who answers changes. That keeps the fail-closed path above intact, and means a frontend without this flag would simply ask.

The command guard is a pure function from command text to "ask, because …" or "no objection". It splits the text the way a shell would (quotes, pipelines, lists, substitutions, heredocs), looks through wrappers such as `sudo` and nested `bash -c`, and matches each command against a short denylist of well-known destructive operations. Text it cannot split with confidence, and commands whose program name is computed, are asked about. It is a guardrail and not a sandbox: it cannot see what a script, build tool or interpreter does, so `bash` under `--purr` still has no boundary beyond the user's trust in the run. The rules are in [reference.md](reference.md).

The provider's hosted web search, when enabled, is a different thing: the provider runs it before replying. Mr. Pip only sees that it happened and reports it like a tool call that already finished.

## Trust boundaries

| Boundary | What crosses it | How it is held |
| --- | --- | --- |
| Model → your machine | Tool calls | Read tools confined to the pinned workspace; everything else needs a per-action yes, from the user or, for one run, from an auto-approve flag the user started it with. |
| Model → your terminal | Reply text, tool names, error text | Treated as untrusted: control and escape sequences are neutralized before display. Tool activity is shown from an allowlist of known tool names and input fields, not echoed wholesale; in those fields, values that look like credentials are replaced with `[redacted]`. That redaction is best-effort tidying of the display, not a boundary: the tool, the approval prompt and the session log all keep the real input. Approval prompts are stricter still, so nothing in the action shown can be hidden or reordered. |
| Process → inference service | The whole conversation, the API key | The key goes only to the configured endpoint and is never sent to a redirect target. |
| Process → child processes | Environment | The API key is removed from the environment of every command Mr. Pip starts. |
| Process → disk | Session logs, config | Logs hold everything the model saw, so the file and directory are private to the user and refused otherwise. The key is never written. |

## Persistence and resume

Every session is one append-only file, one JSON record per line, written as each thing happens: the user's message, each request and reply, tool calls, approvals, tool results, slash commands. A crash leaves a usable log.

Two record types matter for resuming; the rest are an audit trail:

- A **turn** record closes each turn with its status and exactly the history items that turn committed.
- A **compact** record holds the whole history after a `/compact`, and supersedes everything before it.

Resuming replays those records in order to rebuild history, and nothing else. The detailed event records are never reinterpreted, so the log can be as verbose as is useful without becoming a second source of truth. A resumed session must use the same protocol (history is native to one wire format) and must have tools if the original did. It does not inherit an auto-approve mode: the log records which mode a session ran in and who answered each approval, but only the flags of the current run grant authority. `/new` and `/resume` swap the session and the agent's history in place; the system prompt, being outside history, carries over.

## Stopping: errors, Esc and Ctrl-C

There is one cancellation token per turn, shared by the frontend, the agent, approval waits and running tools. Cancelling does different things depending on where the turn is:

- **Waiting on the model:** the request is dropped. Nothing was committed, so nothing needs undoing.
- **Waiting on an approval:** the wait resolves as not approved.
- **Running a tool:** the tool is told, cleans up (a shell command's whole process group is killed), and reports an interrupted result. Calls not yet started get a "not executed" result. The round is still committed whole.

The rule underneath is that dispatch is never abandoned: the frontend signals cancellation and then keeps waiting for the turn to finish. Walking away from a running tool could not truthfully say what happened on disk.

How a turn ends, and what is left behind:

| Ending | Trigger | History | Chat |
| --- | --- | --- | --- |
| Reply | Model answered | Turn committed | Continues |
| Failed | API or validation error | Complete tool rounds so far are kept; a failure on the first request leaves no trace | Error shown; continues |
| Cancelled, nothing changed | Esc, before `bash` or `edit_file` ran | Turn removed entirely; the message is put back in the input line | Continues |
| Cancelled, something changed | Esc, after `bash` or `edit_file` ran (or may have) | Kept, so the model knows what it did | Continues |
| Interrupted | Ctrl-C | Whatever was committed is logged | Exits after cleanup |
| Write failure | The log or the display can't be written | Turn is cancelled and settled | Stops with the error |

The last row is a design choice worth noticing: a session log write is treated like a display write. If Mr. Pip cannot record what it is doing, it stops doing it.

## Where things flow on screen

Replies go to standard output; tool activity, the spinner, approval prompts, warnings and errors go to standard error. Each tool call is one line naming the tool and its listed inputs (the command, the search pattern, the path or URL), followed by a result line with a status and a count, never the tool's output. With a terminal on both ends the frontend adds a live region (input box, spinner, status bar); without one it degrades to plain prompt-and-reply lines suitable for pipes and scripts. The core does not know which is in use.

Input arrives from a dedicated thread, as keystrokes on a terminal or whole lines from a pipe, so the chat loop can watch for Esc while a turn runs. Keys typed during a turn edit the *next* message; they can never answer an approval prompt that had not yet appeared.

## Where to look in the code

| Concern | Module |
| --- | --- |
| Startup wiring | `src/main.rs`, `src/config.rs` |
| Terminal frontend | `src/terminal.rs`, `src/line_editor.rs`, `src/render.rs` |
| Command guard for `--purr` | `src/guard.rs` |
| Credential redaction for display | `src/redact.rs` |
| Chat rules | `src/chat.rs` |
| Agent and tool loop | `src/agent.rs` |
| Model clients | `src/responses.rs`, `src/api.rs` |
| Tool plumbing | `src/tools.rs` |
| Workspace confinement | `src/workspace.rs` |
| Individual tools | `src/bash.rs`, `src/edit_file.rs`, `src/web_fetch.rs`, `src/web_search.rs`, `src/remember.rs`, `src/read_file.rs`, `src/list_files.rs`, `src/code_search.rs` |
| Session log | `src/session.rs` |
