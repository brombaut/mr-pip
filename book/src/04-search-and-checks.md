# Search, diagnostics and the first release checks

*Searching code and the web, and the checks I ran before the first release.*

By November 1 Mr. Pip could read files, run commands and make edits. He still needed a way to
find things, and I needed a way to see what he was doing when something went wrong.

## Searching code

The code search tool runs [ripgrep](https://github.com/BurntSushi/ripgrep), a fast search
program that many developers already have. The model gives it a pattern, and can limit the
search to a folder or a type of file. It gets back the matching lines with their file names and
line numbers.

The model could have run ripgrep as a shell command. But a shell command needs my approval, and
a search doesn't change anything. With its own tool, a search runs without asking. The tool
starts ripgrep directly, with no shell in between, so nothing in the pattern can turn into
another command.

Two details matter to the model. Finding nothing counts as a success with zero matches, so the
model can tell it apart from a search that broke. Long lines are cut at 500 characters, because
one match in a minified file could otherwise return the whole file.

## Searching the web

Without web access, the model answers questions about current versions and documentation from
memory, and its memory can be out of date. Some providers will run a web search for the model.
You add their search tool to the request and they do the rest, so I tried that first.

It didn't work with the provider I use. The request succeeded, but the search tool was dropped
along the way and nothing said so. The model never searched. It answered from memory, and the
answer looked like any other.

![Two ways to search the web. With the provider's search, the program sends the question and asks for a search tool. My provider drops the tool, and the model answers from memory with no error. With Mr. Pip's own search, the model asks the program to search, the program calls a search service, and the results go back to the model.](images/web-search.svg)

So Mr. Pip does it himself. He got a tool to open a web page on November 8 and one to search a
week later. They're ordinary tools, so they work with any model from any provider, and I can see
every call.

The search uses [Exa](https://exa.ai)'s public endpoint, which doesn't need a key. The first
service I looked at did need one. That would have meant one more account for anyone who installs
Mr. Pip, and I couldn't ship my own key because people could extract it. The free endpoint
limits how much you can use it and could close one day. Web search is off until you turn it on,
and the queries go to Exa when you do.

## Seeing what happened

The normal screen hides things on purpose. It shows that a file was read and how big it was, but
not what was in it. That isn't enough when a tool misbehaves.

Starting Mr. Pip with `--verbose` prints everything: how long the conversation is, how many
tokens each reply used, and the exact input and output of every tool call. This goes to a
separate output stream from the replies, so you can save it to a file without mixing the two.

Showing everything made it more likely that my API key would end up on the screen. The key was
in an environment variable, and any command Mr. Pip ran could read it and print it. He now
removes the key from the environment before he runs a command or a search.

## Checking the first complete version

By November 4 Mr. Pip had all the tools in my first plan. Two checks that week found different
kinds of problems.

The automatic tests run on GitHub's machines after every push. Four of the search tests failed
there and passed on mine, because I had ripgrep installed and GitHub's machine didn't. Skipping
those tests would have turned the build green, but then nothing would have tested the search. I
had ripgrep installed on the test machine instead, and added a test for the message you get when
it's missing.

The other tests used a fake server in place of a model. So the last check used the real program
and a real model, in a throwaway project:

1. Read a file.
2. Run `git status`, after an approval.
3. Edit a file, after an approval, and check the change on disk.
4. Search the code.
5. Exit cleanly.

It passed. One thing was still untested. Mr. Pip could also talk to Anthropic's API, but I had
no key for it, and my provider didn't offer that format at the time. I wrote it down as a known
gap instead of holding up the rest.
