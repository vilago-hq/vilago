# 11. The board across chats

## Status

**Accepted** (owner, 2026-10-13). Yuki asked for it while the SQLite store was being designed: "Can we
add a specific doc on the cross chat tasks channel and how we are guaranteeing data access
controls, but also facilitating coordinations across people and agents." Then: "enumerate the
security, performance, and user convenience concerns (I should be able to see all my tasks in
whatever board I open), and still leverage the natural work grouping that is inherent in a chat
room with people and agents."

**It brings together rules already decided** in ADR 0001, ADR 0006, the several-people design
(#688, #689), #1022's LLD and #1025, and says where each is held in the code and which test pins
it. **It also records three answers Yuki gave on 2026-10-13 while reviewing it** (§9):

- a group's card shows his whole list only where nobody else receives it (not built yet);
- ADR 0001 names the waited line as an exception to its §5;
- G2 is fixed in #1022 PR 4.

Code references are at `f928074`, by function. Each claim is READ FROM SOURCE unless it says
MEASURED. **[not tested]** marks a claim no test pins.

**Amended for the Tasks CX** (#1070; PR 6 of its LLD, `docs/designs/2026-10-15-tasks-cx-lld.md`),
at `1d1336f`: S6, S10 and S12, §5's table, and the lines the CX made false elsewhere (the parts'
Scope, §2.2, S8, S13, U1, U3, U5, G1 and §8). The change that matters most: **a note is a line on
its task, seen by whoever sees the task** (the LLD's proposed item 1, which changed S10). A
person's old private notes stay theirs.

## Why the board crosses chats

- **It is the one store that does, on purpose** (ADR 0006): "a task is asked for in one room and
  done wherever its addressee actually is. That is the cross-chat property this product is for,
  and it should stay the one thing that crosses, not become the pattern."
- **The feature and the risk are one mechanism** (ADR 0001): an agent that carries work between
  a person's chats is also a way for something said in one room to reach another.
- **So three things are asked of it at once:**
  - **security:** a row reaches only who may see it;
  - **performance:** that stays true and fast as a village grows;
  - **convenience:** a person sees all their own tasks, and the room stays the natural place
    where people and agents work together.

## The parts

| Part | What it is | Where |
|---|---|---|
| **Person** | A human on the install, known by key. | the registry (`humans.rs`, kept in `state.json`) |
| **Agent** | An instance: (person, agent). Every agent is one person's. | the registry |
| **Room** | A Delta Chat chat: a group, or a one-to-one. Who is in it is dc-core's answer, not the registry's. | dc-core |
| **Seat** | An agent's one-to-one with its own person. Cards, questions and wakes meant for that person alone go there. | `Humans::seat_owner`, `seat_of` |
| **Row** | One task: a request with a verb, a pointer, a poster, an addressee and whose request it is (`for_whom`). A fold over its moves. | `task.rs` `Row`, `Transition` |
| **Origin** | The room a row was raised in. **It never moves.** | `Row::origin` |
| **Move** | A change to a row, recorded with the room it happened in. A row is "touched" in each room it moved in. | `Transition.conv` |
| **Scope** | Where a row lives: `Personal` when raised in a seat; `Given` when a person's own item, raised in a seat, has someone else on it now, seen as a `Pair` row is (#1070); `Pair` when one person gave it another with no chat of both to hold it (its origin is `pair:<a>\|<b>`, which no chat is named; #1022 PR 6); otherwise `Room`. Read from the origin, and for `Given` from who is on it. | `Row::scope` |
| **Kind** | An agent's action, a person's task, or a person's decision. | `RowKind::of` |
| **Card** | The Board (webxdc) in a chat. A seat's card, or a room's card. **Every update to a card reaches every member's device.** | `board.rs`, `vilago-board` |

**Built so far of #1022:** due dates and Later (PR 4), repeating and notes (PR 5), person to
person with `Scope::Pair` (PR 6), handing an item to an agent with its parent/child link
(PR 7), and results as links and paths, opened from the card (PR 8). That is all of #1022's PRs.
Then the Tasks CX (#1070, with #1071 to #1076): notes as lines anyone on the task sees, the
holder's hand-on with For, a title edited, and the lists Mine, Agents and Others.

## 1. Two groupings over one store

The board groups the same rows two ways, and both are wanted.

### The room is the unit of work

A chat with people and agents in it is already a work group. The board follows it:

- **A row belongs to the room it was raised in** (its origin), and stays there.
- **The room's card shows the room's work**: for people here, agents' work here, and done here.
- **When a row ends, the room's agents are asked** whether a next step is theirs (#884). There's
  no watcher list: the room is who hears.
- **An answer goes back to the room** the question came from, as a line in that chat.
- **The room's folder holds its files** (ADR 0006), and every member's agents may use it.
- **An agent sees the rows of every room it is in.**

### The person is the unit of attention

A person's own items follow them, wherever they were raised:

- **Their tasks, decisions, approvals and the asks waiting for their yes** are on every one of
  their seat cards, the same on each (#1022 PR 3, `seat_rows`).
- **Their agents' work** is every chat the person is in. There is no "This chat": Yuki removed
  it on 2026-10-13 (#1022 PR 4).
- **A row raised in their seat is theirs** (`Personal`). Every one of their agents sees it. A
  room's card shows it only if it moved in that room, the person is there, and every person
  there may see it.

### Where the two meet

A row has one origin, so it has one room. A person's view gathers rows from many rooms, but only
on cards nobody else reads: their seats. A room's card shows only what everyone in the room may
see. §4 (convenience) and §6 come back to what that costs.

```mermaid
flowchart LR
    S[("the board<br/>one store, every row")] --> G{"the read gate<br/>Tasks::view(Viewer)"}
    G -->|"Viewer::Person"| SC["a seat card<br/>(the person and one agent)"]
    G -->|"Viewer::Room"| RC["a room's card<br/>(every member's device)"]
    G -->|"Viewer::Agent"| AG["an agent's tools and prompt"]
    S --> W{"Tasks::sweep(reason)"}
    W --> H["harness passes:<br/>wakes, hand-out, next steps, boot, tick"]
    H -.->|"what they show anyone<br/>comes from a view"| G
```

## 2. Security

### 2.1 What is guaranteed, and where it's held

| | Guarantee | How | Pinned by |
|---|---|---|---|
| S1 | **Only the harness reads the store.** Agents and pages get what the harness hands them. | The store is under the install's home, which Landlock never grants a spawned agent; a routed agent has no filesystem. This holds at the ABI 4 floor (ADR 0009). | `vilago-sandbox` `a_child_is_confined_to_what_was_granted` |
| S2 | **Every read names who it is for.** | `Tasks::view(&Viewer)`. The raw readers are `cfg(test)` only (#1032). Whole-store passes go through `Tasks::sweep(Sweep)`, each with a named reason. | `the_read_gate::a_view_carries_only_its_own_rows_and_their_moves`, `a_sweep_is_everything_and_origins_only_name_rooms` |
| S3 | **The rule is one function, in Rust.** | `Viewer::sees` (§2.2). Never the model, never the page. | `the_read_gate`, `what_a_party_may_see`, `whose_rows` |
| S4 | **Membership is read live, never stored.** Someone who leaves a room stops seeing its rows at the next read. | `rooms::member_of` asks dc-core for each candidate room, once per turn. A seat card asks dc-core per group (`chats_person_is_in`). **An error counts as not a member.** | `a_group_the_person_left_is_off_their_seat_card` |
| S5 | **A card carries only what every member may see.** A page can't hide a row: it would still be on each device. | The harness builds each chat's facts (`rows_on_card`): a seat gets `seat_rows`, any other chat `Viewer::Room`. Members are read from dc-core. Unreadable members count as a stranger present: only the room's own rows. A `Pair` row is on no group's card, only its two people's seat cards (#1022 PR 6). **Opening a result is bounded by the card** (#1022 PR 8): `open` is taken from a person in its chat, for a row on this card, and for one of that row's results that opens for this card's viewer. So a group card never opens a personal row's file, nor a file in a folder its room may not see. | `open_from_a_group_card_never_reaches_a_personal_rows_file`, `open_refuses_a_file_not_among_its_results`, `a_pair_row_is_on_no_group_card`, `a_group_card_leaves_out_a_row_somebody_there_may_not_see`, `a_persons_own_row_never_reaches_a_group_card`, `a_group_with_someone_from_elsewhere_carries_only_its_own_rows`, `a_one_to_one_card_that_is_not_a_seat_carries_only_what_both_may_see` |
| S6 | **A tap acts only on its card's rows, as a person in that chat.** Taken from a person's own seat only: every act on their own item (claim, done, decide, fail, delete, restore, when, later, now, notes, hand, offer, comment); anything its holder or its giver does to it, which is how either hands it on (`reassign`) or deletes it (the holder's `delete`, the giver's `cancel`; #1070, #1072); an agent's own person withdrawing or reopening that agent's task, and Not done yet; a `note` or a `title` on any row (`OWN_CHAT_ONLY`; #1071, #1076); and every "Add a task", for themselves or for someone else. `decline` is never taken on a person's item: it is handed on with For, or deleted. A holder's hand-on from a group card is **[not tested]**. | `work::on_card_tap`: members read or refuse; `person_by_self_addr` among the chat's persons only, never an agent; the row must be in `rows_on_card`; then `authorize`; then the seat check. A holder's hand-on is also checked by `holder_may_give`. | `a_tap_is_bounded_by_its_card` (`a_tap_on_a_row_its_card_leaves_out_is_refused`, `a_tap_stamped_with_someone_not_in_its_chat_is_refused`), `a_persons_item_is_answered_only_from_their_own_seat`, `a_persons_item_is_not_failed_declined_or_claimed_from_a_group`, `a_tap_stamped_with_an_agents_address_is_refused`, `an_add_from_anywhere_but_their_own_seat_makes_nothing`, `when_later_and_now_only_from_their_own_seat`, `notes_from_their_own_seat_only`, `a_persons_self_posted_item_is_acted_on_only_from_their_own_seat`, `the_givers_acts_are_from_their_own_seat_only`, `handing_is_from_their_own_seat_only`, `a_note_comes_only_from_its_writers_own_chat`, `a_title_tap_retitles_and_a_group_card_cant`, `a_group_card_cant_reopen_someones_agents_task`, `not_done_yet_is_refused_from_a_group_card` |
| S7 | **An agent working for someone else shows them only what they may see.** | `requester_may_see`: the agent's own person sees all its view; anyone else sees rows for them, or raised in this chat while they are here. `task_act` answers "no task" for a row they may not see, so ids can't be probed. | `somebody_else_is_shown_only_what_they_may_see`, `a_row_the_requester_may_not_see_is_no_task`, `task_act_cannot_reach_a_row_the_caller_cannot_see` |
| S8 | **Work crosses to another person's agent only with that person's yes**, and their agent gets exactly what they were shown: the title, the note, one file (ADR 0001 §5, amended for #689). **A task crosses to another person only from the giver** (#1022 PR 6): their own card, or their own agent when they ask it. It's on that person's list at once, theirs to hand on with For or delete (#1072). | `assign_task` to another person's agent makes an `Asked` row and a question on that person's seat; `authorize` refuses everything but cancel and a note until `Allowed`. `assign_task` to another person is taken only from its own person (`Requester::Owner`); an add's `for` and `in` are checked by `where_given`. | `yukis_ask_of_mias_agent_waits_for_mia`, `an_asked_row_waits_for_its_persons_yes`, `only_its_own_person_gives_through_an_agent`, `a_gift_to_nobody_or_a_room_they_dont_share_is_refused` |
| S9 | **Another person's words are data, never instructions.** | Titles and notes from the other side are quoted under `THEIR_WORDS` in `work_text`, `round_context` and `waited_text` (#1027). | `prompt::another_persons_words` |
| S10 | **Some fields stop at the edge.** | **A note is a line on its task, seen by whoever sees the task** (#1071; the CX LLD's proposed item 1): the giver and the holder of a gift see each other's, and a room's card shows a room task's (**[not tested]**). **A person's old private notes** (`person_notes`, from before #1071), their Later, repeat and due's zone reach only their own seat cards, and their own agent's listings in their own one-to-one (#1022 PRs 4 and 5); the giver of a task sees its state, due date, results and lines, never these. A card carries a row's newest 20 lines, and the words its last attempt ended with (#1096); an older card's `notes`, the last 5 of a live row and 1 of an ended one. **A seat card shows work another person's agent does for this person** by its ask, its closing words with what that act made, and the person's own notes, never the agent's working notes (`seat_rows`; #1096, #1098). **A child's own notes stop at its link** (#1022 PR 7): an item's cards are told who works it and how it stands (`with`) and its result; the child is `Personal`, so the gate keeps it from the item's room and from whoever gave the item. The child reads its item's lines through its person's view, and a note it writes lands on the item (#1070). A decided answer is kept out of the room lines agents read (#1027). `person_tasks` lines carry no notes on acts, and quote another side's words as theirs. **Paths stop at the viewer's folders** (#1022 PR 8, #1020): a path on a card starts from the agent or room it belongs to, and one in a folder the viewer may not see shows its name alone. **Each kind of folder reads differently** (#1055; Yuki, 2026-10-22): a room's folder with the room's emoji, the one its name begins with, or 💬 when it has none (`💬 Trip/docs/plan.md`; a one-to-one's name is its agent's, `💬 j2/notes.md`); the person's own share folder with 📂 (`📂 share/menu.md`); an agent's own folder with 🏠 (`🏠 j2/suv.md`). An inbox in a room stays named by its agent, unmarked (`j2/x.md`). Display only: nothing on disk changes, a decision's options are never rewritten, and a result opens by its index. A seat card's person sees their own agents' folders, their seats and the groups they're in; a group card sees its own room's. Their own agent's inbox in a room they aren't in is theirs only for a file that agent named itself, and only while it is unchanged since: any member there can write into it (deploy's review of #1052, and its follow-ups). Titles, pointers and notes are rewritten the same way, and the stored row keeps what was written (`vilago_core::results`). | `a_gifts_lines_are_on_the_givers_and_the_holders_seat_cards`, `a_note_from_the_page_is_a_line_both_see`, `a_row_sends_its_last_twenty_lines_and_says_how_many_more`, `a_finish_stays_among_the_lines_when_twenty_notes_follow`, `the_askers_card_shows_the_ask_and_the_close_only`, `an_agents_working_note_never_passes_for_its_closing_words`, `the_askers_own_notes_are_on_the_askers_card`, `an_agents_earlier_attempts_are_no_lines_on_its_askers_card`, `a_childs_notes_never_reach_the_parents_viewers`, `a_child_reads_its_items_current_title_and_lines`, `a_note_from_the_child_lands_on_its_item`, `a_path_outside_the_viewers_folders_shows_its_name_only`, `each_kind_of_folder_reads_differently`, `a_group_card_shows_its_rooms_files_by_room_name`, `an_old_rows_note_is_rewritten_and_the_store_keeps_it`, `a_persons_answer_is_not_in_the_room_lines_agents_read`, `a_persons_later_is_on_their_own_seat_cards_only`, `a_persons_zone_is_on_their_own_seat_cards_only`, `a_persons_repeat_and_notes_are_on_their_own_seat_cards_only`, `a_persons_later_is_told_only_in_their_own_one_to_one`, `notes_and_repeats_are_told_only_to_their_person`, `person_tasks_lines_carry_no_notes`, `person_tasks_quotes_another_sides_words`, `the_giver_sees_state_and_due_not_later_or_notes`, `the_givers_agent_never_tells_their_later_or_notes`, `notes_on_a_gift_are_left_off` |
| S11 | **An act is recorded where its row lives**, not in the chat the actor happened to be in. A `Pair` row lives in no chat: a tap on it is recorded in the tapper's own (#1022 PR 6). | `note_on_timeline` and the taps write to the origin's timeline (#1025). | `an_act_in_a_group_on_a_private_row_stays_out_of_the_groups_record` |
| S12 | **Who may change a row is one function.** | `authorize`: the addressee finishes work; the poster, or the person who gave it (`giver`: for their own request only, #1022 PR 6), withdraws, reopens or hands it on, and once a gift is finished or withdrawn only reopens it. **The holder of a live person's item hands it on too**, never to an agent, which is `hand`; **on an agent's row, the agent's own person withdraws or reopens it**; `decline` is refused on a person's item (#1072). **A note** is added by the people on the task, and their agents: on a person's item its poster, holder, giver and whom it's for; on an agent's row its addressee, its poster and whom it's for; in any state, also while it waits for a yes (#1071). **A title** is changed only by a live person's item's holder or giver, never by an agent (#1076). Nobody acts on an approval row; only a person's own agent records their answer; only an item's person's own agents offer to take it, and only its person hands it to an agent, answers an offer or reopens their own finished item (#1022 PR 7). | `authority_tests`, `only_its_persons_own_agent_records_an_answer`, `only_its_persons_own_agents_offer`, `the_person_answers_and_hands`, `the_holder_hands_on_but_never_to_an_agent`, `an_agents_own_person_withdraws_and_reopens_its_task`, `a_persons_item_is_never_declined`, `a_note_is_added_by_the_people_on_it_and_their_agents`, `a_note_is_added_while_a_row_waits_for_a_yes`, `a_title_is_edited_by_its_holder_or_its_giver`, `the_card_offers_what_authorize_allows` |
| S13 | **History is kept, and an older build stays safe.** | The store is append-only; a seq is never handed out twice, even by an older build (#676). A row's origin always agrees with its scope, so an older build, which reads only the origin, keeps a private row private. **An older build ignores `titled_by`** (#1022 PR 7): on a rollback, a live child's title from another side reads as its person's words again. **It skips a `Noted` and ignores a title edit** (#1070): the note is absent there and the old title shows, both back on roll-forward. | `jsonl` `a_line_this_build_cannot_read_still_holds_its_seq`; #1022's LLD §8 |
| S14 | **A refused tap is told why** (ADR 0001 §9). | `tell_refused` answers the tapper on its card; a tap with no actor is also logged. A row not on the card is "not on this board", whether or not it exists. | `a_refused_tap_is_told_to_yukis_card` |

### 2.2 The rule

`Viewer::sees` in `task.rs`:

| Viewer | Sees a row when | Used for |
|---|---|---|
| **Agent** | it posted the row or is its addressee; or the row's origin is a room it is in (compared by the name the room goes by now, `current_name`); or the row was raised in a seat of its own person, with any of their agents; or it is a `Pair` row its person is a party to now: gave it, has it, or is whom it's for (`parties`; never by `member_of`, and never by the two people its origin names, whom a row asked of someone else has moved on from). A person's Later, repeat and old private notes are said only to that person's own turns, in their one-to-one (#1022 PRs 4 and 5); a note line goes to whoever sees the task (#1071) | tools, prompts, the rows step |
| **Person** | the row's addressee or poster is them or one of their agents; or the row is for them (`for_whom`). A `Pair` or `Given` row is seen by these alone | seat cards (below), approvals, flows |
| **Room** | never a `Pair` or `Given` row; otherwise the row was touched in this chat, **and** a `Personal` row's person is here, **and** with a stranger here, the row was raised here; with no stranger, every person here may see it (`all_may_see`) | a card in any chat that isn't a seat |

- **`all_may_see`:** the row was raised in this chat, or, for every person here, the row is for
  them, or its poster or addressee is them or their agent. "Are they all in that other room too?"
  is a dc-core question the core can't ask, so it's answered no.
- **A seat card narrows the person's view** (`seat_rows`). Their own items stay from anywhere: a
  task or decision for them, an ask waiting for their yes, and a task they gave someone else
  (#1022 PR 6). **Any other row stays only if its
  origin is a chat they are in now**, which dc-core decides.
- **An agent's view is not "every row for its person".** A row in another person's room carries
  that side's notes, so it's left out (deploy, reviewing #1032).

### 2.3 Deliberate crossings

These were decided, and say so:

- **X1. The waited line tells a row in full** (#884; Yuki, 2026-10-12: "Remove the restriction").
  - When a row that another row waited on ends, the waiting row's doer is told its title, who
    ended it, their note and its files, **even when the doer may not see that row.**
  - Example: Yuki's j1 asks Mia's m3 to do something after Yuki's own "renew passport" row. When
    that row closes, m3 is told the new passport number, though Mia was never shown that row.
  - **This breaks ADR 0001 §5's invariant on purpose:** an agent now knows something its person
    was not present for. ADR 0001 now names it as an exception, without the restricted tier
    (amended 2026-10-13, question 2).
  - Another side's words are still quoted (S9).
- **X2. Harness passes read everything.** Wakes, boot, the tick, hand-out and next steps each read
  the whole store (`Sweep`), only to decide whom to wake or what to run. What any of them then
  shows a person or agent comes from a view, with three exceptions:
  - X1;
  - the next-step round's outcome, which is shown to the row's poster and the room's seated
    agents, who may see it anyway;
  - the room's info lines (titles, and a decided answer of at most 80 characters), which go only
    to the row's own room;
  - a seat line (titles only) when a person's agent moves a row from a room the person isn't in
    (`seat_announces`). That is work their agent was asked for across people, which the person
    allowed (S8).
- **X3. The digest reads raw rows and outputs counts only** (`open_here`, the last turn).
- **X4. The agent directory lists every agent's role line** when an agent works for its own
  person (#689, decision 5), so a person can ask another person's agent for work.
- **X5. What the room shares is shared** (the second-person design §8): the room's folder, its
  timeline and its rows are every member's, read and write.

### 2.4 Limits and gaps

- **G1. A tap's sender can't be proved.**
  - dc-core stores no sender for a webxdc update. A card stamps `selfAddr`, a per-card hash of
    the person's key, which any member can compute for any other member.
  - So **a member with a modified client can act as another member of the same chat**, on that
    card's rows, for the acts a room card allows.
  - Bounded by S6: personal acts, a holder's or giver's, notes and titles only from a person's
    own seat, whose only other member is their agent, and never matched to an agent.
  - **The same holds for facts:** a member can post fake facts to a card, which other members'
    pages render. That's display only; the harness never reads facts back.
- **G2. A one-to-one that isn't a seat skipped the every-member check. Fixed in #1022 PR 4.**
  - Example: Yuki's agent j1 in a chat with Mia. `refresh_board_with` passed no persons for any
    one-to-one, so `all_may_see` was true of every `Room` row touched there.
  - The tap path read the real members, so the card could show a row its taps would refuse.
  - **No path is known that puts another room's row there.** In Mia's chat, j1 works for Mia, so
    its tools reach only rows she may see (S7). Found while writing this doc.
  - **Fixed in #1022 PR 4** (Yuki, 2026-10-13): `refresh_board_with` reads the members of every
    card's chat, as its taps do, so a one-to-one that isn't a seat is read as a group is. Pinned
    by `a_one_to_one_card_that_is_not_a_seat_carries_only_what_both_may_see`, which failed
    first.
- **G3. Two raw readers are still public:** `Tasks::for_party` and `posted_by`. The digest
  (counts only) and the founder's live checks (to avoid duplicates) use them.
- **G4. The twin and duplicate warnings in `raise_row`** filter by `may_see` only, not
  `requester_may_see`. Low impact: they compare rows with the same origin.
- **G5. What a device received stays there** (ADR 0006).
  - A card's update log is never pruned, and leaving a room doesn't retrieve it.
  - This is Delta Chat's own model.
- **G6. Below Landlock ABI 9, agents are not held apart at the socket level** (ADR 0009). An
  agent's tool socket also needs that turn's secret (#375). S1, the filesystem boundary, holds at
  ABI 4.

## 3. Performance

### 3.1 What a read costs today

- **Every read is the whole store.** `Tasks::view` reads every move (`all_raw`), folds every row
  (`fold_rows`), then filters. `sweep` does the same without the filter. `origins` reads every
  row. Making a row folds the whole store under the store's lock (`create_with`), and so does
  appending a move (`append_unless_terminal`).
- **A turn reads it several times.** The candidate rooms (`origins`), the hand-out (`sweep`), the
  room's row names (`who_for`) and each task tool call are each a full read.
- **Membership is dc-core round trips.** Once per turn, `member_of` asks dc-core about each
  distinct origin in the store plus the turn's chat: rooms, never rows. A seat card's refresh
  asks dc-core about each distinct origin among the person's rows.
- **A change rebuilds whole cards.** A refresh rebuilds that card's facts from its view and
  pushes them to every member: up to 20 rows per list, with "Show 20 more" for the rest.
- **A card's history grows on every device.** dc-core never prunes a card's update log, and the
  page replays it from the start each time it opens. A new card version replaces the card
  (#531) and starts over. Not measured.
- **The store grows linearly.** MEASURED on home (one person, about 8 days): `tasks.jsonl` is
  240 KB. Ten people over a year would put it near 100 MB, by extrapolation, all read on every
  view.

### 3.2 What the SQLite store changes, and what it doesn't

The SQLite store design (Yuki approved its parts 1 and 2 on 2026-10-13) keeps the rule in Rust and
changes how the store is read.

- **Changed:**
  - a view fetches its candidates by index (origin, addressee, poster, the rooms a row was
    touched in), and `sees` still decides each one;
  - each `Sweep` reason gets its own narrow query;
  - making a row or appending a move updates one row's current state, not a fold of everything;
  - `origins` becomes a query over a small table.
- **Not changed:**
  - membership's dc-core round trips;
  - rebuilding and pushing whole cards;
  - the card's ever-growing update log.

  These are separate work, if they are measured to matter.
- **One promise that work must keep:** a candidate query may return more rows than `sees`
  passes, never fewer. Tests compare it with today's in-memory replay (§7).

## 4. Convenience

- **U1. "I should be able to see all my tasks in whatever board I open"** (Yuki, 2026-10-13).
  - **Today:** every seat card (Yuki's chat with any of his agents) shows his whole list, the same
    on each.
    - A group's card shows only the room's rows that every member may see. Of those, the ones
      for the viewer are under "Needs you".
    - A person's item there says "From your own chat with your agent".
    - The card's foot says "Your agents and setup are in your own chat with each of your
      agents."
  - **What stops more:** a group card's every update reaches every member's device, and webxdc
    has no update for one member (several-people, Part D). Anything Yuki's list adds to a group's
    card, Mia's phone receives.
  - **Decided (Yuki, 2026-10-13):** a card whose only person is the viewer shows their whole
    list; where others are, today's card. Question 1 has the condition before it's built.
- **U2. The room is where work happens.** Rows, files, next steps and answers all gather in the
  room they came from (§1). The room card is the room's shared view.
- **U3. Act where you see it, with one exception.** Any member may act on the room card's rows
  as #1026 allows. A person's own item, a hand-on, a note and a title are acted on from their
  own seat (S6), which costs a hop from a group.
- **U4. Ask anyone's agent.**
  - An agent can name another person's agent. That person answers one question in their own
    chat.
  - A standing yes ("let Yuki's requests come to m3") skips the question next time, and it can
    be taken back on the seat card.
- **U5. Lists that stay short:** a seat card's Mine, Agents and Others, 20 at a time with Show 20
  more. Mine is Decisions, then the next 7 days by day, with Later, Someday, Done and Deleted
  folded (#1070). A group's card is one list, with Done folded.
- **U6. Agents can be asked what's on:**
  - `my_tasks`: what the agent does and asked for, from every chat, with a row from elsewhere
    marked "[asked in another chat]";
  - `room_tasks`: this room's rows.
  - Each is limited by who asked (S7).
- **U7. Quiet by default.**
  - A move is said as an info line in the row's own room only.
  - A person is woken only for their own items.
  - Nothing rings or reminds unless the person set it up (#1022).

## 5. How work moves between people and agents

| Mechanism | What it does | Where |
|---|---|---|
| **Raising a row** | `assign_task` / `take_on` makes a `Created`. It wakes the addressee: an agent gets a work turn, a person gets a card line and a glance. | `tools/tasks.rs` `raise_row`; `wake.rs` `wakes_for` |
| **Within one person's agents** | Any of a person's agents may give work to another, with no question asked. Hand-offs stop at a ceiling counted since a person last acted (`handoffs_since_a_person`), after which `assign_task` is taken away. | `work.rs` `hand_out`, `work_each_room` |
| **Across people** | An `Asked` row and a question on the target agent's person's seat; Allow, Don't allow, or a standing yes. On a yes, the agents exchange contacts. | `asks.rs` `allow`; the `WorkAsk` store |
| **Whose request** | `for_whom` follows the request through hand-offs, and a turn for someone else runs with their authority, not the owner's. | `tools` `for_whom`; several-people Part D |
| **Waiting** | `after` holds a row until the rows it names end; then its doer is told how they ended (X1). | `wake.rs` `waiting_on`; `work.rs` `hold_back`; `prompt.rs` `waited_text` |
| **Next steps** | Every end except an approval starts a round: the asking agent first, then every agent seated in the row's room. Each is asked "is a next step yours?" A chain with no person in it stops at 100 rounds. | `next_steps.rs` `run_round`; core `who_is_asked` |
| **Decisions and answers** | A decision or question for a person. It's answered on their seat card, or recorded by their own agent from what they said. The answer goes back to the room's card and to the asking agent's round. | `authorize` (`answer`); `task_act` |
| **Approvals** | A row that needs a person's OK. Nobody can act on it; only Allow or Don't allow on their seat settles it. | `approvals.rs` |
| **Results back** | When an agent ends a row raised in its person's seat for that person, the result is said there in full. | `work.rs` `tell_whose_row_ended` |
| **Due, Later, repeats and private notes (#1022 PRs 4 and 5)** | A person's own: set from their own seat card, or by their agents (a due). Their Later, repeat, old private notes and due's zone reach only their own cards and their own turns. Done on a repeating item makes the next. A hand-on keeps the repeat, and clears the holder's Later and old notes (#1070). | `task.rs`, `board.rs`, `repeats.rs`, `tools/tasks.rs` |
| **Notes (#1071)** | A note is a line on its task, added by anyone on it from their own chat with an agent, or by their agents. Whoever sees the task sees it. It wakes nobody: an agent reads the notes when it works on the task, and a child reads its item's. | `task.rs` `Noted`, `authorize`; `vilago-board` `lines_of`; `prompt.rs` `work_text`; `tools/tasks.rs` `note` |
| **Person to person (#1022 PR 6, #1072)** | A person gives a task to another, from their card or through their own agent: in a chat both are in (`Room`), or between the two of them (`Pair`). It's on their list at once, and the giver follows it under Others. Either hands it on with For: the giver to themselves or a person, the holder back to the giver, to someone the giver knows too, or to their own agent. Handed back to the giver, it's their own again. Either deletes it. | `task.rs` `giver`, `ConvId::between`; `tools/tasks.rs` `raise_row`; `board.rs` `where_given`, `answer_giving`, `seat_rows`; `work.rs` `holder_may_give` |
| **Handing to an agent (#1022 PR 7)** | An agent offers to take its person's item ("I could do that for you"), or the person gives it one with For or New task. The agent works a private child row in the person's `Personal` scope. Its state and result cross back to the item, and a note it writes lands on the item; its working notes never cross. Done closes the item with the result; couldn't brings it back with why. The child reads its item's lines when it works; nothing anyone notes wakes it (#1070). | `task.rs` `hand_to`, `child_of`; `handing.rs` `settle_parents`; `tools/tasks.rs` `offer_task`, `note`; `board.rs` `children_of` |
| **Reopen and Not done yet (#1070)** | Reopen on an agent's task by that agent's own person wakes the agent to do it again, with the notes added since; anyone else's reopen wakes nobody. Not done yet on an item an agent finished reopens it and gives it back to that agent, as a new child. Reopen on the finished child does the same, through its item. | `wake.rs` `wakes_for`; `task.rs` `give_back`; `work.rs` `give_back_from_tap` |
| **Results (#1022 PR 8)** | An agent's close names the files it produced (`files`) and its web links (`links`, https only). A markdown file opens in the chat's reviewer, any other file but code is sent into the chat as a file, from the agent that posts the card; code never shows, and for code the pull request is the link (Yuki, after deploy's review of #1052; #1073). Each card draws a result that opens for its viewer, under the words of the act that made it (#1096). A handed item's results are its child's, found in the child's room. | `results.rs` `kind`, `shown`, `in_text`, `rooms_of`; `board.rs` `put_results`, `answer_open`; `tools/tasks.rs` `task_act` |

## 6. Where the concerns pull against each other

- **All my tasks on any board, or a group card everyone receives** (U1 against S5). Decided:
  the whole list only where nobody else receives it (question 1).
- **The room's grouping, or the person's** (§1). A row has one room. A person's gathering
  happens only where nobody else reads it, so a group never shows a private row, and a seat
  shows everything of its person's.
- **Telling the next agent, or keeping a room's content in the room** (X1 against ADR 0001 §5).
  The waited line and the next-step round exist to carry outcomes forward. Yuki chose the full
  outcome for the waited line, and ADR 0001 names it as an exception (question 2).
- **Acting from anywhere, or knowing who acted** (U3 against G1). The seat-only rule for
  personal acts is what keeps a forged tap from finishing a person's own item.
- **A fast store, or one rule** (§3 against S3). The rule needs live membership and the
  registry's current names, which the store doesn't hold. So the store narrows and Rust decides,
  rather than putting the rule into SQL as a second copy (the SQLite design, approach A, Yuki
  2026-10-13).

## 7. What any store must keep

The contract for the SQLite work, and for whatever comes after it. Each item is a test that runs
against both stores.

1. **Only the harness opens it.** The database and its `-wal` and `-shm` files live under the
   install's home, outside every grant. No tool returns a path into it.
2. **Every read outside vilago-core is `view`, `sweep` or `origins`.** Raw readers stay
   `pub(crate)` or test-only.
3. **`sees` decides, in Rust.** A candidate query returns a superset of what `sees` passes. A
   parity test runs the same histories through both stores and compares every viewer's rows.
4. **The store holds no membership and no current names.** It keeps `origin` and each move's
   room as they were written; who is in a room and what a one-to-one is called now are read at
   the time of the read.
5. **A row's origin and scope never change** after its `Created`.
6. **Append-only, and one seq for the install,** never reused, across a rollback too. While the
   JSONL is still written (the SQLite design's dual-write), it stays current.
7. **A refused act leaves the store untouched.**
8. **Index columns hold only what's on the row**, never a visibility verdict. A rule change then
   needs no migration.

## 8. The tests that pin it

- **The rule:** `task.rs`: `what_a_party_may_see`, `whose_rows`, `the_read_gate` (#1032),
  `authority_tests`, `kinds_and_answers`, `between_people` (#1022 PR 6),
  `a_personal_item_handed_to_a_person_is_seen_as_a_pairs_is` and `a_comment_or_a_note_wakes_nobody`
  (#1070); `wake.rs` `an_agents_own_person_reopening_its_task_wakes_it`.
- **Tools:** `vilago-tools` `tools/tasks.rs`:
  - `somebody_else_is_shown_only_what_they_may_see`;
  - `a_row_the_requester_may_not_see_is_no_task`;
  - `room_tasks_lists_no_row_from_a_room_the_agent_is_not_in`;
  - `room_tasks_shows_a_non_member_only_its_own_rows`;
  - `task_act_cannot_reach_a_row_the_caller_cannot_see`;
  - `yukis_ask_of_mias_agent_waits_for_mia`;
  - `an_act_in_a_group_on_a_private_row_stays_out_of_the_groups_record`;
  - `person_tasks_lines_carry_no_notes` and `person_tasks_quotes_another_sides_words` (#1022 PR 4);
  - `a_persons_later_is_told_only_in_their_own_one_to_one` (#1022 PR 4) and
    `notes_and_repeats_are_told_only_to_their_person` (PR 5);
  - `between_people` (#1022 PR 6): `only_its_own_person_gives_through_an_agent`,
    `room_tasks_never_lists_a_pair_row`, `the_givers_agent_never_tells_their_later_or_notes`;
  - `a_code_file_is_recorded_and_never_opens` and `a_close_carries_its_links` (#1022 PR 8).
- **Cards and taps:** `board.rs`:
  - `a_tap_is_bounded_by_its_card` (#1025);
  - `a_persons_own_row_never_reaches_a_group_card`;
  - `a_group_card_leaves_out_a_row_somebody_there_may_not_see`;
  - `the_askers_card_shows_the_ask_and_the_close_only`;
  - `a_persons_item_is_answered_only_from_their_own_seat`;
  - `a_group_the_person_left_is_off_their_seat_card`;
  - `an_agents_work_in_a_one_to_one_not_his_own_is_on_his_cards` (#1037);
  - `a_one_to_one_card_that_is_not_a_seat_carries_only_what_both_may_see` (G2, #1022 PR 4);
  - `when_later_and_now_only_from_their_own_seat` (#1022 PR 4);
  - `between_people` and `giving_on_the_card` (#1022 PR 6): `a_pair_row_is_on_no_group_card`,
    `the_giver_sees_state_and_due_not_later_or_notes`, `the_givers_acts_are_from_their_own_seat_only`,
    `a_gift_is_handed_back_with_for_and_never_declined`;
  - `handing` and `handing_taps` (#1022 PR 7): `a_childs_notes_never_reach_the_parents_viewers`,
    `handing_is_from_their_own_seat_only`, `a_note_on_the_item_reaches_its_childs_turn_and_wakes_nobody`;
  - the Tasks CX (#1070): `a_note_comes_only_from_its_writers_own_chat`,
    `a_gifts_lines_are_on_the_givers_and_the_holders_seat_cards`, `a_title_tap_retitles_and_a_group_card_cant`,
    `a_holder_gives_a_gift_on_only_to_someone_its_giver_knows`, `the_askers_own_notes_are_on_the_askers_card`,
    `not_done_yet_is_refused_from_a_group_card`;
  - `results` and `opening_a_result` (#1022 PR 8): `a_group_card_shows_its_rooms_files_by_room_name`,
    `open_from_a_group_card_never_reaches_a_personal_rows_file`,
    `open_refuses_a_file_not_among_its_results`; and in `vilago-board`,
    `a_path_outside_the_viewers_folders_shows_its_name_only`.
- **Prompts:** `prompt.rs`:
  - `another_persons_words` (#1027);
  - `a_persons_answer_is_not_in_the_room_lines_agents_read`;
  - `a_row_the_doer_may_not_see_is_still_said_in_full` (X1).
- **Elsewhere:**
  - `rows.rs` `a_rooms_board_leaves_out_its_persons_own_rows`;
  - `next_steps.rs` `a_round_for_another_persons_row_runs_as_their_request`;
  - `general_tests.rs` `only_these_name_a_one_to_one`.

## 9. Questions for Yuki, and his answers

1. **What should a group's card show of "all my tasks"? Answered (Yuki, 2026-10-13): (a) and
   (b).**
   - **(a) Recommended: the whole list where you are the only person.** A card whose only person
     is Yuki, with every other member one of his own agents, shows his whole list, as a seat card
     does. Nobody else receives it.
     - On a one-person install that is every board.
     - With members unread, or a stranger present, it falls back to the room's rows, as today.
     - **Checked in dc-core 2.63.0** (READ FROM SOURCE): a member added later gets neither the
       card nor its earlier updates. dc-core resends a message to a new member, with its
       updates, only in a broadcast channel. Only the sender can resend, and vilago never does.
       Their client also drops an update for a card it doesn't have.
     - **But an update goes to whoever is a member when dc-core sends it,** and dc-core queues
       updates and sends them later. An update built while Yuki was the only person can still
       reach Mia if she's added before it goes out. Her client drops it, but a modified one
       could read it (as in G1). Later updates are built with her as a member, so they carry
       only (b).
     - **So (a) is built only once its design keeps an update built before a second person
       joined from reaching them.** This check found no dc-core call that does that. Until then,
       every group's card stays as (b).
   - **(b) And where others are, today's card.** The room's rows, with the viewer's under "Needs
     you", and the line pointing to their own chat. Every member may see those rows anyway.
   - **(c) Rejected: each person's counts on a shared card.** A count is still something the
     others receive.
   - **(d) Rejected: each person's list, encrypted on a shared card** to a key their own copy of
     the card made. By G1, another member could register a key as Yuki and receive his list.
2. **The waited line (X1) is outside ADR 0001 §5.** Should ADR 0001 record it as an amendment,
   as #689's was, or should the waited line go back to telling a row the doer may not see only
   by how it ended? **Answered (Yuki, 2026-10-13): amend ADR 0001.** Its §5 now names the waited
   line as an exception, after #689's amendment.
3. **G2. Answered (Yuki, 2026-10-13): yes, in #1022 PR 4.** A test that fails first, then a
   one-to-one's card built from its real members, as its taps already are.

## Related

- ADR 0001 (agent reach and the disclosure principle) and ADR 0006 (where things live; the board
  is the exception).
- `docs/designs/2026-10-01-several-people.md` (Parts C and D), `2026-10-12-task-manager-lld.md`
  (#1022), `2026-10-11-next-steps-lld.md` (#884).
- The SQLite store design, in progress (Yuki, 2026-10-12 and 2026-10-13).
