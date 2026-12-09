# Chat, display and sessions

What the terminal shows, the keys and slash commands, streaming, and the session log format. [Reference index](../reference.md).

## Chat behavior

- Type a message at `You:` and press Enter; replies appear as `Assistant:` text in both inference modes
  (on a terminal, the prompt is `>` and replies get an orange `●` gutter instead, see below).
  Blank lines are ignored. Piped input is one line per turn; on a terminal a message can span lines (below).
- On a terminal (stdin, stdout and stderr all TTYs), mrpip opens with Pip, the
  orange tabby, next to the version, model, workspace and session id. Under him is
  the crew (#128), Pip first: each one's model, tools and job, as in `/crew` but
  without the session's numbers; with tools off there is no crew to show. While a
  request or tool runs, a spinner on stderr shows what's happening and the elapsed
  time. Messages are separated by blank lines; each reply starts with an orange
  `●` and its lines are indented beside it, and tool lines (summed up unless [the detail is on](#tool-activity-on-screen-70)) hang dim under the turn
  (`⎿`), with only the keywords colored: the tool name in Pip's orange, `ok` tan,
  `failed`/`error` red, `rejected`/`interrupted`/`cancelled` pink (#64). `/help` lists
  its command names in the same orange. Each turn ends with a dim caption: tokens in, tokens out and time. The prompt
  sits between two dim rules, like an input box, and long input wraps inside it
  (the bottom rule and bar move down); after Enter only the plain
  `> message` line stays. A dim two-line status bar sits under the input box, the
  spinner and approval questions: model, workspace (or `tools off`) and session
  id on the first line; on the second, the session's [cost](#session-cost-84),
  how much context Mr. Pip's own conversation takes up (his latest request's
  input; with `context_window` set, its share too, as `52.0k context (41%)`),
  the crew's tokens in and out added up (`crew 130.0k`, once one has run) and,
  while a crew member works, its own context (`socks 30.0k context`, one per run,
  gone when it ends) (#135), plus a hint for the keys that work right now. The
  session's tokens in and out are in `/usage`. It's redrawn in place (and on resize) rather than printed, so
  scrollback only holds the conversation (#53). `NO_COLOR` (or `TERM=dumb`)
  drops the colors and swaps Pip for ASCII art. When any stream is piped, output
  is the plain text shown above, with no banner, spinner or footer (#39). On a
  terminal the banner starts at the top of a cleared screen; scrollback is kept (#95).
  Everything sits inside a margin: two columns on each side, the outer one a
  Pip-orange bar with color (a colored space, so copied text stays clean), a
  blank row above the banner and one under the status bar. Replies wrap at
  spaces inside it, list items and quotes hanging under their text; other long
  lines break at the margin under their indent. The
  approval prompt is only styled by tinting edit diff lines red and green.
- On a terminal the input line is editable: Left/Right (Ctrl-B/F), Home/End
  (Ctrl-A/E), Backspace/Delete, Ctrl-U to clear, Up/Down (Ctrl-P/N) for this
  session's earlier messages, Ctrl-O for [every tool call](#tool-activity-on-screen-70). A newline inside a message: Shift+Enter where the
  terminal reports it (mrpip asks for xterm modifyOtherKeys; inside tmux that
  needs `extended-keys on`), Alt+Enter, or `\` then Enter, which works anywhere.
  A known slash command is colored as soon as its name is complete (#81);
  without color the text is unchanged and the `/` marks it. While a command
  name is being typed (a `/` and letters, nothing after), the status bar lists
  the commands that match and Tab inserts the first, followed by a space (#80).
  With color on and the cursor at the end of the line, the rest of that first
  match is drawn dim after the cursor (#89); it is not part of the input, and
  when it is the only match the status bar keeps its usual hint.
  Tab does nothing in ordinary text or when nothing matches.
  Pasted text keeps its newlines (#91): mrpip turns on bracketed paste, so a
  paste goes into the box as rows and nothing is sent until you press Enter.
  `\r\n` and `\r` become `\n`, and other control characters in a paste are
  dropped. A paste never answers an approval prompt. Terminals without
  bracketed paste still send at the first pasted newline.
  The input box stays on screen while a turn runs, under the spinner, and
  keys typed then edit the next message in it; they can never answer an
  approval prompt, which hides the box and starts empty. Enter during a turn queues that message (#82): it is
  pinned as `queued: …` right above the input box, below the spinner, goals and
  crew, one row per message in the order they go (#129), and the status bar
  counts the queue. Each queued message (or slash command) starts by itself when
  the turn before it ends, failed turns included; its row goes and it becomes an
  ordinary `> message` line. On a short screen the last rows become
  `… N more queued`. Esc cancels the running turn and puts the rest of the
  queue back in the input box, before anything typed since.
  **Ctrl+Enter** during a turn steers it instead (#146): the message is pinned as
  `steering: …` above the queued ones, and when the round of tool calls running
  now finishes, it joins the history as a user message after that round's
  results, and the turn carries on with it. It shows as `steering: …` in the
  transcript and as a `steer` line in the session log. Crew runs keep going; Mr.
  Pip can `continue` a crew member with the change. If the turn ends without
  another round, the message is sent next, like a queued one; Esc puts it back in
  the input box with the queue. Terminals that send Ctrl+Enter as a plain Enter
  (no xterm `modifyOtherKeys` or CSI u) can use **Ctrl-G**. With no turn running,
  both are Enter. Replies get markdown styling (#66): headings, bullets (nested ones
  keep their indent, with a marker per level), bold, inline code, fenced
  blocks, `>` quotes, `---` rules, `[text](url)` links (shown as underlined
  text followed by the URL, never hidden behind it) and GitHub tables. A table
  is drawn as aligned columns under a bold header (`--:` columns
  right-aligned); one too wide for the terminal becomes a `header: value`
  block per row instead. Anything else (`*emphasis*`, numbered lists, link
  titles, malformed tables or links) is shown as written. Styling needs color:
  with `NO_COLOR`, `TERM=dumb` or piped output, replies are printed exactly as
  the model wrote them, tables included. Reply text is neutralized before it
  is styled, so the only escape sequences are mrpip's own colors. The terminal is in raw mode while mrpip runs
  (Ctrl-C still works) and is restored on exit.
- **Esc** while a turn runs cancels it (#40): the request is aborted and a running
  command is killed, using the same path as Ctrl-C, every crew member working is stopped, but mrpip
  keeps running. The spinner row always says `esc to cancel`. What happens to
  the turn (#123):
  - Nothing to keep yet: the turn is dropped from history and your message
    comes back in the input line to edit and resend.
  - `bash`, `edit_file`, `remember` or `goals` already ran (or may have), or
    you had already typed or queued your next message: the turn stays in
    history, with the unfinished parts marked interrupted and a note that you
    stopped it. The input line holds what you typed, so press Enter to send the
    correction; Up recalls the original message. Other tools don't count.

  Either way the session log records it as a `cancelled` turn. Esc at an
  approval prompt denies the action and cancels the turn too; `n` only denies.
- **Slash commands** (#44), typed at `You:`, run locally and are never sent to
  the model:

  | Command | Does |
  |---|---|
  | `/help` | list the commands |
  | `/new` (`/clear`) | start a fresh session with empty history (a new log file when sessions are on); on a terminal it clears the screen and redraws the banner and the crew |
  | `/resume [id\|last]` | switch to a saved session, with the same checks as `--resume` |
  | `/sessions` | list the 10 newest saved sessions with their first message (`*` marks the current one) |
  | `/model [member] [id]` | on a terminal, a picker (#139): the provider's models, the one in use tagged, typing filters them; Enter picks one, then a second list asks who gets it, Mr. Pip first, then the crew with the model each is on now (Esc goes back). Elsewhere it prints the model and the list (`*` marks the current one). `/model <id>` sets Mr. Pip's model and `/model <member> <id>` a crew member's (`pip` is Mr. Pip), from the next request or delegation on, for this session only: the config is untouched, and an edit to that model setting in the config replaces it. `/crew` shows the models in use, and [`/savecrew`](setup.md#saved-crews-133) saves them. The list comes from `GET {base_url}/models` each time; it's what the provider offers, not necessarily what your account can use (Zen lists models that answer 403 when your workspace hasn't enabled them). If the provider has no list, you get the model and a note. `/model <id>` doesn't check the ID against the list (model settings are checked at startup: see [setup](setup.md#model-ids-are-checked-at-startup-111)). |
  | `/config` | show the active settings and session id, then where each setting came from: `~/.mrpip/config`, the repo's `.mrpip/config` or `env MRPIP_…` (#137); the key is never among them |
  | `/usage` | this session's turns, requests and tokens in and out (cached and reasoning when the provider reports them), the largest and latest request, a line per model, and tokens from resumed history; each model's cost and the session's in USD, split into provider-reported and estimated amounts (see [session cost](#session-cost-84)) |
  | `/context` | what fills the context window, by source: the system prompt (with the environment and git status), each tool's definition, each loaded instruction file by path, the skills listing, the conversation (a `/compact` summary counts here) and, with `context_window` set, what is free; each as a token count and a share of the window (or of the total without one). Counts are estimates at 4 characters a token; the latest request's reported input tokens are shown to check them against (#110) |
  | `/crew` | a row per member (`pip`, then the crew): what it does in a few words (#118), its model (`same as Pip` without a `[models]` entry), its tools (`read+write` with `bash` or `edit_file`, else `read-only` or `none`), and this session's delegations, requests, input, cached and output tokens and cost, priced like `/usage` (#105). `pip`'s row includes `/compact`. Requests from before a resume are not split by member. A warning follows when Garfield is on the same model as Mittens (#114) |
  | `/crew <name>` | pick a [saved crew](setup.md#saved-crews-133) from the next turn on (#133); `/crew` first names the one in use |
  | `/savecrew <name> [repo] [overwrite]` | save the crew in use, with a `/model` choice, as `[crews.<name>]` in `~/.mrpip/config` (or the repo's `.mrpip/config` with `repo`, without provider settings); never a key; a taken name needs `overwrite` ([saved crews](setup.md#saved-crews-133), #139) |
  | `/crews` | every saved crew with its API and `base_url`. On a terminal it is a list like `/skill`'s: it starts on the crew in use, the highlighted crew's members, models and jobs show below it (#148), Enter picks it (as `/crew <name>`) and Esc closes. Elsewhere it prints each member's model and job, `*` marking the crew in use |
  | `/tools` | each of Mr. Pip's tools, then the crew's `bash` and `edit_file`, marked with who has them (`mittens only`, `chester only`, #116, #140), with a one-line description, whether it asks first, its limits and this session's calls, the crew's included (ok, failed, denied, interrupted); or why tools are off |
  | `/memory` | browse the instruction files loaded as memory, or just the notes in them (see [the explorer](tools.md#explorer-skill-and-memory-97)) |
  | `/skill [name] [task]` | browse the skills, or send one's instructions with a task (see [skills](tools.md#skills-skill-and-skill-83)) |
  | `/<skill> [task]` | the same as `/skill <skill> [task]` (#101); a command of the same name wins, so `/skill <name>` always works |
  | `/compact` | ask the session's model (#134) to summarize the conversation and replace history with the summary, freeing context |
  | `/exit` (`/quit`) | quit |

  To send a message that starts with `/`, type `//`: one slash is removed. An
  unknown command or wrong arguments shows an error and sends nothing. Tab
  completes command names, then skill names, after `/`.
- Ctrl-C at a terminal prompt clears the input line; a second Ctrl-C with no key
  typed in between exits, and the status bar says so (#79). During a turn, an
  approval prompt included, and always on piped input, one Ctrl-C exits. EOF
  (Ctrl-D at an empty Unix terminal prompt) also exits. Cancelling locally does not guarantee the
  provider stops processing or billing a request that already reached its server.
- The starting model comes from `default_model`; `/model` changes it for the current run without editing the config file. Both protocols default to 4,096 output tokens; set
  `max_tokens = 8192` (or `MRPIP_MAX_TOKENS=8192`) for an optional per-request override. Values must be
  positive decimal integers fitting `u32`; blank, zero, signed, non-digit, and
  overflowing values fail before chat starts. The provider may impose a lower
  model-specific limit. Anthropic receives `max_tokens`; Responses receives
  `max_output_tokens` (which can include reasoning tokens). Truncated replies
  produce a warning. Higher budgets do not extend either client's 120-second
  request timeout and can increase latency/cost; large non-streaming outputs are
  not validated.
- A request that got no answer is sent again (#142): a 429, a 5xx, or a
  connection that failed or timed out. Up to 4 retries, waiting about 1s, 2s,
  4s and 8s, or the server's `Retry-After` (in seconds, at most 60). The
  spinner says `rate limited · retrying` (or `API error · retrying`), `-v`
  prints each wait, and the session log has a `retry` line. Esc during the
  wait ends the turn at once. A 400 or other 4xx, a malformed reply, and a
  reply that broke off after text had arrived are never retried. Retrying
  never re-runs a tool: only the request is sent again. Crew runs retry the
  same way.
- Other API failures return to the prompt. Text-only turns enter
  history only after a valid reply. Registry-enabled library turns also retain
  completed call/output rounds if later inference fails; replay sends their results
  without re-executing them. A model call with a new ID is a new action, not deduplicated
  by its arguments. Unsupported or incomplete calls are rejected without execution.
  Ctrl-C signals cancellation and awaits active tool cleanup before exit; it does
  not undo side effects. Unstarted calls receive matched interrupted outcomes.
- All assistant text blocks are displayed, including intermediate tool-call replies.
  Terminal control characters in replies and errors are replaced for safe display;
  tool diagnostics follow the [tool-line policy](#tool-activity-on-screen-70) below. Original content,
  structured metadata, and other blocks remain intact in history until
  compaction (`/compact` or automatic) or a new session.
- **`/compact`** (#46) makes one inference request with the current history and
  a summary prompt, on the session's model (#134) and the current output budget.
  Compaction is a chat feature, not a crew member, so it has no `[models]` entry. A complete,
  nonempty text reply replaces history with a note and the summary; system and
  project instructions stay unchanged. Tool calls are not executed during
  compaction. Empty history, API errors, cancellation, invalid replies and
  truncated summaries leave history unchanged. The request consumes provider
  quota and must still fit the model's context limit, so compact before you hit it.
  With sessions on, the replacement is logged as a `compact` event; earlier
  records remain on disk, but resume uses the replacement history. If history
  already starts with a summary, the new one folds it in.
- **Automatic compaction** (#112) runs the same request on its own, and shows
  `compacted (<why>)` instead of the summary. The last 2 user turns stay word for
  word after the summary; only what comes before them is summarized (all of it, if
  that would leave only an earlier summary). It happens:
  - before a message, when `context_window` is set and the latest request's
    input tokens were at least 80% of it. If that compaction fails, the message
    is sent anyway;
  - when the provider refuses a request as too long (a 400 or 413 whose error
    mentions the context length, or a prompt that is too long or too large),
    with or without `context_window`. Read-only work from the refused turn is
    dropped, compaction runs once and the message is sent again. If the turn had
    already run `bash` or `edit_file`, that work is summarized with the rest
    instead of dropped. If compaction fails, or the retry is refused too, the
    error shows as it would without this.
  Each one is logged as a `compact` event with its `reason`, so resume picks up
  the compacted history.

The inference clients use the configured Responses or Messages API directly,
set timeouts, refuse redirects, and return typed errors.

## Streamed replies (#62)

Reply text is shown while the model writes it, not after the request ends.

- The Responses client sends `"stream": true` and reads server-sent events.
  `response.output_text.delta` events are passed on for display; the reply
  itself is the full response inside the final `response.completed` (or
  `response.incomplete`) event, validated exactly as before.
- The Anthropic client streams too (#149): it sends `"stream": true` and builds
  the reply from the events (`message_start`, each block's
  `content_block_start`/`_delta`/`_stop`, `message_delta`), so text arrives as
  it is written, thinking keeps its signature, and a tool call's input is
  parsed once its last JSON piece is in. The whole reply is checked when
  `message_stop` arrives. An `error` event mid-stream (`overloaded_error`, say)
  is an HTTP error for that request, retried like any other (#142).
- Tool calls never stream. They are read only from the completed response, so
  a call is never shown as text, parsed or run in pieces. Of their deltas, and
  of reasoning, only the length is used, for the crew's live token estimate (#120).
- Text is printed a paragraph at a time, each once the blank line after it
  arrives. A table or code fence is complete by then, so nothing is redrawn
  and the output is byte-for-byte what a non-streamed reply prints. Piped
  output streams the same way, in the same `Assistant:` format.
- Deltas are display only: not logged, not kept in history. Esc or Ctrl-C
  mid-reply drops the request as before; text already printed stays on screen.
- A stream that ends early, or carries `response.failed` or `error`, is an
  error for that turn and nothing from it is run or kept.
- A server that ignores `stream` and answers with plain JSON still works; the
  reply then appears all at once.
- Only a reply's first text part (or block) streams; any further one appears
  when the response completes.

## Tool activity on screen (#70)

On a terminal, tool calls are summed up by default (#119). While Mr. Pip works,
his last 3 calls show under the spinner, one short line each, and the crew's
tasks show instead of their calls (see [who is working](tools.md#the-crew-delegate-76)).
When he replies, or hands work to the crew, one line stays:

```
  ⎿ read 6 files, ran 3 commands, edited src/chat.rs +12 −3
```

Edits are listed by file, the crew's too; their other calls are not counted.
These always print in full:

- approval prompts;
- Mr. Pip's calls that fail or are cut off, with their `tool:` line. A crew
  member's failed call is theirs to deal with, but a run that fails says so;
- notes saved by `remember` unasked (#96).

**Ctrl-O** prints every call of the current turn so far (or of the last one, at
the prompt) and then shows every call as it happens, until Ctrl-O again.
`--verbose` starts that way. The session log has every call in either case.

With the detail on, and always when output is piped, each requested call is one
`tool:` line on **stderr**, followed by a `result:` or `error:` line. The `tool:` line shows the call's
inputs (#70), JSON-quoted with terminal controls neutralized:

| Tool | Shown |
|------|-------|
| `read_file` | `path`, and `start_line`, `max_lines` when given |
| `list_files`, `edit_file` | `path` |
| `code_search` | `pattern`, and `path`, `file_type`, `case_sensitive` when given |
| `bash` | `command` |
| `web_fetch` | `url` |
| `web_search` | `query` |
| `remember` | `scope` |
| `delegate` | `agent`, and `goal`, `question` when given |
| `goals` | the whole list as one line |

For example: `tool: bash command="cargo test --lib guard"`. A value longer than
300 characters is cut with `…`. `edit_file`'s old and new text are not shown
here (the approval prompt shows them as a diff). `skill` has no listed inputs
and shows as `tool: skill inputs=[redacted]`; an unrecognized tool shows as
`tool: [unrecognized tool] inputs=[redacted]`.

Likely credentials in a shown value are replaced with `[redacted]`:

- the value after a name ending in `key`, `token`, `secret`, `password`,
  `passwd` or `credentials` (`MRPIP_API_KEY=…`, `GITHUB_TOKEN=…`, `apiKey: …`,
  `"password": "…"`, `?api_key=…`, `--password …`), which covers `.env`-style
  lines. A bare `key` (`sort --key=2`) is left alone, and so is a value that is a
  variable or placeholder (`$TOKEN`, `<token>`);
- `Authorization`, `Proxy-Authorization`, `Cookie` and `Set-Cookie` header
  values (the `Bearer`/`Basic` scheme word is kept);
- tokens with a well-known prefix (`sk-`, `ghp_` and the other GitHub prefixes,
  `github_pat_`, `glpat-`, `xox?-`, `AKIA`, `ASIA`, `AIza`, `npm_`, `hf_`, and
  JWTs starting `eyJ`) that are at least 20 characters and contain a digit;
- `-----BEGIN … PRIVATE KEY-----` blocks, and the password in
  `scheme://user:password@host`.

**This is best-effort privacy filtering, not a security boundary.** It guesses
from names and shapes, so a secret with an ordinary name, an unknown format, a
`curl -u user:pass`, or one assembled inside a shell command is shown, and an
ordinary value with a secret-sounding name is hidden. It changes the `tool:`
line only: the tool runs with its real input, the approval prompt shows the
exact command or diff unredacted (you are approving it), and the session log
and `--verbose` output hold the raw inputs. The rules are in `src/redact.rs`.

Success shows a byte or entry count, never file contents or listing entries.
Failures/rejections show status with details withheld;
interruptions distinguish not-executed calls and report uncertain side effects,
without printing partial output or free-form reasons. This is
**not complete auditing, secret detection, or
approval**: paths, URLs and commands themselves may be sensitive, and ordinary assistant
text may quote private data. Intermediate assistant text appears on stdout before
tool dispatch; the final reply follows as
usual. Raw tool inputs/results and native metadata are not dumped to the terminal.

## Session cost (#84)

The status bar starts its second line with what the session has cost, in USD.
It moves as each request is counted, the crew's included, so a long turn shows
its running total between tool calls and at approval prompts, before any reply
(#102):

| Shown | Meaning |
|---|---|
| `$0.23` | every request's cost was reported by the provider |
| `~$0.23` | some or all of it is estimated from your `[prices]` settings |
| `$0.23+` | some requests have no known cost, so the real total is higher |
| `cost unknown` | no request has a known cost; nothing is assumed to be free |

`/usage` breaks it down by model and by source.

- **Provider-reported** (exact): a numeric `usage.cost` in a reply, as
  OpenRouter sends, is used as is. It is never recomputed from token rates.
- **Estimated**: otherwise, the reply's model id is matched against the
  `[prices]` settings ([setup](setup.md)), longest prefix first. Fresh
  input, cached input (Responses `input_tokens_details.cached_tokens`, Anthropic
  `cache_read_input_tokens`), cache writes (`cache_creation_input_tokens`) and
  output are priced separately. Reasoning tokens are already in the output
  count, so they are not added again. An estimate leaves out anything outside
  token counts, such as hosted web search fees, and it is only as good as the
  rates you give.
- **Unknown**: neither of the above. Such requests are counted but never added
  as $0.

Every request counts once, when its reply arrives: the orchestrator's, each crew
member's (whatever its model), and `/compact`'s. A turn that is cancelled or
fails keeps the cost of the replies it already received, even when its history
is rolled back. A request cut off before its reply has no usage, so it adds
nothing. `/model` changes the rate for later requests only. `/compact` doesn't
reset the cost. `/new` (`/clear`) does. Each `response` line in the session log
records its request's `cost`, so `--resume` and `/resume` restore the amounts
charged at the time, not today's prices, and add new requests on top.

## Saved sessions (#41)

Every session is written live to `~/.mrpip/sessions/<id>.jsonl`, where the id is
the UTC start time plus the process id (`20261106-115045-1e721f`). Each event is
appended as one JSON line the moment it happens, so a crash or Ctrl-C still
leaves a complete log up to that point. On exit, mrpip prints
`session saved: mrpip --resume <id>`.

**The logs hold conversation and tool data**: your messages, file contents,
command output, edit text and search results. They do not store the system prompt
or loaded project instructions; resume uses the instructions loaded at startup.
The configured API key and auth headers are not included in log metadata (a test
checks this), but secrets present in messages or tool data are not filtered.
The folder is created `0700` and each file `0600`; mrpip refuses to use a sessions folder other users can access. Set
`sessions = false` (or `MRPIP_SESSIONS=off`) to save nothing.

Every line has `ts` (Unix milliseconds) and `type`:

| `type` | Fields |
|---|---|
| `session_start`, `resume`, `switch` | `switch` is a change of [saved crew](setup.md#saved-crews-133) (#133). `version`, `crew` (the saved crew, `null` for the top of the file), `api`, `base_url`, `model`, `max_tokens`, `context_window`, `tools`, `web_search` (`off` when tools are off), `workspace`, `approve` (`ask`, `guarded` or `all`), `sources` (where each setting came from, #137) |
| `user` | `text` |
| `request` | `history_items` (pair with the next `response` for latency) |
| `steer` | `text`: a steering message that joined the turn after a round of tool calls (#146) |
| `retry` | `attempt` (1–4), `wait_ms`, `error`: the failed request is sent again after the wait (#142) |
| `response` | `reply`: the full reply, with `id`, `model`, `status`, `usage` and `output` items; `cost`: `{"usd", "exact"}` for that request, or `null` when unknown |
| `assistant_text` | `text` shown between tool rounds |
| `tool_call` | `name`, `call_id`, `arguments` (raw JSON string) |
| `command` | `text`: the slash command as typed (#44); `/new` and `/resume` then switch to another file |
| `config` | `applied`: the settings a mid-session edit of `~/.mrpip/config` changed (#87), e.g. `{"default_model": "gpt-5"}`; a crew model set back to the session's is `null`; `"prices": true` when the price lines changed |
| `approval` | `action` shown at the prompt, `decision` (`approved`, `denied`, `cancelled`, `unavailable`), `by` (`user`, `--purr` or `--dangerously-purr`) |
| `tool_result` | `name`, `call_id`, `outcome` (pair with its `tool_call` for duration) |
| `turn` | `status` (`ok`, `error`, `interrupted`, `cancelled`), `error`, and `items`: the history this turn committed, as Responses items |
| `compact` | `items`: the complete replacement history after successful `/compact` |
| `transcript` | `items`: a crew member's whole history when its delegation ends (#76) |

`request`, `retry`, `response`, `assistant_text`, `tool_call`, `tool_result` and `transcript` lines also carry `agent`: `mrpip` or a crew member's name (#76).

`mrpip --resume <id>` (or `--resume last`) appends to the same file and replays
each `turn`'s committed `items` as history. A `compact` event replaces the
accumulated history with its `items`; later turns append to it. Failed or
cancelled turns may retain completed tool rounds, and those committed items are
replayed too, without re-executing the tools. The saved `api` must match: native
history is bound to one protocol. A session that used tools can't be resumed with `--no-tools`. The model may change.

For analysis, `jq` works directly:

```sh
cd ~/.mrpip/sessions
jq -c 'select(.type=="tool_result") | [.name, .outcome.status]' *.jsonl | sort | uniq -c
jq -s '[.[] | select(.type=="response") | .reply.usage.output_tokens] | add' 20261106-*.jsonl
```
