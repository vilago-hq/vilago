//! **Taps on a card** (#1599): what a tap on the board card does,
//! `on_card_tap` and the helpers only it uses, and a Setup flow's close.
//! Moved from `work.rs`, which re-exports what the rest of the crate names.

use crate::accounts::AccountMap;
use crate::board::cards;
use crate::board::refresh_board;
use crate::board::refresh_seat_card;
use crate::board::replace_card;
use crate::board::resolve_party;
use crate::dc::Context;
use crate::dc::Message;
use crate::state::State;
use crate::work::{deliver_wakes, logged, only_envoys_refuse};
use anyhow::Result;
use std::path::Path;
use vilago_core::Actor;
use vilago_core::ConvId;
use vilago_core::EventKind;
use vilago_core::InstanceKey;
use vilago_core::Timeline;
use vilago_home::here::Here;

/// A child's group reads notes written on its own page.
pub(crate) fn note_in_group(
    registry: &vilago_core::Humans,
    row: &vilago_core::Row,
    here: &ConvId,
) -> bool {
    row.parent.is_some()
        && registry.seat_owner(&row.origin).is_none()
        && registry.current_name(&row.origin) != registry.current_name(here)
}

/// Both the picker and the eventual tap check the destination. The caller
/// resolves only the person's own agents, so no cross-person work ask.
pub(crate) async fn move_target(
    accounts: &AccountMap,
    registry: &vilago_core::Humans,
    row: &vilago_core::Row,
    to: Option<vilago_core::Party>,
) -> std::result::Result<vilago_core::Party, String> {
    use vilago_core::Party;
    let to = to.ok_or("Choose one of your agents.")?;
    let Party::Agent { instance } = &to else {
        return Err("Choose one of your agents.".into());
    };
    vilago_core::may_go_to(row, &to)?;
    if row.addressee == to {
        return Err("That agent already has this task.".into());
    }
    if let Some(why) = only_envoys_refuse(row, &to, registry) {
        return Err(why);
    }
    if row.parent.is_some()
        && !matches!(&row.addressee, Party::Agent { instance: old } if old.human == instance.human)
    {
        return Err("Keep this task with its person's agents.".into());
    }
    if registry.is_envoy(instance) && vilago_core::envoy_works_at(row, instance, registry).is_none()
    {
        return Err("This envoy can't work in that chat.".into());
    }
    if let Some(why) = envoy_away(accounts, registry, row, instance).await {
        return Err(why);
    }
    Ok(to)
}

/// **Acts a tap takes only from the tapper's own chat, on any row** (#1070,
/// LLD proposed 2; deploy's review of #1081, C1): a group card's actor is a
/// claim among its members (#1025), and an agent reads its own person's
/// note as their word. One list: what joins it is checked by the same rule.
const OWN_CHAT_ONLY: &[&str] = &["note", "title", "move"];

/// **A test's failure just after a tap's write** (#1531, B8): what a store
/// or timeline error part-way through a batch does. Once per home it is
/// asked of.
fn after_a_tap_wrote(home: &Path) -> Result<()> {
    #[cfg(test)]
    if crate::board::tap_fails_after_a_write(home)
        .lock()
        .unwrap()
        .remove(home)
    {
        anyhow::bail!("a test's failure after a tap's write");
    }
    let _ = home;
    Ok(())
}

/// **This module's test hooks, the install's** (#1668, step 3 of #1661).
#[cfg(test)]
#[derive(Default)]
#[allow(clippy::type_complexity)]
struct TapHooks {
    /// [`before_a_tap_writes`].
    before_a_tap_writes:
        std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, Box<dyn FnOnce() + Send>>>,
}

/// `home`'s [`TapHooks`].
#[cfg(test)]
fn state(home: &Path) -> &'static TapHooks {
    vilago_core::install::Install::of(home).get::<TapHooks>()
}

/// **What a test has happen just before a tap is written** (#1618): another
/// move landing between the tap's read and its write. Once per home.
#[cfg(test)]
#[allow(clippy::type_complexity)]
pub(crate) fn before_a_tap_writes(
    home: &Path,
) -> &'static std::sync::Mutex<
    std::collections::BTreeMap<std::path::PathBuf, Box<dyn FnOnce() + Send>>,
> {
    &state(home).before_a_tap_writes
}

#[cfg(test)]
fn before_a_tap_writes_here(home: &Path) {
    let hook = before_a_tap_writes(home).lock().unwrap().remove(home);
    if let Some(hook) = hook {
        hook();
    }
}

