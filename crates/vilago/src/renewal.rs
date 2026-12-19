use crate::config;
#[cfg(test)]
use crate::dc::Message;
use crate::providers::provider_for;
use crate::reauth;
use crate::ring::renewals;
use crate::state::State;
use crate::turn_spawned::resolve_agent_bin;
use crate::turn_spawned::Cli;
use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::InstanceKey;
#[cfg(test)]
use vilago_core::Timeline;

// **Moved to `inbound`** (#1585), and re-exported for the callers that
// import them from here.
#[cfg(test)]
pub(crate) use crate::inbound::walk_panics;
pub(crate) use crate::inbound::{
    answered_without_an_agent, may_take_no_turn, on_message, requester_of,
};

/// The binary and token file a renewal for `key` would use.
///
/// Resolved through `provider_for`, the same call a turn makes, so a renewal
/// writes exactly the file the agent's next turn will read.
pub(crate) fn renewal_target(home: &Path, st: &State, key: &InstanceKey) -> Result<Target> {
    let cfg = crate::providers::load_config(home)?;
    let chosen = provider_for(home, &cfg, st, key)?;
    match &chosen.provider {
        config::Provider::ClaudeCode {
            bin,
            oauth_token_file: Some(f),
            ..
        } => {
            let file = chosen
                .under_base(Some(f.clone()))
                .context("the token file has no path")?;
            Ok(Target {
                bin: resolve_agent_bin(Cli::Claude, bin.clone())?,
                file,
                whose: chosen.paid_by.clone(),
                name: chosen.name.clone(),
            })
        }
        config::Provider::ClaudeCode { .. } => bail!(
            "I do not run on a setup-token (my provider sets no oauth_token_file), so \
             there is no token to renew from here"
        ),
        _ => bail!("I do not run on claude-code, so there is no claude login to renew"),
    }
}

/// **The providers a renewal of `target` renews** (#819): `target`'s own,
/// and every other Claude Code provider of the same owner whose token file is
/// the same file -- one per model, say. A provider that cannot be read is
/// left out; `target`'s is always in.
fn on_the_same_file(home: &Path, target: &Target) -> Vec<String> {
    let mut names = vec![target.name.clone()];
    let Ok(cfg) = crate::providers::load_config(home) else {
        return names;
    };
    let same = |c: &crate::providers::Chosen| match &c.provider {
        config::Provider::ClaudeCode {
            oauth_token_file: Some(f),
            ..
        } => c.under_base(Some(f.clone())).as_deref() == Some(target.file.as_path()),
        _ => false,
    };
    let others: Vec<String> = match &target.whose {
        Some(person) => crate::providers::Choices::for_person(home, &cfg, person)
            .map(|choices| {
                choices
                    .each()
                    .filter(|(_, _, c)| c.paid_by.as_ref() == Some(person) && same(c))
                    .map(|(n, _, _)| n.to_string())
                    .collect()
            })
            .unwrap_or_default(),
        None => cfg
            .providers
            .iter()
            .map(|(n, p)| crate::providers::Chosen {
                name: n.clone(),
                provider: p.clone(),
                paid_by: None,
                base: home.to_path_buf(),
            })
            .filter(|c| same(c))
            .map(|c| c.name)
            .collect(),
    };
    for n in others {
        if !names.contains(&n) {
            names.push(n);
        }
    }
    names
}

/// **What a renewal renews** (#687): the CLI that renews it, the token file
/// it writes, and whose that file is.
pub(crate) struct Target {
    pub(crate) bin: PathBuf,
    pub(crate) file: PathBuf,
    /// The person whose own provider it is; `None` for one of the install's,
    /// which are its operator's subscription.
    pub(crate) whose: Option<vilago_core::HumanId>,
    /// The provider's name, as `Chosen::name` gives it (#819): the entry a
    /// renewal clears in `provider-health.json`.
    pub(crate) name: String,
}

impl Target {
    /// **Who renews it** (#687): a person's own token file is theirs; the
    /// install's is its operator's, whoever's agent runs on it.
    pub(crate) fn renewed_by(
        &self,
        registry: &vilago_core::Humans,
    ) -> Option<vilago_core::HumanId> {
        self.whose.clone().or_else(|| registry.operator().cloned())
    }

