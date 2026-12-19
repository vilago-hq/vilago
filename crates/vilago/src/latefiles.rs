//! **A message whose file is still on its way waits for it** (#832).
//!
//! dc-core sends a file over 140,000 bytes as two messages: a pre-message with
//! the words and the file's name and size, then the file. A file that lands
//! after `fetch_if_stubbed`'s eight seconds used to reach a turn as the words
//! alone, and nothing noticed the file when it came. MEASURED on base,
//! 2026-10-09: Yuki's 8.9 MB PDF to j1 was recorded with no file part, and j1
//! went to work without it.
//!
//! **Yuki, 2026-10-09: "Wait, then answer."** The message is recorded at once,
//! its file part `AwaitingDownload`; a ⏳ goes on it; and its turn waits:
//! - **the file lands**: it is copied and noted (`note_it_arrived`), the ⏳
//!   comes down, and the turn runs with the file in hand;
//! - **ten minutes pass first**: the turn runs anyway, told the file has not
//!   arrived, so the person hears that rather than nothing.
//!
//! **What is held is written down** (`late-files.json`), so a restart while a
//! message waits still answers it. The tick looks at every held message once
//! a minute: it notes a file that landed while nothing was listening, and
//! lets go of one whose ten minutes are up.
//!
//! **At most once.** A held message is TAKEN from the store before its turn
//! is queued, so the arrival and the tick cannot both answer it, and a stop
//! during that turn does not answer it again.

use crate::accounts::AccountMap;
use crate::cli::Lanes;
use crate::dc::Context;
use crate::dc::DownloadState;
use crate::dc::Message;
use crate::dc::MsgId;
use crate::media::media_kind;
use crate::media::ARRIVAL_LOOKBACK;
use crate::serve::Queues;
use crate::state::State;
use anyhow::Result;
use std::collections::BTreeMap;
use std::path::Path;
use vilago_core::json;
use vilago_core::Actor;
use vilago_core::ConvId;
use vilago_core::EventKind;
use vilago_core::Readiness;
use vilago_core::Timeline;

/// How long a turn waits for its file (Yuki, 2026-10-09).
pub(crate) const WAIT_FOR_A_LATE_FILE: u64 = 10 * 60;

/// What a waiting message wears, from the account that holds it.
pub(crate) const WAITING: &str = "⏳";

/// Why a held message's turn runs now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Resume {
    /// Its file landed, and has been noted.
    Arrived,
    /// Ten minutes passed first.
    GaveUp,
    /// Its provider's hold was released (#957 PR 2): it wore no ⏳.
    Released,
}

/// One message waiting for its file: the copy that claimed it, and when to
/// stop waiting.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Held {
    pub(crate) account: u32,
    pub(crate) msg: u32,
    pub(crate) until: u64,
}

/// Held messages by Message-ID, the one name every account's copy shares.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Waiting {
    #[serde(default)]
    pub(crate) messages: BTreeMap<String, Held>,
}

pub(crate) fn late_files(home: &Path) -> json::Store<Waiting> {
    json::Store::new(home.join("late-files.json"))
}

/// **Hold a message's turn for its file.** Called by the copy that claimed
/// it, after the message is recorded.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn hold(
    home: &Path,
    agent: &Context,
    account: u32,
    msg_id: MsgId,
    rfc724: &str,
    timeline: &Timeline,
    conv: &ConvId,
    now: u64,
) -> Result<()> {
    let held = Held {
        account,
        msg: msg_id.to_u32(),
        until: now + WAIT_FOR_A_LATE_FILE,
    };
    late_files(home).update(|w| {
        w.messages.insert(rfc724.to_string(), held);
    })?;
    timeline.append(
        Actor::Harness,
        None,
        EventKind::Decision {
            what: format!("waiting for a file in {conv}"),
            reason: "the message came before its file, so its turn waits for the file, \
                     for up to ten minutes (#832)"
                .into(),
        },
    )?;
    // Best effort: the wait is real whether or not the person can see it.
    if let Err(e) = crate::dc::send_reaction(agent, msg_id, WAITING).await {
        eprintln!("vilago: could not show that {rfc724} waits for its file: {e:#}");
    }
    println!("vilago: {rfc724} waits for its file");
    Ok(())
}

/// **The turn a held message was waiting for, starting.** The ⏳ comes down,
/// and a turn that runs without its file says so in the record.
pub(crate) async fn resumed(
    agent: &Context,
    msg_id: MsgId,
    timeline: &Timeline,
    conv: &ConvId,
    why: Resume,
) {
    if why == Resume::Released {
        return;
    }
    if let Err(e) = crate::dc::send_reaction(agent, msg_id, "").await {
        eprintln!("vilago: could not take the {WAITING} down on {msg_id}: {e:#}");
    }
    if why == Resume::GaveUp {
        if let Err(e) = timeline.append(
            Actor::Harness,
            None,
            EventKind::Decision {
                what: format!("stopped waiting for a file in {conv}"),
                reason: "it had not arrived after ten minutes, so the turn runs without it".into(),
            },
        ) {
            eprintln!("vilago: could not record the end of a wait in {conv}: {e:#}");
        }
    }
}

