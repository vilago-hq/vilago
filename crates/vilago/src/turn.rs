use crate::accounts::AccountMap;
use crate::claude_code::history_for;
use crate::claude_code::sessions;
use crate::cli::refuse_an_effort_the_model_does_not_have;
use crate::config;
use crate::dc::ContactId;
use crate::dc::Context;
use crate::dc::Message;
use crate::efforts;
use crate::kept::Session;
use crate::media::what_this_turn_can_see;
use crate::pass::opens_with;
use crate::pass::PASS_TOKEN;
use crate::prompt::record_shown;
#[cfg(test)]
use crate::prompt::session_key;
use crate::prompt::session_key_for;
use crate::prompt::share_note;
use crate::prompt::since_last_answer;
use crate::prompt::system_prompt;
use crate::prompt::turn_message;
use crate::prompt::Composed;
use crate::providers::provider_for;
use crate::rooms::InRoom;
use crate::state::instance_dir;
use crate::state::Assignment;
use crate::state::State;
use crate::turn_routed::ask_or_trim_once;
use crate::turn_routed::summarise_what_was_dropped;
use crate::turn_routed::SUMMARY_BOUND;
use crate::turn_spawned::served_tools;
use crate::turn_spawned::tool_wiring;
use crate::turn_spawned::Cli;
use crate::turn_spawned::Place;
use crate::turn_spawned::Spawn;
use crate::turn_spawned::Start;
use crate::turn_spawned::Started;
use crate::turn_spawned::Wiring;
use crate::turn_types::Phase;
use crate::turn_types::Since;
use crate::turn_types::Turn;
use crate::turn_types::Who;
use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::mise;
use vilago_core::ChatKey;
use vilago_core::ConvId;
use vilago_core::InstanceKey;
use vilago_core::MsgRef;
#[cfg(test)]
use vilago_tools::Registry;
use vilago_tools::Requester;

/// The device nodes an agent needs: `vilago_tools::DEV_NODES` (#1525), for
/// tests here that check them.
#[cfg(test)]
pub(crate) use vilago_tools::DEV_NODES;

/// One turn's sign of life, shown in the room while it runs.
///
/// **The reaction goes on the ACTING agent's own copy of the message**, which is
/// the same resolution `place_owed` does for a pass and for the same reason: a
/// reaction is per-account. n-way learned this live (#560) -- reacting under
/// whichever account won the dedupe race, while a different agent was the one
/// dispatched, put the sign of life out under the wrong agent's name.
///
/// The rule is `vilago_core::activity`'s: one reaction at once, then at most one
/// a minute carrying the class of the most recent tool. Tools record; they never
/// send.
///
/// **A mark that is never taken down is a lie the room keeps believing.** A
/// Delta Chat reaction REPLACES the author's previous one, so a pass works out:
/// its 😶 lands on the same message from the same account and the thinking
/// emoji is gone. An agent that ANSWERS sends a message, not a reaction, and
/// leaves its thinking emoji standing forever.
///
/// MEASURED on the 21:51 run of "someone let me know what is 56 * 875": the
/// walk finished in 49 seconds and the message still reads 🧠 💭 🔍 😶 -- pa
/// and j2 answered, scout's pass was stranded, and three of the four agents
/// appear to be thinking about it to this day. The room was told the round was
/// slow because nothing ever told it the round was over.
pub(crate) struct Alive {
    pub(crate) stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(crate) state: std::sync::Arc<std::sync::Mutex<vilago_core::activity::State>>,
    pub(crate) ctx: Context,
    /// What the mark goes on, **resolved after the turn has already started**.
    ///
    /// A turn is dispatched off whichever account OBSERVED the message, and
    /// that is not usually the acting agent's. MEASURED: the message landed on
    /// the observer at 22:21:27.502 and pa's turn began 20ms later, while pa's
    /// own copy did not arrive until .539 -- so the first agent offered, which
    /// is the one most likely to answer and the one a person is waiting on, was
    /// the single agent that never showed a sign of life.
    ///
    /// Resolved on the beat's task instead of the turn's, so nothing waits for
    /// it: the copy lands within milliseconds, a mark that is 200ms late is a
    /// mark nobody notices, and a turn blocked on one would be worse than no
    /// mark at all. Cached once found -- the same turn keeps the same target,
    /// so the mark stays where the agent had read TO, rather than following the
    /// room forward and leaving a trail. This is n-way's `lateTarget` (#697).
    pub(crate) target: std::sync::Arc<std::sync::Mutex<Option<(crate::dc::MsgId, String)>>>,
    /// The Message-ID of the message that started the round, kept so the mark
    /// can be re-resolved when the turn ENDS -- see `mark`.
    pub(crate) anchor: String,
}

impl Alive {
    /// Stop the beat and halt the state, without touching the mark.
    ///
    /// Shared by both endings, and the reason it comes first: once the state is
    /// stopped no beat can be selected, so whatever reaction the caller sends
    /// next is the last one on this message from this account.
    pub(crate) fn halt(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).stop();
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// End the turn by REPLACING the mark with this agent's own final
    /// reaction -- the 😶 of a pass. Returns the message it landed on.
    ///
    /// **This is where a pass belongs.** `Alive` exists only because this
    /// agent's own copy was resolved when the turn began, and a copy on its own
    /// account is the entire thing a reaction needs. Owing the mark to a file
    /// and having a later arrival claim it back was machinery for not having
    /// that handle; the turn has had it all along.
    /// **Re-resolved at the END of the turn, which is what a pass is about.**
    /// The thinking mark is pinned where the agent started, because it means
    /// "working, as of here". The 😶 means "I read the room and had nothing to
    /// add", and the room moved while the agent read: a turn is dispatched
    /// within milliseconds of the previous agent speaking, so the reply it is
    /// passing ON often reaches this account during the turn.
    ///
    /// MEASURED: pa replied at 22:28:01.749, scout's turn began 5ms later and
    /// pinned its target to the PERSON'S message, and scout passed 8.4 seconds
    /// later -- by which time pa's reply had been on scout's account for eight
    /// of them, and scout had been shown it in its prompt all along, since the
    /// tail is read from the conversation log rather than the mailbox. j1 and
    /// j2, dispatched seconds later, marked pa's reply. The same room state
    /// produced two different readings of how far each agent had read.
    ///
    /// Two sends when it moved, because dc-core keeps ONE reaction per author:
    /// leaving the thinking mark and adding a 😶 elsewhere would show the agent
    /// twice, so the old one is taken down first.
    pub(crate) async fn mark(self, emoji: &str) -> Option<MsgRef> {
        self.halt();
        // None when the agent's copy never landed at all: nothing to react to,
        // and the caller owes the mark instead.
        let (was, _) = self.landed()?;
        let (msg, on) = match newest_seen(&self.ctx, &self.anchor).await {
            Some(m) => (m.get_id(), m.rfc724_mid().to_string()),
            None => return None,
        };
        if msg != was {
            // Best-effort: a retraction that fails leaves a stale thinking mark
            // on the older message, which is the old behaviour and not a reason
            // to withhold the pass itself.
            if let Err(e) = crate::dc::send_reaction(&self.ctx, was, "").await {
                eprintln!("vilago: could not move the mark off msg {was}: {e:#}");
            }
        }
        match crate::dc::send_reaction(&self.ctx, msg, emoji).await {
            Ok(_) => Some(MsgRef {
                rfc724: on,
                seen_at: ChatKey::new(vilago_core::AccountId(0), 0),
                local_id: msg.to_u32(),
            }),
            Err(e) => {
                eprintln!("vilago: could not mark {emoji} on msg {msg}: {e:#}");
                None
            }
        }
    }

