//! **People's names, as each agent's own Delta Chat has them** (#983).
//!
//! vilago keeps no name of its own for a person after they join. An agent's
//! address book already follows them. dc-core sets a contact's name from the
//! From of every message it receives, and from a card it imports (read in
//! dc-core v2.63.0, `contact.rs`). So whatever shows a person's name reads
//! it there, once, when it needs it: a turn as it starts, a card as its facts
//! are built. It reads from the account of the agent it's for, and keeps
//! nothing.
//!
//! **The name they joined with** (`Human::display`, never updated) is the
//! fallback for a contact with no name. Otherwise its address alone would be
//! shown, and an agent shown a bare address takes the person for a stranger
//! (`prompt::speaker_name`).

use crate::dc::Context;
use vilago_core::{HumanId, Humans};

/// The name `ctx`'s address book has for `person`, on the contact holding
/// their key ([`crate::rooms::person_contact`]): the name given there, else
/// the one they sent. `None` when it holds no contact for them, or no name.
pub(crate) async fn in_book(ctx: &Context, registry: &Humans, person: &HumanId) -> Option<String> {
    let id = crate::rooms::person_contact(ctx, registry, person).await?;
    let c = crate::dc::Contact::get_by_id(ctx, id).await.ok()?;
    let given = c.get_name().trim();
    let name = if given.is_empty() {
        c.get_authname().trim()
    } else {
        given
    };
    (!name.is_empty()).then(|| name.to_string())
}

/// **The registry as `ctx`'s address book names people**: a copy for one
/// reading, with each person's `display` the book's name where it has one.
/// Never saved.
///
/// **Their letter is pinned first.** A registry written before prefixes were
/// stored works one out from `display` ([`Humans::prefix_of`]), so a copy
/// carrying a new name would give their next agent another letter.
///
/// **Equal names are told apart in the copy itself** (Yuki's ruling 4, the
/// final review): two people the book names alike are "Yuki (j)" and "Yuki
/// (jo)" here, by [`crate::prompt::human_names`]' rule, so the Board, the
/// tools and the profile notes tell them apart as the prompt does.
pub(crate) async fn named_on(ctx: &Context, registry: &Humans) -> Humans {
    let mut named = registry.clone();
    for h in named.humans.iter_mut() {
        if h.prefix.is_empty() {
            h.prefix = registry.prefix_of(&h.id);
        }
        if let Some(name) = in_book(ctx, registry, &h.id).await {
            h.display = name;
        }
    }
    let told_apart = crate::prompt::human_names(&named);
    for h in named.humans.iter_mut() {
        if let Some(name) = told_apart.get(&h.id) {
            h.display = name.clone();
        }
    }
    named
}

/// **An agent account's name and profile note, set together.** Local and
/// idempotent; both reach other people with the agent's next message.
pub(crate) async fn name_account(
    ctx: &crate::dc::Context,
    registry: &vilago_core::Humans,
    inst: &vilago_core::Instance,
) -> anyhow::Result<()> {
    ctx.set_config(
        crate::dc::Config::Displayname,
        Some(&crate::state::account_name(registry, inst)),
    )
    .await?;
    // **Whose, as the agent's own Delta Chat names them** (#983).
    let named = named_on(ctx, registry).await;
    ctx.set_config(
        crate::dc::Config::Selfstatus,
        Some(&crate::state::profile_note(&named, inst)),
    )
    .await?;
    Ok(())
}

/// **The line each renamed agent owes its person, sent** (#2222), in its own
/// voice: "I'm Nisse now, not Du. Write to me as Nisse or j2." The old name
/// is said here once, and forgotten when the line is sent (#2299).
/// A notice, not a question, in the agent's own one-to-one with its person
/// and nowhere else.
/// **Once**: it is cleared when it is sent and the state saved, and one that
/// couldn't be sent (no account open, the chat refused it) is owed at the
/// next start.
pub(crate) async fn tell_of_the_renames(
    home: &std::path::Path,
    accounts: &crate::dc::Accounts,
    st: &mut crate::state::State,
) {
    let mut told = false;
    for (key, was) in st.registry.notices_due() {
        let Some(account) = st
            .registry
            .instances
            .iter()
            .find(|i| i.key() == key)
            .map(|i| i.account)
        else {
            continue;
        };
        let Some(ctx) = accounts.get_account(account) else {
            continue;
        };
        let now = st.registry.name_of(&key.agent);
        let line = format!(
            "I'm {now} now, not {was}. Write to me as {now} or {}.",
            key.agent.0
        );
        match crate::questions::post_question(&ctx, &st.registry, &key, &line).await {
            Ok(_) => {
                st.registry.notice_told(&key);
                told = true;
            }
            Err(e) => eprintln!("vilago: {key}'s new name could not be told: {e:#}"),
        }
    }
    if told {
        if let Err(e) = crate::state::save_state(home, st) {
            eprintln!("vilago: could not persist who was told of a new name: {e:#}");
        }
    }
}

