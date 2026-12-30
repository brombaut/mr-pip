# Models and providers

*Supporting different providers and models, and the model router I built and later removed.*

Mr. Pip isn't tied to one company's models. Changing to another model or provider only takes a
change in the settings. This chapter covers how that works, and one idea for saving money that I
dropped.

## Formats instead of providers

Most providers accept requests in one of two formats, OpenAI's Responses or Anthropic's
Messages. So Mr. Pip supports the two formats and doesn't need to know about each provider. You
give him an address, a key and the name of a model:

```text
base_url = "https://api.openai.com/v1"
api_key = "sk-..."
default_model = "gpt-5"
```

Before that, he had special support for OpenCode, the provider I was using. It found the address
and key by itself and sent headers that made him look like OpenCode. It only helped people who
used OpenCode, and any provider can be set up with the three settings above, so I took it out.

There isn't a default provider either. Every provider is set up in the same way.

## Switching models mid-conversation

You can change the model at any point, and the conversation carries on. At first, the next
request after a switch could fail. Some models return their reasoning in encrypted form, to be
sent back with the next request, and my provider rejects it if it goes to a different model.

Mr. Pip now records which model wrote each piece of reasoning and sends it only to that one. The
rest of the conversation goes to both.

## The router

Strong models cost more, and a lot of requests don't need one. In a separate project I had built
a router that picks a model for each message. It gave a message points for its length, for words
like "debug", and for file names and code. A high score went to the strong model and the rest to
the cheap one. On November 17 I had it built into Mr. Pip.

I already had results for it on 60 coding exercises:

| Setup | Solved | Cost |
|---|---|---|
| Always the strong model | 48 of 60 | $1.87 |
| Router | 28 of 60 | $0.66 |
| Always the cheap model | 20 of 60 | $0.14 |

The router cost about a third as much as the strong model, but it solved 20 fewer exercises. It
judged the difficulty from the words in the message, and a short message can describe a hard
problem. It was supposed to move up to the strong model after repeated errors, and in that test
it never did.

Because of those results it was off by default. On December 6 I removed it, along with its
settings, commands and message prefixes.

## A model for each job

By then there was a simpler way to use cheaper models. The crew already splits the work by kind,
so I can choose a model for each member. Socks can use a cheap one to look things up, and
Garfield can use a strong one from another company to review the changes. I make the choice
once, and I can see what each member costs.

A combination that works can be saved under a name. I can have one crew for everyday work and
another for hard problems, and switch between them during a conversation. One crew can also mix
the two formats, as long as the provider supports both.

## Settings from someone else's project

A project can have its own Mr. Pip settings, for example to use a certain model or to add a crew
member. Those settings come with the code when you download it, so they could be written by
anyone:

![Why a project can't choose the provider. If it could, a downloaded project could set the server address to one its author controls, and your key would be sent there with the first request. Instead, the address and key are read only from your own settings, and a project file that tries to set them is ignored with a warning.](images/repo-settings.svg)

A project can set the model and the crew, but not the address or the key. If it tries, Mr. Pip
ignores the whole file and shows a warning.

## Knowing what it costs

The status bar shows the cost of the session so far. Some providers send the cost with each
reply, and Mr. Pip uses that when it's there. Otherwise he estimates it from prices you enter,
and puts `~` in front of the number.

If he has neither, he says that the cost is unknown. Showing $0 would be wrong. He doesn't come
with a price list, because prices change and depend on the provider.
