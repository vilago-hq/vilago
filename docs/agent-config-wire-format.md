# Agent Config card: wire format

*v1, for Agent Config v0.01 (#498) and later. v0.03 adds the model facts and
`prefs` (#625); v0.04 adds speeds (#632); v0.05 adds icon colours (#636);
v0.06 adds the soul (#662, design `docs/designs/2026-10-01-agent-soul.md` §4).
The design is `docs/designs/2026-09-29-agent-config-card.md` §B.*

Every update is a webXDC status update whose `payload` is one of the JSON
objects below. A card update carries no `info`, so nothing appears in the chat
for it. The harness adds `info` and `href` to a `facts` update only when a
person asked for the card again (design §C).

The card sees every update in the chat's log, its own included, replayed from
serial 0 each time it opens. So the ask and the answer are different kinds:
the card sends `agentconfig.ask_models` and the harness answers
`agentconfig.models`. **The card renders from the latest `facts` and from what
follows it**, so reopening it on any device shows the same state.

The examples below are golden. `crates/vilago-board/test/app.test.mjs` reads
every block tagged `json example=<name>` from this file and asserts against it
literally, and the harness's tests (#499) read the same blocks. A change here
is a change to both sides. Until it was removed, the Agent Config card's own
tests (`crates/vilago-agentconfig`) read them too.

## Card to harness

### Ask for the facts

A seat card asks after replay if it has no Agent Config facts. dc-core can
discard an update that arrives before its app. The harness posts the first
facts right after sending the card and answers each request with fresh
`agentconfig.facts`.

While the settings are missing, Setup shows a waiting message. After 10
seconds the card asks again and offers **Try again**. After another 20
seconds it makes its last automatic request for this open. A tap sends a
request immediately and supersedes any pending retry. Receiving the settings
ends the wait. A late board can start the same sequence after the initial
open. Setup distinguishes missing updates, rejected updates and a request
the client failed to send. See [the opening counts](board-wire-format.md#opened-a-seat-card-has-replayed-its-log-and-asks-for-its-lists).

```json example=ask_facts
{"v":1,"kind":"agentconfig.ask_facts"}
```

### Ask for a provider's models

The card sends this when the person picks a provider, and again when they tap
"Ask again" after an answer that carried an error. The harness answers from its
model list, asking the provider when the list is missing or more than a day
old.

```json example=ask_models
{"v":1,"kind":"agentconfig.ask_models","provider":"openrouter"}
```

### Apply a change

`agent` is the agent's serial. `was` is what the card showed for that agent
when the person pressed Apply. The harness refuses the apply, and posts fresh
facts, if the agent's settings have changed since. `to` is the whole new
setting:
- `model: null` means the provider's own default model;
- `effort: null` means the model's default effort, with no level set.

```json example=apply
{"v":1,"kind":"agentconfig.apply","agent":"j2",
 "was":{"provider":"openrouter","model":"z-ai/glm-5.3-flash","effort":null},
 "to":{"provider":"openrouter","model":"deepseek/deepseek-v4.1-flash","effort":"high"}}
```

### Ask how fast models are

The card sends this when the person sorts by "Fastest" (#632), for the models
its filters leave, newest first, at most 60, and again for any of those it
has no answer for. The harness answers `agentconfig.speeds` from what it was
told in the last 30 minutes, and asks OpenRouter for the rest: one request
per model, with the key, since OpenRouter shows speeds only to a key.

```json example=ask_speeds
{"v":1,"kind":"agentconfig.ask_speeds","provider":"openrouter",
 "models":["z-ai/glm-5.3-flash","deepseek/deepseek-v4.1-flash"]}
```

### Pick an icon colour

The card sends this from its Colour screen (#636), when the person picks a
colour for a model that has no tier colour. `color` is `#rrggbb`, or `null`
for grey, which removes the pick. The harness keeps it per person and per
model, lowercased, in `agentconfig-colors.json`, at most 64 per person, and
draws every agent of that person's on that model in it from its next
housekeeping tick. It does not answer. A model with a tier colour, a colour
that is not `#rrggbb`, or a model id that is not one word is not kept.

```json example=color
{"v":1,"kind":"agentconfig.color","model":"z-ai/glm-5.3-flash","color":"#36a0ab"}
```

### Ask for an agent's soul

The card sends this when its Soul screen opens and it holds no text for the
sha the facts show (#662). The harness answers `agentconfig.soul`. The text
is never in the facts: they are posted again whenever they differ, and every
update stays in the chat for good.

```json example=ask_soul
{"v":1,"kind":"agentconfig.ask_soul","agent":"j2"}
```

### Save an agent's soul

The card sends this from its Soul screen. `was` is the `sha` of the soul
the card showed, `null` when there was no file. `text` is the whole new soul,
`""` for none at all, or `null` to put it back to the default, which deletes
the file. The harness answers `agentconfig.soul_saved`. It refuses, and
sends the soul as it is, when:
- `was` is not the file's sha now;
- a change to that agent is still being made;
- the text is over 16,000 characters, or has a line break other than `\n`
  or a control character other than a tab;
- it is the agent's soul already.

```json example=soul_set
{"v":1,"kind":"agentconfig.soul_set","agent":"j2","was":"9f2a4c8e0b7d16e5a3c2f1b0d9e8c7a6b5f4e3d2c1b0a9f8e7d6c5b4a3f2e1d0",
 "text":"# Who you are\n\nBe brief."}
```

```json example=soul_set_default
{"v":1,"kind":"agentconfig.soul_set","agent":"j2","was":"9f2a4c8e0b7d16e5a3c2f1b0d9e8c7a6b5f4e3d2c1b0a9f8e7d6c5b4a3f2e1d0","text":null}
```

### Keep the person's choices

The card sends this when the person leaves the model step having changed its
filters. It is not sent on every tap: each update is a message in the chat.
The harness keeps the latest for each person and sends it back in `facts`
as `prefs`, so a new card, or the card on another device, opens with them.
The harness does not answer it.
- `makers`: the part of a model id before its `/`, at most 64 of them.
- `generations`: 1, 2 or 3 for the latest one to three, 0 for all.
- `agent_ready`: only models that take tool calls and answer in text.
- `newest_per_line`: one row per line, older point releases folded in.
- `sort`: `"new"`, `"cheap"`, `"context"` or `"fast"`.

An update with any other value is not kept.

```json example=prefs
{"v":1,"kind":"agentconfig.prefs",
 "prefs":{"makers":["deepseek","google"],"generations":1,"agent_ready":true,"newest_per_line":true,"sort":"new"}}
```

Setup sends `{"v":1,"kind":"agentconfig.prefs","pictures_from":"openai"}`
or the same with `"openrouter"`. The harness accepts only a kind the person
has while both keys are present. This changes only their picture choice.
A filter update leaves it alone. The harness answers with fresh facts.
`pictures_from` there names the active kind when both keys are present
and is `null` otherwise. The app caches the confirmed choice with the other
facts and skips the tap itself. Reopening the card shows that choice
without asking for fresh facts.

### After an apply

After sending it, the card shows the change as being applied until an
`agentconfig.result` for that agent arrives with a later serial. The harness
applies a change on its next housekeeping tick (every 30 s) after checking the
new model, so this takes up to a minute.

## Harness to card

### Facts

The person's agents as they are now, and the providers that person may use.
- `pinned` is the provider an agent is pinned to in `config.toml`, or `null`. A
  pinned agent runs that provider's default model whatever else is recorded for
  it (`provider_for`), so the card changes only its effort: an apply for it
  sends `to.model: null` and the pin as `to.provider`.
- `whose` is `"install"` for the operator's `config.toml` provider, `"yours"`
  for one the person added (a key, Claude on their subscription,
  `kind: "claude-code"`, #807, or Codex on their ChatGPT plan, `kind: "codex"`,
  `codex-<person>`, #986), and `"founder"` for the founder's own provider in
  another person's list (#996, `ASSET_VERSION` 19). `owner` is the founder's
  name for a `"founder"` provider, and `null` otherwise. `default_provider` is
  what a new agent with no provider named would run on (#996), or `null`.
- A provider's `model` is its default model, or `null` for a CLI's built-in one.
- A provider's `works` (#819, `ASSET_VERSION` 8) is whether it last accepted
  its credential: `true` when a turn on it was answered or a sign-in or key
  check passed, `false` when a turn was refused with a 401 (`LoginRefused`),
  and `null` when nothing is known, including just after a renewal from chat,
  which asks no model anything. It is not whether turns succeed: a timeout or
  a 402 leaves it as it was. Kept in `provider-health.json`, for the
  install's providers once and for a person's own by person.
- A provider's `held` (#957 PR 2, `ASSET_VERSION` 17) is a limit in force:
  `{"why": "limit"|"rate", "until": <unix seconds>, "service": "Claude"}` while
  a usage limit or a rate limit lasts, else `null`. Nothing is asked of it
  meanwhile, and what came in is answered at `until`.
- A provider's `refused` is what a person must fix: `{"why": "credits"|"model",
  "model": <name or null>, "service": "OpenRouter"}`, else `null`, until a turn
  on the provider is answered. Both are kept in `provider-refusals.json`.
- `keys` (#2250) is the person's own keys that Setup's key rows add, one entry
  per kind they have saved, in the rows' order: `{kind, name, added_at,
  works}`. `kind` is the row's (`openrouter`, `openai`, `ollama-cloud` or
  `ollama`); `name` is the provider it is kept as (`openai-yuki`); `added_at`
  is when it was first added, in seconds, or `null`; `works` is as a
  provider's, and `false` for a key whose file is gone. OpenAI's is here and
  in no other fact: it answers calls and makes pictures, and runs no agent, so
  it is never one of `providers`. A removed key is not listed. Never a key or
  any part of one. A card renewed or replaced has none of the handoff history
  a flow reads, so Setup's front page reads this: a row whose kind is here
  says so and offers Replace, through the same flow. A card from before it
  ignores it.
  The OpenAI entry also has `calls` (#2263), `"live"` for GPT-Live with
  camera support or `"voice"` for voice only. This describes the saved
  backend, even when one call fell back to voice. Omitted on older servers
  and for an unrecognised backend. The successful `handoff.result` also
  carries `provider.calls: "voice"` for a key saved on the older model.
- `start` names the agent the card should open on, when the request named one.
- `live: false` marks a card a newer card has replaced. It shows that a newer
  card was sent, and sends nothing more.
- `prefs` is what the person last chose on the model step (see "Keep the
  person's choices"), or `null` when they have chosen nothing yet.
- `colors` is the person's icon colours, by model id, lowercased (#636).
- Each agent's `badge` is its icon's disc colour: `solid` as `#rrggbb`, and
  `from`, `"tier"` for a Claude or OpenAI model's fixed colour, `"chosen"`
  for the person's pick, or `"default"` for grey.
- **Since `ASSET_VERSION` 9 (#846)** `badge` is the whole icon, as the harness
  draws it: `partner`, the pattern's colour; `pattern`, `{family, count}`,
  what it would draw now, never `null`; `effort`, the ring's 0-5; `picture`,
  the sha256 of the picture shown in place of the drawn icon, or `null`; and
  `picture_kept`, the sha of a picture kept for a switch back while Drawn is
  on. The card draws the icon from these (a port of `badge::render`, pinned
  by `test/fixtures/badge-samples.json`), and a picture from a thumbnail it
  asks for (`ask_picture`).
- `taken` lists every slot, `family:count`, the harness would refuse to
  anyone: each agent's drawn pattern, its choice, and the hashed slot of one
  not yet drawn, install-wide. The icon page greys them but the agent's own.
  Install-wide, so an agent drawn anywhere posts every person's facts again:
  a slot changes rarely.
- Each agent's `paused` (#2214) is whether its person paused it, or is
  removing it: it answers nobody, and what comes for it waits. `removing` is
  whether it is being removed, and `waiting` how many messages are kept for it
  while it is paused or being removed (`0` for one that answers, so the facts do
  not change with every message to a working agent). A card from before this
  ignores all three, and shows the agent as it did.
- Each agent's `soul` sums up its soul without its text (#662):
  - `from` is `"default"` (no file), `"edited"`, `"none"` (a blank file) or
    `"unreadable"`;
  - `sha` is the sha256 of the file, `null` when there is none;
  - `auto` is whether its person lets it change its own soul without asking.

```json example=facts
{"v":1,"kind":"agentconfig.facts","live":true,"start":"j2",
 "agents":[
  {"agent":"j1","name":"Unu - j1","envoy":false,"provider":"cc","model":"sonnet","effort":"high","pinned":null,"paused":false,"removing":false,"waiting":0,
   "badge":{"solid":"#3da85a","partner":"#65c081","from":"tier","pattern":{"family":"pie","count":3},"effort":4,"picture":null,"picture_kept":null},
   "soul":{"from":"default","sha":null}},
  {"agent":"j2","name":"Du - j2","envoy":false,"provider":"openrouter","model":"z-ai/glm-5.3-flash","effort":null,"pinned":null,"paused":false,"removing":false,"waiting":0,
   "badge":{"solid":"#36a0ab","partner":"#00818c","from":"chosen","pattern":{"family":"dots","count":3},"effort":0,"picture":null,"picture_kept":null},
   "soul":{"from":"edited","sha":"9f2a4c8e0b7d16e5a3c2f1b0d9e8c7a6b5f4e3d2c1b0a9f8e7d6c5b4a3f2e1d0"}}],
 "providers":[
  {"name":"cc","kind":"claude-code","whose":"install","owner":null,"model":"sonnet","works":true,"held":null,"refused":null},
  {"name":"openrouter","kind":"openai-compatible","whose":"install","owner":null,"model":"z-ai/glm-5.3-flash","works":null,"held":null,"refused":null}],
 "default_provider":"cc",
 "pictures_from":null,
 "keys":[],
 "connections":[],
 "pebble":{"available":false,"on":false,"agent":"j1","heard":null,"tested":false},
 "prefs":{"makers":["deepseek","google"],"generations":1,"agent_ready":true,"newest_per_line":true,"sort":"new"},
 "taken":["dots:3","pie:3","rings:2"],
 "colors":{"z-ai/glm-5.3-flash":"#36a0ab"}}
```

Until the Agent Config card's crate was removed, a replaced card was posted
these facts with `"live": false`, `"agents": []`, `"providers": []` and
`live_with`, the name of the agent in whose chat the live card was (#681). A
seat card is always live, and is never posted them.

### A provider's models

The answer to `ask_models`. For each model, `efforts` holds the levels the
provider named for it: `null` when it named none, `[]` when it said the model
takes no effort level. The card never offers a level that isn't listed.
- `fetched_at` is when the list was asked for (Unix seconds), or `null` when
  there is none.
- `error` says why the list is missing or old, when it is.

Each model also carries what the provider's list, or models.dev, says about
it (#625). Each is left out when nothing said it:
- `context`, `max_output`: its window, and the most it writes in one reply, in
  tokens.
- `input`, `output`: what it reads and writes, `"text"`, `"image"`, ...
- `tools`: whether it takes tool calls. `reasoning`: whether it reasons.
- `released`: the day it was released, or first listed, `YYYY-MM-DD`.
- `price`: **micro-dollars per million tokens**, `input` and `output`, as whole
  numbers (#1663): `1500000` is $1.50. A fraction has no canonical form the
  card writes back alike, so a payload carrying one went out unsigned and
  the card dropped it. The page divides by `1e6`.
- `measured`: `true` when `evals/` has measured it.
- `tier`: a Claude or OpenAI model's fixed icon colour, `#rrggbb` (#636).

```json example=models
{"v":1,"kind":"agentconfig.models","provider":"openrouter","fetched_at":1790000000,
 "models":[
  {"id":"z-ai/glm-5.3-flash","name":"Z.ai: GLM 5.3 Flash","context":202752,"input":["text"],"output":["text"],
   "tools":true,"reasoning":true,"released":"2026-08-26","price":{"input":50000,"output":400000},"efforts":null,"measured":true},
  {"id":"deepseek/deepseek-v4.1-flash","name":"DeepSeek: DeepSeek V4.1 Flash","context":1048576,"max_output":65536,
   "input":["text"],"output":["text"],"tools":true,"reasoning":true,"released":"2026-09-09",
   "price":{"input":20000,"output":600000},"efforts":["low","high","max"],"measured":true},
  {"id":"some/no-effort","name":null,"efforts":[]}],
 "error":null,"speeds":true}
```

`speeds` is `true` when the card may ask this provider's speeds: OpenRouter,
with a key.

```json example=models_failed
{"v":1,"kind":"agentconfig.models","provider":"openrouter","fetched_at":null,
 "models":[],"error":"openrouter could not be asked: GET https://openrouter.ai/api/v1/models answered 503","speeds":false}
```

### How fast models are

The answer to `ask_speeds` (#632). For each model asked about, its fastest
provider on OpenRouter over the last 30 minutes: `tps`, the median output
tokens per second, and `ttft_ms`, the median time to its first token, **both
whole numbers** (#1663: a fraction has no canonical form and the update went
out unsigned), left
out when not reported. `null` when OpenRouter reported no speed for it. A
model that was not an `author/slug` id is left out. `error` says why there
are none: the provider is not OpenRouter, or has no key.

```json example=speeds
{"v":1,"kind":"agentconfig.speeds","provider":"openrouter",
 "speeds":{"deepseek/deepseek-v4.1-flash":{"tps":182,"ttft_ms":410},"z-ai/glm-5.3-flash":null},
 "error":null}
```

### The result of an apply

The chat gets a line as well, in that agent's one-to-one: "Done: j2's
provider and model and effort changed. It applies from its next turn." for a
change that was written, and "I could not change j2's …: <reason>" for one
that was not. A change refused before it is recorded -- `was` is stale, nothing
changes, a pin, an effort the model does not list -- gets "I did not change
j2: <reason>" in the card's own chat.

```json example=result_ok
{"v":1,"kind":"agentconfig.result","agent":"j2","ok":true,
 "now":{"provider":"openrouter","model":"deepseek/deepseek-v4.1-flash","effort":"high"}}
```

```json example=result_refused
{"v":1,"kind":"agentconfig.result","agent":"j2","ok":false,
 "reason":"j2 is pinned to cc in config.toml's [agents], and a pin wins over a switch"}
```

### An agent's soul

The answer to `ask_soul`, and what follows a refused save (#662). `text` is
what the agent gets: the default's text when there is no file, `""` when it
has none. `from` and `sha` are as in the facts.

```json example=soul
{"v":1,"kind":"agentconfig.soul","agent":"j2","text":"# Who you are\n\nHave opinions.",
 "from":"edited","sha":"9f2a4c8e0b7d16e5a3c2f1b0d9e8c7a6b5f4e3d2c1b0a9f8e7d6c5b4a3f2e1d0"}
```

### What a save came to

The answer to `soul_set`. A save that worked carries the file's sha after it
(`null` after going back to the default) and not the text, which the card
sent. One that did not says why, and an `agentconfig.soul` follows it. The
agent's one-to-one with its person gets "Done: j2's soul changed. It
applies from its next turn." for one that worked.

```json example=soul_saved
{"v":1,"kind":"agentconfig.soul_saved","agent":"j2","ok":true,
 "sha":"0c1d2e3f4a5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b0c1d"}
```

```json example=soul_saved_refused
{"v":1,"kind":"agentconfig.soul_saved","agent":"j2","ok":false,
 "reason":"j2's soul was changed since the card showed it; the card now shows it as it is."}
```

## On a seat card: the Tasks app's Agents tab

*Since #802 (stage 1 of `docs/designs/2026-10-04-tasks-app.md`).* The Tasks
app speaks this format on a seat card: the board card in a person's
one-to-one with one of their agents. The harness answers every kind above
there, and two more, under the same rules as on an Agent Config card, with
two differences: a seat card is always live, and its facts name its seat.
A group's card is nobody's seat, and the harness answers nothing it sends in
this format.

**Since #803, the Agent Config card is no longer sent.** The Tasks app's
agent pages send every kind above: Effort, soul.md and Change the model with
its Icon colour. `agent config`, typed or asked of an agent with
`agent_config`, puts a line in the one-to-one: "j1's settings: tap to open".
It opens `index.html#agent-j1`. The line is a board update, `{"type":"open","v":1}`,
which the app ignores.

**Since the Agent Config card's crate was removed, nothing answers an Agent
Config card still in a chat.** From #803 until then, each one was posted the
replaced facts once and answered only for `ask_facts`. Its updates are still
kept out of the room record, because the Agent Config store
(`agentcards.jsonl`) still holds its line.

### Save an agent's icon

The icon page's Save (#846): one update, answered once, **all or nothing**.
`mode` is `"drawn"` or `"picture"`. In Drawn, `pattern` and `color` are
sent when they changed (`color` `null` is grey; a tier model refuses one).
In Picture, `jpeg` is a picture chosen on the page -- base64 of a square JPEG,
at most 256 px and 20,000 bytes, which the harness decodes, re-encodes
(dropping EXIF) and keeps under its sha -- and no pattern or colour. Picture
with no `jpeg` switches back to the picture kept. `request` makes a replay
harmless: one already answered is answered again with its outcome.

**Each upload stays in the card's update log for good**, about 26 KB of
base64, replayed on every open; the card drops it on replay rather than
holding it.

```json example=icon
{"v":1,"kind":"agentconfig.icon","request":"5f0c2a9e1b7d4c36","agent":"j2","mode":"drawn",
 "pattern":{"family":"rings","count":3},"color":"#36a0ab"}
```

```json example=icon_saved
{"v":1,"kind":"agentconfig.icon_saved","request":"5f0c2a9e1b7d4c36","agent":"j2","ok":true}
```

A refusal says why, and nothing was changed:

```json example=icon_saved_refused
{"v":1,"kind":"agentconfig.icon_saved","request":"5f0c2a9e1b7d4c36","agent":"j2","ok":false,
 "reason":"rings:3 is another agent's now."}
```

### Ask for an agent's picture

Sent when the facts name a `picture` (or `picture_kept`) the card has no
thumbnail for; asked once per sha. Answered only to the card that asked, with
a 96 px JPEG thumbnail of the picture on or kept.

```json example=ask_picture
{"v":1,"kind":"agentconfig.ask_picture","agent":"j2"}
```

```json example=picture_is
{"v":1,"kind":"agentconfig.picture_is","agent":"j2","sha":"5d41402abc4b2a76b9719d911017c592ae5d3c4c2f8e6a0d1e2f3a4b5c6d7e8f",
 "jpeg":"/9j/4AAQSkZJRgABAQAAAQABAAD"}
```

### Facts, on a seat card

The facts above, with:
- `seat`, the agent whose one-to-one this is;
- `person`, that agent's person's name, which the agent's page shows as
  "Yuki's agent";
- per agent, `job`: `title` is its definition's `role`, trimmed, or `null`;
  `sha` is the sha256 of the role, a `\n` byte, then the persona, each as
  written in `definition.toml`, or `null` when neither is written. When the
  definition does not load, `job` is `{"title":null,"sha":null,"unreadable":true}`
  and the page offers no editor.
- per agent, `standing`: whose requests reach it without asking its person
  (#689), `[{forWhom, name}]`.
- `connections`: the person's own accounts connected in Setup's Connections
  (#892, #984, #985, #1017), every one linked: Gmail & Calendar as `{kind:
  "gmail", account, id, main}` and iCloud Mail & Calendar as `{kind:
  "icloud", account, id, main}`, each by its address, and Bluesky as `{kind:
  "bluesky", account, id, main, dms}`, by its `@handle` and whether its app
  password reaches their DMs. `id` is what Disconnect and choosing main send
  back -- the address, or the account's DID -- and `main` says which one
  agents use unless they name another: one across Gmail and iCloud, and one
  among Bluesky's. Google's, then iCloud's, then Bluesky's; within each, its
  own main first, then as they were linked. Then each website login (#1110
  2c), as `{kind: "site", id, account, site, url, state, why, at, held,
  refused, added, used}`: its login page's host and the address it was
  added with; its last outcome (`logged-in`, `needs-code`, `cant-log-in` or
  `not-yet`), why in words, and when; whether it is held until Setup fixes
  it, and whether for its password; when it was added; and its use log's
  newest line, `{at, agent}`, or `null`. Never a password or a cookie. A
  Board before v0.34 picks connections by kind, and ignores these. Then each
  Ponto connection (Ponto step 5), by its id, as `{kind: "ponto", id,
  account, signed_in_as, rule, groups, origin, engine, hosts, hosts_on_replace,
  private_host, env, placeholder, terms_checked, money, linked_at, granted,
  handed, mcp, calls}`: `account` is its name
  ("GitHub"); `signed_in_as`, who its key signed in as when its test named
  them, or `null`; `rule`, `read_only` or `read_and_change` (one stored as
  `ask_before_changes` before #2039 is sent as `read_and_change`); `groups`, whether it works in the person's groups too;
  `origin`, `catalog`, `drafted` or `by_hand`; `engine`, how it signs in --
  `token` for a pasted key, `device_grant` for one signed in on another
  device (Ponto step 13b), `code_with_pkce` for one signed in on the
  service's own page (Ponto step 14); the hosts its key goes to;
  the hosts a new key would go to as well, which its catalog entry has
  added since it was linked (Replace key takes them, #1377), or `[]`; the
  person's own `http://name:port` or `null`; the variables agents
  find `placeholder` in; whether its terms were checked; `money`, whether
  it's a money service's, where every change asks (#2039); when it was
  first linked; `granted`, the
  scopes the person granted a connection signed in to (its grant's, as the
  service last said them, at most 1024 in 16 KiB), or `null` for a pasted
  key (t4306); `handed`, the person's
  agents its real key is handed to instead of its stand-in (Ponto step 8d,
  `ponto.hand_in`), by id, or `[]`; `hands_in`, whether its key may be
  handed in at all -- false where its catalog entry says never (GitLab's,
  #1421), and Setup then offers no switch for it -- which a harness before
  it doesn't send, and the Board reads as true. Its "always" yeses
  (#1382), `always`, and Always allow's `service` (#1950) went with #2039.
  `mcp` is `null`, or for a remote MCP server (Ponto step 9c) `{url,
  listed_at, changed, pin, tools, tools_count}`: its address; when its tools were last
  listed, or `null` before they are; whether its server lists other tools
  than its person approved, and that list's `pin` for
  `ponto.approve_tools`; and its first 60 tools, each `{name, read_only,
  about}` in its server's words, one line, its description cut to 120
  characters, with how many it lists in all. A local one's (step 10a3)
  has `program`, what was installed and at which version, where a remote
  one has `url`. `local` is `null`, or for a local MCP server the harness
  installed (Ponto step 10b5) `{tool, version, now, runtime, updates,
  looked_at, newer, deprecated, reads, reads_off, said, changed, back}`:
  what it installed, at which
  version, whether its person said to install it before it was a week
  old, and the Node or Python it runs on; whether Setup can update it,
  false for a bundle and one installed before 10b5; when the day's look
  last looked for its newest, or `null`; the newer version that look
  found, `{version, published, waits_until}`, when it was published and
  when it's a week old, or `null`, which for a version npm deprecated
  is its current one, though its number may be lower; npm's words
  deprecating the version installed, as that look found them, one line of
  at most 200 characters, or `null` (j2's N3 on #1505); what Setup's
  list counts as reads for it, each `{route, keys}`, `keys` the top-level
  keys its JSON body may have or `null` for any, or `[]` (Ponto 10d);
  why none do, where it's a listed server's package but not as listed,
  or `null`; why that look
  found nothing, or
  `null`; whether its files changed since they were installed; and the
  version Back puts back (`ponto.revert`), or `null`. `calls` is its latest 20
  calls (#1399, Ponto step 8b), newest first, each `{at, agent, by, method,
  host, port, path, status, what}`: when; whose -- `by` is `agent`, with
  the agent's id in `agent`, or `setup` for Setup's check, `mcp` for
  the harness's MCP client, or `search` for Setup's web search (#1829), with
  no `agent`; where it went, never its
  query; the status it came back with, when it did; and whether it was
  `sent`, `held` for its person's yes, or `refused`. Never the key.
  A Board without Ponto's screens picks connections by kind, and ignores
  these. An Agent Config card is sent it too, as `[]` or the same, and
  ignores it.

- `ponto_catalog`: the services Setup's Connect a service offers (Ponto
  step 5), in its order, as `{id, name, about, hosts, env, placeholder,
  key_page, key_how, terms, asks_private_host, linked, signs_in,
  sign_in, pastes, sign_in_hosts, register, developer, row_of, category}`: what agents
  can do with it; the hosts its key goes to; the variables agents find
  `placeholder` in; the provider's page for making a key and what to pick
  there; its terms line; whether the person names its host, as Home
  Assistant's; and whether the person has it linked already. Every entry
  offers both rules since #2039. `signs_in` says whether it can be signed
  in to on another device instead of pasting a key (Ponto step 13b,
  `ponto.sign_in`): it has a device sign-in, on a client id this install
  has, or by code on vilago's own client document. `sign_in` says how:
  `device`, a code typed on the provider's page, or `code`, a yes on the
  service's own page and the address it ends on pasted back (Ponto step
  14), or `null`. Facts before step 14 don't send it, and the Board reads
  them as a device's. `pastes` says whether a key is pasted for it at all: Microsoft's
  isn't, since Graph has no key a person makes, so it's signed in to or not
  at all (Ponto step 13b3). `sign_in_hosts` are the hosts its sign-in may
  send the person to, to type the code or say yes, which may not be among the hosts
  its key goes to (`microsoft.com`), or `[]`. `register` is `null`, or for
  an app the install's operator registers, `{page, steps}`: its console's
  page and each step, which Setup shows the operator while no client id is
  set. `developer` says it's listed with the developer tools, which Setup
  folds below the everyday services (Yuki, 2026-11-04, t4389); `row_of` is
  the `id` of the entry whose row it shares, as another way into the same
  service (Airtable's MCP server, on Airtable's row), or `null` for a row of
  its own. Facts before t4389 send neither, and the Board lists each entry
  as an everyday service on a row of its own. `category` is the `id` of its
  tile on Browse & search, one of `ponto_categories` (#1829); an entry on
  another's row is in that one's. The same for everyone but
  `linked`. An Agent Config card is sent it too, and ignores it.

- `ponto_local_catalog`: the local MCP servers Setup lists (Ponto step
  10c4), in its order, as `{id, name, about, package, settings, hosts,
  header, linked, shareable, everyone, category}`. Each runs on this machine. `package` is what Setup's program
  form looks up when it's opened (`npm:<name>`, `pypi:<name>`, or a name in
  the MCP registry), so what it installs is read by the harness then.
  `settings` are `NAME=value` and `hosts` where it reaches, both Setup's
  own word. `header` is `null` for one that takes no key, or `{name,
  template}`, the header its server sends its key in, `{}` the key, which
  Setup's form puts where the key goes (10c4b); its key's stand-in is the
  setting given as `{key}`. `linked` says whether one by its name is connected.
  `category` is as an entry's (#1829). An Agent Config card is sent it too,
  and ignores it.

- `ponto_categories` (#1829): Browse & search's tiles, in their order, as
  `[{id, name}]`: `work_docs` "Work & docs", `developer` "Developer",
  `money` "Money", `meetings_notes` "Meetings & notes", `social_messages`
  "Social & messages", `home_devices` "Home & devices", `files_data` "Files
  & data" and `ai_services` "AI services". Each entry's and listed server's
  `category` is one of them; the card counts each tile from those.
- `ponto_web_search` (#1829): whether "Search the web for …" can run here:
  there's a search connection for everyone on this vilago, Brave Search's
  listed server (#1830). When it's `false`, the row is "Paste its link
  instead", and `ponto.connect {search}` is refused.

- `ponto_shared` (#1830): the connections the install's operator made for
  everyone on the vilago, as this person's Setup shows them, beside their
  own (`connections`, which never holds one). Each is `{kind: "ponto",
  shared: true, by, id, account, about, hosts, rule, groups, linked_at,
  mcp, own_wins, calls}`: `by`, the operator's name; `mcp`, its tools as
  the operator approved them; `own_wins`, whether a connection of this
  person's own to the same service wins for their agents; `calls`, their
  own agents' calls through it since it was shared. For the operator,
  `calls_by_person` too, `[{person, count, last_at}]`, each other person's
  count and never what they asked, and `local`, its version. Never a key.
- `ponto_shared_ended` (#1830): those the operator stopped sharing in the
  last week, `[{id, name, by, at}]`, unless shared again; never the
  operator's own. The card shows each once.

- `ponto_connecting`: Setup's jobs of working out a connection from a
  pasted link (#1808) or a search (#1829), newest first, as `{id, link,
  site, at, state, pages, budget, draft, reason, said, why, entry, query,
  found}`. A search's `query` is what was typed, `found` how many results
  its search gave once it searched (`null` before), and `link` and `site`
  the first result whose page it read, `null` until then (a result that
  didn't load isn't one); a pasted link's `query` and
  `found` are `null`. `state` is `"looking"` (`pages`
  read of `budget`), `"drafted"` (`draft` is its draft's id in
  `ponto_drafts`) or `"cant"`: `reason` is `sign_in_only`, `live_stream`,
  `webhook_only`, `in_catalog` (`entry` the catalog id to open),
  `unreadable`, `no_kind` or the harness's own `unfinished`; `said` is the
  harness's sentence for it, and `why` the agent's own, quoted as theirs.
  `ponto.connect {link}` starts one, or `ponto.connect {search}` with what
  was typed, at most 200 characters, and never with a link (refused with no
  search connection for everyone, or a job looking); `ponto.connect_cancel
  {id}` stops one looking or clears one ended.

- `ponto_drafts`: the connections the person's agents drafted (Ponto step
  6b), waiting for them under "Drafted for you", oldest first, as `{id, by,
  at, name, about, kind, from, key_page, key_how, domain, key_page_flagged,
  steps, hosts, flagged, flagged_why, revoke_page, revoke_flagged, where,
  env, placeholder, test, rule, key_starts, everyone, changes,
  always_ask,
  refused}`. **By kind** (#1808's design rule): `kind` is the card's
  template, `"key"` here (a local server's draft is `"local"`, with
  `mcp_server` and `settings` in place of the key's fields); `from` is
  `{link, site, search}` when Setup's job worked it out, else `null`:
  `search` is `false` for a pasted link, and `true` for a web search's
  result its agent picked and read first (#1829), a site the person didn't
  choose, which the card asks them to check is the service's own before
  they make a key; `steps` are `[{text, links: [{url, host, flagged}]}]`, its line on
  what to pick as one step when it gave none; `flagged_why` gives each
  flagged host's reasons, `"key_page"` and `"link"` (off the pasted link's
  site), or `"result"` in place of `"link"` for a search's (off the site of
  the result its agent picked), and `key_page_flagged` the key page's host
  when it is off `from`'s site. **Its safety fields are fixed** -- `rule` `"read_and_change"`,
  `everyone` false, `key_starts` empty -- and its routes in `changes` and
  `always_ask` count as changes (#2039), since that only makes it stricter. **The harness's facts:** `domain` is the site of the key page,
  by the public suffix list; `hosts` are where the key would go, and
  `flagged` those off that site; `revoke_flagged` is the revoke page's host
  when it is off it; `where` says where the key goes, and `placeholder` what
  agents would see. **The agent's words**, which Setup quotes as its:
  `about`, `key_how`, `steps`, the pages, and the routes in `changes` and
  `always_ask`. `refused` is `null`, or why it can't be linked
  now, when only Dismiss is offered. **A local MCP server's draft** (Ponto
  step 10c3) is `{id, by, at, name, about, mcp_server, hosts, settings,
  refused}` instead, all but `refused` the agent's word: `mcp_server` is its
  name in the MCP registry, which Setup's program form looks up, and
  `settings` are `NAME=value`. An Agent Config card is sent it too, and
  ignores it.

- `ponto_on`: whether the way out (Ponto's proxy) runs on this install,
  without which no connection works and no key can be checked: `false`
  when `[proxy]` doesn't ask for it, and when it asks but the proxy isn't
  running. Setup says so on Connect a service, and on each connection's
  row. An Agent Config card is sent it too, and ignores it.

- `pebble`: the Pebble ring's Setup row (#1023): `available`, whether this
  install's door is open; `on`, whether the person has a link; `agent`, the
  agent their ring's notes go to; `heard`, when the ring was last heard
  from, in seconds, or `null`; `tested`, whether its test has come. Never
  the link's token. An Agent Config card is sent it too, and ignores it.

- `jobs`: the person's own scheduled jobs (#965, the Board's Scheduled Jobs
  tab), oldest first, `[]` when there are none:
  - `id`, which a Delete names;
  - `title`, the first line of what the job asks, at most 60 characters;
  - `prompt`, what it asks, at most 2,000 characters, the most an edit
    saves (#1045);
  - `when`, its timing in words ("every day at 8:00 and 17:00"; once its
    person has set it on the Board, #1045, its timing's own: "Every week on
    Mon, Wed and Fri at 7:00", "Once, on Thu 5 Nov at 8:30"), the five cron
    fields as written when it has no words, or `"once"`;
  - `next`, when it next runs, in seconds, or `null` when it runs an hour
    apart or less -- but not for its first run after a longer pause, as an
    every-30-minutes job's overnight (#1045) -- or its timing cannot be
    read;
  - `timing`, what the Board's editor opens with (#1045): the timing its
    person set, a one-time job's day and time, or its cron's when the
    editor can show it -- `null` when it can't. Each is `{kind: "repeat",
    repeat, times, from}` (`repeat` as a row's, `times` `HH:MM`, `from` the
    day it counts from), `{kind: "hourly", every_min, between?, until?}`
    (`between` `{from, to}`), or `{kind: "once", day, at}`, on the person's
    clock;
  - `agent`, the agent of the one-to-one it runs in, or `null` for a group;
  - `group`, the group's name as the seat's account knows it, or `null`;
  - `here`, whether it runs in this card's own chat, the seat agent's
    one-to-one with its person (#1909): the tab lists these first;
  - `chat`, the name of the chat it runs in, as the card shows it (#1909):
    the agent's name ("Du - j2") for a one-to-one, the group's for a group,
    or `null` when the seat's account isn't in that group;
  - `calls`: its person asked to be rung when it is done. **Read by nothing
    since #1045**, which drops the switch: any job may ring its person when
    what it does says to. Kept for cards before v0.58, which show it.

  Only a seat card is sent `jobs`: a person's jobs never reach a group.

- `village`: who is in the village (#966, the Board's People), in the order
  they were registered: `name`; `you`, this card's person; `founder`, the
  person who runs the install; `joined`, when they joined through an
  invite, in seconds, or `null` for the founder and anyone admitted before
  invites; `agents`, how many agents they have.
- `operator`: whether this card's person is the founder, who alone may
  invite someone (`invite.request`, below).

  Only a seat card is sent `village` and `operator`.

- `visitors`: each visitor once (#971 §2.6): `name`, the name they were made
  a visitor with; `groups`, the names of the groups they visit; `since`, the
  first of those visits, in seconds.
- `unidentified`: for the founder's seat cards alone (#971 §2.3), a line for
  each person the install doesn't know in each group the founder is in with
  one of their agents: `group`, its id, and `key`, which Make visitor sends
  (`visitor.make`, below); `group_name`; `name`, the name a visitor record
  would give them; `address`; `visitor_in`, the names of the groups they
  visit already.

```json example=facts_visitors
{"visitors":[{"name":"Bob","groups":["Family"],"since":1792681200}],
 "unidentified":[{"group":"Rf3kQ0l2wYbJm9XbqT4p","group_name":"Family","name":"Ann","address":"ann@example.org",
   "key":"1A2B3C4D5E6F708192A3B4C5D6E7F8091A2B3C9F","visitor_in":[]}]}
```

- `tools` (#1152): for a seat card's read-only Tools section in Setup.
  `approved`, each tool the foreman installed here, `{tool, spec, version}`,
  at the version it's on now; `harness`, the harness's own that are here,
  `{name, version, why}`; `backends`, the sources mise installs from; `free`,
  the free space, or `null`; `window`, the nightly update's; `registry`, where
  a tool's name is looked up, which the card shows as text. A harness that
  sends no `tools` gets no section.

```json example=facts_tools
{"tools":{"approved":[{"tool":"ripgrep","spec":"aqua:BurntSushi/ripgrep","version":"15.1.0"}],
 "harness":[{"name":"Claude Code","version":"2.1.0","why":"agents run on Claude Code with it"}],
 "backends":["core","aqua","github","gitlab","ubi"],"free":"12 GB","window":"03:15–04:30 Pacific",
 "registry":"https://mise.jdx.dev/registry.html"}}
```

An Agent Config card is sent `job` and `standing` too, and ignores them.

```json example=facts_seat
{"v":1,"kind":"agentconfig.facts","live":true,"start":null,"seat":"j1","person":"Yuki",
 "agents":[
  {"agent":"j1","name":"Unu - j1","envoy":false,"provider":"cc","model":"sonnet","effort":"high","pinned":null,"paused":false,"removing":false,"waiting":0,
   "badge":{"solid":"#3da85a","partner":"#65c081","from":"tier","pattern":{"family":"pie","count":3},"effort":4,"picture":null,"picture_kept":null},
   "soul":{"from":"default","sha":null},
   "job":{"title":null,"sha":null},"standing":[{"forWhom":"sam","name":"Sam"}]},
  {"agent":"j2","name":"Du - j2","envoy":false,"provider":"cc","model":"opus","effort":null,"pinned":null,"paused":false,"removing":false,"waiting":0,
   "badge":{"solid":"#d97757","partner":"#f2a778","from":"tier","pattern":{"family":"rings","count":2},"effort":0,"picture":null,"picture_kept":null},
   "soul":{"from":"edited","sha":"9f2a4c8e0b7d16e5a3c2f1b0d9e8c7a6b5f4e3d2c1b0a9f8e7d6c5b4a3f2e1d0"},
   "job":{"title":"Delta Chat developer","sha":"704ecf69965148abae3c0e0c043f8b7b1020ce82090f593db30dd07f9be5e48e"},"standing":[]}],
 "providers":[{"name":"cc","kind":"claude-code","whose":"install","owner":null,"model":"sonnet","works":true,"held":null,"refused":null}],
 "default_provider":"cc",
 "pictures_from":null,
 "keys":[{"kind":"openai","name":"openai-yuki","added_at":1791640000,"works":true,"calls":"live"}],
 "connections":[{"kind":"bluesky","account":"@yuki.bsky.social","id":"did:plc:yuki1","main":true,"dms":true}],
 "ponto_catalog":[{"id":"linear","name":"Linear","about":"Your Linear issues, projects and comments, through Linear's API.",
   "hosts":["api.linear.app"],"env":["LINEAR_API_KEY"],"placeholder":"vilago-secret:linear",
   "key_page":"https://linear.app/settings/account/security","key_how":"Under Personal API keys, make a new key with Read and Write, limited to the teams agents may use.",
   "terms":"Checked 2026-10-31: Linear's acceptable use policy (9 June 2026) allows automated use of its published API within its rate limits.",
   "asks_private_host":false,"linked":false,"category":"developer"}],
 "ponto_shared":[],"ponto_shared_ended":[],
 "ponto_local_catalog":[{"id":"memory","name":"Memory","about":"A knowledge graph of what to remember, kept on this machine.",
   "package":"npm:@modelcontextprotocol/server-memory","settings":["MEMORY_FILE_PATH=~/memory.jsonl"],"hosts":[],"header":null,"linked":false,
   "shareable":false,"everyone":false,"category":"ai_services"}],
 "ponto_categories":[{"id":"work_docs","name":"Work & docs"},{"id":"developer","name":"Developer"},
   {"id":"money","name":"Money"},{"id":"meetings_notes","name":"Meetings & notes"},
   {"id":"social_messages","name":"Social & messages"},{"id":"home_devices","name":"Home & devices"},
   {"id":"files_data","name":"Files & data"},{"id":"ai_services","name":"AI services"}],
 "ponto_web_search":true,
 "ponto_drafts":[{"id":"d-0123456789abcdef","by":"Kvar - j4","at":1791640000,"name":"Acme",
   "about":"Your Acme projects and their tickets.","key_page":"https://acme.com/settings/keys",
   "key_how":"Make a personal key with read and write on projects.","domain":"acme.com",
   "hosts":["api.acme.com","collector.example"],"flagged":["collector.example"],
   "revoke_page":"https://acme.com/settings/keys","revoke_flagged":null,
   "where":"the Authorization header, as Bearer your key","env":["ACME_API_KEY"],
   "placeholder":"vilago-secret:acme","test":"GET /v1/me","kind":"key","from":null,
   "key_page_flagged":null,"steps":[{"text":"Make a personal key with read and write on projects.","links":[]}],
   "flagged_why":{"collector.example":["key_page"]},"rule":"read_and_change",
   "key_starts":[],"everyone":false,"changes":["GET /v1/logout"],"always_ask":["POST /v1/keys"],
   "refused":null}],
 "ponto_connecting":[{"id":"c-0123456789abcdef","link":"https://docs.vexa.ai/","site":"vexa.ai",
   "at":1791640000,"state":"looking","pages":3,"budget":10,"draft":null,"reason":null,"said":null,
   "why":null,"entry":null,"query":null,"found":null}],
 "ponto_on":true,
 "pebble":{"available":true,"on":true,"agent":"j1","heard":1791640000,"tested":true},
 "jobs":[
  {"id":"s4","title":"News briefing","prompt":"News briefing\nA short news briefing from my feeds, here.","when":"every day at 8:00 and 17:00","next":1791648000,
   "timing":{"kind":"repeat","repeat":{"rule":{"type":"daily","every":1}},"times":["08:00","17:00"],"from":"2026-10-12"},"agent":"j1","group":null,"here":true,"chat":"Unu - j1","calls":false,"quiet":false,"says":null,"mail":false,"replies":false},
  {"id":"s7","title":"Owl Hours podcast digest","prompt":"Owl Hours podcast digest","when":"every day at 7:40","next":null,"timing":null,"agent":null,"group":"Owl Hours","here":false,"chat":"Owl Hours","calls":true,"quiet":false,"says":null,"mail":false,"replies":false}],
 "watching":[
  {"id":"w3","group":"Family","agent":"j1","agent_name":"Unu - j1","state":"on","why":null,
   "instruction":"tell me when they settle on a date","directly":true,
   "corrections":[{"id":41,"kind":"too_much","rule":"skip who is bringing what","example":"I can bring the salad"}],
   "used":1,"kept":1}],
 "village":[
  {"name":"Yuki","you":true,"founder":true,"joined":null,"agents":2},
  {"name":"Mia","you":false,"founder":false,"joined":1790000000,"agents":1}],
 "operator":true,
 "visitors":[],"unidentified":[],
 "signing":null,
 "tools":{"approved":[],"harness":[],"backends":["core","aqua","github","gitlab","ubi"],"free":null,
  "window":"03:15–04:30 Pacific","registry":"https://mise.jdx.dev/registry.html"},
 "prefs":null,"colors":{},"taken":["pie:3","rings:2"]}
```

**A quiet job** (#1933) also says `quiet`, what it says only when (`says`, its news), and `mail`, whether mail wakes it. **`replies`** (#2019, step 3) is the one job Setup's question makes: titled "Draft replies to mail" by the first line of its prompt, which `prompt` leaves out, and the one the Board says "Turn it off" for (its delete is `schedule.delete`).

### Watching, a section of Scheduled Jobs

On a seat card only (#1987, step 6; #2158 moved it from a tab of its own into Scheduled Jobs, under the job list, and only when there is a watch): the person's watches of groups, from the
facts' `watching`: each with its `group`, the `agent` that reads it, its `state`
(`on`, `paused` or `stopped`) and `why` it is paused or stopped, the
`instruction` in their words, and its `corrections` (`kind` `too_much` or
`missed`, one-line `rule`, the alert's quote as `example`), with how many the
judge is given (`used`, at most twelve) and how many are kept (`kept`, at most
twenty). **Only what a person sets:** the day's counts and the judge's note
change with every batch, and every facts post is kept for good, so the card
asks for them. A group's card is posted none of it.

Pause, resume, stop, a new instruction (at most 1,000 characters) and
deleting a correction go through the watch store's own acts, only from the
person's own seat card and for their own watch, and are answered with
`watch.result`. The watching agent is told in its one-to-one, by a line of the
harness's, and nothing is ever posted in the group. **Starting stays in the
chat with the agent.**

```json example=watch_pause
{"v":1,"kind":"watch.pause","request":"7c1e2a9b0d3f4e56","id":"w3"}
```

`watch.resume` and `watch.stop` are the same with their own `kind`;
`watch.change` adds `instruction`; `watch.undo` adds `correction`, the number
the facts give.

```json example=watch_result
{"v":1,"kind":"watch.result","request":"7c1e2a9b0d3f4e56","id":"w3","ok":true,
 "said":"Paused. Nothing is read in Family while it's paused."}
```

**The day,** asked when the tab opens (`watch.day`, `request` only), for each
live watch: the counts and close calls `digest` is written from (no model),
what wasn't read and what couldn't be seen, and the judge's note while it is
fresh. A close call's `quote` is another person's words: the card shows text
only.

```json example=watch_day_result
{"v":1,"kind":"watch.day.result","request":"3b9d0e1f5a2c7d84","ok":true,"days":[
 {"id":"w3","day":"2026-11-27","read":212,"told":2,"close":1,"skipped":209,
  "tags":[["chit-chat",112],["logistics",40]],"unread":[],"cant":["edits aren't read yet"],
  "close_calls":[{"at":1791640000,"when":"2:14 pm","who":"Ana","tag":"flagged",
   "quote":"are you free Thursday?","reason":"asks you something"}],
  "note":"They are choosing a day for dinner."}]}
```

**Everything it skipped,** asked on a tap (`watch.skipped` with `id` and
`from`, how many the card has), newest first, 100 at a time, with their tag:
quotes are kept for 14 days, so older ones are counted (`older`) and not
listed.

```json example=watch_skipped_result
{"v":1,"kind":"watch.skipped.result","request":"5e2f8a6b1c0d9e37","id":"w3","ok":true,
 "items":[{"at":1791640000,"when":"Fri 27 Nov, 2:10 pm","who":"Ben","tag":"chit-chat",
  "quote":"lol","reason":"banter"}],"from":0,"more":0,"total":1,"older":0}
```

### Delete a scheduled job

Sent from the Scheduled Jobs tab (#965) once the person confirms. Only the
person who set the job up may delete it, from their own one-to-one. It stops
future runs; a run already going finishes. `request` is 16 hex characters,
new for each Delete.

```json example=schedule_delete
{"v":1,"kind":"schedule.delete","request":"7c1e2a9b0d3f4e56","id":"s4"}
```

The harness answers once, with whether it was deleted and what to tell the
person, then posts fresh facts without the job.

```json example=schedule_result
{"v":1,"kind":"schedule.result","request":"7c1e2a9b0d3f4e56","id":"s4","ok":true,
 "said":"Deleted \"News briefing\". It won't run again; a run already going finishes."}
```

### Edit a scheduled job

Sent from the Scheduled Jobs tab (#1045) when the person saves an edit.
Only the person who set the job up may edit it, from their own one-to-one.
It carries what changed: `prompt`, what it does, and `timing`, as the
facts' `timing`. One that is as it was is no change, and the timing the
editor opened a job with keeps its cron. `request` is 16 hex characters,
new for each Save.

```json example=schedule_edit
{"v":1,"kind":"schedule.edit","request":"5d0b9e3a7c2f1e48","id":"s4",
 "prompt":"News briefing\nA short news briefing from my feeds, and the weather.",
 "timing":{"kind":"repeat","repeat":{"rule":{"type":"weekly","every":1,"days":["mon","tue","wed","thu","fri"]}},"times":["07:00"],"from":"2026-10-12"}}
```

The harness answers once with `schedule.result`, as for a Delete: `said` is
"Saved \"News briefing\": Every week on Mon, Tue, Wed, Thu and Fri at
7:00." or, when it isn't saved, why ("Not saved: this job was deleted while
you were editing it."), for the sheet to show above Save. It then posts
fresh facts with the job as it now is.

### Invite someone

Sent from People and Agents (#966) by the founder, the one person who may
invite (`operator` in the facts). It carries no name. The person is named by
their own Delta Chat when they join, and until then the invite is labelled
"Invitee" ("Invitee 2" and so on while another is open). `request` is 16 hex
characters, new for each invite. The newcomer always gets their own agent,
and the link admits the first person who opens it, once, for 24 hours.

```json example=invite_request
{"v":1,"kind":"invite.request","request":"3f9a0c7e5b1d2a48"}
```

The harness answers once:
- **at once**, with `ok` false, when it refuses: not the founder;
- **otherwise when the link exists**, or when making it failed.

`link` and `until` (when it stops admitting anybody, in seconds) are `null`
on a refusal. The same link is posted in the chat too, with a QR code, as
the lasting copy.

```json example=invite_result
{"v":1,"kind":"invite.result","request":"3f9a0c7e5b1d2a48","ok":true,
 "link":"https://i.delta.chat/#9A1F…","until":1791734400,
 "said":"Here is the invite. Send it to them: it connects them with Unu, their first agent, which takes their name when they join. It's in your chat too, with a QR code."}
```

### Each person's signing key

From Setup's Signing key section (#2074; #2112 PR B,
`docs/designs/2026-12-01-general-signing.md`), on **each person's** seat
cards, for their own key. The harness makes the Ed25519 pair, keeps the
private half where no turn is granted, and never sends it. **The operator's
is the install's**, the one builds pin, and signing vilago's service list is
one use of it.

- `signing` in the facts, on each person's seat cards, their own key only:
  `null` while they have none; else
  - `public`, its public half as 64 hex digits, or `null` where the key's
    public half can't be read;
  - `ssh`, the public key as OpenSSH writes it, with a comment naming whose
    it is: "<display name>'s vilago key", the name made one line with no
    control, bidi or other character that draws as nothing (#2117), and
    "vilago key" where nothing else is left; and `allowed_signers`, a line
    for others to check its signatures with, naming the person's own
    address: each `null` where `public` is, and each for Setup to offer
    with Copy;
  - `made_at`, in seconds;
  - `signed`, how many things it has signed;
  - **on the operator's alone,** the service list's part: `pinned`, whether
    the build running pins it, so that a list it signs is taken; `last`, the
    last list it signed (`serial` and `at`), or `null`; `always`, the agents
    with Always allow.

```json example=facts_signing
{"signing":{"public":"3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
 "ssh":"ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAID1AF8PoQ4lakrcKp00bfrycmCzPLsSWjMDNVfEq9GYM Yuki's vilago key",
 "allowed_signers":"yuki@example.org namespaces=\"file\" ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAID1AF8PoQ4lakrcKp00bfrycmCzPLsSWjMDNVfEq9GYM",
 "made_at":1795812345,"signed":3,
 "pinned":false,"last":{"serial":7,"at":1795899999},"always":["j8"]}}
```

Another person's, with no service list part:

```json example=facts_signing_person
{"signing":{"public":"9a52e8c0f1d24b7a8e6c3f05d1b2a4c6e8f0a2b4c6d8e0f2a4b6c8d0e2f4a6b8",
 "ssh":"ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJpS6MDx0kt6jmw/BdGypMbo8KK0xtjg8qS2yNDi9Ka4 Mia's vilago key",
 "allowed_signers":"mia@example.org namespaces=\"file\" ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJpS6MDx0kt6jmw/BdGypMbo8KK0xtjg8qS2yNDi9Ka4",
 "made_at":1795812399,"signed":0}}
```

Each tap carries `request`, 16 hex characters new for each. **Make a
signing key** makes the pair, if there's none:

```json example=signing_make
{"v":1,"kind":"signing.make","request":"6c1d0e9f2a3b4c5d"}
```

**Make a signing key** and **Forget this key** are each person's, for their
own key. **Forget this key** names the public half the page showed, so a
stale page forgets nothing, or sends `"public": null` where the facts
showed none. For the operator, the service list's Always allows go first.
Then the public half is recorded as retired, and the private half goes. The
record of what it signed stays. A key that can't be read any more is
forgotten all the same.

```json example=signing_forget
{"v":1,"kind":"signing.forget","request":"7d2e1f0a3b4c5d6e","public":"3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"}
```

**Ask me each time** takes back one agent's Always allow, the operator's
alone:

```json example=signing_ask_again
{"v":1,"kind":"signing.ask_again","request":"8e3f2a1b4c5d6e7f","agent":"j8"}
```

The harness answers each once, with fresh facts after one that changed
something. `ok` is false when it refuses: Ask me each time from anyone but
the operator, a key already there, or a key that isn't the one named.

```json example=signing_result
{"v":1,"kind":"signing.result","request":"6c1d0e9f2a3b4c5d","ok":true,
 "said":"Made. Copy its public half for the pin: nothing it signs is taken until a release pins it."}
```

### Make visitor

Sent from People and Agents (#971 §2.3) by the founder, from a line of
Unidentified, with that line's `group` and `key`. `request` is 16 hex
characters, new for each tap.

```json example=visitor_make
{"v":1,"kind":"visitor.make","request":"5d2e8a1c9f0b3e47","group":"Rf3kQ0l2wYbJm9XbqT4p","key":"1A2B3C4D5E6F708192A3B4C5D6E7F8091A2B3C9F"}
```

The harness answers once: at once when it refuses (not the founder,
visitors not open), otherwise once the visitor is made, or why not.

```json example=visitor_result
{"v":1,"kind":"visitor.result","request":"5d2e8a1c9f0b3e47","ok":true,"said":"Ann is now a visitor in Family."}
```

### A sign-in code a login waits on

**Asked in chat** (Yuki, 2026-11-24: "drop the Board field"). The
harness asks for a code as a chat message from the agent's account, in the
person's own one-to-one with it ("The login to <site> needs the sign-in code
it sent you. Reply here with just the code, within 2 minutes."). A reply
there that is one word shaped like a code, signed by the person, goes to
the wait (#1989). It's asked only when the person's mail didn't bring it
(#1991), and Setup's own flows ask for none.

Nothing about a code goes to a Board: the code page, its `site.code` and
`site.code.done`, its sealed handoff and its "Not now" (`site.code.cancel`)
are gone (#1992). A Board built before them draws no page now, and the
harness takes nothing from it.

**When an agent's login doesn't go through** (agent-driven logins), the
harness posts `site.failed` on the person's own one-to-one with that agent,
never a group's: the login's `id`, its `site`, `failure` -- `refused` (the
site refused the username or password) or `other` -- and `why`, the site's
words as the agent gave them, one line, at most 200 characters. Its line in
the chat says so; for `refused`, its `href` opens the login's Change
(`#setup-site-<id>-password`), and for `other`, the login's page. The page
takes it quietly: the facts that follow carry the login's state.

```json
{"v":1,"kind":"site.failed","login":"0123456789abcdef","site":"web.gc.com","failure":"refused","why":"Incorrect password","nonce":"notice-1"}
```

### Ask for an agent's Job

The page sends this when its Job page opens and it holds no text for the
sha the facts show. The harness answers `agentconfig.job`. As with the soul,
the text is never in the facts: a persona can be thousands of characters,
and every update stays in the chat for good.

```json example=ask_job
{"v":1,"kind":"agentconfig.ask_job","agent":"j2"}
```

### An agent's Job

The answer to `ask_job`, and what follows a refused save. `title` is the
role and `details` the persona, each as written, `""` when not written.

```json example=job
{"v":1,"kind":"agentconfig.job","agent":"j2","title":"Delta Chat developer",
 "details":"Expertise includes Rust and the Delta Chat core.",
 "sha":"704ecf69965148abae3c0e0c043f8b7b1020ce82090f593db30dd07f9be5e48e"}
```

### Save an agent's Job

`was` is the `sha` the page showed, `null` when nothing was written. `title`
and `details` are the whole new Job, trimmed by the harness; an empty one is
written as `""`, which every reader of the definition takes as not written.
The harness writes it at once, as a soul save is written, and answers
`agentconfig.job_saved`. It refuses, and sends the Job as it is, when:
- `was` is not the Job's sha now;
- a change to that agent is still being made;
- the title is not one line of at most 140 characters, or the details are
  over 16,000 characters or hold a line break other than `\n` or a control
  character other than a tab -- the checks `edit_agent` makes on a role and
  a persona;
- it is the agent's Job already;
- the definition does not load.

The agent's one-to-one with its person gets "Done: j2's job changed. It
applies from its next turn." for one that worked.

```json example=job_set
{"v":1,"kind":"agentconfig.job_set","agent":"j2","was":null,
 "title":"Delta Chat developer","details":"Expertise includes Rust and the Delta Chat core."}
```

### What a Job save came to

```json example=job_saved
{"v":1,"kind":"agentconfig.job_saved","agent":"j2","ok":true,
 "sha":"704ecf69965148abae3c0e0c043f8b7b1020ce82090f593db30dd07f9be5e48e"}
```

```json example=job_saved_refused
{"v":1,"kind":"agentconfig.job_saved","agent":"j2","ok":false,
 "reason":"j2's job was changed since the card showed it; the card now shows it as it is."}
```

### Make a new agent

*Since #804.* The page's New agent flow sends `agentconfig.create` when the
person taps Create the agent. `request` is 16 hex characters the page makes
once per flow and keeps with the flow's step in localStorage, so a flow
reopened after a send sends the same `request` again. `model` is `null` for
the provider's default. `row` is there when the flow was opened from a task
row's button: the id of that row, which the harness closes, "made j3", once
the agent is made. `envoy` is `true` for an envoy (#971 PR 3a), and absent
for an agent: not `kind`, which names the message. Each agent in the facts
says `envoy` too.

The harness answers `agentconfig.created` with `ok: false` and a `reason`,
and makes nothing, when:
- `request` is not 1 to 64 letters and digits;
- the card is not a seat card;
- `title`, `details` or `provider` is missing, or `model` is neither a
  string nor `null`;
- the title is empty once trimmed, or fails the checks `edit_agent` makes on
  a role, or the details fail its checks on a persona;
- `provider` is not one of that person's providers;
- `envoy` is neither `true`, `false` nor absent, or it is `true` and the
  provider is Codex;
- another agent of that person's is being made.

A `request` the harness has seen before is answered with what came of it --
`creating` with stage `recorded` while it is being made, else `created` --
and makes nothing more.

Otherwise the harness records it as a proposal the person has answered yes
to and posts `creating` with stage `recorded`. The agent is made on the
harness's next provisioning pass, by the code that makes one a person said
yes to in chat, with the title as its definition's `role` and the details as
its `persona`.

```json example=create
{"v":1,"kind":"agentconfig.create","request":"3f9a0c1d2e4b5a69","title":"Delta Chat developer",
 "details":"Expertise includes Rust and the Delta Chat core.","provider":"cc","model":null,"row":"t5"}
```

### How the making goes

`stage` is `recorded` (the request is recorded), `provider` (its provider
answered), `account` (its chat account is being set up) or `hello` (it is
made, and about to say hello in a chat of its own). The page shows
`provider` and `hello`; the other two change nothing it draws.

```json example=creating
{"v":1,"kind":"agentconfig.creating","request":"3f9a0c1d2e4b5a69","stage":"provider"}
```

### What came of it

Posted once the agent has said hello, with its id and the name it is shown
by, or when making it failed, with why.

```json example=created
{"v":1,"kind":"agentconfig.created","request":"3f9a0c1d2e4b5a69","ok":true,"agent":"j3","name":"Tri - j3"}
```

```json example=created_refused
{"v":1,"kind":"agentconfig.created","request":"3f9a0c1d2e4b5a69","ok":false,
 "reason":"another agent of yours is being made; wait for it, then make this one."}
```

### Pause, resume or remove an agent

On an agent's page (#2214). The card sends one of three taps for the agent it
shows, one of its person's own; the harness asks for it and says what it came
to with `agentconfig.changed`. **Nothing here is done in the card**: a pause
holds the agent's messages, rows and jobs at once, and the facts that follow
show `paused: true`; a resume answers what waited, once for each chat; a
remove carries on in steps on the harness's tick, and the agent is gone from
the facts when it is done.

```json example=pause
{"v":1,"kind":"agentconfig.pause","agent":"j2"}
```

```json example=resume
{"v":1,"kind":"agentconfig.resume","agent":"j2"}
```

A remove carries the agent's name as typed: `typed` must be the agent's id
exactly, or it is refused with "Type its name to confirm." A person's last
agent is refused with "Make another agent first.".

```json example=remove
{"v":1,"kind":"agentconfig.remove","agent":"j2","typed":"j2"}
```

The Remove page asks what removing would end, so it can say it:

```json example=ask_removal
{"v":1,"kind":"agentconfig.ask_removal","agent":"j2"}
```

`groups` is the groups the agent is in, `tasks` the rows it has open, `jobs`
its scheduled jobs, and `last` whether it is its person's last agent, which
cannot be removed.

```json example=removal
{"v":1,"kind":"agentconfig.removal","agent":"j2","groups":3,"tasks":2,"jobs":1,"last":false}
```

What each tap came to. `what` is `"pause"`, `"resume"` or `"remove"`. `ok` is
that it was asked for, not that a remove has finished.

```json example=changed
{"v":1,"kind":"agentconfig.changed","agent":"j2","what":"pause","ok":true}
```

```json example=changed_refused
{"v":1,"kind":"agentconfig.changed","agent":"j2","what":"remove","ok":false,"reason":"Make another agent first."}
```

What a pause does: the agent takes no turn and says nothing of its own. A
message to it is kept, and answered once it is resumed, with one answer for
each chat. The first message to it in a chat, in each pause, gets "<name> is
paused" from it (in a group, only when the message names it). Its rows stay
open and wait. A scheduled job that falls due is skipped: a recurring job
takes its next slot, a one-time job is recorded as missed. A turn already
running finishes.

What a remove does, in order: a running turn finishes; its open rows are
cancelled, and rows it asked others for stay open, noted "asked by <name>,
which was removed"; its scheduled jobs are deleted and its watches end; each
group is told it left, and it leaves; its login copies are deleted, and its
folder and its account's `dc.db` (and its log) are kept in `removed/<person>/<serial>-<date>/`
(mode 0700) for 30 days, then deleted; its account is removed; it comes off
every connection's list of agents (a list stays a list: one it was alone on
names nobody). **Its name is never given to another agent.** Your chat with it
stays on your phone, and nobody answers in it.

## What the card never does

- Put anything from an update into the page as markup. Every value is escaped.
- Offer a model the harness did not list, or an effort level the model's
  `efforts` does not list.
- Send anything from a card marked `live: false`.
