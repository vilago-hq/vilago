# 7. Calls, and what carries the audio

## Status

**Proposed** (2026-09-18). Nothing here is built.

**§1 was reversed the same day, by measurement.** It first decided that the
harness relays signaling and carries no audio. A day of live calls proved every
step of that relay works — and then proved it can never carry a call, because
Delta Chat's calls are a closed protocol between Delta Chat peers. §1 now
records the reversal and what replaces it; R1 is no longer an alternative, it is
the decision. This is a revision of a *proposal* rather than the superseding of
an accepted one, which is why the section is rewritten in place instead of being
struck through — the same treatment ADR 0002 §1 had.

The evidence comes in three grades and they differ sharply, so each claim below
is one of them:

- **Read here** — everything about dc-core is read from the pinned source at
  `~/src/deltachat-core-rust`, release `v2.72.0` (`7411de1`), cited by file
  and line. Re-anchored 2026-12-19 from `de6f469` (`v2.63.0`; before that
  `322dd11`, `2.60.0-dev`): the lines moved and the code they cite did not.
  Two cites that had not pointed at their function (`who_can_call_me`,
  `ice_servers`) now do. It is what the code does, not what a release note
  says.
- **Vendor-documented** — everything about the realtime API is OpenAI's own
  documentation, read 2026-09-18. Nobody here has run a line of it.
- **Was assumed, now measured** — the one thing the whole design rested on,
  named in §1, was measured on 2026-09-18 and holds:
  [spike](../spikes/2026-09-18-call-offer.md).

## Context

### The person's end is already built

Delta Chat has one-to-one audio and video calls as a standard feature since the
2026-05 release — not experimental, nothing to enable, a 📞 button in every 1:1
chat on Android, iOS, desktop and Ubuntu Touch. So the part that would usually
be most of the work — a client, ringing, the OS permission prompts in front of a
microphone — is shipped, by somebody else, on every platform a person here uses.

What is missing is only that nothing answers.

### dc-core does signaling, and deliberately nothing else

`src/calls.rs` sends three kinds of message and stores two opaque strings:

- `place_outgoing_call(chat_id, place_call_info, has_video_initially)` (`:234`)
  sends a `Viewtype::Call` message carrying `place_call_info` in
  `Param::WebrtcRoom`.
- `accept_incoming_call(call_id, accept_call_info)` (`:270`) sends a hidden
  `CallAccepted` message quoting the call, carrying `accept_call_info` in
  `Param::WebrtcAccepted`.
- `end_call(call_id)` (`:313`) sends `CallEnded`.

The strings are never parsed. dc-core rings, times out, and tracks state; the
peer connection belongs to whoever is at each end. Both strings arrive intact in
the events: `IncomingCall` carries `place_call_info` and `has_video`
(`src/events/payload.rs:402`), `OutgoingCallAccepted` carries
`accept_call_info` (`:424`).

Four constraints come with it, all read rather than assumed:

- **1:1 only.** `ensure!(chat.typ == Chattype::Single)` (`src/calls.rs:243`).
  There are no group calls to build against.
- **A 120-second ring window.** `RINGING_SECONDS` (`:38`), enforced on both
  ends.
- **`who_can_call_me` gates the event itself** (`:402`, `:782`). Under the
  default `Contacts`, a contact request produces no `IncomingCall` at all —
  which is the `Blocked::Request` trap in `AGENTS.md` arriving through a new
  door.
- **TURN credentials come from the chatmail server** over IMAP METADATA, exposed
  as `ice_servers()` (`:746`), for whichever end needs a relay.

**The old Jitsi-style mechanism is gone.** There is no `videochat.rs` and no
`WebrtcInstance` config in this version; `Param::WebrtcRoom` has been reused for
the new signaling. Anything describing a room URL both sides open is stale, and
reaching for it would be reaching for code that no longer exists.

### What a realtime vendor offers

Vendor-documented, OpenAI, 2026-09-18:

- `POST /v1/realtime/calls` with the standard API key and a multipart body of
  `sdp` plus a `session` object returns the SDP answer as the body, and the call
  id in the `Location` header.
- `wss://api.openai.com/v1/realtime?call_id=<id>` is a second connection for the
  server that created the call: session configuration, transcripts in both
  directions, and function calls. It must use the same key that created the
  call — a call created with an ephemeral key returns 404 `call_id_not_found`.
- Video input is accepted on that path, **H.264 only**. Audio is Opus.
- Interruption is decided by server-side voice activity detection, inside the
  audio path.

### Why this is an ADR and not a row in the feature map

Three things here are expensive to retrofit and none of them is visible from a
feature list.

**It bends decision 1.** `docs/architecture.md` §1 says the harness owns the
conversation, not the vendor. For the duration of a call the vendor holds the
live state and we cannot move it. §4 already carries one honest caveat of this
shape for the routed window; this is a second, and it should be written down
before it is discovered.

