# Memory and context

*Saved notes, skills and sessions, and keeping a long conversation within the model's limit.*

A model remembers nothing between requests. The program has to send it everything it needs, and
there's a limit to how much fits. That limit is called the context window. So there are two
problems here: what to keep for next time, and what to leave out now.

## Saving sessions

Every conversation is saved to a file as it happens, one event per line, so a crash loses almost
nothing. I can go back to any session and carry on. The files are also how I find out what Mr.
Pip really does, and several of the numbers in this book come from them.

They contain whatever he read, so only my user account can open them.

## Notes

I wanted to tell Mr. Pip something once and have him remember it. He didn't need a database for
that. He already reads the project's `AGENTS.md` when he starts, so a note is a dated line added
to that file. Notes about me go in a second file, which he reads in every project.

That second file was in his own settings folder at first. I use other coding agents too, and I
ended up moving a note by hand so they would see it. The file is now in a folder that they all
read.

The files he loads have a combined limit of 32 KB, and at first he would add a note past the
limit and report that he'd saved it. It was in the file, but it would never be loaded. He now
refuses and says why.

I also had to say what is worth saving. A [study of these instruction
files](https://arxiv.org/abs/2602.11988) found that they didn't generally help agents finish
tasks and raised the cost by more than 20%. So a note should only hold what the next session
can't find out from the code, the documentation or the git history.

## Skills

A note is a fact. A skill is a set of steps for one kind of task, such as how I like a review
done. Loading every skill in full would fill the context with steps for work I'm not doing, so
Mr. Pip only sees each skill's name and a short description. He loads the rest when a task calls
for it.

Skills use a [shared format](https://agentskills.io/specification) that other agents also read,
so I can write one once. His first version kept them in his own folder, and I moved them to the
shared one a day later.

## What fills the context

By December I had 51 saved sessions with tool calls in them, so I could measure what was taking
up the space. Tool results made up about 70% of everything sent to the model. The whole
conversation goes out with every request, so the average piece of tool output had been sent
about eight times.

Reading files was the largest part, at about half. Mr. Pip used to send a whole file even when
he needed a few lines, and he couldn't open a file over 64 KB at all. He now gets the first 16
KB, with a note saying where to continue, and can ask for specific lines.

Command output had a different problem. He kept only the start of a long output, but when tests
fail, the reason is usually at the end:

![How a long command output is shortened. The first version kept only the start, so the error at the end was lost. Now the first 4 KB and the last 12 KB go to the model, and the full output is saved in a file that the model can search.](images/long-output.svg)

## When the conversation gets too long

Even with smaller results, a long session fills the window in the end. Mr. Pip then asks the
model to summarize the conversation and carries on from the summary. At first I had to do this
myself with a command, and if I forgot, a request would fail because it was too long. Since
November 22 he does it when the window is 80% full, if he knows how big it is. He also does it
if the provider says a request is too long.

![How a long conversation is shortened. Before, it holds an earlier summary, many older messages and the last two exchanges, and it nearly fills the window. The older part is replaced by one new summary. The last two exchanges and the list of goals are kept word for word, and most of the window is free again.](images/compaction.svg)

A summary loses detail, so some things are protected. The last two exchanges stay word for word.
So does the list of goals. The summary has to list every file that was changed and every command
that changed something, because nothing else in the conversation records that. If the summary
fails, the conversation stays as it was.

## What I haven't built

I looked at letting him search old sessions. At the time I had 59 of them, but only 132 messages
in them were mine, and the rest was mostly tool output and records of each turn. There was too
little to search to be worth a new tool.

The notes are still a flat list, and all of them load in every session. Once there are a lot of
them, it'll be hard for him to find the right ones. The simplest option so far is one file for
each note, with links between them and a short index.
