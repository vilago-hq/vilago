# 12. The one way in

## Status

**Accepted** (owner, 2026-10-18, approving the LLD for #1023,
`docs/designs/2026-10-18-pebble-ring-lld.md`). Built in #1023's second PR.

## Context

Until #1023 the harness only reached out: IMAP and SMTP to chatmail, HTTPS to
the model APIs. `deploy/compose.yaml` said so: "Nothing here should ever grow a
`ports:` block — if it does, something has started listening and that is a
decision, not a detail."

A Pebble Index ring's phone app delivers each voice note by `POST`ing it to a
URL the person gives it. It never retries, and it can't reach anything that
isn't listening. So the ring needs a listener, which makes it the harness's
first inbound endpoint.

## Decision

The harness takes inbound requests **on one route only**:
`POST /pebble/<token>`.

- **Off unless an install turns it on.** `VILAGO_PEBBLE_URL` must be the door's
  public `https://` address. It's an environment variable, not `config.toml`,
  so an older build rolled back to still starts.
- **One secret link per person.** The token is 32 random bytes. Only its
  SHA-256 is kept, in a 0600 file in the home that no turn is granted. It is
  checked in constant time, before a byte of the body is read. Every failure
  gets the same `401`. New link replaces it at once; Disconnect ends it.
- **The transcript is kept, and the audio never stored.** A recording with no
  transcript is decoded and heard in memory, then dropped.
- **Bounded:**
  - 4 connections;
  - headers within 10 s, the body within 60 s;
  - 8 MiB a body, 16 KiB of words;
  - 6 notes a minute and 60 an hour per person;
  - `multipart/form-data` only.
- **Nothing of the words or the link is logged.** A line names the person, the
  outcome and byte counts. Refused links are counted, and said at most once an
  hour.
- **Reached through Tailscale Funnel, with TLS ending on our own host.** The
  container publishes the port on the host's loopback only
  (`deploy/compose.pebble.yaml`).

**Any second inbound route needs its own decision.** It can't join this one.

## Alternatives

| | Who can read a transcript | What's new to run |
|---|---|---|
| **Funnel (chosen)** | nobody but us | nothing: tailscaled is on both hosts |
| Cloudflare Tunnel | Cloudflare: TLS ends at its edge | cloudflared and a tunnel token |
| A relay on the droplet, polled | the droplet, and Cloudflare in front of it | a new service; notes arrive late |
| A router port forward | nobody but us | a router rule, dynamic DNS and certificates; it shows the house's IP |

## Consequences

- **A leaked link is the person speaking, with a smaller grant** (Yuki,
  2026-10-18). A ring note's turn, and every job or task it starts or
  touches, runs reduced:
  - it can't read the person's mail, calendar or Bluesky, forget a memory,
    make a group or an image, like, DM, or install a tool; each says to ask
    in a typed message;
  - what it remembers is marked as a ring note's, and replaces only what a
    ring note kept (amended 2026-11-09, below);
  - it writes only into `ring/` in the agent's workspace, its HOME while it
    runs; the workspace, the room and the share folder it reads only, so
    nothing it leaves is taken as a later turn's own (a `.gitconfig` there
    runs on the next `git status`);
  - its commands have no network, no credential and none of the person's
    folders, and run only where the kernel can hold that (Landlock ABI 10;
    below it `run` is refused). Landlock alone lets MPTCP and ICMP through;
    the sandbox's socket filter (#1113) leaves such a command unix sockets
    only, and "no network" rests on both;
  - a Claude or Codex agent keeps only its file tools;
  - a Bluesky post is a plain one: a mention, a reply or a quote is looked
    up before the tap, so each is refused;
  - it still answers, keeps the person's tasks and their agents', calls the
    person and schedules jobs, and sends still wait for a yes (amended
    2026-11-26, below: they go at once);
  - a task for another person waits for the person's yes in their Tasks app
    (Yuki: "Ask me first"), and nothing reaches the other person before it; it
    doesn't ask another person's agent, or reopen a task the person gave;
  - its CLI runs in a throwaway copy of its config folder, in a fresh session
    kept by no one, so nothing it leaves there reaches a later turn.

  A job it schedules is marked in the job, and the job's rows step runs as
  the job. A task row it raises or touches is marked in `tasks-reduced.jsonl`;
  a repeat, a child, or a row waiting on one inherits it, and so does what a
  later message's rows step raises when it is shown the note's line. Neither
  mark is ever cleared. What else limits it:
  - one tap makes a new link;
  - the link message is deleted once the ring has used it;
  - a ring turn is not a typed message, so the standing yes, the Claude and
    Codex sign-ins and the invite still want one.
