//! **The Pebble ring** (#1023, `docs/designs/2026-10-18-pebble-ring-lld.md`):
//! a person's ring note, posted by its phone app to their link, becomes a
//! turn for the agent they chose. `note` is the harness side: echo, record,
//! walk; `door` the one way in; `link` each person's link; `form` the
//! app's form; `setup` the Board's acts and facts.

pub(crate) mod door;
pub(crate) mod form;
pub(crate) mod link;
pub(crate) mod note;
pub(crate) mod setup;

use std::path::Path;
use std::sync::Arc;

use crate::accounts::AccountMap;
use crate::cli::Lanes;
use crate::state::State;
use vilago_core::{AgentId, HumanId};

/// **The door's knock, carried out** on its own task (#1023, LLD §4): the
/// loop owns the accounts and the registry, and this must not hold it.
pub(crate) fn answer(
    home: &Path,
    accts: &AccountMap,
    st: &Arc<State>,
    lanes: &Lanes,
    k: door::Knock,
) {
    let (home, accts, st, lanes) = (home.to_path_buf(), accts.clone(), st.clone(), lanes.clone());
    tokio::spawn(async move {
        let now = vilago_core::now();
        match k {
            door::Knock::Note {
                person,
                agent,
                words,
                kept,
            } => {
                let heard = note::hear(
                    &home,
                    &accts,
                    &st,
                    &lanes,
                    note::Note {
                        person: person.clone(),
                        agent,
                        words,
                    },
                )
                .await;
                if heard.is_ok() {
                    heard_from(&home, &accts, &person, now, false).await;
                }
                let _ = kept.send(heard.map(|_| ()));
            }
            door::Knock::Test { person, agent } => {
                let to = note::agent_for(&st.registry, &person, agent.as_ref())
                    .map(|i| i.agent.0.clone())
                    .unwrap_or_default();
                let line = format!("🎙 Your ring is connected. Notes you record go to {to}.");
                // The link marked heard and its message gone before the line
                // says so.
                heard_from(&home, &accts, &person, now, true).await;
                say(&accts, &st, &person, agent.as_ref(), line).await;
            }
            door::Knock::Unheard { person, agent } => {
                let line = "🎙 Your ring sent a note I couldn't make out.".to_string();
                heard_from(&home, &accts, &person, now, false).await;
                say(&accts, &st, &person, agent.as_ref(), line).await;
            }
            door::Knock::TooLong { person, agent } => {
                let line = format!(
                    "🎙 Your ring sent a note longer than {} minutes. I hear only shorter ones.",
                    vilago_voice::MAX_SECS / 60
                );
                heard_from(&home, &accts, &person, now, false).await;
                say(&accts, &st, &person, agent.as_ref(), line).await;
            }
        }
    });
}

/// **A line from the harness in the person's one-to-one** with the agent
/// their notes go to; not a turn, and not recorded as one.
async fn say(
    accts: &AccountMap,
    st: &State,
    person: &HumanId,
    agent: Option<&AgentId>,
    line: String,
) {
    let Some(inst) = note::agent_for(&st.registry, person, agent) else {
        eprintln!("vilago: {} has no agent to hear their ring", person.0);
        return;
    };
    let Some(ctx) = accts.get(&inst.account) else {
        return;
    };
    let sent = match crate::rooms::open_seat(ctx, &st.registry, &inst.key()).await {
        Ok(chat) => crate::dc::send_text(ctx, chat, line).await.map(|_| ()),
        Err(e) => Err(e),
    };
    if let Err(e) = sent {
        eprintln!(
            "vilago: {}'s ring could not be answered in their chat: {e:#}",
            person.0
        );
    }
}

