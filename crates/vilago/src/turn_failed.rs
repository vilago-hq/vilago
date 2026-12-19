//! **What a failed turn, or a refused login, tells the room** (#1691; the
//! architecture review's T7): moved from `ring.rs`, as it was.

use crate::calls::Broke;
use crate::config;
use crate::credentials::already_said;
use crate::credentials::explain_failure;
use crate::credentials::notice_for;
use crate::dc::ChatId;
use crate::dc::Context;
use crate::providers::provider_for;
use crate::providers::Chosen;
use crate::renewal::begin_renewal;
use crate::renewal::how_to_renew;
use crate::renewal::renewal_target;
use crate::renewal::Begun;
use crate::rooms::open_seat;
use crate::turn_spawned::Cli;
use anyhow::Context as _;
use anyhow::Result;
use vilago_core::Actor;
use vilago_core::EventKind;
use vilago_core::LoginRefused;
use vilago_core::Rung;

/// **What an agent with no AI to run on says** (#2123), once per chat: the
/// harness's words, since no model was asked.
pub(crate) const NO_AI_LINE: &str =
    "I need an AI to think with first: open Setup in the Vilago app and choose one.";

/// **The line that opens Setup in the Board on its AI providers** (#2123),
/// in the agent's one-to-one with its person: at joining, and with
/// [`NO_AI_LINE`] there.
pub(crate) const CHOOSE_LINE: &str = "Choose your AI: tap to open";
pub(crate) const CHOOSE_HREF: &str = "index.html#setup";

/// What a refused login leads to: `(said in the room, sent to the seat)`.
///
/// Pure, because who is told what is the security half of #272: the link goes
/// only to the agent's one-to-one with its own person (`seat`), never to the
/// room the failure happened in, where anybody present could complete it and
/// bind the agent to their own account. `plain` is the notice a failure gets
/// when no renewal can be started, so an agent with nothing to renew into says
/// exactly what it said before.
pub(crate) fn after_a_refused_login(
    agent: &str,
    begun: &Begun,
    room_is_the_seat: bool,
    plain: String,
) -> (Option<String>, Option<String>) {
    let waiting = if room_is_the_seat {
        format!(
            "[{agent}] I could not reach the model: my login was refused. The renewal \
             link is above in this chat; open it and paste the code it gives you here."
        )
    } else {
        format!(
            "[{agent}] I could not reach the model: my login was refused. I have sent \
             my person a link to renew it, in our one-to-one."
        )
    };
    match begun {
        Begun::Started(url) => {
            let seat = format!(
                "[{agent}] My last turn was refused: the model service no longer accepts \
                 my login. {}",
                how_to_renew(url)
            );
            // In the seat the link IS the notice; saying both is two messages
            // about one thing.
            ((!room_is_the_seat).then_some(waiting), Some(seat))
        }
        // Already live: nothing new for the seat. The room notice is the same
        // text every time, so `already_said` keeps it to once per run.
        Begun::Live(_) => (Some(waiting), None),
        Begun::Cannot(_) | Begun::Failed(_) => (Some(plain), None),
    }
}

/// **The renewal link, to the person who renews the login** (#687): in
/// their one-to-one with their first agent, through that agent's account.
async fn send_to_renewer(b: &Broke<'_>, renewer: &vilago_core::HumanId, url: &str) -> Result<()> {
    let first =
        b.st.registry
            .first_agent_of(renewer)
            .context("they have no agent to send it through")?;
    let ctx = b
        .accounts
        .get(&first.account)
        .context("their first agent's account")?;
    let seat = open_seat(ctx, &b.st.registry, &first.key()).await?;
    let person = crate::reviews::owner_of(&b.st.registry, &b.key.human);
    crate::dc::send_text(
        ctx,
        seat,
        format!(
            "{person}'s {} was refused by the model: this install's Claude login has \
             expired. {}",
            b.key.agent.0,
            how_to_renew(url)
        ),
    )
    .await?;
    Ok(())
}