**Turn-taking stops being ours.** The ring, the pointer, the walk and the brake
are the most designed part of this system, and on a call none of them runs.
Interruption happens 200 ms at a time in the audio path, and there is no seam in
it for a policy.

**It makes an unbuilt row a prerequisite.** A realtime session has neither a
window over the room nor a resumable backend session, so what an agent knows
when it picks up is whatever we seed. That is the digest — `docs/feature-map.md`
§1e, currently ⬜.

## Decision

### 1. The harness terminates WebRTC; a relay cannot carry the call

**The harness holds the peer connection with the person's client, speaks Delta
Chat's call protocol as a proper peer, and bridges audio to the vendor itself.**
Media is phone ↔ harness ↔ vendor. This reverses what this section decided
first, and the reversal is a measurement rather than a change of mind.

#### Why a relay is impossible rather than merely broken

Delta Chat's calls are a **closed protocol between Delta Chat peers**, layered
on WebRTC. Read in the shipped desktop bundle
(`/usr/lib/deltachat-desktop/app.asar`, 2026-09-18):

```js
this.iceTricklingDataChannel =
  this.peerConnection.createDataChannel("iceTrickling", { negotiated: true, id: 1 })
```

**`negotiated: true` is the whole story.** It means *assume the far end has
already created this same channel with this same id*: no handshake, no
discovery, no negotiation. Delta Chat opens channel 1, trickles its post-offer
ICE candidates into it, and sends mute state over a second channel the same way,
because on the other end of a Delta Chat call there is always another Delta Chat
that did exactly the same thing.

A model vendor's endpoint never is. It accepts the datachannel m-line and then
expects `oai-events` on it — a string that appears nowhere in Delta Chat's
bundle. Neither end can complete the other's protocol, and **nothing we build
changes that.**

> **Seen live before it was understood — [spike](../spikes/2026-09-18-call-relay.md).**
> A call from Delta Chat Desktop, in its own console: *"iceTricklingDataChannel
> open: sending buffered ICE candidates `Array [null]`"*, *"sending ICE
> candidate to remote peer `null`"*, *"mutedStateDataChannel closed"*, then
> twice `InvalidStateError: Failed to execute 'send' on 'RTCDataChannel':
> readyState is not 'open'`. Desktop survives the thrown errors and holds the
> connection; Android does not, and drops the call after about three seconds.
> Same cause, different error handling.

#### What being a peer requires, in full

**dc-core implements none of this.** It does signaling only — send, accept, end,
two opaque strings, four events, and `ice_servers()`. There is no WebRTC, no
data channel and no media anywhere in it; every client writes the peer side
itself. (`sdp = "0.17.1"` is declared in dc-core's `Cargo.toml` and used nowhere
in `src/`.) So there is nothing to reuse, and this is the whole of what we would
have to speak. Read from the shipped desktop bundle,
`/usr/lib/deltachat-desktop/app.asar`, 2026-09-18:

| channel | label | `id` | `negotiated` | payload |
|---|---|---|---|---|
| ICE trickling | `iceTrickling` | **1** | yes | one JSON ICE candidate per message, passed to `addIceCandidate` |
| Mute state | `mutedState` | **3** | yes | `{audioEnabled: bool, videoEnabled: bool}` |

Two behaviours come with them. Candidates gathered before the channel opens are
**buffered and flushed on open** (`iceTricklingBuffer`), so a peer that opens the
channel late loses nothing. And a malformed mute-state message is **logged and
ignored** — *"remote sent an invalid mutedState message"* — rather than being
fatal, which is the one piece of tolerance in the protocol.

That is the entire surface. Against a Rust WebRTC stack it is perhaps a day's
work, because `negotiated` channels with fixed ids are a first-class feature
there. The media path is the real cost, not this.

**It is also a compatibility burden we would own, and it is unusually
brittle.** These ids are hardcoded on both sides with no negotiation, so a
change upstream breaks interop *silently* — the same shape of failure this ADR
spent a day diagnosing, arriving from the other direction. The checkout this was
read against is a shallow clone of one commit, so nothing here can say whether
these values are new, stable, or about to move. Whatever implements them should
cite the bundle and the date in the code, so the next person knows what to
re-check.

#### What the relay proved on its way to being wrong

Keeping this because the reasoning is the useful part, and because every one of
these facts survives into the new design — the signaling path is unchanged, and
only who holds the peer connection moves.

- **`place_call_info` is a complete SDP offer** — 5,954 and 5,326 bytes, `v=0`,
  three m-lines under one BUNDLE, candidates inline, `a=setup:actpass`, Opus
  first with PCMU/PCMA behind it and H.264 among the video codecs
  ([spike](../spikes/2026-09-18-call-offer.md)).
- **The vendor answers it**, four times, `HTTP 201`, accepting all three m-lines
  and rejecting none, `a=setup:passive` and `a=ice-lite`.
