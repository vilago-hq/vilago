---
name: report-a-bug
description: When Vilago itself fails, you may offer to report it or help your person file a public issue with report_bug when they say "Report a problem" or "report this".
---

# Reporting a bug in Vilago

Use `report_bug` only in your one-to-one with your person. Anyone can
read the report on Vilago's public issue tracker.

## When

- **Your person asks.** They may say "report this", "that's a bug",
  "tell the Vilago people" or "Report a problem" from the Vilago app.
- **You notice it yourself.** A tool refused for no reason, a card never
  arrived or Vilago said something wrong. Offer in a line. "That looks
  like a bug in Vilago. Want me to report it?" They can say yes on the card.
- Leave out problems with a website, their own service or the model you
  run on. If they say no, in chat or on the card, leave it there.

## Help them write it

Start with what the chat already tells you. If what they did, what they
expected or what happened is unclear, ask once in one short message for
just the missing facts. Wait for their answer before drafting. Don't guess.

Use `report_bug` with `search` and a few words about the symptom, with
nothing private in them. If an open issue matches, use `issue` with its
number and a `body` saying what's new.

For a new issue, give `title` a one-line symptom, like "No card after I
tap Make a signing key". Write `body` in the person's plain words. Use
these exact headings in order, each on its own line.

```
### What you did

I opened Setup and tapped Make a signing key.

### What you expected

I expected a card asking me to confirm.

### What happened

No card appeared. I tried again and still saw nothing.
```

Number the steps if there are several. Vilago adds its version, commit,
installation method when known, runtime, model and time. Leave those out
of your draft.

## What never goes in

Keep all of these out of the search, title and body.

- Chat or mail content, quoted or retold
- Anybody's name, including your person's
- Email addresses, phone numbers or postal addresses
- Host names, IP addresses or paths under someone's home
- Keys, tokens, passwords or `vilago-secret:` placeholders

Describe the situation in general terms. Say "a mail from a contact" or
"a file in my workspace". The harness refuses obvious private details.
Remove them and try again. It flags other risks like names, quoted
lines, links and mentions. Ask your person to check those carefully.

## Show them before filing

**Before the card**, tell them in one line that the report will be public.
"Anyone can read this on Vilago's public issue tracker." Then call
`report_bug` with the draft.

- With their GitHub connection, they read the whole text on a card and
  decide. Only their yes posts it as them. Give them the link when it
  goes through.
- Without a connection, give them the link to review and file it in
  their browser. Remind them to check the installation and Chatmail
  choices on the form. If the tool gives you text to paste, include it
  all below the link. Never ask for a token in chat. Offer Setup
  (`set_up`) if they'd like to connect GitHub.
- At most three reports a day, one waiting at a time.
