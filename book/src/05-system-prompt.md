# The system prompt

*What I learned from how other coding agents prompt their models.*

The system prompt is the text the program sends ahead of the conversation with every request. It
tells the model what it is, how to behave and what it's working on. For the first ten days Mr.
Pip didn't have one. The model saw only the conversation and a description of each tool.

## What other agents do

Before writing one, I had the prompts of other coding agents compared: Codex CLI, OpenCode,
Aider, Goose and Claude Code. Their lengths were very different. OpenCode's was about 110 words,
Codex's was about 1,000, and Claude Code's ran to thousands.

They had a lot in common, though. Most of them say in one line what the agent is, ask for short
replies that start with the result, and tell the model to read code before changing it. They
name the destructive commands to avoid. Then they add facts about the current session, such as
the folder, the operating system and the date.

Mr. Pip's first prompt, on November 8, followed that pattern in about 240 words.

## Facts the model can't guess

Most of what I've added since then is facts about where the model is running. It can't work
these out from its training, and getting them wrong wastes a step:

- **The state of the project.** He gets the current branch, the uncommitted changes and the last
  five commits when he starts. Otherwise the model has to run `git status`, which needs my
  approval.
- **How commands run.** A command can't ask for input and is stopped after five minutes. Without
  knowing that, the model might open an editor or start a server and wait.
- **What will ask me.** The prompt says which actions need approval in this session, so the
  model knows whether anyone will see a command before it runs.
- **Which programs are installed.** Mr. Pip looks for about 80 common command-line programs and
  lists the ones he finds. None of the prompts I compared did this. It was a guess at what would
  help, and I haven't measured it.

He also reads the project's `AGENTS.md`, a file where people write instructions for coding
agents. Many projects already have one, so he can follow a project's rules without any setup.

![What goes in the system prompt. The first part is the same in every session: who Mr. Pip is, how to write replies and how to use the tools. The second part is read once when a session starts: the folder, date and system, the git state, the project's instructions and the list of skills. Both parts go to the model with the conversation on every request.](images/prompt-parts.svg)

The parts that never change come first. Many providers can reuse their work on the start of a
request if it's identical to the last one, and charge less for it. A date at the top would spoil
that for everything after it.

## Keeping it short

A prompt is easy to add to. Each time the model does something wrong, one more rule looks like
the fix. So on November 12 I set a limit of 500 words, and a test failed if the prompt went over
it.

The limit lasted two days. The prompt was already at exactly 500 words, so any new line would
have broken the test, however useful it was. What stayed is the rule for choosing lines: prefer
facts the model can't work out itself, and the writing style I want.

I also have six fixed requests for trying out the prompt by hand, such as a one-line question, a
small edit and a failing test. The first time they were run, all six answers were fine. But to
answer one question, the model had read four whole files, about 130 KB of text. I wouldn't have
found that by rereading the prompt.

## Instructions that compete

The prompt grew again once Mr. Pip had a crew to direct. In December I read a paper on [extra
load in prompts](https://arxiv.org/abs/2611.33197), which measured what makes instructions
harder for a model to follow. Similar instructions that compete with each other hurt, and so did
extra tasks bundled into the main one, steps given out of order and missing information.

I had the prompts checked against that list, and three of the four were there. One line asked
for a single question at the end of a reply, and another asked for a numbered list of questions.
The rule about when to look something up himself was written three different ways. One crew
member was asked to do part of another's job. Those are fixed, and the rules for the crew are
now in the order Mr. Pip needs them.

The paper tested small open models, so I don't know how much this helped with the larger ones I
use.

## Where it is now

The part about the tools and the crew is now about 1,600 words. That's more than three times my
old limit. Most of it explains when to hand work to the crew and how to describe it.

I don't know if all of it is needed. A [recent article on agent
harnesses](https://claude.dev/blog/unhobbling-agent-harnesses/) argues that rules written for
older models can hold newer ones back and cost tokens for nothing. I haven't gone through Mr.
Pip's prompt with that in mind yet.
