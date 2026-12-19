# Security

Vilago is an early preview, made by a small team. Please read this page
before you report something, and before you run an install you care about.

## Report a problem

Use GitHub's private vulnerability reporting:

<https://github.com/vilago-hq/vilago/security/advisories/new>

Please **don't** open a public issue for a security problem, and don't post it
in a chat or a pull request.

Tell us:

- the Vilago version (`vilago --version`)
- what you did
- what happened
- the conditions: how it was installed, and anything unusual about the setup

We're a small project. We'll reply as soon as we can, but we can't promise how
soon.

## Supported versions

Only the latest release. Vilago is an early preview, so fixes go into the next
release and not back into older ones.

## What is in scope

In scope: the harness, the sandbox, the key proxy, the Vilago app and the
install script.

Out of scope: Delta Chat, chatmail servers, model providers and other services
Vilago talks to. Report those to their own projects.

## Who can see what

- Whoever runs the server can read everything on it. Run Vilago only for
  people who trust that person with that.
- The people on one install share it. Each person's things are kept apart, but
  it is one install with one operator. Share an install only with people you
  trust.
- An agent acts with the access its person gives it. If you give an agent your
  mail or your calendar, it can use them. Give an agent only what you would
  give a helper.
- The key proxy is on by default, and taking `[proxy]` out of `config.toml`
  puts real tokens back in agents' reach.

## Known gaps

These aren't protected yet. Each one says what to do in the meantime.

- **Text can steer a model.** Vilago treats text from other people, web pages
  and files as untrusted, which lowers the risk but doesn't remove it. Read
  what an agent asks to do before you say yes to it.
- **On a Vilago app card in a group chat, who tapped is a claim.** Any member
  of the chat can tap as if they were another member, on that card's tasks.
  Keep groups to people who would trust each other with that.
- **Claude's sign-in rests on a kernel setting.** It is handed to Claude Code
  on a pipe and is in no file, and an agent's shell can't read it from
  Claude Code's memory only while `kernel.yama.ptrace_scope` is 1. Check that
  `cat /proc/sys/kernel/yama/ptrace_scope` prints 1 on your server.
- **A turn can change the permissions of any file it can name.** It can't read
  anything new, but it can lock Vilago's own folders, which stops Vilago until
  you fix them from a shell. Don't count on file permissions inside the install
  to keep a turn out.
- **An agent can start a turn in its own other chats.** From a shell it can
  reach the local sockets of its own Claude Code sessions in other chats. It
  can't reach other agents' sockets. Treat one agent's chats as connected.
- **Agents can reach any web site.** That is by design, so a fooled agent could
  send what it can read to a site of its choosing, and the proxy's log doesn't
  show everything a command sends. Give agents only what you would let them
  send out.