/// **A refused card tap, told to its card and recorded** (E8, #1693): the
/// tapper sees `why`, and the timeline keeps the same words, so a refusal
/// that copies half of this -- tells the card but writes no `Decision`, or
/// the reverse -- is not one.
///
/// `what` is the words the timeline keeps: `None` is the usual "tap on …
/// refused", and the add passes its own, since its refusal is not a tap on a
/// row.
#[allow(clippy::too_many_arguments)]
async fn refuse(
    home: &Path,
    ctx: &Context,
    msg: crate::dc::MsgId,
    who: &vilago_core::Party,
    id: &vilago_core::TaskId,
    timeline: &Timeline,
    what: Option<String>,
    why: String,
) -> Result<()> {
    crate::board::tell_refused(home, ctx, msg, who, id, &why).await;
    let what = what.unwrap_or_else(|| format!("tap on {} refused", id.0));
    timeline.append(
        Actor::App {
            app: "tasks".into(),
        },
        None,
        EventKind::Decision { what, reason: why },
    )?;
    Ok(())
}
/// Applies a tap from the board card.
///
/// **The actor is a claim.** dc-core stores no sender for a status update -- see
/// [`vilago_board::Act::claimed_by`] -- so the only signal is the `selfAddr` the
/// app stamped, which any member can compute for anybody whose key they have.
/// That is recorded on the timeline with every applied tap rather than left for
/// somebody to discover, because a board that silently trusts a claim looks
/// exactly like one that verified it.
///
/// **So a tap is bounded by its card** (#1025): it is matched only against the
/// people in the card's chat, and acts only on a row the card carries
/// ([`crate::board::rows_on_card`]). Among those people, on those rows, the
/// claim is still unverified. A chat whose members cannot be read takes no tap.
///
/// The authority rule itself is [`vilago_core::authorize`] -- the same function
/// the `task_act` tool calls. Two copies would drift, and this is the weaker
/// path, so it must not be the lenient one.
///
/// `applying` is dropped once the rows are written: a message read after
/// this tap waits for that ([`crate::board::TapsBefore`]).
pub(crate) async fn on_card_tap(
    at: Here<'_>,
    account: u32,
    msg: crate::dc::MsgId,
    applying: crate::board::Applying,
) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let Some(ctx) = accounts.get(&account).cloned() else {
        return Ok(());
    };
    // Which conversation this card belongs to, and the cursor for it. dc-core
    // NEVER prunes a live instance's status-update log, so reading from serial
    // 0 every time would re-apply every tap ever made and grow without bound.
    let index = cards(home).load();
    let Some((slug, card)) = index
        .by_conv
        .iter()
        .find(|(_, c)| c.account == account && c.msg == msg.to_u32())
    else {
        return Ok(());
    };
    let slug = slug.clone();
    // **A personal group's card is answered as its person's seat** (#1644
    // part 1): read again for each batch of its updates, from the members
    // dc-core has now, so the moment anyone else joins, nothing seat-only is
    // answered from it. Its sender, the agent on this account, is the seat's.
    let here_now = crate::board::conv_of(&st.registry, &slug, card);
    let as_seat;
    let at = match st.registry.instances.iter().find(|i| i.account == account) {
        Some(poster) if here_now.group().is_some() => {
            let chat = Message::load_from_db(&ctx, msg).await?.get_chat_id();
            let members = crate::rooms::members_of_chat(&ctx, chat).await;
            if crate::board::personal_seat(&st.registry, &here_now, poster, members.as_deref()) {
                as_seat = crate::board::as_a_seat(st, &here_now, &poster.key());
                Here::new(home, accounts, &as_seat)
            } else {
                at
            }
        }
        _ => at,
    };
    let st = at.state();
    #[cfg(test)]
    if crate::board::tap_panics(home)
        .lock()
        .unwrap()
        .contains(home)
    {
        panic!("a test asked for this tap's handling to panic");
    }
    // **One card's taps one at a time** (#681): handed off the event loop,
    // two updates to one card can be handled at once, and each reads from
    // the card's cursor, so both would apply the same tap. The second waits
    // here, and then finds the first has read everything.
    let one = crate::board::tap_locks(home)
        .lock(format!("{}|{account}|{}", home.display(), card.msg))
        .await;
    crate::board::adopt_conv_cursor(home, &slug, account, card.msg)?;
    let updates = crate::cards::read_updates(
        &ctx,
        &crate::board::tap_cursor_path(home, account, card.msg),
        msg,
    )
    .await?;
    let raw = &updates.raw;
    // Count each open before combining refresh requests or handling a
    // version mismatch. These lines contain only flags and counts (#2277).
    for line in vilago_board::open_logs(raw) {
        println!("vilago: board opened {line}");
    }
    // **Its history, counted** (#1042), for its renewal.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if let Err(e) = crate::board::count_card(home, &ctx, account, msg, raw, now).await {
        eprintln!(
            "vilago: the card {account}/{} was not counted: {e:#}",
            msg.to_u32()
        );
    }
    // A test's window: the read done, the cursor not yet moved.
    #[cfg(test)]
    if crate::board::tap_waits(home).lock().unwrap().contains(home) {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }

    let tasks = vilago_core::Tasks::open(home)?;
    // The cursor clears everything read, not just what was applied: our own
    // facts pushes come back through this same log, and dc-core never prunes
    // it, so a cursor that only advanced past ACTS would re-scan forever.

    // **A REPORT BEFORE ANY TAP, and instead of them.** An asset that says it
    // cannot read this build's facts cannot be trusted to have built the acts
    // in the same batch either -- it read those rows through the shape it is
    // telling us it does not speak. The cursor still advances past everything,
    // so the batch is not re-read against the replacement.
    if let Some((_, vm)) = vilago_board::version_mismatches_in(raw).into_iter().next() {
        // The card's own conversation (#553): `ConvId(slug)` named no chat
        // for a one-to-one, so a seat card's report could not be answered.
        let conv = crate::board::conv_of(&st.registry, &slug, card);
        println!(
            "vilago: the card in {} speaks v{} and we stamped v{}; replacing it",
            conv.0, vm.app, vm.server
        );
        if let Err(e) = updates.advance() {
            eprintln!("vilago: could not advance the board cursor for {slug}: {e:#}");
        }
        replace_card(at, &conv).await?;
        return Ok(());
    }
    let mut conv: Option<ConvId> = None;
    // Whether any tap here was applied, so the move is announced below.
    let mut applied = false;
    // **Each tap dealt with once** (#1531, B8): the cursor moves only once
    // the whole batch is done, so a batch that stopped part-way -- an error,
    // a panic -- is read again from it. The taps it got through are in here,
    // each put in as soon as its write is made, and skipped.
    let dealt_with = crate::board::taps_dealt_with(home, account, card.msg);
    let done_before = dealt_with.load();
    // **A mark that can't be kept is said, and the batch goes on** (#1548's
    // review): stopped here, before the cursor moved, the next update wrote
    // the tap again -- a second add, a Later twice. Gone on, the cursor's
    // move at the batch's end covers it, so only both failing repeats it.
    let deal = |serial: u32| {
        if let Err(e) = dealt_with.update(|d| d.insert(serial)) {
            eprintln!(
                "vilago: a tap on {slug}'s card was written, and couldn't be marked done: {e:#}"
            );
        }
    };
    // The tap before this one, done with once the next is reached: a refusal
    // writes nothing, and is said again rather than lost.
    let mut last: Option<u32> = None;
    let acts = vilago_board::acts_in(raw);
    let adds = vilago_board::serial_adds_in(raw);
    // **Results opened from the card** (#1022 PR 8).
    let opens: Vec<vilago_board::Open> = vilago_board::opens_in(raw)
        .into_iter()
        .map(|(_, o)| o)
        .collect();
    // **Who is in the card's chat, and what rows the card carries** (#1025),
    // read once for the batch: a tap is matched only among those people, and
    // acts only on those rows.
    let here = crate::board::conv_of(&st.registry, &slug, card);
    let (persons, mut on_card) = if acts.is_empty() && adds.is_empty() && opens.is_empty() {
        (None, std::collections::BTreeMap::new())
    } else {
        let chat = Message::load_from_db(&ctx, msg).await?.get_chat_id();
        match crate::rooms::members_of_chat(&ctx, chat).await {
            Some(m) => {
                let persons = crate::rooms::humans_among(&m, &st.registry);
                let strangers = crate::rooms::strangers_among(&m, &st.registry);
                let on_card: std::collections::BTreeMap<vilago_core::TaskId, vilago_core::Row> =
                    crate::board::rows_on_card(
                        accounts,
                        &tasks,
                        &st.registry,
                        &here,
                        &persons,
                        strangers,
                    )
                    .await?
                    .into_iter()
                    .map(|r| (r.id.clone(), r))
                    .collect();
                (Some(persons), on_card)
            }
            None => (None, std::collections::BTreeMap::new()),
        }
    };
    let batch = Batch {
        home,
        accounts,
        st,
        account,
        msg,
        ctx: &ctx,
        here: &here,
        tasks: &tasks,
        persons: &persons,
        done_before: &done_before,
        deal: &deal,
    };
    apply_card_acts(
        batch,
        acts,
        &mut last,
        &mut conv,
        &mut applied,
        &mut on_card,
    )
    .await?;
    if let Some(s) = last.take() {
        deal(s);
    }
    make_card_adds(batch, adds, &mut last, &mut applied).await?;
    if let Some(s) = last.take() {
        deal(s);
    }
    // **A standing yes given or taken back on a seat card** (#689). Checked
    // in `asks::on_standing_tap`: a seat card's, by that seat's person.
    let mut seat_changed: Option<InstanceKey> = None;
    let standing = vilago_board::standing_taps_in(raw);
    if !standing.is_empty() {
        let here = crate::board::conv_of(&st.registry, &slug, card);
        for (_serial, tap) in &standing {
            if let Some(k) =
                crate::asks::on_standing_tap(home, &ctx, &st.registry, msg, &here, tap).await
            {
                seat_changed = Some(k);
            }
        }
    }
    // Never backwards: two taps applied at once each read the same `from`, and
    // the one that finishes second would otherwise re-expose the updates the
    // first had already cleared.
    match updates.advance() {
        // **And what it got through forgotten**, now that the cursor is past
        // it (#1531, B8).
        Ok(()) => logged(
            dealt_with.update(|d| d.retain(|s| *s > updates.high())),
            "the taps a card's batch dealt with",
        ),
        Err(e) => eprintln!("vilago: could not advance the board cursor for {slug}: {e:#}"),
    }
    // **The rows are written**, and a message read after this tap may be
    // walked now. What follows posts to cards and wakes agents, which the
    // message does not wait for.
    drop(applying);
    // **"Show 20 more"**, answered on this card alone (#1022 PR 3): each
    // ask once, and at most four a batch, one per paged list (deploy's minor 2
    // on #1035; #1022 PR 5). A card asks one at a time per list, so more is
    // somebody else's doing.
    let mut mores: Vec<vilago_board::More> = Vec::new();
    for m in vilago_board::mores_in(raw) {
        if !mores.contains(&m) {
            mores.push(m);
        }
    }
    // **A result opened** (#1022 PR 8): a person's, each once, at most four a
    // batch, then sent. Before "Show 20 more", whose error would drop them
    // (#1052's follow-ups).
    if !opens.is_empty() {
        let mut asked = Vec::new();
        let mut taken: Vec<(vilago_core::TaskId, usize)> = Vec::new();
        for o in &opens {
            if taken.len() == 4 {
                break;
            }
            if taken.iter().any(|(id, f)| *id == o.id && *f == o.file) {
                continue;
            }
            let Some(who) = crate::board::opener(st, &ctx, msg, &here, persons.as_deref(), o).await
            else {
                continue;
            };
            taken.push((o.id.clone(), o.file));
            let seq = crate::board::answer_open(
                home, accounts, st, &ctx, msg, account, &here, &who, &on_card, &tasks, o,
            )
            .await;
            asked.extend(seq);
        }
        if let Err(e) =
            crate::reviews::deliver_these(vilago_home::here::Here::new(home, accounts, st), &asked)
                .await
        {
            eprintln!(
                "vilago: a result opened from the card in {} was not sent: {e:#}",
                here.0
            );
        }
    }
    for m in mores.into_iter().take(4) {
        // Logged, not returned, as a giving ask's is (deploy, after #1162):
        // the asks after it on this card are still answered.
        if let Err(e) =
            crate::board::answer_more(home, accounts, st, account, card.msg, &here, &m).await
        {
            eprintln!("vilago: a page of a seat card was not answered: {e:#}");
        }
    }
    // **What's left for a tag** (#2080, §4): answered on a seat card alone,
    // each tag once, at most four a batch, as pages are.
    for tag in vilago_board::lefts_in(raw).into_iter().take(4) {
        if let Err(e) =
            crate::board::answer_left(home, accounts, st, account, card.msg, &here, &tag).await
        {
            eprintln!("vilago: What's left on a seat card was not answered: {e:#}");
        }
    }
    // **An ended row's notes, opened** (#2221 part F3): answered on a seat
    // card alone, each row once, at most four a batch, as pages are.
    for id in vilago_board::row_notes_in(raw).into_iter().take(4) {
        if let Err(e) =
            crate::board::answer_row_notes(home, accounts, st, account, card.msg, &here, &id).await
        {
            eprintln!("vilago: a row's notes on a seat card were not answered: {e:#}");
        }
    }
    // **Whom this person can give a task to** (#1022 PR 6): answered on this
    // seat card alone, once a batch; a group's card is answered nothing.
    // **Or whom one task can go to** (#1072): For on its page asks for it.
    let mut asked = vilago_board::giving_asks_in(raw);
    asked.sort();
    asked.dedup();
    for for_row in asked {
        // Logged, not returned: the asks after it on this card are still
        // answered (deploy's review of #1162).
        if let Err(e) = crate::board::answer_giving(
            home,
            accounts,
            st,
            account,
            card.msg,
            &here,
            for_row.as_deref(),
        )
        .await
        {
            eprintln!("vilago: a giving ask on a seat card was not answered: {e:#}");
        }
    }
    // **The groups an envoy can be for** (#971 dedicated envoys): on this
    // seat card alone, as `giving`.
    if vilago_board::envoy_groups_asked(raw) {
        if let Err(e) =
            crate::board::answer_envoy_groups(home, accounts, st, account, card.msg, &here).await
        {
            eprintln!("vilago: an envoy groups ask on a seat card was not answered: {e:#}");
        }
    }
    // **An envoy's notes, asked on a group's card** (#971 transparency).
    crate::envoy_job::answer_asks(Here::new(home, accounts, st), account, card.msg, &here, raw)
        .await;
    // **A seat card just opened**, asking for its lists (#1022 PR 3).
    //
    // **From here on, each is answered whatever the one before did** (#1531,
    // B8): the cursor is past this batch, so a step that returned here would
    // drop the rest of it for good -- an Allow among them.
    if let Some(o) = vilago_board::opened_in(raw) {
        logged(
            crate::board::answer_opened(home, accounts, st, account, &here, &o).await,
            "a seat card's opening",
        );
    }
    // **"Update", tapped** (#1741; Yuki, 17 Nov): the newer card, only where
    // its person asks for it, never at a deploy. This chat's current card
    // only -- a replaced card's taps found no card above -- once within the
    // cooldown (`replace_card`), and only when it is of another version.
    if vilago_board::update_asked(raw) && card.version != vilago_board::name() {
        logged(replace_card(at, &here).await, "a card's update");
    }
    // The card shows the standing yes as it now is, on the agent's own seat
    // card and on every page of the person's that lists it (#802).
    if let Some(k) = seat_changed {
        logged(
            refresh_seat_card(home, accounts, &st.registry, &k, &[]).await,
            "the seat card a standing yes changed",
        );
        // Said, not returned: the standing yes is written, and the pages that
        // list it are brought up to date on the next tick if not now.
        if let Err(e) =
            crate::agentcard::refresh_agent_cards(vilago_home::here::Here::new(home, accounts, st))
                .await
        {
            eprintln!("vilago: the agent pages were not given {k}'s standing yes: {e:#}");
        }
    }
    // **An applied tap is announced, and whoever it concerns is woken, now**
    // (#581). `deliver_wakes` says what moved, from the same batch it wakes
    // from; it ran only after a message's turns and after a work turn, and a
    // tap is neither. MEASURED on base: Yuki's "Decided…" on t57 was applied
    // at 10:27:03, and no "Yuki decided" line followed, nor a wake for j1, the
    // row's poster.
    if applied {
        logged(
            deliver_wakes(home, accounts, st).await,
            "the wakes a tap owes",
        );
        // **And the card tapped on** (#1022 PR 3 review): a seat card lists
        // its person's items from every chat, so the boards a move refreshes
        // -- its row's room, the seats of the agents it names -- need not
        // include it. Posted only if its facts changed.
        if let Err(e) = refresh_board(home, accounts, st, &here, &[]).await {
            eprintln!(
                "vilago: the card in {} was not refreshed after a tap: {e:#}",
                here.0
            );
        }
    } else if let Some(c) = conv {
        // Nothing moved: the facts again, silently, even though they have not
        // changed -- the card showed the tap applied, and they put it back.
        logged(
            crate::board::resend_board(home, accounts, st, &c).await,
            "the board put back after a tap",
        );
        // The card tapped on too, when it is not that room's (review C1).
        if crate::board::card_conv(&st.registry, &c) != crate::board::card_conv(&st.registry, &here)
        {
            if let Err(e) = crate::board::resend_board(home, accounts, st, &here).await {
                eprintln!(
                    "vilago: the card in {} was not put back after a tap: {e:#}",
                    here.0
                );
            }
        }
    }
    // **The Tasks app's other updates, on a seat card** (#802), read above
    // with the board's and answered by their own handler once this card's
    // lock is let go: no handler holds two locks. A group's card is nobody's
    // seat and gets none of them answered.
    drop(one);
    answer_seat_handlers(at, account, &slug, card, &updates).await;
    Ok(())
}

/// **What a card's batch of taps is read against** (#1699): read once by
/// [`on_card_tap`], for [`apply_card_acts`] and [`make_card_adds`].
#[derive(Clone, Copy)]
struct Batch<'a> {
    home: &'a Path,
    accounts: &'a AccountMap,
    st: &'a State,
    account: u32,
    msg: crate::dc::MsgId,
    ctx: &'a Context,
    /// The card's own chat.
    here: &'a ConvId,
    tasks: &'a vilago_core::Tasks,
    /// Who is in it, when that could be read.
    persons: &'a Option<Vec<vilago_core::HumanId>>,
    /// The taps an earlier read of this batch dealt with.
    done_before: &'a std::collections::BTreeSet<u32>,
    /// Marks a tap dealt with.
    deal: &'a (dyn Fn(u32) + Sync),
}

