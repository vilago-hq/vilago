// **The settings for Agents and Setup** (#802, #2249). An update sent
// before the app can be lost. Ask once after replay, then after 10 and 20
// seconds without an answer. A board refresh never starts a second chain.
let FACTS_ASKS = 0;
let ASK_FAILURES = 0;
let ASK_FAILED = false;
let FACTS_LATE = false;
function askFacts(reason = "open") {
  if (!REPLAYED || !ownChat() || VISITOR_ADDRS.includes(SELF) || OUTDATED || ACS.facts) return;
  if (reason === "open" && FACTS_ASKS) return;
  const attempt = ++FACTS_ASKS;
  if (reason === "tap") {
    FACTS_LATE = false;
    scheduleRender();
  }
  // A tap takes the place of any pending retry. Past the third send,
  // only a tap starts another wait, and its timer just restores the button.
  if (attempt < 3 || reason === "tap") {
    setTimeout(() => {
      if (attempt !== FACTS_ASKS || ACS.facts || OUTDATED) return;
      FACTS_LATE = true;
      scheduleRender();
      if (attempt < 3) askFacts("retry");
    }, attempt === 2 ? 20000 : 10000);
  }
  try {
    send({ v: 1, kind: "agentconfig.ask_facts" });
    ASK_FAILED = false;
  } catch (e) {
    // Keep the timer and let the other opening requests go out.
    ASK_FAILURES++;
    ASK_FAILED = true;
    console.warn("Could not ask for settings.");
  }
  if (reason === "retry") askOpened("report");
}

// **Ask for this card's lists once it has opened** (#1022 PR 3, Yuki
// 2026-10-13): a move pushes facts only to the chats of the agents it
// concerns, so a person's other seat cards catch up here. The harness answers
// on a change or revision mismatch. A gap asks for a full like an
// empty board. Retry once if still empty at 15 s. A later count after an
// early open or a settings retry is for the log only (#2277).
let OPEN_FAILED = 0;
let OPENED_EMPTY = false;
function askOpened(mode = "opened") {
  if (!REPLAYED || OUTDATED || ASKED.has(mode)) return;
  if (BOARD_SEEN && !STANDING) return;
  ASKED.add(mode);
  if (mode === "opened") OPENED_EMPTY = !BOARD_SEEN;
  const p = { type: "opened" };
  if (!BOARD_SEEN || boardGap()) p.none = true;
  if (mode !== "report" && boardGap()) {
    REPAIRS++;
    LAST_REPAIR = Date.now();
  }
  if (mode === "report") p.report = true;
  if (CHECKS_WITH) {
    p.boardRev = NEWEST.facts || 0;
    p.configRev = NEWEST["agentconfig.facts"] || 0;
    p.checks = CHECKS_WITH;
    p.board = { ...BOARD_COUNTS };
    p.agentconfig = { ...CONFIG_COUNTS };
    p.asks = { sent: FACTS_ASKS - ASK_FAILURES, failed: ASK_FAILURES };
    p.openFailed = OPEN_FAILED;
    p.largeNacl = LARGE_NACL;
  }
  try {
    send(p);
  } catch (e) {
    if (!p.report) OPEN_FAILED++;
  }
}

