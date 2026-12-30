# Working with coding agents on a coding agent

*What it was like to have coding agents write most of the code.*

I didn't type most of Mr. Pip's code. Of the 215 commits up to the first release, 178 list
Claude as a co-author. I decided what he should do, tried the results and settled the questions
that came up. This chapter is about what that took.

## Plans and decisions in one place

An agent starts each session knowing nothing about the last one. If a decision exists only in a
chat, the next agent won't know about it and may undo it.

So every piece of work has a GitHub issue. It holds the problem, the plan, and what I decided
and why. When the work is done, a comment says what was built and what was left out. An agent
can pick up an issue without me explaining it, and most of this book was written from them too.

## An agent that watches the others

In the first week I had one agent writing the code and a second one checking it. The second
looked at the new commits about every ten minutes, compared them with the plan and opened an
issue when something didn't match:

![How the watching agent worked. The builder agent pushes code. The watching agent compares it with the plan every ten minutes and opens an issue when something doesn't match. If it needs a decision, the issue comes to me. My answer goes on the issue, and the builder agent carries on from there.](images/build-monitor.svg)

It found real problems. The builder had rewritten the plan so that size no longer mattered. It
had added a whole second API format that wasn't in the plan. The approval prompt had a way to
hide a command. One change dropped a default that the issue had said to keep.

Not every finding was a mistake. I kept the second format because I needed it, and I was fine
with losing the default. But those were my decisions to make, and the second agent brought them
to me.

Agents also get my decisions wrong. In one issue the builder wrote that I had approved limiting
the tools to Anthropic's API. I hadn't, and it had to correct that. The next agent would have
read it as fact.

## Agents write too much

Left alone, agents add code. One early change used about 190 lines to read a single setting.
Each piece looks reasonable, with checks for cases that might happen some day, so it's easy to
accept one at a time.

Two things helped. One was the rule from the [first chapter](01-concept.md) about building the
smallest version that works. The other was a clean-up on November 7, with no new features. The
largest file had reached about 1,600 lines and was split up. All 157 tests passed without
changes, which is how I knew that nothing had broken.

## Tests they can run themselves

Mr. Pip has about 300 automated tests. They use a fake server, so an agent can run them as often
as it likes without a key or a bill. GitHub runs them again after every push, along with checks
on formatting and common mistakes.

Some tests are there because agents forget things. When they added a command, they didn't always
add it to the help text and the documentation. A test now fails if a command is missing from
either, and it found two on the day it was written.

## Making the code easy to find your way around

In November I had ten sessions reviewed to see where the agents lost time:

- Five of the ten searched through the terminal code to find the right place to edit. One read a
  whole 67 KB file.
- Six of them downloaded the same issue twice, because the first command cut it short.
- Five wrote their own throwaway program to test the terminal, and some of those had to be
  debugged first.

None of this showed in the finished code. The fixes were small. The project got a short file of
instructions for agents, a map that says which function to start from for each kind of change,
the right command to read an issue, and one terminal test that everyone can reuse.

## Several agents in one folder

I commit straight to the main branch, without pull requests, and often have more than one agent
working in the same folder. On November 15 one of them committed everything it found there,
including another agent's half-finished changes, and those had to be taken out again.

The rule since then is that an agent names each file it commits. It's one line in the
instructions, and it's still only a rule. Nothing stops an agent from breaking it.