/// **The batch's taps on its rows** (#1699): each checked as `authorize`
/// and the card's rules have it, then applied or refused. The card's copy of
/// a row steps as each is written, so the next tap sees it.
///
/// `last` is the tap before, dealt with once the next is reached; `conv` the
/// board to put back when nothing applied; `applied` whether any did.
// The moved code borrows what are references here; kept as it was.
#[allow(clippy::needless_borrow)]
async fn apply_card_acts(
    b: Batch<'_>,
    acts: Vec<(u32, vilago_board::Act)>,
    last: &mut Option<u32>,
    conv: &mut Option<ConvId>,
    applied: &mut bool,
    on_card: &mut std::collections::BTreeMap<vilago_core::TaskId, vilago_core::Row>,
) -> Result<()> {
    let Batch {
        home,
        accounts,
        st,
        account,
        msg,
        ctx,
        here,
        tasks,
        persons,
        done_before,
        deal,
    } = b;
    for (serial, act) in acts {
        if done_before.contains(&serial) {
            continue;
        }
        if let Some(s) = last.replace(serial) {
            deal(s);
        }
        let Some(claimed) = act.claimed_by.clone() else {
            eprintln!("vilago: a card tap arrived with no actor; refusing it");
            continue;
        };
        let Some(persons) = persons.as_deref() else {
            eprintln!(
                "vilago: the members of {} could not be read; refusing a card tap",
                here.0
            );
            conv.get_or_insert_with(|| here.clone());
            continue;
        };
        // The card's `selfAddr`, a per-card hash of a key (#532), matched
        // against the people's recorded keys only (#655). Nothing is matched
        // by an address, whatever a client older than dc-core 1.151.0 sends.
        // **And never an agent** (D7): no agent taps a card -- the harness
        // sends no tap, and an agent has no client to tap with -- so a tap
        // claiming an agent's address could only be a member acting as that
        // agent.
        let by_hash =
            crate::board::person_by_self_addr(&ctx, &st.registry, msg, &claimed, persons).await;
        let who = match by_hash {
            Some(human) => vilago_core::Party::Human { human },
            None => {
                eprintln!(
                    "vilago: card tap whose selfAddr is the key of no person in its chat; \
                     refusing it"
                );
                continue;
            }
        };
        // **Only a row this card carries** (#1025): the store is the whole
        // install's, and a row id is easy to guess.
        // Not on it, or not anywhere: refused alike (#1022), so a tap cannot
        // find out whether an id exists.
        let Some(row) = on_card.get(&act.id).cloned() else {
            eprintln!(
                "vilago: a tap on the card in {} names {}, which is not on it; refusing it",
                here.0, act.id.0
            );
            let why = "This isn't on this board".to_string();
            crate::board::tell_refused(home, &ctx, msg, &who, &act.id, &why).await;
            conv.get_or_insert_with(|| here.clone());
            continue;
        };
        // **The row's origin, not the card the tap came from and not where the
        // row last moved.** A tap is applied wherever the tapper has the card
        // open, and once an agent has a board of its own (the 1:1 card) that
        // is routinely a different conversation from the row's. Stamping the
        // card's conv would move `Row::conv` into a private chat; stamping
        // "where it last moved" would chase whatever the previous tap did.
        let where_ = row.origin.clone();
        *conv = Some(where_.clone());
        // **A pair's row has no chat, so no record of its own** (#1022 PR 6):
        // its taps are recorded in the chat they were made in, the tapper's
        // own.
        let record = if where_.people().is_some() {
            here.clone()
        } else {
            where_.clone()
        };
        let timeline = Timeline::open(home, &record)?;

        // **An offer's answer is its person's** (#1022 PR 7): the card's
        // `offer` tap, apart from an agent's offer.
        let rule = if act.action == "offer" {
            "offer_answer"
        } else {
            act.action.as_str()
        };
        // **An ended row isn't ended again, or brought back** (deploy's
        // review of #1324, H2; #1529, B6): `authorize` refuses it, for every
        // caller. The card draws no such act on it, so this is a stale card's.
        if let Err(why) = vilago_core::authorize_in(home, &row, &who, rule, &st.registry) {
            refuse(home, &ctx, msg, &who, &act.id, &timeline, None, why).await?;
            continue;
        }
        // **A person's own item, only from their own chat** (#1022, the
        // LLD's §3 taps): every act its person may take on it is taken from a
        // card only they and their agent see, never a group's, where a tap's
        // actor is a claim among several -- and a fail's or decline's note
        // would reach their agent as their words.
        let personal = matches!(
            act.action.as_str(),
            "claim"
                | "close"
                | "decide"
                | "decline"
                | "fail"
                | "delete"
                | "restore"
                | "when"
                | "later"
                | "now"
                | "notes"
                // **Handing it on, an offer's answer, a comment** (#1022 PR 7).
                | "hand"
                | "offer"
                | "comment"
        );
        let tapper = match &who {
            vilago_core::Party::Human { human } => human,
            vilago_core::Party::Agent { instance } => &instance.human,
        };
        // **And anything its own person does to their item** (PR 5's final
        // review, C1): every repeat after the first is posted by them, and
        // its poster's acts -- withdraw, reopen, hand on -- are theirs too.
        //
        // **And what they gave another person** (#1022 PR 6): Withdraw, Ask
        // someone else and Take it back, from their own chat alone.
        let theirs = row.addressee == who || vilago_core::giver(&row).as_ref() == Some(tapper);
        // **An agent's own person, from their own chat** (#1070; Review
        // Focus 1): a group card's actor is a claim among its members
        // (#1025), and a Reopen wakes the agent.
        //
        // **Though they asked for it** (deploy's review of #1081, I2): a
        // Reopen wakes the agent either way.
        // **And a mark** (#1649): urgent or stat jumps their agent's queue.
        let for_their_agent = matches!(
            act.action.as_str(),
            "cancel" | "reopen" | "urgent" | "stat" | "not_urgent"
        ) && row.kind == vilago_core::RowKind::Agent
            && matches!(&row.addressee, vilago_core::Party::Agent { instance } if instance.human == *tapper);
        if (((personal || theirs) && row.kind.is_a_persons())
            || for_their_agent
            || OWN_CHAT_ONLY.contains(&act.action.as_str()))
            && st.registry.seat_owner(&here).as_ref() != Some(tapper)
        {
            let why = "Answer this from your own chat with one of your agents.".to_string();
            refuse(home, &ctx, msg, &who, &act.id, &timeline, None, why).await?;
            continue;
        }
        // **Nothing typed in a person's own chat reaches a group through a
        // child worked there** (#1140's review, I-2; Yuki, 2026-10-20: "Refuse
        // it"): an envoy's child for a group's item is that group's row, so a
        // note on it from their own chat -- a note's, or any act's, such as a
        // cancel's (the re-check's 1) -- would be read by everyone there. Not
        // Done yet's goes on the item, which the group reads already.
        // **And a tag** (#2080): its word is seen there as a note is read.
        let carries_a_note = matches!(act.action.as_str(), "note" | "tag")
            || (act.action != "reopen"
                && act.note.as_deref().is_some_and(|n| !n.trim().is_empty()));
        if carries_a_note && note_in_group(&st.registry, &row, &here) {
            let why = if act.action == "tag" {
                "This is being worked in a group chat, so a tag on it is seen by everyone \
                 there: tag it in that chat."
            } else {
                "This is being worked in a group chat, so a note on it is read by everyone \
                 there: write it in that chat."
            }
            .to_string();
            refuse(home, &ctx, msg, &who, &act.id, &timeline, None, why).await?;
            continue;
        }
        // Resolved among the TAPPER's own agents: a reassign is that person
        // giving their work to one of theirs.
        let whose = match &who {
            vilago_core::Party::Human { human } => human.clone(),
            vilago_core::Party::Agent { instance } => instance.human.clone(),
        };
        let to = act
            .to
            .as_deref()
            .and_then(|n| resolve_party(&st.registry, &whose, n));
        // **A pair's row goes to people only** (deploy's review of #1047).
        if act.action == "reassign" {
            if let Some(Err(why)) = to.as_ref().map(|t| vilago_core::may_go_to(&row, t)) {
                refuse(home, &ctx, msg, &who, &act.id, &timeline, None, why).await?;
                continue;
            }
        }
        // **Only envoys work a visitor's task** (#971 PR 4b), whoever hands it.
        if act.action == "reassign" {
            if let Some(why) = to
                .as_ref()
                .and_then(|t| only_envoys_refuse(&row, t, &st.registry))
            {
                refuse(home, &ctx, msg, &who, &act.id, &timeline, None, why).await?;
                continue;
            }
        }
        // **Asked of someone else in the chat it was given in** (the final
        // review's I3): a gift there is on that chat's card, so whoever has it
        // is someone in it. Taking it back is always the giver's.
        if act.action == "reassign"
            && vilago_core::giver(&row).as_ref() == Some(tapper)
            && row.origin.people().is_none()
        {
            if let Some(vilago_core::Party::Human { human: them }) = &to {
                if them != tapper
                    && crate::board::where_given(
                        accounts,
                        &st.registry,
                        tapper,
                        &them.0,
                        &row.origin.0,
                    )
                    .await
                    .is_err()
                {
                    let name = st
                        .registry
                        .humans
                        .iter()
                        .find(|h| &h.id == them)
                        .map(|h| h.display.clone())
                        .unwrap_or_else(|| them.0.clone());
                    let why = format!(
                        "{name} isn't in the chat it was given in: hand it to someone who is, or to yourself."
                    );
                    refuse(home, &ctx, msg, &who, &act.id, &timeline, None, why).await?;
                    continue;
                }
            }
        }
        // **The holder hands it on** (#1072, LLD §2): checked as the giver's
        // is, and a gift only to someone its giver knows.
        if act.action == "reassign" && row.addressee == who {
            if let Some(vilago_core::Party::Human { human: them }) = &to {
                if let Some(why) = holder_may_give(accounts, &st.registry, &row, them).await {
                    refuse(home, &ctx, msg, &who, &act.id, &timeline, None, why).await?;
                    continue;
                }
            }
        }
        // **Not done yet** (#1070, LLD proposed 10): an item its agent
        // finished, or that agent's child, goes back to the agent.
        if act.action == "reopen" {
            let rows = tasks
                .view(&vilago_core::Viewer::Person { human: tapper })?
                .into_rows();
            let given_back = match vilago_core::give_back(&rows, &row, tapper) {
                Ok(Some(plan)) => {
                    let away = match rows.iter().find(|r| r.id == plan.item) {
                        Some(it) => envoy_away(accounts, &st.registry, it, &plan.agent).await,
                        None => None,
                    };
                    match away {
                        Some(why) => Err(why),
                        None => give_back_from_tap(
                            home,
                            &tasks,
                            &st.registry,
                            &plan,
                            &who,
                            tapper,
                            act.note.clone(),
                        )
                        .map(|w| Some((plan, w))),
                    }
                }
                Ok(None) => Ok(None),
                Err(why) => Err(why),
            };
            match given_back {
                Err(why) => {
                    refuse(home, &ctx, msg, &who, &act.id, &timeline, None, why).await?;
                    continue;
                }
                Ok(Some((plan, written))) => {
                    deal(serial);
                    after_a_tap_wrote(home)?;
                    // **Its item's cards** (a child's tap): the item is
                    // what moved.
                    if let Some(item) = rows.iter().find(|r| r.id == plan.item) {
                        *conv = Some(item.origin.clone());
                    }
                    for tr in &written {
                        if let Some(r) = on_card.get_mut(&tr.id) {
                            r.step(tr);
                        }
                        logged(
                            timeline.append(
                                Actor::App {
                                    app: "tasks".into(),
                                },
                                None,
                                EventKind::Task {
                                    id: tr.id.clone(),
                                    act: tr.act.clone(),
                                },
                            ),
                            "a tap's move",
                        );
                    }
                    *applied = true;
                    logged(
                        timeline.append(
                            Actor::Harness,
                            None,
                            EventKind::Decision {
                                what: format!(
                                    "{} given back to {}",
                                    plan.item.0, plan.agent.agent.0
                                ),
                                reason: format!(
                                    "Not done yet, tapped on the board by {claimed}, an \
                                     identity the card claims and dc-core cannot confirm"
                                ),
                            },
                        ),
                        "a give-back's claim",
                    );
                    continue;
                }
                Ok(None) => {}
            }
        }
        let wrote = if act.action == "move" {
            // Compare with the sheet first. The store compares this read
            // with the latest holder and assignment again under its lock.
            let target = if act.assignment == Some(row.handed_seq) {
                move_target(accounts, &st.registry, &row, to).await
            } else {
                Err("This task has moved already. Check the board first.".into())
            };
            #[cfg(test)]
            before_a_tap_writes_here(home);
            match target {
                Ok(to) => tasks
                    .move_to(
                        &row,
                        &who,
                        to,
                        act.note.as_deref().unwrap_or(""),
                        Default::default(),
                        &st.registry,
                    )
                    .map_err(|e| {
                        if e.is::<std::io::Error>() {
                            vilago_core::ApplyRefused::Store(e)
                        } else {
                            vilago_core::ApplyRefused::Not(e.to_string())
                        }
                    }),
                Err(why) => Err(vilago_core::ApplyRefused::Not(why)),
            }
        } else {
            // **No files from a card tap.** The card's actor is a CLAIM, not a
            // resolved identity -- it is the weaker path of the two, which is why
            // `authorize` is shared rather than duplicated. Letting it name files
            // would let a tap assert what a row produced without anything having
            // produced it.
            //
            // **Later and When are built here** (#1022 PR 4): Later from the row
            // and the person's own day, When from the date the card sent.
            // **An envoy only where it can work it** (#1140's review, M-c): in
            // the group a group's item came from.
            let away = match &to {
                Some(vilago_core::Party::Agent { instance })
                    if act.action == "hand" || (act.action == "offer" && act.yes == Some(true)) =>
                {
                    envoy_away(accounts, &st.registry, &row, instance).await
                }
                _ => None,
            };
            let built = match act.action.as_str() {
                "later" => Ok(vilago_core::put_off(
                    &row,
                    later_wall(home, tapper, act.zone.as_deref()).today(vilago_core::now()),
                )),
                "when" => when_from_tap(home, tapper, &row, &act),
                // **A new title** (#1076), checked as a title is: its paths as
                // written (deploy's check on #1055), since the page's title box
                // starts from the title as this card shows it.
                "title" => {
                    let typed = act.title.as_deref().unwrap_or("");
                    let by = st.registry.instances.iter().find(|i| i.account == account);
                    let written = match by {
                        Some(by) => {
                            let rows: Vec<vilago_core::Row> = on_card.values().cloned().collect();
                            let at = crate::board::results_where(&tasks, &rows);
                            let view = crate::board::card_path_view(
                                home, accounts, st, &ctx, msg, &by.agent, &here, &at,
                            )
                            .await;
                            vilago_core::results::as_written(typed, row.headline(), &view)
                        }
                        None => typed.to_string(),
                    };
                    vilago_core::retitle(&written)
                }
                "notes" => notes_from_tap(&act),
                // **Given to an agent** (#1022 PR 7): the child is made here, and
                // the item records the yes -- to an offer, or to its own "Give it
                // to…" -- which its card says.
                "hand" | "offer" => match away {
                    Some(why) => Err(why),
                    None => {
                        hand_from_tap(home, &tasks, &st.registry, &row, tapper, &act, to.as_ref())
                    }
                },
                // **An older card's comment is a note** (#1071, LLD §3), checked
                // as a comment is: its person's item, from their own chat.
                "comment" => vilago_core::act_from("note", act.note.clone(), None, Vec::new()),
                // **Urgent, stat, or neither, on the tapper's word** (#1649):
                // `Tasks::apply` asks `authorize` and the limits again.
                "urgent" | "stat" | "not_urgent" => act
                    .action
                    .parse::<vilago_core::Action>()
                    .and_then(|a| vilago_core::mark(a, tapper.clone())),
                // **A tag, added or taken off** (#2080, §4): `Tasks::apply` asks
                // the note's rule under the lock.
                "tag" | "untag" => tag_from_tap(&row, &act),
                _ => vilago_core::act_from(&act.action, act.note.clone(), to, Vec::new()),
            };
            let built = match built {
                Ok(a) => a,
                Err(why) => {
                    refuse(home, &ctx, msg, &who, &act.id, &timeline, None, why).await?;
                    continue;
                }
            };
            // **Written only while the tap is still allowed** (#1529, B7;
            // #1618): the row was read before this tap's awaits, and a close or
            // a withdraw from elsewhere may have landed since. `Tasks::apply`
            // asks `authorize`, and the state table, again under the store's
            // lock.
            #[cfg(test)]
            before_a_tap_writes_here(home);
            match rule.parse::<vilago_core::Action>() {
                Ok(action) => tasks.apply(
                    &act.id,
                    &where_,
                    &who,
                    action,
                    built,
                    Some(&st.registry),
                    None,
                ),
                Err(_) => Err(vilago_core::ApplyRefused::Not(format!(
                    "unknown act {rule:?}"
                ))),
            }
        };
        let tr = match wrote {
            Ok(tr) => tr,
            Err(vilago_core::ApplyRefused::Store(e)) => return Err(e),
            Err(refused) => {
                let why = match refused {
                    vilago_core::ApplyRefused::Not(why) => why,
                    _ => "This isn't on this board".to_string(),
                };
                refuse(home, &ctx, msg, &who, &act.id, &timeline, None, why).await?;
                continue;
            }
        };
        deal(serial);
        after_a_tap_wrote(home)?;
        // **The next tap in this batch sees this one** (deploy's review of
        // #1041): "later, later" goes two steps, "close, later" refuses.
        if let Some(r) = on_card.get_mut(&act.id) {
            r.step(&tr);
        }
        *applied = true;
        // **Said, not returned, once written** (#1531, B8): the write stands,
        // and returning would leave the rest of the batch for the next update.
        logged(
            timeline.append(
                Actor::App {
                    app: "tasks".into(),
                },
                None,
                EventKind::Task {
                    id: act.id.clone(),
                    act: tr.act,
                },
            ),
            "a tap's move",
        );
        // The claim, said out loud. See this function's doc.
        logged(
            timeline.append(
                Actor::Harness,
                None,
                EventKind::Decision {
                    what: format!("{} applied to {}", act.action, act.id.0),
                    reason: format!(
                        "tapped on the board by {claimed}, an identity the card claims and \
                         dc-core cannot confirm"
                    ),
                },
            ),
            "a tap's claim",
        );
        println!(
            "vilago: applied {} to {} from the board",
            act.action, act.id.0
        );
    }
    Ok(())
}

