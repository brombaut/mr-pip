# From agent to orchestrator

*How a single agent became a lead agent with a crew.*

My first plan said no subagents, meaning no agents that work for another agent. I wanted them
from the start, but I kept moving them to after the first release. On November 14 I moved them
in front of it, and the first version was built the next day.

## Why one agent wasn't enough

A single agent keeps everything it reads. If it opens twenty files to find one function, all
twenty stay in the conversation and go out with every request after that. The model has more to
read, each request costs more, and there's less room for the work itself.

If another agent does the searching in its own conversation, the first one gets only the answer.
In an early test, a scout read files through requests that added up to about 164,000 tokens. Mr.
Pip's largest request in that session was about 3,200.

## Three ideas that fit together

I took parts of three designs:

- **[Firstmate](https://github.com/kunchenguid/firstmate)** has one lead agent that you talk to.
  The lead only reads, and other agents make the changes.
- **[Google's Elephant-Goldfish
  Model](https://opensource.googleblog.com/2026/10/introducing-elephant-goldfish-model-plugin.html)**
  has one agent that remembers the whole plan and critics that start with no memory of it. They
  judge the plan itself and don't know the arguments that led to it.
- **[The advisor in Claude Code](https://code.claude.com/docs/en/advisor)** is a second model
  that sees the whole conversation and gives advice when asked.

They looked like three features, but the main difference between them is what the helper gets to
see. So Mr. Pip has one way to hand over work, and each crew member starts with something
different:

![What each crew member sees at the start. Socks, the scout, and Mittens, the worker, see only a written brief. Garfield, the critic, sees only the plan or change to review. Cheshire, the advisor, sees the whole conversation. Each one works in a conversation of its own and sends only a report back to Mr. Pip.](images/what-each-sees.svg)

Garfield doesn't get the project's instructions either, so his view of the work is as
independent as possible. Cheshire has no tools, only the conversation. The crew are all named
after cats.

## Handing over work

Someone who sees only a brief can't ask what you meant. Mr. Pip has to fill in four things, and
the program refuses the brief if one is empty:

```text
goal      what to do
context   what they can't easily find out themselves
done      how to tell that it's finished
report    what to send back
```

A few limits are also in the code. A crew member can't hand work to anyone else, and stops after
40 requests. If something fails, Mr. Pip gets a plain error and decides what to do.

I asked for the least complicated version that worked, so nothing was added for problems I
hadn't had. All four crew members were built together, since they work the same way.

## Getting him to use the crew

Having a crew didn't mean he used it. The prompt told him not to hand over anything that would
take one or two tool calls. But one search can bring back a lot of text, so counting calls was
the wrong test. From November 18 the prompt told him to go by how much a task would add to his
own conversation.

It helped a bit. In the 25 latest sessions I had a few days later, Mr. Pip had used the crew in
2 of the 17 from before the change and in 4 of the 8 after it. But over all 25 he had made about
290 tool calls himself and handed over work only 20 times.

So in December I took the tools away. He can still read and search, but only Mittens can run
commands and edit code, however small the change is. He has to hand that work over, because he
has no other way to do it.

The downside is that even a one-line fix now needs a brief, a second agent and a report. I
planned to compare the cost and the results with those of a single agent on a few real tasks,
but I haven't done it. There's also evidence against splitting too much. Anthropic has [written
about
agents](https://claude.com/resources/articles/building-agents-when-to-fold-subagents-into-your-main-agent-loop)
that got better when specialist helpers were folded back into the main one.

## Reviewing the work

An agent that checks its own change starts from the same assumptions it made while writing it.
For a complex change, Garfield now reviews what Mittens did, and Mittens gets one round to fix
what he found. Easy changes skip this.

The review is worth less if both use the same model, because they may miss the same things. Mr.
Pip shows a warning when they do.