/// **What the room and the failing agent's person are told when somebody
/// else renews its login** (#687). The person is told once, when the link
/// is sent; the room each time, kept to once per run by `already_said`.
pub(crate) fn renewed_by_someone_else(
    agent: &str,
    renewer: &str,
    begun: &Begun,
    room_is_the_seat: bool,
    plain: String,
) -> (Option<String>, Option<String>) {
    match begun {
        Begun::Started(_) | Begun::Live(_) => {
            let told = format!(
                "[{agent}] This install's Claude login has expired, so I could not answer. \
                 {renewer} has been sent the link to renew it. Until then you can add a \
                 provider of your own: say \"{}\" here.",
                crate::keycard::ADD_ASK
            );
            let room = format!(
                "[{agent}] I could not reach the model: this install's login has expired, \
                 and {renewer} has been sent the link to renew it."
            );
            match (begun, room_is_the_seat) {
                (Begun::Started(_), true) => (None, Some(told)),
                (Begun::Started(_), false) => (Some(room), Some(told)),
                (_, true) => (Some(told), None),
                (_, false) => (Some(room), None),
            }
        }
        Begun::Cannot(_) | Begun::Failed(_) => (Some(plain), None),
    }
}

/// **Whose credential a refused login was, and so who can fix it** (#587).
///
/// Every runtime reports a refused login as [`LoginRefused`] now. Only Claude
/// Code's is renewed from chat (#272); the others are told what to replace,
/// and `refused_login` -- which opens the agent's one-to-one with its person
/// before it knows whether a renewal can start -- is never reached for them.
#[derive(Debug, PartialEq)]
pub(crate) enum RefusedBy {
    /// The Claude CLI's login, renewed from chat.
    ClaudeLogin,
    /// The codex login on the host, which only the operator can redo.
    CodexLogin,
    /// A person's own Codex, on their ChatGPT plan (#986): theirs to sign in
    /// again from Setup.
    PersonsCodex,
    /// A routed provider's key. `persons` when a person added it; otherwise
    /// it is the install's, in `config.toml`.
    Key { provider: String, persons: bool },
    /// **A ChatGPT login ChatGPT ended** (#1966 step 2): its person's, whose
    /// agents it runs or not, to sign in again in Setup.
    ChatGptEnded { owner: String },
    /// **The founder's Codex or key, under another person's agent** (#996
    /// review): the founder's to fix, in their Setup.
    Founders {
        owner: String,
        what: String,
        fix: &'static str,
    },
}

impl RefusedBy {
    pub(crate) fn of(chosen: &Chosen) -> RefusedBy {
        match Cli::of(&chosen.provider) {
            Some((Cli::Claude, _)) => RefusedBy::ClaudeLogin,
            Some((Cli::Codex, _)) if persons_kept_codex(chosen) => RefusedBy::PersonsCodex,
            Some((Cli::Codex, _)) => RefusedBy::CodexLogin,
            None => RefusedBy::Key {
                provider: chosen.name.clone(),
                persons: chosen.paid_by.is_some(),
            },
        }
    }

    /// **What a refusal on this agent's provider is** (#996 review): the
    /// founder's Codex or key, which another person's agent runs on, is the
    /// founder's to fix. The founder's Claude needs nothing here: it is
    /// renewed by its payer (`renewed_by`), the founder.
    pub(crate) fn for_agent(
        chosen: &Chosen,
        human: &vilago_core::HumanId,
        registry: &vilago_core::Humans,
    ) -> RefusedBy {
        let theirs = chosen.paid_by.as_ref().filter(|p| *p != human);
        match (theirs, Cli::of(&chosen.provider)) {
            (Some(p), Some((Cli::Codex, _))) => RefusedBy::Founders {
                owner: crate::reviews::owner_of(registry, p),
                what: "Codex sign-in".into(),
                fix: "signs in again",
            },
            (Some(p), None) => RefusedBy::Founders {
                owner: crate::reviews::owner_of(registry, p),
                what: format!("key for {}", chosen.name),
                fix: "replaces it",
            },
            _ => RefusedBy::of(chosen),
        }
    }