/// **The batch's "Add a task…" taps** (#1699): each a person's own task, or
/// one given another person, made or refused. `last` and `applied` are as
/// [`apply_card_acts`]' are.
// The moved code borrows what are references here; kept as it was.
#[allow(clippy::needless_borrow)]
async fn make_card_adds(
    b: Batch<'_>,
    adds: Vec<(u32, vilago_board::Add)>,
    last: &mut Option<u32>,
    applied: &mut bool,
) -> Result<()> {
    let Batch {
        home,
        accounts,
        st,
        msg,
        ctx,
        here,
        tasks,
        persons,
        done_before,
        deal,
        ..
    } = b;
    // **"Add a task…"** (#1022 PR 3): a person's own task, a title alone,
    // made from their own seat card only -- the tapper matched as an act's
    // is, and the seat theirs. It wakes nobody: nobody wakes themselves.
    //
    // **Or one they give another person** (#1022 PR 6, mockup 3b), in a group
    // both are in or between the two of them, and **with a day** (PR 6) in
    // its person's zone, else the device's.
    for (serial, add) in adds {
        if done_before.contains(&serial) {
            continue;
        }
        if let Some(s) = last.replace(serial) {
            deal(s);
        }
        let Some(claimed) = add.claimed_by.clone() else {
            eprintln!("vilago: an add arrived with no actor; refusing it");
            continue;
        };
        let Some(persons) = persons.as_deref() else {
            eprintln!(
                "vilago: the members of {} could not be read; refusing an add",
                here.0
            );
            continue;
        };
        let Some(human) =
            crate::board::person_by_self_addr(&ctx, &st.registry, msg, &claimed, persons).await
        else {
            eprintln!(
                "vilago: an add whose selfAddr is the key of no person in its chat; refusing it"
            );
            continue;
        };
        let who = vilago_core::Party::Human {
            human: human.clone(),
        };
        let id = vilago_core::TaskId("add".into());
        let timeline = Timeline::open(home, &here)?;
        // **Legible** (deploy's review), as `title` keeps one.
        let title = vilago_core::text::flatten(&vilago_core::text::legible(&add.title));
        let gift = match (&add.for_person, &add.room) {
            (Some(them), Some(room)) => {
                Some(crate::board::where_given(accounts, &st.registry, &human, them, room).await)
            }
            _ => None,
        };
        let theirs = match &gift {
            Some(Ok((them, _))) => them.clone(),
            _ => human.clone(),
        };
        let due = match &add.due {
            Some(vilago_board::When::Set { day, at, zone }) => {
                let zone = tap_zone(home, &theirs, zone.as_deref()).unwrap_or_else(|| "UTC".into());
                Some(vilago_core::DueDate::new(day, at.as_deref(), &zone))
            }
            _ => None,
        };
        // **And its repeat** (#1075), checked against its day as a When
        // tap's is: a repeat with no day is refused.
        let repeat_why = add
            .repeat
            .as_ref()
            .and_then(|r| r.check(due.as_ref().and_then(|d| d.as_ref().ok())).err());
        // **Or one of their agents to give it to** (#1075), named as a hand
        // tap's is: one of theirs, or refused.
        let agent = add
            .agent
            .as_deref()
            .map(|n| match resolve_party(&st.registry, &human, n) {
                Some(vilago_core::Party::Agent { instance }) if instance.human == human => {
                    Ok(instance)
                }
                _ => Err(format!("{n} isn't one of your agents.")),
            });
        // **And its first note** (#1075, #1071): checked before anything is
        // made, as a note tap's is.
        let note = add
            .note
            .clone()
            .map(|n| vilago_core::act_from("note", Some(n), None, Vec::new()))
            .transpose();
        let why = if st.registry.seat_owner(&here).as_ref() != Some(&human) {
            Some("Add your own tasks from your own chat with one of your agents.".to_string())
        } else if title.is_empty() {
            Some("Write what needs doing.".to_string())
        } else if title.chars().count() > vilago_core::TITLE_MAX {
            Some(format!(
                "A task's title is one line of at most {} characters.",
                vilago_core::TITLE_MAX
            ))
        } else if let Some(Err(why)) = &gift {
            Some(why.clone())
        } else if let Some(Err(why)) = &due {
            Some(why.clone())
        } else if let Some(why) = repeat_why {
            Some(why)
        } else if let Some(Err(why)) = &agent {
            Some(why.clone())
        } else if let Err(why) = &note {
            Some(why.clone())
        } else {
            None
        };
        if let Some(why) = why {
            refuse(
                home,
                &ctx,
                msg,
                &who,
                &id,
                &timeline,
                Some("an add refused".to_string()),
                why,
            )
            .await?;
            continue;
        }
        let (origin, to, for_whom) = match gift.and_then(Result::ok) {
            Some((them, origin)) => (
                origin,
                vilago_core::Party::Human { human: them },
                Some(vilago_core::ForWhom::Person {
                    human: human.clone(),
                    unattended: false,
                    call_when_done: false,
                }),
            ),
            None => (here.clone(), who.clone(), None),
        };
        let made = tasks.create_checked(
            vilago_core::NewRow {
                conv: origin.clone(),
                by: Some(who.clone()),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("list").expect("a fixed pointer"),
                to,
                title: Some(title),
                for_whom,
                due: due.and_then(Result::ok),
                repeat: add.repeat.clone(),
                ..Default::default()
            },
            |_| Ok(()),
        )?;
        // **Made once** (#1531, B8): what follows it is said, not returned,
        // so a failure there neither makes it twice nor stops the batch.
        deal(serial);
        after_a_tap_wrote(home)?;
        logged(
            timeline.append(
                Actor::App {
                    app: "tasks".into(),
                },
                None,
                EventKind::Task {
                    id: made.id.clone(),
                    act: made.act.clone(),
                },
            ),
            "an add",
        );
        *applied = true;
        println!("vilago: {} added {} from their card", human.0, made.id.0);
        // **Its first note** (#1075): its first line, before an agent is
        // given it.
        if let Ok(Some(noted)) = note {
            match tasks.append(&made.id, &origin, Some(who.clone()), noted.clone()) {
                Ok(_) => logged(
                    timeline.append(
                        Actor::App {
                            app: "tasks".into(),
                        },
                        None,
                        EventKind::Task {
                            id: made.id.clone(),
                            act: noted,
                        },
                    ),
                    "an add's first note",
                ),
                Err(e) => eprintln!("vilago: {}'s first note wasn't written: {e:#}", made.id.0),
            }
        }
        // **Given to their agent at once** (#1075), as "Give it to…" gives
        // it: the child made, and the item's yes recorded.
        if let Some(Ok(instance)) = &agent {
            let item = match tasks.view(&vilago_core::Viewer::Person { human: &human }) {
                Ok(v) => v.into_rows().into_iter().find(|r| r.id == made.id),
                Err(e) => {
                    eprintln!("vilago: {} couldn't be read to give on: {e:#}", made.id.0);
                    None
                }
            };
            let handed = match item {
                Some(item) => match envoy_away(accounts, &st.registry, &item, instance).await {
                    Some(why) => Err(why),
                    None => hand_on(home, &tasks, &st.registry, &item, instance, &human)
                        .map_err(|e| e.to_string()),
                },
                None => Err("The task was made, but couldn't be given on.".to_string()),
            };
            if let Err(why) = handed {
                crate::board::tell_refused(home, &ctx, msg, &who, &made.id, &why).await;
                continue;
            }
            let yes = vilago_core::TaskAct::OfferAnswered {
                of: vilago_core::Party::Agent {
                    instance: instance.clone(),
                },
                yes: true,
            };
            match tasks.append(&made.id, &origin, Some(who.clone()), yes.clone()) {
                Ok(_) => logged(
                    timeline.append(
                        Actor::App {
                            app: "tasks".into(),
                        },
                        None,
                        EventKind::Task {
                            id: made.id.clone(),
                            act: yes,
                        },
                    ),
                    "an add's yes",
                ),
                Err(e) => eprintln!(
                    "vilago: {}'s yes to its agent wasn't written: {e:#}",
                    made.id.0
                ),
            }
        }
    }
    Ok(())
}