/// **A download finished** (`MsgsChanged`): the arrival is noted, and a turn
/// that was waiting for it is queued. Returns that turn's drain, if one was.
pub(crate) async fn file_landed(
    home: &Path,
    accts: &AccountMap,
    st: &std::sync::Arc<State>,
    queues: &Queues,
    lanes: &Lanes,
    ctx: &Context,
    msg_id: MsgId,
) -> Option<tokio::task::JoinHandle<()>> {
    let rfc724 = match note_it_arrived(home, ctx, &st.registry, msg_id).await {
        Ok(Some(r)) => r,
        Ok(None) => return None,
        Err(e) => {
            eprintln!("vilago: could not record an arrival: {e:#}");
            return None;
        }
    };
    resume(home, accts, st, queues, lanes, &rfc724, Resume::Arrived).await
}

/// **Once a minute, every held message.** One whose file is here is noted --
/// it may have landed while no process was listening -- and answered; one
/// whose ten minutes are up is answered without it. Returns each drain.
///
/// **A file that is here is noted in a task of its own** (#1533, C2): the
/// note copies it, up to 50 MiB with an fsync, and this runs on the event
/// loop's tick, which every conversation on the install waits behind. Its
/// handle ends once the turn it resumed has been drained.
pub(crate) async fn on_tick(
    home: &Path,
    accts: &AccountMap,
    st: &std::sync::Arc<State>,
    queues: &Queues,
    lanes: &Lanes,
    now: u64,
) -> Vec<tokio::task::JoinHandle<()>> {
    let held: Vec<(String, Held)> = late_files(home).load().messages.into_iter().collect();
    let mut drains = Vec::new();
    for (rfc724, h) in held {
        let msg_id = MsgId::new(h.msg);
        let landed = match accts.get(&h.account) {
            Some(ctx) => match Message::load_from_db(ctx, msg_id).await {
                Ok(m) => m.download_state() == DownloadState::Done,
                Err(_) => false,
            },
            None => false,
        };
        if landed {
            let Some(ctx) = accts.get(&h.account).cloned() else {
                continue;
            };
            let (home, accts, st, queues, lanes) = (
                home.to_path_buf(),
                accts.clone(),
                st.clone(),
                queues.clone(),
                lanes.clone(),
            );
            drains.push(tokio::spawn(async move {
                if let Err(e) = note_it_arrived(&home, &ctx, &st.registry, msg_id).await {
                    eprintln!("vilago: could not record an arrival: {e:#}");
                }
                let drain = resume(
                    &home,
                    &accts,
                    &st,
                    &queues,
                    &lanes,
                    &rfc724,
                    Resume::Arrived,
                )
                .await;
                if let Some(d) = drain {
                    let _ = d.await;
                }
            }));
        } else if now >= h.until {
            drains.extend(resume(home, accts, st, queues, lanes, &rfc724, Resume::GaveUp).await);
        }
    }
    drains
}

/// Take a held message and queue its turn. `None` when another caller took
/// it first, or when its account or message is gone -- let go either way.
async fn resume(
    home: &Path,
    accts: &AccountMap,
    st: &std::sync::Arc<State>,
    queues: &Queues,
    lanes: &Lanes,
    rfc724: &str,
    why: Resume,
) -> Option<tokio::task::JoinHandle<()>> {
    let held = match late_files(home).update(|w| w.messages.remove(rfc724)) {
        Ok(Some(h)) => h,
        Ok(None) => return None,
        Err(e) => {
            eprintln!("vilago: could not read the messages waiting for files: {e:#}");
            return None;
        }
    };
    let (Some(ctx), Some(inst)) = (
        accts.get(&held.account),
        st.registry
            .instances
            .iter()
            .find(|i| i.account == held.account),
    ) else {
        eprintln!(
            "vilago: {rfc724} waited for its file on account {}, which is gone",
            held.account
        );
        return None;
    };
    let msg_id = MsgId::new(held.msg);
    let chat_id = match Message::load_from_db(ctx, msg_id).await {
        Ok(m) => m.get_chat_id(),
        Err(e) => {
            eprintln!("vilago: {rfc724} waited for its file and is gone: {e:#}");
            return None;
        }
    };
    println!(
        "vilago: answering {rfc724} for {} now: {}",
        inst.key(),
        match why {
            Resume::Arrived => "its file arrived",
            Resume::GaveUp => "its file has not arrived after ten minutes",
            Resume::Released => "its provider's hold was released",
        }
    );
    Some(
        crate::serve::queue_resumed(
            home, accts, st, queues, lanes, ctx, inst, chat_id, msg_id, why,
        )
        .await,
    )
}

