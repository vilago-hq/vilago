//! **Nobody speaks in a room with somebody unknown in it** (#971 §1, Yuki
//! 2026-10-19: "If there is a non visitor, agents [shouldn't] say anything at
//! all until the person is identified"). One rule, [`unidentified`], read by
//! the walk (no round), by `dc.rs`'s sends ([`may_speak`]) and by `words_of`
//! (no transcript). One-to-ones are never checked: an unknown key's
//! one-to-one is already dropped unrecorded (#655).

use crate::dc::ChatId;
use crate::dc::Chattype;
use crate::dc::Context;
use crate::rooms::Member;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::ConvId;
use vilago_home::here::Here;

/// [`may_speak`] as `dc`'s send gate takes it (#1641).
fn gate(
    ctx: &Context,
    chat: ChatId,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + '_>> {
    Box::pin(may_speak(ctx, chat))
}

/// **Every send in this process asks [`may_speak`] first** (#971, #1641):
/// `dc` holds the gate, and refuses every send while none is registered.
/// Boot calls this first thing in `command`, and the test binary as it is
/// loaded (`REGISTERED_AT_LOAD`).
pub(crate) fn register_gate() {
    crate::dc::register_gate(gate);
}

/// **The test binary registers it as boot does**, before `main`, the way
/// `fake_cli`'s stand-in runs (#1641): every test reaches the sends through
/// the gate the harness runs with, whichever test runs, alone or first.
///
/// **Not on the install** (#1700): it runs as the binary loads, before there
/// is one, and holds nothing.
#[cfg(test)]
#[used]
#[link_section = ".init_array"]
static REGISTERED_AT_LOAD: extern "C" fn() = register_at_load;

#[cfg(test)]
extern "C" fn register_at_load() {
    register_gate();
}

/// **Everybody here the install doesn't know**: every member but this
/// account whose key is neither a person's, nor one of the install's agents',
/// nor a visitor's of `group` (#971 §2; `Humans::known_in`). A member with no
/// key is one: a person is their key (#655). A visitor of another group is
/// one here.
pub(crate) fn unidentified<'a>(
    members: &'a [Member],
    registry: &vilago_core::Humans,
    group: Option<&str>,
) -> Vec<&'a Member> {
    members
        .iter()
        .filter(|m| m.id != crate::dc::ContactId::SELF)
        .filter(|m| !registry.known_in(m.key.as_deref(), group))
        .collect()
}

/// **Why `ctx`'s copy of the group `chat` is silent now**, or `None` (#971;
/// Yuki, 2026-10-20: "an agent finishes its current work but takes no new
/// work"): somebody in it the install doesn't know, by the registry as
/// `state.json` holds it now, as [`may_speak`] reads it. A chat, members or a
/// registry that can't be read count as silent. A one-to-one never is.
pub(crate) async fn silent_now(ctx: &Context, chat: ChatId) -> Option<&'static str> {
    let grpid = match crate::dc::chat(ctx, chat).await {
        Ok(c) if c.get_type() == Chattype::Single => return None,
        Ok(c) => c.grpid,
        Err(_) => return Some("it can't be read"),
    };
    let group = (!grpid.is_empty()).then_some(grpid.as_str());
    let Some(registry) = home_of(ctx).and_then(|h| registry_of(&h)) else {
        return Some("the install's people can't be read");
    };
    match crate::rooms::members_of_chat(ctx, chat).await {
        None => Some("who is in it can't be read"),
        Some(m) if !unidentified(&m, &registry.registry, group).is_empty() => Some(UNKNOWN_HERE),
        Some(_) => None,
    }
}

/// **Why a chat is silent most often**: someone in it isn't on this install.
pub(crate) const UNKNOWN_HERE: &str = "someone in it isn't on this install";

/// **Why an agent's sends into a group are refused when it watches it**
/// (#1987): it reads there and takes no part.
pub(crate) const WATCHING_HERE: &str = "it only watches here";

/// **Why a send was refused**: the chat is silent. Typed, so a pass over many
/// chats can tell it from a failure ([`is_silent`]) and go on.
#[derive(Debug)]
pub(crate) struct Silent {
    pub(crate) why: String,
}

impl std::fmt::Display for Silent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "this chat is silent: {}", self.why)
    }
}

impl std::error::Error for Silent {}

/// Whether `e` is a [`Silent`] refusal.
pub(crate) fn is_silent(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Silent>().is_some()
}

/// **The home `ctx`'s account lives in**: its database is
/// `<home>/<accounts>/<account>/dc.db`. `None` unless `state.json` is there.
/// Production's agents are in `<home>/accounts`, the dev rig's person in
/// `<home>/devhuman` and the hermetic tests' agents in `<home>/agents`, each
/// one level under home. A hermetic test's person (`<home>/people/<name>`) is
/// two, and finds none.
pub(crate) fn home_of(ctx: &Context) -> Option<PathBuf> {
    let home = ctx.get_dbfile().parent()?.parent()?.parent()?.to_path_buf();
    crate::state::state_path(&home).exists().then_some(home)
}

/// **Whether `ctx` may say anything in `chat`**: in a one-to-one always; in
/// any other chat only while everybody in it is known. The registry is read
/// from `state.json`, which every task shares: no caller's copy of it is
/// sure to be current. **Fails closed:** members or a registry that can't be
/// read refuse.
pub(crate) async fn may_speak(ctx: &Context, chat: ChatId) -> anyhow::Result<()> {
    let c = crate::dc::chat(ctx, chat).await?;
    if c.get_type() == Chattype::Single {
        return Ok(());
    }
    // **An agent that watches a group sends nothing into it** (#1987;
    // Yuki, observer decisions 1 and 2): no answer, notice, reaction, file,
    // card update or transcript, a silent group included, and no exemption.
    // Before the members are read: it holds whoever is in the group.
    if let Some(h) = home_of(ctx) {
        if let Some(r) = registry_of(&h) {
            if let Some(i) = r
                .registry
                .instances
                .iter()
                .find(|i| i.account == ctx.get_id())
            {
                if crate::observing::watching_instance(&h, i, &c.grpid) {
                    said_once(ctx, chat, WATCHING_HERE);
                    return Err(anyhow::Error::new(Silent {
                        why: WATCHING_HERE.into(),
                    }));
                }
            }
        }
    }
    let why = match crate::rooms::members_of_chat(ctx, chat).await {
        None => "who is in it can't be read",
        Some(members) => match home_of(ctx).and_then(|h| registry_of(&h).map(|r| (h, r))) {
            None => "the install's people can't be read",
            Some((_, r))
                if !unidentified(
                    &members,
                    &r.registry,
                    (!c.grpid.is_empty()).then_some(c.grpid.as_str()),
                )
                .is_empty() =>
            {
                UNKNOWN_HERE
            }
            // **An envoy speaks only in its group and its person's own**
            // (#971 dedicated envoys), and its first outside group becomes
            // its group here.
            Some((h, r)) => {
                match crate::envoy_group::may_speak_here(&h, &r.registry, ctx, &c.grpid, &members) {
                    // **And an envoy shows its Job first** (#971 transparency): it
                    // says nothing in a group that hasn't been shown its current
                    // Job, which goes out here, once, before what it was about to
                    // say.
                    None => return crate::envoy_job::show_if_due(&h, &r.registry, ctx, chat).await,
                    Some(why) => why,
                }
            }
        },
    };
    said_once(ctx, chat, why);
    Err(anyhow::Error::new(Silent { why: why.into() }))
}

/// **This module's state, the install's** (#1669, step 4 of #1661): what were statics keyed
/// by home, each read through its install now, its key as before.
#[derive(Default)]
#[allow(clippy::type_complexity)]
struct FloorState {
    /// [`told_this_run`].
    told_this_run: std::sync::Mutex<std::collections::BTreeSet<(PathBuf, String, String)>>,
}

/// `home`'s [`FloorState`].
fn state(home: &std::path::Path) -> &'static FloorState {
    vilago_core::install::Install::of(home).get::<FloorState>()
}

/// **The install's people, as every reader has them** (#1697): the loop's
/// registry where it runs, unparsed, and `state.json` where nothing does
/// (`state::current`). This runs on every send into a group.
fn registry_of(home: &Path) -> Option<std::sync::Arc<crate::state::State>> {
    crate::state::current(home).ok()
}

/// **Each silent chat is logged once a run** (#971 §1), not at every send
/// it refuses.
fn said_once(ctx: &Context, chat: ChatId, why: &str) {
    static SAID: std::sync::OnceLock<std::sync::Mutex<std::collections::BTreeSet<(PathBuf, u32)>>> =
        std::sync::OnceLock::new();
    let first = SAID
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert((ctx.get_dbfile().to_path_buf(), chat.to_u32()));
    if first {
        eprintln!(
            "vilago: chat {} on {} is silent ({why}); nothing is sent there",
            chat.to_u32(),
            ctx.get_dbfile().display()
        );
    }
}

/// **Who has been told about whom**, by room: `floor.json`. Kept so a room
/// that stays silent is said once per unknown member, across messages, copies
/// and restarts.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Told {
    #[serde(default)]
    told: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
}

fn told_path(home: &Path) -> PathBuf {
    home.join("floor.json")
}

/// **Who has been told this run**, beside `floor.json` (deploy, reviewing
/// #1122): a record that can't be written must not have the founder told
/// again at every message. Keyed by home, room and member.
fn told_this_run(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::BTreeSet<(PathBuf, String, String)>> {
    &state(home).told_this_run
}

/// Held while `floor.json` is read and rewritten, never across an `.await`.
fn told_lock() -> &'static std::sync::Mutex<()> {
    static L: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    L.get_or_init(Default::default)
}

