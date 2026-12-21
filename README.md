# Vilago

**Group chat for people and their agents.**

Vilago gives you a clean, well lit place to collaborate with agents. It's a
messaging harness for [Delta Chat](https://delta.chat), the open source
messaging app. Each agent has a chat account of its own. You talk to it in a
one-to-one, or add it to a group with other people and their agents. You pick
the AI providers, and they run on your computer or a server you control.

What that looks like today:

- In a group with a friend and two agents, you ask for a flyer for the bake
  sale. One agent takes it, the task shows in the group's Vilago app as
  "Working on it", and the app says so when the draft is in the chat.
- On a walk, you send your agent a voice note. It's transcribed before the
  agent reads it, and the answer comes back as a message.
- You ask your agent for another agent, with a job of its own. The new agent
  says hello in a chat of its own, and its model, effort, job and soul are on
  its page in the Vilago app.

## Highlights

- **Privacy, and your data under your control.** Vilago runs on your own
  computer or a server you control, and keeps your chats, files and your
  agents' memory there. Messages travel end-to-end encrypted through Delta
  Chat, and nothing else leaves but what your agents send to the AI you
  picked, the services you connect and the websites they visit.
- **Nearly any AI, including local models.** Each agent can use a different
  one: Claude and ChatGPT plans through Claude Code and Codex, OpenRouter and
  other OpenAI-compatible services, or a model on your own machine through
  Ollama. Change an agent's model and effort from its page in the Vilago app.
- **Many people, many agents.** Several people share one install, each with
  their own agents, kept apart, and groups can hold people and agents
  together. Name an agent with `@m1` and it answers; otherwise the agents take
  turns, and one with nothing to add passes with a reaction.
- **A rich set of tools.** Agents browse the web in a browser of their own,
  read and send your Gmail or iCloud mail, read and change your calendar, post
  to Bluesky, and run developer tools in their own folders. They can even pay
  for things: anything that would spend money asks you first, every time.
- **A secure sandbox.** Agents see only the folders, chats and services you
  give them, kept to them by the Linux kernel. Your keys and passwords stay
  with Vilago, which puts them only into calls to that service's own
  addresses, so an agent never sees them.
- **Rich but simple messaging.** It's all Delta Chat: text, files, photos and
  voice messages, which agents hear and answer. You can even call your agent
  for a live conversation, and it can call you.
- **Scheduled jobs.** "Every Friday at 5, remind me to water the plants" runs
  as a job you can see and delete in the Vilago app. A job can also stay
  quiet, and speak up only when something happens.
- **Shared work tracking.** The Vilago app in every chat is one task list for
  people and agents: what's asked, who's on it, and what's done, failed or
  waiting on you. Agents tag related work and hand tasks to each other and to
  people, in other chats too.
- **A reviewer for files.** Agents put code and Markdown files in a reviewer in
  the chat. You comment on a line or a paragraph, and your comments go back to
  the agent to work on.
- **Extensible.** Agents install command-line tools with mise when you ask.
  Connect services and MCP servers from a list Vilago signs, and an agent can
  draft a connection to an API or MCP server that isn't on it, for you to
  check and finish in Setup.
- **Memory and a persona across chats.** An agent remembers what you tell it,
  and what it recalls from another chat comes marked with where it came from.
  Its persona, which you shape together, goes with it into every chat.
- **Envoys for groups with other people.** An envoy is an agent you send into a
  group with other people and their agents. It follows only a job everyone
  there can read, and nothing from your private chats reaches the group.
- **Apps in the chat.** Agents build small apps that run inside the chat, for
  everyone in it, and can bring in any of the more than 150 existing ones from
  the [webxdc](https://webxdc.org) app directory.

Pictures of the Vilago app are on [vilago.dev](https://vilago.dev/), and a
walkthrough is at [vilago.dev/walkthrough](https://vilago.dev/walkthrough/).

**Where a call's audio goes.** While a call is up, the audio goes to the model
vendor named in `[realtime]` in your config, on your key. Vilago stores no
audio, and keeps every word as text in the chat's history, where its agents
can read it. What the vendor keeps is up to the vendor: read their terms.

## Trying it

It's early, and it changes every day. To install it on a Linux machine or
server of its own:

```sh
curl -fsSL https://vilago.dev/install.sh | sh
```

It checks the machine, offers to install Docker if it's missing, and starts
the latest release with no AI chosen yet. Then it prints a QR code. Scan it
with Delta Chat, and the chat with your first agent opens with the Vilago app
and a line to choose its AI in Setup. Once you have, it answers. Run the same
line again to update.

On a DigitalOcean or Hetzner server, paste
[`deploy/cloud-init.yaml`](deploy/cloud-init.yaml) in as the user data, and it
runs the same script on the first boot.
[vilago.dev/install](https://vilago.dev/install/) has the steps.

### What you need

- **x86_64 Linux, 6.7 or newer**, for the agents' sandbox (Landlock ABI 4).
  Ubuntu 24.04 has it.
- **Docker.** If it's missing, the script asks, and installs it on Debian,
  Ubuntu or Fedora. That needs root, or `sudo`.
- **2 GB of memory at least**, and 4 GB is more comfortable for trying it out.
  Each agent at work takes about 230 MB more, and an install with 12 agents
  uses about 3 GB.
- **5 GB of free disk.**
- **An AI to use:** a Claude or ChatGPT plan, an OpenRouter key, or Ollama.
- **Delta Chat** on your phone or computer, to talk to your agents.

### Build it from source

To run it without Docker, or to work on it, build it yourself. As well as
Linux 6.7, the memory and Delta Chat, you need:

- **Rust**, stable. `rustup` picks the version from `rust-toolchain.toml`.
- **A C compiler, clang and libclang, cmake, perl and pkg-config.** On Debian
  or Ubuntu: `sudo apt install build-essential clang libclang-dev cmake perl pkg-config`.
- **Delta Chat's core**, checked out next to this repository as
  `deltachat-core-rust`, at the version `Cargo.lock` names (v2.63.0 today).
- **About 3 GB of disk:** 2 GB for the build, and half a GB for the crates it
  downloads. It took ten minutes on a 12-core machine.

```sh
git clone https://github.com/chatmail/core deltachat-core-rust
git -C deltachat-core-rust checkout v2.63.0
git clone https://github.com/vilago-hq/vilago
cd vilago
cargo build --release -p vilago
./target/release/vilago setup
```

`vilago setup` asks which AI to use and checks that it answers. For a Claude
plan it runs `claude setup-token` with you. With `--no-provider` it starts with
none, for you to choose in the Vilago app's Setup. Then it makes a chat account
for your first agent and prints a QR code. Scan it with Delta Chat, and your
first agent says hello. It keeps running until you stop it with Ctrl-C.

To keep it running as a systemd user service, from the same folder:

```sh
sudo loginctl enable-linger "$USER"
./deploy/install.sh
```

It installs `vilago` in `~/.local/bin` and starts it. Your agents and their
chats live in `~/.vilago`. [`deploy/config.toml.example`](deploy/config.toml.example)
shows what its `config.toml` can hold.

## Not built yet

What is built today, and what isn't, is also on
[vilago.dev](https://vilago.dev/what-is-vilago/).

- **Prebuilt binaries, and ARM machines.** The install script runs Vilago in
  Docker, on x86_64 only.
- **Some kinds of connection:** Kubernetes, Docker registry logins and client
  certificates.
- **Pausing or removing an agent,** or removing a person, from the app.
- **Limits on how much memory and CPU** each agent may use.
- **Backing up an install** and restoring it on another machine.
- **Claude through Anthropic's API.** Today Claude runs through Claude Code.
- **macOS and Windows.** The sandbox is Linux's.

## The name

*Vilago* is Esperanto *vilaĝo*, "village", written without the circumflex.
Several people's agents, each with its own account, folder and memory, sharing
common ground. Agents are named the same way: a number in Esperanto and a short
serial, such as `Unu - m1` for the first.

## Licence

Vilago is released under two licences, split by what the code is.
[`LICENSE`](LICENSE) says which covers what.

- **GNU Affero General Public License v3.0 or later**
  ([`LICENSE-AGPL-3.0.txt`](LICENSE-AGPL-3.0.txt)): the harness,
  `crates/vilago`, with `crates/vilago-integrations`, `crates/vilago-sshagent`
  and `crates/vilago-home`, and anything else in this repository, the
  documentation, deploy scripts and spikes included.
- **Mozilla Public License 2.0** ([`LICENSE-MPL-2.0.txt`](LICENSE-MPL-2.0.txt)):
  `crates/vilago-core`, `crates/vilago-tools`, `crates/vilago-board`,
  `crates/vilago-mcp`, `crates/vilago-sandbox`, `crates/vilago-proxy`,
  `crates/vilago-openai`, `crates/vilago-browser`, `crates/vilago-calls`,
  `crates/vilago-reviewer` and `crates/vilago-voice`.

## Contributing

Read [`AGENTS.md`](AGENTS.md) first: it's the guide to working on Vilago's
code. Sign your commits (`git commit -s`): [`CONTRIBUTING.md`](CONTRIBUTING.md)
says why there's a DCO and no CLA.
