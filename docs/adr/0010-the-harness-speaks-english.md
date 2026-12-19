# 10. The harness speaks English

## Status

**Accepted** (owner, 2026-09-29, on #41). Built: the rules ask for `PASS` and
`EVERYONE` in English, and `named_a_person` finds a name in any script.

## Context

The #41 audit (2026-09-18) listed everything in the harness that assumes
English. The harness's own words are English in five places:

- the rules agents are given (`system_prompt`, `TRIAGE_RULE`, the pass rules);
- notices it posts in a room ("j1 could not answer");
- board lines ("raised #t4", "could not finish #t7");
- labels it renders into what an agent reads (`[a voice message]`, `5m ago`,
  `you` for an agent's own earlier reply);
- a command a person types (`renew login`, `reauth::ASK`).

It also matches two English words in a model's reply. A triage or answer that
opens with `PASS` declines (`serve::triage_declined`, `answer_declined`), and
the first triage of a round that opens with `EVERYONE` asks every agent
(`ring.rs`). `opens_with` compares the reply's leading letters with the word,
ignoring ASCII case, so a reply that translates the word (`PASO`, `パス`) takes
the turn instead of declining.

The audit ended on the question this ADR answers: are the harness's own words
meant to be localisable, or is English a stated property of the product? Half
localised is worse than either.

## Decision

**English is a property of the product.** The harness's own words stay
English. Nothing is translated, and there is no language setting for a person
or a room.

What people and agents say to each other is not the harness's. A person writes
in any language, and an agent answers in the language its model chooses. This
ADR does not measure or enforce which language that is.

Two things follow, and both are built:

1. **A word the harness matches in a model's reply is asked for in English.**
   Every instruction to write `PASS` or `EVERYONE` says "in English, whatever
   language the room is in" (`prompt.rs`: `PASS_WHEN_OTHERS`,
   `PASS_WHEN_ALONE`, `OPENING_QUESTION`, `already_answered`). The test
   `every_instruction_to_write_the_word_says_to_write_it_in_english` reads the
   triage text each kind of triage turn is sent. Whether models translated the
   word without this was never measured; the rule removes the question.
2. **Whatever reads a person's words works in any script.**
   - `addressed()` lowercases with `to_lowercase` and tests characters with
     `is_alphanumeric`, both Unicode-aware. The #41 audit says `@名前` routes;
     no test here checks that.
   - Voice notes go through the multilingual `ggml-base.bin`. The `.en` model
     was replaced on #41.
   - `named_a_person` compared a message's first whitespace-separated word with
     a person's whole display name. So it never found a two-word name (`Sam Lee,
     can you…`), or a name in Chinese, Japanese or Thai, which put no space
     between words (`张伟，你看呢？`). An agent then answered for the person who
     was asked (ADR 0002 H4). It now checks whether the message opens with the
     whole name, followed by a character that does not continue the word.

## What this rules out

- Translation tables, and a language per person or per room.
- A localised `renew login`. The notice that asks for it says the phrase, so a
  person copies it.

## Left as it is, and why

- `naming::prefix` gives a person whose name has no ASCII letters the serial
  prefix `a`. Serials are used in paths and addresses. Transliterating a name
  is guesswork, and a person can be asked what they would like to be called.
- `edits::check_name_among` refuses an agent named after a person's first
  whitespace-separated word. For a name written without spaces, that word is
  the whole name, so the check still refuses the whole name. It does not know
  which part of `山田太郎` is the given name.
