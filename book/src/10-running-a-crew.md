# Running a crew

*How Mr. Pip keeps track of goals and hands the work to the crew.*

The first crew worked, but only one member at a time, and Mr. Pip couldn't ask any of them a
second question. This chapter covers what it took to run several agents on one job without
losing track of what I'd asked for.

## Working at the same time

In one session, Mr. Pip handed out eleven tasks at once. The program ran them one after the
other, which took 21 minutes. The slowest one took 9, so they could all have been done in about
that time.

Crew members who only read now work at the same time. Mittens still works alone, because two
agents that edit the same files can undo each other's changes. That makes it worth giving a task
to someone who only reads: ten of those eleven had gone to Mittens, although each task was only
to read one file. If several of them need an approval, the questions come one at a time and say
who is asking.

A crew member's conversation also used to be thrown away after the report. If Garfield found a
problem in Mittens' work, Mr. Pip had to explain the whole job to a new Mittens. Each run now
has a name, such as `mittens#1`, and Mr. Pip can send it another message.

## Keeping track of goals

A long job has several parts, and one can get lost while the crew works on another. Mr. Pip now
keeps a list of goals in my words, and only one is active at a time. It's always on the screen:

```text
Goals
  ✓ Find where tool lines are printed
  ● Quieter terminal output
      socks#1  Finding where tool lines are printed  38s
  ○ Update the docs
```

He doesn't ask me to confirm it. I can see the list, and if it's wrong I stop him and say so.
The list is kept outside the conversation, so it isn't lost when a long conversation is
summarized or when I press Esc.

Showing the list only helps if he understood me. If a request could mean different things, he
asks first, using an approach from Matt Pocock's [grilling
skill](https://github.com/mattpocock/skills/blob/main/skills/productivity/grilling/SKILL.md).
The questions are numbered and each has a suggested answer, so I can just say yes. He only asks
about decisions, since he can look up facts himself, and he stops after two rounds.

## Checking that a goal is done

Agents often say that something is finished when part of it is missing. The one who did the
work, or planned it, isn't the best one to judge. So another crew member, Stan, checks every
goal before it's marked done:

![How a goal gets done. You ask for something and Mr. Pip sets a goal. Socks looks things up, Mittens makes the change and Garfield reviews a complex change. Mr. Pip then sends the goal and the evidence to Stan. If Stan answers NOT DONE, the goal stays active and Mr. Pip carries on with what is missing. If he answers CONFIRMED, the goal is ticked off.](images/goal-flow.svg)

Garfield looks at one change. Stan looks at the whole goal, and asks whether I got what I asked
for. He can read files but can't run anything, so a test only counts if the evidence shows that
it ran and passed.

This rule is in the program as well as the prompt. If Mr. Pip marks a goal as done and Stan
hasn't confirmed that exact goal, the program refuses. Changing the wording of the goal means
asking Stan again.

## Changing direction

The crew can be busy for several minutes, and I may want to correct something before they're
done. Stopping everything would interrupt work that's still useful. I can now send Mr. Pip a
message while they work, and he reads it as soon as the current round of tools is finished. He
can then pass the change on to whoever it affects.

He still can't talk to me while the crew is working. For that, they'd have to work in the
background. I'd like to add that later, along with more than one Mittens at a time, each in a
separate copy of the project.

## Adding to the crew

The crew that comes with Mr. Pip has six members:

| Name | Job | Can change things? |
|---|---|---|
| Socks | Finds things in the code and on the web | No |
| Mittens | Runs commands and edits files | Yes |
| Garfield | Looks for problems in a plan or a change | No |
| Cheshire | Gives a second opinion on a hard choice | No |
| Stan | Checks that a goal is really done | No |
| Chester | Changes Mr. Pip's own settings | Yes, edits only |

Chester exists because the settings kept growing, and a model doesn't know them from its
training. The settings guide for the installed version is part of his prompt.

You can also add your own members with a name, a description and instructions. They can read or
have no tools at all, but they can't run commands or edit files. A project can include its own,
for example one that reviews its database changes, and everyone who works on it gets the same
one.

## What's left for me

I decide what to build, answer the questions and judge the result. The crew handles the code,
and I can look at any of it if I want to.