/// **The Tasks app's other updates on a seat card** (#1699), each handler
/// answering its own whatever the one before did, once the card's lock is let
/// go. A card that is nobody's seat has them said and not answered.
// The moved code borrows what are references here; kept as it was.
#[allow(clippy::needless_borrow)]
async fn answer_seat_handlers(
    at: Here<'_>,
    account: u32,
    slug: &str,
    card: &crate::board::CardRef,
    updates: &crate::cards::Updates,
) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let here = crate::board::conv_of(&st.registry, &slug, card);
    match crate::board::seat_view(home, &st.registry, &here) {
        Some(seat) => {
            let (agent, items) = (&seat.agent, &updates.items);
            // A test's failure in the first of them (#1531, B8).
            #[cfg(test)]
            let first_fails = crate::board::seat_handler_fails(home)
                .lock()
                .unwrap()
                .contains(home);
            #[cfg(not(test))]
            let first_fails = false;
            let agent_pages = if first_fails {
                Err(anyhow::anyhow!(
                    "a test's failure in the first seat handler"
                ))
            } else {
                crate::agentcard::on_seat_updates(
                    vilago_home::here::Here::new(home, accounts, st),
                    account,
                    card.msg,
                    agent,
                    items,
                )
                .await
            };
            // **Each handler answers its own updates, whatever the one before
            // it did** (#1531, B8): one that returned here dropped the rest of
            // the batch for good, an Allow among them.
            let answered = [
                ("the agent pages", agent_pages),
                // The Setup flows (#805).
                (
                    "Setup",
                    crate::keycard::on_seat_updates(
                        home, accounts, st, account, card.msg, agent, items,
                    )
                    .await,
                ),
                // The Claude sign-in (#807).
                (
                    "the Claude sign-in",
                    crate::claudelogin::on_seat_updates(
                        home, accounts, st, account, card.msg, agent, items,
                    )
                    .await,
                ),
                // The Codex sign-in (#986).
                (
                    "the Codex sign-in",
                    crate::codexlogin::on_seat_updates(
                        home, accounts, st, account, card.msg, agent, items,
                    )
                    .await,
                ),
                // Allow or Don't allow (#840).
                (
                    "Allow or Don't allow",
                    crate::approvals::on_seat_updates(
                        home, accounts, st, account, card.msg, agent, items,
                    )
                    .await,
                ),
                // Delete a scheduled job (#965).
                (
                    "a job's deletion",
                    crate::jobs::on_seat_updates(
                        home, accounts, st, account, card.msg, agent, items,
                    )
                    .await,
                ),
                // Watching's switches and asks (#1987, step 6).
                (
                    "Watching",
                    crate::watching::on_seat_updates(
                        home, accounts, st, account, card.msg, agent, items,
                    )
                    .await,
                ),
                // A Ponto connection's Change rules and Disconnect (step 5).
                (
                    "a connection's rules",
                    crate::ponto_setup::on_seat_updates(
                        home, accounts, st, account, card.msg, agent, items,
                    )
                    .await,
                ),
                // A Ponto connection signed in on another device (step 13b).
                (
                    "a connection's other device",
                    crate::ponto_device::on_seat_updates(
                        home, accounts, st, account, card.msg, agent, items,
                    )
                    .await,
                ),
                // Invite someone (#966).
                (
                    "an invite",
                    crate::village::on_seat_updates(
                        home, accounts, st, account, card.msg, agent, items,
                    )
                    .await,
                ),
                // The service list's signing key (#2074).
                (
                    "the signing key",
                    crate::signing::on_seat_updates(
                        home, accounts, st, account, card.msg, agent, items,
                    )
                    .await,
                ),
            ];
            for (what, done) in answered {
                if let Err(e) = done {
                    eprintln!(
                        "vilago: {what} on the seat card in {} wasn't answered: {e:#}",
                        here.0
                    );
                }
            }
            // **And one no handler takes, said** (#1643): a misspelt kind is
            // a button that does nothing. Once a kind, so a stale card can't
            // fill the log.
            for kind in unclaimed_kinds(items) {
                eprintln!(
                    "vilago: the seat card {} in {} sent {kind}, which no handler takes; not \
                     answered (said once)",
                    card.msg, here.0
                );
            }
        }
        None => {
            for it in &updates.items {
                if let Some(kind) = it["payload"]["kind"].as_str() {
                    eprintln!(
                        "vilago: the card in {} is nobody's seat and sent {kind}; not answered",
                        here.0
                    );
                }
            }
        }
    }
}

/// **The kinds a seat card sent that no handler takes** (#1643), each once a
/// process. Not the harness's own posts, which come back through the card's
/// log signed (`vilago_board::SIG`).
fn unclaimed_kinds(items: &[serde_json::Value]) -> Vec<String> {
    static SAID: std::sync::Mutex<std::collections::BTreeSet<String>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    items
        .iter()
        .map(|it| &it["payload"])
        .filter(|p| p.get(vilago_board::SIG).is_none())
        .filter_map(|p| p["kind"].as_str())
        .filter(|k| vilago_board::kinds::handler_of(k).is_none())
        .filter(|k| said.insert(k.to_string()))
        .map(str::to_string)
        .collect()
}

/// **Close row `row_id` as `human`, from a flow in the Tasks app that it
/// opened** (#804): as that person's close tap is applied -- `authorize`, then
/// `act_from` -- and on its timeline. The board shows it on its next refresh.
///
/// **Not a row that has ended** (#1529, B6): `authorize` refuses it, and
/// `Tasks::apply` again under the store's lock (#1618), so a close the person
/// tapped meanwhile isn't closed over.
pub(crate) fn close_from_flow(
    home: &Path,
    human: &vilago_core::HumanId,
    row_id: &str,
    note: &str,
) -> Result<()> {
    let tasks = vilago_core::Tasks::open(home)?;
    let id = vilago_core::TaskId(row_id.to_string());
    let Some(row) = tasks
        .view(&vilago_core::Viewer::Person { human })?
        .row(&id)
        .cloned()
    else {
        anyhow::bail!("there is no row {row_id}");
    };
    let who = vilago_core::Party::Human {
        human: human.clone(),
    };
    vilago_core::authorize(&row, &who, "close").map_err(|why| anyhow::anyhow!(why))?;
    let built = vilago_core::act_from("close", Some(note.to_string()), None, Vec::new())
        .map_err(|why| anyhow::anyhow!(why))?;
    match tasks.apply(
        &id,
        &row.origin,
        &who,
        vilago_core::Action::Close,
        built.clone(),
        None,
        None,
    ) {
        Ok(_) => {}
        Err(vilago_core::ApplyRefused::Not(why)) => anyhow::bail!(why),
        Err(vilago_core::ApplyRefused::NoTask) => anyhow::bail!("there is no row {row_id}"),
        Err(vilago_core::ApplyRefused::Store(e)) => return Err(e),
    }
    Timeline::open(home, &row.origin)?.append(
        Actor::App {
            app: "tasks".into(),
        },
        None,
        EventKind::Task { id, act: built },
    )?;
    Ok(())
}

/// **The zone a person's own card reads their day in** (#1022 PR 5, PR 4's
/// M1): theirs if stored, else the one their device sent with the tap.
fn tap_zone(home: &Path, person: &vilago_core::HumanId, tapped: Option<&str>) -> Option<String> {
    vilago_core::Zones::open(home)
        .of(person)
        .map(|z| z.name().to_string())
        .or_else(|| {
            tapped
                .filter(|z| vilago_core::parse_zone(z).is_ok())
                .map(str::to_string)
        })
}

