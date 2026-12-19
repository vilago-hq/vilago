# 3. We own the agent definition format

## Status

**Accepted** (owner, 2026-09-12). Not implemented — today an `Instance` is four
fields (human, agent, account, address) and every agent is rendered from one
shared `prompts/system.md` with its name substituted, so the agents in a room
differ only by name and mailbox. Amended 2026-09-15 with self-editing; see
below.

## Context

n-way owns no definition format, deliberately and correctly. Its agents run as
`claude -p --agent <id>`, so Claude Code reads persona, model, tools and
permission mode from the `.md` itself. Its conventions say so plainly: *"Agent
definitions are Claude Code's, not ours… Never add a frontmatter key CC does not
define"*, and *"If something about an agent needs a Go change, that is a bug."*
Adding a second format there would have been pure cost.

**That option is not available here, and it is multi-provider that removes it.**
A routed agent — OpenRouter, or any direct API — has no process and no file for
anyone to read. Codex reads something of its own. So "the runtime will pick it
up" describes exactly one of our three runtimes.

The alternative to owning one is that **an agent's persona, model, tools and
effort are defined in whichever place the runtime happens to look** — which
means the same agent is a different agent depending on where it runs, for no
reason a person can see. That is the per-transport tool surface bug
(`docs/architecture.md` §4) one level up, and it fails the same way.

There is also no cross-vendor convention to adopt instead. `AGENTS.md`,
`.cursorrules` and the rest are not one thing, and n-way measured that directly
when asking whether a repo's own instructions could be relied on to load.

## Decision

**Vilago owns the agent definition format, and projects it into every
runtime** — exactly as the tool registry is owned once and projected into MCP
or an in-process loop.

A definition carries:

- **identity** — id, display name, role (PA or agent);
- **persona** — the preamble: who this agent is and who it is for;
- **model preference**, and what to fall back to when that model is
  unavailable or the subscription is spent;
- **effort**, where the runtime has such a concept;
- **tool grants** — which of the registry's tools this agent may call;
- **continuity pointers** — the repo briefs and standing instructions the agent
  should load at every start (see the continuity series in
  `docs/feature-map.md` §1e; #1206's point is that the definition is *the only
  channel loaded at every start*, and ADR 0006 says where the briefs and digests
  it points at actually live).

**Projection, not translation.** A Claude Code adapter generates the `.md` it
needs and hands it to `--agent`; a routed adapter renders a system prompt and a
tool schema list. Neither is the source of truth, and neither may carry a field
the definition does not.

**A definition is a template; an instance is a contact.** Keep n-way's
distinction, which it records as one that gets conflated repeatedly — including
by code working on the code that depends on it. One definition may produce
several instances; the instance owns the account, the workspace and the memory.

## Amendment (owner, 2026-09-15): an agent may edit part of its own definition

The owner asked for this directly, and it is right: an agent that learns what it
is for should be able to write that down. But a definition is not one thing, and
the parts differ enormously in what editing them means.

| field | the agent may | why |
| --- | --- | --- |
| persona | **edit** | self-description, and the point of the request |
| continuity pointers | **edit** | its own standing notes, loaded at every start |
| model, effort | **request** | real cost; the owner approves, as with `create_agent` |
| display name | **request** | the room identifies it by this |
| **tool grants** | **never** | an agent granting itself a tool defeats the grant |
| id, account, address | **never** | harness-owned identity, and ADR 0001 §7's whole basis |

**The tool-grants line is the one that matters.** Everything above it is an
agent describing itself; that one is an agent expanding its own authority, which
is a different act wearing the same clothes. This ADR already says tool grants
"become ours to enforce" because n-way MEASURED that `--allowedTools` is inert
under `bypassPermissions` — a definition an agent can widen would give that back
for nothing.

**Where it lives.** `h/<human>/<agent>/definition.toml`, beside `memory.jsonl`.
Instance scope, so it follows the agent between rooms and between providers,
which is what "projected into every runtime" means in practice. The soul is
`soul.md` beside it (#660): Markdown in a file of its own rather than a TOML
string, because its person edits it whole, as text.

**Two things this needs, or self-editing goes wrong quietly.**

*Drift has to be visible.* An agent that rewrites its persona a dozen times
becomes something nobody chose, one reasonable-looking edit at a time. `vilago
prompt <agent>` already renders what an agent is told and becomes the way to
check; an edit lands on the timeline, so "when did scout start describing itself
as the deploy one" has an answer.

*Memory and the definition are different acts.* Memory is what an agent learned;
the definition is what it is. With both writable a weak model will use whichever
it reached for first — the same failure as the `shared` flag in ADR 0006, and
the same answer: the tool descriptions have to make the distinction do work.

## Rejected alternatives

**R1 — Keep delegating to Claude Code.** Free, and correct for a single-runtime
system. Rejected because it cannot describe a routed agent at all, and a fallback
of "routed agents get a lesser definition" makes capability depend on runtime
rather than on intent.

**R2 — Per-runtime definitions.** Let each adapter own its own file. Rejected
for the same reason the tool surface is not per-transport: two agents in one room
would differ in ways nobody can see, and a change to an agent would have to be
made in as many places as it has runtimes.

**R3 — Adopt an existing convention.** There isn't one. Picking any single
vendor's file format re-creates R1 with an extra step.

**R4 — Own the format but let the runtime override it.** Rejected as the
default: n-way's ADR 0006 allows runtime overrides for model and effort and that
is a *runtime* concern, which stays. What must not happen is a runtime supplying
persona or tool grants the definition did not.

## Consequences

- **Tool grants become ours to enforce.** They were never really Claude Code's:
  n-way MEASURED that `--allowedTools` is inert under `bypassPermissions`, so the
  only thing that ever bounded an agent's tools was the definition's own list.
  Here the registry enforces it, on every runtime, which is strictly better than
  hoping a flag holds.
- **The catalog is ours to carry.** n-way ships 154 embedded personas that a
  definition can be written from. Porting them means porting them into this
  format.
- **Authoring an agent becomes a harness feature**, not a matter of dropping a
  file in `~/.claude/agents/`. That is a loss — n-way's approach is genuinely
  lighter — and it is the price of the same agent behaving the same way on three
  runtimes.
- **A migration path for people who already have Claude Code agents** is worth
  having: read an existing `.md` and produce a definition from it, once.
