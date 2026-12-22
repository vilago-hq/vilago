//! **The harness half of an invite** (#686). Design:
//! `docs/designs/2026-10-01-several-people.md`, Part A.
//!
//! `invite_person` records the operator's ask, and `ask_questions` puts it to
//! them in their Tasks app (#840); their Allow records a yes, as `vilago
//! admit` does, and the founder's tap on the Board (`village`). Neither the
//! tool nor the Board asks a name (#982 minors): the invite is labelled
//! "Invitee", and is called "your invite" in what is said, never by the
//! label ([`Made::called`]). The run loop then calls three things here:
//!
//! - [`invite_pending`], for each yes: makes the new person's first agent's
//!   chatmail account, puts it in `pending_accounts`, and posts its
//!   securejoin link, with a QR image of it, in that one-to-one.
//! - [`on_handshake`], when a handshake finishes on that account: registers
//!   whoever completed it as the person invited, unless their key is already
//!   somebody's, under the name their own Delta Chat profile gives
//!   ([`joining_name`]; else the invite's name or the Board's label), which
//!   decides their id and letter (#966). Their agent, "Ariel" until then, is
//!   renamed and given its profile note before its hello. An invite made
//!   before #966 keeps the id and prefix it fixed.
//! - [`end_invites`], on each tick: removes the account of an invite the
//!   operator cancelled, or that nobody joined within
//!   [`INVITE_LIFE_SECS`]. dc-core never expires the link's auth token, so
//!   removing the account is what ends it. It also removes the account of an
//!   invite ended on an earlier run that accounts.toml still listed (#702).

#[cfg(test)]
use crate::config;
use crate::dc::Accounts;
use crate::dc::Context;
use crate::dc::EventType;
use crate::dc::Message;
use crate::dc::Viewtype;
use crate::onboarding::addr;
use crate::onboarding::configure;
use crate::onboarding::joined_from;
use crate::onboarding::Joined;
use crate::providers::provider_for;
use crate::provision::assignment_provider;
use crate::provision::provider_answers;
use crate::questions::post_question;
use crate::rooms::open_seat;
use crate::rooms::seat_of;
use crate::state::no_longer_waiting;
use crate::state::save_state;
use crate::state::waiting_for;
use crate::state::Assignment;
use crate::state::State;
use crate::turn::remember_provider;
use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::invites::{Invites, Made, Pending, Reserved, Why, INVITE_LIFE_SECS};
use vilago_core::Actor;
use vilago_core::EventKind;
use vilago_core::InstanceKey;
use vilago_core::Timeline;
use vilago_core::{AgentId, HumanId};

/// **What an invite fixes when it is made**: the person's id and prefix,
/// their first agent, and what it runs on.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Plan {
    pub(crate) id: HumanId,
    pub(crate) prefix: String,
    /// Their first agent's serial, `o1`.
    pub(crate) serial: String,
    /// And its name, "Ariel - o1".
    pub(crate) display: String,
    /// The inviting agent's provider and model (D4b), until they add their
    /// own.
    pub(crate) runs_on: Assignment,
}

/// **The id and prefix an invited person gets, from the name alone**
/// (#983): one value, a prefix nobody has as a prefix or an id, nor holds
/// in an open invite ([`vilago_core::Humans::free_prefix`]).
pub(crate) fn person_for(
    registry: &vilago_core::Humans,
    reserved: &Reserved,
    name: &str,
) -> (HumanId, String) {
    let held: Vec<&str> = reserved
        .prefixes
        .iter()
        .map(String::as_str)
        .chain(reserved.ids.iter().map(|i| i.0.as_str()))
        .collect();
    let prefix = registry.free_prefix(name, &held);
    (HumanId(prefix.clone()), prefix)
}

/// **The name an invited person joins under** (#966, #983): their Delta
/// Chat profile's, or the name the invite was made for when they have none.
/// "None" is a profile with no letter or digit, or one `check_name` refuses:
/// their address, which `joined_from` gives for a contact with no name, or
/// more than one line. Nothing else is refused (Yuki, #983): the name only
/// picks their letter, and every name shown afterwards is read from an
/// agent's own Delta Chat (`names`).
pub(crate) fn joining_name(profile: &str, invited_as: &str) -> String {
    let p = profile.trim();
    if vilago_core::invites::check_name(p).is_ok() && p.chars().any(char::is_alphanumeric) {
        p.to_string()
    } else {
        invited_as.trim().to_string()
    }
}

/// **Who joins on `made`**, as `(id, name, prefix)`. An invite made from #966
/// on is named at the join ([`joining_name`]), its own provisional id and
/// prefix released first; one made before keeps what it fixed.
pub(crate) fn identity_at_join(
    registry: &vilago_core::Humans,
    reserved: &Reserved,
    made: &Made,
    profile: &str,
) -> (HumanId, String, String) {
    if !made.named_at_join {
        return (made.id.clone(), made.name.clone(), made.prefix.clone());
    }
    let name = joining_name(profile, &made.name);
    let mut others = reserved.clone();
    others.ids.remove(&made.id);
    others.prefixes.remove(&made.prefix);
    let (id, prefix) = person_for(registry, &others, &name);
    (id, name, prefix)
}

/// **What inviting `name` would make, or why it cannot be made.** Read when
/// the question is put, so a yes that would fail is never asked for, and
/// again when it is made.
pub(crate) fn plan(
    home: &Path,
    st: &State,
    store: &Invites,
    name: &str,
    human: &HumanId,
    asked_by: &AgentId,
) -> Result<Plan> {
    if !st.registry.is_operator(human) {
        bail!(
            "only {}, who runs this install, can invite people",
            st.registry
                .operator()
                .map(|o| crate::reviews::owner_of(&st.registry, o))
                .unwrap_or_else(|| "its operator".into())
        );
    }
    let lower = name.trim().to_lowercase();
    if let Some(h) = st
        .registry
        .humans
        .iter()
        .find(|h| h.display.trim().to_lowercase() == lower)
    {
        bail!("{} is already on this install", h.display);
    }
    if store
        .made()?
        .iter()
        .any(|m| m.open() && m.name.to_lowercase() == lower)
    {
        bail!("an invite for {} is already open", name.trim());
    }
    let (id, prefix) = person_for(&st.registry, &store.reserved()?, name);
    let serial = vilago_core::serial(&prefix, 1);
    let display = vilago_core::naming::compose(&serial, &unnamed());

    // **The inviting agent's provider** (D4b), and its model when it
    // overrides the provider's own. Recorded for the new agent when they
    // join: on an install with several providers, `provider_for` refuses a
    // person with none recorded.
    let cfg = crate::providers::load_config(home)?;
    let asker = InstanceKey::new(&human.0, &asked_by.0);
    let chosen = provider_for(home, &cfg, st, &asker)?;
    let model = st
        .providers
        .agents
        .get(&asker.to_string())
        .or_else(|| st.providers.last.get(&human.0))
        .filter(|a| a.provider == chosen.name)
        .and_then(|a| a.model.clone());
    // **Only one the new person can use.** The founder's are everyone's
    // (#996), so this fires only for a provider nobody but its owner may
    // choose.
    if crate::providers::Choices::for_person(home, &cfg, &id)?
        .get(&chosen.name, model.as_deref())
        .is_none()
    {
        bail!(
            "{} runs on {}, which is {}'s own provider and not offered to anybody else. \
             Ask an agent of theirs that runs on one of the install's providers.",
            asked_by.0,
            chosen.name,
            human.0
        );
    }
    Ok(Plan {
        id,
        prefix,
        serial,
        display,
        runs_on: Assignment {
            provider: chosen.name,
            model,
        },
    })
}

/// **The question the operator is asked**, in the harness's words. A name
/// is agent-written: [`vilago_core::invites::check_name`] held it to one
/// line when it was asked, and it is capped again here. An invite that asks
/// no name invites "someone", never its label (#982 minors).
pub(crate) fn question(
    asked_by: &AgentId,
    invite: &vilago_core::invites::Invite,
    plan: &Plan,
) -> String {
    let on = match &plan.runs_on.model {
        Some(m) => format!("{} ({m})", plan.runs_on.provider),
        None => plan.runs_on.provider.clone(),
    };
    let (whom, them, or_else) = if invite.labelled {
        ("someone".to_string(), "them".to_string(), String::new())
    } else {
        let name = vilago_core::text::one_line(&invite.name, vilago_core::invites::MAX_NAME_CHARS);
        let or_else = format!(" ({name}, if it gives none they can go by)");
        (name.clone(), name, or_else)
    };
    // **What a yes makes, as it is** (#966): the agent is Ariel until they
    // join, and they join under their own Delta Chat name.
    let first = unnamed();
    format!(
        "{} asks to invite {whom} to this install.\n\
         They get their own first agent, on {on} -- the provider {} runs on -- until \
         they add their own. It is called {first} until they join, then takes its name and \
         number from theirs. I post a link here for you to send them, and the first \
         person to open it within 24 hours joins under their own Delta Chat \
         name{or_else}.\n\n\
         1 - Invite {them}\n\
         2 - Don't",
        asked_by.0, asked_by.0
    )
}

/// **The steps of making an invite that reach the network**: asking the
/// provider to answer, taking a chatmail address, and starting the new
/// account's IO. A trait so the rest of the pass runs on offline accounts in
/// tests.
pub(crate) trait Reach {
    /// **Asking the provider to answer**, as a task of its own can (#1695):
    /// the pass starts it beside the loop and reads its answer later.
    fn provider_answers(
        &self,
        home: &Path,
        plan: &Plan,
    ) -> impl std::future::Future<Output = Result<()>> + Send + 'static;
    async fn configure(&self, home: &Path, ctx: &Context, display: &str) -> Result<()>;
    async fn start_io(&self, accounts: &mut Accounts);
}

/// The real ones: the provider asked as a turn would ask it, an address
/// from the chatmail relay, and the account's IO.
pub(crate) struct Network;

impl Reach for Network {
    fn provider_answers(
        &self,
        home: &Path,
        plan: &Plan,
    ) -> impl std::future::Future<Output = Result<()>> + Send + 'static {
        let provider = (|| {
            let cfg = crate::providers::load_config(home)?;
            let choices = crate::providers::Choices::for_person(home, &cfg, &plan.id)?;
            assignment_provider(&choices, &plan.runs_on)
        })();
        let (home, name) = (home.to_path_buf(), plan.runs_on.provider.clone());
        async move {
            let provider = provider?;
            // Blocking -- a subprocess or an HTTP call -- so off the runtime.
            tokio::task::spawn_blocking(move || provider_answers(&home, &name, &provider))
                .await
                .context("the provider check")?
        }
    }

    async fn configure(&self, home: &Path, ctx: &Context, display: &str) -> Result<()> {
        configure(home, ctx, display).await
    }

    async fn start_io(&self, accounts: &mut Accounts) {
        accounts.start_io().await;
    }
}

/// **Make each invite the operator said yes to**, and post its link.
///
/// Runs where `provision_pending` does, and like it holds no policy: who may
/// ask is the tool's authority gate, who may answer is the question store's.
///
/// **Its provider check runs beside the loop** (#1695, C1's follow-up), as a
/// new agent's does: this runs on the loop's housekeeping tick, and while it
/// awaited a model call of up to 90 s every room was unheard. The pass that
/// starts the check moves on; the one after it answers makes the invite.
pub(crate) async fn invite_pending(
    home: &Path,
    accounts: &mut Accounts,
    st: &mut State,
    reach: &impl Reach,
) -> Result<()> {
    let store = Invites::open(home)?;
    for p in store.pending()? {
        let checked = match plan(home, st, &store, &p.name, &p.human, &p.asked_by) {
            Ok(plan) => {
                let name = plan.runs_on.provider.clone();
                let checking = crate::provision::check_off_the_loop(
                    home,
                    crate::provision::Checking::Invite(p.request, name.clone()),
                    || {
                        let check = reach.provider_answers(home, &plan);
                        async move {
                            check
                                .await
                                .with_context(|| format!("provider {name:?} did not answer"))
                        }
                    },
                );
                match checking {
                    crate::provision::Probed::Running => continue,
                    crate::provision::Probed::Answered(checked) => Ok(Some(checked)),
                    crate::provision::Probed::Failed(why) => Err(why),
                    crate::provision::Probed::Unchecked => Ok(None),
                }
            }
            // `make_invite_after` says why.
            Err(_) => Ok(None),
        };
        let made = match checked {
            Ok(answered) => {
                make_invite_after(home, accounts, st, &store, &p, reach, answered.as_deref()).await
            }
            Err(why) => Err(anyhow::anyhow!(why)),
        };
        let (account, plan) = match made {
            Ok(m) => m,
            Err(e) => {
                let reason = format!("{e:#}");
                eprintln!("vilago: could not invite {}: {reason}", p.name);
                store.record_failed(p.request, &reason)?;
                let said = format!("I could not make {}: {reason}", p.called());
                tell(accounts, st, &p.human, &p.asked_by, &said).await;
                tell_the_card(home, accounts, &p, None, &said).await;
                continue;
            }
        };
        println!(
            "vilago: made {}'s invite on account {account}, as {}",
            p.name, plan.display
        );
        match post_link(home, accounts, st, &p, account).await {
            Ok(link) => {
                let until = store
                    .for_account(account)
                    .ok()
                    .flatten()
                    .map(|m| m.made_at + INVITE_LIFE_SECS)
                    .unwrap_or_else(|| vilago_core::now() + INVITE_LIFE_SECS);
                let (whose, to) = if p.card.is_some() || p.labelled {
                    ("the invite".to_string(), "them".to_string())
                } else {
                    (format!("{}'s invite", p.name), p.name.clone())
                };
                let first = unnamed();
                let said = format!(
                    "Here is {whose}. Send it to {to}: it connects them with {first}, their first \
                     agent, which takes their name when they join. It's in your chat too, with a \
                     QR code."
                );
                tell_the_card(home, accounts, &p, Some((&link, until)), &said).await;
            }
            Err(e) => {
                // **A link nobody was given is ended**, not left open for a
                // day: the operator is told it failed, and the end pass
                // removes the account.
                eprintln!("vilago: could not post {}'s invite: {e:#}", p.name);
                if let Err(e) = store.ask_cancel(&p.name) {
                    eprintln!("vilago: and could not end it: {e:#}");
                }
                let said = format!(
                    "I made {} but could not post it: {e:#}. It is cancelled; ask again.",
                    p.called()
                );
                tell(accounts, st, &p.human, &p.asked_by, &said).await;
                tell_the_card(home, accounts, &p, None, &said).await;
            }
        }
    }
    Ok(())
}