/// Record that an attachment the room was told about has now arrived.
///
/// **The correction to a frozen judgement.** A `Said` stores the readiness that
/// was true on receipt, and the timeline is append-only, so a file that landed
/// a minute later would go on being reported as "not downloaded yet" to every
/// future turn. `EventKind::Arrived` is the later event the readers fold in --
/// the same shape `retracted` uses, with nothing rewritten.
///
/// **Only when the room was actually told otherwise.** `MsgsChanged` fires for
/// many reasons and most of them are not this one, so an unconditional append
/// would fill the timeline with arrivals for messages that were never waiting.
/// The tail is checked for a `Said` carrying this Message-ID whose media is
/// still recorded as awaiting, and for whether the arrival has already been
/// noted -- because every agent's account sees this event and only one of them
/// needs to write it down.
///
/// **Returns the Message-ID when the arrival is on record**, written by this
/// call or an earlier one, so a turn waiting for the file can run (#832,
/// `latefiles`). `None` when there was nothing to note.
pub(crate) async fn note_it_arrived(
    home: &Path,
    ctx: &Context,
    registry: &vilago_core::Humans,
    msg_id: crate::dc::MsgId,
) -> Result<Option<String>> {
    use crate::dc::DownloadState as D;
    let Ok(m) = Message::load_from_db(ctx, msg_id).await else {
        return Ok(None);
    };
    if m.download_state() != D::Done || media_kind(&m).is_none() {
        return Ok(None);
    }
    // **A secret key that came late is never copied** (#2112 PR D; j2's
    // review of #2122, 2). The account whose turn waits for it deletes it and
    // tells the chat when that turn resumes (`on_message`); every other
    // account deletes its own copy here.
    let secret = crate::inbound::secret_key_in(ctx, &m, &m.get_text()).is_some();
    if secret {
        let held_here = late_files(home)
            .load()
            .messages
            .values()
            .any(|h| h.account == ctx.get_id() && h.msg == msg_id.to_u32());
        let inst = registry
            .instances
            .iter()
            .find(|i| i.account == ctx.get_id());
        if let (false, Some(inst)) = (held_here, inst) {
            crate::inbound::delete_a_secret_key(ctx, msg_id, &inst.key()).await;
        }
    }
    let Ok(chat) = crate::dc::chat(ctx, m.get_chat_id()).await else {
        return Ok(None);
    };
    // **A 1:1 has no grpid.** The one-to-one path is named by the pair, the
    // same derivation `on_message` makes (`rooms::direct_conv`), so a file
    // that lands after its message in a direct chat is noted at all -- #832's
    // own case was exactly this, and its mention said "not downloaded yet"
    // for good.
    let conv = match ConvId::from_grpid(&chat.grpid) {
        Some(c) => c,
        None => {
            let Some(contact) = crate::dc::Contact::get_by_id(ctx, m.get_from_id())
                .await
                .ok()
                .filter(|c| !c.get_addr().is_empty())
            else {
                return Ok(None);
            };
            match crate::rooms::direct_conv(ctx, registry, &contact).await? {
                Some(c) => c,
                None => return Ok(None),
            }
        }
    };
    let rfc724 = m.rfc724_mid().to_string();
    let timeline = Timeline::open(home, &conv)?;
    let tail = timeline.tail(ARRIVAL_LOOKBACK)?;
    if vilago_core::event::arrived(&tail).contains_key(&rfc724) {
        // Another agent's account got here first. Every one of them sees this.
        return Ok(Some(rfc724));
    }
    let was_waiting = tail.iter().any(|e| match &e.kind {
        EventKind::Said {
            parts,
            msg: Some(r),
            ..
        } => {
            r.rfc724 == rfc724
                && parts
                    .iter()
                    .any(|p| matches!(p.readiness(), Readiness::AwaitingDownload))
        }
        _ => false,
    });
    if !was_waiting {
        return Ok(None);
    }
    // **The account that writes the arrival also copies the file** (LLD §6),
    // under the claim key `on_message` used, so two accounts' events for one
    // message make one copy and a restart finds it by its id. A `NotCopied`
    // is recorded too: a late file over the cap should say why, not read as a
    // bare `[a file: X]`.
    let copied = if !secret && crate::attachments::copyable(ctx, &m).await {
        let claim_key = crate::serve::message_key(&conv, &m, "");
        crate::attachments::copy_once(
            home,
            &conv,
            &claim_key,
            ctx,
            &m,
            crate::attachments::Limits::load(home),
        )
        .await
    } else {
        vilago_core::attach::Copied::NotTried
    };
    timeline.append(
        Actor::Core,
        None,
        EventKind::Arrived {
            rfc724: rfc724.clone(),
            copied,
            words: None,
        },
    )?;
    println!(
        "vilago: an attachment in {} arrived after its message",
        conv.0
    );
    Ok(Some(rfc724))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The store is taken from, not read: a second taker finds nothing, which
    /// is what keeps the arrival and the tick from both answering.
    #[test]
    fn a_held_message_is_taken_once() {
        let home = vilago_core::test_support::scratch("late-files-once");
        late_files(&home)
            .update(|w| {
                w.messages.insert(
                    "m@x".into(),
                    Held {
                        account: 1,
                        msg: 9,
                        until: 600,
                    },
                )
            })
            .unwrap();
        let first = late_files(&home)
            .update(|w| w.messages.remove("m@x"))
            .unwrap();
        let second = late_files(&home)
            .update(|w| w.messages.remove("m@x"))
            .unwrap();
        assert_eq!(first.map(|h| h.msg), Some(9));
        assert_eq!(second, None);
    }
}