/// **Later's clock:** the person's zone, else the device's, else the
/// machine's, so the day a Later says is the day it is back.
fn later_wall(
    home: &Path,
    person: &vilago_core::HumanId,
    tapped: Option<&str>,
) -> vilago_core::Wall {
    match tap_zone(home, person, tapped).and_then(|z| vilago_core::parse_zone(&z).ok()) {
        Some(tz) => vilago_core::Wall::Person(tz),
        None => vilago_core::Wall::Machine,
    }
}

/// **Why `agent` isn't given `item`, as an envoy** (#1140's review, M-c),
/// or `None`: it works a group's item in that group, so it must be in it
/// there, able to send. Nothing for an agent, or for an item worked in its
/// seat; one it can't work anywhere is `hand_to`'s to refuse.
pub(crate) async fn envoy_away(
    accounts: &AccountMap,
    registry: &vilago_core::Humans,
    item: &vilago_core::Row,
    agent: &InstanceKey,
) -> Option<String> {
    if !registry.is_envoy(agent) {
        return None;
    }
    let at = vilago_core::envoy_works_at(item, agent, registry)?;
    if registry.seat_of(agent).is_some_and(|s| s == at) {
        return None;
    }
    // `None` when it couldn't be read: refused, but said as that (the
    // re-check's optional note). The chat it found is kept for the check
    // below, so nothing between the two fails open (deploy's review of #1160,
    // I6).
    let mut found: Option<(
        &vilago_core::Instance,
        crate::dc::Context,
        crate::dc::ChatId,
    )> = None;
    let there: Option<bool> = match registry.instances.iter().find(|i| &i.key() == agent) {
        Some(inst) => match accounts.get(&inst.account) {
            Some(ctx) => match crate::rooms::reach_conv(ctx, registry, &at).await {
                Ok(Some(chat)) => match crate::dc::chat(ctx, chat).await {
                    Ok(c) => {
                        found = Some((inst, ctx.clone(), chat));
                        c.can_send(ctx).await.ok()
                    }
                    Err(_) => None,
                },
                Ok(None) => Some(false),
                Err(_) => None,
            },
            None => Some(false),
        },
        None => Some(false),
    };
    match there {
        // **And never from a group it isn't for** (#971 dedicated envoys).
        Some(true) => match &found {
            Some((inst, ctx, chat)) => crate::envoy_group::kept_out(ctx, registry, inst, *chat)
                .await
                .map(|_| {
                    format!(
                        "{} is an envoy, and this chat isn't for it: it works only in its own \
                         group. Give this to someone else.",
                        agent.agent.0
                    )
                }),
            None => Some(format!(
                "Whether {} works in the chat this came from couldn't be read just now, so it \
                 wasn't given it. Try again in a moment.",
                agent.agent.0
            )),
        },
        Some(false) => Some(format!(
            "{} is an envoy, so it works this in the chat it came from, and it isn't in that \
             chat. Add it there first, or give it to someone who is.",
            agent.agent.0
        )),
        None => Some(format!(
            "Whether {} is in the chat this came from couldn't be read just now, so it wasn't \
             given it. Try again in a moment.",
            agent.agent.0
        )),
    }
}

/// **A hand-over from the card** (#1022 PR 7): "Give it to…" an agent of
/// the tapper's (`hand`), or an offer's answer (`offer`, with `yes`). On a
/// hand or a yes the child is made first; what is returned is the item's own
/// record of the answer.
fn hand_from_tap(
    home: &Path,
    tasks: &vilago_core::Tasks,
    registry: &vilago_core::Humans,
    row: &vilago_core::Row,
    tapper: &vilago_core::HumanId,
    act: &vilago_board::Act,
    to: Option<&vilago_core::Party>,
) -> std::result::Result<vilago_core::TaskAct, String> {
    let Some(vilago_core::Party::Agent { instance }) = to else {
        return Err("Pick one of your agents to give it to.".into());
    };
    if instance.human != *tapper {
        return Err(format!("{} isn't one of your agents.", instance.agent.0));
    }
    let yes = act.action == "hand" || act.yes == Some(true);
    if yes {
        hand_on(home, tasks, registry, row, instance, tapper).map_err(|e| e.to_string())?;
    }
    Ok(vilago_core::TaskAct::OfferAnswered {
        of: vilago_core::Party::Agent {
            instance: instance.clone(),
        },
        yes,
    })
}

/// **Whom a holder may give `row` to** (#1072, LLD proposed 11 and 12):
/// back to its giver always; a room's item only to someone in that room; a
/// gift only to someone its giver shares a group with. `None` to allow.
pub(crate) async fn holder_may_give(
    accounts: &AccountMap,
    registry: &vilago_core::Humans,
    row: &vilago_core::Row,
    them: &vilago_core::HumanId,
) -> Option<String> {
    if vilago_core::giver(row).as_ref() == Some(them) {
        return None;
    }
    GiveScope::of(accounts, registry, row)
        .await
        .refusal(registry, row, them)
}

/// **What [`holder_may_give`] reads, read once** (the board speed PR): For's
/// list asks it about every person, and each read is a sweep of chats.
pub(crate) struct GiveScope {
    /// A room's item: who is in the chat it was given in.
    in_room: Option<std::collections::BTreeSet<vilago_core::HumanId>>,
    /// A gift: everyone its giver shares a group with.
    giver_knows: std::collections::BTreeSet<vilago_core::HumanId>,
}

impl GiveScope {
    pub(crate) async fn of(
        accounts: &AccountMap,
        registry: &vilago_core::Humans,
        row: &vilago_core::Row,
    ) -> GiveScope {
        // A one-to-one has nobody who left it (`chats_person_is_in`).
        let a_room = row.origin.people().is_none()
            && row.origin.pair().is_none()
            && registry.seat_owner(&row.origin).is_none();
        GiveScope {
            in_room: if a_room {
                Some(crate::board::people_in(accounts, registry, &row.origin).await)
            } else {
                None
            },
            giver_knows: match vilago_core::giver(row) {
                Some(g) => crate::board::people_sharing_a_group(accounts, registry, &g).await,
                None => Default::default(),
            },
        }
    }

    /// [`holder_may_give`]'s answer for `them`.
    pub(crate) fn refusal(
        &self,
        registry: &vilago_core::Humans,
        row: &vilago_core::Row,
        them: &vilago_core::HumanId,
    ) -> Option<String> {
        let giver = vilago_core::giver(row);
        if giver.as_ref() == Some(them) {
            return None;
        }
        let name = |h: &vilago_core::HumanId| {
            registry
                .humans
                .iter()
                .find(|x| &x.id == h)
                .map(|x| x.display.clone())
                .unwrap_or_else(|| h.0.clone())
        };
        if self
            .in_room
            .as_ref()
            .is_some_and(|there| !there.contains(them))
        {
            return Some(format!(
                "{} isn't in the chat it was given in: hand it to someone who is.",
                name(them)
            ));
        }
        if let Some(g) = &giver {
            if !self.giver_knows.contains(them) {
                return Some(format!(
                    "{} shares no chat with {}: hand it to someone who does, or back to {}.",
                    name(them),
                    name(g),
                    name(g)
                ));
            }
        }
        None
    }
}

/// **[`vilago_core::hand_to`], with whether a visitor is in the item's
/// group read now** (#971 R3; Yuki, 2026-10-27): there, what its child
/// closes with goes onto that group's card, in front of them, so it is
/// worked as a turn there is. Every hand-on from a card passes here.
fn hand_on(
    home: &Path,
    tasks: &vilago_core::Tasks,
    registry: &vilago_core::Humans,
    item: &vilago_core::Row,
    agent: &InstanceKey,
    by: &vilago_core::HumanId,
) -> anyhow::Result<vilago_core::Transition> {
    let visitor_there = vilago_tools::visitor_here_in(&item.origin, None, registry, home);
    vilago_core::hand_to(tasks, registry, item, agent, by, visitor_there)
}

/// **Not done yet** (#1070, LLD proposed 10): the item reopened if it is
/// done, then handed to the same agent again, recorded on the item as a
/// yes -- what each writes, for the batch's later taps.
fn give_back_from_tap(
    home: &Path,
    tasks: &vilago_core::Tasks,
    registry: &vilago_core::Humans,
    plan: &vilago_core::GiveBack,
    who: &vilago_core::Party,
    tapper: &vilago_core::HumanId,
    note: Option<String>,
) -> std::result::Result<Vec<vilago_core::Transition>, String> {
    let item = |t: &vilago_core::Tasks| {
        t.view(&vilago_core::Viewer::Person { human: tapper })
            .map_err(|e| format!("{e:#}"))?
            .row(&plan.item)
            .cloned()
            .ok_or_else(|| "This isn't yours".to_string())
    };
    // **Nothing written it can't finish** (deploy's review of #1081, I3):
    // the agent must have a chat with its person to work it in before the
    // item is reopened for it.
    if plan.agent.human != *tapper || registry.seat_of(&plan.agent).is_none() {
        return Err(format!(
            "{} has no chat with you to work it in",
            plan.agent.agent.0
        ));
    }
    let mut out = Vec::new();
    let it = item(tasks)?;
    // **Nor for an envoy that can't work it** (#1140's review, M-b): an item
    // from someone else's direct chat isn't handed to one, so it isn't
    // reopened for one either.
    if registry.is_envoy(&plan.agent)
        && vilago_core::envoy_works_at(&it, &plan.agent, registry).is_none()
    {
        return Err(format!(
            "{} is an envoy, so it works an item only where it was raised: a group, or your \
             chat with it. This one was raised elsewhere, so it wasn't given back.",
            plan.agent.agent.0
        ));
    }
    if plan.reopen {
        vilago_core::authorize_for(&it, who, "reopen", registry)?;
        // **Reopened only for a hand that will be made** (#1531, B10): every
        // check `hand_to` makes, first, on the item as the reopen leaves it.
        // Reopened and then refused, it stood open with nobody on it, and the
        // card said the tap was refused.
        let rows = tasks
            .view(&vilago_core::Viewer::Person { human: tapper })
            .map_err(|e| format!("{e:#}"))?
            .into_rows();
        let visitor_there = vilago_tools::visitor_here_in(&it.origin, None, registry, home);
        vilago_core::could_hand_to(&rows, registry, &it, &plan.agent, tapper, visitor_there)?;
        // **Under the store's lock** (#1618): a move since the read above
        // isn't written over.
        out.push(
            tasks
                .apply(
                    &it.id,
                    &it.origin,
                    who,
                    vilago_core::Action::Reopen,
                    vilago_core::TaskAct::Reopened { note },
                    Some(registry),
                    None,
                )
                .map_err(|e| e.to_string())?,
        );
    }
    let it = item(tasks)?;
    if let Err(e) = hand_on(home, tasks, registry, &it, &plan.agent, tapper) {
        // **A hand that lost a race after the check** -- another child made
        // in between -- leaves the reopen standing: said in the item's
        // record, and to the card, as what happened.
        if let Some(reopened) = out.first() {
            logged(
                Timeline::open(home, &it.origin).and_then(|tl| {
                    tl.append(
                        Actor::App {
                            app: "tasks".into(),
                        },
                        None,
                        EventKind::Task {
                            id: reopened.id.clone(),
                            act: reopened.act.clone(),
                        },
                    )
                }),
                "a give-back's reopen",
            );
            return Err(format!("It was reopened, but not given back: {e}"));
        }
        return Err(e.to_string());
    }
    out.push(
        tasks
            .append(
                &it.id,
                &it.origin,
                Some(who.clone()),
                vilago_core::TaskAct::OfferAnswered {
                    of: vilago_core::Party::Agent {
                        instance: plan.agent.clone(),
                    },
                    yes: true,
                },
            )
            .map_err(|e| format!("{e:#}"))?,
    );
    Ok(out)
}