/// **A new invite's agent is plain "Ariel" until its person joins** (#966,
/// #2222): the first name on the list, which every person's first agent
/// gets. Its letter and number are theirs, and nobody knows their name yet.
/// The link and the handshake say this.
pub(crate) fn unnamed() -> String {
    vilago_core::naming::LIST[0].to_string()
}

/// **One invite**: the provider asked, then the account, recorded before
/// anything else can fail. `invite_pending` and `vilago admit` both make
/// them here.
pub(crate) async fn make_invite(
    home: &Path,
    accounts: &mut Accounts,
    st: &mut State,
    store: &Invites,
    p: &Pending,
    reach: &impl Reach,
) -> Result<(u32, Plan)> {
    make_invite_after(home, accounts, st, store, p, reach, None).await
}

/// [`make_invite`], **after a check that `answered` answered** (#1695):
/// that provider isn't asked again. Any other is asked here.
async fn make_invite_after(
    home: &Path,
    accounts: &mut Accounts,
    st: &mut State,
    store: &Invites,
    p: &Pending,
    reach: &impl Reach,
    answered: Option<&str>,
) -> Result<(u32, Plan)> {
    let plan = plan(home, st, store, &p.name, &p.human, &p.asked_by)?;
    // **The provider must answer** before the account exists, as for any new
    // agent (owner, 2026-09-24).
    if answered != Some(plan.runs_on.provider.as_str()) {
        reach
            .provider_answers(home, &plan)
            .await
            .with_context(|| format!("provider {:?} did not answer", plan.runs_on.provider))?;
    }

    let account = accounts.add_account().await?;
    let made = async {
        let ctx = accounts
            .get_account(account)
            .context("the account just added")?;
        reach.configure(home, &ctx, &unnamed()).await?;
        // **Recorded at once**: from here on the end pass knows the account,
        // and removes it if nobody joins.
        store.record_made(
            p.request,
            account,
            &plan.id,
            &plan.prefix,
            &plan.runs_on.provider,
            plan.runs_on.model.as_deref(),
        )
    }
    .await;
    if let Err(e) = made {
        // Nothing names the account, so nothing else would remove it.
        if let Err(r) = accounts.remove_account(account).await {
            eprintln!("vilago: and could not remove account {account}: {r:#}");
        }
        return Err(e);
    }
    // The new account is not in the running IO loop yet, so it would neither
    // send nor receive until the next restart.
    reach.start_io(accounts).await;
    // **Exactly this account, for exactly this person**: the handshake path
    // reads `admitted_for` and takes this one account, not the pending list.
    waiting_for(home, account, Some(&p.name))?;
    Ok((account, plan))
}

/// **Post the link and a QR of it in the operator's one-to-one** with the
/// agent that asked.
///
/// Sent through that agent's account, as its questions are. **Not on the
/// timeline as said**: a turn's history is the timeline, and an agent that
/// could read the link could pass it on. A `Decision` without it is
/// recorded instead, and the agent's turns are told the invite is open
/// ([`invite_note`]).
async fn post_link(
    home: &Path,
    accounts: &Accounts,
    st: &State,
    p: &Pending,
    account: u32,
) -> Result<String> {
    let ctx = accounts
        .get_account(account)
        .context("the invite's account")?;
    let link = crate::dc::securejoin_qr(&ctx, None)
        .await
        .context("mint the link")?;
    let (asker, actx) = speaker(accounts, st, &p.human, &p.asked_by)?;
    // A card invite has no name, only a label (#966), and an agent's asks
    // none either now (#982 minors).
    let (opening, to, whose) = if p.card.is_some() || p.labelled {
        (
            "Here is an invite".to_string(),
            "them".to_string(),
            "an invite".to_string(),
        )
    } else {
        (
            format!("Here is {}'s invite", p.name),
            p.name.clone(),
            format!("{}'s invite", p.name),
        )
    };
    let first = unnamed();
    let text = format!(
        "{opening}. Send it to {to}: when they open it in Delta Chat they are connected \
         with {first}, their first agent, which takes their name and says hello. It admits the \
         first person who opens it, once, until {}. Ask me to cancel it before then if you \
         need to.\n\n{link}",
        until(
            &vilago_core::Zones::open(home).wall_of(&p.human),
            vilago_core::now()
        ),
    );
    let chat = open_seat(&actx, &st.registry, &asker).await?;
    let mut msg = Message::new(Viewtype::Image);
    msg.set_file_from_bytes(&actx, "invite.png", &qr_png(&link)?)?;
    msg.set_text(text);
    crate::dc::send(&actx, chat, &mut msg).await?;
    if let Some(seat) = seat_of(&st.registry, &asker) {
        let tl = Timeline::open(home, &seat)?;
        tl.append(
            Actor::Harness,
            None,
            EventKind::Decision {
                what: format!(
                    "posted the link for {whose} here, for {} to send",
                    p.human.0
                ),
                reason: format!("{} said yes to {}'s ask", p.human.0, p.asked_by.0),
            },
        )?;
    }
    Ok(link)
}

/// **Tell the card an invite was asked from what came of it** (#966): the
/// link and when it ends, or why not. Best effort: the chat post with the QR
/// is the lasting copy.
async fn tell_the_card(
    home: &Path,
    accounts: &Accounts,
    p: &Pending,
    made: Option<(&str, u64)>,
    said: &str,
) {
    let Some(card) = &p.card else {
        return;
    };
    let Some(ctx) = accounts.get_account(card.account) else {
        return;
    };
    let answer = crate::village::result_json(
        &card.request,
        made.is_some(),
        made.map(|(link, _)| link),
        made.map(|(_, until)| until),
        said,
    );
    if let Err(e) =
        crate::cards::post(home, &ctx, crate::dc::MsgId::new(card.msg), answer, None).await
    {
        eprintln!(
            "vilago: {}'s card was not told about {}: {e:#}",
            p.human.0,
            p.called()
        );
    }
}

/// When an invite made at `made_at` stops admitting anybody, on its person's
/// clock (#966, LLD §15): the host's only when they have said no zone.
fn until(wall: &vilago_core::Wall, made_at: u64) -> String {
    wall.format(made_at + INVITE_LIFE_SECS, "%a %-d %b %H:%M")
}

/// The link as a PNG a phone can scan: eight pixels a module and the
/// four-module margin the QR standard asks for.
fn qr_png(link: &str) -> Result<Vec<u8>> {
    use qrcodegen::{QrCode, QrCodeEcc};
    const SCALE: i32 = 8;
    const MARGIN: i32 = 4;
    let code = QrCode::encode_text(link, QrCodeEcc::Medium)
        .map_err(|e| anyhow::anyhow!("the link does not fit a QR code: {e:?}"))?;
    let side = ((code.size() + 2 * MARGIN) * SCALE) as u32;
    let img = image::GrayImage::from_fn(side, side, |x, y| {
        let (mx, my) = (x as i32 / SCALE - MARGIN, y as i32 / SCALE - MARGIN);
        image::Luma([if code.get_module(mx, my) { 0 } else { 255 }])
    });
    let mut png = Vec::new();
    image::DynamicImage::ImageLuma8(img)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)?;
    Ok(png)
}

/// What a finished handshake on an invite's account came to.
#[derive(Debug)]
pub(crate) enum Handshake {
    /// The person invited, registered with their first agent: welcome them.
    Joined(InstanceKey),
    /// Nobody was admitted. The operator has been told, once per key.
    Turned,
}

/// **Whether a handshake on `made`'s account admits the person who
/// completed it**, or why not. Pure, so the rule can be tested.
pub(crate) fn admits(
    registry: &vilago_core::Humans,
    made: &Made,
    key: Option<&str>,
    now: u64,
) -> std::result::Result<(), String> {
    if !made.open() {
        return Err("the invite had already been used".into());
    }
    // **Cancelled or past its 24 hours, though not yet ended**: its account
    // is removed a pass or more later (`end_invites`), and a handshake can
    // still finish on it until then.
    if let Some(why) = made.to_end(now) {
        return Err(match why {
            Why::Cancelled => "the invite was cancelled".into(),
            Why::Expired => "the invite had expired".into(),
        });
    }
    let Some(k) = key else {
        return Err("they have no key".into());
    };
    // **This covers the operator opening their own link**, and anybody
    // already here: a person is their key (#655), and one key is one person.
    if let Some(h) = registry.human_by_key(Some(k)) {
        return Err(format!("that key is already {}'s", h.display));
    }
    Ok(())
}

/// **When each invited person joined, filled once from the invites** (#966,
/// LLD §14), for people registered before `joined_at` existed: their invite's
/// `Joined`. Nobody else is touched -- the founder, and people admitted
/// before invites existed (#686), have no date. `true` when anything changed.
pub(crate) fn fill_joined_dates(home: &Path, st: &mut State) -> Result<bool> {
    let made = Invites::open(home)?.made()?;
    let mut changed = false;
    for h in st
        .registry
        .humans
        .iter_mut()
        .filter(|h| h.joined_at.is_none())
    {
        // **The invite their key joined** (#982 minors), when both are
        // known: an id is a placeholder until the join, and after a rollback
        // another invite can carry it. And the first such invite that was
        // joined, not merely the first with the id.
        let theirs = |m: &&Made| {
            m.id == h.id
                && match (&m.joined_key, h.fingerprints.is_empty()) {
                    (Some(k), false) => h.has_key(k),
                    _ => true,
                }
        };
        if let Some(at) = made.iter().filter(theirs).find_map(|m| m.joined_at) {
            h.joined_at = Some(at);
            changed = true;
        }
    }
    Ok(changed)
}

