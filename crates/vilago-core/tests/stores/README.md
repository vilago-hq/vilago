# Store lines

One file per JSONL store in `vilago-core`, read by `tests/store_lines.rs` (#676).

Each file holds:
- at least one line of every kind of record the store holds;
- lines with the optional fields set;
- lines in older shapes that the source still reads.

The test fails in three cases:
- a line no longer parses, so the store would skip it;
- a line loses a field or a value when it is written back;
- a kind exists with no line here.

The lines were written by hand on 2026-10-02 (main at 47a8e2f) from the record
types' serde attributes. The values are made up. No line was copied from a real
install.

**When a shape changes, add a line; never edit one.**
- A line here stands for records already on disk. Changing it to the new shape
  hides the change from the test.
- If an old line must stop reading, delete it on purpose and say why in the PR.

| File | Store | Record |
|---|---|---|
| `timeline.jsonl` | `conv/<slug>.jsonl` | `event::Event` |
| `tasks.jsonl` | `tasks.jsonl` | `task::Transition` |
| `schedules.jsonl` | `schedules.jsonl` | `schedule::ScheduleAct` |
| `outbox.jsonl` | `outbox.jsonl` | `outbox::Entry` |
| `icons.jsonl` | `icons.jsonl` | `icons::Line` |
| `agentcards.jsonl` | `agentcards.jsonl` | `agentcards::Line` |
| `grouprequests.jsonl` | `grouprequests.jsonl` | `grouprequests::Line` |
| `keycards.jsonl` | `keycards.jsonl` | `keycards::Line` |
| `claudelogins.jsonl` | `claudelogins.jsonl` | `claudelogins::Line` |
| `installs.jsonl`, `provision.jsonl`, `edits.jsonl`, `actions.jsonl`, `invites.jsonl`, `groupjoins.jsonl`, `workasks.jsonl` | the same names | `proposals::Entry<K>` with that module's `Kind` |
| `history.jsonl` | a routed agent's `rooms/<room>/<session>.jsonl` | `history::Entry` |
| `memory.jsonl` | an agent's `memory.jsonl` | `memory::Record` |