    /// What the room is told when no renewal from chat is involved.
    pub(crate) fn notice(&self, agent: &str) -> String {
        match self {
            RefusedBy::Founders { owner, what, fix } => format!(
                "[{agent}] I could not reach the model: {owner}'s {what} was refused, and \
                 {owner} {fix} in Setup."
            ),
            RefusedBy::ClaudeLogin => explain_failure(agent, "failed to authenticate"),
            RefusedBy::CodexLogin => format!(
                "[{agent}] I could not reach the model: the codex login on this host was \
                 refused. The operator logs it in again by running `codex login` on the host."
            ),
            RefusedBy::PersonsCodex => format!(
                "[{agent}] I could not reach the model: your Codex sign-in was refused. Sign \
                 in again from Setup in the Vilago app: Codex, then Sign in again."
            ),
            // The design's line (#1966): its person was told how, once.
            RefusedBy::ChatGptEnded { owner } => format!(
                "[{agent}] I can't reach ChatGPT: {owner}'s sign-in needs renewing in Setup."
            ),
            RefusedBy::Key {
                provider,
                persons: true,
            } => format!(
                "[{agent}] I could not reach the model: {provider} refused my key. Ask me to \
                 replace the key and I will open Setup in the Vilago app for you to paste a new \
                 one into."
            ),
            RefusedBy::Key {
                provider,
                persons: false,
            } => format!(
                "[{agent}] I could not reach the model: {provider} refused this install's key \
                 for it. The operator replaces the key in config.toml."
            ),
        }
    }

    /// **The short line a one-to-one hears when the same refusal comes back**
    /// (#957). A Claude login has none: its renewal says the rest.
    pub(crate) fn again(&self, agent: &str) -> Option<String> {
        match self {
            RefusedBy::ClaudeLogin => None,
            RefusedBy::Founders { owner, what, .. } => {
                Some(format!("[{agent}] {owner}'s {what} is still refused."))
            }
            RefusedBy::CodexLogin => Some(format!(
                "[{agent}] The codex login on this host is still refused."
            )),
            // The first notice said how to sign in again (#986).
            RefusedBy::PersonsCodex => {
                Some(format!("[{agent}] Your Codex sign-in is still refused."))
            }
            RefusedBy::ChatGptEnded { owner } => Some(format!(
                "[{agent}] {owner}'s ChatGPT sign-in still needs renewing in Setup."
            )),
            RefusedBy::Key { provider, .. } => {
                Some(format!("[{agent}] {provider} still refuses my key."))
            }
        }
    }
}

/// **Whether `chosen` is a person's Codex on the login Setup keeps** (#990
/// review): only that is theirs to sign in again from Setup.
fn persons_kept_codex(chosen: &Chosen) -> bool {
    match (&chosen.provider, &chosen.paid_by) {
        (
            config::Provider::Codex {
                credentials: Some(c),
                ..
            },
            Some(p),
        ) => crate::credentials::kept_codex_owner(c).as_deref() == Some(p.0.as_str()),
        _ => false,
    }
}

/// Whose login this agent's turn ran on, or `None` when its provider cannot
/// be read -- which goes the way a refused login always went.
fn whose_login(b: &Broke<'_>) -> Option<RefusedBy> {
    let cfg = crate::providers::load_config(b.home).ok()?;
    let chosen = provider_for(b.home, &cfg, b.st, b.key).ok()?;
    Some(
        chatgpt_ended(b.home, &chosen, &b.key.human, &b.st.registry)
            .unwrap_or_else(|| RefusedBy::for_agent(&chosen, &b.key.human, &b.st.registry)),
    )
}

/// **Whether `chosen` is a ChatGPT login ChatGPT ended** (#1966 step 2):
/// the renewer marked it dead, so the turn on it was refused before it
/// started, and it's said as its person's to sign in again -- the founder's,
/// when it's theirs another person's agent runs on.
pub(crate) fn chatgpt_ended(
    home: &std::path::Path,
    chosen: &Chosen,
    human: &vilago_core::HumanId,
    registry: &vilago_core::Humans,
) -> Option<RefusedBy> {
    let config::Provider::Codex {
        credentials: Some(c),
        ..
    } = &chosen.provider
    else {
        return None;
    };
    let login = crate::ai_login::kept_chatgpt(home, Some(c))?;
    crate::ai_renewal::dead(&login)?;
    let whose = chosen.paid_by.as_ref().unwrap_or(human);
    Some(RefusedBy::ChatGptEnded {
        owner: crate::reviews::owner_of(registry, whose),
    })
}

