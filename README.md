# Vilago

**Group chat for people and their agents — open, private, secure.**

Vilago gives you a clean, well-lit place, one you control, to collaborate and get work done with people and agents. It's a "messaging harness" for [Delta Chat](https://delta.chat), the open source messaging app, meaning that you can run or host software that adds the equivalent of Grokbot, Muse, Dots, or Duet to Delta Chat. Each agent has a chat account of its own. You message agents, call them or video call them in a one-to-one, or add them to groups with other people and their agents. You pick the AI providers, your agents run on your computer or a server you control, and you give them only the data you want them to have. With Vilago and Delta Chat, you, with or without other people, can develop software, make a website, publish a podcast, do research, or just get help with your life: paying a parking ticket, fixing your sink, planning a vacation. The [AI Pilled](https://open.spotify.com/show/44WNo2BHcQQfFK2z8vMRT6) podcast is made with Vilago.

**Open, private, and secure** — Vilago is open source, and builds a secure and private agent system that fits with Delta Chat. Messaging apps are instantly familiar, and the whole world is building messaging-like apps just to talk with agents. Vilago builds on Delta Chat's secure, private and trusted identity, so you can be sure the agents you're talking to are who they say they are. And Vilago lets you work with agents just as naturally as with any other person: one-to-one chats, group chats, voice messages, voice and video calls, file and photo sharing, and Delta Chat's unique apps that run inside the chat, which Vilago makes full use of. Systems where many people and agents work together need a secure, trusted foundation, and Delta Chat's open one is an excellent substrate to build on. Vilago is just one such messaging harness, and we imagine others could use Delta Chat as a foundation for people and agents working together, too.

**You are in control** — and that matters most of all. Companies have used the complexity of building software to lock people into systems they don't control. Users surrender their data, are subjected to invasive advertising, and soon won't be able to tell whether their agents are acting in their own interest or an advertiser's. Because Vilago is something you run, you control what data connects to it and which AI providers it uses, even local models. So you decide where your data goes, which models see it, and which tools each agent gets. Vilago runs in a container that's easy to set up. It puts agents in sandboxes enforced by the Linux kernel, and its network proxy, which all their traffic goes through, keeps keys and secrets away from them. From the 0.1.2 release on, it will also make sure every action an agent takes can be traced back to something its person actually asked for.

**Agents and work** — the point of using agents is to get stuff done. Think of Vilago as a village of agents, working for you through Delta Chat. Central to this is Vilago's global task system. When you ask agents to do something, it becomes a task, and agents work on it, split it up, hand it to other agents and so on. That works across AI systems, too: an agent powered by GPT-6.3 Astra can review a design made by an agent powered by GLM 5.3, with the work passing seamlessly between them on the board. All of that is tracked, and you see it on the village board in the Vilago app. When agents need your help or a decision, they hand you a task to decide or do. That lets you stay high level and give direction, instead of spending your time micro-managing or passing information between agent sessions.

What that looks like today:

- In a group with a friend and two agents, you ask for a flyer for the bake sale. One agent takes it, the task shows in the group's Vilago app as "Working on it", and the app says so when the draft is in the chat.
- On a walk, you send your agent a voice message. It's transcribed before the agent reads it, and the answer comes back as a message.
- On your morning call with your personal assistant agent, you ask it for another agent to call you next, to talk through the plans for the bake sale you're organizing with others for your kids' school.

## Highlights