// **An Agent Config update, on a seat card** (#802): the facts, a Job, or
// what a Job save came to. A save's answer replayed when the app reopens is
// not said again: it was said when it came.
function onAgentConfig(p, serial) {
  // **Only on a seat card** (#1196's minor 3; #1232's delta review): the
  // harness posts Agent Config to a seat card alone, and on any other a member
  // of the group could forge it.
  if (p.v !== 1 || !SEAT) return;
  if (typeof serial === "number") LAST_SERIAL = Math.max(LAST_SERIAL, serial);
  if (p.kind === "agentconfig.result" && typeof p.agent === "string") delete APPLY_SENT[p.agent];
  if (p.kind === "agentconfig.speeds" && typeof p.provider === "string") delete SPEEDS_SENT[p.provider];
  if (p.kind === "agentconfig.soul" && typeof p.agent === "string") delete SOUL_ASK_SENT[p.agent];
  ACS = AC.fold(ACS, p, serial);
  if (p.kind === "agentconfig.icon_saved" || p.kind === "agentconfig.picture_is") onIcon(p);
  if (p.kind === "agentconfig.facts") {
    if (p.live === false) return;
    AGENTS = p;
    FACTS_SEEN += 1;
    endWaitsGone();
  } else if (p.kind === "agentconfig.creating" || p.kind === "agentconfig.created") {
    if (typeof p.request !== "string") return;
    const said = CREATING.get(p.request) || { stages: new Set(), result: null };
    if (p.kind === "agentconfig.creating" && typeof p.stage === "string") said.stages.add(p.stage);
    if (p.kind === "agentconfig.created") said.result = { ok: p.ok === true, agent: String(p.agent || ""), name: String(p.name || ""), reason: p.reason };
    CREATING.set(p.request, said);
  } else if (p.kind === "agentconfig.removal") {
    // What removing would end, as the page asked.
    REMOVAL_COUNTS.set(p.agent, { groups: p.groups | 0, tasks: p.tasks | 0, jobs: p.jobs | 0, last: p.last === true });
  } else if (p.kind === "agentconfig.changed") {
    // What a Pause, a Resume or a Remove came to: the facts that follow show
    // it. Only a Remove, and a refusal, are said here.
    if (p.what === "remove") {
      const r = REMOVAL.get(p.agent) || {};
      REMOVAL.set(p.agent, { ...r, sent: p.ok === true, said: p.ok === true ? null : String(p.reason || "It was not removed.") });
    } else if (p.ok !== true && REPLAYED) {
      PAUSE_SAID.set(p.agent, String(p.reason || "That was not done."));
    }
  } else if (p.kind === "agentconfig.job") {
    JOBS.set(p.agent, { title: String(p.title ?? ""), details: String(p.details ?? ""), sha: p.sha ?? null });
  } else if (p.kind === "agentconfig.job_saved") {
    const sent = JOB_SAVING.get(p.agent);
    JOB_SAVING.delete(p.agent);
    if (p.ok) {
      JOB_TYPED.delete(p.agent);
      if (sent) {
        JOBS.set(p.agent, { title: sent.title, details: sent.details, sha: p.sha ?? null });
        // The facts follow on the harness's next tick; until then this
        // page's copy says what was saved, so it does not ask for it again.
        const a = AGENTS && (AGENTS.agents || []).find((x) => x.agent === p.agent);
        if (a) a.job = { title: sent.title || null, sha: p.sha ?? null };
      }
      if (REPLAYED) JOB_SAID.set(p.agent, { ok: true, text: "Saved · it applies from " + p.agent + "'s next reply" });
    } else if (REPLAYED) {
      JOB_SAID.set(p.agent, { ok: false, text: "Not saved: " + String(p.reason || "") });
    }
  }
  scheduleRender();
}

// **What `applyUpdate` drops unread, as things stand** (#2221): a page,
// what's left for a tag, or a row's notes (and this card's own ask for
// them), before the replay is done or on a group's card; a
// refusal for nobody here, or replayed with nothing of its row's waiting;
// whom to give to and an envoy's groups on a group's card, before any
// facts; an envoy's notes on a seat card; Agent Config on a group's card.
// The replay's queue lets these go without checking their signature, which
// where tweetnacl checks is 64 ms each, and `applyUpdate` drops them by this
// same test, so the two can't drift apart. The handlers keep their own.
function dropsUnread(p) {
  if (!p || typeof p !== "object") return true;
  if (typeof p.kind === "string") return p.kind.startsWith("agentconfig.") && (p.v !== 1 || !SEAT);
  if (p.type === "page" || p.type === "left") return !REPLAYED || !STANDING;
  if (p.type === "rowNotes") return !REPLAYED || !STANDING || !p.row;
  if (p.type === "refused") return !MINE.has(p.to) || (!REPLAYED && !refusalWaited(p));
  if (p.type === "giving" || p.type === "envoyGroups") return !STANDING;
  if (p.type === "envoyNotes" || p.type === "envoyNote") return !!STANDING || typeof p.agent !== "string";
  return false;
}
// Whether a tap of this card's waits on what refusal `p` answers (#1532,
// B16): an act on its row, an open of one of its results, or, for an add's,
// an add.
function refusalWaited(p) {
  return p.row === "add"
    ? PENDING.some((e) => e.p.type === "add")
    : PENDING.some((e) => e.p.id === p.row) || [...OPENING].some((k) => k.startsWith(p.row + "/"));
}