- **The harness can relay that answer inside the ring window**, with 119–121
  seconds to spare.
- **Audio reached a phone.** Briefly, before the protocol mismatch ended it —
  but it reached it, which is the proof that the vendor's media is usable.
- **A browser holds the same call indefinitely** — 48 s receive-only, 45 s with
  audio `sendrecv` and a video m-line. So the vendor, our request shape and our
  answer handling are all sound; what fails is specific to Delta Chat's peer.

> **The hop is not reliably fast — and this survives the reversal.** The first
> sample read under two seconds and this section once concluded "ringing is not
> the binding constraint". A second sample was **110 seconds**, leaving 10 of
> the 120-second window, and it was not our side: IMAP comes up in 2.0s. The
> delay is the phone's transmission or the server's queue, and **the ring window
> is a real constraint** on a transport that can spend 90% of it before we see
> the offer.

#### What terminating WebRTC costs

**Less than first estimated, because the vendor leg is WebRTC too.** This
originally read that a codec, a resampler and a jitter buffer all arrive. They
do not, and the reason is the second decision below.

**We speak WebSocket to the vendor, not WebRTC — reversed a second time, on
2026-09-18, after it was built and run.**

It first read that leg B is a peer connection too, so audio forwards as RTP and
is never decoded: no codec, no resampler, no jitter buffer. That was true about
the cost and false about the reliability, and reliability wins.

> **WITHDRAWN on 2026-09-19 — the reason for this reversal was a bug in our ICE
> stack, and it is fixed.** See [the spike](../spikes/2026-09-19-thirty-seconds.md).
>
> `webrtc-ice 0.11` sends an RFC 7675 consent binding request only when the
> candidate pair *looks quiet*: `last_sent > keepalive_interval || last_received
> > keepalive_interval`. While audio flows in both directions neither clock ever
> exceeds the interval, so on a real call **no consent request is ever sent at
> all**, and the vendor's `a=ice-lite` endpoint ends the session at the
> thirty-second consent window with an SCTP ABORT, cause `User Initiated Abort`.
>
> MEASURED, same endpoint and evening: **Chrome sent 26 consent checks and was
> answered 26 times**; our peer sent 70 and was answered 0. With the cadence made
> unconditional and paced, a real Delta Chat call ran **110.6 seconds and ended
> because the caller hung up**.
>
> "Every WebRTC call is ended at ~30 seconds" was never true — the Chromium row
> of this section's own elimination table contradicted it, and it was written
> anyway.

**So leg B is a WebSocket and the audio is decoded.** Opus in from the caller
becomes PCM16 at 24 kHz for the vendor, and its PCM16 comes back as Opus for the
caller. That brings the codec, the resampler and the buffering this section
twice claimed to avoid. Leg A is untouched: it is WebRTC, it speaks Delta Chat's
protocol, and it works.

**The cost is real and is the price of a call that stays up.** A transport that
dies at thirty seconds is not a product at any price.

**So this decision is reversed a third time: leg B is WebRTC.**
On WebRTC the vendor sends `output_audio_buffer.cleared` and
`conversation.item.truncated` when the caller speaks over it, and stops its own
RTP — so barge-in costs us nothing, and nothing of ours keeps playing after the
caller cuts in.

**"And there is no echo" was wrong, and is corrected here.** What this transport
removes is echo of our own *queue* — audio we were still playing after the
vendor had moved on. It does nothing about the acoustic path, which is the
caller's speaker feeding the caller's microphone, and that is not ours to end
from this side. MEASURED on the first real call through the harness: the agent's
own voice came back and was transcribed as `"안돼!"` and `"Heiße."`, once making
it answer *"I didn't catch anything there."* Echo now also reaches the durable
record, because §4 writes the transcript and ADR 0008 §5 writes each utterance to
the room's timeline. The remedy is input processing at the vendor
(`noise_reduction: far_field`) and, if that is not enough, an echo canceller in
the bridge — not a property of the transport. On the WebSocket neither event is ever sent, we hold the
playout queue, and both have to be built by hand (§2 of
[the spike](../spikes/2026-09-19-thirty-seconds.md)). If the client difference
that provoked the abort is fixed, which it now is.

The WebSocket transport and its codec path stay in the spike as a working
fallback, and the decode/encode code is still wanted for whisper — but a call
does not need it.

What does arrive is a WebRTC stack. MEASURED 2026-09-18 on `webrtc 0.11`: **22
packages** and second copies of `sdp`, `der-parser`, `asn1-rs` and `base64`
beside the ones dc-core pins.

**Re-measured 2026-09-19 on `webrtc 0.17`, and it is better, not worse.**
Duplicated crates across the whole workspace go **57 → 53**: `sdp`,
`der-parser`, `asn1-rs`, `asn1-rs-derive` and `asn1-rs-impl` collapse to one
version each, and only `hashbrown` (0.15.4, 0.17.1) is newly split. The bump was
taken for `webrtc-ice 0.17.2`, which carries the upstream consent fix, and it
happens to retire most of what this paragraph was written to complain about.
A duplicated graph is the shape of a recorded failure here, so it is checked
rather than assumed.