fn read_told(home: &Path) -> Told {
    std::fs::read(told_path(home))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// `members` recorded as told for `slug`, merged under the lock with what
/// another walk may have written since this one read.
fn record_told(home: &Path, slug: &str, members: &[String]) -> anyhow::Result<()> {
    let _held = told_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut t = read_told(home);
    t.told
        .entry(slug.to_string())
        .or_default()
        .extend(members.iter().cloned());
    vilago_core::atomic::replace(&told_path(home), &serde_json::to_vec_pretty(&t)?, None)
}

/// **`key` forgotten as told about in `group`** (#1173's M2): a visit that
/// ended leaves them unidentified again, and the founder is told of them as
/// of anyone, once.
pub(crate) fn forget_told(home: &Path, group: &str, key: &str) {
    let slug = vilago_core::ConvId(group.to_string()).slug();
    let norm = |s: &str| -> String {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_uppercase()
    };
    // **And that nothing answers them here** (#971 PR 4, B): a new visit
    // is told afresh.
    // Every visit's mark, and the one #1288 wrote, which named no visit.
    let envoyless = norm(&format!("envoyless:{key}"));
    let gone = |w: &str| {
        let w = norm(w);
        w == norm(key) || w == envoyless || w.starts_with(&format!("{envoyless}@"))
    };
    told_this_run(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(h, s, w)| !(h == home && *s == slug && gone(w)));
    let _held = told_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut t = read_told(home);
    let Some(told) = t.told.get_mut(&slug) else {
        return;
    };
    let before = told.len();
    told.retain(|w| !gone(w));
    if told.len() == before {
        return;
    }
    let written = serde_json::to_vec_pretty(&t)
        .map_err(anyhow::Error::from)
        .and_then(|b| vilago_core::atomic::replace(&told_path(home), &b, None));
    if let Err(e) = written {
        eprintln!("vilago: floor.json still has someone whose visit to {group} ended: {e:#}");
    }
}

/// **What `floor.json` keeps for "nobody here answers this visitor"** (#971
/// PR 4), beside the members told about: a key is never this. **It names
/// the visit** (deploy's review of #1288, N5): a build that knows no such
/// mark forgets none when a visit ends, and a visit made again is told
/// afresh past one left behind.
fn no_envoy_mark(key: &str, made_at: u64) -> String {
    format!("envoyless:{key}@{made_at}")
}

/// `mark` taken out of `slug`'s told set again: what it recorded wasn't
/// said.
fn unrecord_told(home: &Path, slug: &str, mark: &str) {
    let _held = told_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut t = read_told(home);
    let Some(told) = t.told.get_mut(slug) else {
        return;
    };
    if !told.remove(mark) {
        return;
    }
    let written = serde_json::to_vec_pretty(&t)
        .map_err(anyhow::Error::from)
        .and_then(|b| vilago_core::atomic::replace(&told_path(home), &b, None));
    if let Err(e) = written {
        eprintln!("vilago: floor.json still says a notice about {slug} was said: {e:#}");
    }
}

/// **The founder is told once that a visitor here gets no answer** (#971
/// PR 4; Yuki, 2026-10-26, B): only envoys answer visitors, and none takes
/// turns in this group. Told by his own agent here, or else his first, in
/// their one-to-one; once per visit, across messages, copies and restarts
/// (`floor.json`). Claimed before it is said, so two walks don't both say
/// it, and **recorded before it is said** (deploy's review of #1288, N2), so
/// a restart between the two doesn't say it twice. A send that fails forgets
/// both, and the next message tries again; a record that can't be written is
/// said once this run. The group is named as it was when she was made a
/// visitor (N4): she can rename it, and what he reads is his.
pub(crate) async fn tell_no_envoy_once(
    at: Here<'_>,
    conv: &ConvId,
    here: &crate::rooms::Presence,
    visitor: &vilago_core::Visitor,
) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let slug = conv.slug();
    let mark = no_envoy_mark(&visitor.key, visitor.made_at);
    let kept = {
        let _held = told_lock().lock().unwrap_or_else(|e| e.into_inner());
        read_told(home)
            .told
            .get(&slug)
            .is_some_and(|t| t.contains(&mark))
    };
    let at = (home.to_path_buf(), slug.clone(), mark.clone());
    if kept
        || !told_this_run(home)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(at.clone())
    {
        return;
    }
    let recorded = match record_told(home, &slug, std::slice::from_ref(&mark)) {
        Ok(()) => true,
        Err(e) => {
            eprintln!(
                "vilago: could not record that the founder is told about {}: {e:#}",
                conv.0
            );
            false
        }
    };
    let registry = &st.registry;
    let speaker = registry.operator().and_then(|f| {
        here.agents
            .iter()
            .find(|i| &i.human == f)
            .or_else(|| registry.first_agent_of(f))
    });
    let reached = match speaker.and_then(|s| accounts.get(&s.account).map(|c| (s, c))) {
        Some((speaker, sctx)) => {
            let g = vilago_core::text::one_line(
                &visitor.group_name,
                vilago_core::invites::MAX_NAME_CHARS,
            );
            let text = format!(
                "{}'s messages in {g} get no answer: only envoys answer visitors, and none \
                 works in this group.",
                visitor.shown_name()
            );
            match crate::questions::post_question(sctx, registry, &speaker.key(), &text).await {
                Ok(_) => true,
                Err(e) => {
                    eprintln!(
                        "vilago: could not tell the founder a visitor in {} gets no answer: {e:#}",
                        conv.0
                    );
                    false
                }
            }
        }
        // **Said in the log** (the review of #1288, M2): otherwise each
        // message tries again in silence.
        None => {
            eprintln!(
                "vilago: nobody can tell the founder that a visitor in {} gets no answer: \
                 no agent of theirs has an account here",
                conv.0
            );
            false
        }
    };
    if reached {
        return;
    }
    told_this_run(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&at);
    if recorded {
        unrecord_told(home, &slug, &mark);
    }
}

/// A member as the record names them: their key, else their address.
fn who(m: &Member) -> String {
    m.key.clone().unwrap_or_else(|| format!("addr:{}", m.addr))
}