    /// What the mark is on, if the agent's copy has landed by now.
    pub(crate) fn landed(&self) -> Option<(crate::dc::MsgId, String)> {
        self.target
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// End the turn and LEAVE the mark standing, sending nothing.
    ///
    /// **A reaction is a full encrypted send to every member of the room**, so
    /// taking the mark down costs a message -- and for most endings it buys
    /// nothing, because the room can already see the turn is over. An agent
    /// that answered has its reply sitting right there, and one that passed
    /// has a 😶 that replaced the mark for free. Those endings used to spend a
    /// send to remove a mark that was not contradicting anything.
    pub(crate) fn left_standing(self) {
        self.halt();
    }

    /// End the turn and REMOVE the mark: the empty reaction, which dc-core
    /// turns into `DELETE FROM reactions` for this author.
    ///
    /// **Only where the mark would contradict what the room is told.** That is
    /// the failed turn: the harness says "j1 could not answer" and a thinking
    /// emoji beside it claims the opposite. Rare, so the send is worth it.
    /// n-way clears in the one place it has the same problem (#802, "a 🤔 over
    /// silence reads as a broken promise").
    pub(crate) async fn take_down(self) {
        self.halt();
        // Nothing was ever shown if the copy never landed, so there is nothing
        // to take down -- and sending the empty reaction would remove whatever
        // this agent's PREVIOUS mark in the room happened to be.
        let Some((msg, _)) = self.landed() else {
            return;
        };
        match crate::dc::send_reaction(&self.ctx, msg, "").await {
            Ok(_) => println!("vilago: sign of life taken down on msg {msg}"),
            // Best-effort and reported: a failed retraction leaves the old
            // behaviour, which is a stale mark, not a new failure.
            Err(e) => eprintln!("vilago: could not take the sign of life down on msg {msg}: {e:#}"),
        }
    }
}

impl Drop for Alive {
    /// The backstop only. Every turn ending calls `mark` or `take_down`;
    /// this catches a path that returns early with the guard still held, and
    /// stops the beat so the room is not beaten at about a finished turn.
    fn drop(&mut self) {
        self.halt();
    }
}

/// The newest message this agent can see in the room -- what its mark goes on.
///
/// **WHERE the mark sits is half of what it says.** A thinking emoji tells the
/// room an agent is working; the message it sits on tells the room how far that
/// agent has read. An agent still thinking three messages back is visibly
/// behind, and that is a thing a person wants to see at a glance.
///
/// n-way gets this for free: its walk is driven by mail, so agent N's turn is
/// caused by agent N-1's reply ARRIVING, and the message it reacts to is the
/// newest one by construction. Our walk carries on in-process (see the answer
/// branch), which is what makes it quick -- and it left every candidate
/// reacting to the message that started the round. MEASURED on the 21:51 run:
/// four thinking emoji stacked on one line of the person's, and nothing to say
/// which agent had read what.
///
/// Never the agent's own message: a mark on your own line says nothing about
/// how far you have read. Falls back to the message that started the round,
/// which is the old behaviour and always exists.
pub(crate) async fn newest_seen(ctx: &Context, anchor: &str) -> Option<Message> {
    let here = Message::load_by_rfc724_mid_optional(ctx, anchor)
        .await
        .ok()
        .flatten()?;
    let Ok(items) = crate::dc::chat_items(ctx, here.get_chat_id()).await else {
        return Some(here);
    };
    // Reverse: the newest that qualifies, and stop. `get_chat_msgs` is sorted
    // by timestamp and already drops hidden rows, which is every reaction.
    for item in items.iter().rev() {
        let crate::dc::ChatItem::Message { msg_id } = item else {
            continue;
        };
        let Ok(m) = Message::load_from_db(ctx, *msg_id).await else {
            continue;
        };
        if m.get_from_id() == ContactId::SELF || m.is_info() {
            continue;
        }
        return Some(m);
    }
    Some(here)
}

/// Start showing a turn is alive, and keep doing so until the turn ends.
///
/// The caller ENDS it: `Alive::superseded` for a pass, whose 😶 replaces the
/// mark, and `Alive::take_down` for every other ending, which removes it.
/// Dropping the guard only stops the beat.
///
/// Returns nothing when the account is unknown -- a sign of life nobody can see
/// is not worth a send.
pub(crate) fn show_alive(
    accounts: &AccountMap,
    account: u32,
    anchor: &str,
    want: Option<String>,
    state: std::sync::Arc<std::sync::Mutex<vilago_core::activity::State>>,
) -> Option<Alive> {
    let Some(ctx) = accounts.get(&account).cloned() else {
        eprintln!("vilago: no account for the sign of life; none shown");
        return None;
    };
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let target = std::sync::Arc::new(std::sync::Mutex::new(None));
    let (flag, beating, held) = (stop.clone(), state.clone(), ctx.clone());
    let keep = anchor.to_string();
    let (found, anchor) = (target.clone(), keep.clone());
    let wanted = want;
    tokio::spawn(async move {
        let (ctx, state) = (held, beating);
        // **Wait for the message the agent was SHOWN, briefly.**
        //
        // Two races, one loop. The turn is dispatched off the OBSERVING
        // account, so the acting agent's own copy of the round's message may be
        // tens of milliseconds behind -- giving up on the first look is what
        // left pa unmarked on every round. And the walk carries on in process,
        // so the next agent is offered its turn within milliseconds of the
        // previous one speaking, long before that reply can go out by SMTP and
        // come back by IMAP.
        //
        // `wanted` is that reply's Message-ID, which the walk already has in
        // hand. Without it every agent marks the message BEFORE the one it is
        // actually working on, and the room reads as a row of agents each a
        // message behind. MEASURED: scout replied at 22:58:31.866 and j1's mark
        // went down 6ms later on the PERSON'S message; j2 at 97ms and pa at
        // 44ms did the same, one behind all the way down the walk.
        //
        // The agent was shown that reply -- the tail is read from the
        // conversation log, not the mailbox -- so waiting for the copy marks
        // what it actually read, a few hundred milliseconds later. Bounded,
        // because a copy that is not here in two seconds is not coming in time
        // to mean anything, and the turn itself is seconds long.
        let mut msg = None;
        for _ in 0..40 {
            if flag.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            let landed = match &wanted {
                Some(w) => Message::load_by_rfc724_mid_optional(&ctx, w)
                    .await
                    .ok()
                    .flatten(),
                None => newest_seen(&ctx, &anchor).await,
            };
            if let Some(m) = landed {
                msg = Some(m.get_id());
                *found.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some((m.get_id(), m.rfc724_mid().to_string()));
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        // The wanted copy never came. Mark the newest this account does have
        // rather than nothing -- one message behind is still better than an
        // agent that looks idle while it works.
        if msg.is_none() {
            if let Some(m) = newest_seen(&ctx, &anchor).await {
                msg = Some(m.get_id());
                *found.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some((m.get_id(), m.rfc724_mid().to_string()));
            }
        }
        let Some(msg) = msg else {
            eprintln!("vilago: this agent's copy of {anchor} never landed; no sign of life shown");
            return;
        };
        // The acknowledgement, at once: without it the first minute of every
        // message is indistinguishable from nothing having happened.
        let first = state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .acknowledge();
        if let Some(e) = first {
            // REPORTED, not swallowed. The first version dropped the error and
            // the reaction simply never appeared, which from every log on the
            // box is indistinguishable from the code not running at all.
            match crate::dc::send_reaction(&ctx, msg, e).await {
                Ok(_) => println!("vilago: sign of life {e} on msg {msg}"),
                Err(err) => eprintln!("vilago: could not show a sign of life: {err:#}"),
            }
        }
        // Then the beat, and the first tool. Ticking faster than the cadence
        // only decides WHEN something due is noticed; `due` and `tool_seen` are
        // what bound the sends.
        //
        // **Two seconds, not five.** The beat does not care -- it is throttled
        // to a minute either way -- but the first tool does: the whole point of
        // it is the moment a turn stops deciding and starts doing, and a mark
        // that arrives five seconds into a nine-second turn has missed most of
        // what it is describing. A tick costs a mutex and a comparison.
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(2));
        loop {
            tick.tick().await;
            if flag.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            // **The first tool wins the tick.** Both can be owed at once on a
            // long turn, and sending two reactions to one account on one
            // message would leave only the second -- dc-core keeps one per
            // author. `tool_seen` counts as a beat and resets the clock, so the
            // beat it displaces is not lost, just deferred a full cadence.
            let owed = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                let now = std::time::Instant::now();
                match st.tool_seen(now) {
                    Some(e) => Some((e, "a tool started")),
                    None => st.due(now).map(|e| (e, "still working")),
                }
            };
            if let Some((e, why)) = owed {
                match crate::dc::send_reaction(&ctx, msg, e).await {
                    Ok(_) => println!("vilago: {why} {e} on msg {msg}"),
                    Err(err) => eprintln!("vilago: could not show {why}: {err:#}"),
                }
            }
        }
    });
    Some(Alive {
        stop,
        state,
        ctx,
        target,
        anchor: keep,
    })
}

tokio::task_local! {
    /// **When the turn being run must be over** (#677): the instant
    /// [`take_turn_bounded`] stops waiting for it, set around the turn so the
    /// routed transport can close its tool surface at the same moment.
    pub(crate) static TURN_DEADLINE: std::time::Instant;
}

tokio::task_local! {
    /// **When a work turn is told to note its progress** (#1821), set
    /// around the turn by [`take_turn_bounded`]: `None` for any other phase.
    /// Read where each runtime's tools are served (`Place::start` for a
    /// spawned CLI, [`ask_off_the_reactor`] for a routed turn).
    pub(crate) static TURN_NEAR: Option<std::time::Instant>;
}

tokio::task_local! {
    /// **This turn's stop token, when it can be stopped** (#1296, step 1),
    /// set around the turn by [`take_turn_bounded`]: read where each runtime
    /// takes it (`Place::start` for a spawned CLI, [`ask_off_the_reactor`]
    /// for a routed turn), by the turn's tools for its own moves, and by the
    /// last check after the answer comes back.
    pub(crate) static TURN_STOP: Option<vilago_core::stop::Stop>;
}

/// **What a test runs just after a turn's `record`**, by home (#1296, step
/// 1): see `take_turn_with`.
#[cfg(test)]
#[allow(clippy::type_complexity)]
pub(crate) fn after_record() -> &'static std::sync::Mutex<
    std::collections::HashMap<PathBuf, std::sync::Arc<dyn Fn() + Send + Sync>>,
> {
    static AFTER: std::sync::OnceLock<
        std::sync::Mutex<
            std::collections::HashMap<PathBuf, std::sync::Arc<dyn Fn() + Send + Sync>>,
        >,
    > = std::sync::OnceLock::new();
    AFTER.get_or_init(Default::default)
}

tokio::task_local! {
    /// **Whether this work turn spent its tool budget** (#1646), set around
    /// the turn by `work::work_turn` and marked when a routed answer comes
    /// back having made every call it was allowed: its row's next turn picks
    /// up from there.
    pub(crate) static BUDGET_SPENT: std::sync::Arc<std::sync::atomic::AtomicBool>;
}

tokio::task_local! {
    /// **Where this turn's CLI hands up what the plan said** (#2256 D9), set
    /// around the turn by [`take_turn`] when it has an entry to record on, and
    /// read when a spawned CLI is built (`SpawnedCli::rate`), since the ask
    /// itself runs where task-locals don't reach.
    pub(crate) static RATE_SEEN: Option<crate::holds::Seen>;
}

tokio::task_local! {
    /// **This turn's count for the only-turn rule** (#1110 LLD §4.2), for
    /// the blocking ask to hold too (the final review of 2b-1, I1): at the
    /// ceiling the harness stops waiting, but the ask runs on.
    static RUNNING: Option<std::sync::Arc<vilago_browser::host::RunningTurn>>;
}

/// Run one turn, and **stop waiting when its phase's ceiling is reached**.
///
/// The bound is on the WAIT, not on the work, and the difference matters for
/// the spawned transport: `runtime.ask` runs inside `spawn_blocking`, so
/// dropping this future frees the harness and the room lane but cannot kill
/// the child process. **The runtime kills it instead** (#585), at the same
/// ceiling plus `PAST_THE_CEILING`: `SpawnedCli::ceiling` is set from the
/// phase, a codex run is started with that deadline, and a held Claude
/// process's reply is bounded by it. Until then the child runs beside the
/// room's next turn and its answer is ignored; the alternative is holding a
/// whole room hostage to one hung turn.
///
/// **A routed turn is not cancelled either** (#677). It also runs inside
/// `spawn_blocking`, so dropping this future does not stop its tool loop. Its
/// tool surface is closed at the same deadline instead ([`TURN_DEADLINE`],
/// [`vilago_core::runtime::Until`]): every call after it is refused without
/// running, and no tools are offered, so the model's next answer is text and
/// the adapter's loop ends.
///
/// **And when its stop comes** (#1296, step 1): a turn that can be stopped --
/// a work turn, in this step -- is entered in `crate::stops` with a token of
/// its own, set as [`TURN_STOP`] around it, and waited for by
/// `stops::until_stopped` rather than the ceiling alone. A runtime that ends
/// itself (Claude Code, and Codex since step 1b) is waited for until it has;
/// a routed turn is dropped at once; a runtime that leaves the token unset
/// runs its turn to its end. A stopped turn returns `Superseded`, which
/// carries its cause.
pub(crate) async fn take_turn_bounded(t: Turn<'_>) -> Result<String> {
    // **A room not read for this phase is refused, not run** (#349). The
    // other conversations are added by `InRoom::for_phase`; a site that
    // skipped it would hand an answer or work turn no other conversations and
    // no one here, with nothing else to show for it.
    anyhow::ensure!(
        t.room.ready_for(&t.phase),
        "{}'s {} turn was built without reading the conversations it uses",
        t.key,
        t.phase.name()
    );
    // **#123 at the turn, as well as at ingestion and in the ring** (#350).
    // Those two decide who reads a message and who is offered the floor; this
    // is every other way a turn is handed a room's history -- a work turn, a
    // chorus answer -- refused when the agent's own person is not in the room.
    // A turn handed none of the history reads nothing of the room.
    anyhow::ensure!(
        t.tail.is_empty() || t.room.admits(&t.key.human),
        "{} was not handed this room's history: {} is not in it, and an agent may \
         not be somewhere its own person is not (ADR 0001 §5)",
        t.key,
        t.key.human.0
    );
    // **And an envoy only in its group and its person's own** (#971
    // dedicated envoys; deploy's review of #1160, I4): whatever started the
    // turn, as its own account settled the room when the room was read.
    if let Some(why) = &t.room.envoy_refused {
        bail!("{} takes no turn in {}: {why}", t.key, t.conv.0);
    }
    // **And not one its person paused** (#2214): the callers wait or skip
    // first; this is the backstop for a way in that doesn't. **A work turn
    // is stopped and held instead** (#2256 PR 6), once it's entered, below:
    // not a failure.
    if !matches!(t.phase, Phase::Work { .. })
        && crate::paused::is_paused_in(t.home, &t.room.humans, t.key)
    {
        bail!("{} is paused, so it takes no turn in {}", t.key, t.conv.0);
    }
    // **Nor one being removed, or gone**: the snapshot this turn holds may
    // still have the agent after a removal has finished.
    if crate::paused::is_gone(t.home, t.key) {
        bail!(
            "{} is being removed, so it takes no turn in {}",
            t.key,
            t.conv.0
        );
    }
    let (ceiling, phase, key) = (t.phase.ceiling(), t.phase.clone(), t.key.clone());
    let ceiling = match phase {
        Phase::Work { .. } => crate::work::work_ceiling(t.home, ceiling),
        _ => ceiling,
    };
    // **A turn that can be stopped is entered, with its own token** (#1296):
    // a work turn (step 1), or an answer turn that answers a person's
    // message (step 3), or one of this install's agents' (step 4), with what
    // it answers. See `crate::stops`.
    let answering = crate::stops::answering_turn(
        &t.phase,
        t.prompt.as_deref(),
        t.tail,
        t.key,
        &t.requester,
        &t.turn,
        // **Only when a judge could run** (deploy's review of #1327, B1): no
        // install where none could -- `[supersede] off`, or no connection of
        // the founder's with a default (step 8) -- reads a room's file for
        // this.
        &|rel, sha| {
            crate::watcher::may_judge(t.home)
                .then(|| crate::stops::read_in_room(t.home, t.conv, rel, sha))
                .flatten()
        },
    );
    let entered = crate::stops::register(t.home, t.conv, t.key, &t.phase, answering);
    // **A work turn whose agent was paused, or is going, while it was set
    // up** (#2256 PR 6; D6): the pause found no turn to stop, so it's
    // stopped now, before it asks anything, and held as a running one is.
    if let (Phase::Work { task, .. }, Some((stop, _))) = (&t.phase, &entered) {
        crate::work::dispatcher::held_if_paused(t.home, &t.room.humans, t.key, t.conv, task, stop);
    }
    let mut stop = entered.as_ref().map(|(s, _)| s.clone());
    // **Setup's job stops at its Cancel** (#1808): its own token, found by
    // its turn's id.
    if matches!(t.phase, Phase::Connect { .. }) {
        stop = stop.or_else(|| crate::ponto_connect::stop_of(t.home, &t.turn));
    }
    // **A turn with the share folder in a personal group can be stopped**
    // (#1644): by anyone else joining, whatever its phase, with its own
    // token when it has none. See `turn_spawned::on_members_changed`.
    let holds_share = t.room.humans.is_personal_here(t.conv, t.key).then(|| {
        let s = stop
            .get_or_insert_with(vilago_core::stop::Stop::new)
            .clone();
        crate::turn_spawned::holds_share(t.home, t.conv, t.key, s)
    });
    if holds_share.is_some() {
        // **And read again as it takes the folder** (j2 on #1813): the room
        // may have been read before a wait, or for the triage before this
        // answer. Entered first, so a join from here on stops it; read now,
        // so one before is seen. Not open any more, it's stopped at once,
        // before anything is handed over.
        let inst = t.room.humans.instances.iter().find(|i| i.key() == *t.key);
        let still = match (&t.room.share_reader, inst) {
            (Some(ctx), Some(inst)) => {
                crate::turn_spawned::share_opens_now(ctx, &t.room.humans, inst, t.conv).await
            }
            _ => false,
        };
        if !still {
            println!(
                "vilago: {} {} stopped before it began: the share folder closed in {}",
                t.key,
                t.phase.name(),
                t.conv.0
            );
            return Err(anyhow::Error::new(vilago_core::stop::Superseded(
                crate::turn_spawned::share_closed(),
            )));
        }
    }
    // **How long the turn took, every turn.** Without it, "why was that slow"
    // is answerable only by reading the gaps between other log lines and
    // guessing what filled them -- which is what it took to establish that a
    // round which went from 12s to 25s was the routed provider varying (three
    // bare calls to it, same 8-token prompt, measured 0.33s, 10.98s and 6.97s)
    // and not a change of ours. n-way has logged this from the start.
    let began = std::time::Instant::now();
    let until = began + ceiling;
    // **A work turn is told, near its ceiling, to note its progress**
    // (#1821): its work is on its row only if it says it there.
    let near = matches!(phase, Phase::Work { .. })
        .then(|| until - vilago_core::runtime::note_progress_before(ceiling));
    let turn = TURN_STOP.scope(
        stop.clone(),
        TURN_DEADLINE.scope(until, TURN_NEAR.scope(near, take_turn(t))),
    );
    match crate::stops::until_stopped(
        turn,
        stop.as_ref(),
        tokio::time::Instant::from_std(until),
        crate::stops::ENDS_ITSELF_WITHIN,
    )
    .await
    {
        crate::stops::Waited::Done(r) => {
            // **Back stopped**, as its runtime ended it (step 3): the
            // watcher's burst and log line.
            if r.as_ref()
                .err()
                .is_some_and(|e| e.downcast_ref::<vilago_core::stop::Superseded>().is_some())
            {
                if let Some((stop, registered)) = &entered {
                    registered.came_back_stopped(stop.own_moves());
                }
            }
            println!(
                "vilago: {key} {} took {:.2}s{}",
                phase.name(),
                began.elapsed().as_secs_f64(),
                // **Phase-aware, because silence means opposite things.** In
                // triage, writing nothing IS the accept -- the rule says so in
                // as many words. In the answer it is a decline. One label for
                // both would read as "nothing happened" in the case where the
                // agent had just taken the turn.
                match (&phase, &r) {
                    (_, Ok(reply)) if opens_with(reply, PASS_TOKEN) => " (pass)",
                    (Phase::Triage { .. }, Ok(reply)) if reply.trim().is_empty() => " (took it)",
                    (_, Ok(reply)) if reply.trim().is_empty() => " (pass)",
                    (_, Ok(_)) => "",
                    (_, Err(e)) if e.downcast_ref::<vilago_core::stop::Superseded>().is_some() => {
                        " (stopped)"
                    }
                    (_, Err(_)) => " (failed)",
                }
            );
            r
        }
        // **Stopped, and dropped** (#1296, step 1): not a failure. Its cause
        // goes out with the error, for whoever handles it to say.
        crate::stops::Waited::Stopped(why) => {
            if let Some((stop, registered)) = &entered {
                registered.came_back_stopped(stop.own_moves());
            }
            println!(
                "vilago: {key} {} took {:.2}s (stopped: dropped)",
                phase.name(),
                began.elapsed().as_secs_f64(),
            );
            Err(anyhow::Error::new(why))
        }
        crate::stops::Waited::Ceiling => {
            let what = match phase {
                Phase::Triage { .. } => "deciding whether the message was theirs",
                Phase::Answer => "answering",
                Phase::Note => "writing the note for a call",
                Phase::Capture => "asking what is worth keeping",
                Phase::Rows => "raising the rows from a call",
                Phase::Check => "asked whether a next step was theirs",
                Phase::NextStep { .. } => "taking its next step",
                Phase::Connect { .. } => "working out a connection in Setup",
                Phase::Quiet => "on a quiet job's check",
                Phase::Work { task, .. } => {
                    return Err(anyhow::Error::new(WorkCeiling(work_ceiling_said(
                        &key.to_string(),
                        ceiling,
                        &task,
                    ))))
                }
            };
            bail!(
                "{key} spent more than {}s {what} and was stopped waiting for. \
                 The turn may still be running on the provider; the room is not \
                 waiting for it.",
                ceiling.as_secs()
            )
        }
    }
}

/// **A work turn stopped at its ceiling** (#1816): the error its outcome
/// carries, so `work::settle_work_turn` knows it and carries its row on.
/// Its words are [`work_ceiling_said`]'s.
#[derive(Debug)]
pub(crate) struct WorkCeiling(pub(crate) String);

impl std::fmt::Display for WorkCeiling {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for WorkCeiling {}

/// **What a work turn stopped at its ceiling says** (#1802; #1816): its
/// outcome's note, which its agent reads, and the room's line. Plainly what
/// happens to the row -- it carries on by itself -- so the agent doesn't
/// raise another row on top, which then ran beside it (#1800). The board
/// says it to people without the key or the row (`vilago_board::why`).
pub(crate) fn work_ceiling_said(
    key: &str,
    ceiling: std::time::Duration,
    task: &vilago_core::TaskId,
) -> String {
    let limit = match ceiling.as_secs() {
        s if s >= 3600 && s % 3600 == 0 => format!("{}-hour", s / 3600),
        s => format!("{s}-second"),
    };
    format!(
        "{key} reached the {limit} limit for one turn on {} and was stopped. The row \
         stays {key}'s, Claimed, and carries on by itself: its next turn picks up from \
         its notes, up to {} times, and then it waits for its person. Don't raise a new \
         row for the same work.",
        task.0,
        crate::work::CONTINUATIONS
    )
}

/// A config directory holding one copy of a provider's login, for the length
/// of one model listing, and removed afterwards.
///
/// **Only made when the provider names `credentials`.** With none, the listing
/// runs in the ambient environment, which is what a turn's seeding copies
/// from anyway -- so the two read the same account and there is nothing to
/// arrange. With one, they do not, and asking ambiently reports a catalogue no
/// turn would get (#85).
pub(crate) struct AskedUnder(pub(crate) PathBuf, pub(crate) Option<(PathBuf, PathBuf)>);

/// **The adapter a routed turn runs on, told what `models.json` says its
/// model can take** (#539): today, whether it reads pictures. `home` is the
/// install's, where `models.json` is; `owner` is the provider's payer.
///
/// **`context` is the provider's own word on the window** (#592), used when
/// `models.json` has none for the model: a local Ollama lists no window, and
/// without one the turn assumes `turn_routed::FALLBACK_WINDOW` (#2188).
#[allow(clippy::too_many_arguments)]
pub(crate) fn routed_runtime(
    home: &Path,
    owner: Option<&vilago_core::HumanId>,
    name: String,
    base_url: String,
    api_key: Option<String>,
    model: String,
    effort: Option<vilago_core::Effort>,
    context: Option<u32>,
) -> Result<vilago_openai::ChatCompletions> {
    let facts = crate::catalogues::facts(home, owner, &name, &model);
    let listed = facts.as_ref().and_then(|f| {
        Some(vilago_core::Window {
            context: f.context?,
            max_output: f.max_output,
        })
    });
    let window = listed.or(context.map(|c| vilago_core::Window {
        context: u64::from(c),
        max_output: None,
    }));
    Ok(
        vilago_openai::ChatCompletions::new(name, base_url, api_key.map(Into::into), model)?
            .with_effort(effort)
            .with_image_input(facts.as_ref().and_then(efforts::Listed::sees_images))
            .with_window(window),
    )
}

/// **What runs a turn** (#682): the one thing [`take_turn_with`] is told
/// that the two kinds of runtime differ in.
pub(crate) enum On {
    /// A runtime the turn is given: a routed provider's, or a test's
    /// scripted one (see [`scripted`]). The harness runs the tool loop, so the
    /// registry is reached through a [`vilago_tools::Surface`] rather than
    /// over MCP; both land in `Registry::call`, which is where the ADR 0001 §7
    /// gate is. Its conversation is kept in the harness's own file.
    ///
    /// **With a CLI, a runtime that keeps its own conversation is run as that
    /// CLI would be**: its session resumed and stored by the rules a spawned
    /// turn uses ([`Session`]), against the tools that CLI is served, and no
    /// file. `None` everywhere in production: a routed runtime keeps no
    /// session.
    Given(
        std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>,
        Option<Cli>,
    ),
    /// A CLI spawned for the turn, in a sandbox, reaching the same tools over
    /// its MCP socket; its conversation is its own session ([`Spawn`]).
    Spawned(Spawn),
}

/// **One turn on a runtime it is given** (#348): a routed provider's turn,
/// and a test's scripted one. See [`On::Given`].
pub(crate) async fn take_turn_on(
    t: Turn<'_>,
    cfg: Option<&config::Config>,
    runtime: std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>,
    as_cli: Option<Cli>,
) -> Result<String> {
    take_turn_with(t, cfg, On::Given(runtime, as_cli)).await
}

/// **One turn, whatever runs it** (#682). The two runtimes' turns were two
/// functions that did the same steps in the same order; this is the one
/// sequence, and `on` is what differs:
///
/// - a spawned turn's place is made (its directories and tool socket) before
///   the tools are wired, and started (its server, login, sandbox and runtime)
///   after; a given runtime is offered the same tools through a surface;
/// - the conversation is the CLI's session ([`Session`]) or the harness's
///   file, opened before the turn, appended after it, trimmed and summarised
///   when it no longer fits;
/// - what the turn is sent is composed by [`prepare`], it is asked by
///   [`ask_off_the_reactor`], and what it was shown is recorded by [`record`].
pub(crate) async fn take_turn_with(
    t: Turn<'_>,
    cfg: Option<&config::Config>,
    on: On,
) -> Result<String> {
    let Turn {
        home,
        key,
        conv,
        conv_name,
        turn,
        requester,
        unattended,
        tail,
        room,
        offer,
        prompt,
        phase,
        activity,
    } = t;
    // **Seated in this chat** (#1372), as the work turn's prompt counts it.
    let seated = room.seated(conv, &key.human);
    let InRoom {
        who,
        audience,
        humans,
        member_of,
        envoys_kept_out,
        others,
        here,
        asked_by,
        seat_rows,
        check_openpgp,
        ..
    } = room;

    // **A spawned turn's place, made before the tools are wired** (#682):
    // its directories, and its tool socket bound with the pointer to it.
    let place = match &on {
        On::Spawned(_) => Some(Place::make(home, key, conv, humans.is_envoy(key))?),
        On::Given(..) => None,
    };
    // The SAME context and observer the MCP server would have been given, so a
    // tool behaves and is recorded identically whichever runtime is answering.
    let (ctx, observe) = tool_wiring(Wiring {
        routed: matches!(on, On::Given(..)),
        home,
        cfg,
        key,
        conv,
        conv_name,
        turn: &turn,
        requester: &requester,
        unattended,
        audience: &audience,
        asked_by: asked_by.as_ref(),
        humans: &humans,
        member_of: &member_of,
        seat_rows,
        check_openpgp,
        envoys_kept_out: &envoys_kept_out,
        others: &others,
        here: here.as_ref(),
        task: phase.task(),
        seated,
        follows: phase.follows(),
        soul: &who.soul,
        activity: activity.clone(),
    });
    // **In a group with a visitor, no stored conversation** (#971 R3;
    // #1202's re-check, R-1): a routed agent's, kept per group, holds what
    // came before the visit -- its person's tool results, a reply held for
    // them -- so such a turn neither reads it nor adds to it, and is sent the
    // room's recent history as a fresh one is. The routed counterpart of F5's
    // fresh session; asked before `ctx` goes to the runtime.
    // **Nor a turn its person didn't ask for** (#1168; Yuki, 2026-10-25), for
    // the same reason: what came before was theirs.
    // **And whether it's cut down** (#1133, #1919), from the same context
    // the tools and the sandbox read, so a ring note's turn, which isn't,
    // is never told its workspace is shut.
    // **And whether it's a ring note's** (#1928), for what its prompt says it
    // writes.
    let (none_stored, cut_down, ring_note) = {
        let first = ctx();
        (
            first.visitor_here() || first.for_another(),
            first.cut_down(),
            first.reduced(),
        )
    };
    let skey = session_key_for(conv, key, &phase, humans.is_envoy(key));
    // **Which session a turn that keeps one takes** (#2256 PR 3, D4): its
    // row's branch, the trunk if the try-take wins, or a fork of the trunk.
    // Chosen before the CLI is built, which is told to fork. A routed turn
    // keeps none: `History` `main` is its trunk, as before.
    let keeps_session = match &on {
        On::Given(_, as_cli) => as_cli.is_some(),
        On::Spawned(_) => true,
    };
    let mut chosen = keeps_session.then(|| crate::work::branches::choose(home, &skey, &phase));
    let forks = chosen
        .as_ref()
        .is_some_and(|c| c.seat == crate::work::branches::Seat::Fork);
    // **What answers, the tools it is offered, and the session it keeps.**
    // `_end_server` is a spawned turn's tool server's stop guard, held here
    // to the turn's end, so a turn that is dropped stops serving its tools,
    // and with it the guards that end the turn's Chromes (#1110) and remove
    // its tool pointer (#1149).
    // **A routed turn's agent-browser daemon**, stopped at its end (#1205),
    // after its Chromes and endpoint, which `_end_server` ends.
    let mut _end_daemon: Option<crate::turn_spawned::EndDaemon> = None;
    // **A spawned turn's `run`'s endpoint** (deploy's review of #1280, N1),
    // ended before the daemon, as a routed turn's is in `_end_server`.
    let mut _end_shims: Option<crate::turn_spawned::EndShims> = None;
    // **A spawned CLI's grant on the proxy** (Ponto step 3), held to the
    // turn's end.
    let mut _end_proxy: Option<crate::proxy::Lease> = None;
    // **A task's hold on its agent's notes** (#2256 PR 7), held to the
    // turn's end, however it ends.
    let mut _end_memory: Option<crate::memory_lock::MemoryLock> = None;
    let (runtime, surface, session, _end_server) = match on {
        On::Given(runtime, as_cli) => {
            // The grant is read from the definition ONCE per turn and used twice: to
            // narrow what the model is offered, and -- authoritatively -- inside
            // `Registry::call`, which both transports reach.
            let grant = crate::state::grant_of(home, key, humans.is_envoy(key));
            // **Its shim endpoint** (#1205; Yuki, 2026-10-23: capabilities for
            // every provider type): so agent-browser and `mxr` in its `run`
            // ask the harness, as a spawned CLI's do.
            let shims = crate::turn_spawned::routed_shims(
                home, key, &phase, &humans, &grant, ctx, observe,
            )?;
            _end_daemon = shims.daemon;
            let adopted = shims.adopted;
            // **Short** (#1737): a routed turn is sent the tools on every
            // round, so each of the harness's own to its first sentence.
            let surface = vilago_tools::Surface::routed(
                phase.registry_for(unattended).with_adopted(adopted.clone()),
                shims.ctx,
            )
            .granted(&grant)
            .observing(shims.observe)
            .searching(may_search_the_web(&phase, ring_note, &grant));
            let session = as_cli.map(|cli| {
                let served = served_tools(&phase, cli, unattended)
                    .with_adopted(adopted)
                    .granted(&grant);
                Session::resume(
                    home,
                    &instance_dir(home, key).join("config"),
                    chosen
                        .take()
                        .expect("a turn that keeps a session chose one"),
                    cli,
                    served.digest(),
                    served.prints(),
                )
            });
            (runtime, Some(surface), session, shims.end)
        }
        On::Spawned(spawn) => {
            let cli = spawn.cli;
            let place = place.context("a spawned turn's place is made above")?;
            let conf = cfg.context("a spawned turn is run with the install's config")?;
            let Started {
                runtime,
                tools_seen,
                tool_prints,
                cfg: cfg_dir,
                end_server,
                end_browsers,
                end_pointers,
                end_shims,
                end_daemon,
                end_proxy,
                end_memory,
                fresh,
            } = place.start(Start {
                home,
                conf,
                key,
                conv,
                turn: &turn,
                phase: &phase,
                who: &who,
                humans: &humans,
                requester: &requester,
                unattended,
                member_of: &member_of,
                spawn,
                ctx,
                observe,
                fork: forks,
            })?;
            // **Its `run`'s endpoint and daemon too** (j6 on base,
            // 2026-10-26), the daemon stopped after its Chromes and endpoint,
            // as a routed turn's is.
            _end_shims = end_shims;
            _end_daemon = end_daemon;
            _end_proxy = end_proxy;
            _end_memory = end_memory;
            // **The session this turn resumes, if it may** (#421, #497):
            // `tools_seen` and `tool_prints` are taken off the MCP session, so
            // they cannot be of another list.
            // **A ring note's, kept by no one** (#1023), one in a group with
            // a visitor (#971 R3, F5), and one its person didn't ask for
            // (#1168): each runs in a throwaway config.
            let chosen = chosen.take().context("a spawned turn chose its session")?;
            let session = if fresh {
                Session::fresh(chosen, cli, tools_seen, tool_prints)
            } else {
                Session::resume(home, &cfg_dir, chosen, cli, tools_seen, tool_prints)
            };
            (
                runtime,
                None,
                Some(session),
                Some((end_server, end_browsers, end_pointers)),
            )
        }
    };
    let handle = match &session {
        Some(s) => s.handle().map(str::to_string),
        None => sessions(home).load().by_key.get(&skey).cloned(),
    };

    // **The conversation this agent has had in this room.** Opened before the
    // turn and appended after it, so the harness owns it rather than the
    // vendor -- `docs/architecture.md` §1, which the routed path has been
    // promising and not keeping.
    //
    // A kill mid-append is routine, and losing a whole conversation to one is
    // not a trade worth making, so `open` repairs what it can -- the torn last
    // line and any trailing tool request whose results never got written -- and
    // writes the file back itself. Said out loud because a repair is a turn the
    // agent no longer remembers, and because it names the deploy that caused it.
    // `None` for triage, which keeps none -- see `Phase::history_name` for the
    // measurement.
    let conversation = match phase
        .history_name()
        .filter(|_| session.is_none() && !none_stored)
    {
        Some(session) => {
            let store =
                vilago_core::history::History::path_for(&instance_dir(home, key), conv, session);
            let (h, repaired) = vilago_core::history::History::open(store)?;
            if let Some(why) = repaired {
                println!("vilago: {key}'s conversation in {}: {why}", conv.0);
            }
            Some(h)
        }
        None => None,
    };
    let stored = conversation
        .as_ref()
        .map(|c| c.entries().to_vec())
        .unwrap_or_default();

    // **Composed after the stored conversation is open** (#295), because
    // whether it is fresh decides what the text holds: a fresh one is sent the
    // room's recent history, a stored one what came since it last answered.
    // A routed agent has no handle, so the file is the test.
    let stored_as = format!("routed:{}", phase.history_name().unwrap_or(""));
    let continues = match &session {
        Some(s) => s.continues(),
        None => (!stored.is_empty()).then(|| stored_as.clone()),
    };
    // **A fork is composed as a fresh session** (#2256 PR 3): sent the
    // room's history, which its CLI drops once the fork is made.
    let seat = session.as_ref().map(Session::seat);
    // **Told only to a turn that keeps the trunk** (#2256 PR 3): one that
    // keeps nothing -- a visitor's, or one its person didn't ask for -- is
    // told nothing of what came before it (#971 R3, #1168), and leaves the
    // list for the next.
    let kept = session.as_ref().is_some_and(|s| !s.is_fresh());
    let forking = session.as_ref().is_some_and(Session::forks);
    let trunk_turn =
        kept && seat == Some(crate::work::branches::Seat::Trunk) && phase.task().is_some();
    // **A fork is sent what the trunk hasn't seen** (j2's review of #2288,
    // 1): the chat's lines since the trunk's running turn began, which its
    // session doesn't hold. Its history, for a fork that can't be made, stops
    // where the trunk's turn began, so a new session isn't told them twice.
    let began = forking
        .then(|| crate::work::branches::trunk_began(home, &skey))
        .flatten();
    let before: Vec<vilago_core::Event>;
    let (composed_from, since_trunk) = match began {
        Some(at) => {
            before = tail.iter().filter(|e| e.seq <= at).cloned().collect();
            let lines = crate::rows::catch_up_lines(&who, tail, at, u64::MAX, Some(key));
            (before.as_slice(), lines)
        }
        None => (tail, None),
    };
    if trunk_turn {
        crate::work::branches::trunk_begins(home, &skey, tail.iter().map(|e| e.seq).max());
    }
    let mut prepared = prepare(
        Compose {
            home,
            key,
            conv,
            who: &who,
            tail: composed_from,
            offer,
            phase: &phase,
            requester: &requester,
            prompt,
            others: &others,
            here: here.as_ref(),
            unattended,
            cut_down,
            ring_note,
        },
        runtime.continuity(),
        handle.as_deref().filter(|_| !forking),
        continues.as_deref(),
    );
    if let Some(lines) = since_trunk {
        prepared.message.push_str(&format!(
            "\n\n[said in this room since your other turn here began]\n{lines}\n"
        ));
    }
    // **The rows that ran beside the trunk, told to its next turn** (#2256
    // PR 3, D4): one note, taken once, with no model turn spent on it.
    if trunk_turn {
        crate::work::branches::fold_ended(home, &skey, key);
        let folded = crate::work::branches::take_folded(home, &skey);
        if let Some(note) = crate::work::branches::folded_note(&folded) {
            prepared.message.push_str(&format!("\n\n{note}\n"));
        }
    }
    // **What the message this turn is about showed.** Resolved from the tail
    // rather than passed in: the images were fitted in the event loop, where
    // the account that received them was in hand, and a routed turn has no
    // filesystem to read them from.
    let seen = what_this_turn_can_see(tail);
    if !seen.is_empty() {
        println!("vilago: {key} can see {} image(s) this turn", seen.len());
    }

    // What the fit check after the turn (#540) needs, taken before the
    // surface moves. **With no window known, the fallback's** (#2188), said
    // once for this agent and provider.
    let window = crate::turn_routed::window_of(&*runtime);
    crate::turn_routed::say_the_window_is_assumed(&*runtime, key);
    let tools_b = surface
        .as_ref()
        .map(|s| crate::turn_routed::tools_bytes(s))
        .unwrap_or(0);
    let Asked {
        out,
        dropped,
        conversation: returned,
        prepared,
        searched,
    } = ask_off_the_reactor(Asking {
        runtime: runtime.clone(),
        conversation,
        stored,
        prepared,
        handle,
        surface,
        seen,
        shown_dir: instance_dir(home, key),
        slug: conv.slug(),
        work_turn: matches!(phase, Phase::Work { .. }),
    })
    .await?;
    // **The web searches the provider ran for it** (#1119), on its own line.
    if searched > 0 {
        println!(
            "vilago: {key} searched the web {searched} time(s) this turn, through {}",
            runtime.name()
        );
    }
    // **A work turn that ran out of tool calls** (#1646) says so, for
    // `work::work_turn` to carry its row on. **From its reserve**, not its
    // last call (j2's review of #1651): with 2 left it was told that its next
    // turn picks up from what it notes, and `tool_calls` counts only the calls
    // that ran, so one that notes once and answers, at 199 of 200, has run
    // out too.
    if let Ok(a) = &out {
        let budget = crate::turn_routed::tool_budget(matches!(phase, Phase::Work { .. }));
        if a.tool_calls >= budget.saturating_sub(vilago_core::RESERVED_FOR_RECORDING) {
            let _ = BUDGET_SPENT.try_with(|s| s.store(true, std::sync::atomic::Ordering::Relaxed));
        }
    }
    let mut conversation = returned;
    let trimmed = !dropped.is_empty();

    // **A trim is kept whether or not it rescued the turn.** Once per turn is
    // right; once ever is not. Overshoot is normally one turn's worth, so a
    // single halving is plenty -- but the conversation is not the only thing
    // that can change size. `config.toml` assigns a model per agent, and an
    // operator moving one from a 1M-token window to an 8k one is an ordinary
    // edit that leaves every existing conversation a hundred times too big.
    // Discarding the halving on failure would make that unrecoverable: load,
    // refuse, halve, refuse, throw the halving away, repeat for ever. Kept, the
    // turn still fails but each attempt makes progress and the conversation
    // converges in log2(overshoot) turns.
    //
    // **A trim rewrites; everything else appends.** Dropping a prefix has
    // already spent the provider's cached prefix, so a rewrite costs nothing
    // more here -- and rewriting a file nobody trimmed would throw one away for
    // no reason.
    if !dropped.is_empty() {
        println!(
            "vilago: {key}'s conversation passed the model's window; its oldest {} entries \
             were dropped and are being summarised",
            dropped.len()
        );
        // **Summarised after the turn, as its own task** (#301): it holds no
        // lock while the model writes, and it writes only if the file still
        // starts where the trim left it. The same runtime as the turn -- the
        // agent summarises itself (owner, on #15).
        if let Some(c) = conversation.as_ref() {
            tokio::spawn(summarise_what_was_dropped(
                runtime.clone(),
                dropped,
                c.path().to_path_buf(),
                c.entries().first().cloned(),
                key.clone(),
                SUMMARY_BOUND,
            ));
        }
    }
    // **A session that couldn't be resumed is forgotten** (#1523 D4), so the
    // next turn starts a fresh one rather than failing the same way.
    if let (Err(e), Some(s)) = (&out, session.as_ref()) {
        if e.downcast_ref::<crate::claude_code::SessionGone>()
            .is_some()
        {
            s.forget(home);
        }
    }
    let mut answer = out?;
    // **A stopped turn is neither recorded nor posted** (#1296, step 1), even
    // when its answer came back in the same instant: the last check, before
    // the conversation is appended and `record` moves the cursor. Only a
    // token with a mode: an unset one's turn runs to its end, as before.
    if let Some(why) = TURN_STOP
        .try_with(|s| s.as_ref().and_then(vilago_core::stop::Stop::acted_on))
        .ok()
        .flatten()
    {
        return Err(anyhow::Error::new(why));
    }

    // **Appended after the turn succeeded, never before.** A turn that failed
    // part-way through would otherwise leave an assistant's tool request in the
    // file with no results beside it, and the NEXT request would be rejected by
    // the provider for a reason nothing here would explain.
    if let Some(c) = conversation.as_mut() {
        if let Err(e) = c.append(std::mem::take(&mut answer.added)) {
            eprintln!(
                "vilago: {key} could not record its turn in {}: {e:#}",
                conv.0
            );
        }
    }

    // **Compacted after the turn once it passes 75% of what the model may
    // use** (#540), off the reply path, so the next turn starts with room for
    // its own tool calls. Not after a trim: that turn's summary is already
    // being written.
    if let (Some(w), Some(c), false) = (window, conversation.as_ref(), trimmed) {
        let est = crate::turn_routed::estimate(&prepared.system, c.entries(), "", tools_b);
        if est > crate::turn_routed::usable(w) * crate::turn_routed::COMPACT_AFTER_PERCENT / 100 {
            tokio::spawn(crate::turn_routed::compact_after(
                runtime.clone(),
                c.path().to_path_buf(),
                w,
                key.clone(),
            ));
        }
    }

    match session {
        // A runtime run as a CLI: recorded against the session it went into,
        // and its handle kept for the next turn, as a spawned turn does.
        Some(s) => {
            let into = s.went_into(answer.handle.as_deref());
            record(&prepared, home, key, conv, tail, into.as_deref());
            s.keep(home, answer.handle.take());
        }
        // Nothing to store: this runtime keeps no conversation, so it returns
        // no handle. The conformance suite fails an adapter that returns one
        // anyway, which is why there is no defensive branch here.
        None => record(&prepared, home, key, conv, tail, Some(&stored_as)),
    }
    // **A row on a branch that ended folds into its trunk** (#2256 PR 3,
    // D4): its outcome for the trunk's next turn, and its branch dropped.
    if matches!(
        seat,
        Some(crate::work::branches::Seat::Branch | crate::work::branches::Seat::Fork)
    ) {
        if let Some(row) = phase
            .task()
            .and_then(|t| crate::work::branches::row_of(home, t))
        {
            crate::work::branches::fold(home, &skey, &row, key);
        }
    }
    // **A test's moment just after `record`** (#1296, step 1): where a stop
    // that lands after it is shown to change nothing.
    #[cfg(test)]
    if let Some(after) = after_record()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(home)
        .cloned()
    {
        after();
    }
    Ok(answer.text)
}

/// What one turn's ask needs off the reactor (#682). See
/// [`ask_off_the_reactor`].
pub(crate) struct Asking {
    pub(crate) runtime: std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>,
    /// The harness's file of this conversation and what it holds, for a
    /// runtime the harness keeps it for; `None` and empty for one that keeps
    /// its own.
    pub(crate) conversation: Option<vilago_core::history::History>,
    pub(crate) stored: Vec<vilago_core::history::Entry>,
    pub(crate) prepared: Prepared,
    pub(crate) handle: Option<String>,
    /// The tools offered through `Ask::tools`, for a routed runtime; `None`
    /// for a spawned one, which reaches the same registry over its MCP socket
    /// and is handed `NoTools` here.
    pub(crate) surface: Option<vilago_tools::Surface>,
    pub(crate) seen: Vec<vilago_core::Seen>,
    /// Where a trim is recorded against the room's cursor of what was shown.
    pub(crate) shown_dir: PathBuf,
    pub(crate) slug: String,
    /// **A row's work turn** (#1646): a larger tool budget, and its own words
    /// at the reserve.
    pub(crate) work_turn: bool,
}

/// What came back from [`ask_off_the_reactor`]: the answer, what a trim
/// dropped, the conversation file as the ask left it, and the prepared turn.
pub(crate) struct Asked {
    pub(crate) out: Result<vilago_core::Answer>,
    pub(crate) dropped: Vec<vilago_core::history::Entry>,
    pub(crate) conversation: Option<vilago_core::history::History>,
    pub(crate) prepared: Prepared,
    /// **How many web searches the provider said ran** (#1119), for a
    /// routed turn's log line.
    pub(crate) searched: u32,
}

/// **Whether a routed turn may offer the provider's own web search** (#1119;
/// deploy, 19 Dec): a row's work and a next step, never an answer -- research
/// on the web is work (#828), so a question that needs a lookup becomes
/// a row -- nor any other phase; never a ring note's turn (#1023), whose
/// commands run without network for the same reason; and only where the
/// agent's grant names `web_search`, or it has no list. The adapter offers it
/// only where the provider runs one (`vilago-openai`).
pub(crate) fn may_search_the_web(
    phase: &Phase,
    ring_note: bool,
    grant: &vilago_core::definition::Grant,
) -> bool {
    matches!(phase, Phase::Work { .. } | Phase::NextStep { .. })
        && !ring_note
        && grant.allows(vilago_core::WEB_SEARCH)
}

/// **Ask the runtime, on a blocking thread** (#682): the one step both turn
/// paths run.
///
/// Blocking HTTP or a blocking child process, so off the reactor, and the
/// reason the seam is synchronous.
///
/// **The stored conversation goes into the blocking call** (#301), because a
/// trim is written there, before the retry, and nowhere else: a
/// `spawn_blocking` task is not cancelled by the answer phase's timeout, so a
/// write it made late would land after the next turn's appends. With no
/// conversation -- a spawned runtime keeps its own -- a refusal on length is
/// not retried, because there is nothing of the harness's to trim.
///
/// **The tools close when the harness stops waiting** (#677): `TURN_DEADLINE`
/// is read here, in the turn's own task, because the closure runs on a
/// blocking thread where the task-local is not set, and it bounds a routed
/// surface only. A spawned runtime is handed `NoTools` rather than a stand-in:
/// it reaches the SAME registry over its socket, and a surface it would never
/// call would suggest a second way in. Whatever stops a spawned turn's tool
/// server stays with the caller, which is what a dropped turn drops.
pub(crate) async fn ask_off_the_reactor(a: Asking) -> Result<Asked> {
    let Asking {
        runtime,
        conversation,
        stored,
        prepared,
        handle,
        surface,
        seen,
        shown_dir,
        slug,
        work_turn,
    } = a;
    // What the fit check (#540) needs, taken before the surface moves: the
    // model's window, else the fallback's (#2188).
    let window = crate::turn_routed::window_of(&*runtime);
    let tools_b = surface
        .as_ref()
        .map(|s| crate::turn_routed::tools_bytes(s))
        .unwrap_or(0);
    let until = TURN_DEADLINE.try_with(|d| *d).ok();
    let near = TURN_NEAR.try_with(|n| *n).ok().flatten();
    // **A routed turn is dropped at once when it is stopped** (#1296, step 1):
    // its HTTP read can't be stopped, and nothing of its answer is stored. Said
    // on its token here, where a routed turn is told from a spawned one by
    // its surface, and checked before the call, so one stopped while it was
    // being prepared never starts its completion. Its surface closes on the
    // stop as at its deadline.
    let stop = TURN_STOP.try_with(Clone::clone).ok().flatten();
    if let (Some(s), Some(_)) = (&stop, &surface) {
        s.set_mode(vilago_core::stop::Mode::DropAtOnce);
        if let Some(why) = s.acted_on() {
            return Err(anyhow::Error::new(why));
        }
    }
    // The turn's count lasts as long as its ask, however long it is waited for.
    let running = RUNNING.try_with(Clone::clone).ok().flatten();
    let asked = tokio::task::spawn_blocking(move || {
        let _running = running;
        let bounded = match (&surface, until) {
            (Some(s), Some(d)) => Some(
                vilago_core::runtime::Until::new(s, d)
                    .stopping_on(stop.clone())
                    .telling_from(near),
            ),
            _ => None,
        };
        let tools: &dyn vilago_core::ToolSurface = match (&bounded, &surface) {
            (Some(b), _) => b,
            (None, Some(s)) => s,
            (None, None) => &vilago_core::NoTools,
        };
        let mut conversation = conversation;
        let mut stored = stored;
        // **Nothing asked of a turn already closed** (#1519 B3): past its
        // deadline, or stopped, nobody reads what comes back -- a
        // compaction's summary included, which is a request of its own.
        if tools.remaining() == Some(std::time::Duration::ZERO) {
            return Asked {
                out: Err(anyhow::anyhow!(
                    "this turn closed before it was asked: its time ran out or it was stopped"
                )),
                dropped: Vec::new(),
                conversation,
                prepared,
                searched: 0,
            };
        }
        // **Compacted before the request when it would not fit** (#540): a
        // switch to a model with a smaller window, or a conversation that grew
        // past the after-turn check. This turn waits for the summary; the
        // halving below is still there if the estimate was wrong.
        if let (Some(w), Some(c)) = (window, conversation.as_ref()) {
            let est =
                crate::turn_routed::estimate(&prepared.system, &stored, &prepared.message, tools_b);
            if est > crate::turn_routed::usable(w) {
                let path = c.path().to_path_buf();
                match crate::turn_routed::compact(&runtime, &path, w) {
                    Ok(true) => match vilago_core::history::History::open(path) {
                        Ok((h, _)) => {
                            stored = h.entries().to_vec();
                            conversation = Some(h);
                        }
                        Err(e) => {
                            eprintln!("vilago: could not reopen a compacted conversation: {e:#}")
                        }
                    },
                    Ok(false) => {}
                    Err(e) => eprintln!("vilago: could not compact before the turn: {e:#}"),
                }
            }
        }
        let (out, dropped) = ask_or_trim_once(
            &runtime,
            conversation.as_mut(),
            stored,
            &prepared.system,
            &prepared.message,
            &prepared.send,
            handle.as_deref(),
            tools,
            &seen,
            work_turn,
        );
        if !dropped.is_empty() {
            // Blocks sent before the trim may be among what it dropped (#295),
            // so the cursor's `at` is cleared. Here, in the call, rather than
            // after the `.await`: landing late only makes the next answer turn
            // list every conversation again, while being lost to the timeout
            // would leave the cursor claiming blocks the trim dropped.
            if let Err(e) = vilago_core::shown::store(&shown_dir)
                .update(|f| vilago_core::shown::trimmed(f, &slug, vilago_core::now()))
            {
                eprintln!("vilago: could not record a trim in {slug}: {e:#}");
            }
        }
        Asked {
            out,
            dropped,
            conversation,
            prepared,
            searched: surface.as_ref().map_or(0, vilago_tools::Surface::searches),
        }
    })
    .await?;
    Ok(asked)
}

/// **What a turn is sent, composed the same way whichever runtime answers**
/// (#348). Both transports did each step in the same order, and every memory
/// feature (#295, #297, #299, #301) had to be wired into both.
pub(crate) struct Prepared {
    pub(crate) system: String,
    pub(crate) message: String,
    /// The room's recent history, for a runtime that keeps no conversation of
    /// its own and has nothing stored -- `history_to_send`'s answer.
    pub(crate) send: Vec<vilago_core::Exchange>,
    /// The memories pasted into `message`, recorded with what was shown.
    pasted: Vec<u64>,
    /// What came since this agent last answered here, for a turn that
    /// continues a conversation.
    since: Option<Since>,
    composed_at: u64,
    /// A reply to something said, rather than a prompt the harness wrote --
    /// the only turn whose showing is recorded.
    answering: bool,
}

/// What [`prepare`] composes a turn from, the same for either transport.
///
/// Named fields rather than positional arguments (#682), as `Wiring` is for
/// `tool_wiring`. What differs by transport -- the runtime's continuity, its
/// session handle and what the turn continues -- stays as `prepare`'s own
/// arguments.
pub(crate) struct Compose<'a> {
    pub(crate) home: &'a Path,
    pub(crate) key: &'a InstanceKey,
    pub(crate) conv: &'a ConvId,
    pub(crate) who: &'a Who,
    pub(crate) tail: &'a [vilago_core::Event],
    pub(crate) offer: bool,
    pub(crate) phase: &'a Phase,
    pub(crate) requester: &'a Requester,
    pub(crate) prompt: Option<String>,
    pub(crate) others: &'a [vilago_tools::OtherConv],
    pub(crate) here: Option<&'a vilago_core::crossing::People>,
    /// Nobody present asked for it (`ToolCtx::unattended`), for what its
    /// person's connections give it (#1517).
    pub(crate) unattended: bool,
    /// **Its workspace isn't open to it** (`ToolCtx::cut_down`, #1133;
    /// #1919): what its prompt says.
    pub(crate) cut_down: bool,
    /// **A ring note's turn** (`ToolCtx::reduced`, #1928): what its prompt
    /// says it writes.
    pub(crate) ring_note: bool,
}

/// Compose what a turn is sent.
///
/// `continues` names the conversation this turn continues -- `routed:<session>`
/// for a stored file with something in it, `<cli>:<handle>` for a resumed
/// session -- or is `None` for a fresh one, which is sent the room's recent
/// history rather than what came since it last answered (#295).
pub(crate) fn prepare(
    c: Compose<'_>,
    continuity: vilago_core::Continuity,
    handle: Option<&str>,
    continues: Option<&str>,
) -> Prepared {
    let Compose {
        home,
        key,
        conv,
        who,
        tail,
        offer,
        phase,
        requester,
        prompt,
        others,
        here,
        unattended,
        cut_down,
        ring_note,
    } = c;
    // **Setup's job is handed its link, and nothing of the person's** (#1808;
    // j2 on #1822): its own system prompt, no history, and none of the notes
    // an answer or a work turn gets -- their accounts, their clock, their
    // share folder.
    if let Phase::Connect { search } = phase {
        return Prepared {
            system: crate::prompt::connect_system(*search),
            message: prompt.as_deref().unwrap_or_default().to_string(),
            send: Vec::new(),
            pasted: Vec::new(),
            since: None,
            composed_at: vilago_core::now(),
            answering: false,
        };
    }
    // **The turn as a connection sees it** (#1517), as `proxy::apply` is
    // given it: what the credential note reads.
    let visitor = vilago_tools::visitor_here_in(conv, here, &who.humans, home);
    let reach = crate::proxy::turn_of(&who.humans, key, requester, conv, visitor, unattended);
    let history = history_for(who, tail);
    let send = vilago_core::runtime::history_to_send(continuity, handle, &history).to_vec();
    let answering = matches!(phase, Phase::Answer) && prompt.is_none();
    // **A person's words, as step 3 reads them** (`stops::answering`), never
    // a fired job's (deploy's review of #1324, H1): what the told line of
    // the work running for them is for. See below.
    let their_words =
        crate::stops::answering(phase, prompt.as_deref(), tail, key, requester).is_some();
    let since = match continues {
        Some(c) if answering => since_last_answer(home, key, conv, who, tail, c),
        _ => None,
    };
    let composed_at = vilago_core::now();
    let Composed {
        text: mut message,
        pasted,
    } = turn_message(
        home,
        key,
        who,
        tail,
        offer,
        phase,
        requester,
        prompt,
        since.as_ref(),
        others,
        here,
        &reach,
    );
    // **What it is running for its person now** (#1296, step 5): on an
    // answer to their own message in their one-to-one, so a message that
    // replaces that work can stop it there. Not in groups, which nobody has
    // asked to stop work from. See `prompt::working_note`.
    // Never on a fired job's turn: it has nothing they just wrote, and
    // `task_act`'s stop would refuse it there.
    if their_words && *requester == Requester::Owner && who.humans.is_own_one_to_one(conv, key) {
        let working = crate::stops::working_for(home, key, &key.human);
        if let Some(n) = crate::prompt::working_note(&working, conv, others, &key.human) {
            message.push_str(&format!("\n{n}\n"));
        }
        // **And what waits for their reply here** (#1337): their message
        // hands it back by itself, so this reply leaves its work to it.
        let running: Vec<vilago_core::TaskId> = working.iter().map(|w| w.task.clone()).collect();
        let waiting = crate::work::waiting_for_them(home, key, conv, &running);
        if let Some(n) = crate::prompt::waiting_note(&waiting, &key.human) {
            message.push_str(&format!("\n{n}\n"));
        }
    }
    // **Where the person's share folder is, when this turn has it** (#627):
    // answer and work turns in the agent's one-to-one with its person, from
    // the function that grants it. A spawned CLI's own shell and file tools
    // need the path; the harness's tools need only `share: true`.
    // **And a quiet run's** (#1933): it checks with an answer's tools.
    if matches!(
        phase,
        Phase::Answer | Phase::Work { .. } | Phase::NextStep { .. } | Phase::Quiet
    ) {
        if let Ok(Some(dir)) = crate::turn_spawned::share_for(home, &who.humans, conv, key) {
            let personal = who.humans.is_personal_here(conv, key);
            message.push_str(&format!("\n{}\n", share_note(&dir, personal)));
        }
        // **And where it writes, when its person didn't ask for it** (#1168).
        // **Or that its workspace isn't open, when it's cut down** (#1133).
        if let Some(n) =
            crate::prompt::workspace_note(requester, who.humans.is_envoy(key), cut_down, ring_note)
        {
            message.push_str(&format!("\n{n}\n"));
        }
        // **And, on its person's own, to look before saying it can't**
        // (#1938), where its workspace is open.
        // **And, where others read, not to post what it finds** (#1938's
        // wall), from the share folder's own verdict.
        if let Some(n) = crate::prompt::look_first_note(
            requester,
            who.humans.is_envoy(key),
            ring_note,
            visitor,
            crate::turn_spawned::private_here(&who.humans, conv, key),
        ) {
            message.push_str(&format!("\n{n}\n"));
        }
        // **And the connections it may use, by their ids** (#1748): an
        // agent that guessed a service's name was refused for a connection
        // by hand, whose id isn't it.
        if let Some(n) = crate::proxy::connections_note(home, key, &reach) {
            message.push_str(&format!("\n{n}\n"));
        }
    }
    // **Which accounts the person has linked** (#985), in their own
    // one-to-one only: a group's session is resumed by turns other people
    // start there, and the addresses are the person's (PR B's review).
    // Not an envoy's (#971 PR 3a): nothing of its person's.
    if who.humans.is_own_one_to_one(conv, key) && !who.humans.is_envoy(key) {
        if let Some(n) = crate::prompt::accounts_note(home, key, requester) {
            message.push_str(&format!("\n{n}\n"));
        }
        // **How soon mail is read** (#1933, step 4): what a job woken by
        // mail can promise.
        if let Some(n) = crate::prompt::mail_wake_note(home, key, requester) {
            message.push_str(&format!("\n{n}\n"));
        }
        // **And the groups it watches for them** (#2072): a Claude Code turn
        // isn't handed `watch_group`'s words until it asks for the tool, and
        // "what did I miss in Family?" doesn't name it.
        if let Some(n) = crate::prompt::watches_note(home, key, requester, &who.human) {
            message.push_str(&format!("\n{n}\n"));
        }
    }
    // **What time it is for the person, and in which zone** (#1279 H14), on
    // the turns that may give or read a time for them: the reply, a row's
    // work, a next step, and the rows after a reply or a call, where a row
    // for them has its `due` in their zone. How much of theirs it says
    // depends on the chat (#1298's review), as for the accounts note above:
    // their zone by name in their own one-to-one only; elsewhere their time
    // and offset; where a visitor is, UTC's time and nothing of theirs.
    // In the message, not the system prompt: it changes every turn, and the
    // system prompt is what a held process and a provider's cache key on.
    // Not an envoy's (#971 PR 3a): nothing of its person's.
    if matches!(
        phase,
        Phase::Answer | Phase::Work { .. } | Phase::NextStep { .. } | Phase::Rows | Phase::Quiet
    ) && !who.humans.is_envoy(key)
    {
        use crate::prompt::ClockFor;
        let at = if vilago_tools::visitor_here_in(conv, here, &who.humans, home) {
            ClockFor::Visitor
        } else if who.humans.is_own_one_to_one(conv, key) {
            ClockFor::Own {
                ask: matches!(phase, Phase::Answer),
            }
        } else {
            ClockFor::Shared
        };
        let zone = vilago_core::Zones::open(home).of(&key.human);
        let now = chrono::DateTime::from_timestamp(composed_at as i64, 0).unwrap_or_default();
        message.push_str(&format!(
            "\n{}\n",
            crate::prompt::clock_note(&who.human, zone, now, at)
        ));
    }
    // **The soul on answer and work turns only** (#660): it says how the
    // agent answers and works. Triage, the call's note, the rows after it and
    // a quiet conversation's capture are the harness's own calls: triage is
    // 52% of turn time (`evals/triage/README.md`), and what the soul does to
    // any of them was not measured. Each phase has its own session, so each
    // always gets the same prompt and a held process is not restarted over
    // this.
    // **And a quiet run's** (#1933): the line it may say is the agent's own.
    let system = match phase {
        Phase::Answer | Phase::Work { .. } | Phase::NextStep { .. } | Phase::Quiet => {
            system_prompt(who)
        }
        Phase::Triage { .. }
        | Phase::Note
        | Phase::Capture
        | Phase::Rows
        | Phase::Check
        | Phase::Connect { .. } => system_prompt(&Who {
            soul: vilago_core::soul::Soul::None,
            ..who.clone()
        }),
    };
    Prepared {
        system,
        message,
        send,
        pasted,
        since,
        composed_at,
        answering,
    }
}

/// **After the answer, and only after it**: what this turn was shown, against
/// the conversation it went into (#295). `into` is `None` when that is not
/// known -- a spawned session that neither came back with a handle nor was
/// resumed.
pub(crate) fn record(
    p: &Prepared,
    home: &Path,
    key: &InstanceKey,
    conv: &ConvId,
    tail: &[vilago_core::Event],
    into: Option<&str>,
) {
    if let (true, Some(c)) = (p.answering, into) {
        record_shown(
            home,
            key,
            conv,
            tail,
            p.composed_at,
            c,
            &p.pasted,
            p.since.is_none(),
        );
    }
}

/// **A runtime per (agent, phase), registered for a home, in place of the
/// configured provider** (#348) -- how a test runs a turn, a walk or a work
/// turn offline. `take_turn` asks here first, and only in a test build.
#[cfg(test)]
pub(crate) mod scripted {
    use super::*;