/// **What a room hears when the same refusal comes back** (#957; Yuki,
/// 2026-10-10): a one-to-one hears the short line for what a person fixes --
/// credits, the model, a key -- so nobody is left with silence; a group hears
/// nothing more, so several agents do not repeat it. `whose` is asked only for
/// a refused login.
pub(crate) fn said_again(
    one_to_one: bool,
    agent: &str,
    e: &anyhow::Error,
    whose: impl FnOnce() -> Option<RefusedBy>,
) -> Option<String> {
    if !one_to_one {
        return None;
    }
    if let Some(r) = e.downcast_ref::<vilago_core::Refused>() {
        return crate::refusals::again(agent, r);
    }
    if e.downcast_ref::<LoginRefused>().is_some() {
        return whose().and_then(|w| w.again(agent));
    }
    None
}

/// **What a group with a visitor is told of a broken turn** (#971 R3b): the
/// error can carry what the CLI printed, so the group hears a fixed line and
/// the detail goes to the person's one-to-one. Elsewhere, the notice as it is.
pub(crate) fn broke_notice_here(
    notice: String,
    agent: &str,
    visitor: bool,
) -> (String, Option<String>) {
    if visitor {
        (format!("[{agent}] I could not answer that."), Some(notice))
    } else {
        (notice, None)
    }
}

/// **What a group with a visitor is told of a work turn that stopped** (#971
/// F-b; Yuki, 2026-10-24): the reason can carry what the CLI printed, so the
/// group hears only that it stopped and the whole line goes to the person's
/// one-to-one, as [`broke_notice_here`] does for a chat turn. Elsewhere, the
/// line as it is.
pub(crate) fn stopped_line_here(
    line: String,
    agent: &str,
    row: &vilago_core::Row,
    visitor: bool,
) -> (String, Option<String>) {
    if visitor {
        (
            vilago_board::turn_stopped_quietly(agent, Some(row)),
            Some(line),
        )
    } else {
        (line, None)
    }
}

pub(crate) async fn say_the_turn_broke(b: &Broke<'_>, e: &anyhow::Error) -> Result<()> {
    let when = crate::refusals::clock(b.home, &b.key.human);
    let plain = notice_for(&b.key.agent.0, e, &when);
    let (notice, to_seat) = if e.downcast_ref::<LoginRefused>().is_some() {
        match whose_login(b) {
            Some(RefusedBy::ClaudeLogin) | None => refused_login(b, plain).await,
            Some(other) => (Some(other.notice(&b.key.agent.0)), None),
        }
    } else {
        (Some(plain), None)
    };
    if let Some((ctx, seat, text)) = to_seat {
        if let Err(e) = crate::dc::send_text(&ctx, seat, text).await {
            eprintln!("vilago: could not send {} its renewal link: {e:#}", b.key);
        }
    }
    let Some(notice) = notice else {
        return Ok(());
    };
    let visitor = match crate::dc::chat(b.ctx, b.chat_id).await {
        Ok(c) if c.get_type() == crate::dc::Chattype::Group => vilago_tools::visitor_here_in(
            &vilago_core::ConvId(c.grpid.clone()),
            None,
            &b.st.registry,
            b.home,
        ),
        _ => false,
    };
    let (notice, detail) = broke_notice_here(notice, &b.key.agent.0, visitor);
    if let Some(d) = detail {
        if let Err(e) = crate::questions::post_question(b.ctx, &b.st.registry, b.key, &d).await {
            eprintln!(
                "vilago: {}'s broken turn wasn't told to its person: {e:#}",
                b.key
            );
        }
    }
    // Bounded to the run: a failure that recurs on every message -- which is
    // what an expired credential is -- would otherwise turn one broken agent
    // into a stream of identical complaints.
    // **Said again, short, in a one-to-one** (#957) for what a person fixes,
    // and only to a person's message; a job's fire, anything else and any
    // group hear it once per run.
    let notice = if already_said(b.timeline, &notice)? {
        let one_to_one = b.by_a_person
            && crate::dc::Chat::load_from_db(b.ctx, b.chat_id)
                .await
                .is_ok_and(|c| c.get_type() == crate::dc::Chattype::Single);
        match said_again(one_to_one, &b.key.agent.0, e, || whose_login(b)) {
            Some(short) => short,
            None => return Ok(()),
        }
    } else {
        notice
    };
    crate::dc::send_text(b.ctx, b.chat_id, notice.clone()).await?;
    b.timeline.append(
        Actor::Harness,
        None,
        EventKind::Delivery {
            to: b.sender.to_string(),
            rung: Rung::Read,
            summary: notice,
        },
    )?;
    // **And Setup, opened from the one-to-one** (#2123): with no AI to run
    // on, the line comes with the Board's Setup, where the person chooses
    // one. Once, as the line is: a notice already said returned above.
    if e.is::<crate::providers::NothingToRunOn>()
        && crate::dc::Chat::load_from_db(b.ctx, b.chat_id)
            .await
            .is_ok_and(|c| c.get_type() == crate::dc::Chattype::Single)
    {
        if let Err(e) =
            crate::board::open_line(b.home, b.accounts, b.st, b.key, CHOOSE_LINE, CHOOSE_HREF).await
        {
            eprintln!(
                "vilago: {} couldn't open Setup for its person: {e:#}",
                b.key
            );
        }
    }
    Ok(())
}