/// **The ring was heard from**: kept on the link, and the link message,
/// used now, deleted for everyone.
async fn heard_from(home: &Path, accts: &AccountMap, person: &HumanId, now: u64, tested: bool) {
    match link::heard(home, person, now, tested) {
        Ok(Some((account, msg))) => {
            if let Some(ctx) = accts.get(&account) {
                let id = crate::dc::MsgId::new(msg);
                if let Err(e) = crate::dc::delete_messages(ctx, &[id], true).await {
                    eprintln!(
                        "vilago: {}'s ring link message was not deleted: {e:#}",
                        person.0
                    );
                }
            }
        }
        Ok(None) => {}
        Err(e) => eprintln!(
            "vilago: {}'s ring was heard, and not kept so: {e:#}",
            person.0
        ),
    }
}

/// **Notes echoed and not yet recorded when the process last ended**,
/// walked now (deploy's review of #1106): recorded on their lane and
/// answered, or found already recorded and left to the walk's own checks.
pub(crate) async fn walk_pending(
    home: &Path,
    accts: &AccountMap,
    st: &Arc<State>,
    lanes: &Lanes,
) -> Vec<tokio::task::JoinHandle<()>> {
    let mut walks = Vec::new();
    let now = vilago_core::now();
    for (person, chosen, p) in link::all_pending(home) {
        let from = (!p.agent.is_empty()).then(|| AgentId(p.agent.clone()));
        let inst = note::agent_for(
            &st.registry,
            &person,
            from.as_ref().or(chosen.map(AgentId).as_ref()),
        )
        .cloned();
        // **Walked only by the agent that echoed it** (the final review's
        // M16): the echo's id is that agent's account's.
        let Some(inst) = inst.filter(|i| from.as_ref().is_none_or(|a| *a == i.agent)) else {
            eprintln!(
                "vilago: a ring note of {}'s was pending, and its agent is gone",
                person.0
            );
            let _ = link::set_pending(home, &person, None, &p.echo);
            continue;
        };
        // **Too old to answer as if new** (the final review's M6): said to
        // have been missed, with its words, instead.
        if p.at > 0 && now.saturating_sub(p.at) > link::PENDING_FOR {
            let age = now - p.at;
            let ago = match age / 86_400 {
                0 => format!("{} hours ago", age / 3600),
                1 => "a day ago".to_string(),
                d => format!("{d} days ago"),
            };
            let line = format!(
                "🎙 A ring note of yours from {ago} wasn't answered: \"{}\". Say it again if \
                 it still matters.",
                p.words
            );
            say(accts, st, &person, Some(&inst.agent), line).await;
            let _ = link::set_pending(home, &person, None, &p.echo);
            continue;
        }
        let Some(ctx) = accts.get(&inst.account) else {
            continue;
        };
        let chat = match crate::rooms::open_seat(ctx, &st.registry, &inst.key()).await {
            Ok(c) => c,
            Err(e) => {
                eprintln!(
                    "vilago: a ring note of {}'s was pending, and its chat is gone: {e:#}",
                    person.0
                );
                continue;
            }
        };
        println!(
            "vilago: a ring note of {}'s was pending; walking it",
            person.0
        );
        walks.push(note::walk_later(
            home,
            accts,
            st,
            lanes,
            inst,
            chat,
            p.echo,
            Some(note::First {
                words: p.words,
                local_id: p.local_id,
            }),
        ));
    }
    walks
}

/// **The one exception to "no ports", and only on loopback** (ADR 0012):
/// the override publishes the door's port and nothing else, on the host's
/// loopback; `compose.yaml` itself publishes nothing.
#[cfg(test)]
mod the_override {
    #[test]
    fn the_override_publishes_only_on_loopback() {
        let over = include_str!("../../../../deploy/compose.pebble.yaml");
        let ports: Vec<&str> = over
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("- \"") && l.matches(':').count() >= 2)
            .collect();
        assert_eq!(
            ports,
            vec![format!("- \"127.0.0.1:{0}:{0}\"", super::door::PORT)]
        );
        let base = include_str!("../../../../deploy/compose.yaml");
        assert!(
            !base
                .lines()
                .map(str::trim_start)
                .any(|l| !l.starts_with('#') && l.starts_with("ports:")),
            "compose.yaml publishes a port"
        );
    }
}
