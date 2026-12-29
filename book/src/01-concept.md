# Concept

*Why I built my own coding agent, and how it started.*

## Why I built it

I thought building a coding agent would be a cool project. I also wanted one that was
built for me, that I could change, update and mold into what I like.

Building your own coding agent is doable, and you get one that fits how you work. For
example, when I got tired of approving every edit mine made to its own notes, I had that
changed. I committed the first code on October 29, 2026. By November 1 the agent could
read, list, search and edit files and run shell commands, and I made the first public
release on December 8. Coding agents wrote most of the code, and I decided what it should
do.

I started from Geoffrey Huntley's free workshop,
[how to build a coding agent](https://ghuntley.com/agent/). He describes a coding agent as
"300 lines of code running in a loop with LLM tokens". The loop works like this:

![The agent loop. You send the program a message. The program sends the whole conversation to the model. The model sends back an answer or asks for a tool. If it asks for a tool, the program runs it and sends the conversation to the model again with the result. If it answers, the program shows you the answer.](images/agent-loop.svg)

He was right that the loop is small. Most of the work went into the code around it, which is the
part you can shape to suit yourself.

I wanted more than a single agent. Early on I found
[Firstmate](https://github.com/kunchenguid/firstmate), where a lead agent hands work to
other agents, and that was closer to what I had in mind. It was too advanced to start
with, so I put it off until a single agent worked.

## The first plan

My first plan followed the workshop closely. I would write the agent in Go with
Anthropic's SDK, and its only memory would be the conversation, sent again in full on
every call.

Within a week I switched to Rust. It seemed like a good language to try, and I had read
that agents use it very well. It has good typing and clear contracts between pieces of
code, and its level of verbosity and abstraction seemed right for agents. Go is a bit
simplistic, and I felt like agents might get bogged down in how verbose some things are.
I dropped the SDK too, because the agent could call the API directly over HTTP.

Then a review of the plan found a gap. I had put off permission prompts and tests until
later, even though the agent would be able to run shell commands and edit files. Both
affect how you build the loop, so the first milestone became a tested chat with no tools.

## What changed and why

### The size rule

My plan said that a coding agent is about 300 lines of code, with no framework and nothing
clever. The agents writing the code kept adding to it, and by the end of October they had
1,800 lines that could only chat. They had also rewritten the plan to say that size wasn't
a target.

Another agent, which was watching the build, pointed this out, and the principle went back
in as a rule: use the smallest implementation that meets the approved behavior, the safety
requirements and the tests. That's easier to use than a line count, because you can check
each change against it.

### The name

The project was called *hey-ben* until November, when I renamed it after my cat, Pip, who
does what he wants, doesn't care and is a bit fat. It stands for "Plump, Indifferent
Programmer". Python's package installer is already called `pip`, so the agent became
Mr. Pip, and you run him with `mrpip`.

## How it works now

The loop is still the one from the workshop, but the whole program is now close to 20,000
lines of Rust, including tests. Most of that code is in the parts around the loop:

![The parts of Mr. Pip. You talk to the terminal interface, which passes messages to Mr. Pip, the lead agent. He runs the loop, keeps track of your goals and uses memory: notes, skills and saved sessions. He hands work to six crew members, who each have their own conversation and send reports back. The crew uses tools to read and search files, run commands, edit and fetch web pages. Tools that need approval ask you through the terminal. Mr. Pip and each crew member can use a different model.](images/architecture.svg)

Mr. Pip is now the lead agent I wanted. He keeps track of your goals and hands the work to
a crew of other agents.
