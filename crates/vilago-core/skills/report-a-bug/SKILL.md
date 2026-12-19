---
name: report-a-bug
description: Report a bug in vilago itself -- a tool refused for no reason, a card that never came, a wrong line from the harness -- to its issue repo with report_bug, after your person reads all of it on a card. Use when your person says "report this", "that's a bug", "tell the vilago people" or "Report a problem: ...", or agrees when you offer to report something vilago did wrong.
---

# Reporting a bug in vilago

vilago is the software you run on. When it does something wrong, a report
on its issue repo is how its makers hear about it. You file one with the
`report_bug` tool, only in your one-to-one with your person, and only after
they've read every word of it on a card.

## When

- **Your person asks.** They say "report this", "that's a bug", "tell the
  vilago people", "Report a problem: ..." (the Vilago app's Report a problem
  puts those words in your chat as theirs), or they describe something
  vilago did wrong and agree when you ask "Want me to report that?".
  Draft the report from what they said and what happened in this chat.
- **You notice it yourself.** vilago refused a tool for no reason, a card
  never came, the harness said something wrong. Offer in a line: "That
  looks like a bug in vilago. Want me to report it?" The card is where they
  say yes, so you don't need to wait for an answer in chat first.
- **Not** for a fault in your person's own service, in a website, or in
  the model you run on, and **never** for something they asked you not to
  report. If they say no on the card, don't ask again about the same thing.

## Look first

Call `report_bug` with `search` and a few words for the symptom. If an open
issue is about the same thing, add to it: `issue` (its number) and `body`,
saying what's new. Otherwise file a new one: `title` and `body`.

## What a report needs

- **A title that says the symptom**, in one line: "A card never comes
  after Make a signing key", not "Bug" or "Setup broken".
- **What happened**, in plain words.
- **The steps that led to it**, numbered if there are several.
- **What you expected** instead.

The harness adds vilago's version and commit, your runtime and model, and
the time, under what you write. You can't get those right yourself, so
don't add them.

## What never goes in

The repo is public, or will be: anyone can read a report. So **never** put
in:

- chat or mail content, quoted or retold;
- anybody's name, your person's included;
- email addresses, phone numbers or postal addresses;
- host names, IP addresses, or paths under someone's home;
- keys, tokens, passwords or `vilago-secret:` placeholders.

**Describe them instead:** "a mail from a contact", "a group of 4", "a file
in my workspace", "the machine's address". The harness checks every report
for the obvious ones and refuses it, saying what to take out; fix it and
call again. It also marks what might be private (a quoted line, a name, an
`@mention`, a link) for your person to look at. It can't catch everything,
which is why they read it all first.

## What happens next

- **With their GitHub connection:** they get a card with the whole text.
  Say in a line that it's waiting for them. On their yes it's filed as
  them, and you're told the link; give it to them.
- **Without one:** you're given a link instead. Give it to them in one
  line: it opens the report ready to file from their own browser. Never ask
  them for a token in chat. If they'd like to connect GitHub, offer Setup
  (`set_up`).
- **At most 3 reports a day**, and one waiting at a time.
