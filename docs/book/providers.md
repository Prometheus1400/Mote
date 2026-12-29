# Providers and models

Mote needs a **connection** (an account or key for one provider) and a
**model ID** before it can answer. A **route** is one connection plus one model
ID. Every request names its exact route. Mote never chooses another provider
or starts paid API billing because a route is unavailable.

The [providers design](../../docs/design/providers.md) has the implementation
details.

## Built-in connections

| Connection | Sign in | Or set | First launch |
| --- | --- | --- | --- |
| ChatGPT plan | `/login chatgpt` | | `mote`, then `/models` |
| OpenCode Go | `/login opencode-go` | `OPENCODE_GO_API_KEY` | `mote`, then `/models` |
| OpenAI API | `/login api-key` | `OPENAI_API_KEY` | `mote`, then `/model api-key:MODEL_ID` |
| Anthropic API | `/login anthropic` | `ANTHROPIC_API_KEY` | `mote`, then `/model anthropic:MODEL_ID` |

The ChatGPT connection never reads an API key. OpenCode Go discovers its chat
models and uses each model's native API. It keeps a cached catalog and ships
an offline snapshot, so `/models` still works when discovery is unavailable.
Mote can also launch with one route for a single run:
`mote --connection NAME --model MODEL_ID`. Without a connected model, the
session still opens for reading and naming, but a prompt is refused and
nothing is saved. In the terminal, the draft stays in place while `/login`
opens. Choose a model in `/models` to use it now and make it the default for
new sessions. On `api-key`, `anthropic`, `opencode-go` and configured
connections, `/models` and `/model` accept a `connection:model-id` that is not
listed. An unlisted Go model uses Chat Completions with provider-default effort;
a discovered one uses its own protocol and settings. Go requests stay on the
Go plan endpoint, never the pay-as-you-go endpoint.