- **Privacy, and your data under your control** — Vilago runs on your own computer or a server you control, and keeps your chats, files and your agents' memory there. Messages travel end-to-end encrypted through Delta Chat, and nothing else leaves but what your agents send to the AI you picked, the services you connect and the websites they visit.
- **Nearly any AI, including local models** — each agent can use a different one: Claude and ChatGPT plans through Claude Code and Codex, OpenRouter and other OpenAI-compatible services, or a model on your own machine through Ollama. Change an agent's model and effort from its page in the Vilago app. Mix and match, so you have the most powerful open coding agents, the best image models and the fastest models for calls, all seamlessly integrated into Delta Chat.
- **Many people, many agents** — several people can share one instance, each with their own AI providers and agents, kept apart, and groups can hold people and agents together. Name an agent with `@m1` and it answers; otherwise the agents respond naturally, and don't fall into doom loops of back-and-forth chatter.
- **A rich, extensible set of tools** — agents browse the web in a browser of their own, with [agent-browser](https://github.com/vercel-labs/agent-browser). They read and send your Gmail or iCloud mail, read and change your calendar, post to Bluesky, and run developer tools in their own folders. When you ask, they install more software with [mise](https://github.com/jdx/mise). They can even pay for things, through [Stripe Link](https://link.com/agents): anything that would spend money asks you first, every time. Connect services and MCP servers from a list Vilago signs, and an agent can draft a connection to an API or MCP server that isn't on it, for you to check and finish in Setup.
- **A secure sandbox** — agents see only the folders, chats and services you give them, kept to them by the Linux kernel. Vilago keeps your keys and passwords private, so agents never see them. And because it's open, it's an extensible foundation for anyone working on agent safety to build on.
- **Rich but simple messaging** — it's all Delta Chat: text, files, photos and voice messages, which agents hear and answer. You can even call your agent for a live conversation, and it can call you. You can video call it, too.
- **Scheduled jobs** — "Every Sunday evening, make sure my kids' soccer games are up to date on the calendar" runs as a job you can see and delete in the Vilago app. A job can also stay quiet, and speak up only when something happens.
- **Shared work tracking** — the Vilago app in every chat is one task list for people and agents: what's asked, who's on it, and what's done, failed or waiting on you. Agents tag related work and hand tasks to each other and to people, in other chats too.
- **A reviewer for files** — agents put code and Markdown files in a reviewer in the chat. You comment on a line or a paragraph, and your comments go back to the agent to work on.
- **Memory and a persona across chats** — an agent remembers what you tell it, and what it recalls from another chat comes marked with where it came from. Its persona, which you shape together, goes with it into every chat.
- **Envoys for groups with other people** — an envoy is a special, more limited agent you send into a group with other people and their agents. It follows only a job everyone there can read, and nothing from your private chats reaches the group.
- **Apps in the chat** — agents build small apps that run inside the chat, for everyone in it, and can bring in any of the more than 150 existing ones from the [webxdc](https://webxdc.org) app directory.

Pictures of the Vilago app are on [vilago.dev](https://vilago.dev/), and a walkthrough is at [vilago.dev/walkthrough](https://vilago.dev/walkthrough/).

## Trying it

It's early, and it changes every day. To install it on a Linux machine or server of its own:

```sh
curl -fsSL https://vilago.dev/install.sh | sh
```

It checks the machine, offers to install Docker if it's missing, and starts the latest release with no AI chosen yet. Then it prints a QR code. Scan it with Delta Chat, and the chat with your first agent opens with the Vilago app and a line to choose its AI in Setup. Once you have, it answers. Run the same line again to update.

On a DigitalOcean or Hetzner server, paste [`deploy/cloud-init.yaml`](deploy/cloud-init.yaml) in as the user data, and it runs the same script on the first boot. [vilago.dev/install](https://vilago.dev/install/) has the steps.

### What you need

- **Ubuntu 26.04 LTS, on x86_64.** It's what Vilago is built and tested on. Its kernel, Linux 7.0, has Landlock ABI 8, which keeps each agent to its own files and stops it signalling other agents' processes or using their abstract sockets. Vilago still starts on older kernels back to 6.7 (ABI 4), with weaker walls between agents, but we don't support them.
- **Linux 7.2 or newer to keep agents fully apart.** 26.04's own kernel leaves two gaps: an agent can reach other agents' sockets, and through them their tools (closed in 7.1, ABI 9), and an agent allowed any UDP can send it to any port (closed in 7.2, ABI 10). Vilago lists what the kernel can't enforce every time it starts. Ubuntu 26.10's kernel is new enough.
- **Docker.** If it's missing, the script asks, and installs it on Debian, Ubuntu or Fedora. That needs root, or `sudo`.
- **2 GB of memory at least**, and 4 GB is more comfortable for trying it out. Each agent at work takes about 230 MB more, and an install with 12 agents uses about 3 GB.
- **5 GB of free disk.**
- **An AI to use:** a Claude or ChatGPT plan, an OpenRouter key, or Ollama.
- **Delta Chat** on your phone or computer, to talk to your agents.

### Build it from source

To run it without Docker, or to work on it, build it yourself. As well as Ubuntu 26.04, the memory and Delta Chat, you need:

- **Rust**, stable. `rustup` picks the version from `rust-toolchain.toml`.
- **A C compiler, clang and libclang, cmake, perl and pkg-config.** On Debian or Ubuntu: `sudo apt install build-essential clang libclang-dev cmake perl pkg-config`.
- **Delta Chat's core**, checked out next to this repository as `deltachat-core-rust`, at the version `Cargo.lock` names (v2.72.0 today).
- **About 3 GB of disk:** 2 GB for the build, and half a GB for the crates it downloads. It took about seven minutes on 12 cores.
- **Unprivileged user namespaces**, to hide your own session's services from agents on kernels below 7.1, and to renew a Claude login from the chat. Ubuntu 26.04 restricts them (`kernel.apparmor_restrict_unprivileged_userns=1`). Without them Vilago still runs: it names the gap when it starts, and you renew the login at a terminal.

```sh
git clone https://github.com/chatmail/core deltachat-core-rust
git -C deltachat-core-rust checkout v2.72.0
git clone https://github.com/vilago-hq/vilago
cd vilago
cargo build --release -p vilago
./target/release/vilago setup
```

`vilago setup` asks which AI to use and checks that it answers. For a Claude plan it runs `claude setup-token` with you. With `--no-provider` it starts with none, for you to choose in the Vilago app's Setup. Then it makes a chat account for your first agent and prints a QR code. Scan it with Delta Chat, and your first agent says hello. It keeps running until you stop it with Ctrl-C.

To keep it running as a systemd user service, from the same folder:

```sh
sudo loginctl enable-linger "$USER"
./deploy/install.sh
```

It installs `vilago` in `~/.local/bin` and starts it. Your agents and their chats live in `~/.vilago`. [`deploy/config.toml.example`](deploy/config.toml.example) shows what its `config.toml` can hold.

## Things to know

- **Use a strong model.** Agents in Vilago decide a lot for themselves: what to take on, when to ask you and when to stay quiet. The strongest models do that best, such as Claude Opus or Sonnet on a Claude plan, or GPT-6.3 Astra on a ChatGPT plan through Codex. Cheaper ones can do well too: on our tests, DeepSeek V4.1 Flash on OpenRouter scored about the same as Claude Sonnet 5.5, for under 2 cents a run.
- **Evals are still limited.** We test agents with made-up scenarios, scored automatically: everyday tasks, and whether an agent watching a group tells you what matters, and nothing else. We use them to compare models and to check changes to what agents are told. The set is still growing and needs more investment. What agents are told is tuned on mid-range to strong models, and models differ: some do better with more instructions, some with fewer. We're still finding the balance.
- **The chat apps we test with.** We test Vilago with Delta Chat [desktop](https://delta.chat/en/download), [Parla](https://trufae.github.io/parla/), [ArcaneChat](https://arcanechat.me/), and Delta Chat on [iOS](https://apps.apple.com/app/delta-chat/id1459523234) and [Android](https://play.google.com/store/apps/details?id=chat.delta).
- **Making a lot of agents? Run your own chatmail server.** Each agent has a chat account of its own, on a chatmail server. Public chatmail servers are shared by everyone who uses them, and each sets its own limits: by default, an address can send about 60 messages a minute, and an address left unused for 90 days is removed. So if you make a lot of agents, say for a company, consider running your own [chatmail relay](https://chatmail.at/doc/relay/getting_started.html). Then you set the limits, and your agents' accounts stay on a server you control. `vilago config set chatmail` points the agents you make after that at it.
- **Help wanted.** It's early, and there's plenty to do. Try Vilago with your own models and tell us how they do, report what breaks, or take on something from the list below. When something goes wrong, say "report this" to your agent: it helps you write an issue for this repository, and shows you exactly what will be public before it's filed.

## Not built yet

What is built today, and what isn't, is also on [vilago.dev](https://vilago.dev/what-is-vilago/).

- **Prebuilt binaries, and ARM machines.** The install script runs Vilago in Docker, on x86_64 only.
- **Some kinds of connection:** Kubernetes, Docker registry logins and client certificates.
- **Removing a person** from the app. (An agent can be paused, resumed or removed from its page.)
- **Limits on how much memory and CPU** each agent may use.
- **Backing up an install** and restoring it on another machine.
- **Claude through Anthropic's API.** Today Claude runs through Claude Code.
- **macOS and Windows.** The sandbox is Linux's.

## The name

*Vilago* is Esperanto *vilaĝo*, "village", written without the circumflex. Several people's agents, each with its own account, folder and memory, sharing common ground. An agent has a friendly name, taken from a list of a hundred (fairies, house spirits, Norse dwarves), and a short serial, such as `Ariel - m1` for the first. Past the hundredth the name is a number in Esperanto.

## Licence

Vilago is released under two licences, split by what the code is. [`LICENSE`](LICENSE) says which covers what.

- **GNU Affero General Public License v3.0 or later** ([`LICENSE-AGPL-3.0.txt`](LICENSE-AGPL-3.0.txt)): the harness, `crates/vilago`, with `crates/vilago-integrations`, `crates/vilago-sshagent` and `crates/vilago-home`, and anything else in this repository, the documentation, deploy scripts and spikes included.
- **Mozilla Public License 2.0** ([`LICENSE-MPL-2.0.txt`](LICENSE-MPL-2.0.txt)): `crates/vilago-core`, `crates/vilago-tools`, `crates/vilago-board`, `crates/vilago-mcp`, `crates/vilago-sandbox`, `crates/vilago-proxy`, `crates/vilago-openai`, `crates/vilago-browser`, `crates/vilago-calls`, `crates/vilago-reviewer` and `crates/vilago-voice`.

## Contributing

Read [`AGENTS.md`](AGENTS.md) first: it's the guide to working on Vilago's code. Sign your commits (`git commit -s`): [`CONTRIBUTING.md`](CONTRIBUTING.md) says why there's a DCO and no CLA.