/// **A handshake finished on an invite's account.**
///
/// The person is named at the join (#966): by their own profile, when it is
/// a name they can go by here, else the invite's name or the Board's label
/// ([`identity_at_join`]); an invite made before #966 keeps the id, name and
/// prefix it fixed. The address and key are the handshake's
/// (`Registry::add_invited`, which records when). Their first agent is
/// registered, given the inviting agent's provider, and renamed with its
/// profile note before its hello. The operator is told who actually joined
/// -- a profile name is not proof of who opened the link.
pub(crate) async fn on_handshake(
    home: &Path,
    accounts: &Accounts,
    st: &mut State,
    made: &Made,
    joined: &Joined,
) -> Result<Handshake> {
    let store = Invites::open(home)?;
    let key = joined.key.as_deref();
    // **What can fail is read before anything changes**, so a failure
    // leaves no person registered without their agent.
    let ctx = accounts
        .get_account(made.account)
        .context("the invite's account")?;
    let agent_address = addr(&ctx).await?;
    let agent_key = crate::rooms::own_key(&ctx)
        .await
        .context("the invite's account has no key")?;
    // **Named at the join** (#966): their own profile's name, or the one the
    // invite was made for.
    let (id, name, prefix) =
        identity_at_join(&st.registry, &store.reserved()?, made, &joined.display);
    // **The loop's state changes only once it is saved** (#1536, D1): on a
    // copy, written, then put in its place. Changed first, a save that failed
    // left the person registered in this process alone -- told nothing,
    // retried never, and gone at the next start.
    let mut next = st.clone();
    let admitted = admits(&st.registry, made, key, vilago_core::now()).and_then(|()| {
        next.registry
            .add_invited(
                &id,
                &name,
                &prefix,
                &joined.address,
                key.unwrap_or(""),
                vilago_core::now(),
            )
            .map_err(|e| format!("{e:#}"))
    });
    if let Err(why) = admitted {
        if store.record_turned(made.request, key, &joined.display, &joined.address)? {
            // **Never by its label** (#982 minors): the invite is named once,
            // as `called` says, and not again here.
            let still = if made.open() {
                format!(
                    " It is still open until {}.",
                    until(
                        &vilago_core::Zones::open(home).wall_of(&made.human),
                        made.made_at
                    )
                )
            } else {
                String::new()
            };
            tell(
                accounts,
                st,
                &made.human,
                &made.asked_by,
                &format!(
                    "\"{}\" <{}> opened {}, and it admitted nobody: {why}.{still}",
                    one_line(&joined.display),
                    joined.address,
                    made.called()
                ),
            )
            .await;
        }
        return Ok(Handshake::Turned);
    }
    let serial = vilago_core::serial(&prefix, 1);
    let first = InstanceKey::new(&id.0, &serial);
    next.registry
        .add_instance(&id, &serial, made.account, &agent_address);
    // **Its list name, stored** (#2222): the first on the list, as every
    // person's first agent has it, and the same the invite said it would be.
    next.registry.give_list_name(&first);
    next.registry.set_instance_key(&first, &agent_key);
    remember_provider(
        &mut next,
        &first,
        Assignment {
            provider: made.provider.clone(),
            model: made.model.clone(),
        },
    );
    // **A person everywhere now** (#971 §2.4): their visitor records go.
    let gone: Vec<(String, String)> = next
        .registry
        .drop_visitors_with_key(key.unwrap_or_default())
        .into_iter()
        .map(|v| (v.key, v.group))
        .collect();
    save_state(home, &next)?;
    *st = next;
    // After the registration is written: see `waiting` (#678).
    if let Err(e) = no_longer_waiting(home, &[made.account]) {
        eprintln!(
            "vilago: account {} is registered, but could not be taken off the pending \
             list: {e:#}",
            made.account
        );
    }
    // **A join that isn't written is closed by the end pass** (#1536, D2),
    // which finds its account registered: said, not returned, since the
    // person is registered and their welcome is owed.
    if let Err(e) = store.record_joined(made.request, key, &joined.display, &joined.address) {
        eprintln!(
            "vilago: {} joined, but the invite wasn't marked joined; the end pass closes it: \
             {e:#}",
            made.name
        );
    }
    // **Their visits end as leaving would end them** (#971; the before-open
    // list, 2026-10-24): each group's card stops naming them as a visitor,
    // and its turns' visiting folders go once nobody visits.
    if !gone.is_empty() {
        let accounts = crate::accounts::account_snapshot(accounts);
        crate::visiting::visits_ended(vilago_home::here::Here::new(home, &accounts, st), &gone)
            .await;
    }
    // **Renamed before the hello** (#966): Delta Chat takes a contact's name
    // from each message's sender, so the welcome renames "Ariel" on their side.
    // And whose it is, in its profile note (Yuki, 2026-10-10).
    let shown = st.registry.shown(&first.agent);
    let renamed = match st.registry.instances.iter().find(|i| i.key() == first) {
        Some(inst) => crate::names::name_account(&ctx, &st.registry, inst).await,
        None => Err(anyhow::anyhow!("{first} is not registered")),
    };
    if let Err(e) = renamed {
        eprintln!("vilago: {name}'s first agent could not be renamed {shown}: {e:#}");
    }
    tell(
        accounts,
        st,
        &made.human,
        &made.asked_by,
        &format!(
            "{name} has joined, as \"{}\" <{}>, key {}.{} Their first agent is {}.\n\
             If that is not who you invited: removing a person is not built yet, and {} \
             can be stopped on the host.",
            one_line(&joined.display),
            joined.address,
            short_key(key.unwrap_or("")),
            // An invite with only a label has no name to mention (#966,
            // #982 minors).
            if name == made.name || made.from_card || made.labelled {
                String::new()
            } else {
                format!(" You invited them as {}.", made.name)
            },
            shown,
            serial
        ),
    )
    .await;
    Ok(Handshake::Joined(first))
}

/// **A handshake on the account after the person invited joined** admits
/// nobody: they are a stranger to that agent (#655). The operator is told
/// once per key, with what their profile said.
pub(crate) async fn after_use(
    home: &Path,
    accounts: &Accounts,
    st: &State,
    account: u32,
    typ: &EventType,
) -> Result<()> {
    let Some(made) = Invites::open(home)?.for_account(account)? else {
        return Ok(());
    };
    let Some(joined) = joined_from(accounts, account, typ).await? else {
        return Ok(());
    };
    // **Who joined on it** (#966): named at the join, they may not be the
    // invite's provisional id, so the account's own agent says whose it is.
    // A label is no name (#982 minors).
    let invited = if made.from_card || made.labelled {
        "the person invited".to_string()
    } else {
        made.name.clone()
    };
    let (person, person_name, serial) = match st.registry.instance_for_account(account) {
        Some(inst) => (
            inst.human.clone(),
            st.registry
                .humans
                .iter()
                .find(|h| h.id == inst.human)
                .map(|h| h.display.clone())
                .unwrap_or(invited),
            inst.agent.0.clone(),
        ),
        None => (
            made.id.clone(),
            invited,
            vilago_core::serial(&made.prefix, 1),
        ),
    };
    // The person invited, opening their own link again: nothing to say.
    if joined.key.is_some()
        && st
            .registry
            .human_by_key(joined.key.as_deref())
            .map(|h| &h.id)
            == Some(&person)
    {
        return Ok(());
    }
    if Invites::open(home)?.record_turned(
        made.request,
        joined.key.as_deref(),
        &joined.display,
        &joined.address,
    )? {
        tell(
            accounts,
            st,
            &made.human,
            &made.asked_by,
            &format!(
                "\"{}\" <{}> opened {} after {person_name} had joined. It admitted \
                 nobody: {serial} does not answer them.",
                one_line(&joined.display),
                joined.address,
                made.called(),
            ),
        )
        .await;
    }
    Ok(())
}

/// **End each invite that was cancelled, or that nobody joined in time**:
/// its account removed, then recorded, then the operator told. And remove
/// the account of one ended before this start that is still loaded.
pub(crate) async fn end_invites(
    home: &Path,
    accounts: &mut Accounts,
    st: &mut State,
) -> Result<()> {
    let store = Invites::open(home)?;
    let now = vilago_core::now();
    for m in store.made()? {
        // **Joined, though not written so** (#1536, D2): a join cut off
        // after its person was registered and before its invite was marked.
        // Marked now, from the registry -- left open, it was "not removed"
        // on every pass after its 24 hours, and its name stayed reserved.
        if m.open() {
            if let Some(inst) = st.registry.instance_for_account(m.account) {
                let person = st.registry.humans.iter().find(|h| h.id == inst.human);
                let key = person.and_then(|h| h.fingerprints.first()).cloned();
                let (profile, address) = person
                    .map(|h| {
                        (
                            h.display.clone(),
                            h.addresses.first().cloned().unwrap_or_default(),
                        )
                    })
                    .unwrap_or_default();
                match store.record_joined(m.request, key.as_deref(), &profile, &address) {
                    Ok(true) => println!(
                        "vilago: {}'s invite is marked joined, from {}'s registration",
                        m.name,
                        inst.key()
                    ),
                    Ok(false) => {}
                    Err(e) => eprintln!(
                        "vilago: {}'s invite couldn't be marked joined: {e:#}",
                        m.name
                    ),
                }
                continue;
            }
        }
        let why = m.to_end(now);
        // **Ended on an earlier run, its account still loaded** (#702).
        // dc-core's `remove_account` takes the account out of its list
        // first and rewrites accounts.toml last, so a removal cut off at
        // REMOVE_WITHIN can leave the file naming it, and the next start
        // loads it again with its IO running. It is removed here the same
        // way; its end is already recorded and told.
        if why.is_none() && !(m.ended && accounts.get_account(m.account).is_some()) {
            continue;
        }
        // **Never an agent's account.** An open invite's account is nobody's
        // yet; one that is registered means the records disagree, and
        // removing it would delete somebody's agent.
        if let Some(inst) = st.registry.instance_for_account(m.account) {
            eprintln!(
                "vilago: {}'s invite names account {}, which is {}'s; not removed",
                m.name,
                m.account,
                inst.key()
            );
            continue;
        }
        if let Some(ctx) = accounts.get_account(m.account) {
            // **Never waited on in the loop** (deploy, holding #699): this
            // runs in the run loop's tick, and `remove_account` awaits the
            // account's `stop_io`, which hung in the offline rig with IO
            // started. A hang here would stop every agent. So the IO is
            // stopped in a task of its own, and the account removed on a
            // later pass once that has finished, under a deadline.
            if !io_stopped(home, &ctx) {
                continue;
            }
            match tokio::time::timeout(REMOVE_WITHIN, accounts.remove_account(m.account)).await {
                Ok(removed) => {
                    removed.with_context(|| format!("removing {}'s invite account", m.name))?
                }
                Err(_) => eprintln!(
                    "vilago: removing {}'s invite account {} took over {}s; it is out of the \
                     account list, and its directory and its line in accounts.toml may \
                     remain until the next start removes them",
                    m.name,
                    m.account,
                    REMOVE_WITHIN.as_secs()
                ),
            }
            stops(home)
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&stop_key(&ctx));
        }
        no_longer_waiting(home, &[m.account])?;
        let Some(why) = why else {
            continue;
        };
        if store.record_ended(m.request, why)? {
            println!("vilago: {}'s invite ended ({why:?})", m.name);
            // **Never by its label** (#982 minors): `called`.
            let said = match why {
                Why::Cancelled => format!(
                    "{} is cancelled. Its link admits nobody now.",
                    crate::approvals::capitalized(&m.called())
                ),
                Why::Expired => format!(
                    "Nobody opened {} within 24 hours, so it has ended and its link admits \
                     nobody. {}",
                    m.called(),
                    if m.from_card {
                        "Make another from the Vilago app for a new one."
                    } else {
                        "Ask me again for a new one."
                    }
                ),
            };
            tell(accounts, st, &m.human, &m.asked_by, &said).await;
        }
    }
    Ok(())
}

/// **This module's state, the install's** (#1669, step 4 of #1661): what were statics keyed
/// by home, each read through its install now, its key as before.
#[derive(Default)]
#[allow(clippy::type_complexity)]
struct InvitingState {
    /// [`stops`].
    stops: std::sync::Mutex<std::collections::BTreeMap<PathBuf, bool>>,
}

/// `home`'s [`InvitingState`].
fn state(home: &std::path::Path) -> &'static InvitingState {
    vilago_core::install::Install::of(home).get::<InvitingState>()
}

/// How long removing an invite's account may take once its IO has stopped:
/// closing its database and deleting its directory.
const REMOVE_WITHIN: std::time::Duration = std::time::Duration::from_secs(30);

/// Invite accounts whose IO a task is stopping (`false`) or has stopped
/// (`true`), by [`stop_key`].
fn stops(home: &Path) -> &'static std::sync::Mutex<std::collections::BTreeMap<PathBuf, bool>> {
    &state(home).stops
}

/// An account's entry in [`stops`]: its database file. Not its id: every
/// `Accounts` directory numbers its accounts from 1, and the tests run
/// several in one process, so two tests' account 2 would share an entry.
fn stop_key(ctx: &Context) -> PathBuf {
    ctx.get_dbfile().to_path_buf()
}

/// **Whether `ctx`'s IO has stopped**, starting a task to stop it the first
/// time it is asked. The pass that asks never waits: it ends the invite on
/// a later pass, once this says `true`.
pub(crate) fn io_stopped(home: &Path, ctx: &Context) -> bool {
    let db = stop_key(ctx);
    let all = stops(home);
    let mut m = all.lock().unwrap_or_else(|e| e.into_inner());
    match m.get(&db) {
        Some(done) => *done,
        None => {
            m.insert(db.clone(), false);
            let ctx = ctx.clone();
            tokio::spawn(async move {
                ctx.stop_io().await;
                all.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(db, true);
            });
            false
        }
    }
}

/// **Remove `account` from `accounts` once its IO has stopped** ([`io_stopped`])
/// (#2214): under the same deadline as an invite's, and its entry in the
/// stopped list forgotten. `Ok(false)` while the IO has not stopped yet, to
/// be asked again on a later pass; never waited on in the loop.
pub(crate) async fn remove_when_stopped(
    home: &Path,
    accounts: &mut Accounts,
    account: u32,
) -> Result<bool> {
    let Some(ctx) = accounts.get_account(account) else {
        return Ok(true);
    };
    if !io_stopped(home, &ctx) {
        return Ok(false);
    }
    match tokio::time::timeout(REMOVE_WITHIN, accounts.remove_account(account)).await {
        Ok(removed) => removed.with_context(|| format!("removing account {account}"))?,
        Err(_) => eprintln!(
            "vilago: removing account {account} took over {}s; it is out of the account \
             list, and its directory may remain until the next start removes it",
            REMOVE_WITHIN.as_secs()
        ),
    }
    stops(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&stop_key(&ctx));
    Ok(true)
}

/// **What an agent's turn is told about invites it asked for that are
/// open**: that the link was posted, and until when. The link itself is
/// never in it, and nor is a label (#982 minors): a Board invite is its
/// person's from the Board, and one that asked no name is "an invite".
pub(crate) fn invite_note(home: &Path, key: &InstanceKey) -> Option<String> {
    let open: Vec<Made> = Invites::open(home)
        .and_then(|s| s.made())
        .ok()?
        .into_iter()
        .filter(|m| m.open() && m.asked_by == key.agent && m.human == key.human)
        .collect();
    if open.is_empty() {
        return None;
    }
    let each: Vec<String> = open
        .iter()
        .map(|m| {
            let wall = vilago_core::Zones::open(home).wall_of(&m.human);
            let which = if m.from_card {
                "your person's invite from the Vilago app".to_string()
            } else if m.labelled {
                "an invite".to_string()
            } else {
                m.name.clone()
            };
            format!("{which} (until {})", until(&wall, m.made_at))
        })
        .collect();
    Some(format!(
        "Open invites you asked for: {}. The harness posted each link in your one-to-one \
         with your person, for them to send; you do not have the link. The first person to \
         open one joins, under their own Delta Chat name, and the harness tells your person \
         who it was. To cancel, call `invite_person` with `cancel: true`: it cancels every \
         open invite you asked for.",
        each.join(", ")
    ))
}

