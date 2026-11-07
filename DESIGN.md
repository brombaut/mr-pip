# Mr. Pip design (first draft)

A historical high-level sketch of the intended agent, not a description of all
implemented behavior. [PLAN.md](PLAN.md) is the source of truth for current status
and approved decisions: OpenCode/Responses is required for the first tool milestone
and actual-agent live verification, without a separate Anthropic key gate.
Anthropic text chat and the Anthropic CLI default remain; simultaneous Anthropic
tools are not required and Anthropic-only tool staging is not approved.
Confirmation is required before shell execution or file changes. The simplified
loop below omits native Responses calls/results/reasoning replay and the required
cancellation and complete-round history handling defined there.

## The players

| Name | What it is |
|------|------------|
| **User** | You, typing at the terminal. |
| **Terminal** | Where you talk to the agent. It reads your messages and shows replies, tool activity and errors. |
| **Agent** | The loop in the middle. It owns the conversation, talks to the Model and runs the Tools. It makes no decisions of its own. |
| **Conversation** | The agent's only memory: everything said so far, in order. That covers your messages, the Model's replies, the Tool calls and their results. The whole thing is sent to the Model on every turn. |
| **Model** | Claude, reached over the Anthropic API. It reads the Conversation and decides what happens next: reply in text, or ask for one or more Tools to be run. |
| **Toolbox** | The set of Tools the Agent offers the Model. Each Tool has a name, a description the Model reads, and the inputs it expects. |
| **Tool** | One thing the agent can do on your machine: read a file, list files, run a shell command, edit a file, search code. |
| **Tool Call** | The Model asking for a Tool by name, with inputs. |
| **Tool Result** | What came back from running a Tool, either its output or an error message. It goes back to the Model so it can see what happened. |

## Who talks to whom

```
  User
   │  types a message
   ▼
Terminal ◄──────────── shows replies, tool calls, results
   │                          ▲
   ▼                          │
 Agent ──── owns ────► Conversation
   │  ▲
   │  │ reply (text and/or Tool Calls)
   │  │
   │  └──────────── Model (Claude API)
   │   sends Conversation + Toolbox
   │
   └──► Toolbox ──► Tool ──► your files / shell
          ▲                     │
          └──── Tool Result ────┘
```

- Only the **Agent** talks to the **Model**.
- Only the **Agent** runs **Tools**. The Model asks, and the Agent carries it out.
- The **Model** never touches your machine directly.

## The loop, in order

```
1. Wait for the User's message                       (Terminal → Agent)
2. Add it to the Conversation
3. Send the Conversation + Toolbox to the Model      (Agent → Model)
4. Add the Model's reply to the Conversation
5. Does the reply contain Tool Calls?
     no  → show the text to the User, go back to 1
     yes → for each Tool Call:
             find the Tool in the Toolbox
             run it                                  (Agent → Tool)
             collect the Tool Result (errors too)
           add all Tool Results to the Conversation
           go back to 3
```

There are two loops:

- **Outer loop:** one lap per User message.
- **Inner loop:** keeps going between the Agent and the Model, running Tools, until the Model answers without asking for any. That's when the turn ends and the User gets to speak again.

## Ground rules

- **Errors are information, not crashes.** A failed Tool, or a Tool name that doesn't exist, becomes a Tool Result marked as an error. The Model reads it and tries something else.
- **Each Tool Result is paired with its Tool Call**, so the Model knows which answer goes with which request.
- **Adding a Tool only touches the Toolbox.** The loop never changes.

## Later (not in this draft)

- **First mate:** instead of one Agent, a lead Agent hands tasks to worker Agents, each running this same loop. It could also pick a different Model for each worker (see README).
- Streaming replies and trimming the Conversation when it gets too long.
  Confirmation before shell execution or file changes is required for the first
  relevant tools, not deferred; see PLAN.md.