/// **Every agent's profile note follows its person's name** (#983): on the
/// housekeeping tick, "Sam's agent" is set again wherever the agent's own
/// address book now names Sam otherwise. Local, like `name_account`; it
/// reaches people with the agent's next message.
pub(crate) async fn notes_follow(accounts: &crate::accounts::AccountMap, registry: &Humans) {
    for inst in &registry.instances {
        let Some(ctx) = accounts.get(&inst.account) else {
            continue;
        };
        let want = crate::state::profile_note(&named_on(ctx, registry).await, inst);
        let have = ctx
            .get_config(crate::dc::Config::Selfstatus)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        if have != want {
            if let Err(e) = ctx
                .set_config(crate::dc::Config::Selfstatus, Some(&want))
                .await
            {
                eprintln!(
                    "vilago: {}'s profile note could not follow its person's name: {e:#}",
                    inst.key()
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hermetic::{address, Install};
    use vilago_core::HumanId;

    fn sam() -> HumanId {
        HumanId("sam".into())
    }

    fn shown(r: &vilago_core::Humans, who: &HumanId) -> String {
        r.humans
            .iter()
            .find(|h| &h.id == who)
            .unwrap()
            .display
            .clone()
    }

    /// **A rename reaches the agent whose book has it, and nothing stored.**
    #[tokio::test(flavor = "multi_thread")]
    async fn a_name_comes_from_the_agents_address_book() {
        let i = Install::new("names-book", &[("yuki", &["j1"]), ("sam", &["s1"])]).await;
        i.renames("sam", "Samuel", "s1").await;
        let (_, s1) = i.agent("s1");
        assert_eq!(
            in_book(&s1, &i.st.registry, &sam()).await.as_deref(),
            Some("Samuel")
        );
        let named = named_on(&s1, &i.st.registry).await;
        assert_eq!(shown(&named, &sam()), "Samuel");
        assert_eq!(
            shown(&i.st.registry, &sam()),
            "Sam",
            "the registry is untouched"
        );
    }

    /// **With no name in the book, the name they joined with**: never the
    /// address, which an agent takes for a stranger's.
    #[tokio::test(flavor = "multi_thread")]
    async fn with_no_name_in_the_book_the_join_name_stands() {
        let i = Install::new("names-none", &[("yuki", &["j1"]), ("sam", &["s1"])]).await;
        let (_, j1) = i.agent("j1");
        assert_eq!(in_book(&j1, &i.st.registry, &sam()).await, None);
        assert_eq!(shown(&named_on(&j1, &i.st.registry).await, &sam()), "Sam");
    }

    /// **The name a person sends with a message reaches the book** (dc-core
    /// v2.63.0, `contact.rs`: the From of every message received).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_name_sent_with_a_message_reaches_the_book() {
        let i = Install::new("names-from", &[("sam", &["s1"])]).await;
        i.person("sam")
            .set_config(crate::dc::Config::Displayname, Some("Samuel"))
            .await
            .unwrap();
        let dm = i.one_to_one("sam", "s1").await;
        i.says("sam", dm, "hello").await;
        i.deliver().await;
        let (_, s1) = i.agent("s1");
        assert_eq!(
            in_book(&s1, &i.st.registry, &sam()).await.as_deref(),
            Some("Samuel")
        );
    }

    /// **Review Focus 3: their letter is pinned before the name changes.** A
    /// registry from before stored prefixes works one out from the name, and
    /// a copy carrying "Bob" would give Sam's next agent a `b`.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_older_persons_letter_is_pinned_before_the_name_changes() {
        let i = Install::new("names-letter", &[("yuki", &["j1"]), ("sam", &["s1"])]).await;
        i.renames("sam", "Bob", "s1").await;
        let mut old = i.st.registry.clone();
        old.humans
            .iter_mut()
            .find(|h| h.id == sam())
            .unwrap()
            .prefix
            .clear();
        let (_, s1) = i.agent("s1");
        let named = named_on(&s1, &old).await;
        assert_eq!(shown(&named, &sam()), "Bob");
        assert_eq!(named.prefix_of(&sam()), "s");
    }

    /// **Review Focus 2: a rename to somebody else's name is told apart by
    /// id**, never read as one speaker.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_rename_to_somebody_elses_name_is_told_apart_by_id() {
        let i = Install::new("names-twin", &[("yuki", &["j1"]), ("sam", &["s1"])]).await;
        i.renames("sam", "Yuki", "s1").await;
        let (_, s1) = i.agent("s1");
        let names = crate::prompt::human_names(&named_on(&s1, &i.st.registry).await);
        assert_eq!(names[&HumanId("yuki".into())], "Yuki (yuki)");
        assert_eq!(names[&sam()], "Yuki (sam)");
    }

    /// **Review Focus 1 and 4: a turn names a person as its own agent's book
    /// does, another agent's book is its own, and nothing is stored.**
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_names_a_person_as_its_agents_book_does_and_stores_nothing() {
        let i = Install::new("names-turn", &[("yuki", &["j1"]), ("sam", &["s1"])]).await;
        i.renames("sam", "Samuel", "s1").await;
        let (s1, _) = i.agent("s1");
        let conv = crate::rooms::seat_of(&i.st.registry, &s1.key()).unwrap();
        let room = crate::rooms::InRoom::read(
            vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
            &s1,
            &conv,
        )
        .await;
        assert_eq!(room.who.human, "Samuel");
        let key = crate::rooms::own_key(i.person("sam")).await.unwrap();
        assert_eq!(
            crate::prompt::line_speaker(&address("sam"), Some(key.as_str()), &room.who),
            "Samuel"
        );
        assert_eq!(shown(&room.humans, &sam()), "Samuel", "the tools' copy too");
        let (j1, _) = i.agent("j1");
        let jconv = crate::rooms::seat_of(&i.st.registry, &j1.key()).unwrap();
        let jroom = crate::rooms::InRoom::read(
            vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
            &j1,
            &jconv,
        )
        .await;
        assert_eq!(
            shown(&jroom.humans, &sam()),
            "Sam",
            "j1 has heard nothing from Sam"
        );
        let stored = crate::state::load_state(&i.home).unwrap();
        assert_eq!(shown(&stored.registry, &sam()), "Sam", "nothing stored");
    }

    /// **A seat card's People list and its person, as the seat agent's book
    /// names them**; Yuki's agent's book has only the join name.
    #[tokio::test(flavor = "multi_thread")]
    async fn seat_facts_name_people_as_the_agents_book_does() {
        let i = Install::new("names-seat", &[("yuki", &["j1"]), ("sam", &["s1"])]).await;
        i.renames("sam", "Samuel", "s1").await;
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\n\
             api_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let cfg = crate::providers::load_config(&i.home).unwrap();
        let (s1, ctx) = i.agent("s1");
        let f = crate::agentcard::seat_facts(&i.home, &cfg, &i.st, &s1.key(), &ctx)
            .await
            .unwrap();
        assert_eq!(f["person"], "Samuel");
        let village = f["village"].as_array().unwrap();
        assert!(
            village
                .iter()
                .any(|p| p["name"] == "Samuel" && p["you"] == true),
            "{f}"
        );
        let (j1, jctx) = i.agent("j1");
        let g = crate::agentcard::seat_facts(&i.home, &cfg, &i.st, &j1.key(), &jctx)
            .await
            .unwrap();
        assert!(
            g["village"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["name"] == "Sam"),
            "{g}"
        );
    }

    async fn note(ctx: &crate::dc::Context) -> String {
        ctx.get_config(crate::dc::Config::Selfstatus)
            .await
            .unwrap()
            .unwrap_or_default()
    }

    /// **"Sam's agent" follows Sam's name**: on the tick, and when the
    /// account is named again at boot.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agents_profile_note_follows_its_persons_name() {
        let i = Install::new("names-note", &[("sam", &["s1"])]).await;
        let (s1, ctx) = i.agent("s1");
        crate::names::name_account(&ctx, &i.st.registry, &s1)
            .await
            .unwrap();
        assert_eq!(note(&ctx).await, "Sam's agent");
        i.renames("sam", "Samuel", "s1").await;
        notes_follow(&i.accounts, &i.st.registry).await;
        assert_eq!(note(&ctx).await, "Samuel's agent");
        crate::names::name_account(&ctx, &i.st.registry, &s1)
            .await
            .unwrap();
        assert_eq!(note(&ctx).await, "Samuel's agent", "and at boot");
    }

    type Rt = std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>;

    /// Yuki and Sam in a group "family" with Yuki's j1, after Yuki said hello.
    /// No turn is walked, and no runtime registered: a test registers its
    /// own once, since a second `answer_with` drops the first's.
    async fn family(tag: &str) -> (Install, vilago_core::ConvId) {
        let i = Install::new(tag, &[("yuki", &["j1"]), ("sam", &["s1"])]).await;
        let chat = i.group("yuki", "family", &["sam", "j1"]).await;
        i.says("yuki", chat, "hello family").await;
        i.deliver().await;
        let grpid = deltachat::chat::Chat::load_from_db(i.person("yuki"), chat)
            .await
            .unwrap()
            .grpid;
        (i, vilago_core::ConvId(grpid))
    }

    /// **Equal names are told apart in the copy itself** (#983, the final
    /// review's I2 and I3): every reader of it, the Board, the tools and the
    /// profile note, shows the tag, not only the prompt.
    #[tokio::test(flavor = "multi_thread")]
    async fn equal_names_are_told_apart_in_the_copy_itself() {
        let i = Install::new("names-equal", &[("yuki", &["j1"]), ("sam", &["s1"])]).await;
        i.renames("sam", "Yuki", "s1").await;
        let (_, s1) = i.agent("s1");
        let named = named_on(&s1, &i.st.registry).await;
        assert_eq!(shown(&named, &HumanId("yuki".into())), "Yuki (yuki)");
        assert_eq!(shown(&named, &sam()), "Yuki (sam)");
        let (_, j1) = i.agent("j1");
        assert_eq!(
            shown(&named_on(&j1, &i.st.registry).await, &sam()),
            "Sam",
            "no tag where the names differ"
        );
    }

    /// **The other conversations an answer turn is told of name their people
    /// as its agent's book does** (#983, the final review's I1).
    #[tokio::test(flavor = "multi_thread")]
    async fn another_conversation_names_its_people_as_the_agents_book_does() {
        let (i, family) = family("names-others").await;
        i.renames("sam", "Samuel", "j1").await;
        let (j1, _) = i.agent("j1");
        let seat = crate::rooms::seat_of(&i.st.registry, &j1.key()).unwrap();
        let room = crate::rooms::InRoom::read(
            vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
            &j1,
            &seat,
        )
        .await
        .for_phase(
            &i.accounts,
            &i.st,
            &j1,
            &seat,
            &crate::turn_types::Phase::Answer,
        )
        .await;
        let fam = room
            .others
            .iter()
            .find(|o| o.conv == family)
            .unwrap_or_else(|| {
                panic!(
                    "no family: {:?}",
                    room.others.iter().map(|o| &o.name).collect::<Vec<_>>()
                )
            });
        assert!(
            fam.people.contains(&"Samuel".to_string()),
            "{:?}",
            fam.people
        );
    }

    /// **A work turn for somebody else is told whose it is as its agent's
    /// book names them** (#983, the final review's I1): #688's line.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_work_turn_names_whom_it_works_for_as_its_agents_book_does() {
        let (mut i, family) = family("names-work").await;
        i.renames("sam", "Samuel", "j1").await;
        let (j1, _) = i.agent("j1");
        let id = vilago_core::Tasks::open(&i.home)
            .unwrap()
            .create_checked(
                vilago_core::NewRow {
                    conv: family.clone(),
                    by: Some(vilago_core::Party::Human { human: sam() }),
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer::new("the list").unwrap(),
                    to: vilago_core::Party::Agent { instance: j1.key() },
                    title: Some("make the list".into()),
                    for_whom: Some(vilago_core::ForWhom::Person {
                        human: sam(),
                        unattended: false,
                        call_when_done: false,
                    }),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap()
            .id;
        let work = std::sync::Arc::new(crate::hermetic::Says::new("done"));
        {
            let w = work.clone();
            i.answer_with(move |_, phase| match phase {
                crate::turn_types::Phase::Work { .. } => w.clone() as Rt,
                _ => std::sync::Arc::new(crate::hermetic::Says::new("")) as Rt,
            });
        }
        crate::work::as_if_its_wake_started_it(&i.home);
        crate::work::work_turn(
            &crate::work::Work {
                handed_on: false,
                home: i.home.clone(),
                accounts: i.accounts.clone(),
                st: std::sync::Arc::new(i.st.clone()),
                key: j1.key(),
                requester: None,
                unattended: false,
            },
            &id,
        )
        .await
        .expect("the work turn");
        let asks = work.asks();
        assert!(!asks.is_empty(), "the work turn was asked");
        let said = std::iter::once(asks[0].system.as_str())
            .chain(std::iter::once(asks[0].message.as_str()))
            .chain(asks[0].history.iter().map(|e| e.text.as_str()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(said.contains("You are doing this for Samuel"), "{said}");
    }

    /// **A call names its caller as the agent's book does.**
    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_names_its_caller_as_the_agents_book_does() {
        let i = Install::new("names-call", &[("sam", &["s1"])]).await;
        i.renames("sam", "Samuel", "s1").await;
        let (s1, ctx) = i.agent("s1");
        let conv = crate::rooms::seat_of(&i.st.registry, &s1.key()).unwrap();
        let timeline = vilago_core::Timeline::open(&i.home, &conv).unwrap();
        let key = crate::rooms::own_key(i.person("sam")).await.unwrap();
        let prepared = crate::calls::prepare_call(
            &i.home,
            &i.st,
            &s1,
            &ctx,
            &conv,
            "Sam",
            &timeline,
            None,
            &address("sam"),
            Some(key.as_str()),
            crate::calls::Opening::Answer,
        )
        .await;
        assert_eq!(prepared.caller_name, "Samuel");
    }

    /// **A renamed agent tells its person, once** (#2222): one plain line in
    /// its own one-to-one with them, and in no other; sent, it is cleared and
    /// saved, so a second start says nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_renamed_agent_tells_its_person_once_in_its_own_chat() {
        let mut i = Install::new("names-told", &[("yuki", &["j1", "j2"]), ("sam", &["s1"])]).await;
        // An install from before the list: no name stored anywhere.
        for inst in i.st.registry.instances.iter_mut() {
            inst.name = None;
        }
        // Only j1 and j2 are renamed; Sam's s1 was named by Sam.
        assert!(i
            .st
            .registry
            .rename(&vilago_core::AgentId("s1".into()), Some("Scout".into())));
        assert_eq!(i.st.registry.rename_defaults(1).len(), 2);
        let home = i.home.clone();
        {
            let (agents, st) = i.agents_and_state();
            tell_of_the_renames(&home, agents, st).await;
            tell_of_the_renames(&home, agents, st).await;
        }
        i.deliver().await;
        let j2 = i.one_to_one("yuki", "j2").await;
        let j1 = i.one_to_one("yuki", "j1").await;
        let s1 = i.one_to_one("sam", "s1").await;
        assert_eq!(
            i.texts("yuki", j2).await,
            ["I'm Nisse now, not Du. Write to me as Nisse or j2."]
        );
        assert_eq!(
            i.texts("yuki", j1).await,
            ["I'm Ariel now, not Unu. Write to me as Ariel or j1."]
        );
        assert!(i.texts("sam", s1).await.is_empty(), "named by its person");
        assert!(i.st.registry.notices_due().is_empty());
        assert!(
            i.st.registry
                .instances
                .iter()
                .all(|i| i.former_name.is_none()),
            "and the old names are forgotten with them"
        );
        let saved = crate::state::load_state(&home).unwrap();
        assert!(saved.registry.notices_due().is_empty(), "and saved");
        assert_eq!(
            saved.registry.shown(&vilago_core::AgentId("j2".into())),
            "Nisse - j2"
        );
    }
}
