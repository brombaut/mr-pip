# Plan review: architecture and implementation thoughts

These are historical initial thoughts on the direction and architecture in
[PLAN.md](PLAN.md). The user has since approved the safety and structured-result
recommendations; PLAN.md records the adopted decisions for #21/#22 and is the
source of truth. The suggestions below are retained as review context, not a
competing implementation plan or a statement of existing tool behavior. The later
#21 decision requires OpenCode/Responses for the first tool milestone and
actual-agent live verification, not Anthropic-only staging or a separate key gate.
The Anthropic-specific examples below do not override that target; preserve the
Anthropic text backend/default without requiring simultaneous Anthropic tools.

## Overall direction

The overall direction is solid: keep the first version small, make the model/tool loop explicit, and add capabilities one at a time. Avoid starting with a framework or a multi-agent system. Keep the codebase simple, but don't simplify away protocol details or the safety boundary.

## Architecture and implementation

- **Treat the conversation as structured data.** Anthropic replies can contain multiple kinds of content blocks, including text and tool calls. Preserve those blocks in the conversation and send tool results back with their matching `tool_use_id`s. Getting this loop right matters more than having many tools.
- **Keep core roles distinct, without overengineering them.** An `Agent` can own the conversation and run the loop; an API client can handle requests and responses; a tool registry can describe and dispatch tools; and a small terminal layer can handle input and display. This gives the project room to evolve without introducing a large framework.
- **Revisit the “no permission prompts yet” decision.** `bash` and file edits can cause significant damage. Either add a basic confirmation boundary before enabling them, or clearly constrain the initial version to a trusted working directory and make that boundary explicit. Safety is easier to design in before the tools are wired up.
- **Make tool results informative.** For `bash`, returning combined output as a string loses useful distinctions. Preserve stdout, stderr, and the exit status so the model can tell whether a command succeeded. Keep tool failures recoverable, as the plan proposes.
- **Add tests and failure handling alongside the loop.** Cover multiple tool calls in one reply, unknown tools, tool errors, failed or malformed API responses, and conversation history after a tool round-trip. A mock API or saved response fixtures should make these testable without live API calls.
- **Keep the firstmate idea as a future direction, not a current design constraint.** Avoid assumptions that force the program into a singleton, but there's no need to build worker routing or a multi-agent abstraction before the single-agent loop is useful.

## Suggested milestone adjustment

Keep the staged tool build order, but make the first milestone a tested **API → structured reply → conversation update** loop. Then add one tool and verify its full round-trip before adding the next.

## Main gap to resolve

The core idea is good. The biggest gap is that safety and testing are treated as later concerns, even though both shape the basic architecture. Decide on a minimal safety boundary and test strategy before enabling the more powerful tools.
