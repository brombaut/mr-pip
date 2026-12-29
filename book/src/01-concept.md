# Concept

<p class="epigraph">You wanted three hundred lines. I wanted a nap. We both got bigger than planned.</p>

*Building your own coding agent is doable, and you get one that fits how you work.*

## The problem

I thought building a coding agent would be a cool project. I also wanted one that was
built for me personally, that I could change, update and mold into what I want from an
agent harness, which is the program around the model.

Building your own coding agent is doable, and you get one that fits how you work. I
committed the first code for mine on October 29, 2026. By November 1 it could read, list,
search and edit files and run shell commands. The first public release was on December 8.
Coding agents wrote most of the code, and I decided what it should do.

I started from Geoffrey Huntley's free workshop,
[how to build a coding agent](https://ghuntley.com/agent/). He describes a coding agent as "300
lines of code running in a loop with LLM tokens", and says the model does the heavy
lifting. The program sends the conversation to the model, runs whatever tools the model
asks for, and sends the results back.

The loop did turn out to be small. Most of the work has gone into the code around it, and
that is also the part you can shape to suit yourself.

For me, that meant more than a single agent. A few days in, I found
[Firstmate](https://github.com/kunchenguid/firstmate), where a lead agent hands work to
other agents. I wrote in the README that it was "closer to what I'd actually like this
harness to look like than a single agent". I also wanted the lead to choose a model to
suit each task. That was too advanced to start with, so I put it off until a single agent
worked.

## The first attempt

The first commit, in October 2026, was a five-line README for a project called
*hey-ben*. It said "My own coding agent" and linked to the workshop.

The first plan followed the workshop closely. The agent would be written in Go, use
Anthropic's SDK, and keep all of its state in four things:

- a client for the model's API
- a function that reads a line from the terminal
- a list of tools
- the conversation, which was the agent's only memory and would be sent again in full on
  every call

Within a week I had changed the language to Rust. It seemed like a good language to try,
and I had read that agents use it very well. Its types and coding contracts seemed to be
at a good level for agents, and so did its verbosity and abstraction. Go is a bit
simplistic by comparison, and I felt that agents might get bogged down in how verbose some
things are in it. The workshop's Go code was still useful as a reference for the overall
shape.

I dropped the SDK at the same time, so the agent would call the API directly over HTTP.

I also added two more projects to learn from.
[pi](https://github.com/earendil-works/pi) has a terminal interface and a single API for
many model providers. The plan warned that copying that breadth too early would make the
project grow too fast. [mini-swe-agent](https://github.com/SWE-agent/mini-swe-agent) gets
good benchmark results from a very small loop.

A review of the plan then found a gap. The plan listed permission prompts as something to
add later, even though the agent would be able to run shell commands and edit files.
Testing had been left for later too. Both affect how the loop is built, so the review
recommended settling them before adding the more powerful tools. It also suggested a
smaller first milestone, which was to send the conversation, get a structured reply and
update the conversation, with tests and no tools.

## What changed and why

### The size rule

The original plan said that a coding agent is about 300 lines of code, with no framework
and nothing clever. The coding agents worked from that plan and a list of issues. Their
code grew easily, because each addition looked reasonable when considered alone.

In three days at the end of October, the plan grew from 166 lines to 288. One of those
edits replaced the sentence about 300 lines with "The workshop shows a small
implementation, not a line-count target." The code had grown as well. It was about 1,800
lines, and all it could do was chat, because it had no tools yet. A single setting for
the maximum length of a reply had taken about 190 lines, most of them tests.

A second agent was monitoring the build, and it reported the change. Most of the added
safety detail was legitimate, it said, but the agent doing the building had changed the
project's main design constraint without asking me. It gave me two options: accept the
new wording, or restore the principle and trim the plan.

I had already delegated decisions like this one to the agent running the session, and it
chose to restore the principle. The plan had reached 328 lines by then, and the agent cut
it to 194. It also reworded the principle as a rule:

- Use the smallest implementation that meets the approved behavior, the safety
  requirements and the tests.
- Don't remove a tested safety guarantee to save lines.
- Add an abstraction, a setting or a dependency only when the current work needs it.

The new wording is easier to apply. "About 300 lines" describes the whole program, so it
says nothing about whether one more setting belongs in it. The new rule can be applied to
that setting directly, by asking what needs it now.

### The name

In November I renamed the project after my cat, Pip, who does what he wants, doesn't care
and is a bit fat. The name also stands for "Plump, Indifferent Programmer".

I couldn't use `pip` as the command, because Python's package installer already has that
name on almost every machine. It also reads environment variables that start with `PIP_`,
so the two programs could have picked up each other's settings. The agent became Mr. Pip,
and the command is `mrpip`.

## How it works now

The loop is still the one from the workshop:

1. You send a message.
2. The model replies with text, or asks for one or more tools.
3. Mr. Pip runs the tools and sends the results back to the model.
4. Steps 2 and 3 repeat until the model replies without asking for a tool.

The whole program is now close to 20,000 lines of Rust, including tests. The rest of it
handles approvals, the terminal interface, memory, model providers and the crew. The size
rule never set a limit on the total. It is applied to each change, and it is still one of
the project's written principles.

Mr. Pip also became the lead agent I had wanted. He keeps track of your goals and hands
the work to a crew of other agents. Each one has its own conversation, and each can run
on a different model.

Changing him to suit me is still a normal part of using him. A few days after the first
release, I was tired of approving every edit he made to his own notes and settings. I
asked for that to stop, and now he makes those edits without asking. He still asks before
a change to the API address or key settings, because a bad edit there could send my key to
someone else's server.
