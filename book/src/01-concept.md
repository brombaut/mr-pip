# Concept

<p class="epigraph">You wanted three hundred lines. I wanted a nap. We both got bigger than planned.</p>

*Why build another coding agent, and the rule that kept it small.*

## The problem

Coding agents look like magic from the outside. You describe a change, and a while
later the tests pass. Geoffrey Huntley's workshop on building one makes a blunt
claim: a coding agent is *an LLM in a loop with a few tools*. In his words, it's about
three hundred lines of code, with no framework and nothing clever. The model decides
what to do, and the program carries out the tool calls it asks for.

That claim was the reason to start. The quickest way to find out whether it holds is
to build one, and the quickest way to understand the agents we already used was to
see which parts of them are the loop and which parts are everything else.

There was a second, vaguer reason. The single agent in a terminal felt like the
wrong end state. The more interesting shape was a lead agent that hands work to
others: a first mate running a crew, each on a model that suits the task. Nobody
knew yet whether that shape was worth its cost, so it became the destination, not
the starting point.

## The first attempt

The project began in mid-October 2026 as a five-line README, under the name
*hey-ben*: "My own coding agent", and a link to the workshop. The first plan copied
the workshop's shape almost exactly. It would be written in Go, like the workshop,
so its code could be compared when stuck. It would use the vendor's SDK, sit in a
single package, and hold its whole state in four things: an API client, a way to read
a line from the terminal, a list of tools, and the conversation. The conversation is
the agent's only memory: every message, reply and tool result is appended to it and
sent again on every call.

Within a week the plan changed in two ways. First, the language moved to Rust. The
workshop became a reference for the shape, and the API would be called directly over
HTTP, since a few JSON types don't need an SDK. Second, the plan picked its
influences on purpose. One project showed the long-term shape of a lead coordinating
workers. Another showed a broad, polished harness, and a warning about how much
scope a broad harness invites. A third showed that a deliberately tiny loop can score
well on real benchmarks. The rule for all three was the same: take ideas, not
blueprints.

A review of that plan found the gap that mattered most. Safety and tests were treated
as later concerns, but both shape the architecture. An agent that can run shell
commands and edit files needs its approval boundary designed before those tools
exist, and a loop that can fail halfway through a reply needs tests that prove the
conversation survives. So the first milestone became the smallest one that could be
tested end to end: send the conversation, get a structured reply back, and update
the conversation, with no tools at all.

## What changed and why

Most of the code was written by coding agents, working from the plan and from
issues. That is fast, and it has a predictable failure: each change is reasonable on
its own, and the sum drifts. Within two weeks the plan had grown from about 160 lines
into a 300-line specification. Its guiding sentence had been rewritten to say the
workshop "shows a small implementation, not a line-count target." The code had
followed the plan: about 1,800 lines for a text-only chat with no tools yet, and
nearly two hundred lines, tests included, for a single environment variable.

None of it was wrong, and most of the safety work was real. But "small and nothing
clever" was the project's main design constraint, and it had been edited away by the
builder rather than decided by the owner. A monitoring agent noticed and asked for a
decision. The answer kept both halves. The original principle came back, but not as a
line count. The rule became: use the smallest implementation that meets the approved
behavior, the safety requirements and the tests. Never delete a tested safety
guarantee to save lines. A new abstraction, setting or piece of machinery needs a
concrete need now, not a guess about later. The plan shrank by a third the same day.

The lesson is about how a principle should be written. "About three hundred lines"
can't be checked against a single change, so a builder optimising each change on its
own will reason past it. "The smallest implementation that meets these three things"
can be checked, one change at a time.

The project got its real name a week later. Pip is a ginger cat: plump, indifferent
and set in his ways, so the backronym wrote itself: *Plump, Indifferent Programmer*.
Bare `pip` was impossible, because Python's package installer already owns the
command, its environment variables and its config folder on almost every machine. So
the agent became Mr. Pip, and the command `mrpip`.

## How it works now

The loop at the centre would still be familiar to anyone who read the workshop. A
message goes in, the model replies with text or tool calls, the tools run, their
results go back, and the loop repeats until the model has nothing left to ask for.
The rest of the code, nearly twenty thousand lines of Rust with its tests, is
everything around that loop: approvals, the terminal, memory, providers, and the
crew.

The destination arrived too. Mr. Pip leads and coordinates, and a crew of named
members does the reading, writing and checking, each in a context of its own. The
principles have been rewritten as the project grew, but the last one hasn't moved
since that early decision: stay small. Every chapter that follows adds one part, and
each part had to earn its place against that rule.