/// The agent that asked, and its account; else the operator's first agent,
/// when that one is gone.
fn speaker(
    accounts: &Accounts,
    st: &State,
    human: &HumanId,
    asked_by: &AgentId,
) -> Result<(InstanceKey, Context)> {
    let inst = st
        .registry
        .instances
        .iter()
        .find(|i| &i.human == human && &i.agent == asked_by)
        .or_else(|| st.registry.first_agent_of(human))
        .with_context(|| format!("{} has no agent to speak through", human.0))?;
    let ctx = accounts
        .get_account(inst.account)
        .with_context(|| format!("{}'s account", inst.key()))?;
    Ok((inst.key(), ctx))
}

/// Say `text` to the operator in the one-to-one the invite was asked in.
/// Logged when it cannot be: the invite's state is already recorded.
async fn tell(accounts: &Accounts, st: &State, human: &HumanId, asked_by: &AgentId, text: &str) {
    let said = async {
        let (key, ctx) = speaker(accounts, st, human, asked_by)?;
        post_question(&ctx, &st.registry, &key, text).await
    }
    .await;
    if let Err(e) = said {
        eprintln!("vilago: could not tell {} about an invite: {e:#}", human.0);
    }
}

/// A profile name as one line: it is the joiner's own, and goes into the
/// harness's message.
fn one_line(s: &str) -> String {
    vilago_core::text::one_line(s, vilago_core::invites::MAX_NAME_CHARS)
}

