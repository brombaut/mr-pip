# Tools and approvals

*The tools the agent can use, and which ones ask for approval first.*

A model can't open a file or run a command itself. It has to ask the program to do it, and the
program can refuse. Mr. Pip reads files in the project without asking me. Before he runs a
command or changes a file, he shows me exactly what he's about to do and waits for a yes.

## How a tool call works

A tool is a function in the program. The model sees its name, its description and the inputs it
takes. To use one, the model replies with the name and the inputs:

```text
read_file {"path": "src/main.rs"}
```

![How a tool call is handled. The model asks for a tool and the program checks the request. If the request has a mistake, the tool doesn't run. If the tool doesn't need approval, it runs. If it does, you see the exact action: y runs it, and anything else means it doesn't run. In every case the result goes back to the model.](images/tool-call.svg)

The model gets a result even when nothing ran. If the file doesn't exist, or I say no, the
result tells it that, and it can try something else.

## Reading files

The first two tools, on October 30, could only read a file and list a folder. They can't change
anything, so they run without asking. They only worked inside the folder I
started Mr. Pip in, and refused any path that led out of it, even through a symbolic link.

Two problems came up on the first day:

- **Listing a project failed.** The tool gave up after 4,096 entries. Mr. Pip's own project had 46
  files, but its build folder had more than 20,000. He now lists a folder like that by name and
  only looks inside if the model asks for it.
- **I couldn't see what was being read.** Whatever a tool reads goes to the model's
  provider, and nothing on the screen told me what that was. I can now see each call, with its
  inputs and whether it worked. Mr. Pip hides anything there that looks like a password or a key,
  but he can miss some.

## Running commands and editing files

Two days later Mr. Pip could run shell commands and edit files. A command starts in the project
folder, but nothing keeps it there. It can change any file I can change, and it can use the
network. My approval is the only thing that stops a bad one, so by default he asks about every
command.

An edit names the file, the text to replace and the new text:

```text
{
  "path": "src/greet.rs",
  "old_str": "Hello",
  "new_str": "Good morning"
}
```

The old text has to appear in the file exactly once. If it's missing or appears twice, the edit
fails and the model has to try again with the right text or more of it. Mr. Pip checks this
before he asks me, so I only see edits that will work. He checks the file again after I say yes.
If it changed while I was deciding, he writes nothing.

## What the approval prompt has to show

Approving a command only helps if I can see all of it. The first prompt printed the command as it
was, and another agent that reviewed the code found a way to hide part of it. A file that the
model reads can contain instructions, and the model might follow them. It could then ask to run a
harmful command, followed by 200 blank lines and a harmless one:

![The same command in the first approval prompt and in the current one. The command deletes a folder, then has 200 blank lines, then ls. In the first prompt only ls and the question are visible, because the start has scrolled off the screen. In the current prompt every blank line has a mark at the start and the question says the request is 202 lines long.](images/hidden-command.svg)

The prompt now marks every line and says how long the request is. It also puts a visible symbol
in place of invisible characters and ones that reverse the order of the text.

Mr. Pip is strict about the answer too:

- Only `y` or `yes` counts as approval.
- He throws away anything I typed before the prompt appeared, so I can't approve a command by
  accident.
- If he can't get an answer, for example because the input has closed, he takes it as a no.

For an edit, the first prompt showed all of the old text and then all of the new text. It now
shows which lines are added and removed, which is easier to check.

## What asks now

| Action | Asks first? |
|---|---|
| Read, list or search files in the project | No |
| Read, list or search files elsewhere in my home folder | Yes, except his own notes and settings |
| Run a command | Yes |
| Edit or create a file | Yes, except his own notes and settings |
| Open a web page | Yes |
| Search the web, if that's turned on | No |
| Save a note | No |

Opening a web page doesn't change anything, but the address can carry data out. Instructions
hidden in a page could get the model to open a link with the contents of one of my files in it.
A search is less of a risk because it only goes to the search service.

He used to ask about notes too, until I got tired of approving them. He still asks before he
changes the API key in his settings, or the server it's sent to.

These are the defaults. I can also start Mr. Pip so that he asks about very little, and
[Safety under autonomy](08-safety.md) covers what protects me then.