    /// **What a renewal is held under: its token file** (#687). One renewal
    /// per file, however many agents run on it, so a code is taken in any
    /// one-to-one of an agent on that file, and two failing agents start one
    /// renewal, not two.
    pub(crate) fn id(&self) -> String {
        self.file.to_string_lossy().into_owned()
    }
}

/// Renewals being started right now, before they have a link to store.
///
/// `Renewal::start` takes up to `URL_WITHIN` to print its link. Without this
/// set, two failed turns in two rooms -- each on its own lane, so genuinely at
/// once -- would both find no renewal in `renewals()` and both spawn one.
pub(crate) static STARTING: vilago_core::held::Held<String> = vilago_core::held::Held::new();

/// Removes an id from [`STARTING`] when the start it marked ends, however it
/// ends -- including the future being dropped mid-await.
pub(crate) struct Unmark {
    _held: vilago_core::held::Hold<String>,
}

/// Drop `id`'s renewal if it is older than `WAITS`, which kills its process.
///
/// Run before anything looks a renewal up, so a stale one can never swallow a
/// code, and so an expired one no longer counts as live: the next failure or
/// the next `renew login` starts a fresh one (#272, Yuki: "suppression is 'a
/// renewal is currently live', not 'we already tried'").
pub(crate) fn drop_expired(id: &str) {
    let mut m = renewals().lock().unwrap_or_else(|e| e.into_inner());
    if m.get(id)
        .is_some_and(|r| r.started.elapsed() > reauth::WAITS)
    {
        m.remove(id);
    }
}

/// What asking for a renewal came to.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Begun {
    /// A new renewal is waiting for its code at this link.
    Started(String),
    /// One is already live: its link, or `None` while it is still being
    /// started and has not printed one.
    Live(Option<String>),
    /// This agent has no token file to renew into (not on a setup-token, or
    /// not claude-code at all).
    Cannot(String),
    /// Starting it failed.
    Failed(String),
}

/// Mark `id` as starting a renewal, or say why it must not.
///
/// An expired renewal is dropped first, so it does not count as live.
/// Checked and marked under the `renewals()` lock, so no second start can slip
/// between the look and the mark. Lock order: `renewals()`, then [`STARTING`];
/// `Unmark` takes only [`STARTING`].
pub(crate) fn claim_start(id: &str) -> std::result::Result<Unmark, Begun> {
    drop_expired(id);
    let m = renewals().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = m.get(id) {
        return Err(Begun::Live(Some(r.url.clone())));
    }
    match STARTING.claim(id.to_string()) {
        Some(held) => Ok(Unmark { _held: held }),
        None => Err(Begun::Live(None)),
    }
}

/// Start a renewal of `key`'s token file unless one is live. At most one per
/// token file (#687).
///
/// The one place a renewal is started, for the person's `renew login` and for
/// a turn whose login was refused alike.
pub(crate) async fn begin_renewal(home: &Path, st: &State, key: &InstanceKey) -> Begun {
    let (id, bin) = match renewal_target(home, st, key) {
        Ok(t) => (t.id(), t.bin),
        Err(e) => return Begun::Cannot(format!("{e:#}")),
    };
    let _unmark = match claim_start(&id) {
        Ok(u) => u,
        Err(live) => return live,
    };
    // Under the harness home, which is 0700 and in no agent's ruleset.
    let scratch = home.join("renewing");
    match tokio::task::spawn_blocking(move || reauth::Renewal::start(&bin, &scratch)).await {
        Ok(Ok(r)) => {
            let url = r.url.clone();
            renewals()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id, r);
            Begun::Started(url)
        }
        Ok(Err(e)) => Begun::Failed(format!("{e:#}")),
        Err(e) => Begun::Failed(e.to_string()),
    }
}

/// The steps for a renewal whose link is `url`.
pub(crate) fn how_to_renew(url: &str) -> String {
    format!(
        "To renew my login:\n\n\
         1. Open this link and approve: {url}\n\
         2. You will be shown a code. Paste it here as your next message.\n\n\
         The link works for {} minutes. The code can only be redeemed by the \
         process that made this link, which stops when this is done, so pasting \
         it here is safe. Every agent that uses the same token file picks up the \
         new token on its next turn.",
        reauth::WAITS.as_secs() / 60
    )
}

