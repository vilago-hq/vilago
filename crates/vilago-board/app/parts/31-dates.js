// **When** (#1022 PR 4; LLD §3 and §7, mockups 1a, 1d and 2b): a person's
// item's due day, maybe a time, in the zone it was set in, and Later, a step
// at a time. Its section is worked out here, against this device's clock: a
// day is a `YYYY-MM-DD` string throughout.
function ymdParts(ymd) {
  return String(ymd).split("-").map(Number);
}
function utcOf(ymd) {
  const [y, m, d] = ymdParts(ymd);
  return Date.UTC(y, m - 1, d);
}
function addDays(ymd, n) {
  return new Date(utcOf(ymd) + n * 86400000).toISOString().slice(0, 10);
}
// `b` less `a`, in days.
function daysBetween(a, b) {
  return Math.round((utcOf(b) - utcOf(a)) / 86400000);
}
// 0 is Sunday.
function weekdayOf(ymd) {
  return new Date(utcOf(ymd)).getUTCDay();
}
// **The day a Later at `step` is back**, from `today`: `vilago_core::put_off`'s
// rule -- 1 tomorrow, 2 the first Monday after today, 3 the 1st of next
// month, 4 Someday (null). `the_later_days_are_the_same_on_both_sides` runs
// this against it.
function laterUntil(step, today) {
  if (step === 1) return addDays(today, 1);
  if (step === 2) return addDays(today, 7 - ((weekdayOf(today) + 6) % 7));
  if (step === 3) {
    const [y, m] = ymdParts(today);
    return m === 12 ? y + 1 + "-01-01" : y + "-" + String(m + 1).padStart(2, "0") + "-01";
  }
  return null;
}
// The day and the time in `zone` at `ms`; a zone this device doesn't know is
// read as UTC.
function partsIn(zone, ms, opts) {
  const out = {};
  let f;
  try {
    f = Intl.DateTimeFormat("en-US", { timeZone: zone, ...opts });
  } catch (e) {
    f = Intl.DateTimeFormat("en-US", { timeZone: "UTC", ...opts });
  }
  for (const p of f.formatToParts(ms)) out[p.type] = p.value;
  return out;
}
function ymdIn(zone, ms) {
  const p = partsIn(zone, ms, { year: "numeric", month: "2-digit", day: "2-digit" });
  return p.year + "-" + p.month + "-" + p.day;
}
function hmIn(zone, ms) {
  const p = partsIn(zone, ms, { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
  return p.hour + ":" + p.minute;
}
function deviceZone() {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "";
  } catch (e) {
    return "";
  }
}
// The person's day: the zone the harness holds for them, else this device's.
function personZone() {
  return (ZONE_KNOWN && ZONE_KNOWN.zone) || deviceZone() || "UTC";
}
const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
// "Tue 13", and "Fri 9 Oct".
function dayShort(ymd) {
  return WEEKDAYS[weekdayOf(ymd)] + " " + ymdParts(ymd)[2];
}
function dayLong(ymd) {
  const [y, m, d] = ymdParts(ymd);
  // **And its year, when it isn't this one** (#1022 PR 5, PR 4's M8).
  const thisYear = Number(ymdIn(personZone(), Date.now()).slice(0, 4));
  return WEEKDAYS[weekdayOf(ymd)] + " " + d + " " + MONTHS[m - 1] + (y !== thisYear ? " " + y : "");
}
// "3:00 PM".
function timeShort(hm) {
  const [h, mi] = String(hm).split(":").map(Number);
  return ((h % 12) || 12) + ":" + String(mi).padStart(2, "0") + " " + (h < 12 ? "AM" : "PM");
}
// **How a repeat reads** (#1022 PR 5, mockup 2e): `vilago_core::Repeat::said`'s
// words, the week from Monday (Yuki). `the_repeat_words_are_the_same_on_both_sides`
// runs this against it.
const DAY_KEYS = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
const DAY_SHORT = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const DAY_LONG = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
function ordinal(n) {
  const t = n % 100;
  return n + (t >= 11 && t <= 13 ? "th" : ({ 1: "st", 2: "nd", 3: "rd" })[n % 10] || "th");
}
// "A", "A and B", "A, B and C".
function listed(xs) {
  return xs.length < 2 ? xs.join("") : xs.slice(0, -1).join(", ") + " and " + xs[xs.length - 1];
}
function whatSaid(what) {
  if (what && typeof what === "object") return DAY_LONG[DAY_KEYS.indexOf(what.day)];
  return what === "any_day" ? "day" : what === "weekend_day" ? "weekend day" : String(what);
}
// "30 Jun 2027".
function untilSaid(ymd) {
  const [y, m, d] = String(ymd).split("-").map(Number);
  return d + " " + ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][m - 1] + " " + y;
}
function repeatSaid(rep) {
  if (!rep || !rep.rule) return "Doesn't repeat";
  const r = rep.rule;
  const n = r.every;
  const every = (one, many) => (n === 1 ? one : "Every " + n + " " + many);
  let said;
  if (r.type === "daily") {
    said = every("Every day", "days");
  } else if (r.type === "weekly") {
    const days = DAY_KEYS.filter((k) => (r.days || []).includes(k));
    said = every("Every week", "weeks") + " on " +
      (days.length === 1 ? DAY_LONG[DAY_KEYS.indexOf(days[0])] : listed(days.map((k) => DAY_SHORT[DAY_KEYS.indexOf(k)])));
  } else if (r.on && r.on.each) {
    const days = Array.from(new Set(r.on.each)).sort((a, b) => a - b);
    said = every("Monthly", "months") + " on the " + listed(days.map(ordinal));
  } else {
    const t = (r.on && r.on.the) || {};
    said = every("Every month", "months") + " on the " + t.nth + " " + whatSaid(t.what);
  }
  if (rep.until) said += ", until " + untilSaid(rep.until);
  return said;
}
// **How a job's timing reads** (#1045): `vilago_core::Timing::said`'s words
// -- the repeat's, at its times; every few minutes or hours; or once.
// `the_timing_words_are_the_same_on_both_sides` runs this against it.
function timingSaid(t) {
  const hm = (x) => Number(String(x).split(":")[0]) + ":" + String(x).split(":")[1];
  const until = (u) => (u ? ", until " + untilSaid(u) : "");
  if (!t) return "";
  if (t.kind === "repeat") {
    let rule = repeatSaid({ rule: t.repeat.rule });
    if (rule.startsWith("Monthly ")) rule = "Every month " + rule.slice(8);
    return rule + " at " + listed(Array.from(new Set(t.times)).sort().map(hm)) + until(t.repeat.until);
  }
  if (t.kind === "hourly") {
    const m = t.every_min;
    return (m === 60 ? "Every hour" : m % 60 === 0 ? "Every " + m / 60 + " hours" : "Every " + m + " minutes") +
      (t.between ? ", between " + hm(t.between.from) + " and " + hm(t.between.to) : "") + until(t.until);
  }
  const [y, mo, d] = String(t.day).split("-").map(Number);
  const wd = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][new Date(Date.UTC(y, mo - 1, d)).getUTCDay()];
  return "Once, on " + wd + " " + untilSaid(t.day).replace(/ \d+$/, "") + " at " + hm(t.at);
}
// **Where a person's live item sits**: Someday, or Later while it is put off
// to a day after today; else by its due day, in its own zone -- overdue past
// that day, or past its time; today; the next 7 days; or later. A row from
// before PR 4 has neither, and has no date.
function whenOf(r) {
  const now = Date.now();
  const due = dueWhen(r, now);
  if (r.later) {
    // Someday until it is overdue (review I3; LLD Proposed 3), and Later
    // until its day.
    if (!r.later.until) return due === "overdue" ? "overdue" : "someday";
    if (r.later.until > ymdIn(personZone(), now)) return "later";
  }
  return due;
}
// Where its due day alone puts it.
function dueWhen(r, now) {
  if (!r.due || !r.due.day) return "nodate";
  const zone = r.due.zone || "UTC";
  const d = daysBetween(ymdIn(zone, now), r.due.day);
  if (d < 0 || (d === 0 && r.due.at && hmIn(zone, now) > r.due.at)) return "overdue";
  if (d === 0) return "today";
  if (d <= 7) return "week";
  return "later";
}
function timesWord(n) {
  return n === 1 ? "once" : n === 2 ? "twice" : n + " times";
}
// **A person's own item's line, by when** (mockups 1a and 1d), or "" for one
// with no date, which says what is happening as before.
// **An item an agent works now** (#1022 PR 7): with whom, and how it
// stands -- what crosses from the child working it.
function withLive(r) {
  return !!(r.with && LIVE.has(r.with.state) && liveRow(r));
}
function withLine(r) {
  const w = r.with;
  if (w.state !== "claimed") return "with " + w.agentName + " · " + standsMid("asked");
  const at = w.since ? " since " + timeShort(hmIn(personZone(), w.since * 1000)) : "";
  return "with " + w.agentName + " · " + standsMid("started") + at;
}
// **What the work made** (#1022 PR 8; #1073, LLD §5, boards 4f and 5d): each
// result that opens, as this card's viewer reads it, with what it does --
// into the chat's reviewer, or into the chat as a file -- and its web links,
// each opened. A result that opens nowhere (code, or a folder the viewer may
// not see) isn't drawn. A link is drawn only if it is https, and escaped
// always.
const OPENING = new Set();
// A row's results that open, and its https links with their place in
// `links`: what a line's `made` and `linked` point into (#1096).
function filesOf(r) {
  return Array.isArray(r.results)
    ? r.results.filter((x) => x && typeof x.name === "string" && (x.opens === "reviewer" || x.opens === "file") && Number.isInteger(x.i) && x.i >= 0)
    : [];
}
function linksOf(r) {
  return Array.isArray(r.links)
    ? r.links.map((l, k) => ({ l, k })).filter(({ l }) => typeof l === "string" && /^https:\/\/[^\s"'<>]+$/.test(l))
    : [];
}
// **What one act made, drawn** (#1096: under its line): `rs` from
// `filesOf`, `ls` the links themselves; `more` says how many results past
// the ones the card carries (#1052's follow-ups).
function Results({ r, rs, ls, more = 0 }) {
  if (!rs.length && !ls.length && !more) return null;
  const send = ownChat() ? "Send to my chat" : "Send to this chat";
  return html`<div class="results">${rs.map((x) => html`<div class="result"><${Glyph} kind="file" size="18"/><span class="rname">${x.name}</span>${OPENING
    .has(r.id + "/" + x.i) ? html`<span class="hint">On its way to the chat</span>` : html`<button class="linkbtn" data-open=${r.id} data-file=${x.i}>${
    x.opens === "reviewer" ? "Open in the reviewer" : send}</button>`}</div>`)}${more ? html`<div class="result hint">${"and " + more + " more"}</div>`
    : null}${ls.map((l) => html`<div class="result"><${Glyph} kind="link" size="18"/><span class="rname">${l.replace(/^https:\/\//, "")}</span><a
    class="linkbtn" href=${l} target="_blank" rel="noopener">Open</a></div>`)}</div>`;
}
function whenLine(r) {
  if (!STANDING || !mine(r) || !liveRow(r) || !personal(r)) return "";
  const w = whenOf(r);
  const at = r.due && r.due.at ? " " + timeShort(r.due.at) : "";
  if (w === "someday") {
    return r.due && r.due.day ? "Someday · due " + dayLong(r.due.day) + at : "no date · out of the list until you bring it back";
  }
  if (w === "later") {
    return r.later && r.later.until
      ? "back " + dayShort(r.later.until) + " · Later " + timesWord(r.later.step)
      : "due " + dayLong(r.due.day) + at;
  }
  if (w === "overdue") {
    const late = -daysBetween(ymdIn(r.due.zone || "UTC", Date.now()), r.due.day);
    return late > 0 ? late + (late === 1 ? " day" : " days") + " late · " + dayLong(r.due.day) : "late · Today" + at;
  }
  if (w === "today") return "Today" + at;
  if (w === "week") return dayShort(r.due.day) + at;
  return "";
}
// The step a Later tap takes this item to.
function nextStep(r) {
  return r.later ? Math.min((r.later.step || 0) + 1, 4) : 1;
}
const dueKey = (r) => (r.due && r.due.day ? r.due.day + " " + (r.due.at || "24:00") : "9999-99-99");
const byDue = (a, b) => dueKey(a).localeCompare(dueKey(b)) || byMade(a, b);
const backKey = (r) => (r.later && r.later.until) || (r.due && r.due.day) || "9999-99-99";
const byBack = (a, b) => backKey(a).localeCompare(backKey(b)) || byMade(a, b);