    /// Chooses the runtime for one turn.
    pub(crate) type Chooser = std::sync::Arc<
        dyn Fn(&InstanceKey, &Phase) -> std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
            + Send
            + Sync,
    >;

    static FOR: std::sync::Mutex<std::collections::BTreeMap<PathBuf, Chooser>> =
        std::sync::Mutex::new(std::collections::BTreeMap::new());

    /// Registered until this drops.
    pub(crate) struct Registered(PathBuf);

    impl Drop for Registered {
        fn drop(&mut self) {
            FOR.lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.0);
        }
    }

    pub(crate) fn register(home: &Path, chooser: Chooser) -> Registered {
        FOR.lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(home.to_path_buf(), chooser);
        Registered(home.to_path_buf())
    }

    pub(crate) fn for_turn(
        home: &Path,
        key: &InstanceKey,
        phase: &Phase,
    ) -> Option<std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>> {
        let chooser = FOR
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(home)
            .cloned()?;
        Some(chooser(key, phase))
    }
}

/// Resolve one of a provider's own relative paths against that provider's base.
///
/// **A free function because there are now two callers and only one `Chosen`.**
/// The model listing has to seed from the same credential the turn does (#85)
/// and reaches a provider without building a `Chosen` for it; a second copy of
/// "absolute wins, otherwise join" is exactly the shape that gets fixed in one
/// place and left wrong in the other.
pub(crate) fn under_base(base: &Path, p: Option<PathBuf>) -> Option<PathBuf> {
    p.map(|p| if p.is_absolute() { p } else { base.join(p) })
}

/// Every toolchain root a turn is granted: the operator's, then the tools
/// humans asked for.
///
/// **One function because there were two copies of the read**, and the second
/// carried a comment about the first: *"A spawned agent's Bash and a routed
/// agent's `run` must be able to build the same things, or 'can this room
/// compile Rust' depends on which provider answered."* Two expressions saying
/// that is how it stops being true. A third reader -- the installed tools --
/// is what made consolidating it necessary rather than tidy.
///
/// **Read per turn, not captured at boot.** Adding a toolchain is then an edit
/// rather than a restart, and a tool installed a moment ago is granted on the
/// next spawn rather than the next reboot. A config that has gone bad falls
/// back to the operator's list being empty, which costs the toolchains and
/// never the turn.
///
/// The installed ones are resolved through mise HERE, every time, which is why
/// `installs.jsonl` holds names. An upgrade moves the path and this follows it;
/// a recorded path would not, and that is the failure a `gh` root in
/// `config.toml` was one prune away from causing.
pub(crate) fn toolchains_for(home: &Path) -> Vec<PathBuf> {
    toolchains_from(home, crate::providers::load_config(home).ok().as_ref())
}

