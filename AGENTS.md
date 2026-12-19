# Vilago

Group chat for people and their agents, in Rust, on Delta Chat. A ground-up
rewrite of **n-way** (Go). Its hard-won lessons are useful historical evidence,
but this guide describes Vilago's code, documentation, and live rig.

## Read these first

- **`CONTEXT.md`** — the vocabulary. Several near-synonyms mean genuinely
  different things and two have already collided. Use the words exactly.
- **`docs/architecture.md`** — the shape, and the four decisions everything
  follows from.
- **`docs/adr/`** — settled decisions. Read one before "simplifying" what it
  describes.
- **`docs/feature-map.md`** — what is built, what is not, and for each unbuilt
  row whether it is a **PORT** from n-way, an **ADAPT**, or **NEW**.
- **`docs/spikes/`** — questions that were measured rather than reasoned about.

## The gate

```bash
cargo fmt --all -- --check \
  && cargo clippy --locked --workspace --all-targets -- -D warnings \
  && cargo check --locked --workspace \
  && cargo nextest run --locked --workspace --no-fail-fast
```

**The merge gate runs these steps inside Debian 12 (`rust:1-bookworm`)**, the
OS the image ships on, with nextest at `--test-threads 12` and `/tmp` on a
tmpfs. Then it fails if the build changed any tracked file, such as a stale
`Cargo.lock`. It holds a lock for the whole run, so only one gate runs on a
machine at a time. It takes about six minutes: MEASURED 369 s on #1278,
2026-10-26, after #1219 (nextest and the tmpfs) and #1230 (dependencies built
optimised). It used to take about 20.

**It runs once per change, after review** (Yuki, 2026-10-24):
- **Before review,** run only the tests for what you touched, seen RED and
  then GREEN, plus `cargo fmt --all -- --check` and
  `cargo clippy --locked -p <crate> --all-targets -- -D warnings` for each crate
  you touched. Don't run the full suite: that's the gate's job.
- **Push each head for review without gating it.** Fix rounds are reviewed on
  pushed heads too.
- **Gate once, when the review says merge.** The gate runs on the merge of that
  head onto the current `main`. The merge rule is unchanged: the merged tree
  must equal the gated tree. A new head, or a `main` that moved and changed the
  merge, needs a new gate.
- **Live checks still run** where a change needs them, against a real Chrome or
  a real mxr.
- **Why:** #1212 was gated three times and the mxr 0.6.160 PR four times, once
  per review round, at about 20 minutes each. Two builders queue on that one
  lock.

**Two PRs on the same `main` gate one after the other.** The second gates on
the `main` the first one merged into, because that merge changes its tree.

**Who runs it:** deploy, the maintainers' merging agent, once its review says
merge (2026-10-28). It runs it on `git merge-tree --write-tree <true main>
<head>`, in a worktree of its own, and checks the log before it merges.

**The maintainers' builder agents** also follow `docs/builder-agents.md`, which
is kept out of the public tree: the build machine and its paths, the deploy
windows, the gate's wrapper and lock, and handing a READY PR to deploy.

**Every wait in a new test needs a deadline before its RED run.** A RED run
against the old code is exactly when a test waits for something that never
comes. A test once blocked in a fake server's `accept()` and held the gate lock
for 3 h 9 min (2026-10-20). Bound every accept, socket read, child exit and
async await.

