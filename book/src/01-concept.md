# Concept

<p class="epigraph">You wanted three hundred lines. I wanted a nap. We both got bigger than planned.</p>

*Why I built my own coding agent, and how it started.*

## The problem

I thought building a coding agent would be a cool project. I also wanted one that was
built for me. An agent harness is the program around the model, and I wanted one I could
change, update and mold into what I like.

Building your own coding agent is doable, and you get one that fits how you work. I
committed the first code for mine on October 29, 2026. By November 1 it could read, list,
search and edit files and run shell commands, and I made the first public release on
December 8. Coding agents wrote most of the code, and I decided what it should do.

I started from Geoffrey Huntley's free workshop,
[how to build a coding agent](https://ghuntley.com/agent/). He describes a coding agent as
"300 lines of code running in a loop with LLM tokens", and says the model does the heavy
lifting. The program sends the conversation to the model, runs whatever tools the model
asks for, and sends the results back.

He was right that the loop is small. Most of the work went into the code around it, which
is the part you can shape to suit yourself.

I wanted more than a single agent. Within a week of starting the project I found [Firstmate](https://github.com/kunchenguid/firstmate), where a lead agent
hands work to other agents. I wrote in my README that it was "closer to what I'd actually
like this harness to look like than a single agent". I wanted the lead to pick a model for
each task, too. All of that was too advanced to start with, so I put it off until a single
agent worked.

## The first attempt

The first commit was a five-line README, in mid-October, for a project called *hey-ben*.
It said "My own coding agent" and linked to the workshop.

My first plan followed the workshop closely. I would write the agent in Go with
Anthropic's SDK, and it would keep all of its state in four things:

- a client for the model's API
- a function that reads a line from the terminal
- a list of tools
- the conversation, which was the agent's only memory, so the agent would send all of it
  again on every call

Within a week I switched to Rust. It seemed like a good language to try, and I had read
that agents use it very well. It has good typing and clear contracts between pieces of
code, and its level of verbosity and abstraction seemed right for agents. Go is a bit
simplistic, and I felt like agents might get bogged down in how verbose some things are.
I kept the workshop's Go code as a reference for the overall shape. I dropped the SDK at
the same time, because the agent could call the API directly over HTTP.

Two more projects went into the plan as references.
[pi](https://github.com/earendil-works/pi) has a terminal interface and a single API for
many model providers. That's a lot to copy, and my notes warned that trying to would make
the project grow too fast. [mini-swe-agent](https://github.com/SWE-agent/mini-swe-agent) gets good
benchmark results from a very small loop.

Then a review of the plan found a gap. I had put off permission prompts and tests until
later, even though the agent would be able to run shell commands and edit files. Both
affect how you build the loop, so the review said to settle them before adding those
tools. It suggested a smaller first milestone. The agent would send the conversation, get
a structured reply and update the conversation, with tests but no tools.

## What changed and why

### The size rule

My plan said that a coding agent is about 300 lines of code, with no framework and nothing
clever. The agents writing the code worked from that plan and a list of issues, and they
kept adding to both the plan and the code. Each addition looked reasonable by itself.

In three days at the end of October, the plan grew from 166 lines to 288. One edit
replaced the sentence about 300 lines with "The workshop shows a small implementation, not
a line-count target." By then the code was about 1,800 lines, and all it could do was
chat. One setting, for the maximum length of a reply, took about 190 lines, most of them
tests.

I had another agent watching the build, and it noticed. It said most of the new safety
detail was legitimate. But the agents had changed the project's main design constraint
without asking me. I could accept the new wording, or restore the principle and trim the
plan.

I didn't make that choice myself. I had told the agents to make decisions and keep
working, and one of them restored the principle. It cut the plan, which had reached 328
lines, down to 194, and turned the principle into a rule:

- Use the smallest implementation that meets the approved behavior, the safety
  requirements and the tests.
- Don't remove a tested safety guarantee to save lines.
- Add an abstraction, a setting or a dependency only when the current work needs it.

The rule is easier to use than the number was. "About 300 lines" describes the whole
program, so it can't tell you whether to add one more setting. With the rule, you ask what
needs that setting now.

### The name

In November I renamed the project after my cat, Pip, who does what he wants, doesn't care
and is a bit fat. It stands for "Plump, Indifferent Programmer".

I couldn't use `pip` as the command, because Python's package installer has that name on
almost every machine. Python's `pip` reads environment variables that start with `PIP_`,
so the two programs could have picked up each other's settings. The agent became Mr. Pip,
and you run him with `mrpip`.

## How it works now

The loop is still the one from the workshop:

1. You send a message.
2. The model replies with text, or asks for one or more tools.
3. Mr. Pip runs the tools and sends the results back to the model.
4. Steps 2 and 3 repeat until the model replies without asking for a tool.

The whole program is now close to 20,000 lines of Rust, including tests. The code outside
the loop handles approvals, the terminal interface, memory, model providers and the crew.
The size rule doesn't limit that total, because it applies to one change at a time.

Mr. Pip is now the lead agent I wanted. He keeps track of your goals and hands the work to
a crew of other agents. Each one has its own conversation, and each can run on a different
model.

I still change him when something doesn't suit me. A few days after the first release, I
was tired of approving every edit he made to his own notes and settings. I asked for that
to stop, and now he makes those edits without asking. He does ask before he changes the
API address or key settings, because a bad edit there could send my key to someone else's
server.