/// Start a renewal for an agent whose login the model refused (#272), and
/// work out what the room and the seat are told.
///
/// Nobody asked for this renewal: the person may not know `renew login`
/// exists, and a year-long token will next expire long after anybody
/// remembers it. The link goes to the agent's own account's one-to-one with
/// its person -- `open_seat` -- and nowhere else.
pub(crate) async fn refused_login(
    b: &Broke<'_>,
    plain: String,
) -> (Option<String>, Option<(Context, ChatId, String)>) {
    let own =
        b.st.registry
            .instances
            .iter()
            .find(|i| i.key() == *b.key)
            .and_then(|i| b.accounts.get(&i.account))
            .cloned();
    let Some(own) = own else {
        return (Some(plain), None);
    };
    let seat = match open_seat(&own, &b.st.registry, b.key).await {
        Ok(c) => c,
        Err(e) => {
            // No seat, no renewal: a link with nowhere safe to go is not sent
            // anywhere else instead.
            eprintln!(
                "vilago: {} has no chat with its person to renew in: {e:#}",
                b.key
            );
            return (Some(plain), None);
        }
    };
    let room_is_the_seat = own.get_id() == b.ctx.get_id() && seat == b.chat_id;
    // **Somebody else's to renew** (#687): an agent of another person's on the
    // install's login. The link goes to the operator, in their one-to-one
    // with their first agent, and that person is told where it went.
    let renews = renewal_target(b.home, b.st, b.key)
        .ok()
        .and_then(|t| t.renewed_by(&b.st.registry));
    if let Some(theirs) = renews.filter(|h| *h != b.key.human) {
        let begun = begin_renewal(b.home, b.st, b.key).await;
        if let Begun::Failed(e) = &begun {
            eprintln!("vilago: could not start a renewal for {}: {e}", b.key);
        }
        let name = crate::reviews::owner_of(&b.st.registry, &theirs);
        if let Begun::Started(url) = &begun {
            if let Err(e) = send_to_renewer(b, &theirs, url).await {
                eprintln!("vilago: could not send {name} the renewal link: {e:#}");
            }
        }
        let (room, to_seat) =
            renewed_by_someone_else(&b.key.agent.0, &name, &begun, room_is_the_seat, plain);
        return (room, to_seat.map(|t| (own, seat, t)));
    }
    let begun = begin_renewal(b.home, b.st, b.key).await;
    if let Begun::Failed(e) = &begun {
        eprintln!("vilago: could not start a renewal for {}: {e}", b.key);
    }
    let (room, to_seat) = after_a_refused_login(&b.key.agent.0, &begun, room_is_the_seat, plain);
    (room, to_seat.map(|t| (own, seat, t)))
}

/// **A refused login is told apart by whose it was** (#587).
#[cfg(test)]
mod whose_login_was_refused {
    use super::*;
    use std::path::PathBuf;

    fn chosen(provider: config::Provider, paid_by: Option<&str>) -> Chosen {
        Chosen {
            name: "the-provider".into(),
            provider,
            paid_by: paid_by.map(|p| vilago_core::HumanId(p.into())),
            base: PathBuf::from("/nonexistent"),
        }
    }

    fn routed() -> config::Provider {
        config::Provider::OpenaiCompatible {
            base_url: "https://example.org/v1".into(),
            api_key: None,
            api_key_file: None,
            model: "m".into(),
            context: None,
        }
    }