**`vilago-browser`'s `test-pages` feature is gone** with the harness's own
login step (agent-driven logins, #1239), and with it the gate's two lines that
built it. `gate.sh` runs them only while the feature is there. The fill's
real-Chrome check, `crates/vilago-browser/checks/fill_checks.js`, runs by
hand.

**The two `--exclude`s are gone as of #220, and that is a change of meaning.**
They were `--exclude dcspike --exclude vilagobox`, and they were load-bearing:
`spikes/dccore` failed `clippy::useless_conversion`, so a plain `--workspace`
died there **before reaching any of `crates/`** and the red looked like it
belonged to whatever branch you were on. Neither crate name appears in the root
`Cargo.toml` -- members are listed by path, `dcspike` at `spikes/dccore` and
`vilagobox` at `spikes/landlock` -- so grepping for either name found nothing
and suggested, wrongly, that the excludes were vestigial. That reading cost a
wrong turn and a wrong statement to the operator.

The lint is fixed, and both crates were then run under the full gate before the
excludes came out: clippy green and tests green on `--workspace` with no
excludes at all. **Both spikes are deleted since #1579**, superseded by
the dc-core door, `crates/vilago-home/src/dc.rs` since #1658, and
`vilago-sandbox`. `spikes/calls` is the one spike still a member,
because ADR 0007 cites it as a live instrument, and it is inside the gate: a
lint added to it fails the gate rather than hiding behind a flag.

**`--tests` is not optional, and it was missing here until 2026-09-20.** Plain
`cargo clippy` checks lib and bin targets only, so **every lint in a `#[cfg(test)]`
module went unreported** by the documented command. The merge gate has run with
`--tests` since #214 cleared the backlog that blocked it, which means the
documented command could return green on a branch the merge gate then refused —
MEASURED on #216, where `clippy::trim_split_whitespace` in a new test was found
only at merge. The two gates are the same command again. **Since #289 it's
`--all-targets`,** which covers the test builds and also catches code that only
the non-test build no longer uses. MEASURED: `setup::run_bounded` was dead and
`--tests` passed it.

**Add `--no-fail-fast` when you are MUTATING.** `cargo test` stops at the first
failing test target, so a mutation that turns `vilago-core` red means `vilago-tools`
and `vilago` never run at all — and a sweep reading the output concludes their
tests do not cover the mutation. MEASURED: mutating `vilago_core::authorize` to
permit everything reported four red tests in `vilago-core` and none elsewhere,
which read as "the tool's authority test is not load-bearing". Re-run alone, it
was red too: `the poster must not be able to close it: Ok("#t1 is now Closed")`.
The wrong conclusion here is the dangerous direction — it says a security check
is untested when it is.

**Gate on the exit status, never on grepped output.** A run of this gate once
reported "tests passed:" with an empty count because `fmt --check` had failed,
the `&&` chain stopped, and the awk filter was reading a stale file from the
previous run. Put each step in the chain and let a non-zero exit stop it.
Then read the counts from the run's own summary: nextest prints one
`Summary [...] N tests run: N passed` line, and `cargo test` prints a
`test result:` line per test binary, to be summed.

`cargo fmt` reflows code, so **a patch anchored on formatted source will miss
after a format run.** Assert every string replacement, and write the file
before asserting rather than after — a script that asserts on a later
replacement and dies takes an already-applied earlier one with it. That
happened, and three call sites kept reading a field a migration had zeroed;
it surfaced at runtime as `Error: human account`, far from the cause.

## dc-core

Linked in-process as a path dependency — no `deltachat-rpc-server`, no
JSON-RPC. That deletes the earlier RPC harness's decode-skew class and most of its
RPC-specific traps with it.

- **The workspace MUST carry dc-core's own `Cargo.lock`.** A fresh resolution
  pulls two semver-incompatible `precis-core` versions and `stun-rs` fails with
  twelve errors naming an entirely innocent crate. Nothing points at dependency
  resolution.
- **Neither `deltachat` nor `deltachat-jsonrpc` is on crates.io**, so this is a
  git/path dependency forever and `cargo install vilago` is not available.
- **The Rust API is not the JSON-RPC API and it moves between versions** —
  `create_group` lost its `ProtectionStatus` argument, `accept` is a method on
  `ChatId`, `grpid` is a public field. Every one is a compile error, which is
  the trade: loud breakage instead of silently empty fields.
- **Read dc-core's source before reverse-engineering it.** It's the checkout
  beside this one, `../deltachat-core-rust`.

**Do not keep a second copy of anything dc-core knows** — group membership, key
state, message identity, chat type, the contact book. This was n-way's most
expensive recurring mistake. Ours: which agents exist, whose they are, and the
timeline.

## Traps that each cost a cycle here

- **An agent added to a group by another agent gets `Blocked::Request`**, and
  dc-core emits **no `IncomingMsg`** for it — so an accept inside the message
  handler can never run. Accept from outside, at startup and on
  `ChatModified`/`MsgsChanged`.
- **Reading a live sqlite file without its `-wal` gives a confidently stale
  answer.** Copy `dc.db*`, not `dc.db`. This nearly produced "the message never
  arrived" about a message that was sitting right there. The same holds for the
  install's own store, `vilago-1.db*` (#1043).
- **`%h` does not expand inside a systemd `EnvironmentFile`** — only in the unit.
- **The `landlock` crate is behind the kernel.** It knows ABI 5; this box reports
  ABI 10, and it reports `FullyEnforced` while leaving `FS_RESOLVE_UNIX`
  unhandled — so socket connect goes unmediated. `vilago-sandbox` uses raw
  syscalls, runs down to ABI 4 (the owner's floor, ADR 0009), and prints what
  the running kernel cannot confine at every boot (**ABI 4 keeps the filesystem
  boundary and gives up the socket one**).
- **A test fixture keyed on a timestamp is flaky**: parallel tests collide and
  one sees another's records, which reads as a bug in the code under test. Use
  `vilago_core::test_support::scratch(tag)`, which counts calls and empties the
  directory it returns.
- **Test the sandbox with a plain shell, not through an agent.** The agent's own
  guards and judgement mask the kernel in both directions — they can manufacture
  a pass *and* a failure. Three separate layers did exactly that.

## Building

- **`cmake` is needed at build time**, by `whisper-rs-sys`, which compiles
  whisper.cpp in-tree. It is a build dependency and not a runtime one: nothing
  is spawned and no system library is loaded. There is deliberately no ffmpeg —
  a voice note is decoded by `symphonia` in pure Rust.
- **The first voice note in an install fetches ~141 MB** of whisper weights into
  `$VILAGO_HOME/models`. Once per install, said out loud in the log, and written
  atomically so an interrupted fetch leaves nothing rather than a corrupt model.

## Testing

- **A turn runs without a model in test builds** (#348). `turn::scripted::register`
  records, for one home, a function that returns the `Runtime` each turn of an
  agent uses. In a test build, `take_turn` (`crates/vilago/src/cli.rs`) looks
  there first, and when one is registered it runs the turn through
  `take_turn_on` (`turn.rs`) on that runtime instead of the configured
  provider. The hermetic tier (`hermetic.rs`) registers one with
  `Install::answer_with`, usually returning `hermetic::Says`, which records
  each ask as `vilago_core::runtime::FakeAsk`. This runs the routed path
  (`take_turn_on`), so it does not exercise a spawned CLI's sessions.
- **A spawned turn is tested with `fake_cli.rs`:** the test binary, hard-linked
  under the name `vilago-fake-cli`, acts as the Claude CLI, or as `codex exec`,
  when the harness spawns it. Those tests return early, and pass, on a kernel
  whose Landlock ABI is below `vilago_sandbox::MIN_ABI` (`fake_cli::confinable`).
  One runs a Codex turn: `board`'s
  `a_codex_work_turn_is_stopped_and_its_lane_waits_for_the_reap`.
- Every defect found so far was found by **running it**, not by a test.
- **A negative with no positive control is not a measurement.** Before believing
  something is absent, check the instrument can see a thing you know is there.

## Live-rig discipline

Vilago inherits n-way's live-testing discipline, but evidence must be gathered
against Vilago's own architecture and rig.

- Treat a lesson from n-way as a hypothesis, not a substitute for reading this
  repository's code or measuring the current dc-core version and live system.
- Suspect reused accounts, retained chats, and other rig state before diagnosing
  a harness defect. Record whether a run used new or reused accounts.
- A negative result needs a positive control. Check that the instrument can see
  a known-present condition before concluding a condition is absent.
- Test the claimed behavior and its reachability. A unit test can establish
  local logic while a live run is needed to establish that the wiring occurs.
- Record the method and conditions behind an observation, and label it
  **MEASURED**. Do not turn an inference into a fact.

## Running it

`docs/running-it.md`. A live install is at `~/.vilago`, supervised by systemd
(`systemctl --user status vilago`). Providers, models and API keys live in
`$VILAGO_HOME/config.toml` — one directory for everything the harness owns,
mode 700, because the account databases beside it already hold private OpenPGP
keys. The claude-code provider names Sonnet deliberately:
MEASURED that Haiku 4.5 never calls a tool unprompted where Sonnet does, so
memory looks broken rather than slower on the cheaper model.

Chatmail accounts linger for months. **Reuse them, and report new-versus-reused
in any message about a run that provisions.**

## One worktree per piece of work

**Never work in the shared checkout.** Another session is in it, its branch
switches move your `HEAD`, and your commits land wherever it happens to be
pointing. Ported from n-way, which states the failure in advance: *"other agents
are working in it, and an edit there lands in whatever they are about to
commit."*

MEASURED here 2026-09-18, twice in one afternoon. Three commits landed inside a
PR titled for unrelated work, because that branch was checked out under them.
Then a commit was **dropped from history entirely** — content gone from the file
and from `main`, surviving only as an unreferenced object — and it was found
because `git log origin/main..HEAD` and `git merge-base --is-ancestor`
disagreed about what was pushed. Nothing was lost either time, and both times
only because somebody went looking.

The maintainers' builders do this on one build machine, by the commands in
`docs/builder-agents.md` (not in the public tree). What holds anywhere:

- **Branch from a freshly fetched `origin/main`.** A worktree cut from a stale
  ref silently omits commits already on main.
- **Each worktree has its own target directory.**

  **Why not one shared target directory.** This section used to prescribe a
  `CARGO_TARGET_DIR` in the main checkout, to reuse 90 GB of dependencies.
  It cost a false gate result: a mutant test binary built in one tree ran in
  another (2026-09-22). It also cost what follows, kept as the record.

  **A compile error naming a type you just added was the shared target
  directory, not your code.** Run `cargo clean -p vilago-core -p vilago` and build again
  before believing it.

  **One worktree's types DO reach another worktree's build.** This bullet has
  now been wrong twice. It first said *"Sharing is safe — cargo takes a lock,
  and two builds serialise rather than corrupting anything"*. It was corrected
  to *"the lock half is true and no build has been seen to corrupt another's
  output"* — and that sentence is false too. MEASURED 2026-09-19, two sessions,
  the same hour, the same field, opposite directions:

  - compiling a tree whose `Ringing` has **no** `agent` field and being told
    `missing field 'agent' in initializer` — the build was using a
    `vilago-core` compiled from a different worktree, where a pending branch
    adds it;
  - compiling a tree whose `Ringing` **does** have `agent` and being told
    `no field 'agent' on type 'Ringing'`, with the field list showing the
    version from before that branch.

  Three further shapes the same day, all cleared by a clean and none of which
  look like a cache problem while you are in them:

  - `cargo test` reported **211 passing against a binary that did not contain
    two tests** that were in the source file, in the right module, and in the
    count a moment later (213);
  - a test failed in a gate run and passed on the identical tree seconds after;
  - rustc **ICE'd**: *"encountered incremental compilation error"*, recommending
    `cargo clean` in its own panic message.

  So: **a compile error naming a type you just added, a test that is missing, a
  test that fails once, or an ICE — suspect this first.** `cargo clean -p
  vilago-core -p vilago -p vilago-calls -p vilago-tools` and build again before
  believing any of it, and check no other session is mid-build, because cleaning
  while one runs does not help.

  **The saving is smaller than it looks.** Five cleans in one session threw away
  4–7 GB each and rebuilt them, which is most of what sharing was for. A
  per-worktree `target/` costs disk and removes the class; that is a change to
  make deliberately rather than a thing to keep documenting.

  **Why it happens is not established.** What is recorded here is the symptom,
  the condition, and the remedy — three reports, no mechanism. Do not reason
  forward from a cause, and do not let this entry be read as one. If somebody
  works out what actually goes stale, that is worth a spike.

**Worktrees do not solve DEPLOYING.** There is one `~/.local/bin/vilago`, one
systemd unit and one `$VILAGO_HOME`, so two sessions deploying overwrite each
other's binary and restart each other's harness. `deploy/install.sh` records the
commit and the worktree it installed from, and the harness prints it at boot:

```text
vilago: running a51af8a /home/you/src/vilago-wt-callpeer
```

Read that line before concluding anything from a log. MEASURED 2026-09-18:
several minutes went into "the dedupe fix did not work", from repeats produced
by a build from two minutes BEFORE the fix — the only thing that settled it was
comparing the deploy timestamp against the log by hand.

**Green means green on the merge result, not on your branch.** `main` moves
under you — it moved six times during one session on 2026-09-18 — so a gate that
passed before the merge says nothing about after it.

## Conventions

- Everything lands on `main`. Commits say **why**, and name the evidence — the
  failure seen, the thing measured, the run that proved it.
- **Do not stack PRs.** A PR based on another PR's branch merges into *that
  branch*, not `main`, and GitHub still marks it `MERGED` — the content never
  lands and somebody has to notice and re-land it. n-way measured this
  (#28 → #31). If you must stack, say so in the body and retarget the child to
  `main` before it is merged.
- **A rule in a tool's description goes in its first sentence, or in
  `vilago-tools`' `routed::KEPT`** (#1877). A routed agent, such as j5, is
  sent each of the harness's tools cut to its first sentence, with no
  parameter descriptions. So a rule written anywhere else reaches Claude Code
  and Codex, but never a routed agent.
- **Say whether a claim was MEASURED.** An inference dressed as an observation
  propagates into comments that are then read as fact. This repo already
  corrected one of its own that way.
- **A stated invariant needs a test that fails when it stops holding.** The
  comments here are good, and that is exactly what makes this the dominant
  failure mode: a reviewer reads the invariant, believes it, and stops. Every
  serious defect found in the first full review of this code was a comment
  describing something the code did not do.

  - `Work::requester` said *"a stranger's request produces a stranger's work
    turn"*. Both arms of the match returned `Requester::Owner`, so the guard
    comparing the poster to the addressee decided nothing. Harmless until a
    GitHub credential was gated on that value — then it silently handed one to
    a turn a second person had asked for.
  - `orphaned_claims` walked rows in the order they were asked for and said
    why. Its caller spawned one task per row, each racing for the same lane, so
    the ordering never reached the work.
  - `reset_episode` said *"keeps identity, resets episode"* and deleted the
    directory holding every agent's definition, memory and credentials.

  In each case the comment was written first and honestly, and then the code
  drifted or never arrived. The rule is not "write fewer comments" — it is that
  **the sentence and the test land in the same commit**, so the next edit has
  something to break rather than something to read.
- **State keyed by home goes in `Install::of(home).get::<YourState>()`**
  (`vilago_core::install`, #1661), not a new `static`. A process-wide static
  (a regex, a table, a counter, a per-file lock, a client pool) is still
  fine.
- Update the document a change invalidates, in the same commit: `CONTEXT.md` for
  a term, `docs/adr/` for a decision, `docs/architecture.md` for a data path,
  `docs/feature-map.md` for status.
