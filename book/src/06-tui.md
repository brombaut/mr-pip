# The TUI

*How the terminal interface went from logging every tool call to showing only the main steps.*

A TUI is a program with an interface drawn in the terminal. For the first week Mr. Pip barely
had one. You typed a line, he printed one back, and every tool call added two more lines.

## Keeping the terminal's own features

A terminal program can take over the whole screen, like a text editor does. That gives you full
control of the layout, but you lose what the terminal does for you. You can't scroll back
through the conversation, search it or copy from it in the usual way.

I wanted to keep all of that, so Mr. Pip prints the conversation as normal text and only redraws
a small area at the bottom. That area holds the input box, a status bar and a spinner while he
works. When something is finished it's printed above and never touched again.

I looked at other agents for the style. I like how Claude Code looks best, then Codex. OpenCode
is too busy for me. There are no boxes around messages, because they break when a line wraps,
and the borders end up in anything you copy.

## Making approvals stand out

An approval is the one moment when I have to read carefully, and at first it looked like
everything else. The command appeared twice, once as a log line and once in the approval, with a
full-width divider in between. After a few commands it was hard to tell which result belonged to
which.

Each action is now shown once. If it needs approval, the approval takes the place of the log
line. Its heading and question are gold, and nothing else in the interface uses that color. The
rest of the tool output is dim.

## Showing less

Even tidied up, the screen listed every file read and every search. That got worse when the crew
arrived, because several agents could work at once and their lines were mixed together. Most of
it was no use to me while he was working.

So in December I changed what the screen is for. It now shows what Mr. Pip is trying to get done
and who is working on it:

![The same work on screen before and after the change. Before, every tool call and its result took a line each, and the lines from different crew members were mixed together. After, the screen shows the goals, one line for each crew member with its task and time, and one line that sums up the finished work.](images/quieter-screen.svg)

When he finishes, the calls are summed up in one line, such as `read 6 files, ran 3 commands`.
Approvals and failures are always shown in full. Ctrl-O shows every call when I want to see
them.

If you send his output to a file or another program, none of this applies. You get plain lines
with every call, so scripts that read them don't break when the screen changes.

## Typing while he works

At first you could type your next message while he worked, but you couldn't send it until he was
done. There are now three things you can do:

| You want to | What you do | What happens |
|---|---|---|
| Ask for the next thing | Press Enter | The message waits, and goes when he finishes |
| Correct him without stopping | Press Ctrl+Enter | He gets the message after the tools that are running now |
| Stop him | Press Esc | He stops, and what you typed stays in the input box |

A waiting message used to be printed once and then scroll away, so I couldn't tell whether he
still had it. It now stays above the input box until it's sent.

I also considered a way to ask a side question while he works on something else. That would mean
two conversations at once, with two sets of approvals and edits that could collide. It was too
much for this version, so I left it out.

## What the status bar counts

A model can only take in so much text at once, so I want to see how much room is left. The
status bar used to mix that up with something else. Next to the share of the limit in use, it
showed every token the session had used, the crew's included. That total jumped each time a crew
member worked, while the room Mr. Pip had left barely changed.

It now shows the size of Mr. Pip's own conversation, which is what he can run out of. The crew's
tokens have their own number.

I also tried splitting the cost into input and output, and took it out the next day. Providers
report one total at most, so the split could only be an estimate from prices I'd typed in
myself.