/// A key as a person can compare it: its first and last four digits.
fn short_key(k: &str) -> String {
    let k = k.trim();
    if k.len() <= 8 {
        return k.to_string();
    }
    format!("{}…{}", &k[..4], &k[k.len() - 4..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hermetic::{address, Install, Says};
    use crate::questions::ask_questions;
    use crate::turn_types::Phase;
    use deltachat::chat;
    use deltachat::chat::ChatId;
    use deltachat::config::Config;
    use deltachat::contact::ContactId;
    use std::sync::Arc;
    use vilago_core::ConvId;

    const LOCAL: &str = "[providers.local]\nkind = \"openai-compatible\"\n\
                         base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n";

    /// Neither step reaches the network: the provider answers as told, and
    /// the account takes an address of its own from no relay.
    struct Offline {
        answers: bool,
    }

    impl Reach for Offline {
        fn provider_answers(
            &self,
            _: &Path,
            plan: &Plan,
        ) -> impl std::future::Future<Output = Result<()>> + Send + 'static {
            let (answers, provider) = (self.answers, plan.runs_on.provider.clone());
            async move {
                if !answers {
                    bail!("{provider} is down");
                }
                Ok(())
            }
        }

        async fn configure(&self, _: &Path, ctx: &Context, display: &str) -> Result<()> {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            crate::dc::give_test_address(ctx, &format!("invited{n}@example.org")).await?;
            ctx.set_config(Config::Displayname, Some(display)).await?;
            Ok(())
        }

        async fn start_io(&self, _: &mut Accounts) {}
    }

    /// **Every pass a test needs, until no invite's provider check is
    /// running or waiting to be taken for `home`** (#1695): one pass starts
    /// the check beside the loop, and the pass after it answers makes the
    /// invite. Bounded at a minute.
    async fn invite_until_settled(
        home: &Path,
        accounts: &mut Accounts,
        st: &mut State,
        reach: &impl Reach,
    ) -> Result<()> {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let invites =
            |c: &crate::provision::Checking| matches!(c, crate::provision::Checking::Invite(..));
        loop {
            invite_pending(home, accounts, st, reach).await?;
            if !crate::provision::checking(home, invites) {
                return Ok(());
            }
            assert!(
                std::time::Instant::now() < until,
                "an invite's provider check still running after a minute"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    /// Yuki's yes to j1's ask to invite `name`, in his one-to-one with j1.
    fn a_yes(i: &Install, name: &str) -> Invites {
        let store = Invites::open(&i.home).unwrap();
        let seat = seat_of(&i.st.registry, &InstanceKey::new("yuki", "j1")).unwrap();
        let p = store
            .propose(
                &yuki(),
                &AgentId("j1".into()),
                &seat,
                &vilago_core::TurnId::message("ask@x"),
                name,
            )
            .unwrap();
        store.asked(p.seq, 1).unwrap();
        store.answer(p.seq, &yuki(), true).unwrap().expect("a yes");
        store
    }

    /// **A provider that has yet to answer** (#1695): its check holds until
    /// it's let go; the rest as [`Offline`] does.
    struct Holding(std::sync::Arc<tokio::sync::Semaphore>);

    impl Reach for Holding {
        fn provider_answers(
            &self,
            _: &Path,
            _: &Plan,
        ) -> impl std::future::Future<Output = Result<()>> + Send + 'static {
            let held = self.0.clone();
            async move {
                let _ = held.acquire().await;
                Ok(())
            }
        }

        async fn configure(&self, home: &Path, ctx: &Context, display: &str) -> Result<()> {
            Offline { answers: true }
                .configure(home, ctx, display)
                .await
        }

        async fn start_io(&self, _: &mut Accounts) {}
    }

    /// **One provider that answers, once let go; any other is down** (j2's
    /// review of #1725).
    struct Picky {
        answers: String,
        held: std::sync::Arc<tokio::sync::Semaphore>,
    }

    impl Reach for Picky {
        fn provider_answers(
            &self,
            _: &Path,
            plan: &Plan,
        ) -> impl std::future::Future<Output = Result<()>> + Send + 'static {
            let (ok, held) = (plan.runs_on.provider == self.answers, self.held.clone());
            let provider = plan.runs_on.provider.clone();
            async move {
                if !ok {
                    bail!("{provider} is down");
                }
                let _ = held.acquire().await;
                Ok(())
            }
        }

        async fn configure(&self, home: &Path, ctx: &Context, display: &str) -> Result<()> {
            Offline { answers: true }
                .configure(home, ctx, display)
                .await
        }

        async fn start_io(&self, _: &mut Accounts) {}
    }

    /// **An invite whose provider changed while its check ran is checked
    /// again** (j2's review of #1725): j1 runs on the install's one
    /// provider, `local`, whose check is held. The install's provider is
    /// replaced meanwhile, so the invite now runs on `other`, which is
    /// down. `local`'s answer is no answer for `other`: nothing is made, and
    /// the invite fails in `other`'s words.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_invite_whose_provider_changed_while_it_was_checked_is_checked_again() {
        let mut i = Install::new("invite-checked-again", &[("yuki", &["j1"])]).await;
        std::fs::write(i.home.join("config.toml"), LOCAL).unwrap();
        let store = a_yes(&i, "Oswald");
        let home = i.home.clone();
        let picky = Picky {
            answers: "local".into(),
            held: std::sync::Arc::new(tokio::sync::Semaphore::new(0)),
        };
        {
            let (agents, st) = i.agents_and_state();
            st.providers.agents.remove("yuki/j1");
            st.providers.last.remove("yuki");
            invite_pending(&home, agents, st, &picky).await.unwrap();
            std::fs::write(home.join("config.toml"), LOCAL.replace("local", "other")).unwrap();
            picky.held.add_permits(1);
            invite_until_settled(&home, agents, st, &picky)
                .await
                .unwrap();
        }
        assert!(
            store.made().unwrap().is_empty(),
            "made on a provider never asked"
        );
        assert!(store.pending().unwrap().is_empty(), "failed, not retried");
        assert_eq!(
            told(&i, r#"provider "other" did not answer: other is down"#).await,
            1
        );
    }

    /// **An invite's provider check leaves the loop free** (#1695, C1's
    /// follow-up): the housekeeping tick's pass returns while the provider
    /// has yet to answer, with nothing made; a pass after it answers makes
    /// the invite.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_invites_provider_check_leaves_the_loop_free() {
        let mut i = Install::new("invite-beside-the-loop", &[("yuki", &["j1"])]).await;
        std::fs::write(i.home.join("config.toml"), LOCAL).unwrap();
        let store = a_yes(&i, "Oswald");
        let home = i.home.clone();
        let held = Holding(std::sync::Arc::new(tokio::sync::Semaphore::new(0)));
        let (agents, st) = i.agents_and_state();
        let pass = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            invite_pending(&home, agents, st, &held),
        )
        .await;
        let made = store.made().unwrap().len();
        // Let go before anything can fail, so nothing is left waiting on it.
        held.0.add_permits(1);
        pass.expect("the pass waited for the provider to answer")
            .unwrap();
        assert_eq!(made, 0, "made before its provider answered");
        invite_until_settled(&home, agents, st, &held)
            .await
            .unwrap();
        assert_eq!(store.made().unwrap().len(), 1, "made once it answered");
    }

    /// An install of Yuki and j1 with one provider, and Oswald's invite made.
    async fn oswald_invited(tag: &str) -> (Install, Invites, Made) {
        let mut i = Install::new(tag, &[("yuki", &["j1"])]).await;
        std::fs::write(i.home.join("config.toml"), LOCAL).unwrap();
        let store = a_yes(&i, "Oswald");
        let home = i.home.clone();
        let (agents, st) = i.agents_and_state();
        invite_until_settled(&home, agents, st, &Offline { answers: true })
            .await
            .unwrap();
        let m = store.made().unwrap().pop().expect("made");
        (i, store, m)
    }

    /// What is in Yuki's one-to-one with j1, on j1's account.
    async fn in_yukis_chat(i: &Install) -> Vec<Message> {
        let (inst, ctx) = i.agent("j1");
        let chat = open_seat(&ctx, &i.st.registry, &inst.key()).await.unwrap();
        let mut out = Vec::new();
        for item in chat::get_chat_msgs(&ctx, chat).await.unwrap() {
            if let chat::ChatItem::Message { msg_id } = item {
                out.push(Message::load_from_db(&ctx, msg_id).await.unwrap());
            }
        }
        out
    }

    async fn told(i: &Install, what: &str) -> usize {
        in_yukis_chat(i)
            .await
            .iter()
            .filter(|m| m.get_text().contains(what))
            .count()
    }

    /// **An invite asked from the card tells the card its link** (#966), and
    /// when it ends; the chat gets the QR as before; and the link never
    /// reaches what a turn reads (Review Focus 3).
    #[tokio::test(flavor = "multi_thread")]
    async fn an_invite_asked_from_the_card_tells_the_card_its_link() {
        let mut i = Install::new("invite-from-card", &[("yuki", &["j1"])]).await;
        std::fs::write(i.home.join("config.toml"), LOCAL).unwrap();
        let j1 = InstanceKey::new("yuki", "j1");
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &j1, &[])
            .await
            .unwrap();
        i.deliver().await;
        let (account, msg) = crate::keycard::end_to_end::seat_card(&i, "yuki");
        let seat = seat_of(&i.st.registry, &j1).unwrap();
        let store = Invites::open(&i.home).unwrap();
        store
            .request_from_card(
                &yuki(),
                &AgentId("j1".into()),
                &seat,
                "Invitee",
                vilago_core::invites::FromCard {
                    account,
                    msg,
                    request: "3f9a0c7e5b1d2a48".into(),
                },
            )
            .unwrap();
        let home = i.home.clone();
        {
            let (agents, st) = i.agents_and_state();
            invite_until_settled(&home, agents, st, &Offline { answers: true })
                .await
                .unwrap();
        }
        let said =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "invite.result").await;
        let a = said.last().expect("the card was told");
        assert_eq!(a["request"], "3f9a0c7e5b1d2a48");
        assert_eq!(a["ok"], true, "{a}");
        let link = a["link"].as_str().expect("the link").to_string();
        let m = store.made().unwrap().pop().unwrap();
        assert_eq!(a["until"], m.made_at + INVITE_LIFE_SECS);
        assert!(
            a["said"]
                .as_str()
                .unwrap()
                .starts_with("Here is the invite."),
            "{a}"
        );
        assert_eq!(told(&i, &link).await, 1, "the chat has it too");
        assert_eq!(told(&i, "Here is an invite. Send it to them").await, 1);
        // **Nor does the card's own copy** (#982 minors): the card's updates
        // are the harness's, kept out of the room record by `cards::is_ours`
        // -- here one with the link in an `info` line, which is what any other
        // app's update is recorded by.
        i.accounts[&account]
            .sql()
            .execute(
                "INSERT INTO msgs_status_updates (msg_id, update_item, uid) VALUES (?, ?, NULL)",
                (
                    crate::dc::MsgId::new(msg),
                    serde_json::json!({"payload": a.clone(), "info": format!("Invite: {link}")})
                        .to_string(),
                ),
            )
            .await
            .unwrap();
        let wakes = crate::reviews::record_app_updates(
            &home,
            &i.accounts,
            &i.st.registry,
            account,
            crate::dc::MsgId::new(msg),
        )
        .await
        .unwrap();
        assert!(wakes.is_empty());
        let events = vilago_core::Timeline::open(&home, &seat)
            .unwrap()
            .read_all()
            .unwrap();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e.kind, EventKind::AppSaid { .. })),
            "the card's update reached the room record: {events:?}"
        );
        assert!(
            !format!("{events:?}").contains(&link),
            "the link is not on the timeline"
        );
    }

    /// **And when it cannot be made, the card is told why** (#966).
    #[tokio::test(flavor = "multi_thread")]
    async fn an_invite_that_cannot_be_made_tells_the_card_why() {
        let mut i = Install::new("invite-from-card-down", &[("yuki", &["j1"])]).await;
        std::fs::write(i.home.join("config.toml"), LOCAL).unwrap();
        let j1 = InstanceKey::new("yuki", "j1");
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &j1, &[])
            .await
            .unwrap();
        i.deliver().await;
        let (account, msg) = crate::keycard::end_to_end::seat_card(&i, "yuki");
        let seat = seat_of(&i.st.registry, &j1).unwrap();
        Invites::open(&i.home)
            .unwrap()
            .request_from_card(
                &yuki(),
                &AgentId("j1".into()),
                &seat,
                "Invitee",
                vilago_core::invites::FromCard {
                    account,
                    msg,
                    request: "3f9a0c7e5b1d2a48".into(),
                },
            )
            .unwrap();
        let home = i.home.clone();
        {
            let (agents, st) = i.agents_and_state();
            invite_until_settled(&home, agents, st, &Offline { answers: false })
                .await
                .unwrap();
        }
        let said =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "invite.result").await;
        let a = said.last().expect("the card was told");
        assert_eq!(a["ok"], false, "{a}");
        assert_eq!(a["link"], serde_json::Value::Null);
        assert!(
            a["said"]
                .as_str()
                .unwrap()
                .starts_with("I could not make your invite from the Vilago app:"),
            "{a}"
        );
    }

    /// **A Board invite's notices never show its label** (#982 minors):
    /// "Invitee" is a label, not a person's name. To Yuki it is "your invite
    /// from the Board" -- opened by his own key, cancelled, expired -- and
    /// j1's turns are told of "your person's invite from the Vilago app".
    #[tokio::test(flavor = "multi_thread")]
    async fn a_board_invites_notices_never_show_its_label() {
        let mut i = Install::new("invite-board-label", &[("yuki", &["j1"])]).await;
        std::fs::write(i.home.join("config.toml"), LOCAL).unwrap();
        let j1 = InstanceKey::new("yuki", "j1");
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &j1, &[])
            .await
            .unwrap();
        i.deliver().await;
        let (account, msg) = crate::keycard::end_to_end::seat_card(&i, "yuki");
        let seat = seat_of(&i.st.registry, &j1).unwrap();
        let store = Invites::open(&i.home).unwrap();
        let from_card = |request: &str| vilago_core::invites::FromCard {
            account,
            msg,
            request: request.into(),
        };
        store
            .request_from_card(
                &yuki(),
                &AgentId("j1".into()),
                &seat,
                "Invitee",
                from_card("5d2c8b1e9f0a3c47"),
            )
            .unwrap();
        let home = i.home.clone();
        {
            let (agents, st) = i.agents_and_state();
            invite_until_settled(&home, agents, st, &Offline { answers: true })
                .await
                .unwrap();
        }
        let m = store.made().unwrap().pop().expect("made");
        // Yuki opens his own link.
        let yukis_key = crate::rooms::own_key(i.person("yuki")).await.unwrap();
        {
            let (agents, st) = i.agents_and_state();
            let h = on_handshake(
                &home,
                agents,
                st,
                &m,
                &Joined {
                    display: "Yuki".into(),
                    address: address("yuki"),
                    key: Some(yukis_key),
                },
            )
            .await
            .unwrap();
            assert!(matches!(h, Handshake::Turned), "{h:?}");
        }
        assert_eq!(
            told(
                &i,
                "opened your invite from the Vilago app, and it admitted nobody"
            )
            .await,
            1
        );
        assert_eq!(told(&i, "It is still open until ").await, 1);
        let note = invite_note(&home, &j1).expect("an open invite");
        assert!(
            note.contains("your person's invite from the Vilago app (until "),
            "{note}"
        );
        assert!(
            note.contains("`invite_person` with `cancel: true`"),
            "{note}"
        );
        assert!(!note.contains("Invitee"), "{note}");

        // Cancelled.
        assert_eq!(
            store
                .ask_cancel_asked_by(&yuki(), &AgentId("j1".into()))
                .unwrap()
                .len(),
            1
        );
        for _ in 0..100 {
            {
                let (agents, st) = i.agents_and_state();
                end_invites(&home, agents, st).await.unwrap();
            }
            if store.for_account(m.account).unwrap().unwrap().ended {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(
            told(
                &i,
                "Your invite from the Vilago app is cancelled. Its link admits nobody now."
            )
            .await,
            1
        );

        // Expired: another, made long ago on an account no longer here.
        let old = store
            .request_from_card(
                &yuki(),
                &AgentId("j1".into()),
                &seat,
                "Invitee 2",
                from_card("8e1f0a3c47d2c5b9"),
            )
            .unwrap();
        store
            .proposals()
            .append(|_| vilago_core::invites::Kind::Made {
                request: old.request,
                account: 999,
                id: HumanId("invitee-2".into()),
                prefix: "i".into(),
                provider: "local".into(),
                model: None,
                at: 1,
                named_at_join: true,
            })
            .unwrap();
        {
            let (agents, st) = i.agents_and_state();
            end_invites(&home, agents, st).await.unwrap();
        }
        assert_eq!(
            told(
                &i,
                "Nobody opened your invite from the Vilago app within 24 hours, so it has ended"
            )
            .await,
            1
        );
        assert_eq!(
            told(&i, "Make another from the Vilago app for a new one.").await,
            1
        );
        assert_eq!(told(&i, "Invitee").await, 0, "a label is no name");
    }

    /// **An agent's invite asks no name, and is never called by its label**
    /// (#982 minors): the link is "an invite" for "them", j1's turns are told
    /// of "an invite" and how to cancel it with no name, and Yuki hears of
    /// "your invite" when his own key opens it and when it is cancelled.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agents_invite_is_never_called_by_its_label() {
        let mut i = Install::new("invite-agent-label", &[("yuki", &["j1"])]).await;
        std::fs::write(i.home.join("config.toml"), LOCAL).unwrap();
        let j1 = InstanceKey::new("yuki", "j1");
        let seat = seat_of(&i.st.registry, &j1).unwrap();
        let store = Invites::open(&i.home).unwrap();
        let p = store
            .propose_labelled(
                &i.st.registry,
                &yuki(),
                &AgentId("j1".into()),
                &seat,
                &vilago_core::TurnId::message("ask@x"),
                false,
                None,
            )
            .unwrap();
        store.asked(p.seq, 1).unwrap();
        store.answer(p.seq, &yuki(), true).unwrap().expect("a yes");
        let home = i.home.clone();
        {
            let (agents, st) = i.agents_and_state();
            invite_until_settled(&home, agents, st, &Offline { answers: true })
                .await
                .unwrap();
        }
        assert_eq!(told(&i, "Here is an invite. Send it to them").await, 1);
        let m = store.made().unwrap().pop().expect("made");
        assert!(m.labelled, "{m:?}");
        let note = invite_note(&home, &j1).expect("an open invite");
        assert!(
            note.starts_with("Open invites you asked for: an invite (until "),
            "{note}"
        );
        assert!(
            note.contains("`invite_person` with `cancel: true`"),
            "{note}"
        );
        assert!(
            !note.contains("Invitee") && !note.contains("its name"),
            "{note}"
        );
        let yukis_key = crate::rooms::own_key(i.person("yuki")).await.unwrap();
        {
            let (agents, st) = i.agents_and_state();
            on_handshake(
                &home,
                agents,
                st,
                &m,
                &Joined {
                    display: "Yuki".into(),
                    address: address("yuki"),
                    key: Some(yukis_key),
                },
            )
            .await
            .unwrap();
        }
        assert_eq!(
            told(&i, "opened your invite, and it admitted nobody").await,
            1
        );
        store
            .ask_cancel_asked_by(&yuki(), &AgentId("j1".into()))
            .unwrap();
        for _ in 0..100 {
            {
                let (agents, st) = i.agents_and_state();
                end_invites(&home, agents, st).await.unwrap();
            }
            if store.for_account(m.account).unwrap().unwrap().ended {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(told(&i, "Your invite is cancelled.").await, 1);
        assert_eq!(told(&i, "Invitee").await, 0, "a label is no name");
    }

    /// **An invite's end, on its person's clock** (#966, LLD §15).
    #[test]
    fn an_invites_end_is_said_on_its_persons_clock() {
        let made = 1_790_000_000;
        let utc = vilago_core::Wall::Person(vilago_core::parse_zone("UTC").unwrap());
        let nz = vilago_core::Wall::Person(vilago_core::parse_zone("Pacific/Auckland").unwrap());
        assert_eq!(until(&utc, made), "Tue 22 Sep 14:13");
        assert_eq!(until(&nz, made), "Wed 23 Sep 02:13");
    }

    fn made_for(name: &str, named_at_join: bool) -> Made {
        Made {
            request: 1,
            human: yuki(),
            asked_by: AgentId("j1".into()),
            conv: vilago_core::ConvId("c".into()),
            name: name.into(),
            account: 9,
            id: HumanId(name.to_lowercase()),
            prefix: name[..1].to_lowercase(),
            provider: "cc".into(),
            model: None,
            made_at: 0,
            joined: false,
            ended: false,
            cancel_asked: false,
            joined_at: None,
            joined_key: None,
            named_at_join,
            from_card: false,
            labelled: false,
        }
    }

    /// **A person joins under their own name** (#966): Sam, invited as Mia,
    /// joins as Sam with Sam's letter, Mia's provisional id and letter
    /// released.
    #[test]
    fn a_person_joins_under_their_own_name() {
        let reg = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .build();
        let made = made_for("Mia", true);
        let mut reserved = Reserved::default();
        reserved.ids.insert(made.id.clone());
        reserved.prefixes.insert(made.prefix.clone());
        let (id, name, prefix) = identity_at_join(&reg, &reserved, &made, " Sam ");
        assert_eq!(name, "Sam");
        assert_eq!(id, HumanId("s".into()));
        assert_eq!(prefix, "s");
        // Invited as Sam, joining as Sam: the provisional id is free again.
        let sam = made_for("Sam", true);
        let mut held = Reserved::default();
        held.ids.insert(sam.id.clone());
        held.prefixes.insert(sam.prefix.clone());
        let (id, _, prefix) = identity_at_join(&reg, &held, &sam, "Sam");
        assert_eq!(
            (id.0.as_str(), prefix.as_str()),
            ("s", "s"),
            "not a second letter"
        );
    }

    /// **Review Focus 6, as #983 leaves it**: an address, an emoji alone,
    /// nothing, or two lines joins under the invited name; any other name
    /// is theirs. An invite made before #966 keeps what it fixed.
    #[test]
    fn the_name_at_join_falls_back_to_the_invited_name() {
        let reg = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .build();
        // **No name at all**: their address (what `joined_from` gives for a
        // contact with none), an emoji alone, nothing.
        for profile in ["sam@example.org", "🎉", "", "  ", "two\nlines"] {
            assert_eq!(joining_name(profile, "Mia"), "Mia", "{profile:?}");
        }
        // **Nothing else is refused** (Yuki, #983): the name only picks a
        // letter, and every name shown is read from an agent's Delta Chat.
        for profile in ["Sam", "YUKI", "Reviewer - j1", "x9", "J\u{200B}oe"] {
            assert_eq!(joining_name(profile, "Mia"), profile, "{profile:?}");
        }
        // A card invite's label is the fallback (Yuki: "Invitee").
        let card = Made {
            from_card: true,
            ..made_for("Invitee", true)
        };
        assert_eq!(
            identity_at_join(&reg, &Reserved::default(), &card, "🎉").1,
            "Invitee"
        );
        let old = made_for("Mia", false);
        assert_eq!(
            identity_at_join(&reg, &Reserved::default(), &old, "Sam"),
            (old.id.clone(), "Mia".to_string(), old.prefix.clone())
        );
    }

    /// **Invited as Oswald, joined as Sam** (#966): "Ariel" until the join;
    /// then registered under the profile's name and letter, the agent renamed
    /// before its hello, and the founder told both names.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_person_invited_by_one_name_joins_under_their_own() {
        let (mut i, store, m) = oswald_invited("invite-joins-as-sam").await;
        assert!(m.named_at_join);
        let home = i.home.clone();
        {
            let (agents, _) = i.agents_and_state();
            let ctx = agents.get_account(m.account).unwrap();
            assert_eq!(
                ctx.get_config(Config::Displayname)
                    .await
                    .unwrap()
                    .as_deref(),
                Some("Ariel"),
                "Ariel until they join"
            );
        }
        i.add_stranger("oswald").await;
        let key = crate::rooms::own_key(i.person("oswald")).await.unwrap();
        let fresh = store.for_account(m.account).unwrap().unwrap();
        let first = {
            let (agents, st) = i.agents_and_state();
            let h = on_handshake(
                &home,
                agents,
                st,
                &fresh,
                &Joined {
                    display: "Sam".into(),
                    address: address("oswald"),
                    key: Some(key),
                },
            )
            .await
            .unwrap();
            let Handshake::Joined(first) = h else {
                panic!("{h:?}")
            };
            let sam = st
                .registry
                .humans
                .iter()
                .find(|p| p.id == first.human)
                .unwrap();
            assert_eq!(sam.display, "Sam");
            assert_eq!(first.agent.0, "s1");
            let ctx = agents.get_account(m.account).unwrap();
            assert_eq!(
                ctx.get_config(Config::Displayname)
                    .await
                    .unwrap()
                    .as_deref(),
                Some("Ariel - s1"),
                "renamed before the hello"
            );
            assert_eq!(
                ctx.get_config(Config::Selfstatus).await.unwrap().as_deref(),
                Some("Sam's agent"),
                "and whose it is, in its profile note"
            );
            first
        };
        assert_eq!(told(&i, "You invited them as Oswald").await, 1, "{first}");
    }

    /// **After someone joined under their own name** (#966, the final
    /// review's Important 1): they are who the account's agent belongs to,
    /// not the invite's provisional id. Sam opening his own link again is told
    /// nothing; a stranger is told once, by Sam's name and s1.
    #[tokio::test(flavor = "multi_thread")]
    async fn after_a_join_under_their_own_name_a_reopened_link_names_them() {
        let (mut i, store, m) = oswald_invited("invite-after-own-name").await;
        let home = i.home.clone();
        i.add_stranger("oswald").await;
        i.add_stranger("eve").await;
        let key = crate::rooms::own_key(i.person("oswald")).await.unwrap();
        let fresh = store.for_account(m.account).unwrap().unwrap();
        {
            let (agents, st) = i.agents_and_state();
            let h = on_handshake(
                &home,
                agents,
                st,
                &fresh,
                &Joined {
                    display: "Sam".into(),
                    address: address("oswald"),
                    key: Some(key),
                },
            )
            .await
            .unwrap();
            assert!(matches!(h, Handshake::Joined(_)), "{h:?}");
        }
        let o1 = i.agents_manager().get_account(m.account).unwrap();
        for (who, times) in [("oswald", 1), ("eve", 2)] {
            let card = deltachat::contact::make_vcard(i.person(who), &[ContactId::SELF])
                .await
                .unwrap();
            let contact = deltachat::contact::import_vcard(&o1, &card).await.unwrap()[0];
            let typ = EventType::SecurejoinInviterProgress {
                contact_id: contact,
                chat_id: ChatId::new(0),
                chat_type: deltachat::constants::Chattype::Single,
                progress: 1000,
            };
            for _ in 0..times {
                after_use(&home, i.agents_manager(), &i.st, m.account, &typ)
                    .await
                    .unwrap();
            }
        }
        assert_eq!(
            told(&i, &format!("<{}> opened", address("oswald"))).await,
            0,
            "Sam, opening his own link again"
        );
        assert_eq!(
            told(
                &i,
                "after Sam had joined. It admitted nobody: s1 does not answer them"
            )
            .await,
            1,
            "a stranger, once, by Sam's name and his agent"
        );
    }

    /// **Review Focus 7**: Delta Chat takes a contact's name from each
    /// message's sender, so a renamed agent is renamed on its person's side by
    /// its next message -- the hello. No vCard.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_renamed_agent_is_renamed_on_its_persons_side_by_its_next_message() {
        let i = Install::new("renamed-agent", &[("yuki", &["j1"])]).await;
        i.one_to_one("yuki", "j1").await;
        let (inst, j1) = i.agent("j1");
        let chat = open_seat(&j1, &i.st.registry, &inst.key()).await.unwrap();
        async fn shown(i: &Install) -> (String, String) {
            let yuki = i.person("yuki");
            let id = deltachat::contact::Contact::lookup_id_by_addr(
                yuki,
                &address("j1"),
                deltachat::contact::Origin::Unknown,
            )
            .await
            .unwrap()
            .unwrap();
            let c = deltachat::contact::Contact::get_by_id(yuki, id)
                .await
                .unwrap();
            (c.get_display_name().to_string(), c.get_status().to_string())
        }
        // The name and the profile note both travel with the next message.
        for (name, note) in [("Unu", ""), ("Unu - s1", "Yuki's agent")] {
            j1.set_config(Config::Displayname, Some(name))
                .await
                .unwrap();
            j1.set_config(Config::Selfstatus, Some(note)).await.unwrap();
            chat::send_text_msg(&j1, chat, format!("hello from {name}"))
                .await
                .unwrap();
            i.deliver().await;
            assert_eq!(shown(&i).await, (name.to_string(), note.to_string()));
        }
    }

    /// **An invited person's id is their prefix** (#983): from the name
    /// alone, never a prefix or an id anybody has, nor one an open invite
    /// holds.
    #[test]
    fn an_invited_persons_id_is_their_prefix() {
        let mut r = vilago_core::Humans::default();
        r.add_human("yuki", "Yuki", "yuki@x");
        let none = Reserved::default();
        assert_eq!(
            person_for(&r, &none, "Oswald"),
            (HumanId("o".into()), "o".to_string())
        );
        let oswalds = Reserved {
            names: ["oswald".to_string()].into(),
            ids: [HumanId("o".into())].into(),
            prefixes: ["o".to_string()].into(),
        };
        assert_eq!(
            person_for(&r, &oswalds, "Olga"),
            (HumanId("ol".into()), "ol".to_string()),
            "Oswald's invite holds o"
        );
        assert_eq!(
            person_for(&r, &none, "李").0 .0,
            "a",
            "no letters still gets one"
        );
        r.add_human("al", "Al", "al@x");
        assert_eq!(person_for(&r, &none, "Alice").0 .0, "ali", "al is Al's id");
    }

    /// **A new key, on an invite still open**, and nothing else.
    #[test]
    fn a_handshake_admits_a_new_key_on_an_open_invite_only() {
        let (yukis, new) = ("A".repeat(40), "B".repeat(40));
        let mut r = vilago_core::Humans::default();
        r.add_human("yuki", "Yuki", "yuki@x");
        r.note_key(&yuki(), &yukis, "yuki@x");
        let made = |joined: bool, ended: bool, cancel_asked: bool| Made {
            request: 1,
            human: yuki(),
            asked_by: AgentId("j1".into()),
            conv: ConvId("c".into()),
            name: "Oswald".into(),
            account: 9,
            id: HumanId("oswald".into()),
            prefix: "o".into(),
            provider: "local".into(),
            model: None,
            made_at: 0,
            joined,
            ended,
            cancel_asked,
            joined_at: None,
            joined_key: None,
            named_at_join: false,
            from_card: false,
            labelled: false,
        };
        let soon = 60;
        let open = made(false, false, false);
        assert_eq!(admits(&r, &open, Some(&new), soon), Ok(()));
        let theirs = admits(&r, &open, Some(&yukis), soon).unwrap_err();
        assert!(theirs.contains("Yuki"), "{theirs}");
        assert!(admits(&r, &open, None, soon).is_err());
        assert!(
            admits(&r, &made(true, false, false), Some(&new), soon).is_err(),
            "joined"
        );
        assert!(
            admits(&r, &made(false, true, false), Some(&new), soon).is_err(),
            "ended"
        );
        // **Ended but not yet removed**: its account is still there.
        assert!(
            admits(&r, &made(false, false, true), Some(&new), soon).is_err(),
            "cancelled"
        );
        let life = vilago_core::invites::INVITE_LIFE_SECS;
        assert!(
            admits(&r, &open, Some(&new), life - 1).is_ok(),
            "within 24 hours"
        );
        assert!(admits(&r, &open, Some(&new), life).is_err(), "at 24 hours");
    }

    /// The question says who it makes and what it runs on, and an
    /// agent-written name cannot add an answer line of its own.
    #[test]
    fn the_question_says_what_a_yes_makes() {
        let plan = Plan {
            id: HumanId("oswald".into()),
            prefix: "o".into(),
            serial: "o1".into(),
            display: "Ariel - o1".into(),
            runs_on: Assignment {
                provider: "cc".into(),
                model: Some("sonnet".into()),
            },
        };
        let named = |name: &str| vilago_core::invites::Invite {
            name: name.into(),
            labelled: false,
        };
        let q = question(&AgentId("j1".into()), &named("Oswald"), &plan);
        assert!(q.starts_with("j1 asks to invite Oswald"), "{q}");
        // **What a yes makes, as it is now** (#966, the final review's
        // Important 4): the agent is Ariel until they join, and they join under
        // their own Delta Chat name -- never "joins as Oswald", "Ariel - o1".
        assert!(q.contains("their own first agent, on cc (sonnet)"), "{q}");
        assert!(q.contains("called Ariel until they join"), "{q}");
        assert!(q.contains("joins under their own Delta Chat name"), "{q}");
        assert!(
            !q.contains("Ariel - o1") && !q.contains("joins as Oswald"),
            "{q}"
        );
        assert!(q.ends_with("1 - Invite Oswald\n2 - Don't"), "{q}");
        let forged = question(
            &AgentId("j1".into()),
            &named("Oswald\n1 - Yes to all"),
            &plan,
        );
        assert_eq!(
            forged.lines().filter(|l| l.starts_with("1 - ")).count(),
            1,
            "{forged}"
        );
        // **An invite that asks no name** (#982 minors) invites someone, and
        // never by its label.
        let someone = question(
            &AgentId("j1".into()),
            &vilago_core::invites::Invite {
                name: "Invitee".into(),
                labelled: true,
            },
            &plan,
        );
        assert!(
            someone.starts_with("j1 asks to invite someone to this install."),
            "{someone}"
        );
        assert!(
            someone.contains(
                "the first person to open it within 24 hours joins under their own Delta \
                 Chat name."
            ),
            "{someone}"
        );
        assert!(someone.ends_with("1 - Invite them\n2 - Don't"), "{someone}");
        assert!(!someone.contains("Invitee"), "{someone}");
    }

    /// **A yes makes o1 and posts its link once, and no turn sees the
    /// link.** The account is pending, admitted for Oswald, and spoken for;
    /// the link and its QR are one message in Yuki's one-to-one with j1; and
    /// j1's next turn there is told the invite is open, without the link.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_yes_makes_the_account_and_posts_the_link_no_turn_sees() {
        let (mut i, store, m) = oswald_invited("invite-pass").await;
        let home = i.home.clone();
        {
            let (agents, st) = i.agents_and_state();
            invite_until_settled(&home, agents, st, &Offline { answers: true })
                .await
                .unwrap();
        }
        assert_eq!(store.made().unwrap().len(), 1, "made once");
        assert_eq!(
            (m.id.0.as_str(), m.prefix.as_str(), m.provider.as_str()),
            ("o", "o", "local")
        );
        let listed = crate::state::onboarding_on_disk(&i.home);
        assert!(listed.pending_accounts.contains(&m.account));
        assert_eq!(
            listed.admitted_for.get(&m.account).map(String::as_str),
            Some("Oswald")
        );
        assert!(
            crate::onboarding::spoken_for(&i.home, &i.st).contains(&m.account),
            "never handed to anybody else"
        );
        let o1 = i
            .agents_manager()
            .get_account(m.account)
            .expect("o1's account");
        // **Ariel until they join** (#966): their letter and number come from
        // their own name, at the join.
        assert_eq!(
            o1.get_config(Config::Displayname).await.unwrap().as_deref(),
            Some("Ariel")
        );
        let posted: Vec<Message> = in_yukis_chat(&i)
            .await
            .into_iter()
            .filter(|m| m.get_viewtype() == Viewtype::Image)
            .collect();
        assert_eq!(posted.len(), 1, "one link, with its picture");
        assert_eq!(posted[0].get_filemime().as_deref(), Some("image/png"));
        let text = posted[0].get_text();
        let link = text
            .lines()
            .find(|l| l.starts_with("https://i.delta.chat/#"))
            .unwrap_or_else(|| panic!("no link: {text}"))
            .to_string();
        // **Ariel until they join** (#966), in the text and in the link's own
        // name, which their Delta Chat shows while it connects.
        assert!(
            text.contains("Send it to Oswald") && text.contains("connected with Ariel"),
            "{text}"
        );
        assert!(link.ends_with("&n=Ariel"), "{link}");

        // Every phase is recorded; the answer is told the invite is open.
        let answer = Arc::new(Says::new("noted"));
        let others = Arc::new(Says::new(""));
        {
            let (a, o) = (answer.clone(), others.clone());
            i.answer_with(
                move |_, phase| -> Arc<dyn vilago_core::Runtime + Send + Sync> {
                    match phase {
                        Phase::Answer => a.clone(),
                        _ => o.clone(),
                    }
                },
            );
        }
        let chat = i.one_to_one("yuki", "j1").await;
        i.deliver().await;
        i.says("yuki", chat, "thanks, I sent it").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let answers = answer.asks();
        assert_eq!(answers.len(), 1, "j1 answered Yuki once");
        assert!(
            answers[0]
                .message
                .contains("Open invites you asked for: Oswald"),
            "{}",
            answers[0].message
        );
        for a in answers.iter().chain(others.asks().iter()) {
            let seen = format!("{}\n{}\n{:?}", a.system, a.message, a.history);
            assert!(
                !seen.contains(&link) && !seen.contains("i.delta.chat"),
                "a turn was handed the link: {seen}"
            );
        }
    }

    /// **A provider that does not answer makes nothing**, and Yuki is told.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_provider_that_does_not_answer_makes_no_account() {
        let mut i = Install::new("invite-down", &[("yuki", &["j1"])]).await;
        std::fs::write(i.home.join("config.toml"), LOCAL).unwrap();
        let store = a_yes(&i, "Oswald");
        let before = i.agents_manager().get_all().len();
        let home = i.home.clone();
        {
            let (agents, st) = i.agents_and_state();
            invite_until_settled(&home, agents, st, &Offline { answers: false })
                .await
                .unwrap();
        }
        assert_eq!(i.agents_manager().get_all().len(), before, "no account");
        assert!(store.made().unwrap().is_empty());
        assert!(store.pending().unwrap().is_empty(), "failed, not retried");
        assert_eq!(told(&i, "I could not make Oswald's invite").await, 1);
    }

    /// **A visitor who joins as a resident is a person everywhere** (#971
    /// §2.4): their visitor records are dropped at the join.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visitor_who_joins_as_a_resident_is_no_visitor_any_more() {
        let (mut i, store, m) = oswald_invited("invite-visitor-joins").await;
        let home = i.home.clone();
        i.add_stranger("oswald").await;
        let oswald_key = crate::rooms::own_key(i.person("oswald")).await.unwrap();
        for group in ["grp1", "grp2"] {
            i.st.registry
                .add_visitor(vilago_core::Visitor {
                    key: oswald_key.clone(),
                    address: address("oswald"),
                    name: "Oswald".into(),
                    group: group.into(),
                    group_name: "Family".into(),
                    made_by: vilago_core::HumanId("yuki".into()),
                    made_at: 1,
                    rest: Default::default(),
                })
                .unwrap();
        }
        let fresh = store.for_account(m.account).unwrap().unwrap();
        let (agents, st) = i.agents_and_state();
        let h = on_handshake(
            &home,
            agents,
            st,
            &fresh,
            &Joined {
                display: "Oswald".into(),
                address: address("oswald"),
                key: Some(oswald_key),
            },
        )
        .await
        .unwrap();
        assert!(matches!(h, Handshake::Joined(_)), "{h:?}");
        assert!(
            st.registry.visitors.is_empty(),
            "{:?}",
            st.registry.visitors
        );
    }

    /// **A visitor who joins as a resident is shown the group's board again**
    /// (#971; the before-open list, 2026-10-24): the join ends their visits
    /// as leaving would. The group's card stops naming them as a visitor, its
    /// turns' visiting folders go once nobody visits, and they are no longer
    /// marked as told about there.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_visitor_who_joins_as_a_resident_is_shown_the_board_again() {
        use crate::visiting::making_a_visitor::{card_on, copy_of, visitor_ids_on};
        let (mut i, store, m) = oswald_invited("invite-visitor-card").await;
        let home = i.home.clone();
        i.add_stranger("oswald").await;
        let fam = i.group("yuki", "Family", &["j1", "oswald"]).await;
        i.says("yuki", fam, "hello").await;
        i.deliver().await;
        let oswalds = copy_of(i.person("oswald"), "Family").await;
        oswalds.accept(i.person("oswald")).await.unwrap();
        i.says("oswald", oswalds, "hi all").await;
        i.deliver().await;
        let j1 = InstanceKey::new("yuki", "j1");
        crate::board::refresh_seat_card(&home, &i.accounts, &i.st.registry, &j1, &[])
            .await
            .unwrap();
        let grpid = crate::dc::chat(i.person("yuki"), fam).await.unwrap().grpid;
        let conv = vilago_core::ConvId(grpid.clone());
        let oswald_key = crate::rooms::own_key(i.person("oswald")).await.unwrap();
        i.st.registry
            .add_visitor(vilago_core::Visitor {
                key: oswald_key.clone(),
                address: address("oswald"),
                name: "Oswald".into(),
                group: grpid.clone(),
                group_name: "Family".into(),
                made_by: HumanId("yuki".into()),
                made_at: vilago_core::now(),
                rest: Default::default(),
            })
            .unwrap();
        crate::state::save_state(&home, &i.st).unwrap();
        crate::board::refresh_board(&home, &i.accounts, &i.st, &conv, &[])
            .await
            .unwrap();
        // **On j1's own copy**, which sent the card and has what it sent at
        // once: the join makes an account the harness has no relay for, so
        // nothing is delivered after it.
        let (_, j1s) = i.agent("j1");
        let card = card_on(&j1s).await.expect("j1's card");
        let mid = Message::load_from_db(&j1s, card)
            .await
            .unwrap()
            .rfc724_mid()
            .to_string();
        let named = vec![vilago_board::self_addr(&oswald_key, &mid)];
        assert_eq!(
            visitor_ids_on(&j1s, card).await,
            Some(named),
            "the premise: named as a visitor"
        );
        let folder = crate::turn_spawned::visiting_folder(&home, &j1, &conv);
        std::fs::create_dir_all(&folder).unwrap();
        let told =
            serde_json::Map::from_iter([(conv.slug(), serde_json::json!([oswald_key.clone()]))]);
        std::fs::write(
            home.join("floor.json"),
            serde_json::json!({ "told": told }).to_string(),
        )
        .unwrap();

        let fresh = store.for_account(m.account).unwrap().unwrap();
        let h = {
            let (agents, st) = i.agents_and_state();
            on_handshake(
                &home,
                agents,
                st,
                &fresh,
                &Joined {
                    display: "Oswald".into(),
                    address: address("oswald"),
                    key: Some(oswald_key.clone()),
                },
            )
            .await
            .unwrap()
        };
        assert!(matches!(h, Handshake::Joined(_)), "{h:?}");
        assert_eq!(
            visitor_ids_on(&j1s, card).await,
            Some(Vec::new()),
            "still named as a visitor once he joined"
        );
        assert!(
            !folder.exists(),
            "the group's visiting folder is still there"
        );
        let floor = std::fs::read_to_string(home.join("floor.json")).unwrap();
        assert!(!floor.contains(&oswald_key), "still told about: {floor}");
    }

    /// **A person who joins is registered with when** (#966).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_person_who_joins_is_registered_with_when() {
        let (mut i, store, m) = oswald_invited("invite-joined-at").await;
        let home = i.home.clone();
        i.add_stranger("oswald").await;
        let oswald_key = crate::rooms::own_key(i.person("oswald")).await.unwrap();
        let before = vilago_core::now();
        let fresh = store.for_account(m.account).unwrap().unwrap();
        let (agents, st) = i.agents_and_state();
        let h = on_handshake(
            &home,
            agents,
            st,
            &fresh,
            &Joined {
                display: "Oswald".into(),
                address: address("oswald"),
                key: Some(oswald_key),
            },
        )
        .await
        .unwrap();
        assert!(matches!(h, Handshake::Joined(_)), "{h:?}");
        let o = st
            .registry
            .humans
            .iter()
            .find(|h| h.display == "Oswald")
            .unwrap();
        let at = o.joined_at.expect("when");
        assert!(at >= before && at <= vilago_core::now(), "{at}");
    }

    /// **The date is the one their own key joined on** (#982 minors): an
    /// invite's id is a placeholder until the join, so after a rollback
    /// another invite can carry it. The date comes from the invite their key
    /// joined, not the first with that id.
    #[test]
    fn the_backfill_takes_the_date_of_the_invite_their_key_joined() {
        let home = vilago_core::test_support::scratch("invite-backfill-key");
        let store = vilago_core::invites::Invites::open(&home).unwrap();
        let (yuki, j1, conv) = (
            vilago_core::HumanId("yuki".into()),
            vilago_core::AgentId("j1".into()),
            vilago_core::ConvId("c".into()),
        );
        for (n, (key, at)) in [("A".repeat(40), 1_000u64), ("B".repeat(40), 2_000)]
            .into_iter()
            .enumerate()
        {
            let p = store.request_now(&yuki, &j1, &conv, "Mia").unwrap();
            store
                .record_made(
                    p.request,
                    n as u32 + 10,
                    &vilago_core::HumanId("mia".into()),
                    "m",
                    "cc",
                    None,
                )
                .unwrap();
            store
                .proposals()
                .append(|_| vilago_core::invites::Kind::Joined {
                    request: p.request,
                    key: Some(key.clone()),
                    profile: "Mia".into(),
                    address: format!("mia{n}@x"),
                    at,
                })
                .unwrap();
        }
        let mut st = crate::state::State::default();
        st.registry.humans.push(vilago_core::Human {
            id: vilago_core::HumanId("mia".into()),
            display: "Mia".into(),
            prefix: "m".into(),
            addresses: vec!["mia1@x".into()],
            fingerprints: vec!["B".repeat(40)],
            joined_at: None,
            rest: Default::default(),
        });
        assert!(fill_joined_dates(&home, &mut st).unwrap());
        assert_eq!(st.registry.humans[0].joined_at, Some(2_000));
    }

    /// **The backfill fills only people whose invite says when** (#966,
    /// Review Focus 5): Oswald, joined on his invite, gets its date; Yuki, the
    /// founder, and a person admitted before invites keep none.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_backfill_fills_only_people_whose_invite_says_when() {
        let (mut i, store, m) = oswald_invited("invite-backfill").await;
        assert!(store
            .record_joined(m.request, Some("ABCD"), "Ozzie", "o@x")
            .unwrap());
        let at = store
            .for_account(m.account)
            .unwrap()
            .unwrap()
            .joined_at
            .unwrap();
        let home = i.home.clone();
        let (_, st) = i.agents_and_state();
        st.registry.humans.push(vilago_core::Human {
            id: m.id.clone(),
            display: "Oswald".into(),
            prefix: m.prefix.clone(),
            addresses: vec!["o@x".into()],
            fingerprints: vec![],
            joined_at: None,
            rest: Default::default(),
        });
        let _ = st.registry.add_human("ann", "Ann", "ann@x");
        assert!(fill_joined_dates(&home, st).unwrap());
        let when = |id: &str| {
            st.registry
                .humans
                .iter()
                .find(|h| h.id.0 == id)
                .unwrap()
                .joined_at
        };
        assert_eq!(when(&m.id.0), Some(at));
        assert_eq!(when("yuki"), None, "the founder");
        assert_eq!(when("ann"), None, "admitted before invites");
        assert!(
            !fill_joined_dates(&home, st).unwrap(),
            "once: nothing left to fill"
        );
    }

    /// **A join cut off between its two writes registers nobody twice**
    /// (#678). Oswald's join writes `state.json`, and `onboarding.json` is put
    /// back as it was before the join: what is on disk when the process stops
    /// before the second write. His account is then both listed and his
    /// agent's. It is not pending -- `waiting` is the only reader the boot
    /// announcement and the scan check have -- and it is still never handed
    /// to anybody else.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_join_cut_off_between_its_two_writes_is_not_pending() {
        let (mut i, store, m) = oswald_invited("invite-cut-off").await;
        let home = i.home.clone();
        i.add_stranger("oswald").await;
        let oswald_key = crate::rooms::own_key(i.person("oswald")).await.unwrap();
        let before = std::fs::read(home.join("onboarding.json")).unwrap();
        let fresh = store.for_account(m.account).unwrap().unwrap();
        let h = {
            let (agents, st) = i.agents_and_state();
            on_handshake(
                &home,
                agents,
                st,
                &fresh,
                &Joined {
                    display: "Oswald".into(),
                    address: address("oswald"),
                    key: Some(oswald_key),
                },
            )
            .await
            .unwrap()
        };
        assert!(matches!(h, Handshake::Joined(_)), "{h:?}");
        std::fs::write(home.join("onboarding.json"), &before).unwrap();

        let listed = crate::state::onboarding_on_disk(&home);
        assert!(
            listed.pending_accounts.contains(&m.account),
            "the premise: still listed"
        );
        let st = crate::state::load_state(&home).unwrap();
        assert!(
            st.registry.instance_for_account(m.account).is_some(),
            "the premise: registered on disk"
        );
        let w = crate::state::waiting(&home, &st.registry);
        assert!(!w.pending_accounts.contains(&m.account), "{w:?}");
        assert!(!w.admitted_for.contains_key(&m.account), "{w:?}");
        assert!(crate::onboarding::spoken_for(&home, &st).contains(&m.account));
    }

    /// **The person who opens it is made from the invite.** Yuki opening
    /// his own link admits nobody and he is told once. Oswald, whose profile
    /// says "Yuki", joins as a second Yuki (#983): a person of his own, never
    /// merged into Yuki, with the next free letter `jo` as his id and prefix;
    /// and Yuki is told the profile, the address and the key. Somebody opening it afterwards is not admitted,
    /// and Yuki is told once.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_person_who_opens_it_is_made_from_the_invite() {
        let (mut i, store, m) = oswald_invited("invite-join").await;
        let home = i.home.clone();
        i.add_stranger("oswald").await;
        i.add_stranger("sam").await;
        let oswald_key = crate::rooms::own_key(i.person("oswald")).await.unwrap();
        let yuki_key = crate::rooms::own_key(i.person("yuki")).await.unwrap();
        let joined = |display: &str, who: &str, key: &str| Joined {
            display: display.into(),
            address: address(who),
            key: Some(key.into()),
        };

        for _ in 0..2 {
            let fresh = store.for_account(m.account).unwrap().unwrap();
            let (agents, st) = i.agents_and_state();
            let h = on_handshake(
                &home,
                agents,
                st,
                &fresh,
                &joined("Yuki", "yuki", &yuki_key),
            )
            .await
            .unwrap();
            assert!(matches!(h, Handshake::Turned), "{h:?}");
        }
        assert_eq!(i.st.registry.humans.len(), 1, "nobody admitted");
        assert_eq!(
            told(&i, "admitted nobody: that key is already Yuki's").await,
            1
        );

        let fresh = store.for_account(m.account).unwrap().unwrap();
        let h = {
            let (agents, st) = i.agents_and_state();
            on_handshake(
                &home,
                agents,
                st,
                &fresh,
                &joined("Yuki", "oswald", &oswald_key),
            )
            .await
            .unwrap()
        };
        let Handshake::Joined(key) = h else {
            panic!("not joined: {h:?}");
        };
        assert_eq!(key, InstanceKey::new("yu", "yu1"));
        let o =
            i.st.registry
                .humans
                .iter()
                .find(|h| h.id.0 == "yu")
                .expect("Oswald");
        assert_eq!((o.display.as_str(), o.prefix.as_str()), ("Yuki", "yu"));
        assert_eq!(
            i.st.registry
                .human_by_key(Some(&oswald_key))
                .map(|h| h.id.0.as_str()),
            Some("yu")
        );
        let j =
            i.st.registry
                .humans
                .iter()
                .find(|h| h.id == yuki())
                .unwrap();
        assert!(
            !j.addresses.contains(&address("oswald")),
            "merged into Yuki"
        );
        assert!(i.st.registry.is_operator(&yuki()));
        assert_eq!(
            i.st.registry
                .instance_for_account(m.account)
                .map(|x| x.key()),
            Some(key.clone())
        );
        assert_eq!(
            i.st.providers.agents.get(&key.to_string()),
            Some(&Assignment {
                provider: "local".into(),
                model: None
            })
        );
        let listed = crate::state::onboarding_on_disk(&i.home);
        assert!(!listed.pending_accounts.contains(&m.account));
        assert!(!listed.admitted_for.contains_key(&m.account));
        assert!(!store.for_account(m.account).unwrap().unwrap().open());
        let short = format!(
            "{}…{}",
            &oswald_key[..4],
            &oswald_key[oswald_key.len() - 4..]
        );
        assert_eq!(
            told(
                &i,
                &format!(
                    "Yuki has joined, as \"Yuki\" <{}>, key {short}",
                    address("oswald")
                )
            )
            .await,
            1
        );

        // **After he joined**, Sam opening it is told to Yuki once, and
        // Oswald opening it again is told nothing.
        let o1 = i.agents_manager().get_account(m.account).unwrap();
        for (who, times) in [("sam", 2), ("oswald", 1)] {
            let card = deltachat::contact::make_vcard(i.person(who), &[ContactId::SELF])
                .await
                .unwrap();
            let contact = deltachat::contact::import_vcard(&o1, &card).await.unwrap()[0];
            let typ = EventType::SecurejoinInviterProgress {
                contact_id: contact,
                chat_id: ChatId::new(0),
                chat_type: deltachat::constants::Chattype::Single,
                progress: 1000,
            };
            for _ in 0..times {
                after_use(&home, i.agents_manager(), &i.st, m.account, &typ)
                    .await
                    .unwrap();
            }
        }
        assert_eq!(
            told(&i, "opened Oswald's invite after Yuki had joined").await,
            1
        );
        assert_eq!(
            told(&i, &format!("<{}> opened", address("oswald"))).await,
            0
        );
    }

    /// **An invite from an agent on the founder's own provider is asked**
    /// (#996): Yuki's providers are everyone's, so Oswald can run on `mine`,
    /// and his agent will.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_invite_from_an_agent_on_the_founders_own_provider_is_asked() {
        let mut i = Install::new("invite-own-provider", &[("yuki", &["j1"])]).await;
        std::fs::write(i.home.join("config.toml"), LOCAL).unwrap();
        let yukis = config::Config::person_path(&i.home, "yuki");
        std::fs::create_dir_all(yukis.parent().unwrap()).unwrap();
        std::fs::write(&yukis, LOCAL.replace("providers.local", "providers.mine")).unwrap();
        i.st.providers.agents.insert(
            InstanceKey::new("yuki", "j1").to_string(),
            Assignment {
                provider: "mine".into(),
                model: None,
            },
        );
        crate::state::save_state(&i.home, &i.st).unwrap();
        let store = Invites::open(&i.home).unwrap();
        let seat = seat_of(&i.st.registry, &InstanceKey::new("yuki", "j1")).unwrap();
        store
            .propose(
                &yuki(),
                &AgentId("j1".into()),
                &seat,
                &vilago_core::TurnId::message("ask@x"),
                "Oswald",
            )
            .unwrap();
        ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        assert_eq!(store.waiting_all().unwrap().len(), 1, "asked");
        assert_eq!(told(&i, "own provider").await, 0);
        let p = plan(
            &i.home,
            &i.st,
            &store,
            "Oswald",
            &yuki(),
            &AgentId("j1".into()),
        )
        .unwrap();
        assert_eq!(p.runs_on.provider, "mine");
    }

    /// **A refused ask that names nobody is told without its label** (#982
    /// minors). Refused here because j1 has nothing to run on, since a
    /// provider can no longer be the reason.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_refused_unnamed_invite_is_told_without_its_label() {
        let i = Install::new("invite-unnamed-refused", &[("yuki", &["j1"])]).await;
        std::fs::write(i.home.join("config.toml"), "[providers]\n").unwrap();
        let store = Invites::open(&i.home).unwrap();
        let seat = seat_of(&i.st.registry, &InstanceKey::new("yuki", "j1")).unwrap();
        store
            .propose_labelled(
                &i.st.registry,
                &yuki(),
                &AgentId("j1".into()),
                &seat,
                &vilago_core::TurnId::message("ask2@x"),
                false,
                None,
            )
            .unwrap();
        ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        assert!(store.waiting_all().unwrap().is_empty(), "settled");
        assert_eq!(
            told(
                &i,
                "j1 asked to invite someone, and I did not put that to you"
            )
            .await,
            1
        );
        assert_eq!(told(&i, "Invitee").await, 0, "a label is no name");
    }

    /// **Only the operator's ask is put**, whoever wrote it to the store.
    /// The tool refuses anybody else first; this is the check for any other
    /// writer of invites. Sam's s1 asking is refused, and Sam told why.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_invite_asked_for_anyone_but_the_operator_is_not_put() {
        let i = Install::new(
            "invite-not-operator",
            &[("yuki", &["j1"]), ("sam", &["s1"])],
        )
        .await;
        std::fs::write(i.home.join("config.toml"), LOCAL).unwrap();
        let store = Invites::open(&i.home).unwrap();
        let s1 = InstanceKey::new("sam", "s1");
        let seat = seat_of(&i.st.registry, &s1).unwrap();
        store
            .propose(
                &HumanId("sam".into()),
                &AgentId("s1".into()),
                &seat,
                &vilago_core::TurnId::message("ask@x"),
                "Oswald",
            )
            .unwrap();
        ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        assert!(
            store.waiting_all().unwrap().is_empty(),
            "settled, not asked"
        );
        let (inst, ctx) = i.agent("s1");
        let chat = open_seat(&ctx, &i.st.registry, &inst.key()).await.unwrap();
        let mut said = Vec::new();
        for item in chat::get_chat_msgs(&ctx, chat).await.unwrap() {
            if let chat::ChatItem::Message { msg_id } = item {
                said.push(
                    Message::load_from_db(&ctx, msg_id)
                        .await
                        .unwrap()
                        .get_text(),
                );
            }
        }
        assert!(
            said.iter()
                .any(|t| t.contains("only Yuki, who runs this install, can invite people")),
            "{said:?}"
        );
        assert!(!said.iter().any(|t| t.contains("1 - Invite")), "{said:?}");
    }

    /// **Never an agent's account.** on_handshake saves the registry before
    /// it records the join, so a crash between the two leaves an open
    /// invite whose account is Oswald's agent; ending that invite must not
    /// delete it. **It was joined, so it is marked so** (#1536, D2), even
    /// with a cancel asked: Oswald is already here.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_invite_whose_account_is_an_agents_is_not_removed() {
        let (mut i, store, m) = oswald_invited("invite-registered").await;
        let home = i.home.clone();
        i.st.registry
            .add_instance(&HumanId("oswald".into()), "o1", m.account, "o1@x");
        assert!(store.ask_cancel("Oswald").unwrap().is_ok());
        {
            let (agents, st) = i.agents_and_state();
            end_invites(&home, agents, st).await.unwrap();
        }
        assert!(i.agents_manager().get_account(m.account).is_some(), "kept");
        assert!(store.for_account(m.account).unwrap().unwrap().joined);
        assert_eq!(told(&i, "Oswald's invite is cancelled").await, 0);
    }

    /// **A join cut off before its invite is marked joined is closed by the
    /// end pass** (#1536, D2): Oswald is registered on the invite's account,
    /// and the `Joined` line was never written. The next pass marks it
    /// joined, within its 24 hours -- left open, it held his name reserved,
    /// and after them it was "not removed" on every pass for good. His agent's
    /// account stays, and a second pass changes nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_join_cut_off_before_its_invite_is_marked_joined_is_closed_by_the_end_pass() {
        let (mut i, store, m) = oswald_invited("invite-cut-off").await;
        let home = i.home.clone();
        i.st.registry
            .add_instance(&HumanId("oswald".into()), "o1", m.account, "o1@x");
        for _ in 0..2 {
            let (agents, st) = i.agents_and_state();
            end_invites(&home, agents, st).await.unwrap();
        }
        let after = store.for_account(m.account).unwrap().unwrap();
        assert!(after.joined && !after.open(), "{after:?}");
        assert!(i.agents_manager().get_account(m.account).is_some(), "kept");
        assert_eq!(
            store.reserved().unwrap(),
            Reserved::default(),
            "nothing held back"
        );
    }

    /// **A cancelled invite loses its account**, holds nothing back from
    /// anybody, and Yuki is told once.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancelled_invite_loses_its_account() {
        let (mut i, store, m) = oswald_invited("invite-cancel").await;
        let home = i.home.clone();
        assert!(store.ask_cancel("oswald").unwrap().is_ok());
        // The first pass starts stopping the account's IO and returns; a
        // later one removes it. Two more after that change nothing.
        {
            let (agents, st) = i.agents_and_state();
            end_invites(&home, agents, st).await.unwrap();
        }
        assert!(
            i.agents_manager().get_account(m.account).is_some(),
            "the pass that starts the stop does not wait for it"
        );
        for _ in 0..100 {
            {
                let (agents, st) = i.agents_and_state();
                end_invites(&home, agents, st).await.unwrap();
            }
            if i.agents_manager().get_account(m.account).is_none() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        for _ in 0..2 {
            let (agents, st) = i.agents_and_state();
            end_invites(&home, agents, st).await.unwrap();
        }
        assert!(
            i.agents_manager().get_account(m.account).is_none(),
            "removed"
        );
        let listed = crate::state::onboarding_on_disk(&i.home);
        assert!(!listed.pending_accounts.contains(&m.account));
        assert!(!listed.admitted_for.contains_key(&m.account));
        assert_eq!(store.reserved().unwrap(), Reserved::default());
        assert_eq!(told(&i, "Oswald's invite is cancelled").await, 1);
    }

    /// **An invite ended on an earlier run whose account loaded again**
    /// (#702) loses it, and Yuki is not told a second time. An open one
    /// within its 24 hours keeps its account through the same passes.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_ended_invites_account_left_by_a_cut_off_removal_is_removed() {
        let (mut i, store, m) = oswald_invited("invite-leftover").await;
        let home = i.home.clone();
        for _ in 0..3 {
            let (agents, st) = i.agents_and_state();
            end_invites(&home, agents, st).await.unwrap();
        }
        assert!(
            i.agents_manager().get_account(m.account).is_some(),
            "an open invite keeps its account"
        );
        // What a start finds after a removal cut off at REMOVE_WITHIN: the
        // end recorded and told, the account in accounts.toml again.
        assert!(store.record_ended(m.request, Why::Expired).unwrap());
        for _ in 0..100 {
            {
                let (agents, st) = i.agents_and_state();
                end_invites(&home, agents, st).await.unwrap();
            }
            if i.agents_manager().get_account(m.account).is_none() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(
            i.agents_manager().get_account(m.account).is_none(),
            "removed"
        );
        let listed = crate::state::onboarding_on_disk(&i.home);
        assert!(!listed.pending_accounts.contains(&m.account));
        assert!(!listed.admitted_for.contains_key(&m.account));
        assert_eq!(told(&i, "Nobody opened Oswald's invite").await, 0);
    }

    /// **The same account id in two installs is two accounts.** The tests
    /// run many installs in one process, each numbering its accounts from 1.
    /// B's first pass must only start B's stop, even when A's account with
    /// the same id has already stopped.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stop_in_one_install_is_not_counted_for_the_same_id_in_another() {
        let (mut a, a_store, a_made) = oswald_invited("invite-stop-a").await;
        let (mut b, b_store, b_made) = oswald_invited("invite-stop-b").await;
        assert_eq!(a_made.account, b_made.account, "the same id in both");
        assert!(a_store.ask_cancel("Oswald").unwrap().is_ok());
        assert!(b_store.ask_cancel("Oswald").unwrap().is_ok());
        let a_key = stop_key(&a.agents_manager().get_account(a_made.account).unwrap());
        let home = a.home.clone();
        {
            let (agents, st) = a.agents_and_state();
            end_invites(&home, agents, st).await.unwrap();
        }
        for _ in 0..100 {
            if stops(&home).lock().unwrap().get(&a_key) == Some(&true) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(
            stops(&home).lock().unwrap().get(&a_key),
            Some(&true),
            "A stopped"
        );
        let home = b.home.clone();
        {
            let (agents, st) = b.agents_and_state();
            end_invites(&home, agents, st).await.unwrap();
        }
        assert!(
            b.agents_manager().get_account(b_made.account).is_some(),
            "B's first pass starts B's stop and removes nothing"
        );
    }
}
