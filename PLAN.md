# hey-ben architecture plan

Based on Geoffrey Huntley's workshop: https://ghuntley.com/agent/
(code: https://github.com/ghuntley/how-to-build-a-coding-agent)

The big idea: a coding agent is **an LLM in a loop with a few tools**. It's about
300 lines of code. There's no framework and nothing clever. The model decides
what to do, and our program just carries out the tool calls it asks for.

## Other harnesses worth a look

This is a preference, not a rule. Both of these are bare-bones agent harnesses,
so we can probably borrow ideas from them:

- [pi](https://github.com/earendil-works/pi): an agent toolkit with a unified LLM API, an agent loop, a TUI and a coding agent CLI.
- [mini-swe-agent](https://github.com/SWE-agent/mini-swe-agent): a coding agent in about 100 lines of code that still scores over 74% on SWE-bench Verified.

## Language / deps

- Rust. The workshop is in Go, so its code is a reference for the shape, not something to copy.
- `reqwest` calls the Claude Messages API directly (there's no need for an SDK).
- `serde` / `serde_json` handle the request and response JSON.
- `schemars` turns Rust structs into tool input schemas.
- `tokio` as the async runtime (needed by `reqwest`).
- `ANTHROPIC_API_KEY` comes from the environment.
- Single binary, single crate. Split into a few modules only when one file gets too big.

## The pieces

```
┌──────────────────────────────────────────────┐
│ Agent                                        │
│   client         -> Anthropic API            │
│   getUserMessage -> reads a line from stdin  │
│   tools          -> Vec<ToolDefinition>      │
│   conversation   -> Vec<Message> (memory)    │
└──────────────────────────────────────────────┘
```

That's the whole state. The `conversation` list is the agent's only memory:
every user message, model reply, and tool result gets appended to it and resent
on every API call.

## The loop

```
loop forever:
  read user input            (skip if empty, exit on EOF / ctrl-c)
  append user message to conversation
  reply = callClaude(conversation, tools)
  append reply

  while reply contains tool_use blocks:
    for each block in reply:
      text      -> print it
      tool_use  -> find tool by name, run it with the JSON input,
                   collect a tool_result (with is_error=true on failure)
    append ONE user message containing all tool_results
    reply = callClaude(conversation, tools)
    append reply

  print final text, go back to waiting for the user
```

Key details:
- Tool results go back to the model as a **user** message holding `tool_result`
  blocks, and each block is matched to its call by `tool_use_id`.
- Errors don't crash the agent. They become `tool_result` text with
  `is_error: true`, so the model can see what went wrong and try something else.
- An unknown tool name also gets an error result. Don't panic on it.

## Tools

Each tool is a struct with these fields:

```rust
struct ToolDefinition {
    name: &'static str,
    description: &'static str,         // the model reads this, so write it well
    input_schema: serde_json::Value,   // generated from an Input struct via schemars
    function: fn(serde_json::Value) -> Result<String, String>,
}
```

To add a tool, write an `XInput` struct, a function, and a definition, then add
it to the `tools` list. Nothing else changes.

Tools, in the order we build them:

| # | Tool          | Input                       | Does                                                                 |
|---|---------------|-----------------------------|----------------------------------------------------------------------|
| 0 | (none)        |                             | Plain chat loop. Proves the API call and conversation history work.   |
| 1 | `read_file`   | `path`                      | Returns the file contents.                                           |
| 2 | `list_files`  | `path?` (default `.`)       | Lists files/dirs recursively and marks dirs with a trailing `/`.     |
| 3 | `bash`        | `command`                   | Runs `bash -c` and returns the combined output. A failure is returned as text, not an error. |
| 4 | `edit_file`   | `path`, `old_str`, `new_str` | Replaces `old_str` with `new_str`, which must match exactly once. Empty `old_str` + missing file creates it. |
| 5 | `code_search` | `pattern`, `path?`, `file_type?`, `case_sensitive?` | Wraps `rg` (ripgrep).                                                |

Each step should be runnable and tried by hand before moving on (e.g. "read
riddle.txt", "run git status", "create fizzbuzz.js").

## Output / debugging

- Colour-coded terminal output: `You:`, `Claude:`, `tool: name(input)`, `result:`, `error:`.
- `--verbose` flag that logs to stderr: API calls, tool inputs and outputs, and conversation length.
  This is the main way to see what's going on under the hood.

## Deliberately NOT doing (yet)

- Streaming responses
- Permission prompts before running bash or edits
- Context window management or summarising long conversations
- System prompt / AGENT.md loading
- Subagents, MCP, or a web UI

All of these are reasonable later additions on top of the same loop.

## UI inspiration for later

Cohere's [Lessons from scaling teams of frontier coding agents](https://cohere.com/blog/lessons-from-scaling-teams-of-frontier-coding-agents)
has a really cool GIF of a UI that would be a nice direction for hey-ben further
down the line, especially once there's a first mate running a team of workers.

## Persistent memory (later)

Some way for the agent to remember things across sessions. It's only a rough
idea for now and it belongs much further down the line, so it's not part of the
first build.

## Suggested layout

```
src/main.rs      // flags, client, stdin reader, wire up tools, run agent
src/agent.rs     // Agent struct, run loop, run_inference
src/tools.rs     // ToolDefinition + schema helper
src/tools/*.rs   // one file per tool
```

## Build order checklist

- [ ] `cargo new`, add the deps, and get a plain chat loop working
- [ ] Add the ToolDefinition plumbing and `read_file`
- [ ] Add `list_files`
- [ ] Add `bash`
- [ ] Add `edit_file`
- [ ] Add `code_search`
- [ ] Add the `--verbose` logging throughout