// **One update, folded** (#1042): a live one, a replayed one, or one from
// this card's own kept copy.
function applyUpdate(u) {
  // FROZEN. The replacement card owns this chat now, and every further update
  // is addressed to it -- ingesting them here would keep this card looking
  // alive and competing with the one that is.
  // **The replaced screen still arrives** (#1797): the harness tells the old
  // card it was replaced after the card reported itself out of date, and
  // that is the one update a frozen card still takes — it switches the
  // screen from "on its way" to "replaced". Everything else stays frozen.
  if (OUTDATED && !(u.payload && u.payload.type === "facts" && u.payload.replaced === true && !REPLACED_TOLD))
    return;
  const p = u.payload;
  if (!p || dropsUnread(p)) return;
  if (typeof p.kind === "string" && p.kind.startsWith("agentconfig.")) {
    onAgentConfig(p, u.serial);
    return;
  }
  // **The updates Setup's screens take** (#1623, #1575 step 5.3 PR 2): one
  // dispatch over the registry, in its order, in place of a branch each. An
  // entry's `takes` maps a kind, or a prefix, to its handler; the Ponto five
  // are taken by the service entry and the SSH entry both, as they were by
  // `onPonto` and `onSsh` -- each acts only on a request it made. A take with
  // `render: false` is taken and redraws nothing, which is today's bare
  // `return` on `site.failed`.
  const took = setupTook(p);
  if (took.took) {
    if (took.redraw) scheduleRender();
    return;
  }
  // What came of a decision of ours (#840).
  if (typeof p.kind === "string" && p.kind.startsWith("approval.")) {
    onApproval(p);
    scheduleRender();
    return;
  }
  // What came of an Invite someone (#966).
  if (p.kind === "invite.result") {
    onInvite(p);
    scheduleRender();
    return;
  }
  if (p.kind === "visitor.result") {
    onVisitor(p);
    scheduleRender();
    return;
  }
  // What the Watching tab asked of the harness came to (#1987, step 6).
  if (typeof p.kind === "string" && p.kind.startsWith("watch.")) {
    onWatch(p);
    scheduleRender();
    return;
  }
  // What a Delete of a scheduled job came to (#965).
  if (p.kind === "schedule.result") {
    onSchedule(p);
    scheduleRender();
    return;
  }
  // **A tap of ours the harness refused** (#534), shown on that row to the
  // viewer it is addressed to, while the row stays in the state it was in.
  if (p.type === "refused") {
    // **Not an old one, on a full replay** (#1532, B16): a refusal is an
    // answer to a tap this card is still waiting on. Replayed with nothing
    // of that row's still pending -- an act, an open of one of its results,
    // or, for an add's, an add -- it is weeks old, and a card opened from its
    // copy, which keeps no refusals, shows none.
    if (!REPLAYED && !refusalWaited(p)) return;
    if (MINE.has(p.to)) {
      // **Put back first** (#1095): what was drawn of it goes, and the reason
      // stands on the row as the facts have it.
      unpend(p.row);
      const row = rowById(p.row);
      REFUSED.set(p.row, { text: String(p.text || ""), state: row ? row.state : "" });
      // **A refused add opens its draft again** (#1075), saying why -- the
      // last one sent, while its answer is still to come.
      if (p.row === "add" && SENT_NEW && Date.now() - SENT_NEW.at < SENT_WAIT_MS) {
        NEW_REFUSED = { ...SENT_NEW.draft, said: String(p.text || "") };
        SENT_NEW = null;
      }
      // **An open refused is no longer on its way** (#1052's follow-ups).
      for (const k of [...OPENING]) if (k.startsWith(p.row + "/")) OPENING.delete(k);
      scheduleRender();
    }
    return;
  }
  // **Whom this person can give a task to** (#1022 PR 6): this seat card's
  // own answer, replayed or new -- the one with `people`; the ask comes back
  // too, and is no answer.
  if (p.type === "giving") {
    if (!STANDING || !Array.isArray(p.people)) return;
    const people = p.people.filter((x) => x && typeof x.id === "string");
    // **One row's answer** (#1072): whom that row can go to.
    if (typeof p.for === "string") GIVING_FOR = { id: p.for, people, agents: Array.isArray(p.agents) ? p.agents.filter((a) => typeof a === "string") : null,
      assignment: p.assignment, noNote: p.noNote };
    else GIVING = people;
    scheduleRender();
    return;
  }
  // **The groups an envoy can be for** (#971 dedicated envoys): this seat
  // card's own answer; the ask comes back too, and is no answer.
  if (p.type === "envoyGroups") {
    if (!STANDING || !Array.isArray(p.groups)) return;
    ENVOY_GROUPS = p.groups.filter((g) => g && typeof g.conv === "string" && typeof g.name === "string");
    // A draft's group no longer listed is Not yet, as the picker shows it
    // (PR 2's review, M3).
    if (NEWF && NEWF.group && !envoyGroupName(NEWF.group)) {
      NEWF.group = null;
      keepNew();
    }
    scheduleRender();
    return;
  }
  // An envoy's notes (#971): an answer has `notes` or `text`, an ask neither.
  if (p.type === "envoyNotes" || p.type === "envoyNote") {
    if (STANDING || typeof p.agent !== "string") return;
    if (Array.isArray(p.notes)) ENVOY_NOTES.set(p.agent, p.notes.filter((n) => n && typeof n.name === "string"));
    else if (typeof p.name === "string" && typeof p.text === "string") {
      const k = p.agent + "/" + p.name;
      ENVOY_NOTES.set(k, { text: p.text, shortened: p.shortened === true, at: ENVOY_AT.get(k) });
    }
    scheduleRender();
    return;
  }
  // **A page of a list, for the "Show 20 more" this card sent** (#1022 PR 3).
  // A replayed page is an old one, and its rows may have moved since.
  // **What's left for a tag, answered** (#2080); the ask comes back too, and is no answer.
  if (p.type === "left") {
    onLeft(p);
    return;
  }
  if (p.type === "page" && p.list === "left") {
    onLeftPage(p);
    return;
  }
  // **An ended row's notes, for the page that asked** (#2221 part F3): the
  // ask comes back too, and is no answer. A replayed one is dropped, as a
  // page is, and the open page asks again.
  if (p.type === "rowNotes") {
    if (!REPLAYED || !STANDING || typeof p.id !== "string" || typeof p.lean !== "string") return;
    if (!p.row || typeof p.row !== "object" || Array.isArray(p.row)) return;
    ROW_NOTES.set(p.id, { lean: p.lean, row: p.row });
    restack();
    scheduleRender();
    return;
  }
  if (p.type === "page") {
    if (!REPLAYED || !STANDING) return;
    const key = String(p.list);
    // One transient page for this link only. A late answer must never
    // navigate, or add a row to the ordinary lists.
    if (key === "linked") {
      if (!LINK_WAIT || !["row-" + p.id, "approve-" + p.id].includes(LINK_HASH) || rowById(p.id)) return;
      if (p.rows && p.rows[0] && p.rows[0].id === p.id) PAGES.set(key, [p.rows[0]]);
      else LINK_WAIT = -1;
      scheduleRender();
      return;
    }
    const have = PAGES.get(key) || [];
    for (const r of p.rows || []) if (r && !have.some((x) => x.id === r.id)) have.push(r);
    PAGES.set(key, have);
    MORE_ASKED.delete(key);
    if (p.more === false) NO_MORE.add(key);
    scheduleRender();
    return;
  }
  if (p.type === "facts") {
    // **Told it was replaced** (#531): the harness sent a newer card into this
    // chat and keeps this one only to recognise it. Nothing is sent back --
    // the harness already knows, which is why it said so.
    if (p.replaced === true) {
      OUTDATED = true;
      REPLACED_TOLD = true;
      renderNewer();
      renderOutdated();
      return;
    }
    // THE HANDSHAKE (n-way #817). A stamp NEWER than this asset means the
    // harness has moved on and these facts have a shape this build may not
    // render. Report once, freeze, and say so.
    //
    // A stamp OLDER than this asset is tolerated and rendered normally: that
    // is a harness lagging its own card, which is not a card problem and not
    // something a replacement would fix.
    if (typeof p.v === "number" && p.v > MY_V) {
      OUTDATED = true;
      send({ type: "version_mismatch", appVersion: MY_V, serverVersion: p.v });
      renderNewer();
      // **On its way, not replaced** (#1797): nothing has been sent yet, so
      // "scroll down" would point at a card that does not exist.
      renderOnItsWay();
      return;
    }
    // **A newer card, on demand** (#1741): the facts name the harness's own
    // card, and one newer than this is offered under the footer, never sent
    // unasked. This card keeps working meanwhile.
    NEWER_APP = newerApp(p.app) ? p.app : null;
    // **Drawn again by every facts push** (#981 review, Elena, hurt 1): a
    // refusal -- the suite's own, or the client-side "too long" warn below --
    // once outlived the very fix that made it stale, forever. A fresh facts
    // push, successful or not, is the harness's fresh word: a warning that
    // still applies rides THIS push, and none empties the box. Drawn by
    // Preact (#1869 step 8).
    boardWarning(p);
    const was = FACT_ROWS;
    FACT_ROWS = (p.rows || []).slice();
    // Once the regular list carries the item, never fall back to an
    // older answer, especially an approval that is no longer waiting.
    if (LINK_WAIT && FACT_ROWS.some((r) => LINK_HASH === "row-" + r.id || LINK_HASH === "approve-" + r.id)) {
      PAGES.delete("linked");
      LINK_WAIT = 0;
    }
    COUNTS = p.counts || {};
    // **The tags, counted by the harness** (#2080): the bar's, and + Tag's.
    TAG_FACTS = tagFactsOf(p);
    BOARD_SEEN = true;
    STARTUP.drawn = true;
    PEOPLE = p.people || {};
    MINE = new Set(Object.keys(PEOPLE).filter((t) => (PEOPLE[t] || []).includes(SELF)));
    keepSlidOut(was);
    // **The last add was made** (#1075): its row is in the facts.
    if (SENT_NEW && FACT_ROWS.some((r) => (isTo(r) || r.given) && r.title === SENT_NEW.title && !was.some((x) => x.id === r.id))) SENT_NEW = null;
    // What this card sent that these facts carry is theirs now (#1095).
    settle();
    restack();
    NO_MORE.clear();
    // **Only on a seat card** (#1232's delta review): on any other card a
    // member of the group can forge facts carrying it, so it is never taken
    // there, and every view that asks for it stays a group's.
    STANDING = SEAT ? p.standing || null : null;
    CONFIRMS = Array.isArray(p.confirms) ? p.confirms : [];
    CREATES = Array.isArray(p.creates) ? p.creates : [];
    ENVOYS = Array.isArray(p.envoys) ? p.envoys.filter((e) => e && typeof e.agent === "string") : [];
    VISITOR_ADDRS = Array.isArray(p.visitorAddrs) ? p.visitorAddrs : [];
    // The zone the harness holds for this person (#863), on a seat card only;
    // read once the replay is done, so only the newest facts count.
    ZONE_KNOWN = "zone" in p ? { zone: p.zone, settled: !!p.zoneSettled } : null;
    // A visitor's card asks nothing (#971 7b).
    if (!VISITOR_ADDRS.includes(SELF)) askFacts();
    renderNewer();
    scheduleRender();
  }
}
// **The newer card the facts name, and whether this card asked for it**
// (#1741). One line under the footer: no notification, no message, and only
// once a tap sends `update`, which the harness answers with the new card.
let NEWER_APP = null;
let UPDATE_ASKED = false;
// A card's name's number, "Vilago v0.02" as [0, 2]; `null` for none. Only a
// Vilago name has one: the Board's "v1.74", which the harness tells the cards
// that came before the restart (#2143), is nothing to this card.
function appNumber(name) {
  const m = /^Vilago v(\d+)\.(\d+)$/.exec(String(name || ""));
  return m ? [Number(m[1]), Number(m[2])] : null;
}
// Whether `app` names a newer card than this one, whose name is its title.
function newerApp(app) {
  const theirs = appNumber(app);
  const mine = appNumber(document.title);
  return !!theirs && !!mine && (theirs[0] > mine[0] || (theirs[0] === mine[0] && theirs[1] > mine[1]));
}
function renderNewer() {
  const box = document.getElementById("newer");
  if (!box) return;
  // Not on a replaced or outdated card, and never to a visitor (#971 7b).
  // Drawn by Preact (#1869 step 8).
  const shown = NEWER_APP && !OUTDATED && !VISITOR_ADDRS.includes(SELF);
  showView(box, !shown ? null : html`<p class="newer">${UPDATE_ASKED ? "Updating: the new Vilago app arrives in this chat."
    : html`A newer Vilago app is available: <button class="small" data-update-card="1">Update</button>`}</p>`);
  if (!shown) return;
  const b = box.querySelectorAll("[data-update-card]")[0];
  if (b) {
    b.onclick = () => {
      if (UPDATE_ASKED) return;
      UPDATE_ASKED = true;
      send({ type: "update" });
      renderNewer();
    };
  }
}