/// The same, from a config already parsed -- the turn's (#363).
pub(crate) fn toolchains_from(home: &Path, cfg: Option<&config::Config>) -> Vec<PathBuf> {
    let configured = cfg.map(|c| c.toolchains.clone()).unwrap_or_default();
    // The store root is the home itself, as it is for tasks and provisioning.
    let asked_for = vilago_core::Installs::open(home)
        .and_then(|i| i.tools())
        .unwrap_or_default();
    let mut roots = merge_toolchains(configured, &asked_for, mise::tool_roots);
    // **The shared Rust, read-only** (#869): the toolchain and cargo's proxies.
    // mise resolves rust to `<cargo home>/bin` only, and the proxies run
    // toolchains from the rustup home, which no root above covers.
    if let Some(r) = shared_rust_from(&asked_for) {
        for root in [r.rustup, r.cargo_bin] {
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    // The calendar's reader (#446): khal is agent-run, so its tree goes on a
    // turn's PATH and is granted read-only the same way an asked-for tool is.
    // Present only once the capability is set up, and deduped against what
    // mise already resolved. mxr is not: the harness runs it for mail.
    for root in crate::captools::capability_roots(home) {
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
}

/// **The Rust every agent shares** (#869, Yuki 2026-10-06: the toolchain is
/// shared read-only by every agent), when somebody asked for rust: mise's
/// rustup and cargo homes and the toolchain installed there. `None` when rust
/// was never asked for, so an install does not hand agents the harness user's
/// own toolchain unasked.
pub(crate) fn shared_rust(home: &Path) -> Option<vilago_core::mise::RustHomes> {
    let asked_for = vilago_core::Installs::open(home)
        .and_then(|i| i.tools())
        .unwrap_or_default();
    shared_rust_from(&asked_for)
}

fn shared_rust_from(asked_for: &[String]) -> Option<vilago_core::mise::RustHomes> {
    asked_for
        .iter()
        .any(|t| t == "rust" || t.ends_with(":rust"))
        .then(vilago_core::mise::rust_homes)
        .flatten()
}

/// **Tools this install recorded and lost, installed again** (#869), at the
/// version recorded; what happened to each, said on the log and returned.
///
/// A container replacement lost every tool whose files lived in the container
/// layer -- MEASURED on home 2026-10-06, rust, whose `installs/rust/1.99.0`
/// was a link into `/home/vilago/.cargo`. installs.jsonl still lists it, and
/// nothing put it back: a turn's grant just went without it. Run at boot, off
/// the event loop. A tool whose reinstall fails stays missing, as before:
/// `run` tells an agent the command is not installed and to ask with
/// `install_tool`, and `config check` says "NOT INSTALLED".
pub(crate) fn reinstall_lost_tools(home: &Path, mise: &Path) -> Vec<String> {
    // **At the version the nightly update moved it to** (#808), when it did:
    // `tool-updates.jsonl` laid over `installs.jsonl`, later wins.
    let recorded = match vilago_core::Installs::open(home).and_then(|i| i.installed_versions_at()) {
        Ok(r) => {
            let updates = vilago_core::toolupdates::ToolUpdates::open(home)
                .and_then(|u| u.read_all())
                .unwrap_or_default();
            vilago_core::toolupdates::current_versions(&r, &updates)
        }
        Err(e) => {
            eprintln!("vilago: could not read what is installed, so nothing was checked: {e:#}");
            return Vec::new();
        }
    };
    let mut said = Vec::new();
    for (tool, version) in recorded {
        if !mise::bin_paths(mise, &tool, &version).is_empty() {
            continue;
        }
        println!("vilago: {tool}@{version} was installed here and its files are gone; installing it again");
        let line = match mise::install(mise, &tool, &version) {
            Ok(()) => format!("{tool}@{version} is installed again"),
            // The reason last: it can end in mise's quoted lines.
            Err(e) => format!(
                "{tool}@{version} could not be installed again (an agent that runs it is told \
                 it is not installed, and can ask for it): {e:#}"
            ),
        };
        println!("vilago: {line}");
        said.push(line);
    }
    said
}

/// The operator's roots, then the resolvable installed ones, without repeats.
///
/// **Split from `toolchains_for` so the merge can be tested without mise.**
/// Resolution shells out; the rules here -- the operator comes first, a tool
/// that will not resolve is skipped rather than fatal, and a root already
/// listed is not repeated -- are decisions, and they are the part that can be
/// wrong.
pub(crate) fn merge_toolchains(
    configured: Vec<PathBuf>,
    asked_for: &[String],
    resolve: impl Fn(&str) -> Vec<PathBuf>,
) -> Vec<PathBuf> {
    let mut out = configured;
    for tool in asked_for {
        // **A tool whose install was pruned resolves to nothing, and that is
        // not fatal.** `grant_toolchains` is existence-guarded for the same
        // reason: one missing tool must not cost a turn the rest of its
        // grants, and an unguarded Landlock rule on a missing path kills the
        // spawn outright.
        // **The operator's entry wins by being first**, which matters because
        // `toolchain_path` builds PATH in this order. Someone who pinned a
        // specific Go in `config.toml` keeps it even after an agent asks for
        // go. A tool can have more than one root -- `mise bin-paths` answers
        // with every directory holding its binaries.
        for root in resolve(tool) {
            if !out.contains(&root) {
                out.push(root);
            }
        }
    }
    out
}

/// **Before a person's last choice is first set, each of their agents with
/// nothing recorded is recorded where it runs now** (#2123; j2's review of
/// #2129). With no last choice, such an agent runs on the install's one
/// provider, or, on an install with none, on the first AI its person added
/// (`Choices::first_link_when_stranded`); setting `last` would take it along,
/// and [`remember_provider`] only keeps agents on a last choice that was
/// there. Called by whatever is about to [`remember_provider`] for a person's
/// own choice: making an agent, or switching one. An agent that can't be
/// resolved, or that the config pins, is left as it is.
pub(crate) fn keep_agents_where_they_run(home: &Path, st: &mut State, key: &InstanceKey) {
    if st.providers.last.contains_key(&key.human.0) {
        return;
    }
    let Ok(cfg) = crate::providers::load_config(home) else {
        return;
    };
    let unrecorded: Vec<InstanceKey> = st
        .registry
        .instances_of(&key.human)
        .into_iter()
        .map(|i| i.key())
        .filter(|k| {
            k != key && !st.providers.agents.contains_key(&k.to_string()) && cfg.pinned(k).is_none()
        })
        .collect();
    for k in unrecorded {
        if let Ok(c) = provider_for(home, &cfg, st, &k) {
            st.providers.agents.insert(
                k.to_string(),
                Assignment {
                    provider: c.name,
                    model: None,
                },
            );
        }
    }
}

/// Record what an agent runs on, and remember it as this person's latest choice.
///
/// Only rewrites `last` when it actually differs, so reading state.json shows
/// when a person changed their mind rather than when a turn happened.
pub(crate) fn remember_provider(st: &mut State, key: &InstanceKey, a: Assignment) -> bool {
    // **An existing agent keeps what it runs on** (#996 review): one with
    // nothing recorded runs on this person's last choice (`provider_for`), so
    // before that moves, each such agent is recorded on it.
    if let Some(was) = st
        .providers
        .last
        .get(&key.human.0)
        .filter(|was| **was != a)
        .cloned()
    {
        let others: Vec<String> = st
            .registry
            .instances_of(&key.human)
            .into_iter()
            .map(|i| i.key().to_string())
            .filter(|k| *k != key.to_string())
            .collect();
        for k in others {
            st.providers.agents.entry(k).or_insert_with(|| was.clone());
        }
    }
    st.providers.agents.insert(key.to_string(), a.clone());
    let changed = st.providers.last.get(&key.human.0) != Some(&a);
    if changed {
        st.providers.last.insert(key.human.0.clone(), a);
    }
    changed
}

/// **A turn that can run a program is counted while it runs** (#1110 LLD
/// §4.2, the only-turn rule): a browser of the agent's holding a website
/// login under another turn's key ends as it starts, and none takes one
/// while it runs. Spawned and routed alike: a routed turn's `run` reaches
/// the same daemons.
pub(crate) fn running_turn(t: &Turn<'_>) -> Option<vilago_browser::host::RunningTurn> {
    t.phase.can_run_programs().then(|| {
        let instance = t.key.to_string();
        let key = vilago_browser::host::turn_key(&instance, &t.turn.0);
        vilago_browser::host::turn_running(t.home, &instance, &key)
    })
}

/// Run one turn on whichever runtime is configured -- **unless its provider
/// entry is held** (#957 PR 2): a usage or rate limit holds the entry until
/// its reset, and nothing is asked of it meanwhile. Checked first, before
/// the scripted runtime too, so a test's home with a `config.toml` holds as
/// a real one does. A turn's outcome is recorded on its entry: a limit that
/// starts a hold is returned as the hold, so the room hears one thing.
pub(crate) async fn take_turn(t: Turn<'_>) -> Result<String> {
    let home = t.home;
    let entry = crate::holds::entry_for(home, t.key, &t.phase);
    if let Some(e) = &entry {
        if let Some(held) = crate::holds::held_now(home, e, vilago_core::now()) {
            println!("vilago: {} not asked: {held}", t.key);
            return Err(anyhow::Error::new(held));
        }
    }
    let running = running_turn(&t).map(std::sync::Arc::new);
    // **Only-you agents** (#1110; Yuki, 2026-10-21): a turn that can run a
    // program, asked by anyone but its person, keeps this agent from
    // website logins until the harness restarts.
    if t.phase.can_run_programs() && t.requester != Requester::Owner {
        crate::site_login::worked_for_another(home, &t.key.to_string());
    }
    // **What the plan said this turn** (#2256 D9), from an answer's CLI and a
    // work turn's alike, and from a failed one's: near a limit is recorded on
    // the entry before the outcome is.
    let seen: crate::holds::Seen = Default::default();
    let out = RATE_SEEN
        .scope(
            entry.is_some().then(|| seen.clone()),
            RUNNING.scope(running, ask_the_provider(t)),
        )
        .await;
    let Some(e) = &entry else {
        return out;
    };
    let rates = std::mem::take(&mut *seen.lock().unwrap_or_else(|p| p.into_inner()));
    crate::holds::note_rates(home, e, &rates, vilago_core::now());
    let turned = match &out {
        Ok(_) => Ok(()),
        Err(err) => match err.downcast_ref::<vilago_core::Refused>() {
            Some(r) => Err(r),
            None => return out,
        },
    };
    match crate::holds::record(home, e, turned, vilago_core::now()) {
        Some(held) => Err(anyhow::Error::new(held)),
        None => out,
    }
}

/// **Whether a Codex agent declines this turn, and what it says** (#1250;
/// Yuki, 2026-10-25). Codex reads its login from `auth.json` in its own folder
/// and keeps its shell, so any turn of it can print the login. It runs only
/// its person's own turns: not one somebody else asked for, or nobody did
/// (`ToolCtx::for_another`'s rule), and none in a group with a visitor, its
/// person's included, since the visitor's words are in that turn. A ring
/// note of its person's is theirs, and runs.
///
/// **Nobody's turn in its one-to-one with its person is theirs** (deploy's
/// review of #1259): only they and the agent write there, so whatever
/// started it did too -- a review comment on a file it sent them, most
/// often, which comes as nobody's because the app names the commenter. For
/// this decision only: its tools still serve it as nobody's.
fn codex_declines(t: &Turn<'_>) -> Option<crate::credentials::CodexDeclines> {
    use crate::credentials::CodexDeclines;
    let person = t.room.humans.party_name(&vilago_core::Party::Human {
        human: t.key.human.clone(),
    });
    if vilago_tools::visitor_here_in(t.conv, t.room.here.as_ref(), &t.room.humans, t.home) {
        return Some(CodexDeclines(format!(
            "I don't answer in a group with a visitor: I run on Codex, which can't keep \
             {person}'s login safe there."
        )));
    }
    match t.requester {
        Requester::Owner => None,
        Requester::System if t.room.humans.is_own_one_to_one(t.conv, t.key) => None,
        Requester::System => Some(CodexDeclines(format!(
            "I only take turns {person} asks for: I run on Codex, which can't keep {person}'s \
             login safe in one nobody asked for."
        ))),
        Requester::Other { .. } => Some(CodexDeclines(format!(
            "I only answer {person}: I run on Codex, which can't keep {person}'s login safe \
             in a turn somebody else asks for."
        ))),
    }
}

/// Run one turn on whichever runtime is configured.
///
/// The split is not cosmetic: a routed turn must NOT do the spawned
/// preparation. There is no process, so no workspace, no MCP socket and no
/// confinement — and, concretely, someone running only OpenRouter must not be
/// required to have the Claude Code CLI installed for `which` to find.
async fn ask_the_provider(t: Turn<'_>) -> Result<String> {
    // **Nothing to run on stops the turn before any model** (#2123): an
    // install set up with no AI, whose person hasn't chosen one in Setup yet.
    // Asked first, before a test's runtime too, so a test can see that no
    // model is asked. A config that doesn't load, or a home with none (a
    // test's), has nothing to say here: the reading below reports it.
    if let Ok(cfg) = crate::providers::load_config(t.home) {
        if matches!(
            crate::providers::nothing_to_run_on(t.home, &cfg, &t.key.human),
            Ok(true)
        ) {
            return Err(crate::providers::NothingToRunOn { key: t.key.clone() }.into());
        }
    }
    // **A test's runtime, when one is registered for this home** (#348), in
    // place of the configured provider -- how a walk runs offline. Compiled
    // into test builds only.
    #[cfg(test)]
    if let Some(runtime) = scripted::for_turn(t.home, t.key, &t.phase) {
        return take_turn_on(t, None, runtime, None).await;
    }
    // Read per turn, so moving an agent to another provider is an edit rather
    // than a restart. Validated here as well as at boot, because an edit
    // between the two is exactly when it is wrong.
    let cfg = crate::providers::load_config(t.home)?;
    let st_now = crate::state::current(t.home)?;
    let chosen = provider_for(t.home, &cfg, &st_now, t.key)?;
    // **An envoy never runs where it can't be held to a list of tools**
    // (#971 PR 3a, #1687): refused at its making and at a switch, and here
    // for anything that got past both.
    if st_now.registry.is_envoy(t.key) && crate::cli_kind::takes_no_tool_list(&chosen.provider) {
        anyhow::bail!(
            "{} is an envoy. {}",
            t.key,
            vilago_tools::envoy_refusal(&chosen.name)
        );
    }
    // Kept for the refusal's log line below; `t` is moved into the turn.
    let who = t.key;
    // **`base` is deliberately not unpacked into a local here.** It was, and it
    // went straight into `refuse_an_effort_the_model_does_not_have`, which
    // reads `efforts.json` -- install state that lives at `$VILAGO_HOME` and
    // has nothing to do with a provider. It compiled, because both are
    // `&Path`, and it failed silently: a missing `efforts.json` is `Ok(None)`
    // and the check simply stops running. It would have stopped running for
    // exactly the people this change is for.
    //
    // Reaching the base only through `chosen` is what makes that unavailable
    // rather than remembered. A turn has two roots -- the harness's and the
    // provider's -- and they are not interchangeable.
    let name = chosen.name.clone();
    let provider = chosen.provider.clone();
    // Read here rather than in the adapter: a key that cannot be read is a
    // configuration error with a path in it, not an authentication failure that
    // says nothing about why.
    let api_key = chosen.api_key()?;
    // **The rows step on `[rows]`'s model, when it applies** (#544): the
    // install's provider and key, and no effort -- the agent's level is a
    // property of its own model, not of this one.
    if let Some(r) = crate::providers::rows_model_for(&cfg, &t.phase, &chosen, t.home)? {
        let runtime = routed_runtime(
            t.home, None, r.provider, r.base_url, r.api_key, r.model, None, r.context,
        )?;
        return take_turn_on(t, Some(&cfg), std::sync::Arc::new(runtime), None).await;
    }
    // **A Codex agent answers only its person** (#1250; Yuki, 2026-10-25):
    // decided before its login is kept current or copied, and before Codex
    // starts. A triage passes, so it isn't handed every message of somebody
    // else's only to decline it aloud.
    if crate::cli_kind::Cli::of(&provider).is_some_and(|(c, _)| c.login_readable_by_agent()) {
        if let Some(no) = codex_declines(&t) {
            println!("vilago: {who} not run on codex: {no}");
            return match t.phase {
                Phase::Triage { .. } => Ok(PASS_TOKEN.to_string()),
                _ => Err(anyhow::Error::new(no)),
            };
        }
    }
    // `t.home`, because efforts are the INSTALL's cache and not a provider's.
    refuse_an_effort_the_model_does_not_have(
        t.home,
        chosen.paid_by.as_ref(),
        &name,
        &provider,
        t.room.who.effort.as_ref(),
    )?;
    // **Whether the provider accepted the credential** (#819): taken here,
    // the one place that has both the provider and the result. Not for the
    // scripted runtime or the `[rows]` step above -- neither ran on `chosen`
    // -- nor for an early return before the provider was asked.
    let began = vilago_core::now();
    let home = t.home;
    let out = match provider.clone() {
        config::Provider::ClaudeCode {
            model,
            bin,
            credentials,
            oauth_token_file,
        } => {
            take_turn_with(
                t,
                Some(&cfg),
                On::Spawned(Spawn {
                    cli: Cli::Claude,
                    model,
                    window: None,
                    bin,
                    credentials: chosen.under_base(credentials),
                    oauth_token_file: chosen.under_base(oauth_token_file),
                }),
            )
            .await
        }
        config::Provider::Codex {
            model,
            bin,
            credentials,
        } => {
            take_turn_with(
                t,
                Some(&cfg),
                On::Spawned(Spawn {
                    cli: Cli::Codex,
                    // Before `model` is moved (#2187).
                    window: crate::codex::window(
                        home,
                        chosen.paid_by.as_ref(),
                        &name,
                        model.as_deref(),
                    ),
                    model,
                    bin,
                    credentials: chosen.under_base(credentials),
                    oauth_token_file: None,
                }),
            )
            .await
        }
        config::Provider::OpenaiCompatible {
            base_url,
            model,
            context,
            ..
        } => {
            // An OpenAI-compatible HTTP API: the harness runs the tool loop.
            let runtime = routed_runtime(
                t.home,
                chosen.paid_by.as_ref(),
                name.to_string(),
                base_url,
                api_key,
                model,
                t.room.who.effort.clone(),
                context,
            )?;
            take_turn_with(t, Some(&cfg), On::Given(std::sync::Arc::new(runtime), None)).await
        }
    };
    if let Some(outcome) = crate::health::Outcome::of(&out) {
        crate::health::record(
            home,
            crate::health::Whose::of(chosen.paid_by.as_ref()),
            &name,
            began,
            vilago_core::now(),
            &outcome,
        );
    }
    // **Every refusal, as the provider said it** (#957), so the first real
    // limit in production can be checked against its fixture.
    if let Err(e) = &out {
        if let Some(r) = e.downcast_ref::<vilago_core::Refused>() {
            eprintln!(
                "vilago: {who} refused by {} ({:?}, until {:?}): {}",
                r.service.name(),
                r.kind,
                r.until,
                r.raw.chars().take(600).collect::<String>()
            );
        }
    }
    out
}

#[cfg(test)]
mod what_a_turn_is_granted {
    use super::*;

    /// **A row's work and a next step may search the web, and nothing else
    /// may** (#1119; deploy, 19 Dec): not an answer, triage, a check, a
    /// note, a capture, the rows step, Setup's job or a quiet run; never a
    /// ring note's turn; and only where the grant names `web_search`, or has
    /// no list.
    #[test]
    fn a_work_turn_and_a_next_step_may_search_the_web_and_nothing_else() {
        use vilago_core::definition::Grant;
        let work = Phase::Work {
            task: vilago_core::TaskId("t1".into()),
            handed_on: false,
            hops: 0,
            about: None,
        };
        let next = Phase::NextStep {
            follows: vec![vilago_core::TaskId("t1".into())],
        };
        let all = Grant::Everything;
        for (name, p) in [("work", &work), ("a next step", &next)] {
            assert!(may_search_the_web(p, false, &all), "{name}");
            assert!(!may_search_the_web(p, true, &all), "a ring note's {name}");
        }
        for (name, p) in [
            ("answer", Phase::Answer),
            (
                "triage",
                Phase::Triage {
                    alone: true,
                    opening: true,
                    answered: None,
                },
            ),
            ("check", Phase::Check),
            ("note", Phase::Note),
            ("capture", Phase::Capture),
            ("rows", Phase::Rows),
            ("connect", Phase::Connect { search: true }),
            ("quiet", Phase::Quiet),
        ] {
            assert!(!may_search_the_web(&p, false, &all), "{name}");
        }
        let named = Grant::Only(vec!["task_act".into(), "web_search".into()]);
        assert!(may_search_the_web(&work, false, &named));
        let unnamed = Grant::Only(vec!["task_act".into()]);
        assert!(!may_search_the_web(&work, false, &unnamed));
        assert!(!may_search_the_web(&work, false, &Grant::Unreadable));
    }

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    /// **The operator's list comes first**, because `toolchain_path` builds
    /// PATH in this order: someone who pinned a specific Go keeps it after an
    /// agent asks for go.
    #[test]
    fn the_configured_roots_come_before_the_asked_for_ones() {
        let got = merge_toolchains(vec![p("/opt/mine")], &["go".into()], |t| {
            (t == "go")
                .then(|| p("/mise/go/1.27.1"))
                .into_iter()
                .collect()
        });
        assert_eq!(got, vec![p("/opt/mine"), p("/mise/go/1.27.1")]);
    }

    /// **A tool whose install was pruned costs its own grant and nothing
    /// else.** An unguarded Landlock rule on a missing path kills the spawn,
    /// so the alternative to skipping is every turn dying over one tool.
    #[test]
    fn a_tool_that_will_not_resolve_is_skipped_not_fatal() {
        let got = merge_toolchains(vec![p("/opt/mine")], &["gone".into(), "go".into()], |t| {
            (t == "go")
                .then(|| p("/mise/go/1.27.1"))
                .into_iter()
                .collect()
        });
        assert_eq!(
            got,
            vec![p("/opt/mine"), p("/mise/go/1.27.1")],
            "the resolvable one must survive its neighbour"
        );
    }

    /// The same root twice is one grant. It arrives twice whenever the
    /// operator already listed what somebody then asked for.
    #[test]
    fn a_root_already_configured_is_not_granted_twice() {
        let got = merge_toolchains(vec![p("/mise/go/1.27.1")], &["go".into()], |_| {
            vec![p("/mise/go/1.27.1")]
        });
        assert_eq!(got, vec![p("/mise/go/1.27.1")]);
    }

    #[test]
    fn two_tools_resolving_to_one_root_are_granted_once() {
        let got = merge_toolchains(vec![], &["go".into(), "gofmt".into()], |_| {
            vec![p("/mise/go/1.27.1")]
        });
        assert_eq!(got, vec![p("/mise/go/1.27.1")]);
    }

    /// No store and no config is no grants, not a panic.
    #[test]
    fn nothing_asked_for_and_nothing_configured_is_empty() {
        let got = merge_toolchains(vec![], &[], |_| vec![p("/never")]);
        assert!(got.is_empty());
    }
}

/// **Which stored conversation each phase continues.** Owner's ruling,
/// 2026-09-17: two, not three.
#[cfg(test)]
mod sessions_per_phase {
    use super::*;

    fn key(phase: Phase) -> String {
        session_key(
            &ConvId("room1".into()),
            &InstanceKey::new("yuki", "j1"),
            &phase,
        )
    }

    /// **An envoy's session key is marked** (#971 PR 3c): its sessions are
    /// kept in each chat's own config, so one stored before 3c under the
    /// plain key, with its transcript in the shared `config/`, is never looked
    /// up there. Its tools only grew, so nothing else would start it afresh.
    #[test]
    fn an_envoys_session_key_is_marked() {
        let (conv, k) = (ConvId("room1".into()), InstanceKey::new("yuki", "j1"));
        for phase in [Phase::Answer, triage()] {
            let plain = session_key(&conv, &k, &phase);
            assert_eq!(session_key_for(&conv, &k, &phase, false), plain);
            assert_ne!(session_key_for(&conv, &k, &phase, true), plain);
        }
    }

    fn triage() -> Phase {
        Phase::Triage {
            alone: false,
            opening: false,
            answered: None,
        }
    }

    fn work(task: &str) -> Phase {
        Phase::Work {
            task: vilago_core::TaskId(task.into()),
            handed_on: false,
            hops: 0,
            about: None,
        }
    }

    fn next_step() -> Phase {
        Phase::NextStep {
            follows: vec![vilago_core::TaskId("t1".into())],
        }
    }

    /// **A check costs what triage does** (#884 PR 2): `room_tasks` to see
    /// the board, no shell, no history, and triage's ceiling.
    #[test]
    fn a_check_costs_what_triage_does() {
        assert_eq!(Phase::Check.registry().names(), vec!["room_tasks"]);
        assert_eq!(Phase::Check.native_tools(), Some(""));
        assert_eq!(Phase::Check.history_name(), None);
        assert_eq!(Phase::Check.ceiling(), triage().ceiling());
        assert!(Phase::Check.follows().is_empty());
    }

    /// **A next step has a work turn's tools and ceiling** (#884 PR 2), and
    /// is on no row.
    #[test]
    fn a_next_step_has_a_work_turns_tools() {
        assert_eq!(
            next_step().registry().names(),
            work("t9").registry().names()
        );
        assert_eq!(next_step().native_tools(), work("t9").native_tools());
        assert_eq!(next_step().ceiling(), work("t9").ceiling());
        assert_eq!(next_step().task(), None);
        assert_eq!(next_step().follows(), &[vilago_core::TaskId("t1".into())]);
        assert!(work("t9").follows().is_empty());
    }

    /// **"No tools" has to mean both surfaces** (#227).
    ///
    /// `Self::Note => Registry::standard().only(&[])` makes the MCP list
    /// empty, and the comment above it claimed that made the prompt's "you
    /// have no tools" true on every provider. It did not: a spawned CLI's
    /// `Bash`, `Read`, `Write` and `Edit` are not MCP tools and no registry
    /// reaches them. ADR 0008 says "No tools, and no rows".
    #[test]
    fn a_phase_with_no_tools_has_none_on_either_surface() {
        assert_eq!(
            Phase::Note.registry().tools().len(),
            0,
            "the MCP surface was already empty"
        );
        assert_eq!(
            Phase::Note.native_tools(),
            Some(""),
            "and now the built-in one is too"
        );
    }

    /// **Narrowing the built-in set does not narrow the MCP set.**
    ///
    /// MEASURED 2026-09-22 on claude 2.1.278, from the `system`/`init` line's
    /// own tool list under `--permission-mode bypassPermissions`: with an MCP
    /// server attached, no flag gives 26 built-in tools and 1 MCP tool;
    /// `--tools ""` gives 0 built-in and the same 1 MCP tool. So a triage turn
    /// keeps exactly the one it is meant to have: `room_tasks`, to see what is
    /// already on the board. It assigns nothing since #278.
    #[test]
    fn triage_keeps_its_own_tools_and_loses_the_shell() {
        assert_eq!(triage().registry().names(), vec!["room_tasks"]);
        assert_eq!(triage().native_tools(), Some(""));
    }

    /// **`read_skill` is offered where an agent does the work a skill is
    /// for**: answering and working, and not the one-job phases.
    #[test]
    fn answering_and_working_can_read_a_skill() {
        assert!(Phase::Answer.registry().names().contains(&"read_skill"));
        assert!(work("t1").registry().names().contains(&"read_skill"));
        for (name, p) in [
            ("triage", triage()),
            ("note", Phase::Note),
            ("capture", Phase::Capture),
            ("rows", Phase::Rows),
            ("connect", Phase::Connect { search: false }),
            ("connect search", Phase::Connect { search: true }),
        ] {
            assert!(!p.registry().names().contains(&"read_skill"), "{name}");
        }
    }

    /// **Answering and working take work on with `take_on`; only working
    /// assigns it to others** (#505). The one-job phases get neither.
    #[test]
    fn answering_takes_its_own_work_on_and_assigns_nothing() {
        let answer = Phase::Answer.registry().names();
        assert!(answer.contains(&"take_on"), "{answer:?}");
        assert!(!answer.contains(&"assign_task"), "{answer:?}");
        let working = work("t1").registry().names();
        assert!(working.contains(&"take_on") && working.contains(&"assign_task"));
        for (name, p) in [
            ("triage", triage()),
            ("note", Phase::Note),
            ("capture", Phase::Capture),
            ("rows", Phase::Rows),
            ("connect", Phase::Connect { search: false }),
            ("connect search", Phase::Connect { search: true }),
        ] {
            assert!(!p.registry().names().contains(&"take_on"), "{name}");
        }
    }

    /// **And the phases that legitimately run things are left alone.** A work
    /// turn's job is to do the work; an answer turn reads a file to answer
    /// about it. Narrowing either is a product decision with no measurement
    /// behind it, and #227 has one only for triage, notes and rows.
    #[test]
    fn answering_and_working_keep_their_built_in_tools() {
        assert_eq!(Phase::Answer.native_tools(), None);
        assert_eq!(work("t1").native_tools(), None);
        assert_eq!(Phase::Rows.native_tools(), Some(""));
    }

    /// **Working keeps its own session, and this test used to assert the
    /// opposite** (#239).
    ///
    /// It pinned `key(Answer) == key(work)`, on the argument that answering
    /// and working are one piece of thought the harness splits for latency.
    /// The argument was sound; the mechanism did not deliver it. Two turns
    /// that shared a CLI session both `--resume`d the same id, forked the
    /// transcript, and a later turn followed one branch and could not see the
    /// other -- so the work happened and the agent's own conversation never
    /// contained it. See `session_suffix` for the measurement.
    #[test]
    fn a_work_turn_no_longer_shares_the_answer_turns_session() {
        assert_ne!(
            key(Phase::Answer),
            key(work("t1")),
            "an answer turn and a work turn cannot fork one transcript if they \
             are not in one session"
        );
    }

    /// And no phase collides with another, which is the property the whole
    /// suffix scheme is for -- asserted over every phase rather than over the
    /// pair that happened to be wrong.
    #[test]
    fn no_two_phases_share_a_session() {
        let all = [
            ("triage", triage()),
            ("answer", Phase::Answer),
            ("work", work("t1")),
            ("note", Phase::Note),
            ("rows", Phase::Rows),
            ("capture", Phase::Capture),
            ("check", Phase::Check),
            ("next step", next_step()),
            ("connect", Phase::Connect { search: false }),
            ("quiet", Phase::Quiet),
        ];
        // **This is what forces the list above to grow, and it is here because
        // the list was the whole of the coverage** -- raised in review on #250.
        //
        // MEASURED by adding a sixth variant: it breaks EIGHT exhaustive
        // matches on `Phase`, `session_suffix` among them. So the compiler
        // already forces whoever adds a phase to choose a suffix for it.
        //
        // What it cannot force is that the suffix is a NEW one. An arm
        // returning `"|work"` compiles, and the old version of this test --
        // an array of five key strings and no `match` -- could not be broken
        // by a new variant at all, so it would have passed. The array is the
        // unpinned part, and no assertion can pin it: a test cannot enumerate
        // variants that do not exist yet.
        //
        // So a compile error stands in for one. The match has no wildcard, so
        // adding a variant to `Phase` fails to build HERE, which is the prompt
        // to add a row above. It is a reminder and not a proof: someone can
        // add the arm and not the row. `live_sessions` is the backstop for
        // exactly that, which is why it is kept although it can no longer fire
        // on the table as it stands.
        for (_, p) in &all {
            match p {
                Phase::Triage { .. }
                | Phase::Answer
                | Phase::Work { .. }
                | Phase::Note
                | Phase::Rows
                | Phase::Capture
                | Phase::Check
                | Phase::NextStep { .. }
                | Phase::Connect { .. }
                | Phase::Quiet => {}
            }
        }
        let keys: Vec<(&str, String)> = all.iter().map(|(n, p)| (*n, key(p.clone()))).collect();
        for (i, (an, a)) in keys.iter().enumerate() {
            for (bn, b) in keys.iter().skip(i + 1) {
                assert_ne!(a, b, "{an} and {bn} share a session");
            }
        }
    }

    /// And every row continues the same one. It used to key per row, so a work
    /// turn began with no memory of any other work the agent had done.
    #[test]
    fn two_rows_are_not_two_conversations() {
        assert_eq!(key(work("t1")), key(work("t99")));
    }

    /// Triage stays apart: short repetitive "is this mine?" decisions that
    /// would otherwise accumulate into the prompt of every turn doing work.
    #[test]
    fn triage_is_its_own_and_does_not_leak_into_the_work() {
        assert_ne!(key(triage()), key(work("t1")));
        assert!(key(triage()).ends_with("|triage"));
    }

    /// Two agents, or two rooms, are still two conversations -- the split that
    /// was always there and is not what changed.
    #[test]
    fn an_agent_and_a_room_still_separate_them() {
        let a = session_key(
            &ConvId("room1".into()),
            &InstanceKey::new("yuki", "j1"),
            &work("t1"),
        );
        let other_agent = session_key(
            &ConvId("room1".into()),
            &InstanceKey::new("yuki", "j2"),
            &work("t1"),
        );
        let other_room = session_key(
            &ConvId("room2".into()),
            &InstanceKey::new("yuki", "j1"),
            &work("t1"),
        );
        assert_ne!(a, other_agent);
        assert_ne!(a, other_room);
    }
}

/// **Whose provider an agent runs on, and whose credential pays** — #119.
#[cfg(test)]
mod whose_provider_pays {
    use super::*;
    use crate::cli::refuse_an_effort_the_model_does_not_have;

    fn home() -> PathBuf {
        vilago_core::test_support::scratch("vilagoprov")
    }

    fn install_cfg() -> config::Config {
        toml::from_str(
            "[providers.shared]\nkind = \"openai-compatible\"\n\
             base_url = \"http://install/v1\"\nmodel = \"m\"\n",
        )
        .unwrap()
    }

    fn give_person_a_provider(home: &Path, who: &str, base_url: &str) {
        let dir = config::Config::person_dir(home, who);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            config::Config::person_path(home, who),
            format!(
                "[providers.mine]\nkind = \"openai-compatible\"\n\
                 base_url = \"{base_url}\"\nmodel = \"m\"\n"
            ),
        )
        .unwrap();
    }

    fn st_with(agent_on: Option<&str>) -> State {
        let mut st = State::default();
        let yuki = st.registry.add_human("yuki", "Yuki", "yuki@x");
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        if let Some(p) = agent_on {
            st.providers.last.insert(
                "yuki".to_string(),
                Assignment {
                    provider: p.to_string(),
                    model: None,
                },
            );
        }
        st
    }

    /// **The default when somebody has nothing of their own.** Decided (owner,
    /// 2026-09-19): automatic, needing no grant, because a household member
    /// without a subscription is the expected case rather than an exception.
    ///
    /// `paid_by: None` is the install's configuration, which is the operator's.
    #[test]
    fn a_person_with_no_provider_of_their_own_uses_the_installs() {
        let h = home();
        let chosen = provider_for(
            &h,
            &install_cfg(),
            &st_with(None),
            &InstanceKey::new("yuki", "j1"),
        )
        .expect("the install has exactly one");

        assert_eq!(chosen.name, "shared");
        assert_eq!(
            chosen.paid_by, None,
            "the install's, which is the operator's"
        );
        assert_eq!(chosen.base, h, "so its relative paths resolve there");
    }

    /// And once they have one, it is theirs that runs and theirs that pays.
    #[test]
    fn a_person_with_their_own_provider_uses_it_and_pays_for_it() {
        let h = home();
        give_person_a_provider(&h, "yuki", "http://yukis/v1");
        let chosen = provider_for(
            &h,
            &install_cfg(),
            &st_with(None),
            &InstanceKey::new("yuki", "j1"),
        )
        .expect("they have exactly one of their own");

        assert_eq!(chosen.name, "mine");
        assert_eq!(
            chosen.paid_by,
            Some(vilago_core::HumanId("yuki".into())),
            "a caller that cannot say who is paying cannot record it"
        );
        assert_eq!(
            chosen.base,
            config::Config::person_dir(&h, "yuki"),
            "their api_key_file resolves under their own directory"
        );
    }

    /// **The order, where both define the same name.** Theirs wins, and the
    /// assertion is on the base_url rather than the name because the names are
    /// deliberately the same -- that is the case where a wrong order would
    /// otherwise look correct.
    #[test]
    fn a_persons_own_definition_wins_over_the_installs_of_the_same_name() {
        let h = home();
        let dir = config::Config::person_dir(&h, "yuki");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            config::Config::person_path(&h, "yuki"),
            "[providers.shared]\nkind = \"openai-compatible\"\n\
             base_url = \"http://yukis/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();

        let chosen = provider_for(
            &h,
            &install_cfg(),
            &st_with(Some("shared")),
            &InstanceKey::new("yuki", "j1"),
        )
        .expect("both define it");

        assert_eq!(chosen.paid_by, Some(vilago_core::HumanId("yuki".into())));
        assert!(
            chosen.provider.describe().contains("yukis"),
            "theirs, not the install's: {}",
            chosen.provider.describe()
        );
    }

    /// **The effort cache is the INSTALL's, and reading it from anywhere else
    /// fails silently.** This is a regression test for a real bug, found in
    /// review of #151.
    ///
    /// `refuse_an_effort_the_model_does_not_have` was passed the provider's
    /// base instead of the harness home. Both are `&Path`, so it compiled. A
    /// missing `efforts.json` is `Ok(None)` and the check then returns `Ok(())`
    /// -- so the whole effort check stopped running, with no error and no
    /// warning, for exactly the people per-person providers are for.
    ///
    /// The structural fix is that `Chosen::base` is now only reachable through
    /// `Chosen`, so there is no loose second root to pass by mistake. This
    /// pins the behaviour that made it invisible: given the right root it
    /// refuses, and given a wrong one it says nothing at all.
    #[test]
    fn the_effort_check_reads_the_installs_cache_and_is_silent_from_anywhere_else() {
        let h = home();
        std::fs::write(
            h.join("efforts.json"),
            r#"{"by_model":{"p/m":["low","high"]}}"#,
        )
        .unwrap();
        let provider: config::Provider = toml::from_str(
            "kind = \"openai-compatible\"\nbase_url = \"http://x/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();
        // `Effort` is `#[serde(transparent)]` with a private field, so this is
        // how one is made outside the crate -- the same route a definition.toml
        // takes.
        let asked: vilago_core::Effort = serde_json::from_str("\"medium\"").unwrap();
        let asked = Some(&asked);

        let refused = refuse_an_effort_the_model_does_not_have(&h, None, "p", &provider, asked);
        assert!(
            refused.is_err(),
            "medium is not on p/m's ladder, so it must be refused"
        );

        // The bug, kept as its own assertion: point it somewhere with no
        // cache -- which is what a person's own directory is -- and the same
        // call is silently fine.
        let elsewhere = config::Config::person_dir(&h, "yuki");
        std::fs::create_dir_all(&elsewhere).unwrap();
        assert!(
            refuse_an_effort_the_model_does_not_have(&elsewhere, None, "p", &provider, asked)
                .is_ok(),
            "no cache there, so nothing is checked -- this is why the wrong \
             argument produced no symptom"
        );
    }

    /// **Nobody's subscription pays for anybody else's agent.** Decided
    /// (owner, 2026-09-20): *"the only shared subscriptions should come from
    /// the owner, not other humans"* — so there is exactly one pool on an
    /// install, the operator's, and a person's own provider is theirs alone.
    ///
    /// Held by construction today: every read of a person's file is keyed by
    /// `key.human`, so there is no branch that could reach a third party's.
    /// That is why it needs a test rather than why it does not — a rule nothing
    /// asserts is a rule the next refactor is free to lose, and the symptom
    /// would be somebody else's card being charged, which nothing on this box
    /// would report.
    fn give_two_people_their_own(home: &Path) {
        give_person_a_provider(home, "yuki", "http://yukis/v1");
        give_person_a_provider(home, "sam", "http://sams/v1");
    }

    fn two_people(pinned_to: Option<&str>) -> State {
        let mut st = State {
            registry: vilago_core::test_support::HumansBuilder::new()
                .person("yuki")
                .agent("j1")
                .person("sam")
                .agent("s1")
                .build(),
            ..Default::default()
        };
        if let Some(p) = pinned_to {
            for who in ["yuki", "sam"] {
                st.providers.last.insert(
                    who.to_string(),
                    Assignment {
                        provider: p.to_string(),
                        model: None,
                    },
                );
            }
        }
        st
    }

    /// Both have one of their own, under the same NAME. Each gets their own and
    /// neither gets the other's -- asserted on the base_url, because with the
    /// names deliberately equal a wrong answer would look right.
    #[test]
    fn one_persons_provider_never_pays_for_anothers_agent() {
        let h = home();
        give_two_people_their_own(&h);

        for (who, agent, theirs, not_theirs) in [
            ("yuki", "j1", "yukis", "sams"),
            ("sam", "s1", "sams", "yukis"),
        ] {
            let chosen = provider_for(
                &h,
                &install_cfg(),
                &two_people(Some("mine")),
                &InstanceKey::new(who, agent),
            )
            .expect("they have one of their own");
            let got = chosen.provider.describe();
            assert!(
                got.contains(theirs),
                "{who}/{agent} did not get theirs: {got}"
            );
            assert!(
                !got.contains(not_theirs),
                "{who}/{agent} was given the other person's subscription: {got}"
            );
            assert_eq!(
                chosen.paid_by,
                Some(vilago_core::HumanId(who.into())),
                "the payer must be the agent's own person"
            );
            assert_eq!(
                chosen.base,
                config::Config::person_dir(&h, who),
                "their api_key_file must resolve under their own directory"
            );
        }
    }

    /// **A name only somebody else defines is not found**, rather than found on
    /// their subscription. The pin is the operator's and names a provider that
    /// exists exactly once on this install, in Yuki's file.
    #[test]
    fn a_provider_only_another_person_defines_is_refused() {
        let h = home();
        let dir = config::Config::person_dir(&h, "yuki");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            config::Config::person_path(&h, "yuki"),
            "[providers.yukisonly]\nkind = \"openai-compatible\"\n\
             base_url = \"http://yukis/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let cfg: config::Config = toml::from_str(
            "[agents]\n\"sam/s1\" = \"yukisonly\"\n\
             [providers.shared]\nkind = \"openai-compatible\"\n\
             base_url = \"http://install/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();

        // Matched rather than `expect_err`: `Chosen` is deliberately not
        // `Debug`, because it holds a `Provider` that may carry an inline
        // api_key and a panic message is a log line. `describe()` is the
        // rendering that exists to be printed -- it says "key from <file>",
        // never the key.
        let why = match provider_for(&h, &cfg, &two_people(None), &InstanceKey::new("sam", "s1")) {
            Ok(c) => panic!("Sam was put on Yuki's provider: {}", c.provider.describe()),
            Err(e) => e.to_string(),
        };
        assert!(
            !why.contains("yukis/v1"),
            "the refusal must not hand Sam another person's endpoint: {why}"
        );
    }

    /// **The fallback is the INSTALL's, never the only other person's.** An
    /// install that defines none of its own has nothing to fall back to, and
    /// must say so rather than reach for the one provider it can see.
    #[test]
    fn a_person_with_nothing_falls_back_to_the_install_and_not_to_a_neighbour() {
        let h = home();
        give_person_a_provider(&h, "yuki", "http://yukis/v1");
        // `[providers]` present and empty: `providers` is a required field, so
        // a wholly empty file does not parse at all. What is being set up is an
        // install that DEFINES none, not one with no config.
        let empty: config::Config = toml::from_str(
            "[providers]
",
        )
        .unwrap();

        let why = match provider_for(
            &h,
            &empty,
            &two_people(None),
            &InstanceKey::new("sam", "s1"),
        ) {
            Ok(c) => panic!("Sam was given somebody else's: {}", c.provider.describe()),
            Err(e) => e.to_string(),
        };
        assert!(
            !why.contains("yukis/v1"),
            "Yuki's was the only provider in reach and must not be offered: {why}"
        );

        // The positive control: with the install defining one, the same call
        // resolves -- so the refusal above is about WHOSE it is, not about the
        // fixture being unable to resolve anything at all.
        let chosen = provider_for(
            &h,
            &install_cfg(),
            &two_people(None),
            &InstanceKey::new("sam", "s1"),
        )
        .expect("the install has exactly one");
        assert_eq!(
            chosen.paid_by, None,
            "the install's, which is the operator's"
        );
        assert!(chosen.provider.describe().contains("install"));
    }

    /// Nothing changes for a single-person install, which is every install
    /// today: there is no `h/<human>/providers.toml` anywhere, so every lookup
    /// falls through exactly as it did before this existed.
    #[test]
    fn with_nobodys_own_providers_anywhere_the_answer_is_unchanged() {
        let h = home();
        let chosen = provider_for(
            &h,
            &install_cfg(),
            &st_with(Some("shared")),
            &InstanceKey::new("yuki", "j1"),
        )
        .expect("as before");
        assert_eq!(chosen.name, "shared");
        assert_eq!(chosen.paid_by, None);
    }
}

/// **Which phases keep a conversation, and which deliberately do not.**
#[cfg(test)]
mod what_a_phase_remembers {
    use super::*;

    fn triage() -> Phase {
        Phase::Triage {
            alone: false,
            opening: false,
            answered: None,
        }
    }

    /// **Triage keeps nothing, and that is the load-bearing half.**
    ///
    /// A triage turn is a per-message classification: `turn_text` puts the ask,
    /// what the room has said since, and the entire rule into the message
    /// itself, so there is nothing a stored conversation could add. Storing one
    /// does two kinds of harm instead.
    ///
    /// MEASURED 2026-09-17: the fixed triage rule text is 4,782 characters,
    /// roughly 1,200 tokens, and it is in every triage prompt. Stored, a
    /// hundred messages in one room leave the agent replaying ~120,000 tokens
    /// of duplicate copies of its own instructions before deciding anything.
    ///
    /// And `docs/feature-map.md` carries the other half as an OBSERVED defect:
    /// "a recorded refusal must not teach a permanent lesson -- an agent read
    /// its own past refusal and declined a call it was now allowed". Triage is
    /// the phase whose usual answer is PASS, so a stored triage conversation
    /// shows an agent fifty examples of itself passing immediately before
    /// asking whether to pass.
    #[test]
    fn triage_keeps_no_conversation_at_all() {
        assert_eq!(triage().history_name(), None);
    }

    /// **Answering and working share one.** They are one piece of thought that
    /// the harness splits for latency -- the reply goes out so the room is not
    /// held while the work runs (MEASURED: reply at 16s, work finished at 85s).
    /// Splitting the thought is necessary; splitting its memory is not, and a
    /// work turn that starts from nothing re-derives what it just said.
    #[test]
    fn answering_and_working_share_one() {
        let answer = Phase::Answer;
        let work = Phase::Work {
            task: vilago_core::TaskId("t1".into()),
            handed_on: false,
            hops: 0,
            about: None,
        };
        let handed = Phase::Work {
            task: vilago_core::TaskId("t2".into()),
            handed_on: true,
            hops: 0,
            about: None,
        };
        assert_eq!(answer.history_name(), Some("main"));
        assert_eq!(work.history_name(), Some("main"));
        assert_eq!(
            handed.history_name(),
            Some("main"),
            "a handoff is not a new conversation"
        );
    }

    /// The name is a path segment, so it has to be safe as one and stable
    /// across restarts -- a conversation that moved would be a conversation
    /// lost.
    #[test]
    fn the_name_is_safe_as_a_path_segment() {
        for p in [
            triage(),
            Phase::Answer,
            Phase::Work {
                task: vilago_core::TaskId("t1".into()),
                handed_on: false,
                hops: 0,
                about: None,
            },
        ] {
            let Some(n) = p.history_name() else { continue };
            assert!(
                !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
                "{n:?} is not safe as a path segment"
            );
        }
    }
}

/// How far a row may be handed back and forth before a person is asked — #229.
#[cfg(test)]
mod handing_work_back {
    use super::*;
    use crate::prompt::work_text;

    fn handed(hops: usize) -> Phase {
        Phase::Work {
            task: vilago_core::TaskId("t1".into()),
            handed_on: true,
            hops,
            about: None,
        }
    }

    /// **Every phase's tools, and a call's, name only standard tools** (#684).
    /// `Registry::only` and `without` panic in a test build on a name that is
    /// no tool, so building each list is the check: a tool renamed in
    /// `vilago-tools` and left under its old name here fails this.
    #[test]
    fn every_phase_and_a_call_name_only_standard_tools() {
        for phase in [
            Phase::Triage {
                alone: false,
                opening: false,
                answered: None,
            },
            Phase::Answer,
            Phase::Note,
            Phase::Capture,
            Phase::Rows,
            handed(0),
            handed(vilago_core::HANDOFFS_BEFORE_A_PERSON),
            Phase::Quiet,
        ] {
            let _ = phase.registry();
        }
        let _ = Registry::standard().only(crate::calls::ON_A_CALL);
    }

    /// **The half the old bound cost us.** `Work { handed_on: true }` lost
    /// `assign_task` outright, so a reviewer handed a change could read it and
    /// had no way to send it back — a person carried every finding by hand.
    #[test]
    fn a_handed_on_turn_can_hand_it_back_while_the_budget_lasts() {
        for hops in [0, 1, 2, vilago_core::HANDOFFS_BEFORE_A_PERSON - 1] {
            let names = handed(hops).registry().names();
            assert!(
                names.contains(&"assign_task"),
                "at {hops} hops a review must still be returnable: {names:?}"
            );
        }
    }

    /// And it does end. At the ceiling the tool goes away, which is what puts
    /// the row in front of a person.
    #[test]
    fn at_the_ceiling_the_row_stops_with_a_person() {
        for hops in [
            vilago_core::HANDOFFS_BEFORE_A_PERSON,
            vilago_core::HANDOFFS_BEFORE_A_PERSON + 5,
        ] {
            let names = handed(hops).registry().names();
            assert!(
                !names.contains(&"assign_task"),
                "the chain must stop at {hops} hops: {names:?}"
            );
            assert!(
                !names.contains(&"who_can_take_work"),
                "and a roster is only actionable where assigning is (#216)"
            );
        }
    }

    /// A turn working a row it took on for ITSELF was never bounded and still
    /// is not — that is not the shape being counted.
    #[test]
    fn a_row_taken_on_for_yourself_is_not_bounded() {
        let own = Phase::Work {
            task: vilago_core::TaskId("t1".into()),
            handed_on: false,
            hops: vilago_core::HANDOFFS_BEFORE_A_PERSON + 99,
            about: None,
        };
        assert!(own.registry().names().contains(&"assign_task"));
    }

    /// **The turn is TOLD the tool is gone.** j1 found `assign_task` missing
    /// and reported it to its person as "disconnected right now"; it was
    /// withheld by design and nothing said so. An absence with no explanation
    /// sends somebody looking for a broken socket.
    #[test]
    fn a_turn_at_the_ceiling_is_told_why_rather_than_left_to_guess() {
        let row = vilago_core::Row {
            approval: None,
            notes: Vec::new(),
            title: None,
            id: vilago_core::TaskId("t1".into()),
            verb: vilago_core::Verb::Review,
            pointer: vilago_core::Pointer::new("#1").unwrap(),
            state: vilago_core::State::Open,
            for_whom: None,
            poster: None,
            addressee: vilago_core::Party::Agent {
                instance: InstanceKey::new("yuki", "j1"),
            },
            ask_note: None,
            outcome_note: None,
            produced: Vec::new(),
            last_moved: 0,
            moved_at: 0,
            origin: vilago_core::ConvId("room1".into()),
            conv: vilago_core::ConvId("room1".into()),
            opens: None,
            choices: None,
            dropped: false,
            kind: vilago_core::RowKind::Agent,
            created_at: 0,
            due: None,
            later: None,
            person_notes: None,
            repeat: None,
            repeats: None,
            offers: Vec::new(),
            ended_by: None,
            ended_at: 0,
            handed_by: None,
            handed_at: 0,
            handed_seq: 0,
            stopped: None,
            waiting: None,
            answered: None,
            mark: None,
            paused: None,
            held: None,
            after: Vec::new(),
            parent: None,
            titled_by: None,
            raised_from: None,
            links: Vec::new(),
            produced_in: Default::default(),
            outputs: Vec::new(),
            tags: Vec::new(),
        };
        let quiet = work_text(
            &row,
            None,
            &vilago_core::Humans::default(),
            true,
            &[],
            false,
            "",
            None,
        );
        assert!(!quiet.contains("changed hands"), "nothing to say: {quiet}");

        let told = work_text(
            &row,
            None,
            &vilago_core::Humans::default(),
            true,
            &[],
            true,
            "",
            None,
        );
        assert!(told.contains("changed hands"), "{told}");
        assert!(told.contains("That is the bound, not a fault"), "{told}");
        assert!(
            told.contains(&vilago_core::HANDOFFS_BEFORE_A_PERSON.to_string()),
            "and it says how many: {told}"
        );
    }
}

/// Which phases offer the roster of who work can go to — #54.
#[cfg(test)]
mod who_gets_the_directory {
    use super::*;

    fn every_phase() -> Vec<(&'static str, Phase)> {
        vec![
            (
                "triage",
                Phase::Triage {
                    alone: false,
                    opening: true,
                    answered: None,
                },
            ),
            ("answer", Phase::Answer),
            ("note", Phase::Note),
            ("rows", Phase::Rows),
            ("capture", Phase::Capture),
            (
                "work",
                Phase::Work {
                    task: vilago_core::TaskId("t1".into()),
                    handed_on: false,
                    hops: 0,
                    about: None,
                },
            ),
            (
                "work handed on",
                Phase::Work {
                    task: vilago_core::TaskId("t1".into()),
                    handed_on: true,
                    hops: 0,
                    about: None,
                },
            ),
            ("quiet", Phase::Quiet),
        ]
    }

    /// **The directory is offered exactly where assigning is, in every
    /// phase.** A roster without `assign_task` costs prompt and tells an agent
    /// about colleagues it cannot hand anything to; `assign_task` without the
    /// roster is the gap #54 was filed for. They travel together, and this
    /// asserts it over every phase rather than over the two that were in mind
    /// when it was written — a phase added later gets the question asked of it
    /// for free.
    #[test]
    fn the_roster_is_offered_exactly_where_assigning_is() {
        for (what, phase) in every_phase() {
            let names = phase.registry().names();
            assert_eq!(
                names.contains(&"assign_task"),
                names.contains(&"who_can_take_work"),
                "{what} offers one and not the other: {names:?}"
            );
        }
    }

    /// And at least one phase has each answer, so the test above cannot be
    /// satisfied by a registry that offers neither anywhere.
    #[test]
    fn some_phases_assign_and_some_do_not() {
        let with: Vec<&str> = every_phase()
            .into_iter()
            .filter(|(_, p)| p.registry().names().contains(&"who_can_take_work"))
            .map(|(w, _)| w)
            .collect();
        // Triage decides who answers and nothing else (#278): a message's
        // rows come from the rows step after its reply.
        assert!(!with.contains(&"triage"), "{with:?}");
        assert!(with.contains(&"rows"), "{with:?}");
        assert!(!with.contains(&"answer"), "{with:?}");
        assert!(!with.contains(&"note"), "{with:?}");
        // **A handed-on turn keeps it while its budget lasts** (#229). The
        // roster travels with `assign_task`, so when that came back under a
        // budget this did too -- a reviewer choosing who to send a fix back to
        // needs to know who exists.
        assert!(with.contains(&"work handed on"), "{with:?}");
    }

    /// And both go away together at the ceiling, which is the rule #216 set:
    /// a roster is only actionable where assigning is.
    #[test]
    fn at_the_handoff_ceiling_the_roster_goes_with_the_tool() {
        let spent = Phase::Work {
            task: vilago_core::TaskId("t1".into()),
            handed_on: true,
            hops: vilago_core::HANDOFFS_BEFORE_A_PERSON,
            about: None,
        };
        let names = spent.registry().names();
        assert!(!names.contains(&"assign_task"), "{names:?}");
        assert!(!names.contains(&"who_can_take_work"), "{names:?}");
    }
}

/// **What an answer turn is shown of the agent's memory, without a tool call**
/// (#299).
#[cfg(test)]
mod memory_in_the_answer {
    use super::*;
    use crate::TURN_WINDOW;
    use vilago_core::display_for;
    use vilago_core::event::Actor;
    use vilago_core::memory::PASTE_HEADER;
    use vilago_core::EventKind;
    use vilago_core::Part;
    use vilago_core::Timeline;

    fn scratch() -> std::path::PathBuf {
        vilago_core::test_support::scratch("vilagopaste")
    }

    fn j2() -> InstanceKey {
        InstanceKey::new("yuki", "j2")
    }

    fn who() -> Who {
        let mut humans = vilago_core::Humans::default();
        humans.add_human("yuki", "Yuki", "yuki@x");
        humans.add_instance(&vilago_core::HumanId("yuki".into()), "j2", 1, "j2@x");
        Who {
            row_names: Default::default(),
            effort: None,
            name: display_for("j2"),
            key: j2(),
            human: "Yuki".into(),
            peers: Vec::new(),
            persona: None,
            soul: vilago_core::soul::Soul::None,
            known: [("yuki@x".to_string(), "Yuki".to_string())]
                .into_iter()
                .collect(),
            humans,
            human_addr: None,
            human_before: Vec::new(),
            chat: None,
        }
    }

    /// Yuki asks something in his 1:1, and the tail the turn is built from.
    fn asked(home: &Path, what: &str) -> Vec<vilago_core::Event> {
        let t = Timeline::open(home, &ConvId("d:yuki".into())).unwrap();
        t.append(
            Actor::Person {
                address: "yuki@x".into(),
                key: None,
            },
            None,
            EventKind::Said {
                parts: vec![Part::text(what)],
                msg: None,
                via: None,
            },
        )
        .unwrap();
        t.conversation_tail(TURN_WINDOW).unwrap()
    }

    fn remember(home: &Path, text: &str, audience: Option<&[&str]>) {
        vilago_core::Memory::open(home, &j2())
            .unwrap()
            .remember(
                text,
                vilago_core::Provenance {
                    conv: ConvId("d:yuki".into()),
                    conv_name: Some("Yuki".into()),
                    audience: audience
                        .unwrap_or_default()
                        .iter()
                        .map(|s| s.to_string())
                        .collect(),
                    audience_resolved: audience.is_some(),
                    learned_at: "0".into(),
                    ring: false,
                },
            )
            .unwrap();
    }

    fn people(addrs: &[&str]) -> vilago_core::crossing::People {
        let a: Vec<String> = addrs.iter().map(|s| s.to_string()).collect();
        vilago_core::crossing::people_at(&who().humans, &a)
    }

    fn compose(
        home: &Path,
        tail: &[vilago_core::Event],
        phase: &Phase,
        since: Option<&Since>,
        here: Option<&vilago_core::crossing::People>,
    ) -> Composed {
        turn_message(
            home,
            &j2(),
            &who(),
            tail,
            false,
            phase,
            &Requester::Owner,
            None,
            since,
            &[],
            here,
            &crate::prompt::owners_reach(&j2()),
        )
    }

    fn since(sent: &[u64]) -> Since {
        Since {
            cursor: None,
            lines: None,
            at: None,
            memory: sent.iter().copied().collect(),
        }
    }

    /// **The person's own answer and work turns are told to look before
    /// saying they can't** (#1938), and Bob's isn't: `prepare`, which both
    /// transports call, decides.
    #[test]
    fn the_persons_own_turns_are_told_to_look_before_saying_cant() {
        let home = scratch();
        let bob = Requester::Other {
            address: "bob@x".into(),
            party: None,
        };
        let message = |phase: Phase, requester: &Requester| {
            prepare(
                Compose {
                    home: &home,
                    key: &j2(),
                    conv: &ConvId("d:yuki".into()),
                    who: &who(),
                    tail: &[],
                    offer: false,
                    phase: &phase,
                    requester,
                    prompt: None,
                    others: &[],
                    here: None,
                    unattended: false,
                    cut_down: false,
                    ring_note: false,
                },
                vilago_core::Continuity::Harness,
                None,
                None,
            )
            .message
        };
        let work = || Phase::Work {
            task: vilago_core::TaskId("t1".into()),
            handed_on: false,
            hops: 0,
            about: None,
        };
        for (name, phase) in [("answer", Phase::Answer), ("work", work())] {
            assert!(
                message(phase, &Requester::Owner).contains(crate::prompt::LOOK_FIRST),
                "{name}: Yuki's own turn wasn't told"
            );
        }
        assert!(
            !message(Phase::Answer, &bob).contains(crate::prompt::LOOK_FIRST),
            "Bob's turn was told"
        );
    }

    /// **In a group with others, the look-first line adds not to post what it
    /// finds** (#1938's wall; j2's review of #1959), and in Yuki's one-to-one
    /// with j2 it doesn't: `prepare` reads the share folder's verdict.
    #[test]
    fn in_a_group_with_others_the_look_first_line_says_not_to_post_what_it_finds() {
        let home = scratch();
        let w = who();
        let seat = w.humans.seat_of(&j2()).expect("j2's seat");
        let message = |conv: &ConvId| {
            prepare(
                Compose {
                    home: &home,
                    key: &j2(),
                    conv,
                    who: &w,
                    tail: &[],
                    offer: false,
                    phase: &Phase::Answer,
                    requester: &Requester::Owner,
                    prompt: None,
                    others: &[],
                    here: None,
                    unattended: false,
                    cut_down: false,
                    ring_note: false,
                },
                vilago_core::Continuity::Harness,
                None,
                None,
            )
            .message
        };
        let group = message(&ConvId("crew".into()));
        assert!(group.contains(crate::prompt::LOOK_FIRST), "{group}");
        assert!(
            group.contains(crate::prompt::KEEP_IT_HERE),
            "the group wasn't told: {group}"
        );
        let own = message(&seat);
        assert!(own.contains(crate::prompt::LOOK_FIRST), "{own}");
        assert!(
            !own.contains(crate::prompt::KEEP_IT_HERE),
            "the one-to-one was told: {own}"
        );
    }

    /// **The soul is in answer and work turns' system prompts, and no
    /// other's** (#660): `prepare`, which both transports call, decides.
    #[test]
    fn the_soul_is_in_answer_and_work_turns_only() {
        let home = scratch();
        let system = |phase: Phase| {
            let mut w = who();
            w.soul = vilago_core::soul::Soul::Text("MARKER-SOUL".into());
            prepare(
                Compose {
                    home: &home,
                    key: &j2(),
                    conv: &ConvId("d:yuki".into()),
                    who: &w,
                    tail: &[],
                    offer: false,
                    phase: &phase,
                    requester: &Requester::Owner,
                    prompt: None,
                    others: &[],
                    here: None,
                    unattended: false,
                    cut_down: false,
                    ring_note: false,
                },
                vilago_core::Continuity::Harness,
                None,
                None,
            )
            .system
        };
        for phase in [
            Phase::Triage {
                alone: false,
                opening: false,
                answered: None,
            },
            Phase::Note,
            Phase::Capture,
            Phase::Rows,
        ] {
            let name = phase.name();
            let p = system(phase);
            assert!(!p.contains("MARKER-SOUL"), "{name}: {p}");
            assert!(
                p.contains(&format!("You are {}", vilago_core::display_for("j2"))),
                "{name}: still its prompt: {p}"
            );
        }
        for phase in [
            Phase::Answer,
            Phase::Work {
                task: vilago_core::TaskId("t1".into()),
                handed_on: false,
                hops: 0,
                about: None,
            },
        ] {
            let name = phase.name();
            assert!(system(phase).contains("MARKER-SOUL"), "{name}");
        }
    }

    /// **A turn hears the person's linked accounts only in its one-to-one
    /// with them** (#985, PR B's review I2): a group's session is resumed by
    /// turns other people start there, and the addresses are the person's.
    #[test]
    fn the_accounts_are_heard_only_in_the_one_to_one() {
        let home = scratch();
        let yuki = j2().human;
        crate::connections::link_google(&home, &yuki, "yuki@gmail.com", "abcdefghijklmnop")
            .unwrap();
        crate::connections::link_google(&home, &yuki, "yuki@work.example", "qrstuvwxyzabcdef")
            .unwrap();
        let told = |conv: ConvId| {
            prepare(
                Compose {
                    home: &home,
                    key: &j2(),
                    conv: &conv,
                    who: &who(),
                    tail: &[],
                    offer: false,
                    phase: &Phase::Answer,
                    requester: &Requester::Owner,
                    prompt: None,
                    others: &[],
                    here: None,
                    unattended: false,
                    cut_down: false,
                    ring_note: false,
                },
                vilago_core::Continuity::Harness,
                None,
                None,
            )
            .message
        };
        let own = told(ConvId::direct("j2@x", "yuki@x"));
        assert!(
            own.contains("Mail & Calendar: yuki@gmail.com (main), yuki@work.example"),
            "{own}"
        );
        for conv in [ConvId("grp-1".into()), ConvId::direct("j2@x", "sam@y")] {
            let m = told(conv.clone());
            assert!(!m.contains("linked accounts"), "{}: {m}", conv.0);
        }
    }

    /// **An answer turn in the agent's one-to-one with its person is told
    /// where their share folder is** (#627), by `prepare`, which every turn
    /// goes through. One in a group, or in somebody else's one-to-one with
    /// the agent, is not.
    #[test]
    fn an_answer_turn_is_told_of_the_share_folder_only_in_its_one_to_one() {
        let home = scratch();
        let told = |conv: ConvId| {
            prepare(
                Compose {
                    home: &home,
                    key: &j2(),
                    conv: &conv,
                    who: &who(),
                    tail: &[],
                    offer: false,
                    phase: &Phase::Answer,
                    requester: &Requester::Owner,
                    prompt: None,
                    others: &[],
                    here: None,
                    unattended: false,
                    cut_down: false,
                    ring_note: false,
                },
                vilago_core::Continuity::Harness,
                None,
                None,
            )
            .message
        };
        let share = config::Config::share_dir(&home, "yuki");
        let own = told(ConvId::direct("j2@x", "yuki@x"));
        assert!(
            own.contains(&format!(
                "share folder is open to you in this chat, at {}",
                share.display()
            )),
            "{own}"
        );
        for conv in [ConvId("grp-1".into()), ConvId::direct("j2@x", "sam@y")] {
            let m = told(conv.clone());
            assert!(!m.contains("share folder"), "{}: {m}", conv.0);
        }
    }

    /// **Every turn that may give or read a time for the person is told
    /// theirs** (#1279 H14), by `prepare`, and how much of theirs depends on
    /// the chat (#1298's review): the zone by name in their own one-to-one;
    /// the time and offset in a group or somebody else's one-to-one; where a
    /// visitor is, only UTC's. The reply, a row's work -- which comes with its
    /// own prompt -- a next step and the rows get it; triage, a call's note,
    /// the capture and the check don't, and nor does an envoy. It is the
    /// agent's person's zone whoever asks. With no zone stored, a reply in
    /// the one-to-one is told to ask; anything else, to use UTC.
    #[test]
    fn a_turn_is_told_the_persons_time_and_zone() {
        let home = scratch();
        let own = ConvId::direct("j2@x", "yuki@x");
        let group = ConvId("grp-1".into());
        let sam = Requester::Other {
            address: "sam@y".into(),
            party: Some(vilago_core::Party::Human {
                human: vilago_core::HumanId("sam".into()),
            }),
        };
        let told = |conv: &ConvId,
                    phase: Phase,
                    prompt: Option<String>,
                    who: &Who,
                    requester: &Requester,
                    here: Option<&vilago_core::crossing::People>| {
            prepare(
                Compose {
                    home: &home,
                    key: &j2(),
                    conv,
                    who,
                    tail: &[],
                    offer: false,
                    phase: &phase,
                    requester,
                    prompt,
                    others: &[],
                    here,
                    unattended: false,
                    cut_down: false,
                    ring_note: false,
                },
                vilago_core::Continuity::Harness,
                None,
                None,
            )
            .message
        };
        let yuki = who();
        let owner = Requester::Owner;
        let work = || Phase::Work {
            task: vilago_core::TaskId("t1".into()),
            handed_on: false,
            hops: 0,
            about: None,
        };
        let next = || Phase::NextStep {
            follows: vec![vilago_core::TaskId("t1".into())],
        };
        // No zone: the reply in the one-to-one asks; a row's work uses UTC.
        let m = told(&own, Phase::Answer, None, &yuki, &owner, None);
        assert!(m.contains("Yuki's time zone is not known"), "{m}");
        assert!(m.contains("`set_time_zone`"), "{m}");
        let m = told(&own, work(), Some("Do row t1.".into()), &yuki, &owner, None);
        assert!(m.contains("Give times as UTC, and say so."), "{m}");
        assert!(!m.contains("set_time_zone"), "{m}");
        vilago_core::Zones::open(&home)
            .set(&j2().human, "America/Los_Angeles", vilago_core::now())
            .unwrap();
        // Sam's own zone is somebody else's: never the one used for Yuki.
        vilago_core::Zones::open(&home)
            .set(
                &vilago_core::HumanId("sam".into()),
                "Asia/Tokyo",
                vilago_core::now(),
            )
            .unwrap();
        let named = "for Yuki, in their time zone, America/Los_Angeles (UTC-0";
        for (name, m) in [
            (
                "answer",
                told(&own, Phase::Answer, None, &yuki, &owner, None),
            ),
            (
                "work",
                told(&own, work(), Some("Do row t1.".into()), &yuki, &owner, None),
            ),
            (
                "next step",
                told(&own, next(), Some("Next?".into()), &yuki, &owner, None),
            ),
            (
                "rows",
                told(
                    &own,
                    Phase::Rows,
                    Some("Raise the rows.".into()),
                    &yuki,
                    &owner,
                    None,
                ),
            ),
        ] {
            assert!(m.contains(named), "{name}: {m}");
            assert!(!m.contains("time zone is not known"), "{name}: {m}");
        }
        // A group, and Sam's one-to-one with j2, asked by Sam: Yuki's time and
        // offset, not his zone's name, and not Sam's.
        for conv in [group.clone(), ConvId::direct("j2@x", "sam@y")] {
            let m = told(&conv, Phase::Answer, None, &yuki, &sam, None);
            assert!(m.contains(" for Yuki (UTC-0"), "{}: {m}", conv.0);
            assert!(!m.contains("Los_Angeles"), "{}: {m}", conv.0);
            assert!(!m.contains("+09:00"), "{}: {m}", conv.0);
        }
        // Where a visitor is: UTC's time, and nothing of Yuki's.
        let visitor: vilago_core::crossing::People = [vilago_core::crossing::Person::Stranger(
            "key:visitor".into(),
        )]
        .into_iter()
        .collect();
        let m = told(&group, Phase::Answer, None, &yuki, &owner, Some(&visitor));
        assert!(m.contains(" UTC.**"), "{m}");
        assert!(!m.contains("for Yuki"), "{m}");
        assert!(!m.contains("Yuki's time zone"), "{m}");
        // The harness's own calls, and an envoy, get none.
        for phase in [
            Phase::Triage {
                alone: false,
                opening: false,
                answered: None,
            },
            Phase::Note,
            Phase::Capture,
            Phase::Check,
        ] {
            let m = told(&own, phase, Some("Go.".into()), &yuki, &owner, None);
            assert!(!m.contains("America/Los_Angeles"), "{m}");
        }
        let mut envoy = who();
        envoy
            .humans
            .set_instance_kind(&j2(), vilago_core::AgentKind::Envoy);
        let m = told(&own, Phase::Answer, None, &envoy, &owner, None);
        assert!(!m.contains("America/Los_Angeles"), "{m}");
        assert!(!m.contains(" UTC"), "{m}");
    }

    /// **The whole point**: it is in the text without the agent asking, once
    /// per answer conversation, and again for a fresh one.
    #[test]
    fn an_answer_turn_is_shown_what_it_remembers_once() {
        let home = scratch();
        remember(&home, "yuki's laptop runs fish", Some(&["yuki@x"]));
        remember(&home, "the launch is on friday", Some(&["yuki@x"]));
        let tail = asked(&home, "what shell do I use?");
        let yuki = people(&["yuki@x"]);

        let first = compose(&home, &tail, &Phase::Answer, None, Some(&yuki));
        assert!(first.text.contains(PASTE_HEADER), "{}", first.text);
        assert!(first.text.contains("#1 (here, "), "{}", first.text);
        assert!(
            first.text.contains("yuki's laptop runs fish"),
            "{}",
            first.text
        );
        assert_eq!(first.pasted, vec![1, 2]);

        let again = compose(
            &home,
            &tail,
            &Phase::Answer,
            Some(&since(&[1, 2])),
            Some(&yuki),
        );
        assert!(!again.text.contains(PASTE_HEADER), "{}", again.text);
        assert!(again.pasted.is_empty());

        remember(&home, "yuki prefers short answers", Some(&["yuki@x"]));
        let third = compose(
            &home,
            &tail,
            &Phase::Answer,
            Some(&since(&[1, 2])),
            Some(&yuki),
        );
        assert_eq!(third.pasted, vec![3], "only what is new");
    }

    /// **The crossing rule**: a record learned in Yuki's 1:1 is not put in
    /// front of anybody who was not there, and one whose audience is unknown
    /// is put in front of nobody.
    #[test]
    fn only_what_everybody_here_was_present_for_is_pasted() {
        let home = scratch();
        remember(&home, "yuki's bank is the credit union", Some(&["yuki@x"]));
        remember(&home, "an old fact from before audiences", None);
        let tail = asked(&home, "anything I should know?");

        let with_sam = compose(
            &home,
            &tail,
            &Phase::Answer,
            None,
            Some(&people(&["yuki@x", "sam@x"])),
        );
        assert!(with_sam.pasted.is_empty(), "{}", with_sam.text);
        assert!(!with_sam.text.contains("credit union"), "{}", with_sam.text);

        let yuki = compose(
            &home,
            &tail,
            &Phase::Answer,
            None,
            Some(&people(&["yuki@x"])),
        );
        assert_eq!(
            yuki.pasted,
            vec![1],
            "the unknown audience never: {}",
            yuki.text
        );

        let unknown = compose(&home, &tail, &Phase::Answer, None, None);
        assert!(
            unknown.pasted.is_empty(),
            "who is here unknown: nothing crosses"
        );
    }

    #[test]
    fn only_an_answer_turn_is_pasted_into() {
        let home = scratch();
        remember(&home, "yuki's laptop runs fish", Some(&["yuki@x"]));
        let tail = asked(&home, "what shell do I use?");
        let rows = compose(&home, &tail, &Phase::Rows, None, Some(&people(&["yuki@x"])));
        assert!(rows.pasted.is_empty());
        assert!(!rows.text.contains(PASTE_HEADER));
    }

    /// **What no run here shows**: `record` passes whether the session was
    /// fresh, and a routed trim clears when blocks were last shown. That both
    /// transports hand `here` to the text and record what it pasted is run
    /// for real: routed in `hermetic::what_the_tools_are_handed`, spawned in
    /// `fake_cli::a_spawned_turn_in_a_room`.
    #[test]
    fn both_transports_pass_who_is_here_and_record_what_was_pasted() {
        // Each transport's own body: a count over the whole file also counts
        // the tests that spell these strings.
        let body = |head: &str| -> String {
            crate::source()
                .split_once(head)
                .and_then(|(_, rest)| rest.split_once("\n}\n"))
                .map(|(b, _)| b)
                .unwrap_or_else(|| panic!("{head} exists"))
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect()
        };
        // Anchored by its first argument: `catalogues.rs` has a `record` too,
        // and it comes first in `source()` now that that holds every file.
        assert!(body("fn record(\n    p: &Prepared,").contains("&p.pasted,p.since.is_none(),);"));
        // The trim's record of the shown cursor is made in the blocking ask
        // both transports run (#682), for a turn with a conversation file.
        assert!(body("async fn ask_off_the_reactor(")
            .contains("shown::trimmed(f,&slug,vilago_core::now())"));
    }
}

/// **A turn on a runtime it is given** (#348): composed by `prepare`, asked,
/// recorded by `record`, with no provider configured and nothing spawned.
#[cfg(test)]
mod a_turn_on_a_given_runtime {
    use super::*;
    use crate::turn_spawned::turn_seed;
    use crate::TURN_WINDOW;
    use std::sync::Arc;
    use vilago_core::event::{Actor, Part};
    use vilago_core::EventKind;
    use vilago_core::Timeline;

    struct Room {
        home: PathBuf,
        st: State,
        inst: vilago_core::Instance,
        conv: ConvId,
    }

    fn room(tag: &str) -> Room {
        let home = vilago_core::test_support::scratch_root().join(format!("turn-on-{tag}"));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let mut st = State::default();
        let yuki = st.registry.add_human("yuki", "Yuki", "yuki@x");
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        let inst = st.registry.instances[0].clone();
        Room {
            home,
            st,
            inst,
            conv: ConvId("d:yuki".into()),
        }
    }

    impl Room {
        fn said(&self, text: &str) -> Vec<vilago_core::Event> {
            let t = Timeline::open(&self.home, &self.conv).unwrap();
            t.append(
                Actor::Person {
                    address: "yuki@x".into(),
                    key: None,
                },
                None,
                EventKind::Said {
                    parts: vec![Part::text(text)],
                    msg: None,
                    via: None,
                },
            )
            .unwrap();
            t.conversation_tail(TURN_WINDOW).unwrap()
        }

        async fn turn(
            &self,
            tail: &[vilago_core::Event],
            runtime: Arc<dyn vilago_core::Runtime + Send + Sync>,
        ) -> Result<String> {
            self.turn_as(tail, runtime, None).await
        }

        /// A turn on `runtime`, run as `cli` would be when given one: its
        /// session resumed and kept as a spawned turn's is (#682).
        async fn turn_as(
            &self,
            tail: &[vilago_core::Event],
            runtime: Arc<dyn vilago_core::Runtime + Send + Sync>,
            as_cli: Option<Cli>,
        ) -> Result<String> {
            self.turn_in(tail, runtime, as_cli, Phase::Answer).await
        }

        /// [`Self::turn_as`], in `phase`.
        async fn turn_in(
            &self,
            tail: &[vilago_core::Event],
            runtime: Arc<dyn vilago_core::Runtime + Send + Sync>,
            as_cli: Option<Cli>,
            phase: Phase,
        ) -> Result<String> {
            self.turn_for(tail, runtime, as_cli, phase, Requester::Owner)
                .await
        }

        /// [`Self::turn_in`], asked by `requester` (#1168).
        async fn turn_for(
            &self,
            tail: &[vilago_core::Event],
            runtime: Arc<dyn vilago_core::Runtime + Send + Sync>,
            as_cli: Option<Cli>,
            phase: Phase,
            requester: Requester,
        ) -> Result<String> {
            let none = AccountMap::new();
            let room = InRoom::read(
                vilago_home::here::Here::new(&self.home, &none, &self.st),
                &self.inst,
                &self.conv,
            )
            .await
            .for_phase(&none, &self.st, &self.inst, &self.conv, &phase)
            .await;
            let key = self.inst.key();
            take_turn_on(
                Turn {
                    room,
                    home: &self.home,
                    key: &key,
                    conv: &self.conv,
                    conv_name: "Yuki",
                    turn: vilago_core::TurnId::generated("test"),
                    requester,
                    unattended: false,
                    tail,
                    offer: false,
                    prompt: None,
                    phase,
                    activity: Arc::new(std::sync::Mutex::new(vilago_core::activity::State::armed(
                        std::time::Instant::now(),
                        turn_seed(),
                    ))),
                },
                None,
                runtime,
                as_cli,
            )
            .await
        }

        fn stored(&self) -> Vec<vilago_core::history::Entry> {
            let path = vilago_core::history::History::path_for(
                &instance_dir(&self.home, &self.inst.key()),
                &self.conv,
                Phase::Answer.history_name().expect("an answer keeps one"),
            );
            vilago_core::history::History::open(path)
                .map(|(h, _)| h.entries().to_vec())
                .unwrap_or_default()
        }

        fn shown_as(&self) -> Option<String> {
            vilago_core::shown::store(&instance_dir(&self.home, &self.inst.key()))
                .load()
                .get(&self.conv.slug())
                .map(|e| e.conversation.clone())
        }
    }

    /// Answers with `reply` and hands back the exchange it added, as the
    /// routed adapter does -- the core `Fake` adds nothing, so a file behind it
    /// stays empty and no turn would ever continue one.
    struct Keeps {
        reply: &'static str,
        asked: std::sync::Mutex<Vec<String>>,
        /// How much stored conversation each ask came with: `conversation`,
        /// not `history`, which is the room's recent messages a fresh turn
        /// is sent.
        conversations: std::sync::Mutex<Vec<usize>>,
    }

    impl Keeps {
        fn new(reply: &'static str) -> Self {
            Keeps {
                reply,
                asked: std::sync::Mutex::new(Vec::new()),
                conversations: std::sync::Mutex::new(Vec::new()),
            }
        }

        fn asks(&self) -> Vec<String> {
            self.asked.lock().unwrap().clone()
        }
    }

    impl vilago_core::Runtime for Keeps {
        fn name(&self) -> &str {
            "keeps"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            self.asked.lock().unwrap().push(ask.message.to_string());
            self.conversations
                .lock()
                .unwrap()
                .push(ask.conversation.len());
            Ok(vilago_core::Answer {
                text: self.reply.to_string(),
                added: vec![
                    vilago_core::history::Entry::user(ask.message),
                    vilago_core::history::Entry::assistant(self.reply),
                ],
                handle: None,
                usage: None,
                tool_calls: 0,
            })
        }
    }

    /// **A runtime that keeps its own conversation**, as a CLI does: each ask
    /// records the handle it came with, and the answer hands back `s<n>` --
    /// or, when told to, the ask fails.
    struct Resumes {
        handles: std::sync::Mutex<Vec<Option<String>>>,
        fails: std::sync::atomic::AtomicBool,
        /// Each ask's message, and the room's history it came with.
        asked: std::sync::Mutex<Vec<(String, usize)>>,
        /// **The row each ask closes**, as its agent would (#2256 PR 3):
        /// with a note naming its title.
        closes: std::sync::Mutex<Option<(PathBuf, ConvId, vilago_core::TaskId)>>,
        /// **The row each ask gives to somebody else** (#2256 PR 4), as its
        /// agent's `move` would.
        moves: std::sync::Mutex<Option<(PathBuf, ConvId, vilago_core::TaskId, vilago_core::Party)>>,
    }

    impl Resumes {
        fn new() -> Self {
            Resumes {
                handles: std::sync::Mutex::new(Vec::new()),
                fails: std::sync::atomic::AtomicBool::new(false),
                asked: std::sync::Mutex::new(Vec::new()),
                closes: std::sync::Mutex::new(None),
                moves: std::sync::Mutex::new(None),
            }
        }

        fn asked(&self) -> Vec<(String, usize)> {
            self.asked.lock().unwrap().clone()
        }

        fn handles(&self) -> Vec<Option<String>> {
            self.handles.lock().unwrap().clone()
        }
    }

    impl vilago_core::Runtime for Resumes {
        fn name(&self) -> &str {
            "resumes"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Runtime
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::OutOfBand
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            self.asked
                .lock()
                .unwrap()
                .push((ask.message.to_string(), ask.history.len()));
            if let Some((home, conv, id)) = self.closes.lock().unwrap().take() {
                let t = vilago_core::Tasks::open(&home).unwrap();
                let title = t.row(&id).unwrap().unwrap().headline().to_string();
                t.append(
                    &id,
                    &conv,
                    None,
                    vilago_core::TaskAct::Closed {
                        note: Some(format!("did {title}")),
                        files: Vec::new(),
                        decided: false,
                        links: Vec::new(),
                    },
                )
                .unwrap();
            }
            if let Some((home, conv, id, to)) = self.moves.lock().unwrap().take() {
                vilago_core::Tasks::open(&home)
                    .unwrap()
                    .append(&id, &conv, None, vilago_core::TaskAct::reassigned(to))
                    .unwrap();
            }
            let mut handles = self.handles.lock().unwrap();
            handles.push(ask.handle.map(str::to_string));
            if self.fails.load(std::sync::atomic::Ordering::SeqCst) {
                anyhow::bail!("the CLI exited 1");
            }
            Ok(vilago_core::Answer {
                text: "ok".into(),
                added: Vec::new(),
                handle: Some(format!("s{}", handles.len())),
                usage: None,
                tool_calls: 0,
            })
        }
    }

    fn skey_of(r: &Room) -> String {
        session_key(&r.conv, &r.inst.key(), &Phase::Answer)
    }

    /// A work turn on `task`.
    fn work_on(task: &vilago_core::TaskId) -> Phase {
        Phase::Work {
            task: task.clone(),
            handed_on: false,
            hops: 0,
            about: None,
        }
    }

    impl Room {
        /// A row of Yuki's for the agent here, on `pointer`.
        fn row(&self, pointer: &str) -> vilago_core::TaskId {
            vilago_core::Tasks::open(&self.home)
                .unwrap()
                .create(vilago_core::NewRow {
                    conv: self.conv.clone(),
                    by: Some(vilago_core::Party::Human {
                        human: self.inst.human.clone(),
                    }),
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer::new(pointer).unwrap(),
                    to: vilago_core::Party::Agent {
                        instance: self.inst.key(),
                    },
                    ..Default::default()
                })
                .unwrap()
                .id
        }

        /// The chat's work trunk for the agent here.
        fn trunk(&self) -> String {
            session_key(
                &self.conv,
                &self.inst.key(),
                &work_on(&vilago_core::TaskId("t0".into())),
            )
        }

        /// A work turn on `task`, as `cli` would run it.
        async fn work(&self, rt: &Arc<Resumes>, task: &vilago_core::TaskId, said: &str) {
            let tail = self.said(said);
            self.turn_in(&tail, rt.clone(), Some(Cli::Claude), work_on(task))
                .await
                .expect("the work turn");
        }
    }

    /// **A work turn on a busy trunk forks it, and its row keeps the
    /// branch** (#2256 PR 3, D4; section 10's test 4). The first row's turn
    /// starts the chat's trunk. With the trunk held, the second row's turn
    /// is handed the trunk's session to fork, and the room's history as any
    /// new session is, for when the fork can't be made. What comes back is
    /// kept as its branch, which its next turn resumes. Once the trunk is
    /// free, a third row's turn resumes the trunk, as before, unforked.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_work_turn_on_a_busy_trunk_forks_it_and_its_row_keeps_the_branch() {
        let r = room("fork-trunk");
        let rt = Arc::new(Resumes::new());
        let (a, b, c) = (r.row("a.md"), r.row("b.md"), r.row("c.md"));
        let trunk = r.trunk();
        r.work(&rt, &a, "one").await;
        let busy = crate::work::SessionInUse::try_take(&r.home, &trunk).expect("the trunk is free");
        assert!(
            crate::work::SessionInUse::try_take(&r.home, &trunk).is_none(),
            "a try-take on a held session takes nothing"
        );
        r.work(&rt, &b, "two").await;
        r.work(&rt, &b, "three").await;
        drop(busy);
        r.work(&rt, &c, "four").await;
        assert_eq!(
            rt.handles(),
            [None, s("s1"), s("s2"), s("s1")],
            "the trunk; a fork of it; the branch; the trunk"
        );
        let seeded: Vec<bool> = rt.asked().iter().map(|(_, h)| *h > 0).collect();
        assert_eq!(
            seeded,
            [true, true, false, false],
            "a new session and a fork are sent the room's history; a resumed one isn't"
        );
        let stored = sessions(&r.home).load();
        assert_eq!(stored.by_key.get(&trunk), s("s4").as_ref());
        assert_eq!(
            stored.by_key.get(&format!("{trunk}#{}", b.0)),
            s("s3").as_ref()
        );
    }

    /// **What ran beside the trunk is told to its next turn, once** (#2256
    /// PR 3, D4). Eleven rows run on branches while the trunk is held, and
    /// each closes in its turn: its outcome goes on the trunk's fold list,
    /// and its branch is dropped. The trunk's next turn is told ten by their
    /// titles and notes, and that one more is on the board, in one note, with
    /// no turn of its own. The turn after is told nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_rows_that_ran_beside_the_trunk_are_told_to_its_next_turn_once() {
        let r = room("fold-trunk");
        let rt = Arc::new(Resumes::new());
        let first = r.row("first.md");
        let trunk = r.trunk();
        r.work(&rt, &first, "start").await;
        let busy = crate::work::SessionInUse::try_take(&r.home, &trunk).unwrap();
        let mut beside = Vec::new();
        for n in 1..=11 {
            let id = r.row(&format!("beside-{n}.md"));
            *rt.closes.lock().unwrap() = Some((r.home.clone(), r.conv.clone(), id.clone()));
            r.work(&rt, &id, &format!("beside {n}")).await;
            beside.push(id);
        }
        drop(busy);
        assert!(
            !sessions(&r.home)
                .load()
                .by_key
                .keys()
                .any(|k| k.starts_with(&format!("{trunk}#"))),
            "an ended row's branch is dropped"
        );
        let asks = rt.asked().len();
        r.work(&rt, &first, "again").await;
        r.work(&rt, &first, "and again").await;
        let asked = rt.asked();
        assert_eq!(asked.len(), asks + 2, "no turn is spent on the fold");
        let told = &asked[asks].0;
        assert!(
            told.contains("While you worked here, these ran beside you on their own:"),
            "{told}"
        );
        assert!(
            told.contains(&format!(
                "- {} \"beside-1.md\" closed: \"did beside-1.md\"",
                beside[0].0
            )),
            "{told}"
        );
        assert!(
            told.contains(&format!("- {} \"beside-10.md\"", beside[9].0)),
            "{told}"
        );
        assert!(!told.contains("beside-11.md"), "{told}");
        assert!(told.contains("and 1 more: see the board."), "{told}");
        assert!(
            !asked[asks + 1].0.contains("ran beside you"),
            "said once: {}",
            asked[asks + 1].0
        );
    }

    /// **A fork is sent what the chat said since the trunk's turn began**
    /// (j2's review of #2288, 1). The trunk's turn starts on its line; while
    /// it holds the trunk, "while it ran" is said and the second row forks.
    /// The fork's session is the trunk's as it began, so the line is in its
    /// message, and its history (for a fork that can't be made) stops where
    /// the trunk's turn began.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_fork_is_sent_what_the_chat_said_since_the_trunks_turn_began() {
        let r = room("fork-since");
        let rt = Arc::new(Resumes::new());
        let (a, b) = (r.row("a.md"), r.row("b.md"));
        let trunk = r.trunk();
        r.work(&rt, &a, "said ahead of the trunk").await;
        let busy = crate::work::SessionInUse::try_take(&r.home, &trunk).unwrap();
        r.work(&rt, &b, "while it ran").await;
        drop(busy);
        let asked = rt.asked();
        let told = &asked[1].0;
        let since = told
            .split("[said in this room since your other turn here began]")
            .nth(1)
            .unwrap_or_else(|| panic!("no lines since the trunk began: {told}"));
        assert!(since.contains("while it ran"), "{told}");
        assert!(!since.contains("said ahead of the trunk"), "{told}");
        assert_eq!(
            asked[1].1, asked[0].1,
            "the fork's history is the trunk's as its turn began"
        );
    }

    /// **A row moved off its branch folds as moved** (j2's review of #2288,
    /// 2): its turn gives it to another agent, so it never ends here. Its
    /// branch is dropped, and the trunk's next turn is told it moved.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_row_moved_off_its_branch_folds_as_moved_and_drops_the_branch() {
        let r = room("fold-moved");
        let rt = Arc::new(Resumes::new());
        let first = r.row("first.md");
        let trunk = r.trunk();
        r.work(&rt, &first, "start").await;
        let busy = crate::work::SessionInUse::try_take(&r.home, &trunk).unwrap();
        let moved = r.row("moved.md");
        let other = vilago_core::InstanceKey {
            human: r.inst.human.clone(),
            agent: vilago_core::AgentId("other".into()),
        };
        *rt.moves.lock().unwrap() = Some((
            r.home.clone(),
            r.conv.clone(),
            moved.clone(),
            vilago_core::Party::Agent { instance: other },
        ));
        r.work(&rt, &moved, "hand it on").await;
        drop(busy);
        assert!(
            !sessions(&r.home)
                .load()
                .by_key
                .contains_key(&format!("{trunk}#{}", moved.0)),
            "the moved row's branch is dropped"
        );
        r.work(&rt, &first, "again").await;
        let asked = rt.asked();
        let told = &asked.last().unwrap().0;
        assert!(
            told.contains(&format!("- {} \"moved.md\" moved", moved.0)),
            "{told}"
        );
    }

    fn s(h: &str) -> Option<String> {
        Some(h.to_string())
    }

    /// **A session is resumed by the CLI that recorded it, and by no other**
    /// (#497), through `Session` as a spawned turn's is (#682) -- here on a
    /// scripted runtime, with no sandbox and no binary.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_session_is_resumed_only_by_the_cli_that_recorded_it() {
        let r = room("resume-cli");
        let rt = Arc::new(Resumes::new());
        for cli in [Cli::Claude, Cli::Claude, Cli::Codex] {
            let tail = r.said("hello");
            r.turn_as(&tail, rt.clone(), Some(cli))
                .await
                .expect("the turn");
        }
        assert_eq!(
            rt.handles(),
            [None, s("s1"), None],
            "fresh, resumed, then fresh on the other CLI"
        );
        let stored = sessions(&r.home).load();
        assert_eq!(stored.by_key.get(&skey_of(&r)), s("s3").as_ref());
        assert_eq!(
            stored.cli_by_key.get(&skey_of(&r)).map(String::as_str),
            Some(Cli::Codex.label())
        );
    }

    /// **A tool that changed since the session began starts a fresh one**
    /// (#421); a tool added since does not (#521).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_changed_tool_starts_a_fresh_session_and_an_added_one_does_not() {
        let r = room("resume-tools");
        let rt = Arc::new(Resumes::new());
        let skey = skey_of(&r);
        let tail = r.said("one");
        r.turn_as(&tail, rt.clone(), Some(Cli::Claude))
            .await
            .unwrap();
        let tool = sessions(&r.home).load().prints_by_key[&skey]
            .keys()
            .next()
            .expect("the session recorded its tools")
            .clone();
        // As if `tool` were added since: the session recorded it missing.
        sessions(&r.home)
            .update(|st| {
                st.prints_by_key.get_mut(&skey).unwrap().remove(&tool);
            })
            .unwrap();
        let tail = r.said("two");
        r.turn_as(&tail, rt.clone(), Some(Cli::Claude))
            .await
            .unwrap();
        // As if it changed: the session recorded another print for it.
        sessions(&r.home)
            .update(|st| {
                st.prints_by_key
                    .get_mut(&skey)
                    .unwrap()
                    .insert(tool.clone(), "an older print".into());
            })
            .unwrap();
        let tail = r.said("three");
        r.turn_as(&tail, rt.clone(), Some(Cli::Claude))
            .await
            .unwrap();
        assert_eq!(rt.handles(), [None, s("s1"), None]);
    }

    /// **A handle stored with no CLI is Claude's when Claude wrote its
    /// transcript in the agent's config dir** (#506), and nobody's otherwise.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_unlabelled_session_is_claudes_only_with_its_transcript() {
        let r = room("resume-unlabelled");
        let rt = Arc::new(Resumes::new());
        let unlabel = || {
            sessions(&r.home)
                .update(|st| st.cli_by_key.clear())
                .unwrap()
        };
        let tail = r.said("one");
        r.turn_as(&tail, rt.clone(), Some(Cli::Claude))
            .await
            .unwrap();
        unlabel();
        let tail = r.said("two");
        r.turn_as(&tail, rt.clone(), Some(Cli::Claude))
            .await
            .unwrap();
        unlabel();
        let projects = instance_dir(&r.home, &r.inst.key()).join("config/projects/a-project");
        std::fs::create_dir_all(&projects).unwrap();
        std::fs::write(projects.join("s2.jsonl"), "").unwrap();
        let tail = r.said("three");
        r.turn_as(&tail, rt.clone(), Some(Cli::Claude))
            .await
            .unwrap();
        assert_eq!(
            rt.handles(),
            [None, None, s("s2")],
            "no transcript: fresh; Claude's transcript: resumed"
        );
    }

    /// **A turn that fails stores no session**, so the next one starts fresh
    /// rather than resuming one that never answered.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_turn_stores_no_session() {
        let r = room("resume-failed");
        let rt = Arc::new(Resumes::new());
        rt.fails.store(true, std::sync::atomic::Ordering::SeqCst);
        let tail = r.said("one");
        assert!(r
            .turn_as(&tail, rt.clone(), Some(Cli::Claude))
            .await
            .is_err());
        assert!(sessions(&r.home).load().by_key.is_empty());
        rt.fails.store(false, std::sync::atomic::Ordering::SeqCst);
        let tail = r.said("two");
        r.turn_as(&tail, rt.clone(), Some(Cli::Claude))
            .await
            .unwrap();
        assert_eq!(rt.handles(), [None, None]);
    }

    /// **In a group with a visitor, a routed turn starts fresh** (#971 R3;
    /// #1202's re-check, R-1): the conversation its agent keeps for the group
    /// holds what came before the visit -- its person's tool results, a reply
    /// held for them -- so it neither reads it nor adds to it, and is sent the
    /// room's recent history as a fresh one is. The routed counterpart of F5.
    /// An answer, and a work turn on a row from the group, which keeps the
    /// same conversation there.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_routed_turn_in_a_group_with_a_visitor_neither_reads_nor_keeps_its_conversation() {
        in_a_visit("visit-routed", Phase::Answer).await;
    }

    /// [`a_routed_turn_in_a_group_with_a_visitor_neither_reads_nor_keeps_its_conversation`],
    /// for a work turn on a row from the group (deploy's check of R-1).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_routed_work_turn_in_a_group_with_a_visitor_neither_reads_nor_keeps_its_conversation()
    {
        in_a_visit(
            "visit-routed-work",
            Phase::Work {
                task: vilago_core::TaskId("t9".into()),
                handed_on: false,
                hops: 0,
                about: None,
            },
        )
        .await;
    }

    async fn in_a_visit(tag: &str, phase: Phase) {
        let mut r = room(tag);
        r.conv = ConvId("crew".into());
        let fake = Arc::new(Keeps::new("hello back"));
        let tail = r.said("hello");
        r.turn(&tail, fake.clone()).await.expect("the turn before");
        let before = r.stored();
        assert!(!before.is_empty(), "the premise: a kept conversation");
        vilago_core::VisitRequests::open(&r.home)
            .unwrap()
            .ask(
                &vilago_core::HumanId("yuki".into()),
                "crew",
                "AAAA1111",
                1,
                7,
                "r1",
            )
            .unwrap();
        r.said("by the way");
        let tail = r.said("and another thing");
        r.turn_in(&tail, fake.clone(), None, phase)
            .await
            .expect("the turn in the visit");
        let asks = fake.asks();
        assert_eq!(asks.len(), 2, "{tag}");
        assert_eq!(
            fake.conversations.lock().unwrap()[1],
            0,
            "{tag}: it was sent the stored conversation"
        );
        assert!(
            !asks[1].contains("since your last turn here"),
            "{tag}: it continued the conversation: {}",
            asks[1]
        );
        assert_eq!(
            r.stored().len(),
            before.len(),
            "{tag}: it added to the conversation"
        );
    }

    /// **A routed turn its person didn't ask for starts fresh too** (#1168;
    /// Yuki, 2026-10-25): the conversation its agent keeps for the group holds
    /// its person's turns there -- their tool results, what was said to them
    /// -- so Bob's turn neither reads it nor adds to it. It is sent the room's
    /// recent history as a fresh one is, and told up front where it writes.
    /// An answer, and a work turn on a row from the group.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_routed_turn_its_person_didnt_ask_for_neither_reads_nor_keeps_its_conversation() {
        for_another("another-routed", Phase::Answer).await;
    }

    /// [`a_routed_turn_its_person_didnt_ask_for_neither_reads_nor_keeps_its_conversation`],
    /// for a work turn on a row from the group.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_routed_work_turn_its_person_didnt_ask_for_neither_reads_nor_keeps_its_conversation()
    {
        for_another(
            "another-routed-work",
            Phase::Work {
                task: vilago_core::TaskId("t9".into()),
                handed_on: false,
                hops: 0,
                about: None,
            },
        )
        .await;
    }

    async fn for_another(tag: &str, phase: Phase) {
        let mut r = room(tag);
        r.conv = ConvId("crew".into());
        let fake = Arc::new(Keeps::new("hello back"));
        let tail = r.said("hello");
        r.turn(&tail, fake.clone())
            .await
            .expect("Yuki's turn before");
        let before = r.stored();
        assert!(!before.is_empty(), "the premise: a kept conversation");
        r.said("by the way");
        let tail = r.said("and another thing");
        let bob = Requester::Other {
            address: "bob@x".into(),
            party: Some(vilago_core::Party::Human {
                human: vilago_core::HumanId("bob".into()),
            }),
        };
        r.turn_for(&tail, fake.clone(), None, phase, bob)
            .await
            .expect("Bob's turn");
        let asks = fake.asks();
        assert_eq!(asks.len(), 2, "{tag}");
        assert_eq!(
            fake.conversations.lock().unwrap()[1],
            0,
            "{tag}: it was sent the stored conversation"
        );
        assert!(
            !asks[1].contains("since your last turn here"),
            "{tag}: it continued the conversation: {}",
            asks[1]
        );
        // In a group, Bob's turn is cut down (#1133): its workspace isn't
        // open at all.
        assert!(
            asks[1].contains("your workspace isn't open on it"),
            "{tag}: it wasn't told where it writes: {}",
            asks[1]
        );
        assert!(
            !asks[0].contains("read-only"),
            "{tag}: Yuki's turn was told it can't write"
        );
        assert_eq!(
            r.stored().len(),
            before.len(),
            "{tag}: it added to the conversation"
        );
    }

    /// **An answer turn keeps its conversation and records what it was shown,
    /// and the next one continues it.** The first is fresh; the second, with
    /// the file holding the first, is composed as what came since.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_answer_is_kept_and_the_next_turn_continues_it() {
        let r = room("kept");
        let fake = Arc::new(Keeps::new("hello back"));
        let tail = r.said("hello");
        let reply = r.turn(&tail, fake.clone()).await.expect("the turn");
        assert_eq!(reply, "hello back");
        assert!(
            !r.stored().is_empty(),
            "the exchange is in the agent's file"
        );
        assert_eq!(
            r.shown_as().as_deref(),
            Some("routed:main"),
            "and what it was shown"
        );

        // Something said between the two turns, then the next message. A
        // turn that continues its conversation is shown what it missed; a
        // fresh one is sent the room's history instead, and shown nothing here.
        r.said("by the way");
        let tail = r.said("and another thing");
        r.turn(&tail, fake.clone()).await.expect("the second turn");
        let asks = fake.asks();
        assert_eq!(asks.len(), 2);
        assert!(
            asks[1].contains("since your last turn here") && asks[1].contains("by the way"),
            "the second turn continues the first: {}",
            asks[1]
        );
    }

    struct Down;

    impl vilago_core::Runtime for Down {
        fn name(&self) -> &str {
            "down"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, _: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            anyhow::bail!("the provider is down")
        }
    }

    /// **A turn that failed records nothing**: no exchange in the file, and no
    /// claim that the agent was shown anything.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_turn_records_nothing() {
        let r = room("failed");
        let tail = r.said("hello");
        let e = r.turn(&tail, Arc::new(Down)).await.unwrap_err();
        assert!(format!("{e:#}").contains("the provider is down"), "{e:#}");
        assert!(r.stored().is_empty(), "a failed turn wrote to the file");
        assert!(r.shown_as().is_none(), "a failed turn recorded a showing");
    }

    /// Refuses the turn's first ask as too long, answers the retry, and holds
    /// the summary's ask until `release` is sent. At the retry it reads the
    /// file from disk, so the test can see what was written before it, and
    /// then appends an exchange to it -- another turn in the same file, which
    /// answer and work share, landing while this one is still running.
    struct Overflows {
        path: PathBuf,
        /// (what the ask was handed, what the file held at that moment),
        /// for each ask that was not the summary.
        asked: std::sync::Mutex<Vec<(usize, usize)>>,
        summary_asked: std::sync::atomic::AtomicBool,
        release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl vilago_core::Runtime for Overflows {
        fn name(&self) -> &str {
            "overflows"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            if ask.system == crate::turn_routed::SUMMARY_PROMPT {
                self.summary_asked
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                let _ = self
                    .release
                    .lock()
                    .unwrap()
                    .recv_timeout(std::time::Duration::from_secs(20));
                return Ok(vilago_core::Answer {
                    text: "the gist".into(),
                    added: vec![],
                    handle: None,
                    usage: None,
                    tool_calls: 0,
                });
            }
            let on_disk = vilago_core::history::History::open(self.path.clone())
                .map(|(h, _)| h.entries().len())
                .unwrap_or(0);
            let n = {
                let mut asked = self.asked.lock().unwrap();
                asked.push((ask.conversation.len(), on_disk));
                asked.len()
            };
            if n == 1 {
                return Err(anyhow::Error::new(vilago_core::TooMuchContext(
                    "400: this request exceeds the maximum context length".into(),
                )));
            }
            let (mut other, _) = vilago_core::history::History::open(self.path.clone())?;
            other.append([
                vilago_core::history::Entry::user("meanwhile, elsewhere"),
                vilago_core::history::Entry::assistant("noted meanwhile"),
            ])?;
            Ok(vilago_core::Answer {
                text: "fits now".into(),
                added: vec![
                    vilago_core::history::Entry::user(ask.message),
                    vilago_core::history::Entry::assistant("fits now"),
                ],
                handle: None,
                usage: None,
                tool_calls: 0,
            })
        }
    }

    /// **A conversation too long for the model is halved on disk before the
    /// retry, and what was dropped is summarised after the turn has
    /// answered** (#301) -- what the source check on `take_turn_on` stood in
    /// for.
    ///
    /// The retry is handed the halved conversation and the file already
    /// holds it at that moment, so a turn the answer phase gives up on still
    /// leaves the trim written. Nothing writes the trim again afterwards: an
    /// exchange another turn appended during the retry is still in the file.
    /// The turn returns while the summary's ask is still held, so the summary
    /// does not ride the turn; released, the summary becomes the
    /// conversation's first entry.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_trim_is_written_before_the_retry_and_summarised_after_the_turn() {
        let r = room("trimmed");
        let path = vilago_core::history::History::path_for(
            &instance_dir(&r.home, &r.inst.key()),
            &r.conv,
            Phase::Answer.history_name().expect("an answer keeps one"),
        );
        let (mut h, _) = vilago_core::history::History::open(path.clone()).unwrap();
        h.append((0..4).flat_map(|n| {
            [
                vilago_core::history::Entry::user(format!("old question {n}")),
                vilago_core::history::Entry::assistant(format!("old answer {n}")),
            ]
        }))
        .unwrap();
        assert_eq!(r.stored().len(), 8);

        let (release, held) = std::sync::mpsc::channel();
        let rt = Arc::new(Overflows {
            path,
            asked: std::sync::Mutex::new(Vec::new()),
            summary_asked: std::sync::atomic::AtomicBool::new(false),
            release: std::sync::Mutex::new(held),
        });
        let tail = r.said("one more");
        let reply = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            r.turn(&tail, rt.clone()),
        )
        .await
        .expect("the turn answered without waiting for the summary")
        .expect("the retry answered");
        assert_eq!(reply, "fits now");

        let asked = rt.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 2, "one refusal and one retry: {asked:?}");
        assert_eq!(asked[0], (8, 8), "the first ask had the whole conversation");
        let (sent, on_disk) = asked[1];
        assert!(
            sent < 8,
            "the retry was handed the halved conversation: {asked:?}"
        );
        assert_eq!(
            on_disk, sent,
            "and the file held it before the retry was asked: {asked:?}"
        );

        let kept = r.stored();
        assert_eq!(
            kept.len(),
            sent + 4,
            "the halved file, the other turn's exchange and this one: {kept:?}"
        );
        assert!(
            !kept.iter().any(|e| e.content == "old question 0"),
            "the oldest entries are gone: {kept:?}"
        );
        assert!(
            kept.iter().any(|e| e.content == "noted meanwhile"),
            "what another turn appended during the retry was kept: {kept:?}"
        );
        assert_eq!(kept.last().unwrap().content, "fits now");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !rt.summary_asked.load(std::sync::atomic::Ordering::SeqCst) {
            assert!(
                std::time::Instant::now() < deadline,
                "what was dropped was never summarised"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(
            !r.stored()[0]
                .content
                .starts_with(crate::turn_routed::SUMMARY_HEADER),
            "the summary was written while its ask was held"
        );
        release.send(()).unwrap();
        loop {
            let head = r.stored()[0].content.clone();
            if head.starts_with(crate::turn_routed::SUMMARY_HEADER) {
                assert!(head.contains("the gist"), "{head}");
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the summary never reached the head of the conversation: {head}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(
            r.stored().len(),
            sent + 5,
            "the summary was added, nothing lost"
        );
    }

    /// **`take_turn` runs on a registered runtime, and only while it is
    /// registered.** No `config.toml` exists in this home: with the runtime
    /// registered the turn answers; once the registration drops, the same
    /// turn fails reading the config.
    #[tokio::test(flavor = "multi_thread")]
    async fn take_turn_uses_the_runtime_registered_for_its_home() {
        let r = room("registered");
        let tail = r.said("hello");
        let none = AccountMap::new();
        let key = r.inst.key();
        let turn = |room: InRoom| Turn {
            room,
            home: &r.home,
            key: &key,
            conv: &r.conv,
            conv_name: "Yuki",
            turn: vilago_core::TurnId::generated("test"),
            requester: Requester::Owner,
            unattended: false,
            tail: &tail,
            offer: false,
            prompt: None,
            phase: Phase::Answer,
            activity: Arc::new(std::sync::Mutex::new(vilago_core::activity::State::armed(
                std::time::Instant::now(),
                turn_seed(),
            ))),
        };
        let read = || async {
            InRoom::read(
                vilago_home::here::Here::new(&r.home, &none, &r.st),
                &r.inst,
                &r.conv,
            )
            .await
            .for_phase(&none, &r.st, &r.inst, &r.conv, &Phase::Answer)
            .await
        };
        {
            let _registered = scripted::register(
                &r.home,
                Arc::new(|_: &InstanceKey, _: &Phase| {
                    Arc::new(vilago_core::Fake::new(
                        "scripted",
                        vilago_core::Continuity::Harness,
                    )) as Arc<dyn vilago_core::Runtime + Send + Sync>
                }),
            );
            let reply = take_turn_bounded(turn(read().await))
                .await
                .expect("the registered runtime answered");
            assert_eq!(reply, "scripted");
        }
        let e = take_turn_bounded(turn(read().await)).await.unwrap_err();
        assert!(
            format!("{e:#}").contains("no provider configuration"),
            "with nothing registered the turn reads config.toml: {e:#}"
        );
    }

    /// **A runtime that holds its ask** until let go (#1110; the final
    /// review of 2b-1): it notes, as it asks, whether its turn was the
    /// agent's only counted one.
    struct Holding {
        home: PathBuf,
        instance: String,
        elsewhere: String,
        only: std::sync::Mutex<Vec<bool>>,
        asked: std::sync::Mutex<std::sync::mpsc::Sender<()>>,
        go: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl vilago_core::Runtime for Holding {
        fn name(&self) -> &str {
            "holding"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            self.only
                .lock()
                .unwrap()
                .push(vilago_browser::host::only_turn(
                    &self.home,
                    &self.instance,
                    &self.elsewhere,
                ));
            let _ = self.asked.lock().unwrap().send(());
            // Every wait in a test has a deadline.
            let _ = self
                .go
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(20));
            Ok(vilago_core::Answer {
                text: "held".into(),
                added: vec![
                    vilago_core::history::Entry::user(ask.message),
                    vilago_core::history::Entry::assistant("held"),
                ],
                handle: None,
                usage: None,
                tool_calls: 0,
            })
        }
    }

    /// A [`Holding`] runtime for `r`'s agent, registered for its home, with
    /// the ends of its two channels: the ask began, and let it go.
    fn holding(
        r: &Room,
        elsewhere: &str,
    ) -> (
        Arc<Holding>,
        scripted::Registered,
        std::sync::mpsc::Receiver<()>,
        std::sync::mpsc::Sender<()>,
    ) {
        let (asked_tx, asked_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel();
        let h = Arc::new(Holding {
            home: r.home.clone(),
            instance: r.inst.key().to_string(),
            elsewhere: elsewhere.to_string(),
            only: Default::default(),
            asked: std::sync::Mutex::new(asked_tx),
            go: std::sync::Mutex::new(go_rx),
        });
        let chosen = Arc::clone(&h);
        let registered = scripted::register(
            &r.home,
            Arc::new(move |_: &InstanceKey, _: &Phase| {
                Arc::clone(&chosen) as Arc<dyn vilago_core::Runtime + Send + Sync>
            }),
        );
        (h, registered, asked_rx, go_tx)
    }

    /// **`take_turn` counts a turn that can run a program while it asks**
    /// (#1110 LLD §4.2; the final review of 2b-1, I2): through the real
    /// entry, not `running_turn` alone. A triage isn't counted.
    #[tokio::test(flavor = "multi_thread")]
    async fn take_turn_counts_a_turn_that_can_run_a_program_while_it_asks() {
        let r = room("counted-through");
        let tail = r.said("hello");
        let none = AccountMap::new();
        let key = r.inst.key();
        let elsewhere = vilago_browser::host::turn_key(&key.to_string(), "another message");
        for (name, phase, counted) in [
            ("answer", Phase::Answer, true),
            (
                "triage",
                Phase::Triage {
                    alone: true,
                    opening: true,
                    answered: None,
                },
                false,
            ),
        ] {
            let (h, _registered, _asked, go) = holding(&r, &elsewhere);
            go.send(()).unwrap();
            let room = InRoom::read(
                vilago_home::here::Here::new(&r.home, &none, &r.st),
                &r.inst,
                &r.conv,
            )
            .await
            .for_phase(&none, &r.st, &r.inst, &r.conv, &phase)
            .await;
            take_turn(Turn {
                room,
                home: &r.home,
                key: &key,
                conv: &r.conv,
                conv_name: "Yuki",
                turn: vilago_core::TurnId::generated("test"),
                requester: Requester::Owner,
                unattended: false,
                tail: &tail,
                offer: false,
                prompt: None,
                phase: phase.clone(),
                activity: Arc::new(std::sync::Mutex::new(vilago_core::activity::State::armed(
                    std::time::Instant::now(),
                    turn_seed(),
                ))),
            })
            .await
            .unwrap_or_else(|e| panic!("{name}: {e:#}"));
            assert_eq!(*h.only.lock().unwrap(), vec![!counted], "{name}");
        }
    }

    /// **Only-you agents** (Yuki, 2026-10-21): a turn that can run a program,
    /// asked by anyone but the agent's person, marks the agent. Its own
    /// person's turns, and a triage, don't.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_for_someone_else_marks_the_agent_for_logins() {
        let bob = Requester::Other {
            address: "bob@x".into(),
            party: None,
        };
        let triage = Phase::Triage {
            alone: false,
            opening: true,
            answered: None,
        };
        for (name, requester, phase, marked) in [
            ("yuki's answer", Requester::Owner, Phase::Answer, false),
            ("bob's triage", bob.clone(), triage, false),
            ("bob's answer", bob.clone(), Phase::Answer, true),
            ("a system answer", Requester::System, Phase::Answer, true),
        ] {
            let r = room(&format!(
                "marked-{}",
                name.replace(' ', "-").replace('\'', "")
            ));
            let tail = r.said("hello");
            let none = AccountMap::new();
            let key = r.inst.key();
            let _registered = scripted::register(
                &r.home,
                Arc::new(|_: &InstanceKey, _: &Phase| {
                    Arc::new(vilago_core::Fake::new(
                        "scripted",
                        vilago_core::Continuity::Harness,
                    )) as Arc<dyn vilago_core::Runtime + Send + Sync>
                }),
            );
            let room = InRoom::read(
                vilago_home::here::Here::new(&r.home, &none, &r.st),
                &r.inst,
                &r.conv,
            )
            .await
            .for_phase(&none, &r.st, &r.inst, &r.conv, &phase)
            .await;
            take_turn(Turn {
                room,
                home: &r.home,
                key: &key,
                conv: &r.conv,
                conv_name: "Yuki",
                turn: vilago_core::TurnId::generated("test"),
                requester,
                unattended: false,
                tail: &tail,
                offer: false,
                prompt: None,
                phase: phase.clone(),
                activity: Arc::new(std::sync::Mutex::new(vilago_core::activity::State::armed(
                    std::time::Instant::now(),
                    turn_seed(),
                ))),
            })
            .await
            .unwrap_or_else(|e| panic!("{name}: {e:#}"));
            assert_eq!(
                !crate::site_login::only_theirs(&r.home, &key.to_string()),
                marked,
                "{name}"
            );
        }
    }

    /// **A Codex agent answers only its person** (#1250; Yuki, 2026-10-25).
    /// Codex reads its login from `auth.json` in its own folder and keeps its
    /// shell, so a turn somebody else asked for, or nobody did, or any in a
    /// group with a visitor, could print it. Such a turn is declined before
    /// Codex is started, in words for the room; a triage passes quietly, so
    /// it doesn't take every message of Bob's. Its person's own turns, a ring
    /// note's too, go on to Codex: here they fail at starting a binary that
    /// isn't there, and not by declining.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_codex_agent_answers_only_its_person() {
        let bob = Requester::Other {
            address: "bob@x".into(),
            party: Some(vilago_core::Party::Human {
                human: vilago_core::HumanId("bob".into()),
            }),
        };
        let work = Phase::Work {
            task: vilago_core::TaskId("t9".into()),
            handed_on: false,
            hops: 0,
            about: None,
        };
        let triage = Phase::Triage {
            alone: false,
            opening: true,
            answered: None,
        };
        let typed = || vilago_core::TurnId::generated("test");
        let ring = vilago_core::TurnId::pebble("<e1@x>");
        let others = "I only answer Yuki: I run on Codex";
        let visiting = "I don't answer in a group with a visitor: I run on Codex";
        let nobodys = "I only take turns Yuki asks for: I run on Codex";
        // Where: Yuki's chat with j1 as `room` names it, a group with a
        // visitor, and j1's one-to-one with Yuki by its addresses.
        let (yukis, crew, own) = ("d:yuki", "crew", "d:j1@x|yuki@x");
        // What each says: `None` goes on to Codex.
        for (name, requester, turn, phase, at, says) in [
            (
                "yuki's answer",
                Requester::Owner,
                typed(),
                Phase::Answer,
                yukis,
                None,
            ),
            (
                "yuki's ring note",
                Requester::Owner,
                ring,
                Phase::Answer,
                yukis,
                None,
            ),
            (
                "bob's answer",
                bob.clone(),
                typed(),
                Phase::Answer,
                yukis,
                Some(others),
            ),
            (
                "bob's work",
                bob.clone(),
                typed(),
                work,
                yukis,
                Some(others),
            ),
            (
                "a system answer",
                Requester::System,
                typed(),
                Phase::Answer,
                yukis,
                Some(nobodys),
            ),
            // **Nobody's, in j1's own one-to-one with Yuki, is Yuki's** (deploy's
            // review of #1259): only he and j1 write there -- a review comment
            // on a file j1 sent him, most often.
            (
                "a system answer in yuki's one-to-one",
                Requester::System,
                typed(),
                Phase::Answer,
                own,
                None,
            ),
            (
                "yuki's with a visitor",
                Requester::Owner,
                typed(),
                Phase::Answer,
                crew,
                Some(visiting),
            ),
            (
                "bob's triage",
                bob.clone(),
                typed(),
                triage,
                yukis,
                Some(PASS_TOKEN),
            ),
        ] {
            let mut r = room(&format!(
                "codex-{}",
                name.replace(' ', "-").replace('\'', "")
            ));
            r.conv = ConvId(at.into());
            if at == crew {
                vilago_core::VisitRequests::open(&r.home)
                    .unwrap()
                    .ask(
                        &vilago_core::HumanId("yuki".into()),
                        "crew",
                        "AAAA1111",
                        1,
                        7,
                        "r1",
                    )
                    .unwrap();
            }
            crate::state::save_state(&r.home, &r.st).unwrap();
            // An API key: nothing in it to keep current, so no turn refreshes it.
            let login = r.home.join("codex-auth.json");
            std::fs::write(&login, r#"{"OPENAI_API_KEY":"sk-made-up"}"#).unwrap();
            std::fs::write(
                r.home.join("config.toml"),
                format!(
                    "[providers.cx]\nkind = \"codex\"\nbin = {:?}\ncredentials = {:?}\n",
                    r.home.join("no-codex-here").display().to_string(),
                    login.display().to_string(),
                ),
            )
            .unwrap();
            let tail = r.said("hello");
            let none = AccountMap::new();
            let key = r.inst.key();
            let room = InRoom::read(
                vilago_home::here::Here::new(&r.home, &none, &r.st),
                &r.inst,
                &r.conv,
            )
            .await
            .for_phase(&none, &r.st, &r.inst, &r.conv, &phase)
            .await;
            let out = take_turn(Turn {
                room,
                home: &r.home,
                key: &key,
                conv: &r.conv,
                conv_name: "Yuki",
                turn,
                requester,
                unattended: false,
                tail: &tail,
                offer: false,
                prompt: None,
                phase: phase.clone(),
                activity: Arc::new(std::sync::Mutex::new(vilago_core::activity::State::armed(
                    std::time::Instant::now(),
                    turn_seed(),
                ))),
            })
            .await;
            let declined = |e: &anyhow::Error| {
                e.downcast_ref::<crate::credentials::CodexDeclines>()
                    .map(ToString::to_string)
            };
            match (says, out) {
                (None, Ok(reply)) => panic!("{name}: answered with no codex there: {reply}"),
                (None, Err(e)) => assert!(
                    format!("{e:#}")
                        .contains("the agent binary named in `config.toml` is not there"),
                    "{name}: stopped before starting codex: {e:#}"
                ),
                (Some(PASS_TOKEN), out) => {
                    assert_eq!(out.unwrap_or_else(|e| panic!("{name}: {e:#}")), PASS_TOKEN)
                }
                (Some(s), Ok(reply)) => panic!("{name}: answered {reply:?}, not {s:?}"),
                (Some(s), Err(e)) => {
                    let said =
                        declined(&e).unwrap_or_else(|| panic!("{name}: not declined: {e:#}"));
                    assert!(said.starts_with(s), "{name}: {said}");
                }
            }
        }
    }

    /// **A turn dropped at its ceiling is counted until its ask ends**
    /// (#1110; the final review of 2b-1, I1): the harness stops waiting at
    /// the ceiling, but the ask runs on, and so can the programs it runs.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_dropped_at_its_ceiling_is_counted_until_its_ask_ends() {
        let r = room("counted-past-ceiling");
        let tail = r.said("hello");
        let none = AccountMap::new();
        let key = r.inst.key();
        let instance = key.to_string();
        let elsewhere = vilago_browser::host::turn_key(&instance, "another message");
        let (_h, _registered, asked, go) = holding(&r, &elsewhere);
        let room = InRoom::read(
            vilago_home::here::Here::new(&r.home, &none, &r.st),
            &r.inst,
            &r.conv,
        )
        .await
        .for_phase(&none, &r.st, &r.inst, &r.conv, &Phase::Answer)
        .await;
        let mut turn = Box::pin(take_turn(Turn {
            room,
            home: &r.home,
            key: &key,
            conv: &r.conv,
            conv_name: "Yuki",
            turn: vilago_core::TurnId::generated("test"),
            requester: Requester::Owner,
            unattended: false,
            tail: &tail,
            offer: false,
            prompt: None,
            phase: Phase::Answer,
            activity: Arc::new(std::sync::Mutex::new(vilago_core::activity::State::armed(
                std::time::Instant::now(),
                turn_seed(),
            ))),
        }));
        tokio::select! {
            _ = &mut turn => panic!("the turn ended before its ask was let go"),
            began = tokio::task::spawn_blocking(move || {
                asked.recv_timeout(std::time::Duration::from_secs(20))
            }) => began.unwrap().expect("the ask began"),
        }
        // As the ceiling's timeout does: the wait ends, the ask doesn't.
        drop(turn);
        assert!(
            !vilago_browser::host::only_turn(&r.home, &instance, &elsewhere),
            "still counted while its ask runs"
        );
        go.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !vilago_browser::host::only_turn(&r.home, &instance, &elsewhere) {
            assert!(
                std::time::Instant::now() < deadline,
                "no longer counted once its ask ends"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    /// **A turn that can run a program is counted while it runs** (#1110
    /// LLD §4.2): another turn of the agent then can't take a website login.
    /// A triage isn't counted.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_that_can_run_a_program_is_counted_while_it_runs() {
        let r = room("counted");
        let tail = r.said("hello");
        let none = AccountMap::new();
        let key = r.inst.key();
        let instance = key.to_string();
        let elsewhere = vilago_browser::host::turn_key(&instance, "another message");
        for (name, phase, counted) in [
            ("answer", Phase::Answer, true),
            (
                "triage",
                Phase::Triage {
                    alone: true,
                    opening: true,
                    answered: None,
                },
                false,
            ),
        ] {
            let room = InRoom::read(
                vilago_home::here::Here::new(&r.home, &none, &r.st),
                &r.inst,
                &r.conv,
            )
            .await
            .for_phase(&none, &r.st, &r.inst, &r.conv, &phase)
            .await;
            let t = Turn {
                room,
                home: &r.home,
                key: &key,
                conv: &r.conv,
                conv_name: "Yuki",
                turn: vilago_core::TurnId::generated("test"),
                requester: Requester::Owner,
                unattended: false,
                tail: &tail,
                offer: false,
                prompt: None,
                phase: phase.clone(),
                activity: Arc::new(std::sync::Mutex::new(vilago_core::activity::State::armed(
                    std::time::Instant::now(),
                    turn_seed(),
                ))),
            };
            let running = running_turn(&t);
            assert_eq!(running.is_some(), counted, "{name}");
            assert_eq!(
                vilago_browser::host::only_turn(&r.home, &instance, &elsewhere),
                !counted,
                "{name}"
            );
            drop(running);
            assert!(vilago_browser::host::only_turn(
                &r.home, &instance, &elsewhere
            ));
        }
    }

    /// A routed runtime whose model has a window (#540): it answers a summary
    /// with "the gist", refuses any other ask whose conversation is over
    /// `refuse_over` bytes as a provider would, and records the size of each
    /// ask it was not refused.
    struct Windowed {
        window: Option<vilago_core::Window>,
        refuse_over: usize,
        answered: std::sync::Mutex<Vec<usize>>,
        refused: std::sync::atomic::AtomicUsize,
        summaries: std::sync::atomic::AtomicUsize,
    }

    impl Windowed {
        fn new(window: Option<vilago_core::Window>, refuse_over: usize) -> Self {
            Windowed {
                window,
                refuse_over,
                answered: Default::default(),
                refused: Default::default(),
                summaries: Default::default(),
            }
        }
    }

    impl vilago_core::Runtime for Windowed {
        fn name(&self) -> &str {
            "windowed"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn window(&self) -> Option<vilago_core::Window> {
            self.window
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            use std::sync::atomic::Ordering::SeqCst;
            if ask.system == crate::turn_routed::SUMMARY_PROMPT {
                self.summaries.fetch_add(1, SeqCst);
                return Ok(vilago_core::Answer {
                    text: "the gist".into(),
                    added: vec![],
                    handle: None,
                    usage: None,
                    tool_calls: 0,
                });
            }
            let size: usize = ask
                .conversation
                .iter()
                .map(vilago_core::history::weight)
                .sum();
            if size > self.refuse_over {
                self.refused.fetch_add(1, SeqCst);
                return Err(anyhow::Error::new(vilago_core::TooMuchContext(
                    "400: this request exceeds the maximum context length".into(),
                )));
            }
            self.answered.lock().unwrap().push(size);
            Ok(vilago_core::Answer {
                text: "answered".into(),
                added: vec![
                    vilago_core::history::Entry::user(ask.message),
                    vilago_core::history::Entry::assistant("answered"),
                ],
                handle: None,
                usage: None,
                tool_calls: 0,
            })
        }
    }

    impl Room {
        /// A stored conversation of `n` entries of about 10 KB each.
        fn holding(&self, n: usize) -> PathBuf {
            let path = vilago_core::history::History::path_for(
                &instance_dir(&self.home, &self.inst.key()),
                &self.conv,
                Phase::Answer.history_name().expect("an answer keeps one"),
            );
            let (mut h, _) = vilago_core::history::History::open(path.clone()).unwrap();
            h.append((0..n).map(|i| {
                vilago_core::history::Entry::user(format!("old {i} {}", "x".repeat(10_000)))
            }))
            .unwrap();
            path
        }
    }

    /// 200,000 tokens, so 183,616 may be used: 75% of that is about 496 KB,
    /// all of it about 661 KB, and 20,000 tokens (72 KB) are kept.
    const WINDOW: vilago_core::Window = vilago_core::Window {
        context: 200_000,
        max_output: Some(32_000),
    };

    /// **Past 75% after a turn, the conversation is compacted off the reply
    /// path** (#540): the turn answers, then the head becomes a summary, the
    /// newest stays word for word, and the head is archived.
    #[tokio::test(flavor = "multi_thread")]
    async fn past_three_quarters_a_conversation_is_compacted_after_the_turn() {
        let r = room("compact-after");
        let path = r.holding(52);
        let rt = Arc::new(Windowed::new(Some(WINDOW), usize::MAX));
        let tail = r.said("one more");
        assert_eq!(r.turn(&tail, rt.clone()).await.unwrap(), "answered");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !r.stored()[0].is_summary(crate::turn_routed::SUMMARY_HEADER) {
            assert!(std::time::Instant::now() < deadline, "never compacted");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let now = r.stored();
        assert!(now[0].content.ends_with("the gist"));
        assert_eq!(now.last().unwrap().content, "answered", "the turn is kept");
        assert!(now.len() < 12, "the newest few are kept: {}", now.len());
        let archived =
            vilago_core::history::History::open(vilago_core::history::History::archive_path(&path))
                .unwrap()
                .0;
        assert_eq!(archived.entries().len() + now.len() - 1, 54, "nothing lost");
        assert_eq!(rt.refused.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// **Waits until nothing the turn spawned holds `rt`** (#683). A
    /// compaction or a summary after the turn is spawned with a clone of the
    /// runtime and drops it when it ends, so one holder means none was spawned
    /// or all have finished. A fixed 300 ms passed whether or not one was
    /// still running.
    async fn settled(rt: &Arc<Windowed>, tag: &str) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while Arc::strong_count(rt) > 1 {
            assert!(
                std::time::Instant::now() < until,
                "{tag}: what the turn spawned never ended"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// **The window a routed turn assumes when nothing gives one** (#2188),
    /// written out here so that a change to `FALLBACK_WINDOW` shows in these
    /// tests: 128,000 tokens, so 111,616 may be used. 75% of that is about
    /// 301 KB, all of it about 402 KB.
    const ASSUMED: vilago_core::Window = vilago_core::Window {
        context: 128_000,
        max_output: None,
    };

    /// **Under 75% of the window that applies, nothing is compacted** (#540):
    /// the model's own, and with none known the assumed one (#2188), as today.
    #[tokio::test(flavor = "multi_thread")]
    async fn under_three_quarters_of_the_window_that_applies_nothing_is_compacted() {
        for (tag, window, n) in [("under", Some(WINDOW), 30), ("no-window", None, 20)] {
            let r = room(tag);
            let path = r.holding(n);
            let before = std::fs::read(&path).unwrap();
            let rt = Arc::new(Windowed::new(window, usize::MAX));
            let tail = r.said("one more");
            r.turn(&tail, rt.clone()).await.unwrap();
            settled(&rt, tag).await;
            let after = std::fs::read(&path).unwrap();
            assert!(after.starts_with(&before), "{tag}: only appended to");
            assert_eq!(r.stored().len(), n + 2, "{tag}");
            assert_eq!(
                rt.summaries.load(std::sync::atomic::Ordering::SeqCst),
                0,
                "{tag}"
            );
            assert!(
                !vilago_core::history::History::archive_path(&path).exists(),
                "{tag}: nothing archived"
            );
        }
    }

    /// **With no window known, a conversation past 75% of the assumed one is
    /// compacted after the turn** (#2188), as it is with a listed window: the
    /// turn answers, then the head becomes a summary.
    #[tokio::test(flavor = "multi_thread")]
    async fn with_no_window_past_three_quarters_of_the_assumed_one_a_conversation_is_compacted_after_the_turn(
    ) {
        let r = room("no-window-after");
        let path = r.holding(34);
        let rt = Arc::new(Windowed::new(None, usize::MAX));
        let tail = r.said("one more");
        assert_eq!(r.turn(&tail, rt.clone()).await.unwrap(), "answered");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !r.stored()[0].is_summary(crate::turn_routed::SUMMARY_HEADER) {
            assert!(std::time::Instant::now() < deadline, "never compacted");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let now = r.stored();
        assert_eq!(now.last().unwrap().content, "answered", "the turn is kept");
        let archived =
            vilago_core::history::History::open(vilago_core::history::History::archive_path(&path))
                .unwrap()
                .0;
        assert_eq!(archived.entries().len() + now.len() - 1, 36, "nothing lost");
        assert_eq!(rt.refused.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// **With no window known, a conversation that wouldn't fit the assumed
    /// one is compacted before the request** (#2188): the provider is never
    /// asked the whole of it, and nothing is dropped.
    #[tokio::test(flavor = "multi_thread")]
    async fn with_no_window_a_conversation_over_the_assumed_one_is_compacted_before_the_request() {
        let r = room("no-window-before");
        r.holding(50);
        // Refuses what would not fit the assumed window: over usable, in bytes.
        let limit = (crate::turn_routed::usable(ASSUMED) * 36 / 10) as usize;
        let rt = Arc::new(Windowed::new(None, limit));
        let tail = r.said("one more");
        assert_eq!(r.turn(&tail, rt.clone()).await.unwrap(), "answered");
        use std::sync::atomic::Ordering::SeqCst;
        assert_eq!(rt.refused.load(SeqCst), 0, "never refused");
        assert_eq!(rt.summaries.load(SeqCst), 1, "summarised once, before");
        let sent = rt.answered.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        assert!(sent[0] < 100_000, "the compacted one: {} bytes", sent[0]);
        assert!(r.stored()[0].is_summary(crate::turn_routed::SUMMARY_HEADER));
    }

    /// **A listed window always wins over the assumed one** (#2188), in both
    /// directions: a bigger one leaves a conversation that is past 75% of the
    /// assumed window alone, and a smaller one compacts a conversation the
    /// assumed window would have left.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_listed_window_wins_over_the_assumed_one() {
        use std::sync::atomic::Ordering::SeqCst;
        // 1,000,000 tokens: 500 KB is nowhere near 75% of it.
        let big = vilago_core::Window {
            context: 1_000_000,
            max_output: Some(32_000),
        };
        let r = room("listed-bigger");
        let path = r.holding(50);
        let rt = Arc::new(Windowed::new(Some(big), usize::MAX));
        let tail = r.said("one more");
        r.turn(&tail, rt.clone()).await.unwrap();
        settled(&rt, "bigger").await;
        assert_eq!(rt.summaries.load(SeqCst), 0, "bigger: compacted");
        assert_eq!(r.stored().len(), 52, "bigger");
        assert!(!vilago_core::history::History::archive_path(&path).exists());

        // 64,000 tokens, so 48,000 may be used: 200 KB is over all of it,
        // and well under 75% of the assumed window's.
        let small = vilago_core::Window {
            context: 64_000,
            max_output: None,
        };
        let r = room("listed-smaller");
        r.holding(20);
        let rt = Arc::new(Windowed::new(Some(small), usize::MAX));
        let tail = r.said("one more");
        r.turn(&tail, rt.clone()).await.unwrap();
        settled(&rt, "smaller").await;
        assert!(rt.summaries.load(SeqCst) >= 1, "smaller: not compacted");
        assert!(r.stored()[0].is_summary(crate::turn_routed::SUMMARY_HEADER));
    }

    /// **The assumed window is the one the tests above write out, and only a
    /// runtime the harness keeps the conversation of is given it** (#2188): a
    /// spawned runtime compacts its own, and has no window of the harness's.
    #[test]
    fn the_assumed_window_is_128k_and_only_a_routed_runtime_has_it() {
        assert_eq!(crate::turn_routed::FALLBACK_WINDOW, ASSUMED);
        let routed = Windowed::new(None, usize::MAX);
        assert_eq!(crate::turn_routed::window_of(&routed), Some(ASSUMED));
        let listed = Windowed::new(Some(WINDOW), usize::MAX);
        assert_eq!(crate::turn_routed::window_of(&listed), Some(WINDOW));
        // A runtime that keeps its own conversation: no window.
        let spawned = vilago_core::Fake::new("ok", vilago_core::Continuity::Runtime);
        assert_eq!(crate::turn_routed::window_of(&spawned), None);
    }

    /// **A conversation that no longer fits is compacted before the request**
    /// (#540) -- what a switch to a smaller window leaves -- so the provider
    /// never refuses it: the one ask is sent the compacted conversation.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_conversation_that_no_longer_fits_is_compacted_before_the_request() {
        let r = room("compact-before");
        r.holding(70);
        // Refuses what would not fit this model: over usable, in bytes.
        let limit = (crate::turn_routed::usable(WINDOW) * 36 / 10) as usize;
        let rt = Arc::new(Windowed::new(Some(WINDOW), limit));
        let tail = r.said("one more");
        assert_eq!(r.turn(&tail, rt.clone()).await.unwrap(), "answered");
        use std::sync::atomic::Ordering::SeqCst;
        assert_eq!(rt.refused.load(SeqCst), 0, "never refused");
        assert_eq!(rt.summaries.load(SeqCst), 1, "summarised once, before");
        let sent = rt.answered.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        assert!(
            sent[0] < 100_000,
            "the compacted conversation: {} bytes",
            sent[0]
        );
        assert!(r.stored()[0].is_summary(crate::turn_routed::SUMMARY_HEADER));
    }

    /// **A turn past its deadline compacts nothing and asks nothing**
    /// (#1519 B3): the compaction before the request is a model's summary,
    /// and the request after it the whole context, both paid for and read by
    /// nobody once the harness has stopped waiting.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_past_its_deadline_compacts_and_asks_nothing() {
        let r = room("compact-closed");
        r.holding(70);
        let limit = (crate::turn_routed::usable(WINDOW) * 36 / 10) as usize;
        let rt = Arc::new(Windowed::new(Some(WINDOW), limit));
        let tail = r.said("one more");
        let past = std::time::Instant::now() - std::time::Duration::from_secs(1);
        let out = TURN_DEADLINE.scope(past, r.turn(&tail, rt.clone())).await;
        assert!(out.is_err(), "{out:?}");
        use std::sync::atomic::Ordering::SeqCst;
        assert_eq!(rt.summaries.load(SeqCst), 0, "a summary was asked for");
        assert_eq!(rt.refused.load(SeqCst), 0);
        assert!(rt.answered.lock().unwrap().is_empty(), "it was asked");
    }

    /// A shared runtime reports its model's window: the turn holds an `Arc`,
    /// and a default of `None` there would switch the fit check off silently.
    #[test]
    fn a_shared_runtime_reports_its_window() {
        let rt: Arc<dyn vilago_core::Runtime + Send + Sync> =
            Arc::new(Windowed::new(Some(WINDOW), 0));
        // Called through the `Arc` impl itself, not by deref to the inner one.
        assert_eq!(vilago_core::Runtime::window(&rt), Some(WINDOW));
        let twice = Arc::new(rt.clone());
        assert_eq!(vilago_core::Runtime::window(&twice), Some(WINDOW));
    }

    /// **The rows step runs on `[rows]`'s model, through the real dispatch**
    /// (#544): with the agent on `main` and `[rows]` naming `cheap`, the rows
    /// step reaches `cheap` asking for `small`, and an answer turn reaches
    /// `main` asking for the agent's own `big`.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_rows_step_runs_on_the_rows_model_and_nothing_else_does() {
        let r = room("rows-model");
        let (main_url, main_seen) = super::a_routed_turns_model_facts::stand_in();
        let (cheap_url, cheap_seen) = super::a_routed_turns_model_facts::stand_in();
        std::fs::write(
            r.home.join("config.toml"),
            format!(
                "[agents]\n\"j1\" = \"main\"\n\n\
                 [providers.main]\nkind = \"openai-compatible\"\nbase_url = \"{main_url}\"\nmodel = \"big\"\n\n\
                 [providers.cheap]\nkind = \"openai-compatible\"\nbase_url = \"{cheap_url}\"\nmodel = \"unused\"\n\n\
                 [rows]\nprovider = \"cheap\"\nmodel = \"small\"\n"
            ),
        )
        .unwrap();
        crate::state::save_state(&r.home, &r.st).unwrap();
        let tail = r.said("please fix the build");
        let none = AccountMap::new();
        let key = r.inst.key();
        for phase in [Phase::Rows, Phase::Answer] {
            let room = InRoom::read(
                vilago_home::here::Here::new(&r.home, &none, &r.st),
                &r.inst,
                &r.conv,
            )
            .await
            .for_phase(&none, &r.st, &r.inst, &r.conv, &phase)
            .await;
            crate::turn::take_turn(Turn {
                room,
                home: &r.home,
                key: &key,
                conv: &r.conv,
                conv_name: "Yuki",
                turn: vilago_core::TurnId::generated("test"),
                requester: Requester::Owner,
                unattended: false,
                tail: &tail,
                offer: false,
                prompt: matches!(phase, Phase::Rows).then(|| "any rows here?".to_string()),
                phase,
                activity: Arc::new(std::sync::Mutex::new(vilago_core::activity::State::armed(
                    std::time::Instant::now(),
                    turn_seed(),
                ))),
            })
            .await
            .unwrap();
        }
        let cheap = cheap_seen.lock().unwrap().clone();
        let main = main_seen.lock().unwrap().clone();
        assert_eq!(cheap.len(), 1, "the rows step, and only it");
        assert_eq!(cheap[0]["model"], "small");
        assert!(cheap[0].get("reasoning_effort").is_none());
        assert_eq!(main.len(), 1, "the answer turn");
        assert_eq!(main[0]["model"], "big");
    }
}

/// **A routed turn's adapter is built with what `models.json` says of its
/// model** (#539), under the provider's payer.
#[cfg(test)]
mod a_routed_turns_model_facts {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use vilago_core::Runtime as _;

    /// A stand-in chat-completions endpoint that answers "ok" and keeps each
    /// request body.
    pub(super) fn stand_in() -> (
        String,
        std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    ) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", l.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        std::thread::spawn(move || {
            for stream in l.incoming() {
                let Ok(mut s) = stream else { break };
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut len = 0usize;
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let t = line.trim_end().to_ascii_lowercase();
                    if t.is_empty() {
                        break;
                    }
                    if let Some(v) = t.strip_prefix("content-length: ") {
                        len = v.parse().unwrap_or(0);
                    }
                }
                let mut buf = vec![0u8; len];
                r.read_exact(&mut buf).ok();
                if let Ok(v) = serde_json::from_slice(&buf) {
                    sink.lock().unwrap().push(v);
                }
                let body =
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n";
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (url, seen)
    }

    /// Sam's own `own` lists `m` as reading text only; the install's `own`
    /// lists it as reading pictures. Sam's turn is told in words, the
    /// install's is sent the picture -- so the payer's list is the one read.
    #[test]
    fn a_picture_reaches_a_text_only_model_as_words_under_its_payers_list() {
        let home = vilago_core::test_support::scratch("routed-facts");
        let sam = vilago_core::HumanId("sam".into());
        let m = |input: &[&str]| efforts::Listed {
            id: "m".into(),
            input: Some(input.iter().map(|s| s.to_string()).collect()),
            ..Default::default()
        };
        crate::catalogues::record(
            &home,
            &crate::catalogues::key(Some(&sam), "own"),
            vec![efforts::Listed {
                context: Some(64_000),
                max_output: Some(8_000),
                ..m(&["text"])
            }],
            1,
        )
        .unwrap();
        crate::catalogues::record(
            &home,
            &crate::catalogues::key(None, "own"),
            vec![m(&["text", "image"])],
            1,
        )
        .unwrap();
        let picture = vilago_core::Seen {
            media_type: "image/png".into(),
            base64: "iVBORw0KGgo=".into(),
            name: "p.png".into(),
        };
        let sent = |owner: Option<&vilago_core::HumanId>| {
            let (url, seen) = stand_in();
            let rt = routed_runtime(
                &home,
                owner,
                "own".into(),
                url,
                Some("k".into()),
                "m".into(),
                None,
                None,
            )
            .unwrap();
            rt.ask(vilago_core::Ask {
                conversation: &[],
                system: "s",
                message: "look",
                history: &[],
                handle: None,
                tools: &vilago_core::NoTools,
                images: std::slice::from_ref(&picture),
                tool_budget: 2,
                work_turn: false,
            })
            .unwrap();
            let got = seen.lock().unwrap()[0]["messages"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()
                .clone();
            got
        };
        // **And its window** (#540): what the fit check reads, from the same
        // entry; none for an entry that gives no window.
        let window = |owner| {
            vilago_core::Runtime::window(
                &routed_runtime(
                    &home,
                    owner,
                    "own".into(),
                    "http://127.0.0.1:9/v1".into(),
                    None,
                    "m".into(),
                    None,
                    None,
                )
                .unwrap(),
            )
        };
        assert_eq!(
            window(Some(&sam)),
            Some(vilago_core::Window {
                context: 64_000,
                max_output: Some(8_000)
            })
        );
        assert_eq!(window(None), None);
        // **A provider's own `context` where the list gives none** (#592),
        // and never over a window the list does give.
        let with_context = |owner| {
            vilago_core::Runtime::window(
                &routed_runtime(
                    &home,
                    owner,
                    "own".into(),
                    "http://127.0.0.1:9/v1".into(),
                    None,
                    "m".into(),
                    None,
                    Some(8_192),
                )
                .unwrap(),
            )
        };
        assert_eq!(
            with_context(None),
            Some(vilago_core::Window {
                context: 8_192,
                max_output: None
            }),
            "no listed window: the provider's context"
        );
        assert_eq!(
            with_context(Some(&sam)),
            Some(vilago_core::Window {
                context: 64_000,
                max_output: Some(8_000)
            }),
            "a listed window wins"
        );
        let sams = sent(Some(&sam));
        assert_eq!(
            sams["content"], "look\n\n(a picture was sent here; m cannot see pictures)",
            "{sams}"
        );
        let installs = sent(None);
        assert_eq!(installs["content"][1]["type"], "image_url", "{installs}");
    }
}

#[cfg(test)]
mod dev_nodes {
    use super::*;

    #[test]
    fn the_dev_nodes_the_harness_grants_can_actually_be_granted() {
        // Uses DEV_NODES itself, not a copy: the defect this catches was a
        // grant the harness makes and no test made. Landlock refuses
        // directory-only rights on a device node with EINVAL, so narrowing
        // /dev from the tree to its nodes failed at EVERY spawn --
        // `add_rule "/dev/null" failed: Invalid argument (os error 22)`.
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        let dir = vilago_core::test_support::scratch_root()
            .join(format!("vilago-dev-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut sb = vilago_sandbox::Sandbox::new()
            .rw(&dir)
            .ro("/usr")
            .ro("/etc");
        if std::path::Path::new("/lib64").exists() {
            sb = sb.ro("/lib64");
        }
        let mut granted = 0;
        for p in DEV_NODES {
            if std::path::Path::new(p).exists() {
                granted += 1;
                sb = sb.rw(p);
            }
        }
        assert!(
            granted >= 5,
            "only {granted} of the dev nodes exist -- the list is wrong"
        );
        let sb = sb
            .build()
            .expect("the harness's own device grants must not be refused");

        let mut c = std::process::Command::new("/usr/bin/bash");
        c.arg("-c")
            .arg(
                "echo x > /dev/null && head -c4 /dev/urandom > /dev/null && echo DEV-OK; \
                  echo leak > /dev/shm/vilago-probe 2>&1 || echo SHM-DENIED",
            )
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        sb.confine(&mut c);
        let out = c.output().expect("spawn");
        let got = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(got.contains("DEV-OK"), "granted nodes must work: {got}");
        // And the whole reason for granting nodes rather than the tree.
        assert!(
            got.contains("SHM-DENIED") || got.contains("Permission denied"),
            "/dev/shm is a cross-agent channel and must stay closed: {got}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// **One Rust for every agent** (#869): an agent's command in a checkout whose
/// `rust-toolchain.toml` asks for `stable` runs the shared toolchain, with
/// nothing downloaded into its workspace. Run on the toolchain this test
/// process has (the gate image's), granted read-only by Landlock as a turn's
/// is -- so a rustup that needed to write its home would fail here.
#[cfg(test)]
mod one_rust_for_every_agent {
    use crate::hermetic::Install;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_checkout_asking_for_stable_downloads_nothing_into_the_workspace() {
        if !crate::fake_cli::confinable() {
            return;
        }
        let Some(rust) = vilago_core::mise::rust_homes() else {
            eprintln!("no rustup toolchain in this test process; nothing to check");
            return;
        };
        let i = Install::new("one-rust", &[("yuki", &["r1"])]).await;
        let (inst, _) = i.agent("r1");
        let yuki = vilago_core::HumanId("yuki".into());
        let installs = vilago_core::Installs::open(&i.home).unwrap();
        let p = installs
            .propose_for(
                &yuki,
                &inst.agent,
                &vilago_core::ConvId("d:r1".into()),
                &vilago_core::TurnId::message("m"),
                "rust",
                "1.99.0",
                "core:rust",
                None,
            )
            .unwrap();
        installs.asked(p.seq, 1).unwrap();
        let req = installs.answer(p.seq, &yuki, true).unwrap().unwrap();
        installs
            .installed_ok(req.request, "rust", "1.99.0")
            .unwrap();
        assert!(
            crate::turn::shared_rust(&i.home).is_some(),
            "rust was asked for"
        );

        let ws = crate::state::instance_dir(&i.home, &inst.key()).join("workspace");
        std::fs::create_dir_all(ws.join("proj")).unwrap();
        std::fs::write(
            ws.join("proj/rust-toolchain.toml"),
            "[toolchain]\nchannel = \"stable\"\n",
        )
        .unwrap();
        let c = i.tool_ctx(
            "r1",
            vilago_tools::Requester::Owner,
            &vilago_core::ConvId("d:r1".into()),
            None,
        );
        let out = tokio::task::block_in_place(|| {
            vilago_tools::Registry::standard().call(
                &c,
                "run",
                &serde_json::json!({"command": "cd proj && cargo --version && echo \"jobs=$CARGO_BUILD_JOBS\""}),
            )
        });
        assert!(out.text().contains("cargo 1."), "{}", out.text());
        assert!(out.text().contains("jobs=4"), "{}", out.text());
        assert!(
            !ws.join(".rustup").exists(),
            "a toolchain was downloaded into the workspace: {}",
            out.text()
        );
        assert!(
            !ws.join(".cargo").exists(),
            "the registry is the person's, not the agent's"
        );
        let env: std::collections::BTreeMap<String, String> =
            c.for_a_command().environment.iter().cloned().collect();
        assert_eq!(env["RUSTUP_TOOLCHAIN"], rust.toolchain);
        assert_eq!(
            std::path::PathBuf::from(&env["CARGO_HOME"]),
            crate::config::Config::cargo_home(&i.home, "yuki")
        );

        // **A turn Yuki didn't ask for has no cargo home of his** (#1919): the
        // same Rust, and cargo making its own in `$HOME/.cargo`, its own
        // folder, where it builds.
        let bobs = i.tool_ctx(
            "r1",
            vilago_tools::Requester::Other {
                address: "bob@x".into(),
                party: None,
            },
            &vilago_core::ConvId("crew".into()),
            None,
        );
        let env: std::collections::BTreeMap<String, String> =
            bobs.for_a_command().environment.iter().cloned().collect();
        assert!(!env.contains_key("CARGO_HOME"), "{env:?}");
        assert_eq!(env["RUSTUP_TOOLCHAIN"], rust.toolchain);
        std::fs::create_dir_all(&bobs.room).unwrap();
        let built = tokio::task::block_in_place(|| {
            vilago_tools::Registry::standard().call(
                &bobs,
                "run",
                &serde_json::json!({
                    "command": "cargo new --vcs none --quiet built && cd built && cargo build --offline --quiet && ./target/debug/built",
                    "shared": true,
                }),
            )
        });
        assert!(built.text().contains("Hello, world!"), "{}", built.text());
    }

    /// **Nobody asked for rust: nothing Rust is handed over** -- an install does
    /// not give agents the harness user's own toolchain unasked. The build cap
    /// is there either way.
    #[tokio::test(flavor = "multi_thread")]
    async fn without_rust_asked_for_no_toolchain_is_handed_over() {
        let i = Install::new("no-rust", &[("yuki", &["r2"])]).await;
        assert!(crate::turn::shared_rust(&i.home).is_none());
        let c = i.tool_ctx(
            "r2",
            vilago_tools::Requester::Owner,
            &vilago_core::ConvId("d:r2".into()),
            None,
        );
        let env: std::collections::BTreeMap<String, String> =
            c.for_a_command().environment.iter().cloned().collect();
        assert!(!env.contains_key("RUSTUP_HOME"), "{env:?}");
        assert_eq!(env["CARGO_BUILD_JOBS"], "4");
    }
}

/// **A recorded tool whose files are gone is installed again; one that is
/// there is left alone** (#869), against a stand-in mise.
#[cfg(test)]
mod lost_tools {
    fn stand_in_mise(dir: &std::path::Path) -> std::path::PathBuf {
        let script = format!(
            r#"#!/usr/bin/env bash
set -euo pipefail
ROOT="{root}"
echo "$*" >> "$ROOT/mise.log"
cmd="$1"; shift
case "$cmd" in
  bin-paths) d="$ROOT/installs/$1"; [ -d "$d" ] && echo "$d" || true ;;
  install) shift; d="$ROOT/installs/$1"; [ -f "$ROOT/broken" ] && {{ echo "mise ERROR Failed to install $1: no asset" >&2; exit 1; }}; mkdir -p "$d" ;;
  *) echo "unexpected mise call: $cmd $*" >&2; exit 2 ;;
esac
"#,
            root = dir.display()
        );
        let mise = dir.join("mise");
        vilago_core::test_support::write_script(&mise, &script).unwrap();
        mise
    }

    fn installed(home: &std::path::Path, tool: &str, version: &str) {
        let yuki = vilago_core::HumanId("yuki".into());
        let s = vilago_core::Installs::open(home).unwrap();
        let p = s
            .propose_for(
                &yuki,
                &vilago_core::AgentId("j1".into()),
                &vilago_core::ConvId("d:j1".into()),
                &vilago_core::TurnId::message("m"),
                tool,
                version,
                &format!("core:{tool}"),
                None,
            )
            .unwrap();
        s.asked(p.seq, 1).unwrap();
        let req = s.answer(p.seq, &yuki, true).unwrap().unwrap();
        s.installed_ok(req.request, tool, version).unwrap();
    }

    #[test]
    fn a_lost_tool_is_installed_again_and_a_present_one_is_not() {
        let home = vilago_core::test_support::scratch("lost-tools");
        let mise = stand_in_mise(&home);
        installed(&home, "rust", "1.99.0");
        installed(&home, "go", "1.27.1");
        std::fs::create_dir_all(home.join("installs/go@1.27.1")).unwrap();

        let said = super::reinstall_lost_tools(&home, &mise);
        assert_eq!(said, vec!["rust@1.99.0 is installed again".to_string()]);
        let log = std::fs::read_to_string(home.join("mise.log")).unwrap();
        assert!(log.contains("install --yes rust@1.99.0"), "{log}");
        assert!(
            !log.contains("install --yes go"),
            "a present tool was installed again: {log}"
        );

        // Nothing lost: nothing installed.
        assert!(super::reinstall_lost_tools(&home, &mise).is_empty());
    }

    #[test]
    fn a_reinstall_that_fails_is_said_and_stops_nothing() {
        let home = vilago_core::test_support::scratch("lost-tools-fail");
        let mise = stand_in_mise(&home);
        installed(&home, "rust", "1.99.0");
        installed(&home, "go", "1.27.1");
        std::fs::write(home.join("broken"), "").unwrap();
        let said = super::reinstall_lost_tools(&home, &mise);
        assert_eq!(said.len(), 2, "both were tried: {said:?}");
        assert!(said[0].contains("could not be installed again"), "{said:?}");
        // **mise's words come last**: what follows them would read as theirs.
        for l in said.iter().flat_map(|s| s.split('\n')) {
            if l.starts_with("  > ") {
                assert!(
                    l.ends_with(": no asset"),
                    "the harness's words in mise's quote: {said:?}"
                );
            }
        }
    }
}

/// **An existing agent keeps what it runs on when the last choice moves**
/// (#996 review): an agent with nothing recorded runs on its person's last
/// choice, so it is recorded on it first.
#[cfg(test)]
mod remembering_a_provider {
    use super::*;
    use crate::state::{Assignment, State};

    #[test]
    fn an_unrecorded_agent_keeps_the_last_choice_it_runs_on() {
        let mut st = State::default();
        let yuki = st.registry.add_human("yuki", "Yuki", "yuki@x");
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        st.registry.add_instance(&yuki, "j2", 2, "j2@x");
        let was = Assignment {
            provider: "claude-yuki".into(),
            model: Some("sonnet".into()),
        };
        st.providers.last.insert("yuki".into(), was.clone());
        remember_provider(
            &mut st,
            &InstanceKey::new("yuki", "j2"),
            Assignment {
                provider: "openrouter-yuki".into(),
                model: None,
            },
        );
        assert_eq!(
            st.providers.agents.get("yuki/j1"),
            Some(&was),
            "j1 stays where it was"
        );
        assert_eq!(st.providers.last["yuki"].provider, "openrouter-yuki");
        assert_eq!(st.providers.agents["yuki/j2"].provider, "openrouter-yuki");
    }
}

/// **What a work turn stopped at its ceiling says** (#1802 item 4).
#[cfg(test)]
mod a_work_turns_ceiling {
    /// **Plainly what happens to the row** (#1816): it stays the agent's
    /// and carries on by itself, and the work goes on in it, not in a new
    /// row.
    #[test]
    fn a_ceiling_stop_says_the_row_stays_and_how_it_carries_on() {
        let said = super::work_ceiling_said(
            "yuki/j9",
            std::time::Duration::from_secs(3 * 3600),
            &vilago_core::TaskId("t7719".into()),
        );
        assert!(
            said.starts_with(
                "yuki/j9 reached the 3-hour limit for one turn on t7719 and was stopped."
            ),
            "{said}"
        );
        for part in [
            "The row stays yuki/j9's, Claimed, and carries on by itself",
            "its next turn picks up from its notes, up to 3 times, and then it waits for its person",
            "Don't raise a new row for the same work.",
        ] {
            assert!(said.contains(part), "{part}: {said}");
        }
    }
}
