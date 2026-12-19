# 9. The sandbox floor is ABI 4

## Status

**Accepted** (owner, 2026-09-19). Built: the handled mask is computed from the
running ABI, and the gaps are printed at every boot.

## Context

`vilago-sandbox` confines spawned agents with Landlock, using raw syscalls
because the `landlock` crate knows ABI 5 and reports `FullyEnforced` while
leaving rights it does not know unhandled — MEASURED in
`docs/spikes/2026-09-12-mcp-over-socket.md`: a confined process connected to a
unix socket whose directory it could neither list nor read.

It refused to run below ABI 7, arguing from the spike that "below ABI 7 the
cross-agent boundary does not exist, so the harness must refuse rather than run
agents able to reach each other." Two things were wrong with that:

- The right it names, `FS_RESOLVE_UNIX`, arrived at **ABI 9**, not 7 —
  `/usr/include/linux/landlock.h`: *"available since the ninth version"*.
- Ubuntu 24.04 LTS, the stock image a cloud install lands on, is **ABI 4**. So
  the refusal meant Vilago would not serve there at all. MEASURED 2026-09-19 on
  `base`: `vilago setup` provisioned an account and printed an invite, then
  `run` bailed with *"landlock ABI 4 < 7: FS_RESOLVE_UNIX is unavailable"*.

## Decision

The floor is **ABI 4**. The handled mask is computed from the running ABI, and
`unenforced(abi)` is printed at every boot. What ABI 4 carries and what it does
not, from the header's per-right notes and MEASURED with a small
`landlock_create_ruleset` probe (an ABI-10 kernel accepted bit 16 and returned
`EINVAL` for a never-defined bit 20):

| right | needs | at ABI 4 |
|---|---|---|
| filesystem path rules (`BASE`, `REFER`, `TRUNCATE`) | 1–3 | enforced |
| `FS_IOCTL_DEV` — ioctl on the granted device files | 5 | **not** |
| `SCOPE_ABSTRACT_UNIX_SOCKET`, `SCOPE_SIGNAL` | 6 | **not** |
| `FS_RESOLVE_UNIX` — connect to pathname unix sockets | 9 | **not** |

So on ABI 4, and on every kernel below 9:

- the **filesystem boundary holds** — an agent reaches its grants and nothing
  else on disk, which is the boundary most installs rely on;
- **agents are not held apart from each other.** Same-uid `connect()` to any
  pathname unix socket is unmediated, including another agent's MCP socket, so
  one agent can call tools on another's grants. Signals and abstract sockets
  cross freely as well. `docs/architecture.md` §1's claim that a socket path is
  a per-instance capability is true only at ABI 9 and above.

**The user's own manager, on a bare install** (#1694, code review S16). The
harness runs there as a `systemctl --user` service, so
`/run/user/$UID/systemd/private` exists, and below ABI 9 a turn's shell can dial
it: `systemd-run --user` would start a process outside the sandbox, which
breaks "the filesystem boundary holds". So every turn's command, a spawned
CLI's and `run`'s, sees `/run/user` empty: a tmpfs over it in a mount namespace
of its own (`vilago_sandbox::hidden`), as `reauth` hides it from the login CLI.
Where the host refuses that namespace (Docker's default seccomp, or Ubuntu's
`apparmor_restrict_unprivileged_userns`), `unenforced` names the gap at boot.
The container has no user manager to reach.

The trade is deliberate: a stock cloud image runs the product, with the gap
named in its own boot log, rather than the product refusing to start.

## Consequences

- `build()` refuses below 4; the ABI at which each right arrived lives in
  `rights_for`, and the ruleset size carries `scoped` only from ABI 6.
- `unenforced` is the sentence; `the_floor_is_four_and_what_it_drops_is_named`
  and `the_mask_follows_the_abi` are the tests that break when either moves.
- Revisit when an install holds anything worth more than a stock VM's: the
  socket boundary is what makes one agent's tool grants unavailable to another,
  and it needs ABI 9.