/// The harness's own answer if `text` is a renewal ask or a pasted code.
///
/// `None` lets the message reach the agent as usual -- which is what happens
/// to anything that is neither, including ordinary talk while a renewal waits.
pub(crate) async fn renewal_reply(
    home: &Path,
    st: &State,
    key: &InstanceKey,
    text: &str,
) -> Option<String> {
    let ask = reauth::is_the_ask(text);
    if !ask && !reauth::looks_like_a_code(text) {
        return None;
    }
    let target = match renewal_target(home, st, key) {
        Ok(t) => t,
        Err(e) if ask => return Some(format!("I cannot renew my login from here: {e:#}.")),
        // Not a renewal's code: there is nothing here to renew.
        Err(_) => return None,
    };
    // **The install's login is its operator's** (#687). Anybody else asking
    // is told whose it is; a code from them is not taken as one.
    let renews = target.renewed_by(&st.registry);
    if renews.as_ref() != Some(&key.human) {
        if !ask {
            return None;
        }
        return Some(not_yours_to_renew(&st.registry, renews.as_ref()));
    }
    let id = target.id();
    drop_expired(&id);

    if ask {
        return Some(match begin_renewal(home, st, key).await {
            Begun::Started(url) => how_to_renew(&url),
            Begun::Live(Some(url)) => {
                format!("A renewal is already waiting for your code. The link again:\n\n{url}")
            }
            Begun::Live(None) => {
                "A renewal is being started. Its link follows here in a moment.".to_string()
            }
            Begun::Cannot(e) => format!("I cannot renew my login from here: {e}."),
            Begun::Failed(e) => format!(
                "I could not start the renewal: {e}. Running `claude setup-token` on the \
                 host does the same thing."
            ),
        });
    }

    let pending = renewals()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id)?;
    let code = text.trim().to_string();
    let file = target.file.clone();
    let done = tokio::task::spawn_blocking(move || pending.finish(&code, &file)).await;
    if let Ok(Ok(())) = done {
        // **Unknown, not working** (#819): `finish` exchanged a code for a
        // token and asked no model anything. Every provider of the same
        // owner on this token file, as the reply below promises.
        crate::health::clear(
            home,
            crate::health::Whose::of(target.whose.as_ref()),
            &on_the_same_file(home, &target),
            vilago_core::now(),
        );
    }
    Some(match done {
        Ok(Ok(())) => "Renewed. My next turn uses the new token, and so does every agent \
                       that shares the token file."
            .to_string(),
        Ok(Err(e)) => format!(
            "That did not renew it: {e:#}. Send `{}` to start again.",
            reauth::ASK
        ),
        Err(e) => format!("That did not renew it: {e}."),
    })
}

/// **What a person is told who asks to renew a login that is not theirs**
/// (#687): whose it is, and that a provider of their own needs nobody.
pub(crate) fn not_yours_to_renew(
    registry: &vilago_core::Humans,
    renews: Option<&vilago_core::HumanId>,
) -> String {
    let who = renews
        .map(|h| crate::reviews::owner_of(registry, h))
        .unwrap_or_else(|| "the person who runs this install".into());
    format!(
        "My login is this install's, and {who} renews it, from a one-to-one with one of \
         their agents. Until it works again you can add a provider of your own: say \
         \"{}\" here.",
        crate::keycard::ADD_ASK
    )
}

/// **The install's login is its operator's; a provider of one's own needs
/// nobody** (#687).
#[cfg(test)]
mod whose_login {
    use super::*;
    use crate::hermetic::{Install, Says};
    use crate::rooms::open_seat;
    use crate::rooms::seat_of;
    use deltachat::chat;
    use std::sync::Arc;

    /// One provider, the install's: a setup-token, renewed through a CLI
    /// that exists.
    const INSTALLS: &str = "[providers.cc]\nkind = \"claude-code\"\nbin = \"/bin/true\"\n\
                            oauth_token_file = \"secrets/cc-token\"\n";

    /// Yuki and Sam, each with an agent, both on the install's provider;
    /// every turn answered by `said`.
    async fn yuki_and_sam(tag: &str) -> (Install, Arc<Says>) {
        let mut i = Install::new(tag, &[("yuki", &["j1"]), ("sam", &["s1"])]).await;
        std::fs::write(i.home.join("config.toml"), INSTALLS).unwrap();
        let said = Arc::new(Says::new("an agent's answer"));
        let s = said.clone();
        i.answer_with(move |_, _| s.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>);
        (i, said)
    }