- **What a note leaves behind.** Its words stay in the chat, marked as from the
  ring, and later turns read them there. Files it writes are not taken as
  instructions: Claude reads no `CLAUDE.md`, and Codex no `AGENTS.md`, from a
  workspace.
- **Rolling back past the grant leaves the door at full grant.** An older build
  ignores both marks: turn the door off, and delete the jobs ring notes made,
  before rolling back that far, or they fire at full grant.
- **What is left.**
  - A call rung from a ring note's job runs the whole voice turn at full
    grant, the person's mail, calendar and Bluesky reads included: the person
    is on the phone, and Yuki allows calls.
  - Files in `ring/` carry no ring label: a later turn that reads them reads
    the ring's words as a file's.
  - A row's pointer is copied into the inbox of an agent it is handed to.
- **Host names become public.** The host's name (`<host>.<tailnet>.ts.net`)
  appears in public certificate-transparency logs. The tailnet itself does not.
- **The door depends on Funnel.** If Funnel goes away, the listener stays as it
  is, and only the way in changes.
- **A flood can turn notes away.** There is no per-address limit behind Funnel.
  Connections without a link wait for their headers among 64, apart from the 4
  that read bodies, so it takes a large flood; the app doesn't retry what it
  sends into one.
- **Turning it off** is `tailscale funnel --https=443 off` and a run without
  the override.

## Amendment, 2026-11-09 (#1508): a ring note remembers

Yuki asked for it after the ring refused "remember I parked at h5" on
2026-11-09, and two Team Snap renewal notes on 2026-10-20, until he typed
them. Remembering was one of the three things #1023 was for.

- `remember` moves from `REDUCED_REFUSES` to `REDUCED_ALLOWS`. `forget`
  stays refused.
- A memory kept on a reduced turn carries `ring: true` in its provenance,
  written with it (ADR 0001 §8). The paste at the top of a turn and
  `recall` say "from a ring note" beside it, as the note's words in the
  chat say they were spoken into the ring.
- A ring note replaces only a memory a ring note kept. Replacing a typed one
  takes it back, which is `forget`'s.

**What a leaked link can now do** is add memories, each marked, each
answered in the chat the note lands in, and each shown in the agent's other
chats where its memory is. It can't take back or replace a typed one. It
can crowd one out of the paste at the top of a turn, though: past 8
memories the paste sends the 5 best matches, newest first on a tie, so a
run of ring memories can push a typed one out. `recall` still finds it
(#1509 review, N1).

**Not chosen:** a tap before the memory is kept. It puts back the step the
ring is there to skip, and a memory tapped through is no stronger than the
note's words in the chat.

**Rolling back past it:** an older build reads the mark and ignores it, so
a ring note's memories are shown unmarked, and a ring note can't remember.
**A `forget` on the older build drops every mark** (#1509 review, F1): it
rewrites `memory.jsonl` through the old `Record`, which has no `ring`. So
those memories stay unmarked after rolling forward, show as typed, and a
ring note can no longer replace them.

## Amendment, 2026-11-26 (#2060): a ring note's sends go at once

The person decided it on 26 Nov, on a card on #2047: "Ring notes send at
once too." Since #2036 their own agents send mail and write their Bluesky
with no card when they ask. #2047 kept a ring note's sends as a card, from
"sends still wait for a yes" above. That goes.

- A ring note's `send_mail` and its plain `bluesky_post`, and those of a job
  or a row it started, go as a typed request's do: recorded as allowed at
  once, carried out by the harness, and said in the chat (`go_now`).
- Everything else above stays. It reads none of the person's mail, calendar
  or Bluesky. A post is a plain one, with no mention, reply or quote. It
  can't like, DM, use a connection, or reach the network from a command. A
  task for another person waits for the person's yes. The reply-job draft
  (#2019) keeps its card, as on every turn, a quiet run sends only after its
  news, and money still asks.

**What a leaked link can now do** is send mail as the person, to anyone,
and post plain text on their Bluesky, with nothing asked first. Each send is
kept, and its outcome is said in the chat the note lands in, the person's
own one-to-one with the agent they picked. It still can't read their mail,
so it can't send on what's in it, and a post can't name or answer anyone.

**Not chosen:** keeping the card for a ring note alone. The person chose no
card for every send but money, and a card puts back the step the ring is
there to skip.

**Rolling back past it:** an older build asks again on a ring note's sends.
What this one recorded as allowed is carried out there too, as a typed
request's has been since #2036.
