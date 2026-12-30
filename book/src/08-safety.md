# Safety under autonomy

*Running without approvals, and the few things that still always ask.*

Asking about every command is safe, but it means I have to sit there. A job with thirty commands
needs thirty answers, and it's easy to stop reading them. I wanted to be able to start something
and leave it.

## Approving everything

The first flag, on November 10, only stopped him asking about web pages. The next day I asked
for one that approved everything for a single run, and it's called `--purr`.

I split it in two the same day, because approving everything covers both `cargo test` and `rm
-rf ~`. Now `--purr` still asks about commands that look destructive, and `--dangerously-purr`
asks about almost nothing.

You have to type the flag every time you start him. It can't be set in a settings file, and
resuming a session doesn't bring it back. That way it's always a choice for this run, made by
the person starting it.

## Deciding what looks destructive

Searching a command for `rm -rf` isn't enough. `echo 'rm -rf x'` only prints some text, while
`sudo bash -c "rm -r x"` deletes a folder without containing that exact phrase. So the check
reads a command the way a shell would, splits it into the programs it runs and looks at each of
those:

![How --purr checks a command. The command is split into the programs it would run, looking inside sudo, bash -c and similar wrappers. If a program matches the list of destructive commands, Mr. Pip asks. If the command can't be worked out, he asks. Otherwise it runs. Three examples: echo with rm -rf in quotes runs, sudo bash -c with rm -r asks, and a program name taken from a variable asks.](images/purr-guard.svg)

The list covers deleting folders, formatting disks, throwing away git changes, force pushing,
changing permissions across the system and shutting down. If the check can't work out what a
command would do, Mr. Pip asks.

That last rule sometimes gets in the way. A harmless line that put a path in a variable was
flagged because the check took it for a program name. That case is fixed, and the rule is still
there.

It's still a short list and not a sandbox. It can't see inside a script or a build, and it
doesn't check edits. For something I really don't trust, the right place to run it is a
container.

## What always asks

A few things ask even with `--dangerously-purr`:

- **Commands that can't be undone.** These are deleting the whole disk or my home folder,
  formatting a disk, writing directly to one, and force pushing to the main branch.
- **The same call three times in a row.** An agent that repeats itself is usually stuck, and
  with nobody watching it could go on for a long time.

The full picture looks like this:

| Action | No flag | `--purr` | `--dangerously-purr` |
|---|---|---|---|
| Ordinary command, edit or web page | Asks | Runs | Runs |
| Command that looks destructive or can't be worked out | Asks | Asks | Runs |
| Deleting the disk or home folder, formatting, force pushing to main | Asks | Asks | Asks |
| Reading a file in my home folder that may hold passwords or keys | Asks | Asks | Runs |
| The same call a third time in a row | Asks | Asks | Asks |

## A stricter limit that made things worse

For a while the file tools only worked inside the project folder. It sounded safe. But if I
asked for a change to a file elsewhere in my home folder, Mr. Pip did it with a shell command,
because commands were never limited to the project. I lost the display of what was changing, and
the checks that come with an edit.

The file tools now reach my whole home folder, and by default he asks first for anything outside
the project. Places that usually hold passwords and keys, such as `~/.ssh`, ask under `--purr`
too.

His own settings file has my API key in it. When the model reads that file or finds it in a
search, the key is replaced with `[api key hidden]`, and he refuses any edit that would write
that text back over the real key. A shell command can still print the file, so this prevents
accidents and wouldn't stop an attack.

## Asking less

I went the other way when a question wasn't protecting anything. Saving a note used to ask, even
under `--purr`, but an ordinary edit could already change the same file without asking. The
question about reading his own settings stayed for five days after the key was hidden, and in
one session it was the only thing he asked me. Neither of them asks now.

The saved sessions show how much `--purr` does. In the 59 I had in November, it approved 322
commands, 13 edits and 5 web pages without asking. In the same files I answered four questions
myself: I approved three commands and turned down one note. The oldest sessions aren't in these
numbers, because they didn't record who had answered.

## What I'd still like

The check only knows the commands on its list. One idea is to have a second model look at each
request and only pass on the ones it's unsure about. Another is to run commands in a real
sandbox, so that a mistake can't reach the rest of the machine. I haven't built either yet.