    /// `person` says `text` to `agent` in their one-to-one, and it is walked;
    /// what the person then reads there.
    async fn says(i: &Install, person: &str, agent: &str, text: &str) -> Vec<String> {
        let chat = i.one_to_one(person, agent).await;
        i.says(person, chat, text).await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        i.texts(person, chat).await
    }

    /// **A renewal from chat clears whether it works, to unknown** (#819):
    /// refused before, `null` after, because the renewal asked no model
    /// anything. A sibling on the same token file is cleared with it; one on
    /// another file keeps its refusal.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_renewal_clears_whether_it_works() {
        use crate::health::{record, Health, Outcome, Whose};
        let (mut i, _) = yuki_and_sam("renew-clears").await;
        std::fs::write(
            i.home.join("config.toml"),
            format!(
                "{INSTALLS}\n[providers.cc-opus]\nkind = \"claude-code\"\nbin = \"/bin/true\"\n\
                 model = \"opus\"\noauth_token_file = \"secrets/cc-token\"\n\n\
                 [providers.cc-other]\nkind = \"claude-code\"\nbin = \"/bin/true\"\n\
                 oauth_token_file = \"secrets/other-token\"\n"
            ),
        )
        .unwrap();
        let key = InstanceKey::new("yuki", "j1");
        crate::turn::remember_provider(
            &mut i.st,
            &key,
            crate::state::Assignment {
                provider: "cc".into(),
                model: None,
            },
        );
        crate::state::save_state(&i.home, &i.st).unwrap();
        let refused = Outcome::Refused("401".into());
        for n in ["cc", "cc-opus", "cc-other"] {
            record(&i.home, Whose::Install, n, 90, 100, &refused);
        }

