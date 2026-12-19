<!-- Short is fine. CONTRIBUTING.md, "Before you open a pull request", has the detail. -->

## What changed, and why

## Evidence

<!-- Say what was MEASURED: you ran it and saw the result. Say what is only reasoned. -->

## What ran

<!-- Each must pass on its exit status. -->

- [ ] Tests for what I touched:
- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --locked -p <crate> --all-targets -- -D warnings`, for each crate I touched

## Docs

- [ ] I updated the document this change makes wrong, in the same commit (or none is affected)

## Sign-off

- [ ] Every commit is signed off with `git commit -s`

## The issue it fixes

<!-- Fixes #<number>, or say there is no issue. -->