**Latency is one extra network hop**, not a pipeline: forwarding a packet costs
a copy and a header rewrite. The thing to watch is not throughput but that media
never shares a task with anything that blocks, since a turn taking thirty
seconds must not stall packets.

It also buys three things the relay could not have. **Outbound calls become
possible** — §6's impossibility was that the vendor answers offers and does not
generate them; a harness that owns a peer connection generates its own.
**Tailscale and the local network become relevant**, because the phone↔harness
leg is ours to route. And **the audio is ours**, so a transcript no longer
depends on a control connection the vendor resets the moment a peer connects.

### 2. A call is a session, not a turn

`Runtime::ask` (`crates/vilago-core/src/runtime.rs:216`) takes a rendered
conversation and returns one answer. A call is minutes long, produces many
utterances, and is driven by the far end. Widening `Ask` to describe it would
make every existing adapter carry a shape it cannot satisfy, which is the
mistake §4 of the architecture warns about one level down — "the trait must not
assume a process" becomes "the trait must not assume a reply".

So calls get their own trait beside `Runtime`, and it must not assume:

- that the harness composes each message (the far end speaks whenever it likes);
- that there is one reply (there are many, and some are interrupted);
- that the harness holds the conversation during the session (it does not — §5).

What it does share is the tool surface. `ToolSurface::call`
(`runtime.rs:69`, implemented at `crates/vilago-tools/src/lib.rs:1720`) is
already transport-agnostic and lands in `Registry::call`, so ADR 0001 §7's
authority checks hold on this path with no new code. **That is not an
optimisation, it is the whole reason the registry sits below the transport
split**, and a call is the third transport proving it.

### 3. The voice model is the agent, with a narrowed tool set

The agent is a definition, an instance, a memory and a tool grant — not a model.
`config.toml` already puts different agents on different models. A call is a
third projection of the same definition, so the realtime model **is** the agent
for its duration: `session.instructions` from `system_prompt`
(`crates/vilago/src/main.rs:8948`), tools from `Surface::list()`, memory through
`recall` like anywhere else.

Two bounds on that, both of which follow from things already measured here:

**The tool set is narrow, and `run` is not in it.** A command with a 120-second
ceiling is fine in a work turn and unusable mid-sentence. The phases already
narrow their tools for exactly this reason — what a turn is told it can do is
the only lever that does not depend on the model choosing well — and a call is
the phase with the least tolerance for a slow call. What belongs: `recall`,
`room_tasks`, `assign_task`, and one escalation tool that runs a real turn on
the agent's own runtime for a question the voice model should not answer itself.

*Since #853:* the person's own mail and calendar too, read only --
`search_mail`, `read_mail` (cut at 2,000 characters on a call) and
`read_calendar`, which reads the last sync with no network and never syncs; a
call starts a sync when it is answered. *Since #892 PR 2:* the person's
Bluesky too -- `bluesky_read` and `bluesky_messages`, ten items each, shaped
for the ear (who and what they said, no counts or refs); their DMs on a call
rung in their one-to-one. And **every tool on a call is bounded**
(`CALL_TOOL_BUDGET`, 10 s) except `send_file`, the one write, with a sentence
the model can say when one runs past it. The writes stay with the summary turn.
**How mail is talked about** (Yuki, 2026-10-06): an inbox overview of the
latest 25 by sender and subject (counted, people named, newsletters lumped),
one email summarised when asked about, and read out in full only when the
caller asks for that -- in the call's instructions, and backed by the tools:
on a call `search_mail` lists 25 by default with no body lines.
(`assign_task` itself left the list on 2026-09-19; see `ON_A_CALL`.)

**Slow work becomes a row, out loud.** "I've raised that, it'll be in the chat"
is not a workaround for latency; it is what the board is for, and completion is
already a state transition rather than an answerable message.

**The identity cost, stated rather than discovered.** Persona is carried in the
prompt and survives the swap; capability does not. A person on a call hears the
same name and the same manner and has no way to tell that a different model is
behind it. This repo has already MEASURED the near version of this — Haiku
declares tool support and does not call one unprompted, so memory looks broken
rather than cheaper. The mitigation is the same one `WasRead` uses: the call's
timeline events record which model answered, so the question "why was it worse
on the phone" has an answer that is not a guess.

### 4. The call writes back into the agent's own history

When the call ends, its transcript is appended to
`h/<human>/<agent>/<conv>/<session>.jsonl` — the same file a routed chat turn
reads. Without this the agent contradicts in chat, confidently, what it agreed
to on the phone an hour earlier. That is not a new failure class: it is *a fact
attached to a session that another session cannot see*, which is the class
decision 2 exists to delete.