fn when_from_tap(
    home: &Path,
    person: &vilago_core::HumanId,
    row: &vilago_core::Row,
    act: &vilago_board::Act,
) -> std::result::Result<vilago_core::TaskAct, String> {
    use vilago_core::Change;
    let due = match act.when.as_ref() {
        None => None,
        Some(vilago_board::When::Clear) => Some(Change::Clear),
        Some(vilago_board::When::Set { day, at, zone }) => {
            let zone = tap_zone(home, person, zone.as_deref()).unwrap_or_else(|| "UTC".into());
            Some(Change::Set {
                to: vilago_core::DueDate::new(day, at.as_deref(), &zone)?,
            })
        }
    };
    let mut repeat = act.repeat.clone();
    if matches!(due, Some(Change::Clear)) && repeat.is_none() && row.repeat.is_some() {
        repeat = Some(Change::Clear);
    }
    let day = match &due {
        Some(c) => c.applied(),
        None => row.due.clone(),
    };
    // **The repeat it will have, checked against the day it will have**:
    // a new day keeps the repeat it had, which must not end before it
    // (deploy's review of #1044).
    let kept = match &repeat {
        Some(c) => c.applied(),
        None => row.repeat.clone(),
    };
    if let Some(r) = &kept {
        r.check(day.as_ref())?;
    }
    if due.is_none() && repeat.is_none() {
        return Err("a date tap carried nothing to change".into());
    }
    Ok(vilago_core::TaskAct::Edited {
        due,
        repeat,
        notes: None,
        title: None,
    })
}

/// **A `notes` tap** (#1022 PR 5): set or cleared, at most `NOTES_MAX`.
fn notes_from_tap(act: &vilago_board::Act) -> std::result::Result<vilago_core::TaskAct, String> {
    let notes = act
        .notes
        .clone()
        .ok_or_else(|| "a notes tap carried no notes".to_string())?;
    if let vilago_core::Change::Set { to } = &notes {
        vilago_core::check_notes(to)?;
    }
    Ok(vilago_core::TaskAct::Edited {
        due: None,
        repeat: None,
        notes: Some(notes),
        title: None,
    })
}

/// **Not done yet writes nothing it can't finish** (#1070; deploy's review
/// of #1081, I3): the item is reopened only once the agent can take it.
#[cfg(test)]
mod giving_back {
    use super::*;
    use vilago_core::task::{Pointer, Tasks, Verb};
    use vilago_core::{HumanId, Party, State};

    #[test]
    fn not_done_yet_writes_nothing_when_the_agent_has_no_chat_to_work_it_in() {
        let with = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .at("yuki@x")
            .agent("j1")
            .build();
        let without = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .at("yuki@x")
            .build();
        let home = vilago_core::test_support::scratch("give-back-no-seat");
        let t = Tasks::open(&home).unwrap();
        let yuki = HumanId("yuki".into());
        let me = Party::Human {
            human: yuki.clone(),
        };
        let j1 = InstanceKey::new("yuki", "j1");
        let seat = with.seat_of(&j1).unwrap();
        let made = t
            .create(vilago_core::NewRow {
                conv: seat.clone(),
                by: Some(me.clone()),
                verb: Verb::Do,
                pointer: Pointer::new("tent").unwrap(),
                to: me.clone(),
                ..Default::default()
            })
            .unwrap();
        let find =
            |id: &vilago_core::TaskId| t.rows().unwrap().into_iter().find(|r| &r.id == id).unwrap();
        let c = vilago_core::hand_to(&t, &with, &find(&made.id), &j1, &yuki, false).unwrap();
        let done =
            || vilago_core::act_from("close", Some("done".into()), None, Vec::new()).unwrap();
        let agent = Party::Agent {
            instance: j1.clone(),
        };
        t.append(&c.id, &c.conv, Some(agent.clone()), done())
            .unwrap();
        t.append(&made.id, &seat, Some(agent), done()).unwrap();
        let rows = t.rows().unwrap();
        let plan = vilago_core::give_back(&rows, &find(&made.id), &yuki)
            .unwrap()
            .expect("given back");
        assert!(give_back_from_tap(&home, &t, &without, &plan, &me, &yuki, None).is_err());
        assert_eq!(find(&made.id).state, State::Closed, "nothing written");
        // **Not theirs** (#1070 PR 2b: no number for people).
        let elsewhere = vilago_core::GiveBack {
            item: vilago_core::TaskId("t999".into()),
            ..plan
        };
        assert_eq!(
            give_back_from_tap(&home, &t, &with, &elsewhere, &me, &yuki, None).unwrap_err(),
            "This isn't yours"
        );
    }

