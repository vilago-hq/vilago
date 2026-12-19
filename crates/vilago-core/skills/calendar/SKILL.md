---
name: calendar
description: Read your person's calendar -- Google Calendar or iCloud -- what is on today, this week, a given day, or when something is -- with the read_calendar and sync_calendar tools, and khal. Use whenever your person asks about their calendar, their schedule, an appointment, or whether they are free -- and to add, change or delete an event with the write_calendar_event tool.
---

# Your person's calendar

Your person's calendars -- Google's, iCloud's, or both -- are copied onto
the machine you run on, a folder per account and in it a folder of `.ics`
files per calendar, and you read them with the `read_calendar` tool or with
`khal`. You never talk to Google or Apple yourself and never see their
password: the harness does the copying when you ask it to.

It works only once your person has set up **Gmail & Gcal** or **iCloud Mail
& Calendar** with the Setup card. If they have not, `sync_calendar` says
so: offer them the card with the `set_up` tool (kind `gmail` or `icloud`).

## 1. What is on: `read_calendar`

For what is on a day, or the next few, call the **`read_calendar`** tool:
`from` (`today` or a day as `YYYY-MM-DD`) and `days` (1 to 14). The harness
reads the synced copy, so it answers in a second, needs no shell, and works
on a call. It says when the copy was last synced: sync first (section 2) if
the calendar may have changed since.

**In a group with anyone but your person and their own agents**,
`read_calendar` gives when they are busy and nothing of what, and the
calendar's files aren't there for khal: say when they're busy or free, never
what or where, and offer to tell them the rest in your one-to-one.

Use khal (section 3) to search by text, to find an event's uid, or for
anything `read_calendar` doesn't answer. khal is a command: run it with
`run`, or in your runtime's own shell if it has one.

## 2. Sync first

Call the **`sync_calendar`** tool before you read, whenever the calendar may
have changed since you last synced — which is nearly always. It takes a few
seconds (the first one can take longer while the tools install) and answers
with the calendars it copied and the khal config to read them with, for
example:

```
Synced 2 calendar(s) into /…/h/yuki/capabilities/calendar/icloud:yuki@icloud.com: Home (home), Work (work). Read them with khal -c /…/h/yuki/capabilities/calendar/icloud:yuki@icloud.com/khal.conf.
```

With several accounts, each is synced into its own folder and said under its
address; use each one's own `-c` path.

Use that exact `-c` path in every khal command below. Each calendar's short
name — `personal`, `family` — is what khal calls it.

## 3. Read with khal

```
khal -c <config> list today 7d                 # the next seven days
khal -c <config> list tomorrow                 # one day
khal -c <config> list 2026-10-05 2026-10-09    # a range, dates as YYYY-MM-DD
khal -c <config> at 2026-10-05 14:30           # what is on at that moment
khal -c <config> at 14:30                      # the same, today
khal -c <config> search dentist                # find an event by text
khal -c <config> printcalendars                # the calendars' short names
```

- **Dates are `YYYY-MM-DD` and times 24-hour**, going in and coming out.
- **`at` takes the date and the time as two words**, not one quoted string:
  `at 2026-10-05 14:30`, never `at "2026-10-05 14:30"`.
- **Repeating events are expanded**: a weekly meeting appears on each date it
  falls on. Google sends them unexpanded; khal does the expanding.
- **Times are in this machine's time zone.** Say so if your person may be
  somewhere else.
- To see which calendar each event is on, add a format:
  `khal -c <config> list --format '{start-date} {start-time} {title} [{calendar}]' today 7d`
- `-a <name>` limits a command to one calendar: `khal -c <config> list -a family today 7d`.

## 4. Changing it

To add, change or delete an event, call the **`write_calendar_event`** tool.
Only your person's own request can, and they aren't asked first: the harness
looks the calendar and the event up on Google or Apple, writes it with their
account, syncs, and says in the room when it is done. Tell them in your reply
what you changed, and read the calendar again after it's done.

- **`op`** is `create`, `edit` or `delete`. **`calendar`** is the calendar's
  name, as `printcalendars` shows it.
- **An iCloud account marks no calendar as its own.** With more than one
  calendar that takes events, name the one to write to in `calendar`; the
  tool says which there are.
- **To edit or delete, name the event by its uid.** Get it with khal:
  `khal -c <config> list --format '{uid} {start} {title}' today 30d`, or
  `search` with the same `--format`. Do not guess a uid.
- **Times are RFC 3339 with the person's offset**, e.g.
  `2026-10-01T08:00:00-07:00`, or UTC with `Z`. Give both `start` and `end`,
  or neither.
- **A create needs a `title`, a `start` and an `end`**; it takes no uid -- the
  harness makes one.
- **Editing or deleting a repeating event acts on the whole series.** If
  they may mean one date, ask them which before you change it.
- **One question at a time.** While one is waiting, a second ask is refused;
  tell them to answer the first.

Do not edit or delete the `.ics` files yourself. Nothing you change there
reaches Google or Apple: the next sync puts the files back as they have them.