    #[test]
    fn each_kind_of_provider_is_its_own_refusal() {
        let claude = config::Provider::ClaudeCode {
            model: None,
            bin: None,
            credentials: None,
            oauth_token_file: None,
        };
        let codex = config::Provider::Codex {
            model: None,
            bin: None,
            credentials: None,
        };
        assert_eq!(RefusedBy::of(&chosen(claude, None)), RefusedBy::ClaudeLogin);
        assert_eq!(RefusedBy::of(&chosen(codex, None)), RefusedBy::CodexLogin);
        assert_eq!(
            RefusedBy::of(&chosen(routed(), Some("yuki"))),
            RefusedBy::Key {
                provider: "the-provider".into(),
                persons: true
            }
        );
        assert_eq!(
            RefusedBy::of(&chosen(routed(), None)),
            RefusedBy::Key {
                provider: "the-provider".into(),
                persons: false
            }
        );
    }

    /// **A person's Codex refused is theirs to sign in again** (#986), from
    /// Setup, and not the operator's `codex login` on the host.
    #[test]
    fn a_persons_codex_refused_is_theirs_to_sign_in_again() {
        let codex = config::Provider::Codex {
            model: Some("m".into()),
            bin: None,
            credentials: Some("secrets/yuki-codex-yuki".into()),
        };
        assert_eq!(
            RefusedBy::of(&chosen(codex, Some("yuki"))),
            RefusedBy::PersonsCodex
        );
        let said = RefusedBy::PersonsCodex.notice("pa");
        assert!(said.starts_with("[pa] "), "{said}");
        assert!(
            said.contains("your Codex sign-in was refused")
                && said.contains("Sign in again")
                && said.contains("Setup in the Vilago app"),
            "{said}"
        );
        assert!(!said.contains("codex login"), "not the operator's: {said}");
    }

    /// **A ChatGPT login ChatGPT ended is said as the design says** (#1966
    /// step 2): "I can't reach ChatGPT", and whose sign-in needs renewing in
    /// Setup -- the founder's, under Mia's agent on it. Shorter when said
    /// again. One alive, or not a kept ChatGPT login, is as before.
    #[test]
    fn a_chatgpt_login_chatgpt_ended_is_said_as_whose_to_renew() {
        let home = vilago_core::test_support::scratch("refused-ended");
        let kept = crate::ai_login::tests::kept_in(&home);
        let mut registry = vilago_core::Humans::default();
        registry.add_human("yuki", "Yuki", "yuki@x");
        registry.add_human("mia", "Mia", "mia@x");
        let (yuki, mia) = (
            vilago_core::HumanId("yuki".into()),
            vilago_core::HumanId("mia".into()),
        );
        let codex = config::Provider::Codex {
            model: Some("m".into()),
            bin: None,
            credentials: Some(kept.clone()),
        };
        let on = chosen(codex, Some("yuki"));
        assert_eq!(chatgpt_ended(&home, &on, &yuki, &registry), None, "alive");
        crate::ai_renewal::mark_dead(&kept, "ChatGPT ended the sign-in (refresh_token_reused)", 1)
            .unwrap();
        let r = chatgpt_ended(&home, &on, &mia, &registry).expect("ended");
        assert_eq!(
            r.notice("pa"),
            "[pa] I can't reach ChatGPT: Yuki's sign-in needs renewing in Setup."
        );
        assert_eq!(
            r.again("pa").as_deref(),
            Some("[pa] Yuki's ChatGPT sign-in still needs renewing in Setup.")
        );
        let elsewhere = config::Provider::Codex {
            model: Some("m".into()),
            bin: None,
            credentials: Some(home.join("elsewhere.json")),
        };
        assert_eq!(
            chatgpt_ended(&home, &chosen(elsewhere, Some("yuki")), &yuki, &registry),
            None
        );
    }