**No audio is stored.** The transcript is the record. Audio is a large, private
thing with no reader, and a recording nobody decided to make is worse than no
recording.

### 5. What the model is actually sent

`CONTEXT.md` says this differs by transport and that saying so plainly is the
point of the entry. For a call it is: the system prompt; a seed of prior context
that is the room's digest plus the last few exchanges; and then live audio,
with everything after the first second decided by the far end and the vendor.

The harness owns the **record** of a call and not its **loop**. If the session
drops mid-sentence it cannot be resumed on another vendor, and that is a real
limit of this transport rather than a gap to be closed later.

**The first words wait for the caller** (#1157). The seed still goes in the
moment the vendor's channel opens. The request to speak waits until the phone's
leg reports `connected`, plus `GREET_PAUSE` (1 s) for the phone's audio to
settle, such as a Bluetooth headset switching over. Before, an answered call,
whose vendor leg is built first, greeted a phone leg that could not carry it
yet, and the caller heard nothing. A phone leg not connected within
`GREET_AT_LATEST` (15 s) is greeted anyway, as before. Both moments are logged
on one clock.

One mechanic is unconfirmed and step 3 checks it: seeding user-role items before
the first response is documented, assistant-role items are not. If they are
refused, prior context folds into the instructions instead of alternating — a
change to rendering, not to this decision.

### 6. Outbound to the agent's own person, and counted

**Amended 2026-10-09 (#935).** This section read "Inbound only". Its reason
was a judgement, not an impossibility, and it named what had to come first:
"an outbound call is the one delivery that must not ship before the thing that
counts it." Yuki asked for calls the agent places (#935), and the count ships
with the first of them:

- **Who an agent may ring:** its own person, always from their one-to-one,
  with `call_person`, when one of these holds:
  - the person's own message there started the turn
    (`ToolCtx::their_message_here`);
  - **Amended 2026-12-21 (#2308).** The person handed this agent a task
    themselves, or one of their other agents handed it over in response
    to their own message, ring note or call in that agent's one-to-one,
    or the agent raised it for itself on those words. This includes tasks
    raised after hangup. The harness marks the
    creation or move that handed the task over. A second hand-off needs
    the person to ask again. A job, a work turn, a group or an envoy
    cannot pass on that permission.
  - a job they set up fired the turn, in any room (#935 1b). **Amended
    2026-10-31 (#1045; Yuki, 2026-10-13: "drop it for jobs"):** this read
    "a job they set up with `may_call`". Whether a job's turn rings is now
    what the job says it does ("check the price, and call me if it
    drops"), under the same guard below; `Schedule.may_call` is kept in the
    store and read by nothing. Never a job an envoy set up or a visitor
    asked for (#971), which are not theirs;
  - they turned on the agent's own `may_call` in `definition.toml`, with
    their yes (`edit_agent`), and then any of its turns may ring them.

  Their message in a group rings nobody: they ask in the one-to-one.
- **The count:** `calls.jsonl` (`vilago_core::callrequests`) holds:
  - every call asked for, including the task id when a task asked for it;
  - claimed before it rings (#878);
  - placed, with the `sent` line naming the call's message;
  - or refused, with why.
- **The guard** (Yuki, 2026-10-09; `callrequests::may_ring`, #935 1b):
  - no ringing 21:00–08:00 on the callee's clock (`Zones`), and no
    unattended call while their zone is unknown;
  - at most 3 calls a day per agent, counted from `calls.jsonl` on their
    day;
  - a call that would break either becomes a text line: the turn is told
    to say it instead, and the harness, checking again as it rings, sends
    the brief with why;
  - a call the person asks for in person, now, is exempt from quiet hours
    and the cap, and still counted. A task qualifies for that exemption
    when its work turn starts within ten minutes of the hand-off. A later
    start keeps the request subject to quiet hours and the daily cap.
- **A task's "call me when it is done"** (#935 piece 3): the person asks
  for it in their one-to-one, as the agent raises the row (`take_on` and
  `assign_task`, `call_when_done`; kept on `ForWhom::Person`, never handed
  on). When an agent ends the row, their agent rings them beside #931's
  line, under the guard above. The line stays the written record, so a call
  that is held or not picked up sends nothing more (`Asked::written`).
- **How long:** 10 minutes (`PLACED_LIMIT`). The agent is told to wrap up a
  minute before, and the harness hangs up at it. A call the person rang keeps
  its 30-minute ceiling.
- **Not picked up:** what the call was for is sent in the one-to-one as a
  message, with why, and the timeline records which. That covers a call that
  was:
  - declined;
  - rung out (dc-core's `RINGING_SECONDS`, 120);
  - not placeable;
  - asked for before the harness stopped.

  One ask is never rung twice.
- **The legs are built the other way round:** the phone's leg first,
  making the offer (the endpoint §1 put in the harness, as the old text
  foresaw), and the vendor's leg only once the person picks up. So the
  model neither greets nor bills a phone that is still ringing.
- **Nobody else, yet.** §8's disclosure argument returns the moment a call
  reaches someone who did not set this up, and dc-core rings only a callee
  whose chat with the agent is accepted (`WhoCanCallMe::Contacts`,
  `calls.rs:402`).

The section as it stood:

> An agent cannot ring you in v1 — but the reason has changed, and it is now a
> judgement rather than an impossibility. It read: `place_outgoing_call` needs an
> **offer**, the vendor answers offers rather than generating them, so outbound
> requires a real WebRTC endpoint in the harness. §1 now puts that endpoint in the
> harness, so outbound becomes ordinary work: we generate the offer.
>
> The attention argument points the same way. A ringing phone is the most
> expensive delivery this system could make, above `Interrupt`
> (`crates/vilago-core/src/event.rs:219`), and the budget that would bound it is
> ADR 0002 R4 — deliberately unbuilt, record first. An outbound call is the one
> delivery that must not ship before the thing that counts it.

### 7. A call that cannot be taken is declined, with a reason

Its phone must not simply ring out: silence is what sent a person asking whether
their message had arrived, and this repo has paid for that twice. `end_call`
plus one line in the chat saying why.

**Corrected 2026-09-19, by deploying.** This read "an agent on a spawned
provider has no realtime session to attach to", and the first implementation
followed it: the gate asked the agent's own chat provider whether it was
OpenAI's. Every agent on this install runs on OpenRouter or a spawned CLI, so
**no agent could take a call at all** — and nothing said so until one was
dialled.

The premise was wrong. §3's "the realtime model IS the agent" is about persona,
tools and memory; it does not say the voice vendor must be the same company as
the chat vendor, and there is no reason an agent whose chat runs on OpenRouter
cannot answer its phone through OpenAI. So the voice vendor is the **install's**
— one `[realtime]` section — and what is declined is:

- **no `[realtime]` vendor configured**, which is the install's answer and not
  the agent's;
- **a caller who is not the owner**, which is ADR 0001 §7 unchanged.

A **spawned** agent can now take a call: its voice comes from the same vendor as
everyone else's. What it cannot do is escalate — §3's `think_it_over` asks the
agent's own runtime, and a spawned one cannot be asked a question mid-call — so
it takes calls *without that tool* rather than with one that always fails.

The refusal is recorded with its reason (ADR 0001 §9) whether or not anybody is
told.

### 8. The audio goes to a model vendor, and the README says so

Delta Chat's calls are otherwise end-to-end between two people, and a call feels
more private than a chat message does. Here the signaling stays encrypted and
the media does not: one end of it is a vendor's server. That fact is written
down where somebody configuring a provider will read it: the README, and
`docs/running-it.md`.

**The agent used to say it out loud, and no longer does** (owner, 2026-09-20).
The original rule was once per person, on the first call. What that missed is
who is on the line. §7's gate refuses every caller but the agent's own person,
so the only caller who could ever hear the disclosure is the person who
configured that vendor, chose the model and holds the key. It was a notice read
to the author of the arrangement, spending the opening seconds of every first
call on it.

**The condition for bringing it back is specific.** dc-core's `WhoCanCallMe`
has `Contacts` and `Everybody` beside `Nobody`. The moment a call can be
answered from somebody who did not set this up, the argument above is sound
again and the greeting is wrong. That is a change in `why_not_now` and this
section is the thing to re-read when it happens.

**What did not change: the greeting must not claim the call is unrecorded.** It
is recorded as text -- every utterance to the room's timeline, the transcript to
the agent's history, a note to the room's `docs/calls/`. Saying less is fine.
Saying something false is not, and #66 shipped "nothing is recorded" on exactly
this line. The greeting now makes no claim about recording at all, which is the
only position that cannot become false.

## Rejected alternatives

**R1 — Relay the signaling and carry no audio.** ~~The default.~~ **This was
the decision and it is now the rejected alternative**, which is the honest way
round: the harness passes two strings and media goes phone ↔ vendor directly, so
no media pipeline is needed anywhere. Everything about it works except the one
thing that matters — Delta Chat's peers speak a private protocol over
pre-negotiated data channels and a vendor cannot answer it (§1). Kept in full
because a reader who has not seen the measurement will propose it again, and
because the signaling half of it is exactly what the new design still does.

**R2 — A webXDC card as the call surface.** The first idea anybody has, and it
cannot work: a webXDC app has no network at runtime. It can neither open a peer
connection nor reach a vendor. Written down because the reason is not obvious
from the outside.

**R3 — Voice notes instead: transcribe in, synthesise out.** Genuinely cheaper,
and §8 of the feature map already wants the transcription half. Rejected as a
substitute rather than as a feature: it is half duplex, there is no
interruption, and each exchange costs a mail round trip. It is a different
product, not a lesser version of this one, and it should be built on its own
merits.

**R4 — The vendor's SIP path and a phone number.** Works today, and it is how
"call your agent from a landline" would eventually happen. Rejected for v1
because it leaves Delta Chat entirely: no timeline, no agent identity, no
encrypted signaling, and a PSTN bill.

## Consequences

- **The digest stops being optional.** §1e's per-room digest is what a call is
  seeded from. Without it an agent picks up the phone knowing nothing, which is
  the exact complaint that started the continuity series.
- **A third transport must be asked the relay question.** Whether a vendor can
  answer an offer we relay and expose a second control connection is a property
  the conformance suite should check, not something to discover per adapter.
- **Which provider an agent runs on becomes visible to people in a new way.**
  Today it shows up as quality; now it decides whether an agent can be
  telephoned at all.
- **Usage gains an audio shape.** Realtime audio is billed differently from
  text, and the existing normalisation knows about disjoint versus whole-prompt
  input only. `Billable()` rather than `Input()` matters more here than it does
  in chat.
- **The harness becomes a real-time media process.** §1's reversal brings in a
  WebRTC stack, an Opus codec, a resampler and a jitter buffer, and with them a
  class of failure this codebase has never had: not a wrong answer or a failed
  turn, but audio that is late. Nothing in the existing test rig can see that.
- **A second client implementation becomes a liability we own.** Speaking Delta
  Chat's call protocol means tracking it. `iceTrickling` is `negotiated: true,
  id: 1` today; nothing promises it stays that way, and a silent change would
  look exactly like the failure we spent today diagnosing.
- **Three documents move when this lands**, per the conventions: `CONTEXT.md`
  gains *call* and a third row in the what-is-actually-sent entry,
  `docs/architecture.md` §4 gains the transport, and `docs/feature-map.md` gains
  its rows.
- **The ring does not exist on this path.** A call is with one agent. Getting
  another agent's work out of a call is cross-chat assignment, which is built.
- **A harness that is down drops a call permanently**, not lately. What expires
  is a 120-second window rather than a piece of work, so there is nothing for an
  `unhanded`-style sweep to find at boot. A deploy inside that window costs a
  call, and today costs it silently.
- **Worse, an unhandled call makes the agent deny it.** MEASURED in the spike:
  asked about the missed call, `j2` answered *"No call came from my side —
  nothing in this chat can ring"*, while the offer sat in its own account's
  `msgs` table. The event is dropped in the dispatch loop's `_ => {}` arm, so
  nothing reaches the timeline and the agent reasons correctly from an absence
  to a false conclusion. Until §7's decline path exists, **this path's failure
  mode is not silence, it is contradiction.**

## Order of work

Each step answers something that can stop the next one, and the first two are
the only ones that can end the ADR.

1. ~~**Capture one real `place_call_info`, and time it.**~~ **DONE 2026-09-18**
   — [spike](../spikes/2026-09-18-call-offer.md). Both questions answered: it is
   an SDP offer, and the hop is under two seconds against a 120-second window.
   **A `--dev` human cannot do this** — it has no WebRTC stack and cannot
   produce an offer — so the instrument was a person with a phone, and it still
   is for step 2.

   Two things this step got wrong about itself, worth keeping because the next
   step inherits both. It was planned against a *throwaway* account and run
   against `yuki/j2`, reused, which was cheaper and no less valid. And it was
   planned as a live capture, which is why it stopped the harness: the offer is
   stored in the message's `param` (`src/mimeparser.rs:767`), so **step 1 is a
   database read and needs no downtime at all**. `spikes/calls/` listens for the
   live event, which is what step 2 needs and what step 1 did not.
2. ~~**Relay and accept, nothing else.**~~ **DONE, AND IT ANSWERED NO**
   2026-09-18 — [spike](../spikes/2026-09-18-call-relay.md). Every step of the
   relay works and the call still cannot be held, because the two ends speak
   different protocols (§1). The step did its job: it ended a design in a day
   rather than a quarter, and everything it proved about the signaling path
   carries into what replaces it.
3. ~~**A WebRTC endpoint in the harness, answering one call.**~~ **DONE
   2026-09-18** — [spike](../spikes/2026-09-18-call-peer.md). A person held a
   conversation with a model over a Delta Chat call: both legs connected,
   `mutedState` completed a round trip, `iceTrickling` delivered 14 candidates,
   and 1,250 packets went each way. Steps 4 and 5 landed with it. What remains
   open is why the **vendor** leg disconnects partway, which is now
   distinguishable from the caller's leg dropping. The original text:

   **A WebRTC endpoint in the harness, answering one call.** The new step 2.
   Terminate the peer connection, complete DTLS, and receive the caller's Opus —
   proving nothing more than that we can be the far end of a Delta Chat call.
   The instrument stays a person with a phone, and `spikes/calls/` already does
   the signaling half.
4. **Delta Chat's own channels**, to the spec in §1: `iceTrickling` on id 1 and
   `mutedState` on id 3, both `negotiated`, with the buffer-and-flush behaviour.
   This is what makes us a peer rather than a lookalike — until it exists the
   caller's late candidates are lost and its mute sends throw, which is what
   Android reacts to.
5. ~~**The bridge**: read RTP off each leg, write it to the other,
   untouched.~~ **Built, run, and abandoned** — it worked and the vendor ends a
   WebRTC call at ~30s regardless (§1). The bridge is now Opus ⇄ PCM16 24 kHz
   across a WebSocket: decode the caller's Opus, resample, send; take the
   vendor's PCM16, resample, encode, send. This is where the jitter buffer and
   the wall clock live, and where a mistake is audible rather than logged.
6. **Then the agent parts, unchanged by the reversal**: the session configured
   from the definition, transcripts into the timeline, tools through the
   existing `Surface` with `run` excluded, write-back into the agent's history,
   and the decline paths.

## Open questions

~~**Why does the session die ~1.5 seconds in?**~~ **Answered 2026-09-18**, and
badly framed: two separate events were being read as one. Our control connection
is reset about a second after the peer connects — every time, and never when no
peer connects — which is the vendor declining to hold a sideband beside a live
WebRTC peer. The *call* dropping is separate, is Android-only, and is the
protocol mismatch in §1. Neither is the "session dying".

**Does the harness need the chatmail TURN server?** Not for the vendor leg,
which is now moot — but the phone ↔ harness leg replaces it, and that one is
between two NATs rather than to a public endpoint. Every offer seen carries a
relay candidate of `10.48.0.5`, a private address no peer outside that network
can use, so the fallback that leg may actually need is the one that is broken.
On a tailnet it would not matter; off one it will.

**What does the person see on a video track that is negotiated and empty?**
This was written as *what does the client do with an answer that has no video
track*, and the measurement changed the question: the vendor **accepts** the
video m-line and answers `m=video … 102`, so there is no rejection to handle.
What is unknown is what the client shows when a negotiated track carries
nothing, and whether the vendor sends any video at all. Reachable on an ordinary
audio call, since `has_video_initially=0` still offers video with H.264.

**What a call leaves behind is [ADR 0008](0008-what-a-call-leaves-behind.md),
not this one.** The note, the action items and the evals that a long transcript
needs are decided there, because they outlive whatever transport carries the
audio and this ADR has already changed transport once.

**What does the person hear while a tool runs?** Three seconds of silence on a
phone call is long. The voice model can be told to say what it is doing, which
is the first-word row from §1e arriving on a channel where silence is louder.

**Is one call one lane?** A call and a chat turn in the same 1:1 must not talk
over each other. Taking the room's lane for the duration is the obvious answer
and makes a 20-minute call block the chat path; messages that arrive meanwhile
are already queued and drained by burst coalescing, so this may need nothing —
but it has not been thought through.

**What does a call cost per minute?** Unknown here, and it is the first thing a
person will notice after the first long conversation.

## What this deliberately does not do

Store audio. Support group calls, which dc-core does not have. Let an agent
ring anybody but its own person (§6). Build any call UI, since the client
already has one. Put a turn-taking policy inside the audio path.

## Addendum, 2026-12-20 — GPT-Live by default (#2216, #2263)

Calls use `gpt-live-1.2` by default. Live can receive the caller's camera
and delegates lookups and camera questions to `gpt-6-luna` unless
`[realtime].backend_model` names another model. The session explicitly
requests `store: false` (#2259). Vendor retention rules still apply.

Setup checks a new OpenAI key against `GET /v1/models/gpt-live-1.2` and
saves `backend: "openai-live"` alongside the model. Only a 404 allows a
second check, for `gpt-realtime-2.1`. If it succeeds the key is saved
on that model with no backend, and the last screen says voice only.
Replace checks and keeps the saved model and backend. The OpenAI row
shows the saved call mode.

At boot, under the providers lock, replay `providers.jsonl`. For each
person's current call key on exactly `gpt-realtime-2.1` with no backend,
append a `replaced` event changing only the model and backend to Live.
Sync the events before writing `$VILAGO_HOME/call-keys-live-v1.done`,
including on an empty install. An interrupted run can finish on restart
because already moved keys no longer qualify. Keep the marker on rollback.
The harness never edits `config.toml`. Its default applies only when
`[realtime].model` is absent.

Only a 403 or 404 on the Live offer permits one retry, with a fresh
`gpt-realtime-2.1` voice session. The record and cost use the model that
answered. A connected call gets one line in chat explaining the change.
The saved key stays on Live. A bad key, server error, timeout or invalid
answer fails the call.

For a lasting rollback, stop the harness and append a `replaced` event
for the same person and provider with `model: "gpt-realtime-2.1"` and
no `backend`. Preserve the other fields and restart. Setup's Replace
will keep that choice when rotating the key. For an install key, set
`[realtime].model` explicitly and remove any Live backend override.
