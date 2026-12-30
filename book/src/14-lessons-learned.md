# Lessons learned

*What I would take to another agent project.*

These are the things I'd do again, or do sooner, if I built another agent. Each one links to the
chapter it comes from.

## Building the loop

- **Decide on approvals and tests before you add tools.** Both affect how the loop works, so
  they're hard to add later. ([Concept](01-concept.md))
- **Save a turn only when it's complete.** A failed request or a cancelled reply then can't
  leave the conversation in a state that the API rejects. ([The chat loop](02-chat-loop.md))
- **Show exactly what will run.** An approval is only useful if nothing can be hidden from the
  person giving it. ([Tools and approvals](03-tools.md))
- **Check that a provider really did what you asked.** Mine dropped the search tool and reported
  success. ([Search](04-search-and-checks.md))

## Working with the model

- **Use the prompt for facts the model can't know.** Tell it where it's running, what is
  installed and what will need approval. ([The system prompt](05-system-prompt.md))
- **Measure what fills the context before you shrink it.** The saved sessions showed that half
  of the tool output was from reading files. ([Memory and context](07-memory-and-context.md))
- **Put a rule in the code if it has to hold.** A better prompt got Mr. Pip to use his crew in
  about half of his sessions. Taking away his tools for commands and edits made him do it every
  time he needed one. ([From agent to orchestrator](09-orchestrator.md))
- **Remove questions that don't protect anything.** Each one makes it easier to stop reading the
  ones that do. ([Safety](08-safety.md))

## Using more than one agent

- **Decide what each helper gets to see.** A scout needs a brief, a critic should see only the
  work, and an advisor needs the whole conversation. ([From agent to
  orchestrator](09-orchestrator.md))
- **Let many agents read but only one write.** ([Running a crew](10-running-a-crew.md))
- **Have someone else decide when the work is done.** Give them the goal and the evidence, and
  don't let the agent that did the work mark it as finished. ([Running a
  crew](10-running-a-crew.md))

## Running the project

- **Write a size rule that you can check each change against.** Agents add code unless something
  stops them. ([Concept](01-concept.md))
- **Keep decisions where the next agent will find them.** It won't remember the last
  conversation. ([Working with coding agents](12-agents-building-agents.md))
- **Take features out again.** I built a model router and removed it about three weeks later.
  The crew already gives each kind of work its own model. ([Models and
  providers](11-models-and-providers.md))

If you want to build one, start with the loop and a couple of tools that can only read. That's a
few hundred lines of code.