    /// **The founder's Codex or key, refused under another person's agent,
    /// is the founder's to fix** (#996 review): Mia is told so, never to sign
    /// in or replace a key herself; the founder's own agents are as before.
    #[test]
    fn the_founders_credential_refused_is_said_as_theirs() {
        let mut registry = vilago_core::Humans::default();
        registry.add_human("yuki", "Yuki", "yuki@x");
        registry.add_human("mia", "Mia", "mia@x");
        let (yuki, mia) = (
            vilago_core::HumanId("yuki".into()),
            vilago_core::HumanId("mia".into()),
        );
        let codex = config::Provider::Codex {
            model: Some("m".into()),
            bin: None,
            credentials: Some("secrets/yuki-codex-yuki".into()),
        };
        let r = RefusedBy::for_agent(&chosen(codex.clone(), Some("yuki")), &mia, &registry);
        assert_eq!(
            r.notice("m1"),
            "[m1] I could not reach the model: Yuki's Codex sign-in was refused, and Yuki signs in \
             again in Setup."
        );
        assert_eq!(
            r.again("m1").as_deref(),
            Some("[m1] Yuki's Codex sign-in is still refused.")
        );
        let k = RefusedBy::for_agent(&chosen(routed(), Some("yuki")), &mia, &registry);
        assert_eq!(
            k.notice("m1"),
            "[m1] I could not reach the model: Yuki's key for the-provider was refused, and Yuki \
             replaces it in Setup."
        );
        assert_eq!(
            RefusedBy::for_agent(&chosen(codex, Some("yuki")), &yuki, &registry),
            RefusedBy::PersonsCodex
        );
    }

    /// **What a one-to-one hears when the same refusal comes back** (#957):
    /// credits, the model, a key or the codex login; never in a group, never
    /// a Claude login (its renewal says the rest), never anything else.
    #[test]
    fn a_one_to_one_hears_a_refusal_again_and_a_group_does_not() {
        let credits = anyhow::Error::new(vilago_core::Refused {
            service: vilago_core::Service::OpenRouter,
            kind: vilago_core::Kind::NoCredits,
            until: None,
            raw: "x".into(),
        });
        let login = anyhow::Error::new(vilago_core::LoginRefused("x".into()));
        let key = || {
            Some(RefusedBy::Key {
                provider: "openrouter-yuki".into(),
                persons: true,
            })
        };
        assert_eq!(
            said_again(true, "j1", &credits, || None).as_deref(),
            Some("[j1] OpenRouter still has no credits.")
        );
        assert_eq!(said_again(false, "j1", &credits, || None), None, "a group");
        assert_eq!(
            said_again(true, "j1", &login, key).as_deref(),
            Some("[j1] openrouter-yuki still refuses my key.")
        );
        assert_eq!(
            said_again(true, "j1", &login, || Some(RefusedBy::CodexLogin)).as_deref(),
            Some("[j1] The codex login on this host is still refused.")
        );
        assert_eq!(
            said_again(true, "j1", &login, || Some(RefusedBy::PersonsCodex)).as_deref(),
            Some("[j1] Your Codex sign-in is still refused."),
            "a person's own Codex (#986)"
        );
        assert_eq!(
            said_again(true, "j1", &login, || Some(RefusedBy::ClaudeLogin)),
            None
        );
        assert_eq!(
            said_again(true, "j1", &anyhow::anyhow!("boom"), || None),
            None
        );
    }

    /// **Sent to Setup only for the login Setup keeps** (#990 review): a
    /// codex of a person's own `providers.toml`, on another login, is not
    /// signed in again from Setup.
    #[test]
    fn a_persons_other_codex_is_not_sent_to_setup() {
        let other = config::Provider::Codex {
            model: Some("m".into()),
            bin: None,
            credentials: Some("h/yuki/codex.json".into()),
        };
        assert_eq!(
            RefusedBy::of(&chosen(other, Some("yuki"))),
            RefusedBy::CodexLogin
        );
    }

    /// **Each notice names what to replace and who can**, and none of them
    /// promises a renewal link, which only a Claude login gets.
    #[test]
    fn each_notice_says_who_fixes_it() {
        let persons = RefusedBy::Key {
            provider: "openrouter-yuki".into(),
            persons: true,
        }
        .notice("pa");
        assert!(persons.starts_with("[pa] "), "{persons}");
        assert!(
            persons.contains("openrouter-yuki refused my key"),
            "{persons}"
        );
        assert!(
            persons.contains("open Setup in the Vilago app"),
            "{persons}"
        );

        let install = RefusedBy::Key {
            provider: "openrouter".into(),
            persons: false,
        }
        .notice("pa");
        assert!(
            install.contains("openrouter refused this install's key"),
            "{install}"
        );
        assert!(install.contains("config.toml"), "{install}");
        assert!(!install.contains("card"), "{install}");

        let codex = RefusedBy::CodexLogin.notice("pa");
        assert!(codex.contains("`codex login`"), "{codex}");

        for n in [&persons, &install, &codex] {
            assert!(!n.contains("renew"), "only a Claude login is renewed: {n}");
        }
    }
}
