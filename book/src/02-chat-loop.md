# The API client and the chat loop

*Calling the model's API, streaming its replies, and cancelling one partway through.*

The chat loop itself is short. The harder part is making sure that a failed or cancelled reply
can't break the conversation.

## The first loop

The model doesn't remember earlier messages, so the program keeps the conversation as a list
and sends the whole list with every request. The loop reads a message, sends it with the
list, prints the reply and saves both.

The first version did only that, with no tools and no streaming, and the file with the loop in
it was 82 lines. Its tests ran against a fake server on my own machine, so they didn't need
an API key or cost anything.

I didn't have an Anthropic key, so the client I'd planned around had only ever talked to that
fake server. The first real chat went through OpenCode, another coding agent I already had
set up. Its endpoint used OpenAI's Responses format, so I needed a second client on the
first day. The loop didn't have to change, because it only asks a client for a reply and
doesn't know which API is behind it.

## When a request fails

The simplest way to write the loop is to add your message to the conversation and then send
it. But if the request fails, that message stays in the list with no answer, and it gets sent
again along with whatever you type next. Mr. Pip works on a copy instead:

![How a message is saved. The program copies the conversation and adds your message to the copy, then sends the copy to the model. If a reply arrives, it is added and the copy becomes the conversation. If the request fails, the copy is thrown away and the conversation is unchanged.](images/staged-copy.svg)

In code, with the details left out, it looks like this:

```rust
let mut pending = conversation.clone();
pending.push(user_message);

let reply = client.send(&pending).await?;

pending.push(reply);
conversation = pending;
```

If the request fails, the `?` returns the error before the last line runs, so the real
conversation hasn't changed.

This matters more once the model can use tools. The API rejects a conversation that has a tool
call without a result, so saving half a round of tool calls would make every later request
fail. Mr. Pip saves the round only when every call has a result.

## Showing the reply as it arrives

At first a reply appeared only when it was finished, so a long answer meant watching a
spinner. Streaming fixed that on November 11, but the streamed text is only for display. Mr.
Pip saves the reply, and runs any tools it asks for, only when all of it has arrived. If the
stream breaks off, he saves and runs nothing from it.

The terminal prints a paragraph at a time. By then any table or code block in it is complete,
so it can be formatted once and never has to be redrawn.

## Cancelling a reply

In the first version, the only way to stop a reply was Ctrl-C, which also quit the program. I
wanted Esc to take a message back, like it does in other coding agents. It stops the request
and puts the message back in the input box, so you can edit it and send it again. Nothing has
been saved at that point, so there's nothing to undo.

It's harder when a tool has already run. If Mr. Pip has edited a file and I press Esc, removing
that turn would leave the model not knowing that the file changed. So I decided that the turn
stays in the conversation if a tool that can change something, such as a command or an edit, has
run. If a command is still running, Mr. Pip stops it and waits for it to end, so that he can
record what happened.

![What pressing Esc does. If no tool has changed anything, the turn is removed from the conversation and your message goes back in the input box. If a tool has already changed something, the turn is kept, with the unfinished parts marked as interrupted, so the model knows what changed.](images/esc.svg)

The turn also stays if you've already typed your next message, because that message may be a
correction to what Mr. Pip was doing.

## Retrying a failed request

For the first five weeks Mr. Pip never retried anything. A failed request put you back at the
prompt, and you could send the message again. That became a problem once he had a crew of
other agents, because one rate limit in the middle of a long run made the whole run fail.

He now retries rate limits, server errors and dropped connections up to four times. He waits
about 1, 2, 4 and then 8 seconds, or as long as the server asks, up to a minute. He doesn't
retry a request that the server rejected as invalid. A retry sends only the request again, so
it never runs a tool twice.