    /// **A give-back that would be refused leaves the item closed** (#1531,
    /// B10): an older child of Yuki's is still working the item, so the hand
    /// after the reopen would be refused under the lock. Nothing is written
    /// -- the item isn't reopened with nobody on it -- and the tap is told why.
    #[test]
    fn a_refused_give_back_leaves_the_item_closed() {
        let with = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .at("yuki@x")
            .agent("j1")
            .build();
        let home = vilago_core::test_support::scratch("give-back-refused");
        let t = Tasks::open(&home).unwrap();
        let yuki = HumanId("yuki".into());
        let me = Party::Human {
            human: yuki.clone(),
        };
        let j1 = InstanceKey::new("yuki", "j1");
        let agent = Party::Agent {
            instance: j1.clone(),
        };
        let seat = with.seat_of(&j1).unwrap();
        let item = t
            .create(vilago_core::NewRow {
                conv: seat.clone(),
                by: Some(me.clone()),
                verb: Verb::Do,
                pointer: Pointer::new("tent").unwrap(),
                to: me.clone(),
                ..Default::default()
            })
            .unwrap();
        let find =
            |id: &vilago_core::TaskId| t.rows().unwrap().into_iter().find(|r| &r.id == id).unwrap();
        // The older child, still working it.
        vilago_core::hand_to(&t, &with, &find(&item.id), &j1, &yuki, false).unwrap();
        // The newest, which the agent finished, and the item with it.
        let newest = t
            .create_checked(
                vilago_core::NewRow {
                    conv: seat.clone(),
                    by: Some(me.clone()),
                    verb: Verb::Do,
                    pointer: Pointer::new("tent").unwrap(),
                    to: agent.clone(),
                    title: Some("pitch the tent".into()),
                    for_whom: Some(vilago_core::ForWhom::Person {
                        human: yuki.clone(),
                        unattended: false,
                        call_when_done: false,
                    }),
                    parent: Some(item.id.clone()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        let done =
            || vilago_core::act_from("close", Some("done".into()), None, Vec::new()).unwrap();
        t.append(&newest.id, &seat, Some(agent.clone()), done())
            .unwrap();
        t.append(&item.id, &seat, Some(agent), done()).unwrap();
        let plan = vilago_core::give_back(&t.rows().unwrap(), &find(&item.id), &yuki)
            .unwrap()
            .expect("given back");
        assert!(plan.reopen, "a closed item is reopened");
        let why = give_back_from_tap(&home, &t, &with, &plan, &me, &yuki, None).unwrap_err();
        assert!(why.contains("with j1 already"), "{why}");
        assert_eq!(find(&item.id).state, State::Closed, "reopened anyway");
        assert!(
            !t.history(&item.id)
                .unwrap()
                .iter()
                .any(|m| matches!(m.act, vilago_core::TaskAct::Reopened { .. })),
            "a reopen was written"
        );
    }

    /// **Nor for an envoy that can't work it there** (#1140's review, M-b):
    /// an item from someone else's direct chat isn't handed to an envoy, so
    /// it isn't reopened for one either.
    #[test]
    fn not_done_yet_writes_nothing_for_an_envoy_that_cant_work_it() {
        let plain = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .at("yuki@x")
            .agent("j1")
            .build();
        let mut envoy = plain.clone();
        let j1 = InstanceKey::new("yuki", "j1");
        envoy.set_instance_kind(&j1, vilago_core::AgentKind::Envoy);
        let home = vilago_core::test_support::scratch("give-back-envoy");
        let t = Tasks::open(&home).unwrap();
        let yuki = HumanId("yuki".into());
        let me = Party::Human {
            human: yuki.clone(),
        };
        let theirs = ConvId::direct("yuki@x", "sam@x");
        let made = t
            .create(vilago_core::NewRow {
                conv: theirs.clone(),
                by: Some(me.clone()),
                verb: Verb::Do,
                pointer: Pointer::new("tent").unwrap(),
                to: me.clone(),
                ..Default::default()
            })
            .unwrap();
        let find =
            |id: &vilago_core::TaskId| t.rows().unwrap().into_iter().find(|r| &r.id == id).unwrap();
        let c = vilago_core::hand_to(&t, &plain, &find(&made.id), &j1, &yuki, false).unwrap();
        let done =
            || vilago_core::act_from("close", Some("done".into()), None, Vec::new()).unwrap();
        let agent = Party::Agent {
            instance: j1.clone(),
        };
        t.append(&c.id, &c.conv, Some(agent.clone()), done())
            .unwrap();
        t.append(&made.id, &theirs, Some(agent), done()).unwrap();
        let rows = t.rows().unwrap();
        let plan = vilago_core::give_back(&rows, &find(&made.id), &yuki)
            .unwrap()
            .expect("given back");
        let why = give_back_from_tap(&home, &t, &envoy, &plan, &me, &yuki, None).unwrap_err();
        assert!(why.contains("only where it was raised"), "{why}");
        assert_eq!(find(&made.id).state, State::Closed, "nothing written");
    }

    /// **Given back while a visitor is in its group, it is worked there**
    /// (#971 R3; Yuki, 2026-10-27): Yuki's item in "trip", done by j1 in its
    /// seat before Ann came, is not done yet; its new child is trip's.
    #[test]
    fn not_done_yet_with_a_visitor_there_is_worked_in_the_group() {
        let mut names = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .at("yuki@x")
            .agent("j1")
            .build();
        let home = vilago_core::test_support::scratch("give-back-visitor");
        let t = Tasks::open(&home).unwrap();
        let yuki = HumanId("yuki".into());
        let me = Party::Human {
            human: yuki.clone(),
        };
        let j1 = InstanceKey::new("yuki", "j1");
        let trip = ConvId("trip".into());
        let made = t
            .create(vilago_core::NewRow {
                conv: trip.clone(),
                by: Some(me.clone()),
                verb: Verb::Do,
                pointer: Pointer::new("tent").unwrap(),
                to: me.clone(),
                ..Default::default()
            })
            .unwrap();
        let find =
            |id: &vilago_core::TaskId| t.rows().unwrap().into_iter().find(|r| &r.id == id).unwrap();
        let c = vilago_core::hand_to(&t, &names, &find(&made.id), &j1, &yuki, false).unwrap();
        assert_eq!(c.conv, names.seat_of(&j1).unwrap(), "before Ann came");
        let done =
            || vilago_core::act_from("close", Some("done".into()), None, Vec::new()).unwrap();
        let agent = Party::Agent {
            instance: j1.clone(),
        };
        t.append(&c.id, &c.conv, Some(agent.clone()), done())
            .unwrap();
        t.append(&made.id, &trip, Some(agent), done()).unwrap();
        names
            .add_visitor(vilago_core::Visitor {
                key: "AAAA1111BBBB2222CCCC3333DDDD4444EEEE5555".into(),
                address: "ann@x".into(),
                name: "Ann".into(),
                group: "trip".into(),
                group_name: "Trip".into(),
                made_by: yuki.clone(),
                made_at: 1,
                rest: Default::default(),
            })
            .unwrap();
        let rows = t.rows().unwrap();
        let plan = vilago_core::give_back(&rows, &find(&made.id), &yuki)
            .unwrap()
            .expect("given back");
        give_back_from_tap(&home, &t, &names, &plan, &me, &yuki, None).unwrap();
        let child = vilago_core::child_of(&t.rows().unwrap(), &made.id)
            .cloned()
            .unwrap();
        assert_ne!(child.id, c.id, "a new child");
        assert_eq!(child.origin, trip, "worked in trip now");
    }
}
/// **The refusal helper is the one place a tap's refusal is told and
/// recorded** (E8): one block, so a new refusal that copies half of it --
/// tells the card but writes no `Decision`, or the reverse -- fails here.
/// Read from the file's own source, up to the pin's own cut.
#[cfg(test)]
mod one_helper {
    #[test]
    fn a_refused_tap_is_told_and_recorded_in_one_helper() {
        let src = include_str!("card_taps.rs");
        // **Up to the real module**: the search string is built so it cannot
        // match the test's own text first, which would cut inside the test
        // and make the pin count itself (the review on #1727).
        let before = &src[..src
            .find(concat!("mod ", "giving_back"))
            .expect("the first test module")];
        // The helper's own words, once: every site goes through it.
        assert_eq!(
            before.matches("tap on {} refused").count(),
            1,
            "'tap on {{}} refused' is not in one place"
        );
        // The helper's call, and the two tell-only sites.
        assert_eq!(
            before.matches("crate::board::tell_refused(").count(),
            3,
            "tell_refused is called outside the helper and the two tell-only sites"
        );
    }
}

#[cfg(test)]
mod a_flows_close {
    use super::close_from_flow;
    use vilago_core::{ConvId, HumanId, InstanceKey, Party, Pointer, State, TaskAct, Verb};

    /// **A flow's close on a row that has ended is refused** (#1529, B6):
    /// Yuki marked the row done himself before the Setup flow it opened
    /// finished. The flow's close isn't a second end over his, and says why.
    #[test]
    fn a_flows_close_on_a_closed_row_is_refused() {
        let home = vilago_core::test_support::scratch("vilago-flow-close-ended");
        let yuki = HumanId("yuki".into());
        let t = vilago_core::Tasks::open(&home).unwrap();
        let id = t
            .create(vilago_core::NewRow {
                conv: ConvId("seat".into()),
                by: Some(Party::Agent {
                    instance: InstanceKey::new("yuki", "j1"),
                }),
                verb: Verb::Do,
                pointer: Pointer::new("pictures").unwrap(),
                to: Party::Human {
                    human: yuki.clone(),
                },
                note: Some("Add it in Setup.".into()),
                ..Default::default()
            })
            .unwrap()
            .id;
        close_from_flow(&home, &yuki, &id.0, "added OpenRouter").expect("the first close");
        let why = close_from_flow(&home, &yuki, &id.0, "added OpenRouter")
            .expect_err("a second close")
            .to_string();
        assert_eq!(why, "This has already ended: reopen it first");
        let ends = t
            .history(&id)
            .unwrap()
            .into_iter()
            .filter(|m| matches!(m.act, TaskAct::Closed { .. }))
            .count();
        assert_eq!(ends, 1, "closed twice");
        assert_eq!(t.row(&id).unwrap().unwrap().state, State::Closed);
    }
}

/// **The state table and `authorize`, for the card's taps** (#1618): what
/// `Tasks::apply` refuses that `authorize_in` allows a tap today. Every
/// state, every act the table speaks to (the card's other acts are
/// `authorize`'s alone), each tapper a person -- no agent taps (D7) -- on an
/// agent's row, a person's item and a gift between people.
#[cfg(test)]
mod the_state_table_and_taps {
    use vilago_core::{ConvId, HumanId, InstanceKey, Party, Pointer, State, Tasks, Verb};

    #[test]
    fn where_the_state_table_and_authorize_differ_for_a_tap() {
        let home = vilago_core::test_support::scratch("taps-state-table");
        let humans = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .at("yuki@x")
            .agent("j1")
            .agent("j2")
            .person("ann")
            .at("ann@x")
            .agent("a1")
            .person("mia")
            .at("mia@x")
            .build();
        let person = |h: &str| Party::Human {
            human: HumanId(h.into()),
        };
        let agent = |h: &str, a: &str| Party::Agent {
            instance: InstanceKey::new(h, a),
        };
        let t = Tasks::open(&home).unwrap();
        let room = ConvId("crew1".into());
        let raise = |by: Party, to: Party, pointer: &str| {
            t.create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(by),
                verb: Verb::Do,
                pointer: Pointer::new(pointer).unwrap(),
                to,
                ..Default::default()
            })
            .unwrap()
            .id
        };
        let rows = [
            (
                "yuki's agent's row, asked by yuki",
                raise(person("yuki"), agent("yuki", "j1"), "#1"),
            ),
            (
                "yuki's agent's row, asked by ann",
                raise(person("ann"), agent("yuki", "j1"), "#2"),
            ),
            (
                "yuki's item, raised by his agent",
                raise(agent("yuki", "j2"), person("yuki"), "#3"),
            ),
            (
                "yuki's own item",
                raise(person("yuki"), person("yuki"), "#4"),
            ),
            (
                "ann's gift to yuki",
                raise(person("ann"), person("yuki"), "#5"),
            ),
        ];
        let mut differ = Vec::new();
        let mut refused = Vec::new();
        for (kind, id) in &rows {
            let row = t.row(id).unwrap().unwrap();
            for state in State::ALL {
                let mut at = row.clone();
                at.state = state;
                for tapper in ["yuki", "ann", "mia"] {
                    let who = person(tapper);
                    for a in vilago_core::IN_THE_STATE_TABLE {
                        let authorized =
                            vilago_core::authorize_in(&home, &at, &who, a.as_str(), &humans)
                                .is_ok();
                        let case = format!("{a} on {kind}, {state:?}, by {tapper}");
                        if authorized && !state.allows(a) {
                            differ.push(case.clone());
                        }
                        if authorized && vilago_core::state_allows(&at, &who, a).is_err() {
                            refused.push(case);
                        }
                    }
                }
            }
        }
        // Where `authorize` allows a tap the state table doesn't.
        assert_eq!(
            differ,
            [
                "reopen on yuki's agent's row, asked by yuki, Open, by yuki",
                "reopen on yuki's agent's row, asked by yuki, Claimed, by yuki",
                "reopen on yuki's agent's row, asked by ann, Open, by yuki",
                "reopen on yuki's agent's row, asked by ann, Claimed, by yuki",
                "claim on yuki's item, raised by his agent, Claimed, by yuki",
                "reopen on yuki's own item, Open, by yuki",
                "claim on yuki's own item, Claimed, by yuki",
                "reopen on yuki's own item, Claimed, by yuki",
                "reassign on yuki's own item, Declined, by yuki",
                "cancel on yuki's own item, Declined, by yuki",
                "reopen on ann's gift to yuki, Open, by ann",
                "claim on ann's gift to yuki, Claimed, by yuki",
                "reopen on ann's gift to yuki, Claimed, by ann",
                "reassign on ann's gift to yuki, Declined, by ann",
                "cancel on ann's gift to yuki, Declined, by ann",
            ]
        );
        // **And `Tasks::apply` refuses none of them** (#1618): `state_allows`
        // takes each -- the claim Yuki kept, a handed-back item's delete and
        // hand-on, and a person's reopen of unfinished work, asked of him --
        // so no tap does less than it did.
        assert_eq!(
            refused,
            Vec::<String>::new(),
            "what Tasks::apply refuses a tap"
        );
    }
}

/// **A seat card's update that no handler takes is said** (#1643).
#[cfg(test)]
mod an_unclaimed_kind {
    use serde_json::json;

    fn sent(kind: &str) -> Vec<serde_json::Value> {
        vec![json!({"serial": 1, "payload": {"v": 1, "kind": kind}})]
    }

    /// **A made-up kind is said once**, and a kind a handler takes, or the
    /// harness's own signed post, isn't.
    #[test]
    fn a_kind_no_handler_takes_is_said_once() {
        assert_eq!(
            super::unclaimed_kinds(&sent("ponto.sing_in")),
            ["ponto.sing_in"]
        );
        assert!(
            super::unclaimed_kinds(&sent("ponto.sing_in")).is_empty(),
            "said again"
        );
        for taken in [
            "ponto.sign_in",
            "ponto.probe",
            "agentconfig.color",
            "visitor.make",
        ] {
            assert!(super::unclaimed_kinds(&sent(taken)).is_empty(), "{taken}");
        }
        let signed = vec![
            json!({"serial": 2, "payload": {"v": 1, "kind": "made.up.answer", "sig": {"n": 1, "s": "x"}}}),
        ];
        assert!(
            super::unclaimed_kinds(&signed).is_empty(),
            "the harness's own post"
        );
    }

    /// **Every kind the page sends is one a handler takes**, so the line is
    /// said of a mistake, never of a button that works.
    #[test]
    fn every_kind_the_page_sends_is_taken() {
        let page = vilago_board::index_html();
        // `kind: "x.y"` or `kind: 'x.y'`, as the parts write them.
        let kinds: std::collections::BTreeSet<&str> = ['"', '\'']
            .into_iter()
            .flat_map(|q| {
                let page = &page;
                page.match_indices(&format!("kind: {q}"))
                    .filter_map(move |(at, m)| page[at + m.len()..].split(q).next())
                    .collect::<Vec<_>>()
            })
            .filter(|k| k.contains('.'))
            .collect();
        assert!(
            kinds.len() >= 40,
            "the page's kinds weren't read: {kinds:?}"
        );
        let untaken: Vec<&&str> = kinds
            .iter()
            .filter(|k| vilago_board::kinds::handler_of(k).is_none())
            .collect();
        assert!(
            untaken.is_empty(),
            "the page sends kinds no handler takes: {untaken:?}"
        );
    }
}

/// **A tag or an untag tap, as the store writes it** (#2080, §4), or why not,
/// in the harness's words: a word that isn't a tag, a sixth, one there
/// already, or one not there to take off. **The word typed isn't said back**:
/// a refusal goes to every member's card, and what a card sends is
/// attacker-shaped (n-way's #1020).
fn tag_from_tap(
    row: &vilago_core::Row,
    act: &vilago_board::Act,
) -> std::result::Result<vilago_core::TaskAct, String> {
    let Some(tag) = act.tag.as_deref().and_then(vilago_core::tag_of) else {
        return Err(
            "That isn't a tag: a tag is a letter, then up to 31 of a-z, 0-9, _ and -, \
                    and never a number or a task id"
                .to_string(),
        );
    };
    let has: Vec<String> = row.tags.iter().map(|t| format!("#{t}")).collect();
    if act.action == "tag" {
        if row.tags.contains(&tag) {
            return Err(format!("This is tagged #{tag} already"));
        }
        if row.tags.len() >= vilago_core::TAGS_MAX {
            return Err(format!(
                "This has {} tags already, {}: take one off first",
                vilago_core::TAGS_MAX,
                has.join(", ")
            ));
        }
        Ok(vilago_core::TaskAct::Tagged { tag })
    } else if row.tags.contains(&tag) {
        Ok(vilago_core::TaskAct::Untagged { tag })
    } else {
        Err(format!("This isn't tagged #{tag}"))
    }
}
