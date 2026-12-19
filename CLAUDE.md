# Claude Code instructions

Read and follow [AGENTS.md](AGENTS.md) for the repository-wide agent instructions.

Add rules here only when they are specific to Claude Code and cannot live in the
shared guide.

## Claude Code operational notes

- `claude` on `PATH` is a mise shim that runs `mise use -g` and re-downloads a
  98 MB toolchain inside the sandbox. Use the real binary instead:
  `readlink -f ~/.local/share/mise/installs/claude/latest/claude`. The harness
  rejects a script and reports why.
- Claude Code reports errors on stdout, not only stderr. Capture both streams
  when constructing an error message.