Credentials live in Mote's data directory, not in `init.lua`, `connections.json`,
history or error texts. The `/login` picker lists the built-in connections and
those in `connections.json`, marks which are connected and which are billed by
plan or usage, and never shows a stored key. `/logout` removes stored access,
cached model lists and a default that used it, and drops a route with nothing
left to sign in with. The complete route and credential rules are in
[choosing a model](../../docs/design/providers.md#choosing-a-model).

## Your own endpoint

Mote can use any server with an OpenAI- or Anthropic-compatible API: Ollama,
vLLM, LM Studio, a gateway, or another provider. List endpoints in
`~/.config/mote/connections.json`, under names you choose:

```json
{
  "ollama": {
    "api": "openai-chat",
    "base_url": "http://localhost:11434/v1",
    "auth": "none",
    "models": [
      { "id": "qwen3-coder", "context_window": 32768 },
      { "id": "gpt-oss:20b", "context_window": 32768, "efforts": ["low", "medium", "high"] }
    ]
  },
  "work": {
    "api": "anthropic-messages",
    "base_url": "https://llm.example.com/anthropic",
    "key_env": "WORK_LLM_KEY",
    "models": [{ "id": "claude-sonnet", "context_window": 200000, "max_output_tokens": 32000 }]
  }
}
```

Restart Mote, then pick a model in `/models`, or run:
`mote --connection ollama --model qwen3-coder`. A model you name with `--model`
does not have to be listed.

| Field | Meaning |
| --- | --- |
| `api` | `openai-chat` (Chat Completions, what most servers offer), `openai-responses` or `anthropic-messages` |
| `base_url` | For OpenAI APIs, include the version, usually `/v1`. For Anthropic, leave it out |
| `auth` | `"bearer"`, `"none"`, or `{ "header": "api-key" }` for a key in another header. The default is `"bearer"`, or the `x-api-key` header for Anthropic |
| `key_env` | Environment variable that holds the key. You can use `/login NAME` instead. Do not put keys in this file |
| `key_command` | [A command that prints the key](#keys-from-a-command), for one that expires or that another tool holds |
| `headers` | Extra headers to send with each request |
| `models` | Models to show in `/models`. Set `context_window` to what the server really allows: without it, Mote assumes 100,000 tokens and cannot say how full the context is, only how many tokens it holds. `max_output_tokens` caps each reply. Set `images` to `true` if the model can see images. List [`efforts`](#effort-on-your-own-endpoint) if it takes a reasoning effort |

Mote reads this file once at startup and never writes it. An invalid file
stops the launch and names the connection and the problem. The entry name is
both its connection and provider identity, so saved reasoning and keys are not
confused with the real service. An entry with a built-in name can only set
model sizes. Requests go only to the configured URL and follow no redirects.
With `key_env`, the environment variable takes precedence over `/login NAME`.
The transport allows ten minutes without bytes before a read timeout, as
against one minute for built-in providers, because local models can take long.
A bad key or an invalid JSON file is not a model fallback. These rules are in
[configured endpoints](../../docs/design/providers.md#configured-endpoints).

### Effort on your own endpoint

Mote cannot know which reasoning efforts your server's models take, so list
them for each model, lowest first:

```json
{
  "work": {
    "api": "anthropic-messages",
    "base_url": "https://llm.example.com/anthropic",
    "key_env": "WORK_LLM_KEY",
    "models": [{ "id": "claude-sonnet", "efforts": ["off", "low", "medium", "high"] }]
  }
}
```

Shift+Tab, `/effort` and `--effort` then offer those levels, and the provider's
default. As on other models with levels, a new session starts at `medium`, or
the nearest level listed, unless you saved another default. Without `efforts`,
and for a model you name that is not listed, Mote sends no effort and the server
decides.

| `api` | What Mote sends | `off` |
| --- | --- | --- |
| `openai-chat` | `reasoning_effort` | `"none"` |
| `openai-responses` | `reasoning.effort` | `"none"` |
| `anthropic-messages` | `thinking: {"type": "adaptive"}` and `output_config.effort` | `thinking: {"type": "disabled"}` |

The levels are `off`, `minimal`, `low`, `medium`, `high`, `xhigh` and `max`,
and `anthropic-messages` has no `minimal`. List only what the server accepts:
Mote does not check, and a level it refuses fails the request. An
Anthropic-compatible server that takes only a thinking token budget is not
supported, so leave `efforts` out for it.

### Keys from a command

Some endpoints take short-lived tokens from a CLI, an SSO session or a password
manager. Give the connection the command that prints one:

```json
{
  "work": {
    "api": "openai-responses",
    "base_url": "https://llm.example.com/v1",
    "key_command": ["/usr/local/bin/credential-helper", "token"],
    "models": [{ "id": "coding-model", "context_window": 200000 }]
  }
}
```

What the command prints to standard output, trimmed, is the key, sent as
`auth` says. It has to be one line.

- Mote runs it before each request to the endpoint, so a new token is used at
  once. It keeps none. If getting a token is slow, cache it in the helper.
- It is a program and its arguments, with no shell: nothing expands `~`,
  variables or pipes. Use an absolute path or a program on `PATH`. For a shell
  line, write `["sh", "-c", "..."]`.
- It runs in Mote's config directory, with Mote's environment.
- It cannot ask you anything: it has no input and no terminal. Sign in to the
  helper outside Mote.
- It has 30 seconds. Cancelling the turn stops it.
- When it fails, the request fails. Mote shows the exit status but none of the
  command's output, so run the command in a terminal to see why.

A connection has `key_env` or `key_command`, not both. `/login` and `/logout`
do not apply to it, and a key saved for it earlier is not used.

### Context windows

Each model has its own request budget. Mote takes the first known size:

1. `context_window` in `connections.json`. For a built-in connection an entry
   can hold only this:

   ```json
   {
     "anthropic": { "models": [{ "id": "claude-opus-5-6", "context_window": 1000000 }] }
   }
   ```

2. For OpenCode Go, the full discovered or bundled window, then Mote's own
   model-size list without a cap.
3. For other built-in connections, Mote's own model-size list, up to 272,000
   tokens and never past a point where the provider starts charging more for
   the whole request. OpenAI does above 272,000; Claude Haiku 5.5 does above
   100,000. A setting in `connections.json` does not have those limits.
4. 100,000 tokens when the size is unknown.

A known-size model leaves 8,000 tokens free for its reply, or a quarter of a
small window. Unknown-size models leave 1,000. A configured endpoint without a
`context_window` gets no known window and Mote cannot show a fullness
percentage. Go refreshes its model metadata; the fallback size list ships
with Mote. Models absent from both get 100,000 until updated or set by hand.
See
[context windows](../../docs/design/providers.md#context-windows).

## Reasoning effort and thinking

Shift+Tab changes the reasoning effort within a supported model: `off`,
`minimal`, `low`, `medium`, `high`, `xhigh` or `max` (each model lists the
levels it supports), or the provider's default. `/effort` and `--effort` do
the same in a launch. `--effort` is not saved, but `/reload` and `/rewind` keep
it. A change is saved with the session only as a `mote.effort` record, so a
resumed session keeps it if the model supports it. During a turn, a new effort
applies from the next step; a retry keeps the level the failed request used.
Switching models or resuming maps a saved level to the nearest supported one.
Asking for an unsupported level fails before a new session opens. Effort is
reserved as part of the reply output budget. Go offers only the levels in its
model metadata. A model with an unknown effort mapping, including a toggle
without named levels, uses the provider's default.

If the provider sends readable thinking summaries, Mote can show them with
Ctrl+T. Ctrl+T is display-only and does not change effort or expand tools.
Providers differ: Anthropic supplies readable thinking chunks, Chat
Completions supplies reasoning content, and Responses and ChatGPT supply
reasoning summaries. Go follows each model's native protocol. Raw reasoning, signatures and encrypted content
are never displayed. A provider that sends no readable thinking leaves nothing
to show. See [reasoning effort](../../docs/design/providers.md#reasoning-effort).

A model on your own endpoint has the levels you
[list for it](#effort-on-your-own-endpoint). For Anthropic-compatible servers, Mote
asks for up to 64,000 output tokens for an unknown model unless
`max_output_tokens` is set; set it if the server refuses that. Compatible Chat
Completions servers sometimes differ from the documented format: missing
`[DONE]` and running usage totals are tolerated, but a reply without a finish
reason is still failed and releases no tool calls.

## Choosing a model and checking what it costs

Mote prefers, in order, a command-line route, the session's saved choice, and
the default in `settings.json`. The command-line route counts in every session
of the run until you pick a model, even the same one again. `/models` only runs
between turns and saves the new choice as a `mote.model` entry before switching;
if saving fails, the old route stays. A cached model list is only for display and
does not prove access. Mote does not show prices. The budget is the window minus
tools, formatting and room for the reply; long requests cost more. Mote never
silently switches a model after a usage limit or because another key is present.
See [choosing a model](../../docs/design/providers.md#choosing-a-model).

The model and effort selected for a session can be changed from the terminal
without editing configuration. To choose one on launch:

```sh
mote --connection chatgpt --model gpt-6-luna
mote --connection api-key --model gpt-6-luna --effort high
mote --list-models
```

`--list-models` shows configured models without opening a session and
refreshes discovery first. `--login chatgpt`, with no route or list flag, signs
in and exits. `--account ID` pins a run to a stored ChatGPT account.
`--identity TEXT` replaces the opening system-prompt identity for that launch
without saving it. An extension can use `mote.model.request` to ask a model
directly, but that does not open a conversation turn or add tools or history;
see [requests from extensions](../../docs/design/providers.md#requests-from-extensions).
