# Contributing to Vilago

## Sign your commits

Vilago uses the [Developer Certificate of Origin](DCO) — the same one the Linux
kernel uses. It is not a contributor licence agreement and you do not sign
anything separately. You add one line to each commit:

```
git commit -s
```

which appends:

```
Signed-off-by: Your Name <your@email>
```

That line certifies what the [DCO](DCO) says: that you wrote the change, or
that you have the right to submit work you based it on, and that you understand
the contribution is public and permanent. Use your real name and an address you
can be reached at.

To sign off a commit you already made, `git commit --amend -s`. For a branch,
`git rebase --signoff main`.

## There is no CLA, and that is deliberate

A contributor licence agreement would give the maintainer rights over your
contribution that you do not have over anyone else's — in particular, the right
to relicense your work under terms you did not choose, including proprietary
ones.

Vilago does not ask for that, and the consequence is structural rather than a
promise: **because copyright stays distributed across everyone who contributes,
nobody can take Vilago proprietary.** Not a future acquirer, not the current
maintainer. Relicensing would require the agreement of every copyright holder,
which is a thing no one can quietly arrange. That is the guarantee, and it is
worth more than an assurance because it does not depend on anyone's continued
good intentions.

The cost is that Vilago can never be dual-licensed commercially. That trade was
made on purpose.

## What licence your contribution is under

It depends on which directory you are in — see [LICENSE](LICENSE) for the full
map and the reasoning:

| Where you are editing | Your contribution is under |
|---|---|
| `crates/vilago` (the harness binary), `-integrations`, `-sshagent`, `-home` | AGPL-3.0-or-later |
| `crates/vilago-core`, `-tools`, `-board`, `-mcp`, `-sandbox`, `-proxy`, `-openai`, `-browser`, `-calls`, `-reviewer`, `-voice` | MPL-2.0 |
| docs, deploy scripts, spikes, and anything else | AGPL-3.0-or-later |

The short version: the harness is copyleft that reaches hosted modifications,
because a hosted proprietary fork is the realistic way for it to be taken
closed. The libraries are file-level copyleft so the rest of the Rust ecosystem
can actually depend on them.

## Before you open a pull request

Run the tests for what you touched, `cargo fmt --all -- --check`, and
`cargo clippy --locked -p <crate> --all-targets -- -D warnings` for each crate
you touched, and say in the PR what ran. Each must pass on its exit status,
not on how the output reads. Don't run the full suite: the gate runs it once,
after review, on the merge with `main` ([AGENTS.md](AGENTS.md#the-gate)).

Then read **[AGENTS.md](AGENTS.md)**. It is the repository guide and it is not
boilerplate — it records the traps that have each already cost someone a cycle
here, including several that produce a confidently wrong answer rather than an
error. The conventions that will come up in review:

- **Commits say why**, and name the evidence: the failure seen, the thing
  measured, the run that proved it.
- **Say whether a claim was MEASURED.** An inference written as an observation
  ends up in a comment that is later read as fact. This repository has already
  had to correct one of its own that way.
- **Update the document a change invalidates, in the same commit** —
  `CONTEXT.md` for a term, `docs/adr/` for a decision.
- **Use the vocabulary in [CONTEXT.md](CONTEXT.md) exactly.** Several
  near-synonyms mean genuinely different things here and two have already
  collided.
- **Describe mechanisms literally, not by analogy.** Say what the code does —
  which function, what it now does differently — rather than what it is like. A
  metaphor in a design note here survived review and cost several rounds of
  patching symptoms before the real problem surfaced.

## Reporting something

A bug report is most useful with the conditions attached: whether the run used
new or reused chatmail accounts, what the harness version was, and what you
observed versus expected. A negative result needs a positive control — before
reporting that something never happens, check your instrument can see a case
you know is there.

A security problem is never a public issue: report it as SECURITY.md says.