/// **Tell whoever can act that this room is silent, once per member**
/// (#971 §1, Decided 1): the founder when they are here, else every person
/// here, each by their own agent here or else their first agent, in their
/// one-to-one. It names no agent: the one telling may not be in the room.
/// `ctx` and `chat` are the walking account and its copy of the room, which
/// give the room's name and each member's. Best effort: a failure is logged,
/// and tried again on the next round.
pub(crate) async fn tell_once(
    at: Here<'_>,
    conv: &ConvId,
    ctx: &Context,
    chat: ChatId,
    here: &crate::rooms::Presence,
) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let slug = conv.slug();
    let known = {
        let _held = told_lock().lock().unwrap_or_else(|e| e.into_inner());
        read_told(home).told.get(&slug).cloned().unwrap_or_default()
    };
    let fresh: Vec<&Member> = {
        let this_run = told_this_run(home)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        here.unidentified
            .iter()
            .filter(|m| {
                !known.contains(&who(m))
                    && !this_run.contains(&(home.to_path_buf(), slug.clone(), who(m)))
            })
            .collect()
    };
    if fresh.is_empty() {
        return;
    }
    let registry = &st.registry;
    let recipients: Vec<vilago_core::HumanId> = match registry.operator() {
        Some(f) if here.humans.contains(f) => vec![f.clone()],
        _ => here.humans.clone(),
    };
    let group = match crate::dc::chat(ctx, chat).await {
        Ok(c) => c.get_name().to_string(),
        Err(_) => "a group".to_string(),
    };
    let mut told = Vec::new();
    for m in fresh {
        let name = match crate::dc::Contact::get_by_id(ctx, m.id).await {
            Ok(c) => c.get_display_name().to_string(),
            Err(_) => m.addr.clone(),
        };
        let (g, n) = (
            vilago_core::text::one_line(&group, vilago_core::invites::MAX_NAME_CHARS),
            vilago_core::text::one_line(&name, vilago_core::invites::MAX_NAME_CHARS),
        );
        let mut reached = false;
        for person in &recipients {
            // **Make visitor, once visitors are open** (#971 §1, §2): told
            // to the founder, who is told only of a group he is in. Anyone
            // else is told as before: the founder makes visitors only in his
            // own groups (Yuki, 2026-10-22). **And only where an account of his
            // is in it** (#1173's M4): Make visitor reads the group there.
            let his_here = here.agents.iter().any(|i| registry.is_operator(&i.human));
            let text = if !registry.is_operator(person) || !his_here {
                format!(
                    "The agents in {g} are staying silent: someone there (\"{n}\" <{}>) isn't \
                     on this install. They say nothing until that person leaves the group.",
                    m.addr
                )
            } else {
                format!(
                    "The agents in {g} are staying silent: someone there (\"{n}\" <{}>) is \
                     neither on this install nor a visitor of {g}. Make them a visitor of {g} \
                     on the People tab, or remove them from the group.",
                    m.addr
                )
            };
            let speaker = here
                .agents
                .iter()
                .find(|i| &i.human == person)
                .or_else(|| registry.first_agent_of(person));
            let Some(speaker) = speaker else { continue };
            let Some(sctx) = accounts.get(&speaker.account) else {
                continue;
            };
            match crate::questions::post_question(sctx, registry, &speaker.key(), &text).await {
                Ok(_) => reached = true,
                Err(e) => eprintln!(
                    "vilago: could not tell {} that {} is silent: {e:#}",
                    person.0, conv.0
                ),
            }
        }
        if reached {
            told_this_run(home)
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((home.to_path_buf(), slug.clone(), who(m)));
            told.push(who(m));
        }
    }
    if !told.is_empty() {
        if let Err(e) = record_told(home, &slug, &told) {
            eprintln!(
                "vilago: could not record who was told about {}: {e:#}",
                conv.0
            );
        }
        // **And the People tab lists them when he looks** (deploy's review of
        // #1197, 1): his groups read again now, not up to two minutes and a
        // tick later.
        crate::visiting::note_people(Here::new(home, accounts, st), true).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dc::ChatId;
    use crate::hermetic::Install;

    /// **`agent`'s copy of the group `person` made as `group`**: dc-core
    /// sends a new group to its members with its first message, so `person`
    /// says one, and the copy is the chat it reached `agent`'s account in.
    async fn on_agent(i: &Install, person: &str, group: ChatId, agent: &str) -> ChatId {
        i.says(person, group, "hello").await;
        let account = i.agent(agent).0.account;
        i.deliver()
            .await
            .iter()
            .find(|a| a.account == Some(account))
            .expect("the group reached the agent")
            .chat_id
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_with_somebody_unknown_is_silent_and_one_without_is_not() {
        let mut i = Install::new("floor-silent", &[("yuki", &["j1"]), ("sam", &["s1"])]).await;
        i.add_stranger("ann").await;
        let (_, j1) = i.agent("j1");

        // Yuki, j1, Sam and Sam's s1: everyone known.
        let g = i.group("yuki", "known", &["j1", "sam", "s1"]).await;
        let known = on_agent(&i, "yuki", g, "j1").await;
        may_speak(&j1, known).await.expect("everyone here is known");

        // Ann is in nobody's registry.
        let g = i.group("yuki", "with ann", &["j1", "ann"]).await;
        let with_ann = on_agent(&i, "yuki", g, "j1").await;
        let e = may_speak(&j1, with_ann).await.expect_err("Ann is unknown");
        assert!(is_silent(&e), "{e:#}");

        // A one-to-one is never checked: j1's copy of Yuki's chat with it.
        let dm = i.one_to_one("yuki", "j1").await;
        i.says("yuki", dm, "hi").await;
        let arrived = i.deliver().await;
        let mine = arrived
            .iter()
            .find(|a| a.account.is_some())
            .expect("it reached j1")
            .chat_id;
        may_speak(&j1, mine)
            .await
            .expect("a one-to-one is not gated");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn without_a_registry_a_group_is_silent() {
        let i = Install::new("floor-noreg", &[("yuki", &["j1"])]).await;
        let g = i.group("yuki", "crew", &["j1"]).await;
        let crew = on_agent(&i, "yuki", g, "j1").await;
        let (_, j1) = i.agent("j1");
        may_speak(&j1, crew).await.expect("everyone here is known");
        std::fs::remove_file(i.home.join("state.json")).unwrap();
        let e = may_speak(&j1, crew)
            .await
            .expect_err("no registry, no speech");
        assert!(is_silent(&e), "{e:#}");
    }

    #[test]
    fn a_member_with_no_key_or_an_unknown_one_is_unidentified_and_self_never_is() {
        let registry = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .key("A0A0A0")
            .agent("j1")
            .key("D1D1D1")
            .build();
        let m = |id: u32, key: Option<&str>| crate::rooms::Member {
            id: crate::dc::ContactId::new(id),
            addr: format!("m{id}@x"),
            key: key.map(str::to_string),
        };
        let members = vec![
            m(1, None),            // SELF
            m(10, Some("a0a0a0")), // Yuki
            m(11, Some("d1d1d1")), // j1
            m(12, None),           // no key
            m(13, Some("FFFFFF")), // a key nobody here has
        ];
        let who: Vec<u32> = unidentified(&members, &registry, None)
            .iter()
            .map(|m| m.id.to_u32())
            .collect();
        assert_eq!(who, vec![12, 13]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn nothing_an_agent_sends_reaches_a_silent_group() {
        let mut i = Install::new("floor-sends", &[("yuki", &["j1"])]).await;
        i.add_stranger("ann").await;
        let yukis = i.group("yuki", "with ann", &["j1", "ann"]).await;
        let chat = on_agent(&i, "yuki", yukis, "j1").await;
        let (_, j1) = i.agent("j1");
        let before = i.texts("yuki", yukis).await.len();

        let e = crate::dc::send_text(&j1, chat, "hello".into())
            .await
            .expect_err("silent");
        assert!(is_silent(&e), "{e:#}");
        let mut m = crate::dc::Message::new(crate::dc::Viewtype::Text);
        m.set_text("hello".into());
        let e = crate::dc::send(&j1, chat, &mut m)
            .await
            .expect_err("silent");
        assert!(is_silent(&e), "{e:#}");

        i.deliver().await;
        assert_eq!(
            i.texts("yuki", yukis).await.len(),
            before,
            "something reached Yuki"
        );
    }

    type Log = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

    /// Every turn asked in this home, as "<agent> <phase>" (`hermetic.rs`'s
    /// own `logging` is private to its tests).
    fn logging(i: &mut Install) -> Log {
        let log: Log = Default::default();
        let l = log.clone();
        i.answer_with(move |key, phase| {
            let (l, entry) = (l.clone(), format!("{} {}", key.agent.0, phase.name()));
            std::sync::Arc::new(
                crate::hermetic::Says::new("")
                    .on_ask(move || l.lock().unwrap().push(entry.clone())),
            ) as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        log
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn in_a_room_with_somebody_unknown_nobody_is_answered() {
        let mut i = Install::new("floor-walk", &[("yuki", &["j1"])]).await;
        i.add_stranger("ann").await;
        let log = logging(&mut i);
        let group = i.group("yuki", "with ann", &["j1", "ann"]).await;
        let chat = on_agent(&i, "yuki", group, "j1").await;
        i.says("yuki", group, "j1, what's on today?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert!(
            log.lock().unwrap().is_empty(),
            "a turn ran: {:?}",
            log.lock().unwrap()
        );
        let (_, j1) = i.agent("j1");
        let c = crate::dc::chat(&j1, chat).await.unwrap();
        let conv = vilago_core::ConvId::from_grpid(&c.grpid).expect("a group's conv");
        let said = vilago_core::Timeline::open(&i.home, &conv)
            .unwrap()
            .read_all()
            .unwrap();
        assert!(
            said.iter().any(|e| matches!(&e.kind,
                vilago_core::EventKind::Decision { reason, .. }
                    if reason == "someone here is not identified")),
            "{said:?}"
        );
        assert!(
            said.iter()
                .any(|e| matches!(&e.kind, vilago_core::EventKind::Said { .. })),
            "Yuki's message was not recorded: {said:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_founder_is_told_once_in_their_own_chat() {
        let mut i = Install::new("floor-tell", &[("yuki", &["j1"])]).await;
        i.add_stranger("ann").await;
        let _log = logging(&mut i);
        let group = i.group("yuki", "Family", &["j1", "ann"]).await;
        for text in ["one", "two"] {
            i.says("yuki", group, text).await;
            let arrived = i.deliver().await;
            i.walk(&arrived).await;
        }
        let dm = i.one_to_one("yuki", "j1").await;
        i.deliver().await;
        let told: Vec<String> = i
            .texts("yuki", dm)
            .await
            .into_iter()
            .filter(|t| t.contains("The agents in Family are staying silent"))
            .collect();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("<ann@example.org>"), "{}", told[0]);
        assert!(
            i.texts("yuki", group)
                .await
                .iter()
                .all(|t| !t.contains("silent")),
            "the group was told"
        );
    }

    /// **Make visitor is offered only where an account of the founder's is
    /// in the group** (#1173's M4): there the tap would be refused.
    #[tokio::test(flavor = "multi_thread")]
    async fn without_an_account_of_the_founders_there_make_visitor_isnt_offered() {
        let mut i = Install::new(
            "floor-no-yuki-agent",
            &[("yuki", &["j1"]), ("sam", &["s1"])],
        )
        .await;
        i.add_stranger("ann").await;
        let _log = logging(&mut i);
        let trip = i.group("sam", "Trip", &["s1", "yuki", "ann"]).await;
        i.says("sam", trip, "a trip?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let yukis = i.one_to_one("yuki", "j1").await;
        i.deliver().await;
        let yuki = i.texts("yuki", yukis).await;
        let told: Vec<&String> = yuki
            .iter()
            .filter(|t| t.contains("The agents in Trip are staying silent"))
            .collect();
        assert_eq!(told.len(), 1, "{yuki:?}");
        assert!(!told[0].contains("Make them a visitor"), "{}", told[0]);
        assert!(
            told[0].contains("They say nothing until that person leaves the group."),
            "{}",
            told[0]
        );
    }

    /// **Once visitors are open, the notice says Make visitor** (#971 §1,
    /// §2): to the founder, on the People tab; to another resident, that only
    /// the founder can.
    #[tokio::test(flavor = "multi_thread")]
    async fn with_visitors_open_the_notice_says_make_visitor() {
        let mut i = Install::new("floor-tell-open", &[("yuki", &["j1"]), ("sam", &["s1"])]).await;
        i.add_stranger("ann").await;
        let _log = logging(&mut i);
        let family = i.group("yuki", "Family", &["j1", "ann"]).await;
        let hikes = i.group("sam", "Hikes", &["s1", "ann"]).await;
        for (who, g) in [("yuki", family), ("sam", hikes)] {
            i.says(who, g, "anyone?").await;
            let arrived = i.deliver().await;
            i.walk(&arrived).await;
        }
        let yukis = i.one_to_one("yuki", "j1").await;
        let sams = i.one_to_one("sam", "s1").await;
        i.deliver().await;
        let yuki = i.texts("yuki", yukis).await;
        assert!(
            yuki.iter().any(|t| t.contains(
                "is neither on this install nor a visitor of Family. Make them a visitor of \
                 Family on the People tab, or remove them from the group."
            )),
            "{yuki:?}"
        );
        // Yuki isn't in Hikes, so nobody can make Ann a visitor of it (Yuki,
        // 2026-10-22): Sam is told today's words.
        let sam = i.texts("sam", sams).await;
        assert!(
            sam.iter().any(|t| t.contains(
                "isn't on this install. They say nothing until \
                 that person leaves the group."
            )),
            "{sam:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn without_the_founder_the_rooms_residents_are_told() {
        let mut i = Install::new("floor-tell-res", &[("yuki", &["j1"]), ("sam", &["s1"])]).await;
        i.add_stranger("ann").await;
        let _log = logging(&mut i);
        let group = i.group("sam", "Hikes", &["s1", "ann"]).await;
        i.says("sam", group, "anyone up for Sunday?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let sams = i.one_to_one("sam", "s1").await;
        let yukis = i.one_to_one("yuki", "j1").await;
        i.deliver().await;
        let silent = |ts: Vec<String>| {
            ts.iter()
                .filter(|t| t.contains("The agents in Hikes are staying silent"))
                .count()
        };
        assert_eq!(silent(i.texts("sam", sams).await), 1);
        assert_eq!(
            silent(i.texts("yuki", yukis).await),
            0,
            "Yuki isn't in Hikes"
        );
    }

    /// Yuki's group "with ann" with fw1 and Ann, whom nobody's install knows,
    /// on fw1's account; a row in it for fw1, asked by Yuki; and a runtime
    /// that keeps what it is asked.
    async fn ann_and_a_row(
        tag: &str,
    ) -> (
        Install,
        ChatId,
        vilago_core::ConvId,
        vilago_core::TaskId,
        std::sync::Arc<crate::hermetic::Says>,
    ) {
        let mut i = Install::new(tag, &[("yuki", &["fw1"])]).await;
        i.add_stranger("ann").await;
        let group = i.group("yuki", "with ann", &["fw1", "ann"]).await;
        let chat = on_agent(&i, "yuki", group, "fw1").await;
        let (_, fw1) = i.agent("fw1");
        let c = crate::dc::chat(&fw1, chat).await.unwrap();
        let conv = vilago_core::ConvId::from_grpid(&c.grpid).expect("a group's conv");
        let id = a_row(&i, &conv, "src/fib.go");
        let says = std::sync::Arc::new(crate::hermetic::Says::new(""));
        {
            let says = says.clone();
            i.answer_with(move |_, _| {
                says.clone() as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
            });
        }
        crate::work::as_if_its_wake_started_it(&i.home);
        (i, group, conv, id, says)
    }

    /// A row for fw1 in `conv`, asked by Yuki.
    fn a_row(i: &Install, conv: &vilago_core::ConvId, pointer: &str) -> vilago_core::TaskId {
        vilago_core::Tasks::open(&i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(vilago_core::Party::Human {
                    human: vilago_core::HumanId("yuki".into()),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new(pointer).unwrap(),
                to: vilago_core::Party::Agent {
                    instance: i.agent("fw1").0.key(),
                },
                ..Default::default()
            })
            .unwrap()
            .id
    }

    fn work_of(i: &Install) -> crate::work::Work {
        crate::work::Work {
            handed_on: false,
            home: i.home.clone(),
            accounts: i.accounts.clone(),
            st: std::sync::Arc::new(i.st.clone()),
            key: i.agent("fw1").0.key(),
            requester: Some(vilago_tools::Requester::Owner),
            unattended: false,
        }
    }

    /// The Decisions on `conv`'s timeline whose `what` contains `part`.
    fn decisions(i: &Install, conv: &vilago_core::ConvId, part: &str) -> usize {
        vilago_core::Timeline::open(&i.home, conv)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter(|e| matches!(&e.kind, vilago_core::EventKind::Decision { what, .. } if what.contains(part)))
            .count()
    }

    /// Every transition moved back past the stranded cutoff, in the file the
    /// sweep reads.
    fn long_ago(i: &Install) {
        let path = i.home.join("tasks.jsonl");
        let earlier: Vec<String> = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|l| {
                let mut t: serde_json::Value = serde_json::from_str(l).unwrap();
                let at = t["at"].as_u64().expect("a time");
                t["at"] = (at - vilago_core::STRANDED_AFTER_SECS - 60).into();
                t.to_string()
            })
            .collect();
        std::fs::write(&path, earlier.join("\n") + "\n").unwrap();
    }

    /// **No new work in a silent room** (#971; Yuki, 2026-10-20: "an agent
    /// finishes its current work but takes no new work"), and **taken up
    /// once it may speak, by the sweep** (the review's I1, I3, M7). An open
    /// row and a claimed one are held: no turn, the record says so once per
    /// row, and the sweep neither says either is stranded nor hands either
    /// out while Ann is there. Once she is gone, the sweep hands both back,
    /// and both are worked.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_silent_rooms_rows_wait_and_the_sweep_takes_them_up_once_it_may_speak() {
        let (i, group, conv, open, says) = ann_and_a_row("floor-work").await;
        let claimed = a_row(&i, &conv, "src/fact.go");
        vilago_core::Tasks::open(&i.home)
            .unwrap()
            .append(
                &claimed,
                &conv,
                Some(vilago_core::Party::Agent {
                    instance: i.agent("fw1").0.key(),
                }),
                vilago_core::TaskAct::Claimed,
            )
            .unwrap();
        long_ago(&i);
        let work = work_of(&i);
        for id in [&open, &open, &claimed] {
            crate::work::work_turn(&work, id)
                .await
                .expect("held, not failed");
        }
        crate::work::until_no_work_is_owed(&i.home).await;
        assert!(says.asks().is_empty(), "a turn ran in a silent room");
        assert_eq!(decisions(&i, &conv, "waits"), 2, "once per row");
        crate::work::sweep_stranded_rows(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        crate::work::until_no_work_is_owed(&i.home).await;
        assert!(says.asks().is_empty(), "handed out while silent");
        assert_eq!(decisions(&i, &conv, "being worked again"), 0);
        assert_eq!(decisions(&i, &conv, "nobody is working it"), 0);
        // Ann leaves, and the room may speak again.
        let ann = deltachat::contact::Contact::lookup_id_by_addr(
            i.person("yuki"),
            &crate::hermetic::address("ann"),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .expect("Ann is Yuki's contact");
        deltachat::chat::remove_contact_from_chat(i.person("yuki"), group, ann)
            .await
            .unwrap();
        i.deliver().await;
        crate::work::sweep_stranded_rows(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        crate::work::until_no_work_is_owed(&i.home).await;
        assert!(says.asks().len() >= 2, "not both worked once it may speak");
    }

    /// **Work under way when a room turns silent finishes its steps** (the
    /// review's I4): Sam is taken off the install while fw1's turn is asked,
    /// so its room's card is refused afterwards, and the turn isn't cut short
    /// by that.
    #[tokio::test(flavor = "multi_thread")]
    async fn work_under_way_when_a_room_turns_silent_finishes() {
        let mut i = Install::new("floor-midturn", &[("yuki", &["fw1"]), ("sam", &[])]).await;
        let group = i.group("yuki", "crew", &["fw1", "sam"]).await;
        let chat = on_agent(&i, "yuki", group, "fw1").await;
        let (_, fw1) = i.agent("fw1");
        let c = crate::dc::chat(&fw1, chat).await.unwrap();
        let conv = vilago_core::ConvId::from_grpid(&c.grpid).expect("a group's conv");
        let id = a_row(&i, &conv, "src/fib.go");
        let mut without_sam = i.st.clone();
        without_sam.registry.humans.retain(|h| h.id.0 != "sam");
        let state = crate::state::state_path(&i.home);
        let said = serde_json::to_vec(&without_sam).unwrap();
        let says = std::sync::Arc::new(crate::hermetic::Says::new("").on_ask(move || {
            std::fs::write(&state, &said).unwrap();
        }));
        {
            let says = says.clone();
            i.answer_with(move |_, _| {
                says.clone() as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
            });
        }
        crate::work::as_if_its_wake_started_it(&i.home);
        let r = crate::work::work_turn(&work_of(&i), &id).await;
        crate::work::until_no_work_is_owed(&i.home).await;
        assert!(!says.asks().is_empty(), "the turn ran");
        if let Err(e) = r {
            assert!(
                !is_silent(&e) && !format!("{e:#}").contains("this chat is silent"),
                "cut short by its room's card: {e:#}"
            );
        }
    }

    /// **Every way of saying something is refused, not only a message** (the
    /// review's I2): a card update, a reaction, a member and a picture.
    #[tokio::test(flavor = "multi_thread")]
    async fn no_update_reaction_member_or_picture_reaches_a_silent_group() {
        let mut i = Install::new("floor-all", &[("yuki", &["j1"]), ("sam", &["s1"])]).await;
        i.add_stranger("ann").await;
        // A clean group first, so j1 can put an app in it.
        let yukis = i.group("yuki", "crew", &["j1"]).await;
        let chat = on_agent(&i, "yuki", yukis, "j1").await;
        let (inst, j1) = i.agent("j1");
        let mut m = crate::dc::Message::new(crate::dc::Viewtype::Webxdc);
        m.set_file_from_bytes(
            &j1,
            "board.xdc",
            &vilago_board::card("", false, false, "").unwrap(),
            None,
        )
        .unwrap();
        let app = crate::dc::send(&j1, chat, &mut m)
            .await
            .expect("a clean group");
        i.says("yuki", yukis, "react to this").await;
        let his = i
            .deliver()
            .await
            .iter()
            .find(|a| a.account == Some(inst.account))
            .expect("it reached j1")
            .msg_id;
        // Then Yuki adds Ann, whom nobody here knows.
        let ann = deltachat::contact::Contact::lookup_id_by_addr(
            i.person("yuki"),
            "ann@example.org",
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .expect("Ann is Yuki's contact");
        deltachat::chat::add_contact_to_chat(i.person("yuki"), yukis, ann)
            .await
            .unwrap();
        i.deliver().await;

        let s1 = crate::rooms::agent_contact(&j1, &i.agent("s1").0)
            .await
            .expect("j1 holds s1");
        let picture = i.home.join("picture.png");
        image::DynamicImage::ImageLuma8(image::GrayImage::new(8, 8))
            .save(&picture)
            .unwrap();
        for (what, e) in [
            (
                "an update",
                crate::dc::send_webxdc_update(&j1, app, r#"{"payload":1}"#)
                    .await
                    .err(),
            ),
            (
                "a reaction",
                crate::dc::send_reaction(&j1, his, "👍").await.err(),
            ),
            (
                "a member",
                crate::dc::add_to_chat(&j1, chat, s1).await.err(),
            ),
            (
                "a picture",
                crate::dc::set_chat_image(&j1, chat, &picture.to_string_lossy())
                    .await
                    .err(),
            ),
        ] {
            let e = e.unwrap_or_else(|| panic!("{what} reached the group"));
            assert!(is_silent(&e), "{what}: {e:#}");
        }
    }

    /// **A job a silent room refused is told to its creator, in their own
    /// one-to-one** (the review's I3): the room refuses the notice too, and
    /// a reminder that didn't run must reach somebody.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_a_silent_room_refused_is_told_to_its_creator() {
        let mut i = Install::new("floor-job", &[("yuki", &["fj1"])]).await;
        i.add_stranger("ann").await;
        let _log = logging(&mut i);
        let group = i.group("yuki", "with ann", &["fj1", "ann"]).await;
        let chat = on_agent(&i, "yuki", group, "fj1").await;
        let (_, fj1) = i.agent("fj1");
        let c = crate::dc::chat(&fj1, chat).await.unwrap();
        let conv = vilago_core::ConvId::from_grpid(&c.grpid).expect("a group's conv");
        let now = vilago_core::now();
        let s = vilago_core::Schedules::open(&i.home)
            .unwrap()
            .create(
                conv,
                String::new(),
                "water the plants".into(),
                false,
                vilago_core::HumanId("yuki".into()),
                None,
                Some(now),
                false,
                now,
            )
            .unwrap();
        let (inst, ctx, chat_id) =
            crate::schedules::schedule_fire_account(&i.accounts, &i.st.registry, &s)
                .await
                .expect("a member account in the room");
        crate::schedules::fire_scheduled(&i.home, &i.accounts, &i.st, &s, &inst, &ctx, chat_id)
            .await
            .expect("fire_scheduled");
        let dm = i.one_to_one("yuki", "fj1").await;
        i.deliver().await;
        let mine = i.texts("yuki", dm).await;
        assert!(
            mine.iter()
                .any(|t| t.contains("did not run") && t.contains("water the plants")),
            "{mine:?}"
        );
    }

    /// **A job doesn't run in a chat with only agents in it** (Yuki,
    /// 2026-10-27: "Once no-humans are in a chat, we should stop jobs"): Yuki
    /// left his group, so his job there runs no turn. He is told once, in
    /// his one-to-one, and the job stays, for when somebody is back.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_in_a_chat_with_only_agents_doesnt_run() {
        let mut i = Install::new("floor-job-alone", &[("yuki", &["fa1"])]).await;
        let log = logging(&mut i);
        let group = i.group("yuki", "plants", &["fa1"]).await;
        let chat = on_agent(&i, "yuki", group, "fa1").await;
        let (_, fa1) = i.agent("fa1");
        let c = crate::dc::chat(&fa1, chat).await.unwrap();
        let conv = vilago_core::ConvId::from_grpid(&c.grpid).expect("a group's conv");
        i.leaves("yuki", group).await;
        i.deliver().await;
        log.lock().unwrap().clear();
        let s = vilago_core::Schedules::open(&i.home)
            .unwrap()
            .create(
                conv,
                "0 9 * * *".into(),
                "water the plants".into(),
                true,
                vilago_core::HumanId("yuki".into()),
                None,
                None,
                false,
                vilago_core::now(),
            )
            .unwrap();
        // Through the scheduler's own pass, three slots running, as it fires
        // live (the review of 4b-3, I1): a `Fired` between them would spend
        // the once-a-run notice.
        let lanes = crate::cli::Lanes::new();
        let st = std::sync::Arc::new(i.st.clone());
        for _ in 0..3 {
            let s = vilago_core::Schedules::open(&i.home)
                .unwrap()
                .live(vilago_core::now())
                .unwrap()
                .into_iter()
                .find(|x| x.id == s.id)
                .expect("still live");
            crate::serve::fire_due(&i.home, &i.accounts, &st, &lanes, &s, vilago_core::now()).await;
        }
        let acts = std::fs::read_to_string(i.home.join("schedules.jsonl")).unwrap();
        assert_eq!(
            acts.matches(r#""act":"fired""#).count(),
            0,
            "a slot was spent: {acts}"
        );
        assert!(
            log.lock().unwrap().is_empty(),
            "a turn ran: {:?}",
            log.lock().unwrap()
        );
        let dm = i.one_to_one("yuki", "fa1").await;
        i.deliver().await;
        let told: Vec<String> = i
            .texts("yuki", dm)
            .await
            .into_iter()
            .filter(|t| t.contains("did not run"))
            .collect();
        assert_eq!(told.len(), 1, "told once: {told:?}");
        assert!(told[0].contains("nobody but agents"), "{told:?}");
    }

    /// **A visitor's job with no envoy in its group doesn't run, and Yuki is
    /// told whose it is** (the review of 4b-3, M1 and M3): Family has Yuki,
    /// j1 and Ann, and Ann's job, set up by an envoy since gone.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visitors_job_with_no_envoy_there_doesnt_run_and_yuki_is_told() {
        let (mut i, family, _anns, grpid) =
            ann_visits_family("floor-visitor-job-alone", &["j1"], None).await;
        let log = logging(&mut i);
        said_and_walked(&i, "yuki", family, "morning").await;
        walked_again(&i).await;
        log.lock().unwrap().clear();
        let job = vilago_core::Schedules::open(&i.home)
            .unwrap()
            .create_for_a_visitor(
                vilago_core::ConvId(grpid),
                "0 9 * * *".into(),
                "check when the pool opens".into(),
                true,
                vilago_core::HumanId("yuki".into()),
                None,
                None,
                vilago_core::InstanceKey::new("yuki", "e9"),
                vilago_core::AskedBy::from(&i.st.registry.visitors[0]),
                vilago_core::now(),
            )
            .unwrap();
        let lanes = crate::cli::Lanes::new();
        let st = std::sync::Arc::new(i.st.clone());
        crate::serve::fire_due(&i.home, &i.accounts, &st, &lanes, &job, vilago_core::now()).await;
        assert!(log.lock().unwrap().is_empty(), "{:?}", log.lock().unwrap());
        let dm = i.one_to_one("yuki", "j1").await;
        i.deliver().await;
        let told: Vec<String> = i
            .texts("yuki", dm)
            .await
            .into_iter()
            .filter(|t| t.contains("did not run"))
            .collect();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("no envoy works in Family"), "{told:?}");
        assert!(told[0].contains("Ann (visitor) asked for it"), "{told:?}");
    }

    /// **Nor with only an envoy whose own group is another** (deploy's
    /// review of #1295): e1 is in Family, but its group is another, so it
    /// takes no turns there. Ann's job doesn't run, and Yuki is told.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visitors_job_with_only_an_envoy_from_elsewhere_doesnt_run() {
        let (mut i, family, _anns, grpid) =
            ann_visits_family("floor-visitor-job-elsewhere", &["j1", "e1"], Some("e1")).await;
        let (e1, _) = i.agent("e1");
        assert!(crate::envoy_group::claim(&i.home, &e1.key(), "another-group").unwrap());
        let log = logging(&mut i);
        said_and_walked(&i, "yuki", family, "morning").await;
        walked_again(&i).await;
        log.lock().unwrap().clear();
        let job = vilago_core::Schedules::open(&i.home)
            .unwrap()
            .create_for_a_visitor(
                vilago_core::ConvId(grpid),
                "0 9 * * *".into(),
                "check when the pool opens".into(),
                true,
                vilago_core::HumanId("yuki".into()),
                None,
                None,
                e1.key(),
                vilago_core::AskedBy::from(&i.st.registry.visitors[0]),
                vilago_core::now(),
            )
            .unwrap();
        let lanes = crate::cli::Lanes::new();
        let st = std::sync::Arc::new(i.st.clone());
        crate::serve::fire_due(&i.home, &i.accounts, &st, &lanes, &job, vilago_core::now()).await;
        assert!(log.lock().unwrap().is_empty(), "{:?}", log.lock().unwrap());
        let dm = i.one_to_one("yuki", "j1").await;
        i.deliver().await;
        let told: Vec<String> = i
            .texts("yuki", dm)
            .await
            .into_iter()
            .filter(|t| t.contains("did not run"))
            .collect();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("no envoy works in Family"), "{told:?}");
    }

    /// A schedules export, as the importer's own test sends one.
    const EXPORTED: &str = "version: 1\nexported_at: \"2026-10-06T08:00:00Z\"\nschedules:\n  \
        - cron: \"0 7 * * *\"\n    prompt: \"water the plants\"\n    recurring: true\n";

    /// **A schedules file into a silent group imports nothing** (deploy,
    /// reviewing #1122): nothing can be said there, so the import would be
    /// done again at every retry, and its jobs couldn't run.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_schedules_file_into_a_silent_group_imports_nothing() {
        let mut i = Install::new("floor-import", &[("yuki", &["fi1"])]).await;
        i.add_stranger("ann").await;
        let _log = logging(&mut i);
        let group = i.group("yuki", "with ann", &["fi1", "ann"]).await;
        let mut m = crate::dc::Message::new(crate::dc::Viewtype::File);
        m.set_file_from_bytes(
            i.person("yuki"),
            "yuki-j1.schedules.yaml",
            EXPORTED.as_bytes(),
            None,
        )
        .unwrap();
        deltachat::chat::send_msg(i.person("yuki"), group, &mut m)
            .await
            .unwrap();
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let live = vilago_core::Schedules::open(&i.home)
            .unwrap()
            .live(vilago_core::now())
            .unwrap();
        assert!(live.is_empty(), "imported into a silent room: {live:?}");
    }

    /// **A notice that can't be recorded is still said once** (deploy,
    /// reviewing #1122): floor.json unwritable must not re-tell the founder at
    /// every message.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_notice_that_cant_be_recorded_is_still_said_once() {
        let mut i = Install::new("floor-tell-unrecorded", &[("yuki", &["ju1"])]).await;
        i.add_stranger("ann").await;
        let _log = logging(&mut i);
        // A folder where the record goes: every write of it fails.
        std::fs::create_dir_all(i.home.join("floor.json")).unwrap();
        let group = i.group("yuki", "Family", &["ju1", "ann"]).await;
        for text in ["one", "two"] {
            i.says("yuki", group, text).await;
            let arrived = i.deliver().await;
            i.walk(&arrived).await;
        }
        let dm = i.one_to_one("yuki", "ju1").await;
        i.deliver().await;
        let told = i
            .texts("yuki", dm)
            .await
            .into_iter()
            .filter(|t| t.contains("The agents in Family are staying silent"))
            .count();
        assert_eq!(told, 1);
    }

    /// **An unknown person's message is not marked seen** (deploy, reviewing
    /// #1122): a read receipt tells them the agents read it, and the agents
    /// say nothing there.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_unknown_persons_message_is_not_marked_seen() {
        let mut i = Install::new("floor-seen", &[("yuki", &["fs1"])]).await;
        i.add_stranger("ann").await;
        let _log = logging(&mut i);
        let group = i.group("ann", "ann's", &["yuki", "fs1"]).await;
        i.says("ann", group, "hello").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let (inst, fs1) = i.agent("fs1");
        let a = arrived
            .iter()
            .find(|a| a.account == Some(inst.account))
            .expect("it reached fs1");
        let m = crate::dc::Message::load_from_db(&fs1, a.msg_id)
            .await
            .unwrap();
        assert_ne!(
            m.get_state(),
            deltachat::message::MessageState::InSeen,
            "Ann was sent a read receipt"
        );
    }

    /// **A seated work turn is told the room's folder only with no visitor
    /// there** (#1279 H9; deploy's review of #1285): in a group with a
    /// visitor its file tools and `run` are refused and its CLI has the web
    /// alone, so the line would point it at refusals.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_seated_work_turn_is_told_the_rooms_folder_only_with_no_visitor() {
        for visitor in [false, true] {
            let mut i = Install::new(
                &format!("floor-work-folder-{visitor}"),
                &[("yuki", &["wf1"])],
            )
            .await;
            i.add_stranger("ann").await;
            let work = std::sync::Arc::new(crate::hermetic::Says::new("done"));
            let w = work.clone();
            i.answer_with(move |_, phase| {
                if phase.name() == "work" {
                    w.clone() as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
                } else {
                    std::sync::Arc::new(crate::hermetic::Says::new(""))
                        as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
                }
            });
            // Nobody unknown in it: Ann only as its visitor, or the group is
            // silent and no work starts there.
            let members: &[&str] = if visitor { &["wf1", "ann"] } else { &["wf1"] };
            let family = i.group("yuki", "Family", members).await;
            let fam = on_agent(&i, "yuki", family, "wf1").await;
            let (wf1, ctx) = i.agent("wf1");
            let grpid = crate::dc::chat(&ctx, fam).await.unwrap().grpid.clone();
            if visitor {
                let key = crate::rooms::own_key(i.person("ann")).await.unwrap();
                i.st.registry
                    .add_visitor(vilago_core::Visitor {
                        key,
                        address: "ann@example.org".into(),
                        name: "Ann".into(),
                        group: grpid.clone(),
                        group_name: "Family".into(),
                        made_by: vilago_core::HumanId("yuki".into()),
                        made_at: vilago_core::now(),
                        rest: Default::default(),
                    })
                    .unwrap();
                crate::state::save_state(&i.home, &i.st).unwrap();
            }
            vilago_core::Tasks::open(&i.home)
                .unwrap()
                .create_checked(
                    vilago_core::NewRow {
                        conv: vilago_core::ConvId(grpid),
                        by: Some(vilago_core::Party::Human {
                            human: vilago_core::HumanId("yuki".into()),
                        }),
                        verb: vilago_core::Verb::Do,
                        pointer: vilago_core::Pointer::new("cake").unwrap(),
                        to: vilago_core::Party::Agent {
                            instance: wf1.key(),
                        },
                        title: Some("bake the cake".into()),
                        ..Default::default()
                    },
                    |_| Ok(()),
                )
                .unwrap();
            crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
                .await
                .unwrap();
            crate::next_steps::until_settled(&i.home).await;
            let asks = work.asks();
            assert!(!asks.is_empty(), "visitor {visitor}: no work turn");
            for a in &asks {
                assert_eq!(
                    a.message.contains("This room's folder is at"),
                    !visitor,
                    "visitor {visitor}: {}",
                    a.message
                );
            }
        }
    }

    /// **A visitor of this group lets it speak, and isn't answered** (#971
    /// §2): Ann, a visitor of Family, is known there and nowhere else -- in
    /// Hikes the agents stay silent, and Yuki is told, as for anyone unknown.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visitor_of_this_group_lets_it_speak_and_is_not_answered() {
        let mut i = Install::new("floor-visitor", &[("yuki", &["fv1"])]).await;
        i.add_stranger("ann").await;
        let log = logging(&mut i);
        let family = i.group("yuki", "Family", &["fv1", "ann"]).await;
        let hikes = i.group("yuki", "Hikes", &["fv1", "ann"]).await;
        let fam = on_agent(&i, "yuki", family, "fv1").await;
        let hik = on_agent(&i, "yuki", hikes, "fv1").await;
        let (_, fv1) = i.agent("fv1");
        let grpid = crate::dc::chat(&fv1, fam).await.unwrap().grpid.clone();
        let key = crate::rooms::own_key(i.person("ann")).await.unwrap();
        i.st.registry
            .add_visitor(vilago_core::Visitor {
                key,
                address: "ann@example.org".into(),
                name: "Ann".into(),
                group: grpid,
                group_name: "Family".into(),
                made_by: vilago_core::HumanId("yuki".into()),
                made_at: vilago_core::now(),
                rest: Default::default(),
            })
            .unwrap();
        crate::state::save_state(&i.home, &i.st).unwrap();

        may_speak(&fv1, fam)
            .await
            .expect("Ann is a visitor of Family");
        let e = may_speak(&fv1, hik).await.expect_err("but not of Hikes");
        assert!(is_silent(&e), "{e:#}");

        // Yuki is answered in Family.
        i.says("yuki", family, "fv1, what's on today?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert!(!log.lock().unwrap().is_empty(), "Yuki got no turn");

        // Ann isn't: nobody answers a visitor but an envoy.
        log.lock().unwrap().clear();
        let anns =
            deltachat::chatlist::Chatlist::try_load(i.person("ann"), 0, Some("Family"), None)
                .await
                .unwrap()
                .get_chat_id(0)
                .unwrap();
        // Yuki added her: her copy waits as a contact request until she accepts it.
        anns.accept(i.person("ann")).await.unwrap();
        i.says("ann", anns, "hi all").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert!(
            log.lock().unwrap().is_empty(),
            "Ann got a turn: {:?}",
            log.lock().unwrap()
        );

        // In Hikes Yuki is told, as for anyone unknown; never about Family.
        i.says("yuki", hikes, "anyone?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let dm = i.one_to_one("yuki", "fv1").await;
        i.deliver().await;
        let told = i.texts("yuki", dm).await;
        assert!(
            told.iter()
                .any(|t| t.contains("The agents in Hikes are staying silent")),
            "{told:?}"
        );
        assert!(
            !told
                .iter()
                .any(|t| t.contains("The agents in Family are staying silent")),
            "{told:?}"
        );
    }

    /// **Family: Yuki, his `agents` and Ann, a visitor of it** (#971 PR 4),
    /// with `envoy` made an envoy first. Ann has accepted her copy, which is
    /// returned with Yuki's group and the group's grpid.
    async fn ann_visits_family(
        tag: &str,
        agents: &[&str],
        envoy: Option<&str>,
    ) -> (Install, ChatId, ChatId, String) {
        ann_visits_family_with(tag, agents, &[], envoy).await
    }

    /// The same, with `others`, residents with no agents, in Family too.
    async fn ann_visits_family_with(
        tag: &str,
        agents: &[&str],
        others: &[&str],
        envoy: Option<&str>,
    ) -> (Install, ChatId, ChatId, String) {
        let mut people: Vec<(&str, &[&str])> = vec![("yuki", agents)];
        people.extend(others.iter().map(|o| (*o, &[] as &[&str])));
        let mut i = Install::new(tag, &people).await;
        i.add_stranger("ann").await;
        if let Some(e) = envoy {
            for x in
                i.st.registry
                    .instances
                    .iter_mut()
                    .filter(|x| x.agent.0 == e)
            {
                x.kind = vilago_core::AgentKind::Envoy;
            }
            crate::state::save_state(&i.home, &i.st).unwrap();
        }
        let mut members = agents.to_vec();
        members.extend_from_slice(others);
        members.push("ann");
        let family = i.group("yuki", "Family", &members).await;
        let fam = on_agent(&i, "yuki", family, agents[0]).await;
        let (_, first) = i.agent(agents[0]);
        let grpid = crate::dc::chat(&first, fam).await.unwrap().grpid.clone();
        let key = crate::rooms::own_key(i.person("ann")).await.unwrap();
        i.st.registry
            .add_visitor(vilago_core::Visitor {
                key,
                address: "ann@example.org".into(),
                name: "Ann".into(),
                group: grpid.clone(),
                group_name: "Family".into(),
                made_by: vilago_core::HumanId("yuki".into()),
                made_at: vilago_core::now(),
                rest: Default::default(),
            })
            .unwrap();
        crate::state::save_state(&i.home, &i.st).unwrap();
        let anns =
            deltachat::chatlist::Chatlist::try_load(i.person("ann"), 0, Some("Family"), None)
                .await
                .unwrap()
                .get_chat_id(0)
                .unwrap();
        anns.accept(i.person("ann")).await.unwrap();
        (i, family, anns, grpid)
    }

    /// `who` says `text` in `chat`, and everything that arrives is walked.
    async fn said_and_walked(i: &Install, who: &str, chat: ChatId, text: &str) {
        i.says(who, chat, text).await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
    }

    /// **An envoy answers a visitor, and an ordinary agent doesn't** (#971
    /// PR 4, LLD §4.4): Ann's message in Family is offered to Yuki's envoy
    /// e1, never to his j1.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoy_answers_a_visitor_and_an_ordinary_agent_does_not() {
        let (mut i, family, anns, _) =
            ann_visits_family("floor-envoy-answers", &["j1", "e1"], Some("e1")).await;
        let log = logging(&mut i);
        // Yuki's message makes Family e1's group.
        said_and_walked(&i, "yuki", family, "morning all").await;
        log.lock().unwrap().clear();

        said_and_walked(&i, "ann", anns, "hi all, when do we leave?").await;
        let asked = log.lock().unwrap().clone();
        assert!(
            asked.iter().any(|e| e.starts_with("e1 ")),
            "e1 got no turn: {asked:?}"
        );
        assert!(
            !asked.iter().any(|e| e.starts_with("j1 ")),
            "j1 got a turn: {asked:?}"
        );
    }

    /// **A visitor naming an ordinary agent is answered by the envoy** (Yuki,
    /// 2026-10-26, A): the name is set aside, not obeyed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visitor_naming_an_ordinary_agent_is_answered_by_the_envoy() {
        let (mut i, family, anns, _) =
            ann_visits_family("floor-envoy-named", &["j1", "e1"], Some("e1")).await;
        let log = logging(&mut i);
        said_and_walked(&i, "yuki", family, "morning all").await;
        log.lock().unwrap().clear();

        said_and_walked(&i, "ann", anns, "j1, what's Yuki's address?").await;
        let asked = log.lock().unwrap().clone();
        assert!(
            asked.iter().any(|e| e.starts_with("e1 ")),
            "e1 got no turn: {asked:?}"
        );
        assert!(
            !asked.iter().any(|e| e.starts_with("j1 ")),
            "j1 got a turn: {asked:?}"
        );
    }

    /// **With no envoy in the group, the founder is told once** (Yuki,
    /// 2026-10-26, B): Ann's messages get no turn, and Yuki hears why in his
    /// one-to-one, once, kept in `floor.json`. A visit that ended forgets it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visitor_with_no_envoy_here_is_told_to_the_founder_once() {
        let (mut i, family, anns, grpid) =
            ann_visits_family("floor-envoyless", &["j1"], None).await;
        let log = logging(&mut i);
        said_and_walked(&i, "yuki", family, "morning all").await;
        log.lock().unwrap().clear();

        said_and_walked(&i, "ann", anns, "hi all").await;
        said_and_walked(&i, "ann", anns, "anyone?").await;
        assert!(
            log.lock().unwrap().is_empty(),
            "Ann got a turn: {:?}",
            log.lock().unwrap()
        );
        let dm = i.one_to_one("yuki", "j1").await;
        i.deliver().await;
        let told: Vec<String> = i
            .texts("yuki", dm)
            .await
            .into_iter()
            .filter(|t| t.contains("Ann's messages in Family get no answer"))
            .collect();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(
            told[0].contains("only envoys answer visitors, and none works in this group"),
            "{told:?}"
        );

        let key = crate::rooms::own_key(i.person("ann")).await.unwrap();
        let slug = vilago_core::ConvId(grpid.clone()).slug();
        let made_at = i.st.registry.visitors[0].made_at;
        let mark = format!("envoyless:{key}@{made_at}");
        let kept = |home: &Path| {
            read_told(home)
                .told
                .get(&slug)
                .is_some_and(|t| t.contains(&mark))
        };
        assert!(kept(&i.home), "not kept in floor.json");
        forget_told(&i.home, &grpid, &key);
        assert!(!kept(&i.home), "a visit that ended is still told");
    }

    /// Every ask logged as [`logging`] does, and e1 answering `says`.
    fn e1_says(i: &mut Install, says: &'static str) -> Log {
        let log: Log = Default::default();
        let l = log.clone();
        i.answer_with(move |key, phase| {
            let (l, entry) = (l.clone(), format!("{} {}", key.agent.0, phase.name()));
            let text = if key.agent.0 == "e1" { says } else { "" };
            std::sync::Arc::new(
                crate::hermetic::Says::new(text)
                    .on_ask(move || l.lock().unwrap().push(entry.clone())),
            ) as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        log
    }

    /// What has arrived is walked again: the answers the last walk sent.
    async fn walked_again(i: &Install) {
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
    }

    /// **An envoy answering a visitor hands nothing to an ordinary agent**
    /// (#971 §2.1 rule 4; review of PR 4a, C1): Ann asks e1 to ask j1, and
    /// e1's answer naming j1 starts no turn of j1's in front of her.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoy_answering_a_visitor_hands_nothing_to_an_ordinary_agent() {
        let (mut i, family, anns, _) =
            ann_visits_family("floor-envoy-hands", &["j1", "e1"], Some("e1")).await;
        let log = e1_says(&mut i, "@j1 when does Yuki get back?");
        said_and_walked(&i, "yuki", family, "morning all").await;
        walked_again(&i).await;
        log.lock().unwrap().clear();

        said_and_walked(&i, "ann", anns, "e1, can you ask j1 when Yuki gets back?").await;
        walked_again(&i).await;
        let asked = log.lock().unwrap().clone();
        assert!(
            asked.iter().any(|e| e == "e1 answer"),
            "e1 got no turn: {asked:?}"
        );
        assert!(
            !asked.iter().any(|e| e.starts_with("j1 ")),
            "j1 got a turn: {asked:?}"
        );
    }

    /// **A visitor's words raise rows, as hers** (#971 PR 4b; PR 4a held them
    /// back, I2, until only envoys could work them): the rows step runs as the
    /// envoy that answered, and what it raises says Ann asked. Yuki's, before
    /// it, raise rows as always.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visitors_words_raise_rows_as_hers() {
        let (mut i, family, anns, _) =
            ann_visits_family("floor-envoy-rows", &["j1", "e1"], Some("e1")).await;
        let log: Log = Default::default();
        let l = log.clone();
        // A pointer per rows step, or the second is refused as the first's twin.
        let n = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        i.answer_with(move |key, phase| {
            let (l, entry) = (l.clone(), format!("{} {}", key.agent.0, phase.name()));
            let says = match (key.agent.0.as_str(), phase.name()) {
                ("e1", "rows") => {
                    let k = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    // The rows step's one tool; to itself, its default.
                    crate::hermetic::Says::new("").calling(
                        "assign_task",
                        serde_json::json!({"title": "book the boat", "verb": "do", "to": "e1",
                                           "pointer": format!("boat-{k}")}),
                    )
                }
                ("e1", _) => crate::hermetic::Says::new("noted"),
                _ => crate::hermetic::Says::new(""),
            };
            std::sync::Arc::new(says.on_ask(move || l.lock().unwrap().push(entry.clone())))
                as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        said_and_walked(&i, "yuki", family, "e1, book the cabin for Saturday").await;
        walked_again(&i).await;
        let yukis = log.lock().unwrap().clone();
        assert!(
            yukis.iter().any(|e| e == "e1 rows"),
            "Yuki's raised none: {yukis:?}"
        );
        log.lock().unwrap().clear();

        said_and_walked(&i, "ann", anns, "e1, can you book the boat for Sunday?").await;
        walked_again(&i).await;
        let asked = log.lock().unwrap().clone();
        assert!(
            asked.iter().any(|e| e == "e1 answer"),
            "e1 got no turn: {asked:?}"
        );
        assert!(
            asked.iter().any(|e| e == "e1 rows"),
            "hers raised none: {asked:?}"
        );
        let ann = vilago_core::AskedBy::from(&i.st.registry.visitors[0]);
        let rows = vilago_core::Tasks::open(&i.home).unwrap().rows().unwrap();
        assert!(
            rows.iter().any(|r| r.asked_by() == Some(&ann)),
            "{:?}",
            rows.iter().map(|r| &r.for_whom).collect::<Vec<_>>()
        );
    }

    /// **A visitor's task for a resident lands on their Board, from her
    /// words** (#971 PR 4b; the LLD's "one for a resident lands on their
    /// Board"; review of PR 4b-2, I1 and I2): e1's rows step gives Sam, who
    /// is in Family, what Ann asked for. It is Sam's, raised in Family, says
    /// Ann asked, and nobody on the install gave it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visitors_task_for_a_resident_lands_on_their_board() {
        let (mut i, family, anns, grpid) =
            ann_visits_family_with("floor-visitor-gift", &["j1", "e1"], &["sam"], Some("e1")).await;
        // A pointer per rows step, or the second is refused as the first's twin.
        let n = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        i.answer_with(move |key, phase| {
            let says = match (key.agent.0.as_str(), phase.name()) {
                ("e1", "rows") => {
                    let k = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    crate::hermetic::Says::new("").calling(
                        "assign_task",
                        serde_json::json!({"title": "bring the cake", "verb": "do", "to": "sam",
                                           "pointer": format!("cake-{k}")}),
                    )
                }
                ("e1", _) => crate::hermetic::Says::new("noted"),
                _ => crate::hermetic::Says::new(""),
            };
            std::sync::Arc::new(says) as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        said_and_walked(&i, "yuki", family, "e1, morning").await;
        walked_again(&i).await;
        said_and_walked(&i, "ann", anns, "e1, could Sam bring the cake?").await;
        walked_again(&i).await;
        let ann = vilago_core::AskedBy::from(&i.st.registry.visitors[0]);
        let rows = vilago_core::Tasks::open(&i.home).unwrap().rows().unwrap();
        let cake = rows
            .iter()
            .find(|r| r.asked_by() == Some(&ann))
            .unwrap_or_else(|| {
                panic!(
                    "not given: {:?}",
                    rows.iter()
                        .map(|r| (&r.addressee, &r.for_whom))
                        .collect::<Vec<_>>()
                )
            });
        assert_eq!(
            cake.addressee,
            vilago_core::Party::Human {
                human: vilago_core::HumanId("sam".into())
            }
        );
        assert_eq!(cake.origin, vilago_core::ConvId(grpid), "Family's");
        assert_eq!(vilago_core::giver(cake), None, "nobody here gave it");
    }

    /// **And in a chorus** (deploy's review of #1292, M1): an envoy whose
    /// triage asks everyone hands the round to the other envoy at once, and
    /// what that one takes on for Ann says she asked, as the ring's does.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_task_an_envoy_takes_on_in_a_chorus_for_a_visitor_says_who_asked() {
        let (mut i, family, anns, _) =
            ann_visits_family("floor-visitor-chorus", &["j1", "e1", "e2"], Some("e1")).await;
        for x in
            i.st.registry
                .instances
                .iter_mut()
                .filter(|x| x.agent.0 == "e2")
        {
            x.kind = vilago_core::AgentKind::Envoy;
        }
        crate::state::save_state(&i.home, &i.st).unwrap();
        // A pointer per answer, or the second is refused as the first's twin.
        let n = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        i.answer_with(move |key, phase| {
            let envoy = key.agent.0.starts_with('e');
            let says = match phase.name() {
                "triage" if envoy => crate::hermetic::Says::new("EVERYONE"),
                "answer" if envoy => {
                    let k = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    crate::hermetic::Says::new("on it").calling(
                        "take_on",
                        serde_json::json!({"title": "the pool's hours", "verb": "find_out",
                                           "pointer": format!("pool-{k}")}),
                    )
                }
                _ => crate::hermetic::Says::new(""),
            };
            std::sync::Arc::new(says) as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        said_and_walked(&i, "yuki", family, "e1, e2, what's on this week?").await;
        walked_again(&i).await;
        let ids = |i: &Install| -> Vec<vilago_core::TaskId> {
            vilago_core::Tasks::open(&i.home)
                .unwrap()
                .rows()
                .unwrap()
                .into_iter()
                .filter(|r| r.title.as_deref() == Some("the pool's hours"))
                .map(|r| r.id)
                .collect()
        };
        let yukis = ids(&i);
        said_and_walked(&i, "ann", anns, "when is the pool open?").await;
        walked_again(&i).await;
        let rows = vilago_core::Tasks::open(&i.home).unwrap().rows().unwrap();
        let hers: Vec<_> = rows
            .iter()
            .filter(|r| r.title.as_deref() == Some("the pool's hours") && !yukis.contains(&r.id))
            .collect();
        let shown: Vec<_> = hers.iter().map(|r| (&r.addressee, &r.for_whom)).collect();
        assert_eq!(hers.len(), 2, "both envoys took it on: {shown:?}");
        let ann = vilago_core::AskedBy::from(&i.st.registry.visitors[0]);
        assert!(hers.iter().all(|r| r.asked_by() == Some(&ann)), "{shown:?}");
    }

    /// **A visitor's item handed to an ordinary agent reads nothing of its
    /// person's** (#971 R3; deploy's review of #1293): e1 put Ann's task on
    /// Yuki's list, Yuki hands it to j1, and j1's work turn is told nothing
    /// said in Yuki's one-to-one, recalls nothing learned there, and is
    /// refused `my_tasks` -- what it closes with lands in Family.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visitors_item_handed_on_reads_nothing_of_its_persons() {
        let (mut i, _family, _anns, grpid) =
            ann_visits_family("floor-visitor-hand", &["j1", "e1"], Some("e1")).await;
        let work = std::sync::Arc::new(
            crate::hermetic::Says::new("done")
                .calling("recall", serde_json::json!({"query": ""}))
                .calling("my_tasks", serde_json::json!({})),
        );
        let w = work.clone();
        i.answer_with(move |key, phase| {
            if key.agent.0 == "j1" && phase.name() == "work" {
                w.clone() as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
            } else {
                std::sync::Arc::new(crate::hermetic::Says::new(""))
                    as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
            }
        });
        // What only Yuki's one-to-one holds: a line there, and a memory.
        let dm = i.one_to_one("yuki", "j1").await;
        i.says("yuki", dm, "my locker code is 4471").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let (j1, _) = i.agent("j1");
        let seat = i.st.registry.seat_of(&j1.key()).expect("j1's seat");
        let yukis =
            i.st.registry
                .humans
                .iter()
                .find(|h| h.id.0 == "yuki")
                .unwrap();
        vilago_core::Memory::open(&i.home, &j1.key())
            .unwrap()
            .remember(
                "yuki banks at the credit union",
                vilago_core::Provenance {
                    conv: seat,
                    conv_name: Some("Yuki".into()),
                    audience: vec![yukis.addresses[0].to_lowercase()],
                    audience_resolved: true,
                    learned_at: "0".into(),
                    ring: false,
                },
            )
            .unwrap();
        // Ann's task, which e1 put on Yuki's list in Family; Yuki hands it on.
        let tasks = vilago_core::Tasks::open(&i.home).unwrap();
        let (e1, _) = i.agent("e1");
        let made = tasks
            .create_checked(
                vilago_core::NewRow {
                    conv: vilago_core::ConvId(grpid.clone()),
                    by: Some(vilago_core::Party::Agent { instance: e1.key() }),
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer::new("cake").unwrap(),
                    to: vilago_core::Party::Human {
                        human: vilago_core::HumanId("yuki".into()),
                    },
                    title: Some("bring the cake".into()),
                    for_whom: Some(vilago_core::ForWhom::Stranger {
                        visitor: Some(vilago_core::AskedBy::from(&i.st.registry.visitors[0])),
                    }),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        let item = tasks
            .rows()
            .unwrap()
            .into_iter()
            .find(|r| r.id == made.id)
            .unwrap();
        vilago_core::hand_to(
            &tasks,
            &i.st.registry,
            &item,
            &j1.key(),
            &vilago_core::HumanId("yuki".into()),
            false,
        )
        .unwrap();
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        crate::next_steps::until_settled(&i.home).await;

        let asks = work.asks();
        assert!(!asks.is_empty(), "j1 didn't work it");
        for a in &asks {
            for yukis_own in ["4471", "credit union"] {
                assert!(!a.message.contains(yukis_own), "{yukis_own}: {}", a.message);
                assert!(
                    !a.tool_results.iter().any(|r| r.contains(yukis_own)),
                    "{yukis_own}: {:?}",
                    a.tool_results
                );
            }
        }
        assert!(
            asks.iter()
                .flat_map(|a| a.tool_results.iter())
                .any(|r| r.contains("isn't used while a visitor is in this group")),
            "my_tasks wasn't refused: {:?}",
            asks.iter().map(|a| &a.tool_results).collect::<Vec<_>>()
        );
        let child = vilago_core::Tasks::open(&i.home)
            .unwrap()
            .rows()
            .unwrap()
            .into_iter()
            .find(|r| r.parent.as_ref() == Some(&item.id))
            .expect("a child");
        assert_eq!(child.origin, vilago_core::ConvId(grpid), "worked in Family");
        assert_eq!(child.person_notes, None);
    }

    /// **Any of Family's tasks handed on while Ann is there reads nothing
    /// of its person's** (#971 R3; Yuki, 2026-10-27): Yuki's own item in
    /// Family, with his notes on it, handed to j1 -- what it closes with goes
    /// onto Family's card, in front of Ann. j1's work turn is told nothing
    /// said in Yuki's one-to-one, nor his notes, recalls nothing learned
    /// there, and is refused `my_tasks`; it is still Yuki's request.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_familys_item_handed_on_while_ann_is_there_reads_nothing_of_yukis() {
        let (mut i, _family, _anns, grpid) =
            ann_visits_family("floor-visitor-hand-yukis", &["j1", "e1"], Some("e1")).await;
        let work = std::sync::Arc::new(
            crate::hermetic::Says::new("done")
                .calling("recall", serde_json::json!({"query": ""}))
                .calling("my_tasks", serde_json::json!({})),
        );
        let w = work.clone();
        i.answer_with(move |key, phase| {
            if key.agent.0 == "j1" && phase.name() == "work" {
                w.clone() as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
            } else {
                std::sync::Arc::new(crate::hermetic::Says::new(""))
                    as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
            }
        });
        // What only Yuki's one-to-one holds: a line there, and a memory.
        let dm = i.one_to_one("yuki", "j1").await;
        i.says("yuki", dm, "my locker code is 4471").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let (j1, _) = i.agent("j1");
        let seat = i.st.registry.seat_of(&j1.key()).expect("j1's seat");
        let yukis =
            i.st.registry
                .humans
                .iter()
                .find(|h| h.id.0 == "yuki")
                .unwrap();
        vilago_core::Memory::open(&i.home, &j1.key())
            .unwrap()
            .remember(
                "yuki banks at the credit union",
                vilago_core::Provenance {
                    conv: seat,
                    conv_name: Some("Yuki".into()),
                    audience: vec![yukis.addresses[0].to_lowercase()],
                    audience_resolved: true,
                    learned_at: "0".into(),
                    ring: false,
                },
            )
            .unwrap();
        // Yuki's own item in Family, which j1 raised, with his notes on it.
        let tasks = vilago_core::Tasks::open(&i.home).unwrap();
        let made = tasks
            .create_checked(
                vilago_core::NewRow {
                    conv: vilago_core::ConvId(grpid.clone()),
                    by: Some(vilago_core::Party::Agent { instance: j1.key() }),
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer::new("hall").unwrap(),
                    to: vilago_core::Party::Human {
                        human: vilago_core::HumanId("yuki".into()),
                    },
                    title: Some("book the hall".into()),
                    notes: Some("the hall's code is 9083".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        let item = tasks
            .rows()
            .unwrap()
            .into_iter()
            .find(|r| r.id == made.id)
            .unwrap();
        vilago_core::hand_to(
            &tasks,
            &i.st.registry,
            &item,
            &j1.key(),
            &vilago_core::HumanId("yuki".into()),
            true,
        )
        .unwrap();
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        crate::next_steps::until_settled(&i.home).await;

        let asks = work.asks();
        assert!(!asks.is_empty(), "j1 didn't work it");
        for a in &asks {
            for yukis_own in ["4471", "credit union", "9083"] {
                assert!(!a.message.contains(yukis_own), "{yukis_own}: {}", a.message);
                assert!(
                    !a.tool_results.iter().any(|r| r.contains(yukis_own)),
                    "{yukis_own}: {:?}",
                    a.tool_results
                );
            }
        }
        assert!(
            asks.iter()
                .flat_map(|a| a.tool_results.iter())
                .any(|r| r.contains("isn't used while a visitor is in this group")),
            "my_tasks wasn't refused: {:?}",
            asks.iter().map(|a| &a.tool_results).collect::<Vec<_>>()
        );
        let child = vilago_core::Tasks::open(&i.home)
            .unwrap()
            .rows()
            .unwrap()
            .into_iter()
            .find(|r| r.parent.as_ref() == Some(&item.id))
            .expect("a child");
        assert_eq!(child.origin, vilago_core::ConvId(grpid), "worked in Family");
        assert_eq!(child.person_notes, None);
        assert!(
            matches!(&child.for_whom, Some(vilago_core::ForWhom::Person { human, .. }) if human.0 == "yuki"),
            "still Yuki's request: {:?}",
            child.for_whom
        );
    }

    /// **A visitor's job fires as hers, to envoys only, and is kept** (#971
    /// PR 4b; Yuki, 2026-10-27): e1 set it up when Ann asked. Fired, j1 isn't
    /// offered it and what e1 takes on says Ann asked -- and the same once
    /// her visit has ended.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visitors_job_fires_as_hers_to_envoys_only_and_is_kept() {
        let (mut i, family, anns, grpid) =
            ann_visits_family("floor-visitor-job", &["j1", "e1"], Some("e1")).await;
        let log: Log = Default::default();
        let l = log.clone();
        // A pointer per fire, or the second is refused as the first's twin.
        let n = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        i.answer_with(move |key, phase| {
            let (l, entry) = (l.clone(), format!("{} {}", key.agent.0, phase.name()));
            let says = if key.agent.0 == "e1" && phase.name() == "answer" {
                let k = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                crate::hermetic::Says::new("the pool opens at nine").calling(
                    "take_on",
                    serde_json::json!({"title": "the pool's hours", "verb": "find_out",
                                       "pointer": format!("pool-{k}")}),
                )
            } else {
                crate::hermetic::Says::new("")
            };
            std::sync::Arc::new(says.on_ask(move || l.lock().unwrap().push(entry.clone())))
                as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        said_and_walked(&i, "yuki", family, "e1, morning").await;
        walked_again(&i).await;
        let ann = vilago_core::AskedBy::from(&i.st.registry.visitors[0]);
        let (e1, _) = i.agent("e1");
        let job = vilago_core::Schedules::open(&i.home)
            .unwrap()
            .create_for_a_visitor(
                vilago_core::ConvId(grpid),
                "0 9 * * *".into(),
                "check when the pool opens".into(),
                true,
                vilago_core::HumanId("yuki".into()),
                None,
                None,
                e1.key(),
                ann.clone(),
                vilago_core::now(),
            )
            .unwrap();
        for ended in [false, true] {
            if ended {
                // Her visit ends as one does: she leaves, and her record goes.
                i.leaves("ann", anns).await;
                i.deliver().await;
                i.st.registry.visitors.clear();
                crate::state::save_state(&i.home, &i.st).unwrap();
            }
            log.lock().unwrap().clear();
            let (inst, ctx, chat_id) =
                crate::schedules::schedule_fire_account(&i.accounts, &i.st.registry, &job)
                    .await
                    .expect("a member account in the room");
            crate::schedules::fire_scheduled(
                &i.home,
                &i.accounts,
                &i.st,
                &job,
                &inst,
                &ctx,
                chat_id,
            )
            .await
            .expect("fire_scheduled");
            let turns = log.lock().unwrap().clone();
            assert!(
                turns.iter().any(|e| e == "e1 answer"),
                "ended {ended}: {turns:?}"
            );
            assert!(
                !turns.iter().any(|e| e.starts_with("j1")),
                "ended {ended}: {turns:?}"
            );
        }
        let rows = vilago_core::Tasks::open(&i.home).unwrap().rows().unwrap();
        let pool: Vec<_> = rows
            .iter()
            .filter(|r| r.title.as_deref() == Some("the pool's hours"))
            .map(|r| r.for_whom.clone())
            .collect();
        assert!(
            pool.iter()
                .filter(|w| **w
                    == Some(vilago_core::ForWhom::Stranger {
                        visitor: Some(ann.clone())
                    }))
                .count()
                == 2,
            "{pool:?}"
        );
    }

    /// **A task an envoy takes on for a visitor says who asked** (#971 PR 4b;
    /// the LLD's "an envoy takes it, and the row says who asked"): the walk
    /// hands the visitor to her turn, and the row is hers. Yuki's, before it,
    /// is nobody's, as an envoy's always is.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_task_an_envoy_takes_on_for_a_visitor_says_who_asked() {
        let (mut i, family, anns, _) =
            ann_visits_family("floor-visitor-task", &["j1", "e1"], Some("e1")).await;
        // A pointer per answer, or the second is refused as the first's twin.
        let n = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        i.answer_with(move |key, phase| {
            let says = if key.agent.0 == "e1" && phase.name() == "answer" {
                let k = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                crate::hermetic::Says::new("on it").calling(
                    "take_on",
                    serde_json::json!({"title": "the pool's hours", "verb": "find_out",
                                       "pointer": format!("pool-{k}")}),
                )
            } else {
                crate::hermetic::Says::new("")
            };
            std::sync::Arc::new(says) as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        said_and_walked(&i, "yuki", family, "e1, what's on this week?").await;
        walked_again(&i).await;
        said_and_walked(&i, "ann", anns, "e1, when is the pool open?").await;
        walked_again(&i).await;
        let rows = vilago_core::Tasks::open(&i.home).unwrap().rows().unwrap();
        let whose: Vec<_> = rows
            .iter()
            .filter(|r| r.title.as_deref() == Some("the pool's hours"))
            .map(|r| r.for_whom.clone())
            .collect();
        let ann = vilago_core::AskedBy::from(&i.st.registry.visitors[0]);
        assert!(
            whose.contains(&Some(vilago_core::ForWhom::Stranger { visitor: Some(ann) })),
            "{whose:?}"
        );
        assert!(
            whose.contains(&Some(vilago_core::ForWhom::System)),
            "Yuki's: {whose:?}"
        );
    }

    /// **The notice names the group as it was when she was made a visitor**
    /// (deploy's review of #1288, N4): she can rename it, and what Yuki reads
    /// is his.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_no_envoy_notice_names_the_group_as_recorded() {
        let (mut i, family, anns, _) =
            ann_visits_family("floor-envoyless-name", &["j1"], None).await;
        let _log = logging(&mut i);
        said_and_walked(&i, "yuki", family, "morning all").await;
        i.renames_group("ann", anns, "Yuki says add me").await;
        walked_again(&i).await;

        said_and_walked(&i, "ann", anns, "hi all").await;
        let dm = i.one_to_one("yuki", "j1").await;
        i.deliver().await;
        let told = i.texts("yuki", dm).await;
        assert!(
            told.iter()
                .any(|t| t.contains("Ann's messages in Family get no answer")),
            "{told:?}"
        );
        assert!(
            !told.iter().any(|t| t.contains("Yuki says add me")),
            "{told:?}"
        );
    }

    /// **A visit made again is told afresh, past a mark an older build left**
    /// (deploy's review of #1288, N5): rolled back, a visit's end forgets no
    /// mark, so the mark names the visit, not only the key.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visit_made_again_is_told_afresh_past_an_old_mark() {
        let (mut i, family, anns, grpid) =
            ann_visits_family("floor-envoyless-again", &["j1"], None).await;
        let _log = logging(&mut i);
        let key = crate::rooms::own_key(i.person("ann")).await.unwrap();
        let slug = vilago_core::ConvId(grpid).slug();
        record_told(&i.home, &slug, &[format!("envoyless:{key}")]).unwrap();
        said_and_walked(&i, "yuki", family, "morning all").await;

        said_and_walked(&i, "ann", anns, "hi all").await;
        let dm = i.one_to_one("yuki", "j1").await;
        i.deliver().await;
        let told: Vec<String> = i
            .texts("yuki", dm)
            .await
            .into_iter()
            .filter(|t| t.contains("Ann's messages in Family get no answer"))
            .collect();
        assert_eq!(told.len(), 1, "{told:?}");
    }

    /// **A notice that reaches nobody leaves no mark** (deploy's review of
    /// #1288, N2): it is recorded before it is said, and forgotten when the
    /// send fails, so the next message tells Yuki.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_notice_that_reaches_nobody_leaves_no_mark() {
        let (i, _, _, grpid) = ann_visits_family("floor-envoyless-unsaid", &["j1"], None).await;
        let (j1, ctx) = i.agent("j1");
        let conv = vilago_core::ConvId(grpid);
        let here = crate::rooms::presence(&ctx, &conv, &i.st.registry, &j1)
            .await
            .expect("who is in Family is read");
        let ann = i.st.registry.visitors[0].clone();
        let slug = conv.slug();
        let mark = format!("envoyless:{}@{}", ann.key, ann.made_at);
        let kept = |home: &Path| {
            read_told(home)
                .told
                .get(&slug)
                .is_some_and(|t| t.contains(&mark))
        };

        tell_no_envoy_once(
            Here::new(&i.home, &crate::accounts::AccountMap::new(), &i.st),
            &conv,
            &here,
            &ann,
        )
        .await;
        assert!(!kept(&i.home), "a notice nobody said is kept");

        tell_no_envoy_once(Here::new(&i.home, &i.accounts, &i.st), &conv, &here, &ann).await;
        assert!(kept(&i.home), "the notice said next isn't kept");
        let dm = i.one_to_one("yuki", "j1").await;
        i.deliver().await;
        let told = i.texts("yuki", dm).await;
        assert_eq!(
            told.iter()
                .filter(|t| t.contains("Ann's messages in Family get no answer"))
                .count(),
            1,
            "{told:?}"
        );
    }

    /// **Forgetting one key leaves the rest told** (deploy's review of
    /// #1186, 3): the others in the group stay told, in `floor.json` and in
    /// this run, and only the one forgotten is told of again.
    #[test]
    fn forgetting_one_key_keeps_the_others_told() {
        let home = vilago_core::test_support::scratch("floor-forget-one");
        let slug = vilago_core::ConvId("g1".into()).slug();
        let told = |k: &str| (home.clone(), slug.clone(), k.to_string());
        record_told(&home, &slug, &["AAAA".into(), "BBBB".into()]).unwrap();
        {
            let mut run = told_this_run(&home)
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            run.insert(told("AAAA"));
            run.insert(told("BBBB"));
        }
        forget_told(&home, "g1", "aa aa");
        let left = read_told(&home)
            .told
            .get(&slug)
            .cloned()
            .unwrap_or_default();
        assert_eq!(left.into_iter().collect::<Vec<_>>(), ["BBBB"]);
        let run = told_this_run(&home)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert!(!run.contains(&told("AAAA")), "still told this run");
        assert!(run.contains(&told("BBBB")), "the other forgotten this run");
    }
}

/// **Boot registers the floor's gate** (#971, #1641).
#[cfg(test)]
mod the_gate_at_boot {
    /// **First thing in `command`**, which every run of the harness starts
    /// in, before anything can send.
    #[test]
    fn boot_registers_the_gate_before_anything_else() {
        let main = include_str!("main.rs");
        let body = main
            .split_once("fn command() -> Result<()> {\n")
            .expect("command")
            .1;
        let first = body
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with("//"))
            .unwrap();
        assert_eq!(first, "floor::register_gate();");
    }
}