        let target = renewal_target(&i.home, &i.st, &key).unwrap();
        assert_eq!(target.name, "cc");
        let d = reauth::tests::scratch("renew-clears");
        let c = reauth::Isolation::Container;
        let r = reauth::Renewal::start_with(&reauth::tests::fake_in(&d, "good", c), &d, c)
            .expect("start");
        renewals().lock().unwrap().insert(target.id(), r);
        let reply = renewal_reply(&i.home, &i.st, &key, "pasted-code-0123456789")
            .await
            .expect("answered as a code");
        assert!(reply.starts_with("Renewed."), "{reply}");
        let h = Health::load(&i.home);
        assert_eq!(h.works(Whose::Install, "cc"), None);
        assert_eq!(h.works(Whose::Install, "cc-opus"), None, "the same file");
        assert_eq!(
            h.works(Whose::Install, "cc-other"),
            Some(false),
            "another file"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **A person renewing their own Claude clears their own entry** (#819),
    /// the case Setup's row shows: Yuki's `claude` and its sibling on his
    /// token file are unknown after, and the install's `claude`, of the same
    /// name and refused too, keeps its refusal.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_persons_renewal_clears_their_own() {
        use crate::health::{record, Health, Outcome, Whose};
        let (mut i, _) = yuki_and_sam("renew-clears-own").await;
        std::fs::write(
            i.home.join("config.toml"),
            format!(
                "{INSTALLS}\n[providers.claude]\nkind = \"claude-code\"\nbin = \"/bin/true\"\n\
                 oauth_token_file = \"secrets/cc-token\"\n"
            ),
        )
        .unwrap();
        let yukis = config::Config::person_path(&i.home, "yuki");
        std::fs::create_dir_all(yukis.parent().unwrap()).unwrap();
        std::fs::write(
            &yukis,
            "[providers.claude]\nkind = \"claude-code\"\nbin = \"/bin/true\"\n\
             oauth_token_file = \"secrets/claude-token\"\n\n\
             [providers.claude-opus]\nkind = \"claude-code\"\nbin = \"/bin/true\"\n\
             model = \"opus\"\noauth_token_file = \"secrets/claude-token\"\n",
        )
        .unwrap();
        let key = InstanceKey::new("yuki", "j1");
        crate::turn::remember_provider(
            &mut i.st,
            &key,
            crate::state::Assignment {
                provider: "claude".into(),
                model: None,
            },
        );
        crate::state::save_state(&i.home, &i.st).unwrap();
        let yuki = vilago_core::HumanId("yuki".into());
        let refused = Outcome::Refused("401".into());
        for n in ["claude", "claude-opus"] {
            record(&i.home, Whose::Person(&yuki), n, 90, 100, &refused);
        }
        record(&i.home, Whose::Install, "claude", 90, 100, &refused);

        let target = renewal_target(&i.home, &i.st, &key).unwrap();
        assert_eq!(target.whose.as_ref(), Some(&yuki), "Yuki's own");
        assert_eq!(target.name, "claude");
        let d = reauth::tests::scratch("renew-clears-own");
        let c = reauth::Isolation::Container;
        let r = reauth::Renewal::start_with(&reauth::tests::fake_in(&d, "good", c), &d, c)
            .expect("start");
        renewals().lock().unwrap().insert(target.id(), r);
        let reply = renewal_reply(&i.home, &i.st, &key, "pasted-code-0123456789")
            .await
            .expect("answered as a code");
        assert!(reply.starts_with("Renewed."), "{reply}");
        let h = Health::load(&i.home);
        assert_eq!(h.works(Whose::Person(&yuki), "claude"), None);
        assert_eq!(
            h.works(Whose::Person(&yuki), "claude-opus"),
            None,
            "his, on the same file"
        );
        assert_eq!(
            h.works(Whose::Install, "claude"),
            Some(false),
            "the install's, of the same name"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The install's file is Yuki's to renew, a person's own is theirs.
    #[test]
    fn the_installs_token_file_is_renewed_by_its_operator() {
        let mut reg = vilago_core::Humans::default();
        reg.add_human("yuki", "Yuki", "yuki@x");
        reg.add_human("sam", "Sam", "sam@x");
        let target = |whose: Option<&str>| Target {
            bin: PathBuf::from("/bin/true"),
            file: PathBuf::from("/h/secrets/cc-token"),
            whose: whose.map(|w| vilago_core::HumanId(w.into())),
            name: "claude".into(),
        };
        assert_eq!(
            target(None).renewed_by(&reg),
            Some(vilago_core::HumanId("yuki".into()))
        );
        assert_eq!(
            target(Some("sam")).renewed_by(&reg),
            Some(vilago_core::HumanId("sam".into()))
        );
        assert_eq!(
            target(None).id(),
            target(Some("sam")).id(),
            "held by the file"
        );
    }

    /// **Sam asking to renew the install's login is told whose it is**, and
    /// nothing is started; a code from him is not taken as one, and reaches
    /// s1 as ordinary talk.
    #[tokio::test(flavor = "multi_thread")]
    async fn sam_cannot_renew_the_installs_login() {
        let (i, said) = yuki_and_sam("renew-not-sams").await;
        let seen = says(&i, "sam", "s1", "renew login").await;
        assert!(
            seen.iter()
                .any(|t| t.contains("Yuki renews it") && t.contains("add provider")),
            "{seen:?}"
        );
        assert!(said.asks().is_empty(), "no turn for the ask");
        let file = i
            .home
            .join("secrets/cc-token")
            .to_string_lossy()
            .into_owned();
        assert!(
            renewals().lock().unwrap().get(&file).is_none(),
            "nothing started"
        );
        // Code-shaped, and not a key's shape: one of those is deleted first.
        let seen = says(&i, "sam", "s1", "Zq7xP2mN9vB4kL8wR3tY6hJ1").await;
        assert!(
            seen.iter().any(|t| t == "an agent's answer"),
            "a code from Sam is his to say, and s1 answers it: {seen:?}"
        );
    }

    /// **"add provider" is answered without a turn**: a line that opens
    /// Setup in the Tasks app, in Sam's one-to-one, and no key card (#805);
    /// an unknown kind is told the kinds there are.
    #[tokio::test(flavor = "multi_thread")]
    async fn add_provider_is_answered_without_a_turn() {
        let (i, said) = yuki_and_sam("add-provider-typed").await;
        says(&i, "sam", "s1", "Add Provider").await;
        assert!(said.asks().is_empty(), "no turn");
        let (inst, ctx) = i.agent("s1");
        assert_eq!(
            crate::board::test_lines::open_lines_of(
                &i.home,
                &i.accounts,
                &i.st.registry,
                &inst.key()
            )
            .await,
            [(
                "Add OpenRouter: tap to open".to_string(),
                "index.html#setup-openrouter".to_string()
            )],
            "the line that opens Setup, in Sam's one-to-one with s1"
        );
        let store = vilago_core::keycards::KeyCards::open(&i.home).unwrap();
        assert!(store.unsent().unwrap().is_empty(), "nothing waiting");
        let seat = open_seat(&ctx, &i.st.registry, &inst.key()).await.unwrap();
        for item in chat::get_chat_msgs(&ctx, seat).await.unwrap() {
            if let chat::ChatItem::Message { msg_id } = item {
                let m = Message::load_from_db(&ctx, msg_id).await.unwrap();
                assert_ne!(m.get_filename().as_deref(), Some("setup.xdc"), "a key card");
            }
        }
        let seen = says(&i, "sam", "s1", "add provider llama").await;
        assert!(
            seen.iter()
                .any(|t| t.contains("Setup in the Vilago app has nothing called")),
            "{seen:?}"
        );
        assert!(said.asks().is_empty(), "still no turn");
    }

    /// **s1's refused login goes to Yuki, not to Sam** (#687): with a renewal
    /// of the install's file already being started -- held here, since this
    /// gate cannot run the CLI's isolation -- the room is told Yuki has been
    /// sent the link, which an agent of Yuki's would never say.
    #[tokio::test(flavor = "multi_thread")]
    async fn sams_agent_sends_the_installs_renewal_to_yuki() {
        let (i, _) = yuki_and_sam("renew-routes-to-yuki").await;
        let (s1, s1ctx) = i.agent("s1");
        let key = s1.key();
        let target = renewal_target(&i.home, &i.st, &key).expect("the install's token file");
        assert_eq!(
            target.renewed_by(&i.st.registry),
            Some(vilago_core::HumanId("yuki".into()))
        );
        let held = claim_start(&target.id()).expect("nothing live yet");
        let seat = open_seat(&s1ctx, &i.st.registry, &key).await.unwrap();
        let conv = seat_of(&i.st.registry, &key).unwrap();
        let timeline = Timeline::open(&i.home, &conv).unwrap();
        let (room, to_seat) = crate::turn_failed::refused_login(
            &crate::calls::Broke {
                home: &i.home,
                accounts: &i.accounts,
                st: &i.st,
                timeline: &timeline,
                key: &key,
                ctx: &s1ctx,
                chat_id: seat,
                sender: &crate::hermetic::address("sam"),
                by_a_person: true,
            },
            "PLAIN".into(),
        )
        .await;
        drop(held);
        assert!(
            room.as_deref()
                .is_some_and(|t| t.contains("Yuki has been sent the link")),
            "{room:?}"
        );
        assert!(
            to_seat.is_none(),
            "nothing new for Sam's seat while one is starting"
        );
    }

    /// **The person is told where the link went, never the link**; told
    /// once, when it is sent, and the room each time.
    #[test]
    fn somebody_elses_login_tells_the_person_and_not_the_link() {
        let url = "https://claude.com/cai/oauth/authorize?state=yukis";
        for room_is_the_seat in [false, true] {
            for begun in [
                Begun::Started(url.into()),
                Begun::Live(Some(url.into())),
                Begun::Live(None),
                Begun::Cannot("x".into()),
                Begun::Failed("y".into()),
            ] {
                let (room, seat) = crate::turn_failed::renewed_by_someone_else(
                    "s1",
                    "Yuki",
                    &begun,
                    room_is_the_seat,
                    "PLAIN".into(),
                );
                let case = format!("{begun:?}, seat={room_is_the_seat}");
                for t in room.iter().chain(seat.iter()) {
                    assert!(!t.contains(url), "the link reached Sam's side: {case}");
                }
                match &begun {
                    Begun::Started(_) => {
                        assert!(
                            seat.as_deref()
                                .is_some_and(|t| t.contains("Yuki has been sent")),
                            "{case}"
                        );
                        assert_eq!(room.is_none(), room_is_the_seat, "{case}");
                    }
                    Begun::Live(_) => {
                        assert!(seat.is_none(), "told once: {case}");
                        assert!(
                            room.as_deref().is_some_and(|t| t.contains("Yuki")),
                            "{case}"
                        );
                    }
                    _ => assert_eq!((room.as_deref(), seat), (Some("PLAIN"), None), "{case}"),
                }
            }
        }
    }
}

#[cfg(test)]
mod renewing_a_login {
    use super::*;
    use crate::reauth;
    use crate::ring::renewals;
    use crate::turn_failed::after_a_refused_login;

    /// **The link goes to the seat and never to the room** (#272).
    ///
    /// Anybody in the room the failure happened in could open a link posted
    /// there and bind the agent to their own account. Every outcome of
    /// starting a renewal is checked, in and out of the seat.
    #[test]
    fn a_refused_login_sends_the_link_only_to_the_seat() {
        let url = "https://claude.com/cai/oauth/authorize?state=seat-only";
        let plain = || "PLAIN NOTICE".to_string();
        for room_is_the_seat in [false, true] {
            for begun in [
                Begun::Started(url.into()),
                Begun::Live(Some(url.into())),
                Begun::Live(None),
                Begun::Cannot("no oauth_token_file".into()),
                Begun::Failed("no link within 30s".into()),
            ] {
                let (room, seat) = after_a_refused_login("j1", &begun, room_is_the_seat, plain());
                let case = format!("{begun:?}, room_is_the_seat={room_is_the_seat}");
                if !room_is_the_seat {
                    assert!(
                        !room.as_deref().unwrap_or("").contains(url),
                        "the link was put in the room: {case}"
                    );
                }
                match &begun {
                    Begun::Started(_) => {
                        assert!(
                            seat.as_deref().is_some_and(|t| t.contains(url)),
                            "a new renewal sends its link to the seat: {case}"
                        );
                        assert_eq!(
                            room.is_none(),
                            room_is_the_seat,
                            "the room is told, unless it is the seat that has the link: {case}"
                        );
                    }
                    Begun::Live(_) => {
                        assert!(seat.is_none(), "a live renewal is not re-sent: {case}");
                        assert!(
                            room.as_deref().is_some_and(|t| t.contains("refused")),
                            "{case}"
                        );
                    }
                    Begun::Cannot(_) | Begun::Failed(_) => {
                        assert_eq!(seat, None, "{case}");
                        assert_eq!(room.as_deref(), Some("PLAIN NOTICE"), "{case}");
                    }
                }
            }
        }
    }

    /// **One live renewal per agent, re-armed once it has expired** (#272).
    ///
    /// Yuki's ruling: suppression means "a renewal is currently live", not "we
    /// already tried". Covers all three states a start can meet -- another
    /// start in flight, a live renewal, and one older than `WAITS` -- with a
    /// real `Renewal` from the reauth tests' isolated stand-in.
    #[test]
    fn one_renewal_per_agent_at_a_time_and_a_fresh_one_after_it_expires() {
        let id = format!("test-one-at-a-time-{}", std::process::id());
        let other = format!("{id}-other");

        let first = claim_start(&id).expect("nothing live yet");
        assert_eq!(
            claim_start(&id).err(),
            Some(Begun::Live(None)),
            "a start is in flight"
        );
        drop(claim_start(&other).expect("another agent is not held up"));
        drop(first);

        let d = reauth::tests::scratch("one-at-a-time");
        // In the container's mode, which needs no namespaces: this is about
        // which renewal counts as live, not how the login is isolated.
        let c = reauth::Isolation::Container;
        let r = reauth::Renewal::start_with(&reauth::tests::fake_in(&d, "hang", c), &d, c)
            .expect("start");
        let url = r.url.clone();
        renewals().lock().unwrap().insert(id.clone(), r);
        assert_eq!(
            claim_start(&id).err(),
            Some(Begun::Live(Some(url))),
            "a live renewal is not started again"
        );

        renewals()
            .lock()
            .unwrap()
            .get_mut(&id)
            .expect("still there")
            .started -= reauth::WAITS + std::time::Duration::from_secs(1);
        assert!(
            claim_start(&id).is_ok(),
            "an expired renewal no longer counts; the next failure starts a fresh one"
        );
        assert!(renewals().lock().unwrap().get(&id).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }
}
