//! **The hermetic tier** (#11): real dc-core accounts, no network, and a
//! scripted model.
//!
//! Every account is made offline and holds every other account's card, so
//! dc-core will send between them ("e2e encryption unavailable" otherwise --
//! MEASURED in #281's rig). A message sent on one account sits in that
//! account's `smtp` table; [`Install::deliver`] reads it out and hands it to
//! `receive_imf` on each account it is addressed to, which is what dc-core's
//! own tests do behind `TestContext`. [`Install::walk`] then runs
//! `on_message` for each copy an agent received, exactly as the event loop
//! would, and every turn is answered by the runtime [`Install::answer_with`]
//! registers for this home -- see `scripted`.
//!
//! What it cannot show is the transport: copies arriving minutes apart, a
//! server dropping one. That is the live tier's (#1).

use crate::accounts::AccountMap;
use crate::renewal::on_message;
use crate::serve::Observed;
use crate::state::save_state;
use crate::state::State;
use crate::turn::scripted;
use crate::turn_types::Phase;
use anyhow::Result;
use deltachat::accounts::Accounts;
use deltachat::chat;
use deltachat::chat::ChatId;
use deltachat::contact::ContactId;
use deltachat::context::Context;
use deltachat::message::Message;
use deltachat::message::MsgId;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use vilago_core::test_support::Caught;
use vilago_core::test_support::SmtpSink;
use vilago_core::InstanceKey;

/// How long [`until`] waits between looks, in all: it guards a hang, not a
/// speed, so a correct build reaches what it waits for long before.
const UNTIL: std::time::Duration = std::time::Duration::from_secs(60);

/// **Wait, looking every `every`, until `ready` gives a value** (#987) --
/// `Err` says what it sees meanwhile -- or fail once it has waited
/// [`UNTIL`] between looks, saying what was waited for and what was last
/// seen.
///
/// **The waiting is counted, not the looks** (#987 review): a look that
/// delivers can be slow under load, and is guarded on its own (`sent_by`), so
/// a wall-clock deadline would fail a correct build by how slow its looks
/// were. Generous where the fixed loops it replaces gave up after a few
/// seconds of waiting, some of them silently.
pub(crate) async fn until<T, F, Fut>(what: &str, every: std::time::Duration, ready: F) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::result::Result<T, String>>,
{
    until_within(what, every, UNTIL, ready).await
}

/// [`until`], by `within` rather than [`UNTIL`].
pub(crate) async fn until_within<T, F, Fut>(
    what: &str,
    every: std::time::Duration,
    within: std::time::Duration,
    mut ready: F,
) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::result::Result<T, String>>,
{
    let mut waited = std::time::Duration::ZERO;
    loop {
        match ready().await {
            Ok(t) => return t,
            Err(last) if waited >= within => panic!(
                "{what}, not within {} s of waiting; last: {last}",
                within.as_secs_f64()
            ),
            Err(_) => {}
        }
        tokio::time::sleep(every).await;
        waited += every;
    }
}

/// **Waiting on a condition, by a deadline** (#987).
#[cfg(test)]
mod waiting_until {
    use super::*;

    /// **It waits until the condition holds, and gives what it found.**
    #[tokio::test]
    async fn until_waits_for_the_condition() {
        let mut n = 0;
        let got = until_within(
            "the third look",
            std::time::Duration::from_millis(1),
            std::time::Duration::from_secs(60),
            || {
                n += 1;
                let now = n;
                async move {
                    if now >= 3 {
                        Ok(now)
                    } else {
                        Err(format!("look {now}"))
                    }
                }
            },
        )
        .await;
        assert_eq!(got, 3);
    }

    /// **Slow looks are not held against it** (#987 review): what is
    /// limited is the waiting between looks. A look that delivers can be slow
    /// under load -- and guards itself, as `sent_by` does -- and five of them
    /// over 400 ms must not fail a 150 ms wait the way a deadline on the
    /// whole would.
    #[tokio::test]
    async fn until_does_not_count_slow_looks_against_it() {
        let mut n = 0;
        let got = until_within(
            "the fifth slow look",
            std::time::Duration::from_millis(10),
            std::time::Duration::from_millis(150),
            || {
                n += 1;
                let now = n;
                async move {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    if now >= 5 {
                        Ok(now)
                    } else {
                        Err(format!("look {now}"))
                    }
                }
            },
        )
        .await;
        assert_eq!(got, 5);
    }

    /// **A condition that never holds fails by the deadline, saying what
    /// was waited for and what was last seen**: not a count of looks, which
    /// is only a time in disguise.
    #[tokio::test]
    #[should_panic(expected = "Yuki's reply, not within 0.2 s of waiting; last: nothing yet")]
    async fn until_fails_by_its_deadline_saying_what_and_the_last_seen() {
        until_within(
            "Yuki's reply",
            std::time::Duration::from_millis(10),
            std::time::Duration::from_millis(200),
            || async { Err::<(), _>("nothing yet".to_string()) },
        )
        .await;
    }
}

/// One home: its people, their agents, and the accounts behind both.
pub(crate) struct Install {
    pub(crate) home: PathBuf,
    /// Every agent's account, in ONE manager, so the ids the registry and the
    /// `AccountMap` key on are distinct.
    agents: Accounts,
    /// Each person's account, in a manager of its own.
    people: Vec<(String, Accounts, Context)>,
    pub(crate) accounts: AccountMap,
    pub(crate) st: State,
    _scripted: Option<scripted::Registered>,
    /// **Each person's Delta Chat secret key**, made here and given to their
    /// account before it makes one of its own (`preconfigure_keypair`), so a
    /// test that signs as them, or pastes their key, has it. dc-core 2.72
    /// no longer exports a self key (`ImexMode::ExportSelfKeys` is gone).
    keys: HashMap<String, pgp::composed::SignedSecretKey>,
    /// Each account's relay, by its database file (see `attach_relay`).
    relays: HashMap<PathBuf, SmtpSink>,
    /// **Each person's addresses since a move** ([`Install::moves`]), as
    /// `(person, address)`: mail to one is theirs as much as mail to the
    /// address they started with.
    moved: std::sync::Mutex<Vec<(String, String)>>,
    /// **The loop's own queues, lanes and calls in flight** (#1696), which
    /// a walk is queued on as the loop queues it.
    queues: crate::walk::Queues,
    lanes: crate::cli::Lanes,
    live_calls: crate::calls::LiveCalls,
    /// **Its turns broke no rule**, said as it ends (j2's review of #2271):
    /// a turn's panic is caught by `recording_a_panic`, so a test that never
    /// waits for its work would pass with two turns on one session.
    _rules: crate::work::slots::RulesKept,
}

/// **A walk the loop spawned, waited for**, and ended if the wait is: a test
/// that drops [`Install::walk`] part-way drops the turn, as it did when the
/// walk was the turn itself.
struct Walking(tokio::task::JoinHandle<()>);

impl Walking {
    async fn finished(mut self) {
        (&mut self.0).await.expect("the walk");
    }
}

impl Drop for Walking {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// **`ctx` sends through a relay of its own, for real** (dc-core v2.61). The
/// outgoing queue now holds a message before it is encrypted and signed, and
/// only dc-core's sending renders it, in code nothing outside dc-core can call
/// -- so the queue is no longer the wire. The account's transport is pointed
/// at a `SmtpSink` on 127.0.0.1 and its I/O started; `deliver` hands on what
/// each relay kept. One relay per account, because two accounts can carry one
/// address (`add_other_key_for`). Fetching reaches a mailbox that never
/// answers (`SmtpSink::imap_port`): with none, a stop can hang the runtime.
async fn attach_relay(relays: &mut HashMap<PathBuf, SmtpSink>, ctx: &Context) {
    let sink = SmtpSink::start();
    let server = |port: u16| {
        format!(
            r#"[{{"connection":{{"host":"127.0.0.1","port":{port},"security":"Plain"}},"user":"sink"}}]"#
        )
    };
    ctx.sql()
        .execute(
            "UPDATE transports SET configured_param = json_set(configured_param, \
               '$.smtp', json(?), '$.imap', json(?))",
            (server(sink.port()), server(sink.imap_port())),
        )
        .await
        .expect("the relay in the transport");
    ctx.start_io().await;
    relays.insert(ctx.get_dbfile().to_path_buf(), sink);
}

/// A message that reached an account.
#[derive(Clone, Debug)]
pub(crate) struct Arrived {
    /// The agent account it reached, or `None` for a person's.
    pub(crate) account: Option<u32>,
    pub(crate) chat_id: ChatId,
    pub(crate) msg_id: MsgId,
}

/// Whether `mime` is a post-message: dc-core marks one in its outer headers,
/// where a relay's prefetch reads it (`imap.rs`).
fn is_post_message(mime: &str) -> bool {
    mime.lines()
        .take_while(|l| !l.trim_end_matches('\r').is_empty())
        .any(|l| l.to_ascii_lowercase().starts_with("chat-is-post-message:"))
}

/// **Until the clock is past the newest message on `ctx`'s copy of `chat`**,
/// so what `ctx` does there next carries a later second than all of it.
async fn past_newest(ctx: &Context, chat: ChatId) {
    let newest = ctx
        .sql()
        .query_get_value::<i64>(
            "SELECT COALESCE(MAX(timestamp), 0) FROM msgs WHERE chat_id=?",
            (chat,),
        )
        .await
        .expect("the chat's messages")
        .unwrap_or(0);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while vilago_core::now() as i64 <= newest {
        assert!(
            std::time::Instant::now() < deadline,
            "the clock never passed {newest}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

pub(crate) fn address(name: &str) -> String {
    format!("{name}@example.org")
}

/// **A key made here and given to `ctx`'s account** before it makes one of its
/// own (`preconfigure_keypair`), so a test has the secret half: dc-core 2.72
/// no longer exports a self key (`ImexMode::ExportSelfKeys` is gone). The
/// account needs its address first.
async fn give_key(ctx: &Context, addr: &str) -> pgp::composed::SignedSecretKey {
    let secret = deltachat::internals_for_benches::create_dummy_keypair(addr).expect("a key");
    deltachat::key::preconfigure_keypair(
        ctx,
        &secret
            .to_armored_string(Default::default())
            .expect("the key, armored"),
    )
    .await
    .expect("the key given to the account");
    secret
}

/// `a` and `b` each import the other's card.
async fn introduce(a: &Context, b: &Context) {
    let b_card = deltachat::contact::make_vcard(b, &[ContactId::SELF])
        .await
        .expect("b's card");
    deltachat::contact::import_vcard(a, &b_card)
        .await
        .expect("a imports b");
    let a_card = deltachat::contact::make_vcard(a, &[ContactId::SELF])
        .await
        .expect("a's card");
    deltachat::contact::import_vcard(b, &a_card)
        .await
        .expect("b imports a");
}

impl Install {
    /// A home with these people and, for each, these agents:
    /// `&[("yuki", &["j1"])]`. Addresses are `<name>@example.org`.
    pub(crate) async fn new(tag: &str, who: &[(&str, &[&str])]) -> Install {
        let home = vilago_core::test_support::scratch(&format!("hermetic-{tag}"));
        let mut agents = Accounts::new(home.join("agents"), true)
            .await
            .expect("the agents' accounts");
        let mut st = State::default();
        let mut people = Vec::new();
        let mut keys = HashMap::new();
        let mut accounts = AccountMap::new();
        for (person, theirs) in who {
            let mut m = Accounts::new(home.join("people").join(person), true)
                .await
                .expect("a person's accounts");
            let id = m.add_account().await.expect("a person's account");
            let ctx = m.get_account(id).expect("its context");
            crate::dc::give_test_address(&ctx, &address(person))
                .await
                .expect("an address");
            // Their key, made here rather than by the account on first use.
            keys.insert(person.to_string(), give_key(&ctx, &address(person)).await);
            let display: String = person[..1].to_uppercase() + &person[1..];
            let human = st.registry.add_human(person, &display, &address(person));
            // Their key, as pairing records it (#655).
            let key = crate::rooms::own_key(&ctx).await.expect("a person's key");
            assert!(st.registry.note_key(&human, &key, &address(person)));
            for agent in *theirs {
                let id = agents.add_account().await.expect("an agent's account");
                let a = agents.get_account(id).expect("its context");
                crate::dc::give_test_address(&a, &address(agent))
                    .await
                    .expect("an address");
                crate::onboarding::add_agent(
                    &mut st.registry,
                    &human,
                    agent,
                    id,
                    &a,
                    vilago_core::AgentKind::Agent,
                )
                .await
                .expect("an agent with its key");
                // **Fixtures keep the number word** (#2222): `add_agent`
                // stores a list name now, and a test of something else is
                // about that, not about what its agents are called. The
                // names are tested where agents are made (`onboarding`,
                // `names`, `boot`).
                st.registry
                    .rename(&vilago_core::AgentId(agent.to_string()), None);
                accounts.insert(id, a);
            }
            people.push((person.to_string(), m, ctx));
        }
        let all: Vec<Context> = accounts
            .values()
            .cloned()
            .chain(people.iter().map(|(_, _, c)| c.clone()))
            .collect();
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                introduce(a, b).await;
            }
        }
        let mut relays = HashMap::new();
        for ctx in &all {
            attach_relay(&mut relays, ctx).await;
        }
        // Some paths read the registry from disk rather than from `st`.
        save_state(&home, &st).expect("state.json");
        Install {
            _rules: crate::work::slots::RulesKept(home.clone()),
            home,
            agents,
            people,
            accounts,
            st,
            _scripted: None,
            keys,
            relays,
            moved: Default::default(),
            queues: Default::default(),
            lanes: Default::default(),
            live_calls: Default::default(),
        }
    }

    /// Somebody with an account who is in nobody's registry, introduced to
    /// every account here.
    pub(crate) async fn add_stranger(&mut self, name: &str) {
        let mut m = Accounts::new(self.home.join("people").join(name), true)
            .await
            .expect("a stranger's accounts");
        let id = m.add_account().await.expect("a stranger's account");
        let ctx = m.get_account(id).expect("its context");
        crate::dc::give_test_address(&ctx, &address(name))
            .await
            .expect("an address");
        self.keys
            .insert(name.to_string(), give_key(&ctx, &address(name)).await);
        for other in self.every_account() {
            introduce(&ctx, &other.2).await;
        }
        attach_relay(&mut self.relays, &ctx).await;
        self.people.push((name.to_string(), m, ctx));
    }

    /// **Another key writing from `of`'s address** (#655): an account of its
    /// own, configured with `of`'s address, so it holds a different key, and
    /// introduced to every account here. Each then has two key-contacts
    /// carrying that address. Reached as `person("<of>-other")`.
    pub(crate) async fn add_other_key_for(&mut self, of: &str) {
        let name = format!("{of}-other");
        let mut m = Accounts::new(self.home.join("people").join(&name), true)
            .await
            .expect("the other key's accounts");
        let id = m.add_account().await.expect("the other key's account");
        let ctx = m.get_account(id).expect("its context");
        crate::dc::give_test_address(&ctx, &address(of))
            .await
            .expect("their address");
        self.keys
            .insert(name.clone(), give_key(&ctx, &address(of)).await);
        for other in self.every_account() {
            if other.1 != address(of) {
                introduce(&ctx, &other.2).await;
            }
        }
        attach_relay(&mut self.relays, &ctx).await;
        self.people.push((name, m, ctx));
    }

    /// The agents' `Accounts`, for the harness paths that take the manager.
    pub(crate) fn agents_manager(&self) -> &Accounts {
        &self.agents
    }

    /// The agents' `Accounts` and the state, for a harness path that adds or
    /// removes an account as it runs (#686).
    pub(crate) fn agents_and_state(&mut self) -> (&mut Accounts, &mut State) {
        (&mut self.agents, &mut self.st)
    }

    /// Answer every turn in this home with the runtime `choose` returns.
    pub(crate) fn answer_with(
        &mut self,
        choose: impl Fn(&InstanceKey, &Phase) -> Arc<dyn vilago_core::Runtime + Send + Sync>
            + Send
            + Sync
            + 'static,
    ) {
        self._scripted = Some(scripted::register(&self.home, Arc::new(choose)));
    }

    /// **`name`'s Delta Chat secret key**, the one their account holds.
    pub(crate) fn device_key(&self, name: &str) -> pgp::composed::SignedSecretKey {
        self.keys
            .get(name)
            .unwrap_or_else(|| panic!("no key made for {name}"))
            .clone()
    }

    /// Let dc-core stop its relay timers before a test drops the runtime.
    pub(crate) async fn stop_io(&self) {
        for ctx in self.accounts.values() {
            ctx.stop_io().await;
        }
        for (_, _, ctx) in &self.people {
            ctx.stop_io().await;
        }
    }

    pub(crate) fn person(&self, name: &str) -> &Context {
        &self
            .people
            .iter()
            .find(|(n, _, _)| n == name)
            .unwrap_or_else(|| panic!("no person {name}"))
            .2
    }

    /// **`person` renames themselves to `name` in Delta Chat, and `agent`'s
    /// address book learns it** (#983), from their card, as it would from
    /// their next message.
    pub(crate) async fn renames(&self, person: &str, name: &str, agent: &str) {
        let p = self.person(person);
        p.set_config(crate::dc::Config::Displayname, Some(name))
            .await
            .expect("a new name");
        let card = crate::dc::own_card(p).await.expect("their card");
        crate::dc::import_card(&self.agent(agent).1, &card)
            .await
            .expect("imported");
    }

    pub(crate) fn agent(&self, name: &str) -> (vilago_core::Instance, Context) {
        let inst = self
            .st
            .registry
            .instances
            .iter()
            .find(|i| i.agent.0 == name)
            .unwrap_or_else(|| panic!("no agent {name}"))
            .clone();
        let ctx = self.accounts[&inst.account].clone();
        (inst, ctx)
    }

    /// **The tool context a turn of `agent` is given** (#683): in `conv`, for
    /// `requester`, on the install's `config.toml` as `cfg` when one is
    /// given, and nothing else set. The tool tests of agentcard, asks, groups
    /// and keycard each built this from `tool_wiring` for themselves.
    pub(crate) fn tool_ctx(
        &self,
        agent: &str,
        requester: vilago_tools::Requester,
        conv: &vilago_core::ConvId,
        cfg: Option<&crate::config::Config>,
    ) -> vilago_tools::ToolCtx {
        let (inst, _) = self.agent(agent);
        let activity = Arc::new(std::sync::Mutex::new(vilago_core::activity::State::armed(
            std::time::Instant::now(),
            1,
        )));
        let (make, _) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
            routed: false,
            follows: &[],
            home: &self.home,
            cfg,
            key: &inst.key(),
            conv,
            conv_name: "their one-to-one",
            turn: &vilago_core::TurnId::generated("test"),
            requester: &requester,
            unattended: false,
            audience: &None,
            asked_by: None,
            humans: &self.st.registry,
            member_of: &std::collections::BTreeSet::new(),
            seat_rows: None,
            check_openpgp: None,
            envoys_kept_out: &Default::default(),
            others: &[],
            here: None,
            task: None,
            seated: false,
            soul: &vilago_core::soul::Soul::Default,
            activity,
        });
        make()
    }

    /// **`person`'s Delta Chat moves to `name`'s address, keeping its key**,
    /// as a client does when its relay changes; the new address is returned.
    ///
    /// **Added, then the old relay removed** (dc-core v2.61+). A contact takes
    /// the new address only from the relay list the sender's key carries, and
    /// dc-core re-signs the key with a new list only when transports change
    /// through its own path -- the cache it drops is private. So: a transport
    /// for the new address, on this account's relay and newer than the old one
    /// (what dc-core's own test `add_transport` does), then the old one removed
    /// with the public `delete_transport`, which makes the new one primary,
    /// re-signs the key and restarts I/O. The new transport takes the old one's
    /// mailbox too, or the next stop could hang (see `attach_relay`). Copying
    /// the row and setting the address, as before v2.61, left the key's list
    /// unchanged and the move unseen. MEASURED: five moved-address tests failed
    /// that way.
    pub(crate) async fn moves(&self, person: &str, name: &str) -> String {
        let ctx = self.person(person);
        let old = ctx.get_primary_self_addr().await.expect("an address");
        let new = address(name);
        deltachat::transport::add_pseudo_transport(ctx, &new)
            .await
            .expect("a transport for the new address");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("the clock")
            .as_secs() as i64;
        ctx.sql()
            .execute(
                "UPDATE transports SET \
                   configured_param = json_set(configured_param, \
                     '$.smtp', json((SELECT json_extract(configured_param, '$.smtp') \
                                     FROM transports WHERE addr=?)), \
                     '$.imap', json((SELECT json_extract(configured_param, '$.imap') \
                                     FROM transports WHERE addr=?))), \
                   add_timestamp = MAX(?, (SELECT add_timestamp FROM transports WHERE addr=?) + 1) \
                 WHERE addr=?",
                (&old, &old, now, &old, &new),
            )
            .await
            .expect("the new transport is on the relay");
        ctx.delete_transport(&old)
            .await
            .expect("the old relay removed");
        assert_eq!(
            ctx.get_primary_self_addr().await.expect("an address"),
            new,
            "the new address is primary"
        );
        self.moved
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((person.to_string(), new.clone()));
        new
    }

    /// `person`'s one-to-one with `agent`, on the person's account.
    pub(crate) async fn one_to_one(&self, person: &str, agent: &str) -> ChatId {
        let ctx = self.person(person);
        let contact = deltachat::contact::Contact::lookup_id_by_addr(
            ctx,
            &address(agent),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .expect("a lookup")
        .expect("the agent is a contact");
        ChatId::create_for_contact(ctx, contact)
            .await
            .expect("the 1:1")
    }

    /// A group `person` makes, with `members` (people and agents) added.
    pub(crate) async fn group(&self, person: &str, name: &str, members: &[&str]) -> ChatId {
        let ctx = self.person(person);
        let chat = chat::create_group(ctx, name).await.expect("a group");
        for m in members {
            let id = deltachat::contact::Contact::lookup_id_by_addr(
                ctx,
                &address(m),
                deltachat::contact::Origin::Unknown,
            )
            .await
            .expect("a lookup")
            .unwrap_or_else(|| panic!("{m} is not a contact"));
            chat::add_contact_to_chat(ctx, chat, id)
                .await
                .expect("added");
        }
        chat
    }

    /// **`person` adds `member` to the group `chat`, once the clock is past
    /// its newest message** (#1644 part 1), as [`Self::leaves`] waits: dc-core
    /// keeps a group's members by the second.
    pub(crate) async fn adds(&self, person: &str, chat: ChatId, member: &str) {
        let ctx = self.person(person);
        past_newest(ctx, chat).await;
        let id = deltachat::contact::Contact::lookup_id_by_addr(
            ctx,
            &address(member),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .expect("a lookup")
        .unwrap_or_else(|| panic!("{member} is not a contact"));
        chat::add_contact_to_chat(ctx, chat, id)
            .await
            .expect("added");
    }

    /// **`person` leaves `chat`, once the clock is past their newest message
    /// there** (#1165). dc-core keeps a group's members by the second, and the
    /// others apply a leave only when it is later than when they first saw
    /// that person there: the first message they had from them. A leave in
    /// that same second is dropped, and the person stays a member on every
    /// other copy -- which no person can do, but a test can. MEASURED: 2 runs
    /// in 125, the group made at …937, Yuki's first message and his leave both
    /// at …938, and lj3 kept him.
    pub(crate) async fn leaves(&self, person: &str, chat: ChatId) {
        let ctx = self.person(person);
        past_newest(ctx, chat).await;
        chat::remove_contact_from_chat(ctx, chat, ContactId::SELF)
            .await
            .expect("left");
    }

    /// **`person` renames the group `chat` to `name`, once the clock is past
    /// their newest message there** (#1219). dc-core keeps a group's name by the
    /// second as well: a copy takes a rename only when it is later than the
    /// name it has, and in the same second only a name that sorts first, so
    /// "Trip" stays over "Trip 2027". MEASURED: with the dependencies built
    /// optimised, `its_name_follows_its_group` made Trip and renamed it in
    /// one second, and e1 kept "Trip", in 2 runs of 2.
    pub(crate) async fn renames_group(&self, person: &str, chat: ChatId, name: &str) {
        let ctx = self.person(person);
        past_newest(ctx, chat).await;
        chat::set_chat_name(ctx, chat, name).await.expect("renamed");
    }

    /// `person` sends a file of `bytes` named `name`, as `reviews.rs` sends
    /// one: a message with the file set by `set_file_and_deduplicate` (#832).
    pub(crate) async fn sends_file(
        &self,
        person: &str,
        chat: ChatId,
        viewtype: crate::dc::Viewtype,
        name: &str,
        bytes: &[u8],
    ) {
        let ctx = self.person(person);
        let src = self.home.join(format!("outgoing-{}", name.len()));
        std::fs::write(&src, bytes).expect("a file to send");
        let mut m = Message::new(viewtype);
        m.set_file_and_deduplicate(ctx, &src, Some(name))
            .expect("the file set");
        chat::send_msg(ctx, chat, &mut m).await.expect("sent");
    }

    /// **`person` takes `member` out of the group `chat`, once the clock is
    /// past their newest message there**, as [`Self::leaves`] waits.
    pub(crate) async fn removes(&self, person: &str, chat: ChatId, member: &str) {
        let ctx = self.person(person);
        past_newest(ctx, chat).await;
        let id = deltachat::contact::Contact::lookup_id_by_addr(
            ctx,
            &address(member),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .expect("a lookup")
        .unwrap_or_else(|| panic!("{member} is not a contact"));
        chat::remove_contact_from_chat(ctx, chat, id)
            .await
            .expect("removed");
    }

    /// **One copy through `on_message` with a voice note's words heard**
    /// (`spoken`), no walk: what the claiming account does with a note it has
    /// transcribed, which is to echo it into the group.
    pub(crate) async fn on_message_aloud(&self, a: &Arrived, words: &str) {
        let account = a.account.expect("an agent account");
        let inst = self
            .st
            .registry
            .instances
            .iter()
            .find(|i| i.account == account)
            .expect("an agent account")
            .clone();
        on_message(Observed {
            home: self.home.clone(),
            accounts: self.accounts.clone(),
            agent: self.accounts[&account].clone(),
            inst,
            st: Arc::new(self.st.clone()),
            chat_id: a.chat_id,
            msg_id: a.msg_id,
            spoken: Some(words.to_string()),
            drive: false,
            person_earlier: false,
            resume: None,
        })
        .await
        .expect("on_message");
    }

    pub(crate) async fn says(&self, person: &str, chat: ChatId, text: &str) {
        chat::send_text_msg(self.person(person), chat, text.to_string())
            .await
            .expect("sent");
    }

    fn every_account(&self) -> Vec<(Option<u32>, String, Context)> {
        let mut all: Vec<(Option<u32>, String, Context)> = self
            .st
            .registry
            .instances
            .iter()
            .map(|i| {
                (
                    Some(i.account),
                    i.address.clone(),
                    self.accounts[&i.account].clone(),
                )
            })
            .collect();
        for (n, _, c) in &self.people {
            all.push((None, address(n), c.clone()));
        }
        all
    }

    /// **Every address an account can be reached at**: [`Install::every_account`]'s,
    /// then each person's addresses since a move. A relay delivers to whichever
    /// one dc-core picks -- the relays signed into the person's key, which after
    /// a move may still be the old address or already the new one.
    fn every_address(&self) -> Vec<(Option<u32>, String, Context)> {
        let mut all = self.every_account();
        for (person, addr) in self.moved.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            if let Some((_, _, c)) = self.people.iter().find(|(n, _, _)| n == person) {
                all.push((None, addr.clone(), c.clone()));
            }
        }
        all
    }

    /// **Move everything queued on every account to every account it is
    /// addressed to**, as the network would, and say what arrived where. One
    /// pass: what the receiving accounts send in reply stays queued for the
    /// next call.
    pub(crate) async fn deliver(&self) -> Vec<Arrived> {
        self.deliver_where(|_| true).await
    }

    /// **As `deliver`, holding back every post-message** (#832): the file
    /// dc-core sends after the words of a message whose file is over 140,000
    /// bytes. It stays in its sender's queue for the next `deliver`, which is
    /// the file landing late.
    pub(crate) async fn deliver_all_but_files(&self) -> Vec<Arrived> {
        self.deliver_where(|mime| !is_post_message(mime)).await
    }

    async fn deliver_where(&self, send: impl Fn(&str) -> bool) -> Vec<Arrived> {
        let mut arrived = Vec::new();
        for (_, from_addr, from) in &self.every_account() {
            let mail = self
                .sent_by(from)
                .await
                .take_where(|c| send(&String::from_utf8_lossy(&c.data)));
            arrived.extend(self.hand_on(from_addr, from, mail).await);
        }
        arrived
    }

    /// **Hand `mail`, which `from` sent, to every account it is addressed
    /// to**, as the network would, and say what arrived where.
    async fn hand_on(&self, from_addr: &str, from: &Context, mail: Vec<Caught>) -> Vec<Arrived> {
        let all = self.every_address();
        let mut arrived = Vec::new();
        for c in mail {
            for to in &c.to {
                if to.eq_ignore_ascii_case(from_addr) {
                    continue;
                }
                let Some((account, _, ctx)) =
                    all.iter().find(|(_, a, _)| a.eq_ignore_ascii_case(to))
                else {
                    continue;
                };
                // **Never back to the account that sent it**, by any of
                // its addresses: that copy is dc-core's to its own devices.
                if ctx.get_dbfile() == from.get_dbfile() {
                    continue;
                }
                if let Some(r) = deltachat::receive_imf::receive_imf(ctx, &c.data, false)
                    .await
                    .expect("received")
                {
                    // **Only what dc-core announces** (`IncomingMsg` is
                    // never raised for the trash chat, `receive_imf.rs`):
                    // a read receipt, now really sent, is received into
                    // the trash and the housekeeping running I/O does
                    // deletes it, so no walk could load it.
                    if r.chat_id.is_trash() {
                        continue;
                    }
                    // **The event loop's own step** (#1696) on the
                    // `ChatModified` a new chat raises: accept it if the
                    // agent's own person is in it (#360's one-chat check).
                    if let Some(acc) = account {
                        let inst = self
                            .st
                            .registry
                            .instances
                            .iter()
                            .find(|i| i.account == *acc)
                            .expect("an agent account");
                        crate::dispatch::recheck_the_chats(
                            ctx,
                            inst,
                            &self.st.registry,
                            &crate::dc::EventType::ChatModified(r.chat_id),
                        )
                        .await;
                    }
                    for msg_id in r.msg_ids {
                        arrived.push(Arrived {
                            account: *account,
                            chat_id: r.chat_id,
                            msg_id,
                        });
                    }
                }
            }
        }
        arrived
    }

    /// **`from`'s relay, once everything `from` queued has been sent to it**
    /// -- rendered, encrypted and sent by dc-core itself (see `attach_relay`).
    ///
    /// **Waited for as long as dc-core keeps sending** (#987). Under load it
    /// renders and encrypts each row on the test's own runtime, in a build
    /// that does not optimise them, and a busy gate took longer than the 10 s
    /// this once allowed for two or three rows. Watched by the queue's head:
    /// dc-core sends in id order, so each send moves it on, and rows queued
    /// behind it meanwhile hide nothing (#987 review). A head that has not
    /// moved for two minutes is a fault -- a send that failed retries after
    /// 30 s, then after up to 60 -- and is said with what is stuck.
    async fn sent_by(&self, from: &Context) -> &SmtpSink {
        let queued = || async {
            from.sql()
                .count("SELECT COUNT(*) FROM smtp2", ())
                .await
                .expect("the outgoing queue")
        };
        let mut stall = vilago_core::test_support::Stall::new(std::time::Duration::from_secs(120));
        loop {
            if queued().await == 0 {
                break;
            }
            let head = from
                .sql()
                .query_get_value::<i64>("SELECT COALESCE(MIN(id), 0) FROM smtp2", ())
                .await
                .expect("the outgoing queue")
                .unwrap_or(0);
            if !stall.waiting(head as u64) {
                // Looked at again: it may have drained since (#987 review).
                let queued = queued().await;
                if queued == 0 {
                    break;
                }
                let stuck = from
                    .sql()
                    .query_get_value::<String>(
                        "SELECT GROUP_CONCAT('row ' || id || ' (message ' || msg_id || ', ' \
                         || retries || ' retries)', '; ') FROM smtp2",
                        (),
                    )
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                panic!(
                    "dc-core stopped sending its queue to the relay: {queued} left, none \
                     sent for 120 s: {stuck}"
                );
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        &self.relays[from.get_dbfile()]
    }

    /// **How many messages `ctx` has sent to somebody other than itself**,
    /// delivered or not: what a send cost anybody. Everything it queued is
    /// sent first, so the count is settled.
    pub(crate) async fn sent_from(&self, ctx: &Context) -> usize {
        let me = ctx.get_primary_self_addr().await.expect("an address");
        self.sent_by(ctx).await.sent_beyond(&me)
    }

    /// **Hand each copy an agent received to the loop's own `on_event`**
    /// (#1696), as dc-core's `IncomingMsg`, one at a time, each walked on its
    /// room's lane before the next.
    pub(crate) async fn walk(&self, arrived: &[Arrived]) {
        for a in arrived {
            if let Some(walked) = self.arrive(a).await {
                Walking(walked).finished().await;
            }
        }
    }

    /// One copy to `dispatch::on_event`, as the loop hands it on: the walk
    /// it queued, if it queued one.
    async fn arrive(&self, a: &Arrived) -> Option<tokio::task::JoinHandle<()>> {
        let account = a.account?;
        let (mut accts, mut st) = (self.accounts.clone(), Arc::new(self.st.clone()));
        crate::dispatch::on_event(
            crate::dispatch::Cx {
                home: &self.home,
                accounts: &self.agents,
                accts: &mut accts,
                st: &mut st,
                queues: &self.queues,
                lanes: &self.lanes,
                live_calls: &self.live_calls,
                transport_log: false,
            },
            crate::dc::Event {
                id: account,
                typ: crate::dc::EventType::IncomingMsg {
                    chat_id: a.chat_id,
                    msg_id: a.msg_id,
                },
            },
        )
        .await
    }

    /// **As `walk`, for copies that arrived while the previous walk ran** --
    /// one burst, as the event loop hands it over: the newest message from
    /// each sender drives (`drivers`), the rest are only written down, and a
    /// copy after a person's knows a person spoke earlier in the burst.
    ///
    /// **The loop's own drain** (#1696): handed to `dispatch::on_event` while
    /// the room's lane is held, so one drain takes the burst whole and
    /// chooses who drives (`walk::read_burst`), as it does in the loop. This
    /// kept a copy of that by hand (#1534, B12), and then called `on_message`
    /// itself.
    pub(crate) async fn walk_burst(&self, arrived: &[Arrived]) {
        let Some((n, first)) = arrived.iter().find_map(|a| a.account.map(|n| (n, a))) else {
            return;
        };
        // **The room's lane held while the burst is queued**, as a walk
        // running there holds it: one drain takes it whole.
        let lane_key = match crate::dc::chat(&self.accounts[&n], first.chat_id).await {
            Ok(c) => crate::rooms::lane_key_for(&c.grpid, n, first.chat_id),
            Err(_) => crate::rooms::lane_key_for("", n, first.chat_id),
        };
        let held = self.lanes.lock(lane_key.clone()).await;
        let mut walks = Vec::new();
        for a in arrived {
            if let Some(w) = self.arrive(a).await {
                walks.push(Walking(w));
            }
        }
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while self
            .queues
            .lock()
            .unwrap()
            .get(&lane_key)
            .map_or(0, Vec::len)
            < walks.len()
        {
            assert!(std::time::Instant::now() < until, "the burst wasn't queued");
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        drop(held);
        for w in walks {
            w.finished().await;
        }
    }

    /// **One copy through `on_message` alone**, with no drain before it: what a
    /// turn makes of a message whose words nobody tried to hear, which the
    /// loop's drain always tries first (`media::words_of`). For a test of
    /// that branch of `on_message`'s; a walk goes through [`Install::walk`].
    pub(crate) async fn on_message_alone(&self, a: &Arrived) {
        self.observe(a, true, false).await;
    }

    /// One copy through `on_message`; whether its sender was a person.
    async fn observe(&self, a: &Arrived, drive: bool, person_earlier: bool) -> bool {
        let Some(account) = a.account else {
            return false;
        };
        let inst = self
            .st
            .registry
            .instances
            .iter()
            .find(|i| i.account == account)
            .expect("an agent account")
            .clone();
        // No skip of info messages here: the event loop has none, and a skip
        // here hid that a group-image notice reached the ring (#645).
        // `on_message` skips them itself now.
        on_message(Observed {
            home: self.home.clone(),
            accounts: self.accounts.clone(),
            agent: self.accounts[&account].clone(),
            inst,
            st: Arc::new(self.st.clone()),
            chat_id: a.chat_id,
            msg_id: a.msg_id,
            spoken: None,
            drive,
            person_earlier,
            resume: None,
        })
        .await
        .expect("on_message")
    }

    /// The texts in `chat` on `person`'s account, oldest first.
    pub(crate) async fn texts(&self, person: &str, chat: ChatId) -> Vec<String> {
        let ctx = self.person(person);
        let mut out = Vec::new();
        for item in chat::get_chat_msgs(ctx, chat).await.expect("the chat") {
            if let chat::ChatItem::Message { msg_id } = item {
                let m = Message::load_from_db(ctx, msg_id).await.expect("a message");
                if !m.is_info() {
                    out.push(m.get_text());
                }
            }
        }
        out
    }
}

/// A runtime that answers `reply` and records what each turn was given --
/// the phase, and the history and message it was sent -- and hands back the
/// exchange it added, as the routed adapter does.
pub(crate) struct Says {
    pub(crate) reply: String,
    pub(crate) asked: std::sync::Mutex<Vec<vilago_core::runtime::FakeAsk>>,
    /// Run at the moment of asking, in order, before the reply is returned.
    pub(crate) on_ask: Vec<Box<dyn Fn() + Send + Sync>>,
    /// Tool calls made through the turn's own surface before replying, as
    /// the routed adapter's loop makes them.
    pub(crate) calls: Vec<(String, serde_json::Value)>,
    /// **Says it made every call it was allowed** (#1646), as a routed turn
    /// that ran out does.
    pub(crate) spends_its_budget: bool,
    /// **And stopped this many calls short of it** (#1646): one that notes
    /// once in its reserve and answers is one short.
    pub(crate) short_by: u32,
    /// **Its calls guarded as the routed adapter guards them** (#1816): a
    /// tool refused three times running is withheld, and recorded so.
    pub(crate) guarded: bool,
}

impl Says {
    pub(crate) fn new(reply: &str) -> Self {
        Says {
            reply: reply.to_string(),
            asked: std::sync::Mutex::new(Vec::new()),
            on_ask: Vec::new(),
            calls: Vec::new(),
            spends_its_budget: false,
            short_by: 0,
            guarded: false,
        }
    }

    pub(crate) fn guarded(mut self) -> Self {
        self.guarded = true;
        self
    }

    pub(crate) fn spending_its_budget(mut self) -> Self {
        self.spends_its_budget = true;
        self
    }

    pub(crate) fn stopping_short_by(mut self, n: u32) -> Self {
        self.short_by = n;
        self
    }

    pub(crate) fn calling(mut self, name: &str, args: serde_json::Value) -> Self {
        self.calls.push((name.to_string(), args));
        self
    }

    pub(crate) fn on_ask(mut self, f: impl Fn() + Send + Sync + 'static) -> Self {
        self.on_ask.push(Box::new(f));
        self
    }

    pub(crate) fn asks(&self) -> Vec<vilago_core::runtime::FakeAsk> {
        self.asked.lock().unwrap().clone()
    }
}

impl vilago_core::Runtime for Says {
    fn name(&self) -> &str {
        "says"
    }
    fn continuity(&self) -> vilago_core::Continuity {
        vilago_core::Continuity::Harness
    }
    fn tool_reach(&self) -> vilago_core::ToolReach {
        vilago_core::ToolReach::Surface
    }
    fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
        for f in &self.on_ask {
            f();
        }
        let mut repeats = vilago_core::Repeats::default();
        let tool_results: Vec<String> = self
            .calls
            .iter()
            .take(ask.tool_budget as usize)
            .map(|(n, a)| {
                if !self.guarded {
                    return ask.tools.call(n, a).text;
                }
                // As `vilago-openai`'s loop does.
                if let Some(why) = repeats.withheld(n) {
                    return why;
                }
                let said = repeats.after(n, &a.to_string(), ask.tools.call(n, a));
                for w in repeats.newly_withheld() {
                    ask.tools.withheld(&w.tool, &w.describe());
                }
                said
            })
            .collect();
        self.asked
            .lock()
            .unwrap()
            .push(vilago_core::runtime::FakeAsk {
                system: ask.system.to_string(),
                message: ask.message.to_string(),
                history: ask.history.to_vec(),
                handle: ask.handle.map(str::to_string),
                tools_offered: ask.tools.list().iter().map(|t| t.name.clone()).collect(),
                images: ask.images.to_vec(),
                tool_budget: ask.tool_budget,
                work_turn: ask.work_turn,
                tool_results,
            });
        Ok(vilago_core::Answer {
            text: self.reply.clone(),
            added: vec![
                vilago_core::history::Entry::user(ask.message),
                vilago_core::history::Entry::assistant(&self.reply),
            ],
            handle: None,
            usage: None,
            tool_calls: if self.spends_its_budget {
                ask.tool_budget.saturating_sub(self.short_by)
            } else {
                0
            },
        })
    }
}

/// **The tier works end to end**: a person's message, delivered with no
/// network, is answered by their agent on a scripted runtime, and the reply
/// is delivered back to them.
#[cfg(test)]
mod a_room_with_no_network {
    use super::*;

    /// **A routed agent asking for a website login is told why it can't, at
    /// once** (Yuki, 2026-10-23: j1 on OpenRouter asked four times). Through a
    /// routed turn end to end: its browser is never one the harness starts.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_routed_agent_is_told_why_a_website_login_cant_be_used() {
        let mut i = Install::new("routed-site-login", &[("yuki", &["j1"])]).await;
        crate::sites::add(
            &i.home,
            &vilago_core::HumanId("yuki".into()),
            "yuki@example.com",
            "https://login.example.com/login",
            &["https://login.example.com".to_string()],
            &["https://login.example.com".to_string()],
            "pw",
            &[],
            1_000,
        )
        .unwrap();
        let answers = Arc::new(Says::new("tried").calling(
            "site_login",
            serde_json::json!({"site": "login.example.com"}),
        ));
        let a = answers.clone();
        i.answer_with(move |_, phase| match phase {
            Phase::Answer => a.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>,
            _ => Arc::new(Says::new("")),
        });
        let chat = i.one_to_one("yuki", "j1").await;
        i.says("yuki", chat, "get my grades").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let asks = answers.asks();
        let said = &asks[0].tool_results[0];
        assert!(
            said.contains("routed provider") && said.contains("Claude Code or Codex"),
            "{said}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_one_to_one_message_is_answered_and_the_answer_arrives() {
        let mut i = Install::new("answered", &[("yuki", &["j1"])]).await;
        let answers = Arc::new(Says::new("hello, Yuki"));
        let a = answers.clone();
        i.answer_with(move |_, phase| match phase {
            Phase::Answer => a.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>,
            _ => Arc::new(Says::new("")),
        });
        let chat = i.one_to_one("yuki", "j1").await;
        i.says("yuki", chat, "hello j1").await;
        let arrived = i.deliver().await;
        assert!(
            arrived.iter().any(|a| a.account.is_some()),
            "the message reached j1: {arrived:?}"
        );
        i.walk(&arrived).await;
        assert_eq!(answers.asks().len(), 1, "j1 was asked once");
        assert!(
            answers.asks()[0].message.contains("hello j1"),
            "with what Yuki said: {}",
            answers.asks()[0].message
        );
        i.deliver().await;
        let seen = i.texts("yuki", chat).await;
        assert!(
            seen.iter().any(|t| t.contains("hello, Yuki")),
            "the answer reached Yuki: {seen:?}"
        );
    }
}

/// **The walk, run for real** -- what `walk_the_room`'s source checks stood in
/// for until a turn could be answered offline (#348).
#[cfg(test)]
mod the_walk {
    use super::*;
    use crate::pass::EVERYONE_TOKEN;
    use crate::rooms::find_by_grpid;
    use std::sync::Mutex;
    use vilago_core::Actor;
    use vilago_core::ConvId;
    use vilago_core::EventKind;
    use vilago_core::Timeline;

    type Rt = Arc<dyn vilago_core::Runtime + Send + Sync>;

    /// Which (agent, phase) turns were asked, in order.
    type Log = Arc<Mutex<Vec<(String, &'static str)>>>;

    fn logged(log: &Log, agent: &str, phase: &Phase, rt: Says) -> Arc<Says> {
        let (log, agent, name) = (log.clone(), agent.to_string(), phase.name());
        Arc::new(rt.on_ask(move || log.lock().unwrap().push((agent.clone(), name))))
    }

    /// **One rows step per message, after the reply is sent, and the work
    /// after it** (#278), with an agent that passed not counted as having
    /// answered.
    ///
    /// j1 takes the message and then passes; j2 answers. j2's rows turn is
    /// asked once, finds its reply already sent -- the person does not wait
    /// for the rows -- and assigns a row, and the work turn that follows is
    /// j2's. A pass counted as an answer would raise the rows as j1.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_rows_follow_the_reply_once_and_the_work_follows_the_rows() {
        let mut i = Install::new("rows-once", &[("yuki", &["j1", "j2"])]).await;
        let group = i.group("yuki", "crew", &["j1", "j2"]).await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let replied_before_rows = Arc::new(Mutex::new(None::<bool>));
        let rows_turn: Arc<Mutex<Option<Arc<Says>>>> = Arc::new(Mutex::new(None));
        let (_, j2) = i.agent("j2");
        {
            let (log, seen, rows_turn) =
                (log.clone(), replied_before_rows.clone(), rows_turn.clone());
            i.answer_with(move |key, phase| -> Rt {
                let agent = key.agent.0.as_str();
                match (phase, agent) {
                    (Phase::Answer, "j1") => logged(&log, agent, phase, Says::new("PASS")),
                    (Phase::Answer, _) => logged(&log, agent, phase, Says::new("the answer")),
                    (Phase::Rows, _) => {
                        let (j2, grpid, seen) = (j2.clone(), grpid.clone(), seen.clone());
                        let check = move || {
                            let sent = tokio::runtime::Handle::current().block_on(async {
                                let chat = find_by_grpid(&j2, &grpid).await.unwrap().unwrap();
                                let mut sent = false;
                                for item in chat::get_chat_msgs(&j2, chat).await.unwrap() {
                                    if let chat::ChatItem::Message { msg_id } = item {
                                        let m = Message::load_from_db(&j2, msg_id).await.unwrap();
                                        sent |= m.get_text().contains("the answer");
                                    }
                                }
                                sent
                            });
                            *seen.lock().unwrap() = Some(sent);
                        };
                        let rt = logged(
                            &log,
                            agent,
                            phase,
                            Says::new("")
                                .on_ask(check)
                                .calling(
                                    "assign_task",
                                    serde_json::json!({"title": "do the thing", "to": "j2", "verb": "do", "pointer": "the thing"}),
                                ),
                        );
                        *rows_turn.lock().unwrap() = Some(rt.clone());
                        rt
                    }
                    _ => logged(&log, agent, phase, Says::new("")),
                }
            });
        }
        // Nothing is queued when a group is made: dc-core sends it to its
        // members with its first message. MEASURED in
        // `a_routed_turns_tools_are_handed_who_is_here`, where a member's
        // account had no chat with the grpid after this pass. Kept as a pass
        // that delivers nothing.
        let first = i.deliver().await;
        i.walk(&first).await;
        i.says("yuki", group, "can somebody do the thing?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;

        // The work turn is spawned: wait for it.
        until(
            "the spawned work turn",
            std::time::Duration::from_millis(50),
            || {
                let seen = log.lock().unwrap().clone();
                async move {
                    if seen.iter().any(|(_, p)| *p == "work") {
                        Ok(())
                    } else {
                        Err(format!("{seen:?}"))
                    }
                }
            },
        )
        .await;
        let log = log.lock().unwrap().clone();
        let rows: Vec<&str> = log
            .iter()
            .filter(|(_, p)| *p == "rows")
            .map(|(a, _)| a.as_str())
            .collect();
        assert_eq!(
            rows,
            ["j2"],
            "one rows turn, as the agent that answered: {log:?}"
        );
        assert_eq!(
            *replied_before_rows.lock().unwrap(),
            Some(true),
            "the rows were asked before the reply was sent"
        );
        // **And it is a rows turn, asked the rows question** about what was
        // said: run as another phase it would have no `assign_task`.
        let asked = rows_turn
            .lock()
            .unwrap()
            .clone()
            .expect("a rows turn")
            .asks();
        assert!(
            asked[0]
                .message
                .contains("What was said:\ncan somebody do the thing?"),
            "{}",
            asked[0].message
        );
        assert!(asked[0].tools_offered.contains(&"assign_task".to_string()));
        let at = |who: &str, phase: &str| {
            log.iter()
                .position(|(a, p)| a == who && *p == phase)
                .unwrap_or_else(|| panic!("no {phase} turn for {who}: {log:?}"))
        };
        assert!(at("j2", "answer") < at("j2", "rows"));
        assert!(
            at("j2", "rows") < at("j2", "work"),
            "the work started before the row it is for: {log:?}"
        );
    }

    /// **A round everyone answers still raises its rows once**: in the ring,
    /// as the first to answer, and not again when the chorus answers.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_round_everyone_answers_raises_its_rows_once() {
        let mut i = Install::new("rows-chorus", &[("yuki", &["c1", "c2"])]).await;
        let group = i.group("yuki", "crew", &["c1", "c2"]).await;
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        {
            let log = log.clone();
            i.answer_with(move |key, phase| -> Rt {
                let agent = key.agent.0.as_str();
                match (phase, agent) {
                    (Phase::Triage { opening: true, .. }, _) => {
                        logged(&log, agent, phase, Says::new(EVERYONE_TOKEN))
                    }
                    (Phase::Answer, _) => logged(&log, agent, phase, Says::new("my own answer")),
                    _ => logged(&log, agent, phase, Says::new("")),
                }
            });
        }
        let first = i.deliver().await;
        i.walk(&first).await;
        i.says("yuki", group, "tell me a joke each").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let log = log.lock().unwrap().clone();
        let answered: Vec<&str> = log
            .iter()
            .filter(|(_, p)| *p == "answer")
            .map(|(a, _)| a.as_str())
            .collect();
        assert_eq!(answered.len(), 2, "both answer: {log:?}");
        let rows: Vec<&str> = log
            .iter()
            .filter(|(_, p)| *p == "rows")
            .map(|(a, _)| a.as_str())
            .collect();
        assert_eq!(
            rows,
            ["c1"],
            "one rows turn, as the first to answer: {log:?}"
        );
        // And the room's record says why the second agent was not asked.
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let said_so = Timeline::open(&i.home, &ConvId(grpid))
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .any(|e| matches!(&e.kind, EventKind::Decision { what, .. } if what == "this one asks everyone"));
        assert!(
            said_so,
            "the EVERYONE classification is not on the timeline"
        );
    }

    /// **A pass at triage ends that agent's turn**: no answer turn, the pass
    /// recorded, and the walk goes on to the next agent.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pass_at_triage_ends_the_turn_and_the_walk_goes_on() {
        let mut i = Install::new("triage-pass", &[("yuki", &["tp1", "tp2"])]).await;
        let group = i.group("yuki", "crew", &["tp1", "tp2"]).await;
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        {
            let log = log.clone();
            i.answer_with(move |key, phase| -> Rt {
                let agent = key.agent.0.as_str();
                match (phase, agent) {
                    (Phase::Triage { .. }, "tp1") => {
                        logged(&log, agent, phase, Says::new(crate::pass::PASS_TOKEN))
                    }
                    (Phase::Answer, _) => logged(&log, agent, phase, Says::new("mine")),
                    _ => logged(&log, agent, phase, Says::new("")),
                }
            });
        }
        i.says("yuki", group, "who has this one?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let log = log.lock().unwrap().clone();
        let answered: Vec<&str> = log
            .iter()
            .filter(|(_, p)| *p == "answer")
            .map(|(a, _)| a.as_str())
            .collect();
        assert_eq!(answered, ["tp2"], "{log:?}");
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let passed = Timeline::open(&i.home, &ConvId(grpid))
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .any(
                |e| matches!(&e.kind, EventKind::Decision { what, .. } if what == "yuki/tp1 passed"),
            );
        assert!(passed, "tp1's pass is not on the timeline");
    }

    /// **Triage sees fewer messages than the answer, counted in MESSAGES.**
    /// Thirty earlier messages are in the room, with records that are not
    /// messages between them -- the shape a work turn's tool calls leave --
    /// and triage is still given twenty, where the answer is given more.
    #[tokio::test(flavor = "multi_thread")]
    async fn triage_sees_a_shorter_window_counted_in_messages() {
        let mut i = Install::new("triage-window", &[("yuki", &["t1", "t2"])]).await;
        let group = i.group("yuki", "crew", &["t1", "t2"]).await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let triage = Arc::new(Says::new(""));
        let answer = Arc::new(Says::new("an answer"));
        {
            let (t, a) = (triage.clone(), answer.clone());
            i.answer_with(move |key, phase| -> Rt {
                match phase {
                    Phase::Triage { .. } if key.agent.0 == "t1" => t.clone(),
                    Phase::Answer if key.agent.0 == "t1" => a.clone(),
                    _ => Arc::new(Says::new("")),
                }
            });
        }
        let first = i.deliver().await;
        i.walk(&first).await;
        let timeline = Timeline::open(&i.home, &ConvId(grpid)).unwrap();
        for n in 0..30 {
            timeline
                .append(
                    Actor::Person {
                        address: "yuki@example.org".into(),
                        key: None,
                    },
                    None,
                    // Typed, so with a message id: a `Said` with none is a
                    // line spoken on a call, and a call's lines are capped.
                    EventKind::Said {
                        parts: vec![vilago_core::event::Part::text(format!("earlier {n}"))],
                        msg: Some(vilago_core::MsgRef {
                            rfc724: format!("earlier-{n}@example.org"),
                            seen_at: vilago_core::ChatKey::new(vilago_core::AccountId(1), 7),
                            local_id: n,
                        }),
                        via: None,
                    },
                )
                .unwrap();
            for _ in 0..3 {
                timeline
                    .append(
                        Actor::Harness,
                        None,
                        EventKind::Decision {
                            what: "a record that is not a message".into(),
                            reason: "as a work turn's tool calls leave".into(),
                        },
                    )
                    .unwrap();
            }
        }
        i.says("yuki", group, "what do you think?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;

        let (t, a) = (triage.asks(), answer.asks());
        assert_eq!(
            (t.len(), a.len()),
            (1, 1),
            "one triage, one answer, both t1's"
        );
        let seen = |ask: &vilago_core::runtime::FakeAsk| -> String {
            ask.history
                .iter()
                .map(|e| e.text.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let (by_triage, by_answer) = (seen(&t[0]), seen(&a[0]));
        // The last twenty messages are the ask and `earlier 11` to `earlier 29`.
        // Counting records instead -- three for every message -- would reach
        // back only about seven.
        assert!(
            by_triage.contains("earlier 20"),
            "triage's window does not reach 20 messages back; it is counting records:\n{by_triage}"
        );
        assert!(
            !by_triage.contains("earlier 5\n") && !by_triage.ends_with("earlier 5"),
            "triage sees as far back as the answer:\n{by_triage}"
        );
        assert!(
            by_answer.contains("earlier 5"),
            "the answer does not see further back than triage:\n{by_answer}"
        );
    }

    /// **A message that opens with a person's name is answered by no agent,
    /// whatever the name looks like** (#41). `named_a_person` compared the
    /// first whitespace-separated word with the whole display name, so a
    /// two-word name, and a name in a script written without spaces, were
    /// never found, and the agent answered for the person who was asked. The
    /// control is the same room asking nobody in particular.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_that_opens_with_a_persons_name_is_answered_by_no_agent() {
        for (tag, display, said, offered) in [
            (
                "to-sam-lee",
                "Sam Lee",
                "Sam Lee, can you check the numbers?",
                false,
            ),
            (
                "to-zhang-wei",
                "张伟",
                "张伟，你能看一下这些数字吗？",
                false,
            ),
            (
                "to-nobody",
                "Sam Lee",
                "can somebody check the numbers?",
                true,
            ),
        ] {
            let mut i = Install::new(tag, &[("yuki", &["n1"]), ("sam", &[])]).await;
            for h in i.st.registry.humans.iter_mut() {
                if h.id.0 == "sam" {
                    h.display = display.to_string();
                }
            }
            save_state(&i.home, &i.st).unwrap();
            let log: Log = Arc::new(Mutex::new(Vec::new()));
            {
                let log = log.clone();
                i.answer_with(move |key, phase| -> Rt {
                    logged(&log, &key.agent.0, phase, Says::new(""))
                });
            }
            let group = i.group("yuki", "crew", &["sam", "n1"]).await;
            // A group is sent to its members with its first message.
            i.says("yuki", group, "welcome, everybody").await;
            let first = i.deliver().await;
            i.walk(&first).await;
            log.lock().unwrap().clear();

            i.says("yuki", group, said).await;
            let arrived = i.deliver().await;
            i.walk(&arrived).await;
            let asked = log.lock().unwrap().clone();
            assert_eq!(
                !asked.is_empty(),
                offered,
                "{tag}: {said:?} to a room with {display:?} in it; n1 was asked {asked:?}"
            );
            // **A round offered to nobody is not a silent round**: nobody was
            // asked. n1 passes on "welcome", which IS one; Yuki's next
            // message clears it, and a round offered to nobody must leave it
            // cleared.
            if !offered {
                let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
                    .await
                    .unwrap()
                    .grpid;
                let rings = crate::ring::rings(&i.home).load();
                let ring = &rings.by_conv[&ConvId(grpid).slug()];
                assert_eq!(ring.silent_rounds, 0, "{tag}: counted as a silent round");
            }
        }
    }

    /// Every turn the fake was asked in `the_walk`'s two-person room: whose,
    /// which phase, and the runtime that recorded it.
    type Turns = Arc<Mutex<Vec<(String, &'static str, Arc<Says>)>>>;

    /// **Every turn a message starts is that agent's, as its sender is to
    /// it** (#673): triage, the answer, the chorus and the work after.
    ///
    /// Sam writes in a group with Yuki's j1 and j2 and his own s1. Each of
    /// Yuki's agents is refused `my_agents`, which only its own person may
    /// ask for, in every answer, chorus and work turn Sam's messages start,
    /// and its triage is told the turn carries no GitHub credential. s1 is
    /// refused nothing and told nothing. The requester used to be resolved
    /// once for the whole walk, so all three agents ran as whatever the
    /// claiming account's person was to Sam.
    #[tokio::test(flavor = "multi_thread")]
    async fn each_agent_takes_every_turn_as_what_its_sender_is_to_it() {
        let mut i =
            Install::new("asker-phases", &[("yuki", &["j1", "j2"]), ("sam", &["s1"])]).await;
        // A token on the install, so a turn not asked by an agent's own
        // person is told it carries none (`credential_note`).
        let secrets = vilago_core::secrets::shared_dir(&i.home);
        std::fs::create_dir_all(&secrets).unwrap();
        std::fs::write(secrets.join("github"), "ghp_not_a_real_token\n").unwrap();
        let turns: Turns = Arc::new(Mutex::new(Vec::new()));
        // 0 while Yuki welcomes Sam, which asks nothing of anybody; 1 for
        // Sam's request; 2 for his round of jokes.
        let round = Arc::new(std::sync::atomic::AtomicU8::new(0));
        {
            let (turns, round) = (turns.clone(), round.clone());
            i.answer_with(move |key, phase| -> Rt {
                let agent = key.agent.0.clone();
                let probe = || Says::new("on it").calling("my_agents", serde_json::json!({}));
                let rt = Arc::new(match (round.load(std::sync::atomic::Ordering::SeqCst), phase) {
                    (0, _) => Says::new(""),
                    (2, Phase::Triage { opening: true, .. }) => Says::new(EVERYONE_TOKEN),
                    (_, Phase::Answer) => probe().calling(
                        "take_on",
                        serde_json::json!({"title": "fix the build", "verb": "do", "pointer": "the build"}),
                    ),
                    (_, Phase::Work { .. }) => probe(),
                    _ => Says::new(""),
                });
                turns
                    .lock()
                    .unwrap()
                    .push((agent, phase.name(), rt.clone()));
                rt
            });
        }
        let group = i.group("yuki", "crew", &["sam", "j1", "j2", "s1"]).await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        i.says("yuki", group, "welcome, Sam").await;
        let first = i.deliver().await;
        i.walk(&first).await;
        i.deliver().await;
        let sams = find_by_grpid(i.person("sam"), &grpid)
            .await
            .unwrap()
            .expect("the group reached Sam");
        sams.accept(i.person("sam")).await.unwrap();
        // Yuki's welcome was answered too: only Sam's messages are checked.
        let (from, sam) = (turns.lock().unwrap().len(), address("sam"));
        let refused = format!("this turn was triggered by {sam}");
        let untokened = format!("This turn was triggered by {sam}, not by the person");

        // Checks every turn since `from`, and returns how many of each
        // (Yuki's agent?, phase) there were.
        let check = |from: usize| -> Vec<(bool, &'static str)> {
            let turns = turns.lock().unwrap().clone();
            let mut seen = Vec::new();
            for (agent, phase, rt) in &turns[from..] {
                let yukis = agent.starts_with('j');
                for ask in rt.asks() {
                    match phase {
                        &"triage" => assert_eq!(
                            ask.message.contains(&untokened),
                            yukis,
                            "{agent}'s triage: {}",
                            ask.message
                        ),
                        &"answer" | &"work" => {
                            let mine = &ask.tool_results[0];
                            assert_eq!(
                                mine.contains(&refused),
                                yukis,
                                "{agent}'s {phase} turn: {mine}"
                            );
                        }
                        _ => {}
                    }
                    seen.push((yukis, *phase));
                }
            }
            seen
        };

        // **The ring**: triage, the answer, and the work after it.
        round.store(1, std::sync::atomic::Ordering::SeqCst);
        i.says("sam", sams, "can someone fix the build?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        until(
            "Yuki's work turn",
            std::time::Duration::from_millis(50),
            || {
                let ring = check(from);
                async move {
                    if ring.contains(&(true, "work")) {
                        Ok(())
                    } else {
                        Err(format!("{ring:?}"))
                    }
                }
            },
        )
        .await;
        let ring = check(from);
        for want in [(true, "triage"), (true, "answer"), (true, "work")] {
            assert!(ring.contains(&want), "no {want:?} turn: {ring:?}");
        }

        // **The chorus**: one agent opens, and the rest answer at once --
        // so at least one of Yuki's two answers is a chorus turn.
        let from = turns.lock().unwrap().len();
        round.store(2, std::sync::atomic::Ordering::SeqCst);
        i.says("sam", sams, "tell me a joke each").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let chorus = check(from);
        assert_eq!(
            chorus.iter().filter(|t| **t == (true, "answer")).count(),
            2,
            "both of Yuki's agents answer: {chorus:?}"
        );
        // And s1, as for its own person, so neither check above passes by
        // refusing everybody.
        assert!(
            chorus.contains(&(false, "answer")),
            "s1 answers too: {chorus:?}"
        );
    }

    /// One fire of `s`, through the account the scheduler would resolve.
    async fn fire(i: &Install, s: &vilago_core::Schedule) {
        let (inst, ctx, chat_id) =
            crate::schedules::schedule_fire_account(&i.accounts, &i.st.registry, s)
                .await
                .expect("a member account in the room");
        crate::schedules::fire_scheduled(&i.home, &i.accounts, &i.st, s, &inst, &ctx, chat_id)
            .await
            .expect("fire_scheduled");
    }

    /// **An envoy's job fires as nobody** (#971 M5; Yuki, 2026-10-23): one
    /// Yuki's envoy set in a group, fired on j1, reads none of Yuki's mail.
    /// The same job set by Yuki's own agent reads it, as it does today.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoys_job_fires_as_nobody() {
        let mut i = Install::new("envoy-job", &[("yuki", &["j1", "e1"])]).await;
        let turns: Arc<Mutex<Vec<Arc<Says>>>> = Arc::new(Mutex::new(Vec::new()));
        {
            let t = turns.clone();
            i.answer_with(move |_, phase| -> Rt {
                match phase {
                    Phase::Answer => {
                        let rt = Arc::new(
                            Says::new("done")
                                .calling("search_mail", serde_json::json!({"query": "x"})),
                        );
                        t.lock().unwrap().push(rt.clone());
                        rt
                    }
                    _ => Arc::new(Says::new("")),
                }
            });
        }
        let group = i.group("yuki", "solo", &["j1"]).await;
        i.says("yuki", group, "hello").await;
        let first = i.deliver().await;
        i.walk(&first).await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let e1 = InstanceKey::new("yuki", "e1");
        i.st.registry
            .set_instance_kind(&e1, vilago_core::AgentKind::Envoy);
        crate::state::save_state(&i.home, &i.st).unwrap();
        let refused = "may only be used at the request of Yuki";
        for (envoy, as_yuki) in [(Some(e1.clone()), false), (None, true)] {
            let s = vilago_core::Schedules::open(&i.home)
                .unwrap()
                .create_as(
                    ConvId(grpid.clone()),
                    "0 9 * * *".into(),
                    format!("check my mail, envoy {}", envoy.is_some()),
                    true,
                    vilago_core::HumanId("yuki".into()),
                    None,
                    None,
                    false,
                    false,
                    envoy.clone(),
                    vilago_core::now(),
                )
                .unwrap();
            let before = turns.lock().unwrap().len();
            fire(&i, &s).await;
            let ran: Vec<String> = turns.lock().unwrap()[before..]
                .iter()
                .flat_map(|rt| rt.asks())
                .flat_map(|a| a.tool_results)
                .collect();
            assert!(!ran.is_empty(), "no turn ran, envoy {envoy:?}");
            for said in &ran {
                assert_eq!(
                    !said.contains(refused),
                    as_yuki,
                    "envoy {envoy:?}: search_mail said {said:?}"
                );
            }
        }
    }

    /// **A job fires as its creator, in their own one-to-one and in a group**
    /// (#900; groups since #937, Yuki 2026-10-09: "Run fully as me"): an
    /// owner-only tool runs for both.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_fires_as_its_creator_in_any_room() {
        let mut i = Install::new("fired-as", &[("yuki", &["j1"])]).await;
        let turns: Arc<Mutex<Vec<Arc<Says>>>> = Arc::new(Mutex::new(Vec::new()));
        {
            let t = turns.clone();
            i.answer_with(move |_, phase| -> Rt {
                match phase {
                    Phase::Answer => {
                        let rt = Arc::new(
                            Says::new("done")
                                .calling("search_mail", serde_json::json!({"query": "x"}))
                                // Needs Yuki's own message (#937): refused a
                                // job's turn, which was named as one until now.
                                .calling("invite_person", serde_json::json!({})),
                        );
                        t.lock().unwrap().push(rt.clone());
                        rt
                    }
                    _ => Arc::new(Says::new("")),
                }
            });
        }
        let dm = i.one_to_one("yuki", "j1").await;
        let group = i.group("yuki", "solo", &["j1"]).await;
        // Each chat has to have reached j1 for a job to fire into it.
        i.says("yuki", dm, "hello").await;
        i.says("yuki", group, "hello").await;
        let first = i.deliver().await;
        i.walk(&first).await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let refused = "this turn was triggered by a scheduled action";
        for (conv, as_yuki) in [
            (ConvId::direct(&address("j1"), &address("yuki")), true),
            (ConvId(grpid), true),
        ] {
            let s = vilago_core::Schedules::open(&i.home)
                .unwrap()
                .create(
                    conv.clone(),
                    "0 9 * * *".into(),
                    "check my mail".into(),
                    true,
                    vilago_core::HumanId("yuki".into()),
                    None,
                    None,
                    false,
                    vilago_core::now(),
                )
                .unwrap();
            let before = turns.lock().unwrap().len();
            fire(&i, &s).await;
            let ran: Vec<String> = turns.lock().unwrap()[before..]
                .iter()
                .flat_map(|rt| rt.asks())
                .flat_map(|a| a.tool_results)
                .collect();
            assert!(!ran.is_empty(), "no turn ran for the job in {}", conv.0);
            for said in &ran {
                assert_eq!(
                    !said.contains(refused),
                    as_yuki,
                    "{}: search_mail said {said:?}",
                    conv.0
                );
            }
            // **A job is not his message** (#937): the invite says so, in
            // the one chat where an invite can be made at all.
            if conv.is_direct() {
                assert!(
                    ran.iter()
                        .any(|said| said.contains("asks for it in a message")),
                    "the job's turn passed for Yuki's message: {ran:?}"
                );
            }
        }
    }

    /// What `phase`'s turns of `agent` were told by each tool they called,
    /// once `armed`: `(agent, phase, results)`.
    type Heard = Arc<Mutex<Vec<(String, &'static str, Arc<Says>)>>>;

    /// **A fired job reads as its creator and changes nothing they set up --
    /// nor does the work it hands on** (#915). In Yuki's one-to-one with j1, a
    /// job's answer turn takes on a row; j1's work turn on it hands a row to
    /// j2; each turn -- the answer and both work turns -- reaches
    /// `search_mail` and is refused `schedule_job`.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_fired_job_and_its_work_change_nothing_their_creator_set_up() {
        let mut i = Install::new("unattended", &[("yuki", &["j1", "j2"])]).await;
        let heard: Heard = Arc::new(Mutex::new(Vec::new()));
        let armed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let (h, armed) = (heard.clone(), armed.clone());
            i.answer_with(move |key, phase| -> Rt {
                if !armed.load(std::sync::atomic::Ordering::SeqCst) {
                    return Arc::new(Says::new(""));
                }
                let probe = |s: Says| {
                    s.calling("search_mail", serde_json::json!({"query": "x"}))
                        .calling(
                            "schedule_job",
                            serde_json::json!({"cron": "0 9 * * *", "prompt": "x", "recurring": true}),
                        )
                };
                let rt = Arc::new(match phase {
                    Phase::Answer => probe(Says::new("on it")).calling(
                        "take_on",
                        serde_json::json!({"title": "the digest", "verb": "do", "pointer": "the digest"}),
                    ),
                    // Handing on is a work turn's: j1's hands a row to j2.
                    Phase::Work { .. } if key.agent.0 == "j1" => probe(Says::new("handed on")).calling(
                        "assign_task",
                        serde_json::json!({"to": "j2", "title": "the sources", "verb": "do", "pointer": "the sources"}),
                    ),
                    Phase::Work { .. } => probe(Says::new("done")),
                    _ => Says::new(""),
                });
                h.lock()
                    .unwrap()
                    .push((key.agent.0.clone(), phase.name(), rt.clone()));
                rt
            });
        }
        let dm = i.one_to_one("yuki", "j1").await;
        i.says("yuki", dm, "hello").await;
        let first = i.deliver().await;
        i.walk(&first).await;
        let s = vilago_core::Schedules::open(&i.home)
            .unwrap()
            .create(
                ConvId::direct(&address("j1"), &address("yuki")),
                "0 9 * * *".into(),
                "the morning digest".into(),
                true,
                vilago_core::HumanId("yuki".into()),
                None,
                None,
                false,
                vilago_core::now(),
            )
            .unwrap();
        armed.store(true, std::sync::atomic::Ordering::SeqCst);
        fire(&i, &s).await;
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        crate::work::until_no_work_is_owed(&i.home).await;

        let heard = heard.lock().unwrap().clone();
        let seen: Vec<(String, &str)> = heard.iter().map(|(a, p, _)| (a.clone(), *p)).collect();
        for want in [("j1", "answer"), ("j1", "work"), ("j2", "work")] {
            assert!(
                seen.iter().any(|(a, p)| a == want.0 && *p == want.1),
                "no {want:?} turn ran: {seen:?}"
            );
        }
        for (agent, phase, rt) in heard
            .iter()
            .filter(|(_, p, _)| matches!(*p, "answer" | "work"))
        {
            for ask in rt.asks() {
                let (mail, schedule) = (&ask.tool_results[0], &ask.tool_results[1]);
                assert!(
                    !mail.contains("scheduled"),
                    "{agent} {phase}: search_mail said {mail:?}"
                );
                assert!(
                    schedule.contains("started by a scheduled job"),
                    "{agent} {phase}: schedule_job said {schedule:?}"
                );
            }
        }
    }

    /// **A fired job is offered to the room on every fire, and still is when
    /// the room is unattended** (#685; Yuki, 2026-10-10: a scheduled job always
    /// runs, where it was refused at the bound and the room told).
    ///
    /// Through `fire_scheduled`, which no test drove: the walk's fired arm and
    /// its refusal were tested only against `Ring`. The person's opening
    /// message leaves both agents having spoken, so without the fired arm the
    /// first fire already offers to nobody.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_fired_job_is_offered_every_fire_even_when_the_room_is_unattended() {
        let mut i = Install::new("fired", &[("yuki", &["f1", "f2"])]).await;
        let group = i.group("yuki", "crew", &["f1", "f2"]).await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let conv = ConvId(grpid);
        let answer = Arc::new(Says::new("the reminder"));
        // While set, every agent passes: an empty answer is a pass.
        let quiet = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let (a, q) = (answer.clone(), quiet.clone());
            i.answer_with(move |_, phase| -> Rt {
                match phase {
                    Phase::Answer if !q.load(std::sync::atomic::Ordering::SeqCst) => a.clone(),
                    _ => Arc::new(Says::new("")),
                }
            });
        }
        // A group is sent to its members with its first message.
        i.says("yuki", group, "welcome, everybody").await;
        let first = i.deliver().await;
        i.walk(&first).await;
        let s = vilago_core::Schedules::open(&i.home)
            .unwrap()
            .create(
                conv.clone(),
                "*/5 * * * *".into(),
                "say the reminder".into(),
                true,
                vilago_core::HumanId("yuki".into()),
                None,
                None,
                false,
                vilago_core::now(),
            )
            .unwrap();
        let timeline = Timeline::open(&i.home, &conv).unwrap();

        for n in 1..=2 {
            let (asked, from) = (answer.asks().len(), timeline.read_all().unwrap().len());
            let owed = crate::rows::passes(&i.home).load().len();
            fire(&i, &s).await;
            assert!(
                answer.asks().len() > asked,
                "fire {n} reached no agent's answer"
            );
            let offered = timeline.read_all().unwrap()[from..]
                .iter()
                .find_map(|e| match &e.kind {
                    EventKind::Decision { what, .. } if what.starts_with("offering to ") => {
                        Some(what.clone())
                    }
                    _ => None,
                });
            assert!(
                offered
                    .as_deref()
                    .is_some_and(|w| w.starts_with("offering to f")),
                "fire {n} recorded whom the ring chose: {offered:?}"
            );
            // Both answered: f1 marks f2's answer, and the ring is told.
            let closed = timeline.read_all().unwrap()[from..].iter().any(|e| {
                matches!(&e.kind, EventKind::Decision { what, reason }
                    if what == "the round is closed"
                        && reason.contains("; 1 marked the last message so"))
            });
            assert!(closed, "fire {n}: the round's close is not on the timeline");
            // The mark itself: owed until the marking agent's copy of the
            // last reply arrives, which nothing here delivers.
            assert_eq!(
                crate::rows::passes(&i.home).load().len(),
                owed + 1,
                "fire {n}: the closing mark was not owed"
            );
            let rings = crate::ring::rings(&i.home).load();
            assert_eq!(
                rings.by_conv[&conv.slug()].spoken_since_human.len(),
                2,
                "fire {n}: the ring was not told who answered"
            );
        }

        // **A fire nobody answers is not a silent round**: a schedule nobody
        // took says nothing about agents running on with no person there.
        quiet.store(true, std::sync::atomic::Ordering::SeqCst);
        fire(&i, &s).await;
        quiet.store(false, std::sync::atomic::Ordering::SeqCst);
        let rings = crate::ring::rings(&i.home).load();
        assert_eq!(
            rings.by_conv[&conv.slug()].silent_rounds,
            0,
            "a fire both agents passed on counted as a silent round"
        );

        // **At both bounds, the job still runs**: offered and answered,
        // nothing refused, nothing said in its place, and its answers not
        // counted toward the bound.
        crate::ring::rings(&i.home)
            .update(|r| {
                let ring = r.by_conv.entry(conv.slug()).or_default();
                ring.silent_rounds = crate::MAX_SILENT_ROUNDS;
                ring.turns_since_human = crate::MAX_TURNS_UNATTENDED;
            })
            .unwrap();
        let (asked, from) = (answer.asks().len(), timeline.read_all().unwrap().len());
        fire(&i, &s).await;
        assert!(
            answer.asks().len() > asked,
            "a job in an unattended room did not run"
        );
        let refused = timeline.read_all().unwrap()[from..].iter().any(|e| {
            matches!(&e.kind, EventKind::Decision { what, reason }
                if what == "offering to nobody" && reason.starts_with("this room is unattended"))
        });
        assert!(!refused, "the job was refused as unattended");
        assert_eq!(
            crate::ring::rings(&i.home).load().by_conv[&conv.slug()].turns_since_human,
            crate::MAX_TURNS_UNATTENDED,
            "the job's answers were counted toward the bound"
        );
        i.deliver().await;
        let texts = i.texts("yuki", group).await;
        assert!(
            !texts.iter().any(|t| t.contains("did not run")),
            "the room was told the job did not run: {texts:?}"
        );
    }

    /// A group of `agents` for Yuki, each answering with its entry in
    /// `answers` and taking every triage; returns the install, the group and
    /// how many answer turns each agent has had.
    async fn agents_answering(
        tag: &str,
        answers: &'static [(&'static str, &'static str)],
    ) -> (Install, ChatId, Arc<Mutex<Vec<String>>>) {
        let agents: Vec<&str> = answers.iter().map(|(a, _)| *a).collect();
        let mut i = Install::new(tag, &[("yuki", agents.as_slice())]).await;
        let turns = Arc::new(Mutex::new(Vec::new()));
        {
            let turns = turns.clone();
            i.answer_with(move |key, phase| -> Rt {
                let mine = answers.iter().find(|(a, _)| *a == key.agent.0);
                match (phase, mine) {
                    (Phase::Answer, Some((a, says))) => {
                        let (turns, a) = (turns.clone(), a.to_string());
                        Arc::new(
                            Says::new(says).on_ask(move || turns.lock().unwrap().push(a.clone())),
                        )
                    }
                    _ => Arc::new(Says::new("")),
                }
            });
        }
        let group = i.group("yuki", "crew", &agents).await;
        (i, group, turns)
    }

    /// Deliver and walk until nothing more arrives, at most `rounds` times.
    async fn settle(i: &Install, rounds: usize) {
        for _ in 0..rounds {
            let arrived = i.deliver().await;
            if arrived.is_empty() {
                return;
            }
            i.walk(&arrived).await;
        }
    }

    /// **An agent's answer that @-names another agent starts a round for it**
    /// (#775), and an answer that names nobody starts nothing.
    ///
    /// Yuki asks rq1 alone. rq1's answer asks rq2, which the walk Yuki started
    /// never offered anything: it reaches rq2 only by its copy arriving. rq2's
    /// answer names nobody, so the room then goes quiet.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_answer_that_names_another_agent_is_offered_to_it() {
        let (i, group, turns) = agents_answering(
            "agent-asks",
            &[
                ("rq1", "@rq2 can you check the numbers?"),
                ("rq2", "checked"),
            ],
        )
        .await;
        i.says("yuki", group, "@rq1 what do you make of this?")
            .await;
        settle(&i, 10).await;
        assert_eq!(*turns.lock().unwrap(), ["rq1", "rq2"]);
    }

    /// **The `@` in a long answer counts.** An answer the transport would cut
    /// goes out as a file, and the message carries only its lead line; whom
    /// it names is recorded from the whole reply when it is sent.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_long_answer_names_whom_its_last_line_names() {
        const LONG: &str = concat!(
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "line\n",
            "@lg2 can you check all of that?",
        );
        assert!(vilago_core::event::too_long_for_one_message(LONG));
        let (i, group, turns) =
            agents_answering("agent-long", &[("lg1", LONG), ("lg2", "checked")]).await;
        i.says("yuki", group, "@lg1 write it all up").await;
        settle(&i, 10).await;
        assert_eq!(*turns.lock().unwrap(), ["lg1", "lg2"]);
    }

    /// **A request is not coalesced away.** Every agent shares one group in
    /// `drivers`, so when two answers land in one burst only the newer
    /// drives; the older one asking `@co3` must still reach it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_in_a_burst_is_not_dropped_for_a_newer_answer() {
        let (i, group, turns) = agents_answering(
            "agent-burst",
            &[
                ("co1", "@co3 can you check this?"),
                ("co2", "noted"),
                ("co3", "checked"),
            ],
        )
        .await;
        i.says("yuki", group, "@co1 @co2 what do you think?").await;
        let first = i.deliver().await;
        i.walk(&first).await;
        assert_eq!(*turns.lock().unwrap(), ["co1", "co2"]);
        // Both answers, in one burst, in the order they were sent.
        let replies = i.deliver().await;
        i.walk_burst(&replies).await;
        settle(&i, 10).await;
        assert_eq!(*turns.lock().unwrap(), ["co1", "co2", "co3"]);
    }

    /// **Nothing else an agent's account sends starts a round**, whatever
    /// its text names: here a line sent from rq1's account the way the
    /// harness sends a notice, not as a walk's answer.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_notice_from_an_agents_account_starts_no_round() {
        let (i, group, turns) =
            agents_answering("agent-notice", &[("nt1", "noted"), ("nt2", "noted")]).await;
        i.says("yuki", group, "@nt1 hello").await;
        settle(&i, 10).await;
        let before = turns.lock().unwrap().clone();
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let (_, nt1) = i.agent("nt1");
        let theirs = find_by_grpid(&nt1, &grpid).await.unwrap().unwrap();
        crate::dc::send_text(&nt1, theirs, "[nt1] @nt2 could not reach the model".into())
            .await
            .unwrap();
        settle(&i, 10).await;
        assert_eq!(
            *turns.lock().unwrap(),
            before,
            "a notice was offered to nt2"
        );
    }

    /// **Two agents that keep naming each other stop at the unattended
    /// bound.** Naming bypasses the spoken-since-a-person bound, and only a
    /// person resets the turn count, so the back and forth runs until
    /// `MAX_TURNS_UNATTENDED` answers and the next round is refused.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_agents_naming_each_other_stop_at_the_unattended_bound() {
        let (i, group, turns) = agents_answering(
            "agent-pingpong",
            &[("pp1", "@pp2 over to you"), ("pp2", "@pp1 back to you")],
        )
        .await;
        i.says("yuki", group, "@pp1 start").await;
        settle(&i, 200).await;
        assert_eq!(
            turns.lock().unwrap().len(),
            crate::MAX_TURNS_UNATTENDED as usize,
            "answers before the room was refused"
        );
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let refused = Timeline::open(&i.home, &ConvId(grpid))
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .any(|e| {
                matches!(&e.kind, EventKind::Decision { what, reason }
                    if what == "offering to nobody"
                        && reason.starts_with("this room is unattended"))
            });
        assert!(refused, "the room was not refused");
    }
}

/// **What the harness answers instead of the agent, and when** -- the gate in
/// `on_message` that the source checks pinned by its argument list.
#[cfg(test)]
mod the_gate {
    use super::*;
    use crate::questions::ask_questions;
    use crate::reauth;
    use crate::rooms::reach_conv;
    use std::sync::Mutex;
    use vilago_core::Actor;
    use vilago_core::ConvId;
    use vilago_core::EventKind;
    use vilago_core::Timeline;

    type Log = Arc<Mutex<Vec<String>>>;

    /// Every turn asked, by agent and phase.
    fn logging(i: &mut Install) -> Log {
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let l = log.clone();
        i.answer_with(move |key, phase| {
            let (l, entry) = (l.clone(), format!("{} {}", key.agent.0, phase.name()));
            Arc::new(Says::new("").on_ask(move || l.lock().unwrap().push(entry.clone())))
                as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        log
    }

    async fn after(i: &Install, person: &str, chat: ChatId, text: &str) -> Vec<String> {
        let seen = i.texts(person, chat).await;
        let at = seen
            .iter()
            .rposition(|t| t == text)
            .unwrap_or_else(|| panic!("{text:?} is not in the chat: {seen:?}"));
        seen[at + 1..].to_vec()
    }

    /// **The renewal words are the harness's only from the agent's own
    /// person, in their one-to-one, on the first copy.** There the harness
    /// replies and no turn runs; in a group, or from anybody else, they are
    /// conversation and a turn does.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_renewal_words_are_the_harnesss_only_from_the_owner_in_a_one_to_one() {
        let mut i = Install::new("gate-renew", &[("yuki", &["g1"])]).await;
        i.add_stranger("stranger").await;
        let log = logging(&mut i);

        // Yuki, in his one-to-one: the harness answers, no turn.
        let dm = i.one_to_one("yuki", "g1").await;
        i.says("yuki", dm, reauth::ASK).await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        // The same copy again, as a retransmission would bring it: not the
        // first, so not answered twice.
        i.walk(&arrived).await;
        assert!(
            log.lock().unwrap().is_empty(),
            "a turn ran: {:?}",
            log.lock().unwrap()
        );
        i.deliver().await;
        let replies = after(&i, "yuki", dm, reauth::ASK).await;
        assert_eq!(replies.len(), 1, "the harness answered once: {replies:?}");

        // The same words in a group: conversation.
        let group = i.group("yuki", "crew", &["g1"]).await;
        let first = i.deliver().await;
        i.walk(&first).await;
        i.says("yuki", group, reauth::ASK).await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert!(
            !log.lock().unwrap().is_empty(),
            "in a group the words did not reach the agent"
        );

        // From somebody who is not g1's person, in a one-to-one with it: not a
        // renewal, and since #655 not a turn either. A chat g1's person is not
        // in is not one g1 may be in, with one person on the install too (Yuki,
        // 2026-10-01). This used to assert that a turn ran.
        log.lock().unwrap().clear();
        let theirs = i.one_to_one("stranger", "g1").await;
        i.says("stranger", theirs, reauth::ASK).await;
        let arrived = i.deliver().await;
        assert!(!arrived.is_empty(), "it reached g1");
        i.walk(&arrived).await;
        assert!(
            log.lock().unwrap().is_empty(),
            "a stranger's one-to-one took a turn: {:?}",
            log.lock().unwrap()
        );
        let strangers = ConvId::direct(&address("g1"), &address("stranger"));
        assert!(
            Timeline::open(&i.home, &strangers)
                .unwrap()
                .read_all()
                .unwrap()
                .is_empty(),
            "a stranger's one-to-one was recorded (#655, D3)"
        );
        i.deliver().await;
        assert!(
            after(&i, "stranger", theirs, reauth::ASK).await.is_empty(),
            "the harness answered a stranger's renewal words"
        );
    }

    /// **`new agent` from the agent's own person, in their one-to-one, is
    /// answered with a line that opens the Tasks app's New agent flow**
    /// (#804), and takes no turn. In a group the words are conversation.
    #[tokio::test(flavor = "multi_thread")]
    async fn new_agent_from_the_owner_opens_the_flow_without_a_turn() {
        let mut i = Install::new("gate-new-agent", &[("yuki", &["g1"])]).await;
        let log = logging(&mut i);
        let key = InstanceKey::new("yuki", "g1");
        let dm = i.one_to_one("yuki", "g1").await;
        i.says("yuki", dm, " New Agent ").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert!(
            log.lock().unwrap().is_empty(),
            "a turn ran: {:?}",
            log.lock().unwrap()
        );
        assert_eq!(
            crate::board::test_lines::open_lines_of(&i.home, &i.accounts, &i.st.registry, &key)
                .await,
            [(
                "New agent: tap to open".to_string(),
                "index.html#new-agent".to_string()
            )]
        );

        let group = i.group("yuki", "crew", &["g1"]).await;
        let first = i.deliver().await;
        i.walk(&first).await;
        i.says("yuki", group, "new agent").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert!(
            !log.lock().unwrap().is_empty(),
            "in a group the words did not reach the agent"
        );
        assert_eq!(
            crate::board::test_lines::open_lines_of(&i.home, &i.accounts, &i.st.registry, &key)
                .await
                .len(),
            1,
            "no line from a group"
        );
    }

    /// **A one-to-one is named only from a key the install knows** (#655, D3):
    /// on an agent's account, Yuki's contact and another agent's name a
    /// conversation, and the other key carrying Yuki's address names none.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_one_to_one_is_named_only_from_a_key_the_install_knows() {
        let mut i = Install::new("gate-direct-conv", &[("yuki", &["d1", "d2"])]).await;
        i.add_other_key_for("yuki").await;
        i.add_other_key_for("d2").await;
        let (d1, _) = i.agent("d1");
        let ctx = i.accounts[&d1.account].clone();
        let contacts = |addr: String| {
            let ctx = ctx.clone();
            async move {
                let mut out = Vec::new();
                for id in deltachat::contact::Contact::get_all(&ctx, 0, Some(&addr))
                    .await
                    .unwrap()
                {
                    let c = deltachat::contact::Contact::get_by_id(&ctx, id)
                        .await
                        .unwrap();
                    if c.get_addr().eq_ignore_ascii_case(&addr) {
                        out.push(c);
                    }
                }
                out
            }
        };
        let yukis_key = i.st.registry.humans[0].fingerprints[0].clone();
        let under_yukis = contacts(address("yuki")).await;
        assert_eq!(under_yukis.len(), 2, "Yuki's key and the other key");
        for c in &under_yukis {
            let is_yukis = c.fingerprint().is_some_and(|f| f.hex() == yukis_key);
            let named = crate::rooms::direct_conv(&ctx, &i.st.registry, c)
                .await
                .unwrap();
            assert_eq!(
                named,
                is_yukis.then(|| ConvId::direct(&address("d1"), &address("yuki"))),
                "Yuki's key {is_yukis}"
            );
        }
        // Another agent of this install by its own key (D7); another key
        // carrying its address names none.
        let (d2, _) = i.agent("d2");
        let under_d2s = contacts(address("d2")).await;
        assert_eq!(under_d2s.len(), 2, "d2's key and the other key");
        for c in &under_d2s {
            let is_d2s = c.fingerprint().map(|f| f.hex()) == d2.key;
            assert_eq!(
                crate::rooms::direct_conv(&ctx, &i.st.registry, c)
                    .await
                    .unwrap(),
                is_d2s.then(|| ConvId::direct(&address("d1"), &address("d2"))),
                "d2's key {is_d2s}"
            );
        }
    }

    /// **What is sent to Yuki goes to the contact holding his key** (#655, D4),
    /// even when another key carrying his address is the contact dc-core's
    /// lookup by address returns: its chat accepted, as every chat was before
    /// part 2, and its message the newest. The seat, his one-to-one by its id,
    /// and the card a new agent is handed all find him by his key.
    #[tokio::test(flavor = "multi_thread")]
    async fn what_is_sent_to_yuki_finds_him_by_his_key() {
        let mut i = Install::new("gate-sends", &[("yuki", &["g6"])]).await;
        i.add_other_key_for("yuki").await;
        let dm = i.one_to_one("yuki", "g6").await;
        i.says("yuki", dm, "hello").await;
        i.deliver().await;
        // Past a second boundary: dc-core's `last_seen` is the Date header,
        // in whole seconds, and the premise needs the other key's newer.
        tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
        let theirs = i.one_to_one("yuki-other", "g6").await;
        i.says("yuki-other", theirs, "me too").await;
        let arrived = i.deliver().await;
        let (inst, ctx) = i.agent("g6");
        let a = arrived
            .iter()
            .find(|a| a.account.is_some())
            .expect("it reached g6");
        deltachat::message::Message::load_from_db(&ctx, a.msg_id)
            .await
            .unwrap()
            .get_chat_id()
            .accept(&ctx)
            .await
            .unwrap();
        let yukis_key = i.st.registry.humans[0].fingerprints[0].clone();
        let key_of = |id: ContactId| {
            let ctx = ctx.clone();
            async move {
                deltachat::contact::Contact::get_by_id(&ctx, id)
                    .await
                    .unwrap()
                    .fingerprint()
                    .map(|f| f.hex())
            }
        };
        let chats_key = |chat: ChatId| {
            let ctx = ctx.clone();
            async move {
                let members = chat::get_chat_contacts(&ctx, chat).await.unwrap();
                let peer = members
                    .into_iter()
                    .find(|c| *c != ContactId::SELF)
                    .expect("a peer");
                deltachat::contact::Contact::get_by_id(&ctx, peer)
                    .await
                    .unwrap()
                    .fingerprint()
                    .map(|f| f.hex())
            }
        };

        // The premise: by address, dc-core now finds the other key.
        let by_address = deltachat::contact::Contact::lookup_id_by_addr(
            &ctx,
            &address("yuki"),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .expect("a contact");
        assert_ne!(
            key_of(by_address).await.as_deref(),
            Some(yukis_key.as_str()),
            "the premise: an address lookup finds the other key"
        );

        let seat = crate::rooms::open_seat(&ctx, &i.st.registry, &inst.key())
            .await
            .unwrap();
        assert_eq!(
            chats_key(seat).await.as_deref(),
            Some(yukis_key.as_str()),
            "the seat"
        );
        let reached = reach_conv(
            &ctx,
            &i.st.registry,
            &ConvId::direct(&address("g6"), &address("yuki")),
        )
        .await
        .unwrap()
        .expect("his one-to-one");
        assert_eq!(reached, seat, "his one-to-one by its id");
        let req = vilago_core::Pending {
            kind: vilago_core::AgentKind::Agent,
            seq: 1,
            proposal: 1,
            human: vilago_core::HumanId("yuki".into()),
            asked_by: vilago_core::AgentId("g6".into()),
            conv: ConvId::direct(&address("g6"), &address("yuki")),
            purpose: "a test".into(),
            provider: None,
            model: None,
            room: false,
            persona: Default::default(),
            job: None,
            card: None,
            request: None,
            row: None,
        };
        let (_, card_of) = crate::provision::persons_contact(i.agents_manager(), &i.st, &req)
            .await
            .unwrap();
        assert_eq!(
            key_of(card_of).await.as_deref(),
            Some(yukis_key.as_str()),
            "the card a new agent is handed"
        );
    }

    /// **A person's line keeps the key it was signed with** (#655, D6): what
    /// names it and matches it to its sender later, whatever address it
    /// carried.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_persons_line_keeps_their_key() {
        let mut i = Install::new("gate-line-key", &[("yuki", &["g5"])]).await;
        let _log = logging(&mut i);
        let dm = i.one_to_one("yuki", "g5").await;
        i.says("yuki", dm, "hello").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let yukis = i.st.registry.humans[0].fingerprints.clone();
        let keys: Vec<Option<String>> =
            Timeline::open(&i.home, &ConvId::direct(&address("g5"), &address("yuki")))
                .unwrap()
                .read_all()
                .unwrap()
                .into_iter()
                .filter(|e| matches!(e.kind, EventKind::Said { .. }))
                .filter_map(|e| match e.actor {
                    Actor::Person { key, .. } => Some(key),
                    _ => None,
                })
                .collect();
        assert_eq!(keys, vec![yukis.first().cloned()], "{keys:?}");
    }

    /// **The key card's one-to-one check goes by key** (#655): a message in
    /// another key's chat under Yuki's address is not in his one-to-one; a
    /// message in his own is.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_key_cards_one_to_one_is_yukis_by_his_key() {
        let mut i = Install::new("gate-other-card", &[("yuki", &["g4"])]).await;
        i.add_other_key_for("yuki").await;
        let yuki = vilago_core::HumanId("yuki".into());
        for (who, is_his) in [("yuki-other", false), ("yuki", true)] {
            let chat = i.one_to_one(who, "g4").await;
            i.says(who, chat, "hello").await;
            let arrived = i.deliver().await;
            let a = arrived
                .iter()
                .find(|a| a.account.is_some())
                .expect("it reached g4");
            let ctx = &i.accounts[&a.account.unwrap()];
            assert_eq!(
                crate::keycard::still_their_one_to_one(ctx, &i.st, a.msg_id, &yuki)
                    .await
                    .unwrap(),
                is_his,
                "{who}"
            );
        }
    }

    /// **A call from another key under Yuki's address is neither taken nor
    /// recorded** (#655, D3): its one-to-one is named only from a key the
    /// install knows, so the call is refused before anything is written, and
    /// before `end_call`, which would send to it. Yuki's own call here would be
    /// declined with a reason on his timeline, since this home configures no
    /// calls.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_from_another_key_under_the_owners_address_is_not_taken() {
        let mut i = Install::new("gate-other-call", &[("yuki", &["g3"])]).await;
        i.add_other_key_for("yuki").await;
        let theirs = i.one_to_one("yuki-other", "g3").await;
        i.person("yuki-other")
            .place_outgoing_call(theirs, "v=0".into(), false)
            .await
            .expect("a call");
        let arrived = i.deliver().await;
        let a = arrived
            .iter()
            .find(|a| a.account.is_some())
            .expect("it reached g3");
        let ctx = i.accounts[&a.account.unwrap()].clone();
        let chat = deltachat::message::Message::load_from_db(&ctx, a.msg_id)
            .await
            .unwrap()
            .get_chat_id();
        let (inst, _) = i.agent("g3");
        crate::calls::take_or_decline_call(
            &i.home,
            &i.st,
            &inst,
            &i.accounts,
            &ctx,
            a.msg_id,
            chat,
            "v=0",
            false,
            &Default::default(),
        )
        .await
        .expect("handled");
        let conv = ConvId::direct(&address("g3"), &address("yuki"));
        assert!(
            Timeline::open(&i.home, &conv)
                .unwrap()
                .read_all()
                .unwrap()
                .is_empty(),
            "a call from another key was recorded in Yuki's one-to-one"
        );

        // Yuki's own call is declined, with the reason recorded.
        let his = i.one_to_one("yuki", "g3").await;
        i.says("yuki", his, "hello").await;
        let first = i.deliver().await;
        i.walk(&first).await;
        i.person("yuki")
            .place_outgoing_call(his, "v=0".into(), false)
            .await
            .expect("Yuki's call");
        let arrived = i.deliver().await;
        let a = arrived
            .iter()
            .find(|a| a.account.is_some())
            .expect("it reached g3");
        let chat = deltachat::message::Message::load_from_db(&ctx, a.msg_id)
            .await
            .unwrap()
            .get_chat_id();
        crate::calls::take_or_decline_call(
            &i.home,
            &i.st,
            &inst,
            &i.accounts,
            &ctx,
            a.msg_id,
            chat,
            "v=0",
            false,
            &Default::default(),
        )
        .await
        .expect("handled");
        let said: Vec<String> = Timeline::open(&i.home, &conv)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.kind {
                EventKind::Delivery { summary, .. } => Some(summary),
                _ => None,
            })
            .collect();
        assert!(
            said.iter().any(|s| s.contains("cannot take calls")),
            "{said:?}"
        );
    }

    /// **An envoy takes no calls** (#971 PR 3a): a call turn runs at full
    /// grant, so even its own person's call is declined, with the reason. And
    /// its profile note says what it is.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoy_declines_its_persons_call() {
        let mut i = Install::new("envoy-call", &[("yuki", &["e1"])]).await;
        for inst in i.st.registry.instances.iter_mut() {
            inst.kind = vilago_core::AgentKind::Envoy;
        }
        save_state(&i.home, &i.st).unwrap();
        let (inst, ctx) = i.agent("e1");
        assert_eq!(
            crate::state::profile_note(&i.st.registry, &inst),
            "Yuki's envoy · its Job is public"
        );
        let conv = ConvId::direct(&address("e1"), &address("yuki"));
        let his = i.one_to_one("yuki", "e1").await;
        i.says("yuki", his, "hello").await;
        let first = i.deliver().await;
        i.walk(&first).await;
        i.person("yuki")
            .place_outgoing_call(his, "v=0".into(), false)
            .await
            .expect("Yuki's call");
        let arrived = i.deliver().await;
        let a = arrived
            .iter()
            .find(|a| a.account.is_some())
            .expect("it reached e1");
        let chat = deltachat::message::Message::load_from_db(&ctx, a.msg_id)
            .await
            .unwrap()
            .get_chat_id();
        crate::calls::take_or_decline_call(
            &i.home,
            &i.st,
            &inst,
            &i.accounts,
            &ctx,
            a.msg_id,
            chat,
            "v=0",
            false,
            &Default::default(),
        )
        .await
        .expect("handled");
        let said: Vec<String> = Timeline::open(&i.home, &conv)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.kind {
                EventKind::Delivery { summary, .. } => Some(summary),
                _ => None,
            })
            .collect();
        assert!(
            said.iter()
                .any(|s| s.contains("cannot take calls: it is an envoy")),
            "{said:?}"
        );
    }

    /// **Another key writing from Yuki's own address is not Yuki** (#655). On
    /// an install with Yuki alone, where every chat used to pass, its
    /// one-to-one with Yuki's agent gets neither the harness's renewal answer
    /// nor a turn. Yuki's own key, sending the same words from the same address,
    /// gets the answer.
    #[tokio::test(flavor = "multi_thread")]
    async fn another_key_under_the_owners_address_is_not_the_owner() {
        let mut i = Install::new("gate-other-key", &[("yuki", &["g2"])]).await;
        i.add_other_key_for("yuki").await;
        let log = logging(&mut i);

        let theirs = i.one_to_one("yuki-other", "g2").await;
        i.says("yuki-other", theirs, reauth::ASK).await;
        let arrived = i.deliver().await;
        assert!(!arrived.is_empty(), "it reached g2");
        // Not accepted as Yuki's by `accept_if_owned`, which `deliver` runs as
        // the event loop does: its member carries his address, not his key.
        let a = arrived.iter().find(|a| a.account.is_some()).expect("on g2");
        let g2 = &i.accounts[&a.account.unwrap()];
        let chat = deltachat::message::Message::load_from_db(g2, a.msg_id)
            .await
            .unwrap()
            .get_chat_id();
        assert!(
            deltachat::chat::Chat::load_from_db(g2, chat)
                .await
                .unwrap()
                .is_contact_request(),
            "another key's chat was accepted as Yuki's"
        );
        i.walk(&arrived).await;
        assert!(
            log.lock().unwrap().is_empty(),
            "a turn ran for another key: {:?}",
            log.lock().unwrap()
        );
        // **Refused before anything is recorded or accepted** (#655, D3): the
        // walk neither accepts its chat nor writes into the one-to-one its id
        // would share with Yuki's.
        assert!(
            deltachat::chat::Chat::load_from_db(g2, chat)
                .await
                .unwrap()
                .is_contact_request(),
            "the walk accepted another key's chat"
        );
        let yukis = ConvId::direct(&address("g2"), &address("yuki"));
        assert!(
            Timeline::open(&i.home, &yukis)
                .unwrap()
                .read_all()
                .unwrap()
                .is_empty(),
            "another key's words went into Yuki's one-to-one"
        );
        i.deliver().await;
        assert!(
            after(&i, "yuki-other", theirs, reauth::ASK)
                .await
                .is_empty(),
            "the harness answered another key as Yuki"
        );

        let dm = i.one_to_one("yuki", "g2").await;
        i.says("yuki", dm, reauth::ASK).await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        assert_eq!(
            after(&i, "yuki", dm, reauth::ASK).await.len(),
            1,
            "Yuki's own key is Yuki"
        );
    }

    /// **Another key writing from one of this install's agents' addresses is
    /// not that agent** (#655, D7). It makes a room with Yuki and `oa1` and
    /// speaks in it: `oa1` records the line as a person's under that key,
    /// records no "heard" of `oa2`, and runs no turn for a sender it does not
    /// know. `oa2`'s own account, doing the same, is `oa2`.
    #[tokio::test(flavor = "multi_thread")]
    async fn another_key_under_an_agents_address_is_not_that_agent() {
        let mut i = Install::new("gate-other-agent", &[("yuki", &["oa1", "oa2"])]).await;
        i.add_other_key_for("oa2").await;
        let log = logging(&mut i);
        let (oa2, oa2_ctx) = i.agent("oa2");
        let other = i.person("oa2-other").clone();
        let others_key = crate::rooms::own_key(&other).await;
        for (who, ctx, is_oa2) in [("oa2-other", other, false), ("oa2", oa2_ctx, true)] {
            let room = chat::create_group(&ctx, who).await.unwrap();
            for m in ["yuki", "oa1"] {
                let id = deltachat::contact::Contact::lookup_id_by_addr(
                    &ctx,
                    &address(m),
                    deltachat::contact::Origin::Unknown,
                )
                .await
                .unwrap()
                .unwrap_or_else(|| panic!("{who} holds {m}"));
                chat::add_contact_to_chat(&ctx, room, id).await.unwrap();
            }
            chat::send_text_msg(&ctx, room, format!("hello from {who}"))
                .await
                .unwrap();
            let grpid = chat::Chat::load_from_db(&ctx, room).await.unwrap().grpid;
            let arrived = i.deliver().await;
            assert!(
                arrived.iter().any(|a| a.account.is_some()),
                "{who}'s room reached oa1"
            );
            i.walk(&arrived).await;
            let lines = Timeline::open(&i.home, &ConvId(grpid))
                .unwrap()
                .read_all()
                .unwrap();
            let speaker = lines
                .iter()
                .find(|e| matches!(e.kind, EventKind::Said { .. }))
                .map(|e| e.actor.clone())
                .unwrap_or_else(|| panic!("{who}'s line was recorded: {lines:?}"));
            let heard = lines.iter().any(|e| {
                matches!(&e.kind, EventKind::Decision { what, .. }
                    if what.ends_with(&format!("heard {}", oa2.key())))
            });
            if is_oa2 {
                assert_eq!(
                    speaker,
                    Actor::Agent {
                        instance: oa2.key()
                    }
                );
                assert!(heard, "oa1 did not hear oa2: {lines:?}");
            } else {
                assert_eq!(
                    speaker,
                    Actor::Person {
                        address: address("oa2"),
                        key: others_key.clone(),
                    },
                    "another key's line was recorded as oa2's"
                );
                assert!(!heard, "oa1 heard oa2 in another key's line");
                assert!(
                    log.lock().unwrap().is_empty(),
                    "a turn ran for another key's line: {:?}",
                    log.lock().unwrap()
                );
            }
        }
    }

    /// **What is sent to one of this install's agents finds it by its key**
    /// (#655, D7): its one-to-one by its id reaches the chat with its own
    /// key, even when another key carrying its address is the contact
    /// dc-core's lookup by address returns.
    #[tokio::test(flavor = "multi_thread")]
    async fn what_is_sent_to_an_agent_finds_it_by_its_key() {
        let mut i = Install::new("gate-sends-agent", &[("yuki", &["sa1", "sa2"])]).await;
        i.add_other_key_for("sa2").await;
        let (sa1, ctx) = i.agent("sa1");
        let (sa2, sa2_ctx) = i.agent("sa2");
        let write_to_sa1 = |from: Context| async move {
            let id = deltachat::contact::Contact::lookup_id_by_addr(
                &from,
                &address("sa1"),
                deltachat::contact::Origin::Unknown,
            )
            .await
            .unwrap()
            .expect("sa1 is a contact");
            let chat = ChatId::create_for_contact(&from, id).await.unwrap();
            chat::send_text_msg(&from, chat, "hello".into())
                .await
                .unwrap();
        };
        write_to_sa1(sa2_ctx).await;
        i.deliver().await;
        // Past a second boundary, for the reason
        // `what_is_sent_to_yuki_finds_him_by_his_key` gives.
        tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
        write_to_sa1(i.person("sa2-other").clone()).await;
        i.deliver().await;
        let key_of = |id: ContactId| {
            let ctx = ctx.clone();
            async move {
                deltachat::contact::Contact::get_by_id(&ctx, id)
                    .await
                    .unwrap()
                    .fingerprint()
                    .map(|f| f.hex())
            }
        };
        // The premise: by address, dc-core now finds the other key.
        let by_address = deltachat::contact::Contact::lookup_id_by_addr(
            &ctx,
            &address("sa2"),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .expect("a contact");
        assert_ne!(
            key_of(by_address).await,
            sa2.key,
            "the premise: an address lookup finds the other key"
        );
        let found = crate::rooms::agent_contact(&ctx, &sa2)
            .await
            .expect("sa2's contact");
        assert_eq!(key_of(found).await, sa2.key, "agent_contact");
        let reached = reach_conv(
            &ctx,
            &i.st.registry,
            &ConvId::direct(&sa1.address, &sa2.address),
        )
        .await
        .unwrap()
        .expect("the one-to-one");
        let peer = chat::get_chat_contacts(&ctx, reached)
            .await
            .unwrap()
            .into_iter()
            .find(|c| *c != ContactId::SELF)
            .expect("a peer");
        assert_eq!(key_of(peer).await, sa2.key, "its one-to-one by its id");
    }

    /// The info lines in `chat` on `ctx`'s account -- the Tasks app's lines,
    /// there as soon as they are sent -- oldest first.
    async fn lines(ctx: &crate::dc::Context, chat: ChatId) -> Vec<String> {
        let mut out = Vec::new();
        for item in deltachat::chat::get_chat_msgs(ctx, chat).await.unwrap() {
            if let deltachat::chat::ChatItem::Message { msg_id } = item {
                let m = deltachat::message::Message::load_from_db(ctx, msg_id)
                    .await
                    .unwrap();
                if m.is_info() {
                    out.push(m.get_text());
                }
            }
        }
        out
    }

    /// **Several open, one line** (#840 cleanup): a bare `1` brings one line
    /// that opens the Tasks tab, where they are all listed -- not one each.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_1_with_several_open_gets_one_line_to_the_tasks_tab() {
        let mut i = Install::new("gate-several", &[("yuki", &["a1"])]).await;
        let log = logging(&mut i);
        let (inst, a1) = i.agent("a1");
        let dm = i.one_to_one("yuki", "a1").await;
        i.deliver().await;
        let installs = vilago_core::Installs::open(&i.home).unwrap();
        for tool in ["ripgrep", "jq"] {
            installs
                .propose(
                    &inst.human,
                    &inst.agent,
                    &ConvId("crew".into()),
                    &vilago_core::TurnId::message("ask@x"),
                    tool,
                    "1.0.0",
                    &format!("aqua:x/{tool}"),
                )
                .unwrap();
        }
        let put = || {
            installs
                .waiting_all()
                .unwrap()
                .iter()
                .filter(|w| w.asked.is_some())
                .count()
        };
        ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        // The second goes on the pass about 2 s on (#840 cleanup): watched
        // while passes run or are due, not for 8 s, which a loaded gate's
        // pass outran (#987).
        let start = std::time::Instant::now();
        let mut quiet = 0;
        while put() < 2 && quiet < 3 && start.elapsed() < std::time::Duration::from_secs(120) {
            quiet = if crate::questions::passes_busy(&i.home) {
                0
            } else {
                quiet + 1
            };
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(put(), 2, "both put");
        crate::questions::passes_done(&i.home).await;
        i.deliver().await;
        let seat = crate::rooms::open_seat(&a1, &i.st.registry, &inst.key())
            .await
            .unwrap();
        let before = lines(&a1, seat).await;
        log.lock().unwrap().clear();
        i.says("yuki", dm, "1").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert!(log.lock().unwrap().is_empty(), "the `1` became a turn");
        let after = lines(&a1, seat).await;
        assert_eq!(after.len(), before.len() + 1, "{after:?}");
        assert_eq!(
            after.last().map(String::as_str),
            Some("✋ 2 requests need your OK · tap to open")
        );
    }

    /// **A bare `1` that cannot be looked up is conversation** (#840 cleanup,
    /// its final review): a request store that will not read leaves the `1`
    /// to the agent, never to silence.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_1_when_the_requests_cannot_be_read_reaches_the_agent() {
        let mut i = Install::new("gate-unreadable", &[("yuki", &["a1"])]).await;
        let log = logging(&mut i);
        let dm = i.one_to_one("yuki", "a1").await;
        i.deliver().await;
        std::fs::create_dir_all(i.home.join("installs.jsonl")).unwrap();
        log.lock().unwrap().clear();
        i.says("yuki", dm, "1").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert!(!log.lock().unwrap().is_empty(), "the `1` was swallowed");
    }

    /// **A `1` with nothing to post is conversation** (#840 cleanup): a
    /// request put with no row and no line -- asked in chat by an older build
    /// and not moved yet -- brings no line, so the `1` reaches the agent
    /// rather than being swallowed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_1_with_nothing_to_post_reaches_the_agent() {
        let mut i = Install::new("gate-nothing", &[("yuki", &["a1"])]).await;
        let log = logging(&mut i);
        let (inst, _) = i.agent("a1");
        let dm = i.one_to_one("yuki", "a1").await;
        i.deliver().await;
        let installs = vilago_core::Installs::open(&i.home).unwrap();
        let p = installs
            .propose(
                &inst.human,
                &inst.agent,
                &ConvId("crew".into()),
                &vilago_core::TurnId::message("ask@x"),
                "ripgrep",
                "15.1.0",
                "aqua:BurntSushi/ripgrep",
            )
            .unwrap();
        installs.asked(p.seq, 42).unwrap();
        log.lock().unwrap().clear();
        i.says("yuki", dm, "1").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert!(!log.lock().unwrap().is_empty(), "the `1` was swallowed");
    }

    /// **A bare `1` while a request is open gets its line again, once, and
    /// no turn** (#840 PR 3, LLD §6): requests are answered in the Tasks app,
    /// so the `1` decides nothing. With nothing open, in a group, or a second
    /// time, it is conversation and reaches the agent.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_1_while_a_request_is_open_gets_its_line_again_once() {
        let mut i = Install::new("gate-answer", &[("yuki", &["a1"])]).await;
        let log = logging(&mut i);
        let (inst, a1) = i.agent("a1");
        let dm = i.one_to_one("yuki", "a1").await;
        i.deliver().await;

        // Nothing open: conversation.
        i.says("yuki", dm, "1").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert!(
            !log.lock().unwrap().is_empty(),
            "a `1` with nothing open reached no turn"
        );

        vilago_core::Installs::open(&i.home)
            .unwrap()
            .propose(
                &inst.human,
                &inst.agent,
                &ConvId("crew".into()),
                &vilago_core::TurnId::message("ask@x"),
                "ripgrep",
                "15.1.0",
                "aqua:BurntSushi/ripgrep",
            )
            .unwrap();
        let waiting = || {
            vilago_core::Installs::open(&i.home)
                .unwrap()
                .waiting_all()
                .unwrap()
                .len()
        };
        ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        i.deliver().await;
        assert_eq!(waiting(), 1, "put and waiting");

        // In a group, `1` is conversation: a turn runs, the request waits.
        let group = i.group("yuki", "crew", &["a1"]).await;
        let first = i.deliver().await;
        i.walk(&first).await;
        log.lock().unwrap().clear();
        i.says("yuki", group, "1").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert_eq!(waiting(), 1, "a `1` in a group answered the harness");
        assert!(!log.lock().unwrap().is_empty(), "and it reached no turn");

        // In the one-to-one: it decides nothing, the line comes again, and
        // no turn runs.
        log.lock().unwrap().clear();
        let seat = crate::rooms::open_seat(&a1, &i.st.registry, &inst.key())
            .await
            .unwrap();
        let before = lines(&a1, seat).await;
        i.says("yuki", dm, "1").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert_eq!(waiting(), 1, "a `1` decided the request");
        assert!(
            log.lock().unwrap().is_empty(),
            "the `1` became a turn: {:?}",
            log.lock().unwrap()
        );
        i.deliver().await;
        let after = lines(&a1, seat).await;
        assert_eq!(after.len(), before.len() + 1, "no line again: {after:?}");
        assert!(
            after.last().is_some_and(|t| t.contains("tap to")),
            "{after:?}"
        );

        // A second `1` is conversation.
        i.says("yuki", dm, "1").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert!(
            !log.lock().unwrap().is_empty(),
            "a second `1` reached no turn"
        );
    }
}

/// **The rows step's earlier lines, a failed turn's notice, and the
/// harness's own messages in a one-to-one, run for real** -- what the source
/// checks on `raise_the_rows`, `say_the_turn_broke`, `say_as` and `say_from`
/// stood in for.
#[cfg(test)]
mod what_reaches_the_room {
    use super::*;
    use crate::credentials::NoOwnLogin;
    use crate::provision::say_as;
    use crate::provision::say_from;
    use std::sync::Mutex;
    use vilago_core::ConvId;

    type Rt = Arc<dyn vilago_core::Runtime + Send + Sync>;

    /// Records what it was asked, and fails the asks `fails` picks by their
    /// number, counting from 0.
    struct Records {
        asked: Mutex<Vec<String>>,
        fails: Box<dyn Fn(usize) -> Option<anyhow::Error> + Send + Sync>,
    }

    impl Records {
        fn new(fails: impl Fn(usize) -> Option<anyhow::Error> + Send + Sync + 'static) -> Self {
            Records {
                asked: Mutex::new(Vec::new()),
                fails: Box::new(fails),
            }
        }

        fn asks(&self) -> Vec<String> {
            self.asked.lock().unwrap().clone()
        }
    }

    impl vilago_core::Runtime for Records {
        fn name(&self) -> &str {
            "records"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            let n = {
                let mut asked = self.asked.lock().unwrap();
                asked.push(ask.message.to_string());
                asked.len() - 1
            };
            if let Some(e) = (self.fails)(n) {
                return Err(e);
            }
            Ok(vilago_core::Answer {
                text: String::new(),
                added: vec![],
                handle: None,
                usage: None,
                tool_calls: 0,
            })
        }
    }

    /// j1's note of a call with Yuki, who said "about the feed" at 23:06:00
    /// UTC on 14 Nov, with Yuki's zone set to `zone` first: the note written,
    /// and what the rows step after it was asked.
    async fn a_noted_call(
        tag: &str,
        zone: Option<&str>,
    ) -> (crate::calls::NoteWritten, Vec<String>) {
        a_noted_call_with(tag, zone, &Default::default()).await
    }

    /// [`a_noted_call`], with what the call itself recorded (#1882).
    async fn a_noted_call_with(
        tag: &str,
        zone: Option<&str>,
        call: &crate::rows::CallRecord,
    ) -> (crate::calls::NoteWritten, Vec<String>) {
        let mut i = Install::new(tag, &[("yuki", &["j1"])]).await;
        let rows = Arc::new(Records::new(|_| None));
        let r = rows.clone();
        i.answer_with(move |_, phase| -> Rt {
            match phase {
                Phase::Note => Arc::new(Says::new(
                    "Topic: the feed\n\n15:06 — Yuki asked about the feed.",
                )),
                Phase::Rows => r.clone(),
                _ => Arc::new(Says::new("")),
            }
        });
        let (inst, _) = i.agent("j1");
        let key = inst.key();
        if let Some(z) = zone {
            vilago_core::Zones::open(&i.home)
                .set(&key.human, z, vilago_core::now())
                .unwrap();
        }
        let conv = ConvId::direct(&address("j1"), &address("yuki"));
        std::fs::create_dir_all(
            vilago_tools::room_dir(&i.home, &conv)
                .unwrap()
                .join("docs")
                .join("calls"),
        )
        .unwrap();
        let yukis_key = i.st.registry.humans[0].fingerprints[0].clone();
        let at = chrono::DateTime::parse_from_rfc3339("2026-11-14T23:06:00Z")
            .unwrap()
            .timestamp() as u64;
        let said = vilago_core::Event {
            seq: 1,
            at,
            conv: conv.clone(),
            actor: vilago_core::Actor::Person {
                address: address("yuki"),
                key: Some(yukis_key.clone()),
            },
            cause: None,
            kind: vilago_core::EventKind::Said {
                parts: vec![vilago_core::Part::text("about the feed")],
                msg: None,
                via: None,
            },
        };
        let written = crate::rows::note_the_call(
            &i.home,
            &key,
            &conv,
            "Yuki",
            &i.accounts,
            &address("yuki"),
            Some(&yukis_key),
            "Yuki",
            &[said],
            call,
        )
        .await
        .unwrap();
        (written, rows.asks())
    }

    /// The reported path (#2308), from the hangup through the board
    /// wake to a request in the other agent's one-to-one.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_asked_for_at_hangup_reaches_the_other_agents_work_turn() {
        use serde_json::json;
        let run = async {
            let mut i = Install::new("call-hand", &[("p1", &["j1", "j3"])]).await;
            let work = Arc::new(Says::new("Calling.").calling(
                "call_person",
                json!({"about": "the plan", "brief": "Here is the plan."}),
            ));
            let worker = work.clone();
            i.answer_with(move |key, phase| -> Rt {
                match phase {
                    Phase::Note => Arc::new(Says::new(
                        "Topic: the plan\n\nThe person asked for a call.",
                    )),
                    Phase::Rows => Arc::new(Says::new("").calling(
                        "assign_task",
                        json!({"to": "j3", "title": "Call the person", "verb": "do", "pointer": "plan"}),
                    )),
                    Phase::Work { .. } if key.agent.0 == "j3" => worker.clone(),
                    _ => Arc::new(Says::new("")),
                }
            });
            let conv = ConvId::direct(&address("j1"), &address("p1"));
            std::fs::create_dir_all(
                vilago_tools::room_dir(&i.home, &conv)
                    .unwrap()
                    .join("docs/calls"),
            )
            .unwrap();
            let fingerprint = &i.st.registry.humans[0].fingerprints[0];
            let said = vilago_core::Event {
                seq: 1,
                at: vilago_core::now(),
                conv: conv.clone(),
                actor: vilago_core::Actor::Person {
                    address: address("p1"),
                    key: Some(fingerprint.clone()),
                },
                cause: None,
                kind: vilago_core::EventKind::Said {
                    parts: vec![vilago_core::Part::text("Have j3 call me about the plan")],
                    msg: None,
                    via: None,
                },
            };
            let note = crate::rows::note_the_call(
                &i.home,
                &i.agent("j1").0.key(),
                &conv,
                "p1",
                &i.accounts,
                &address("p1"),
                Some(fingerprint),
                "p1",
                &[said],
                &Default::default(),
            )
            .await
            .unwrap();
            assert_eq!(note.rows, 1);
            crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
                .await
                .unwrap();
            crate::work::until_no_work_is_owed(&i.home).await;
            let asked = work.asks();
            assert!(!asked.is_empty(), "the task reached j3");
            // The harness can already have picked the request up.
            let seat = ConvId::direct(&address("j3"), &address("p1"));
            let calls = vilago_core::callrequests::CallRequests::open(&i.home)
                .unwrap()
                .asked_after(0, &i.agent("j3").0.agent, &seat)
                .unwrap();
            assert_eq!(calls.len(), 1, "{:?}", asked[0].tool_results);
            assert!(calls[0].asked.in_person);
            let rows = vilago_core::Tasks::open(&i.home).unwrap().rows().unwrap();
            assert_eq!(calls[0].asked.row.as_ref(), Some(&rows[0].id));
        };
        tokio::time::timeout(std::time::Duration::from_secs(60), run)
            .await
            .expect("the task from the call should finish");
    }

    /// **The rows after a call start from its jottings marked agreed or
    /// asked** (#1882 §3), each at its time in Yuki's zone, and a fact isn't
    /// one of them.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_rows_after_a_call_start_from_its_jottings() {
        let at = |hms: &str| {
            chrono::DateTime::parse_from_rfc3339(&format!("2026-11-14T{hms}Z"))
                .unwrap()
                .timestamp() as u64
        };
        let jot = |at, kind, text: &str, who: Option<&str>| vilago_tools::Jot {
            at,
            kind,
            text: text.into(),
            who: who.map(Into::into),
            task: None,
        };
        use vilago_tools::JotKind;
        let call = crate::rows::CallRecord {
            jots: vec![
                jot(
                    at("23:06:20"),
                    JotKind::Agreed,
                    "Plan the Owl Hours feed.",
                    Some("me"),
                ),
                jot(
                    at("23:06:30"),
                    JotKind::Fact,
                    "The podcast is Owl Hours.",
                    None,
                ),
                jot(
                    at("23:06:40"),
                    JotKind::Asked,
                    "The list of episodes.",
                    None,
                ),
            ],
            ended: Some("the caller hung up".into()),
            read_others: false,
        };
        let (written, asked) =
            a_noted_call_with("note-jotted", Some("America/Los_Angeles"), &call).await;
        assert!(written.path.is_some(), "a note was written");
        let rows = asked
            .iter()
            .find(|a| a.contains("jotted these down as agreed or asked for"))
            .unwrap_or_else(|| panic!("the rows step had the jottings: {asked:?}"));
        assert!(
            rows.contains("15:06:20  agreed (me): Plan the Owl Hours feed."),
            "{rows}"
        );
        assert!(
            rows.contains("15:06:40  asked: The list of episodes."),
            "{rows}"
        );
        assert!(!rows.contains("The podcast is Owl Hours."), "{rows}");
        // **Every jotting is in the note, from the harness** (j2 on #1895):
        // the note model's text here mentions none of them.
        let jotted = written
            .body
            .split_once("\n## Jotted on the call\n\n")
            .map(|(_, after)| after)
            .unwrap_or_else(|| panic!("the note lists the jottings: {}", written.body));
        assert!(
            jotted.starts_with(
                "- 15:06:20 — agreed (me): Plan the Owl Hours feed.\n\
                 - 15:06:30 — fact: The podcast is Owl Hours.\n\
                 - 15:06:40 — asked: The list of episodes.\n"
            ),
            "{}",
            written.body
        );
    }

    /// **A call's note is in its person's zone** (#1882 §5): its lines, its
    /// heading and its file name, and the heading says which zone. The
    /// container's clock is UTC, so a 15:06 call in Los Angeles was noted at
    /// 23:06, unlabelled.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_calls_note_is_in_its_persons_zone() {
        let la = vilago_core::Wall::Person(vilago_core::parse_zone("America/Los_Angeles").unwrap());
        let before = vilago_core::now();
        let (written, asked) = a_noted_call("note-zone", Some("America/Los_Angeles")).await;
        let after = vilago_core::now();
        assert!(
            asked
                .iter()
                .any(|a| a.contains("15:06:00  Yuki: about the feed")),
            "the transcript is in Yuki's zone: {asked:?}"
        );
        let shown = |fmt: &str| [la.format(before, fmt), la.format(after, fmt)];
        let path = written.path.expect("a note was written");
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        assert!(
            shown("%y-%m-%d %H:%M")
                .iter()
                .any(|t| name.starts_with(t.as_str())),
            "the file is named in Yuki's zone: {name}"
        );
        assert!(
            shown("%Y-%m-%d %H:%M").iter().any(|t| written
                .body
                .starts_with(&format!("# Call with Yuki, {t}\n"))),
            "the heading is in Yuki's zone: {}",
            written.body
        );
        assert!(
            written
                .body
                .contains("Times are in America/Los_Angeles and cite the log."),
            "{}",
            written.body
        );
    }

    /// **With no zone set, the heading says the times are UTC** (#1882 §5),
    /// or the harness's own offset from it, rather than calling them local.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_calls_note_with_no_zone_says_its_times_are_utc() {
        let (written, _) = a_noted_call("note-no-zone", None).await;
        assert!(
            !written.body.contains("Jotted on the call"),
            "a call with no jottings lists none: {}",
            written.body
        );
        assert!(
            written.body.contains("Times are in UTC"),
            "{}",
            written.body
        );
        assert!(
            !written.body.contains("Times are local"),
            "{}",
            written.body
        );
    }

    const EARLIER: &str = "Said here before it";

    /// Three rounds in Yuki's 1:1 with `agent`: one message; then two sent
    /// together, of which the second drives; then one more. Returns what
    /// the three rows steps were asked. `burst_fails` fails the second
    /// round's rows step.
    async fn rows_over_three_rounds(tag: &str, agent: &str, burst_fails: bool) -> Vec<String> {
        let mut i = Install::new(tag, &[("yuki", &[agent])]).await;
        let rows = Arc::new(Records::new(move |n| {
            (burst_fails && n == 1).then(|| anyhow::anyhow!("the provider is down"))
        }));
        let r = rows.clone();
        i.answer_with(move |_, phase| -> Rt {
            match phase {
                Phase::Rows => r.clone(),
                _ => Arc::new(Says::new("noted")),
            }
        });
        let chat = i.one_to_one("yuki", agent).await;
        let rounds: [&[&str]; 3] = [
            &["please water the plants"],
            &["also feed the cat", "and lock the door"],
            &["thanks"],
        ];
        for round in rounds {
            for text in round {
                i.says("yuki", chat, text).await;
            }
            let arrived = i.deliver().await;
            assert_eq!(
                arrived.iter().filter(|a| a.account.is_some()).count(),
                round.len(),
                "every message reached {agent}: {arrived:?}"
            );
            i.walk_burst(&arrived).await;
            i.deliver().await;
        }
        rows.asks()
    }

    /// **The rows step is handed what the burst said before the message it
    /// is about, and moves past it only once it has run** (#293).
    ///
    /// The first rows step in a room has no cursor to read from, and is
    /// handed the message alone. The second round is two messages sent
    /// together; only the second drives a walk, and its rows step is handed
    /// the first as said before it. That step ran, so the third round's is
    /// not handed either message again.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_rows_step_reads_the_bursts_earlier_messages_once() {
        let asked = rows_over_three_rounds("rows-read", "r1", false).await;
        assert_eq!(asked.len(), 3, "one rows step a round: {asked:#?}");
        assert!(
            !asked[0].contains(EARLIER),
            "the first rows step has nothing before it: {}",
            asked[0]
        );
        let (before, said) = asked[1]
            .split_once("What was said:")
            .expect("the rows prompt");
        assert!(
            before.contains(EARLIER) && before.contains("also feed the cat"),
            "the burst's first message is said before the one that drives: {}",
            asked[1]
        );
        assert!(
            said.contains("and lock the door"),
            "the burst's second message drives: {}",
            asked[1]
        );
        assert!(
            !before.contains("please water the plants"),
            "the first round was read already: {}",
            asked[1]
        );
        assert!(
            !asked[2].contains("also feed the cat") && !asked[2].contains("and lock the door"),
            "a rows step that ran is not handed the same messages again: {}",
            asked[2]
        );
    }

    /// **A burst is walked in the order its messages arrived** (#1898), not
    /// the order their copies were ready in. Each copy joins its room's queue
    /// from a task of its own, once its words are heard, and the newest in
    /// the queue drives. So a copy that took longer joined after the message
    /// sent next, and drove with that one "said before it": under a gate's
    /// load, two typed messages swapped so. Here Yuki's voice note is heard
    /// only once the message he typed after it is queued.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_burst_is_walked_in_the_order_it_arrived() {
        let mut i = Install::new("rows-order", &[("yuki", &["r3"])]).await;
        let rows = Arc::new(Records::new(|_| None));
        let r = rows.clone();
        i.answer_with(move |_, phase| -> Rt {
            match phase {
                Phase::Rows => r.clone(),
                _ => Arc::new(Says::new("noted")),
            }
        });
        let chat = i.one_to_one("yuki", "r3").await;
        // A first round, so the burst's rows step has a cursor to read from.
        i.says("yuki", chat, "please water the plants").await;
        let first = i.deliver().await;
        i.walk(&first).await;
        i.deliver().await;
        let voice = crate::dc::Viewtype::Voice;
        i.sends_file("yuki", chat, voice, "note.ogg", b"OggS-voice")
            .await;
        i.says("yuki", chat, "and lock the door").await;
        let arrived = i.deliver().await;
        let copies: Vec<&Arrived> = arrived.iter().filter(|a| a.account.is_some()).collect();
        assert_eq!(copies.len(), 2, "both reached r3: {arrived:?}");
        let (_, r3) = i.agent("r3");
        let note = Message::load_from_db(&r3, copies[0].msg_id).await.unwrap();
        assert_eq!(
            note.get_viewtype(),
            voice,
            "the note came first: {arrived:?}"
        );
        // **Its words, being heard** until the typed message is queued:
        // `words_of` awaits the same cell.
        let words = Arc::new(tokio::sync::OnceCell::new());
        crate::media::SAID
            .get_or_init(Default::default)
            .lock()
            .unwrap()
            .insert(note.rfc724_mid().to_string(), words.clone());
        let (hearing, being_heard) = tokio::sync::oneshot::channel::<()>();
        let (heard, hear) = tokio::sync::oneshot::channel::<()>();
        let w = words.clone();
        let holder = tokio::spawn(async move {
            w.get_or_init(|| async move {
                let _ = hearing.send(());
                let _ = hear.await;
                Some("please feed the cat".to_string())
            })
            .await;
        });
        being_heard.await.expect("the note is being heard");
        let queued = || {
            i.queues
                .lock()
                .unwrap()
                .values()
                .map(Vec::len)
                .sum::<usize>()
        };
        let typed_first = async {
            until(
                "the typed message queued while the note is heard",
                std::time::Duration::from_millis(5),
                || async {
                    match queued() {
                        0 => Err("nothing queued".to_string()),
                        _ => Ok(()),
                    }
                },
            )
            .await;
            let _ = heard.send(());
        };
        tokio::join!(i.walk_burst(&arrived), typed_first);
        holder.await.unwrap();
        let asked = rows.asks();
        assert_eq!(asked.len(), 2, "one rows step a round: {asked:#?}");
        let (before, said) = asked[1]
            .split_once("What was said:")
            .expect("the rows prompt");
        assert!(
            said.contains("and lock the door") && !before.contains("and lock the door"),
            "the message Yuki sent last drives the burst: {}",
            asked[1]
        );
        assert!(
            before.contains(EARLIER),
            "the note is said before it: {}",
            asked[1]
        );
    }

    /// **A rows step that failed read nothing, so the next one is handed
    /// the same messages again** (#293), rather than the cursor skipping
    /// past work nobody raised.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_rows_step_leaves_its_messages_for_the_next() {
        let asked = rows_over_three_rounds("rows-failed", "r2", true).await;
        assert_eq!(asked.len(), 3, "one rows step a round: {asked:#?}");
        let (before, _) = asked[2]
            .split_once("What was said:")
            .expect("the rows prompt");
        assert!(
            before.contains("also feed the cat") && before.contains("and lock the door"),
            "the failed step's messages were handed on: {}",
            asked[2]
        );
    }

    /// **The rows step is told what the reply sent** (#1056, Yuki: "Don't need
    /// a task to send me something"). Yuki asks for a file that is in the
    /// room's folder and the reply sends it with `send_file`; the rows step
    /// after it is told so, read from the outbox, not from the reply. Before,
    /// it saw nothing of the send, raised a row for it, and the row's work
    /// turn sent the file a second time.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_rows_step_is_told_the_file_the_reply_sent() {
        let mut i = Install::new("sent-in-reply", &[("yuki", &["sf1"])]).await;
        let conv = ConvId::direct(&address("sf1"), &address("yuki"));
        let room = vilago_tools::room_dir(&i.home, &conv).unwrap();
        std::fs::create_dir_all(&room).unwrap();
        // A real app: `send_file` reads an `.xdc` in the turn, and refuses
        // one it cannot read (#1062).
        std::fs::write(
            room.join("baseball-duel.xdc"),
            vilago_core::xdc::build(&[
                ("index.html", b"<p>duel</p>".as_slice()),
                ("manifest.toml", b"name = \"Baseball Duel\"\n".as_slice()),
            ]),
        )
        .unwrap();
        // Sent here before this message: not what this reply sent.
        std::fs::write(room.join("old-notes.md"), "notes").unwrap();
        vilago_core::Outbox::open(&i.home)
            .unwrap()
            .ask(
                &vilago_core::AgentId("sf1".into()),
                &conv,
                &room.join("old-notes.md").to_string_lossy(),
                "",
            )
            .unwrap();
        let rows = Arc::new(Records::new(|_| None));
        let r = rows.clone();
        i.answer_with(move |_, phase| -> Rt {
            match phase {
                Phase::Answer => Arc::new(Says::new("Sent: baseball-duel.xdc").calling(
                    "send_file",
                    serde_json::json!({"path": "baseball-duel.xdc", "shared": true}),
                )),
                Phase::Rows => r.clone(),
                _ => Arc::new(Says::new("noted")),
            }
        });
        let chat = i.one_to_one("yuki", "sf1").await;
        i.says("yuki", chat, "Can you send me the app?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let asked = rows.asks();
        assert_eq!(asked.len(), 1, "one rows step: {asked:#?}");
        assert!(
            asked[0].contains("Already done in the reply: it sent `baseball-duel.xdc`."),
            "the rows step wasn't told the reply sent the file: {}",
            asked[0]
        );
        assert!(
            !asked[0].contains("old-notes.md"),
            "a file sent before the message was counted as the reply's: {}",
            asked[0]
        );
    }

    /// **An agent with no login of its own tells the room how to give it
    /// one** (#269), not `explain_failure`'s guess that its login expired --
    /// the text has "oauth" in it, which the guess reads as expiry.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_with_no_login_of_its_own_says_so_in_the_room() {
        let mut i = Install::new("no-login", &[("yuki", &["x1"])]).await;
        const WHY: &str = "I have no model login of my own. Set oauth_token_file for me.";
        i.answer_with(|_, phase| -> Rt {
            match phase {
                Phase::Answer => Arc::new(Records::new(|_| {
                    Some(anyhow::Error::new(NoOwnLogin(WHY.into())))
                })),
                _ => Arc::new(Says::new("")),
            }
        });
        let chat = i.one_to_one("yuki", "x1").await;
        i.says("yuki", chat, "are you there?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        let seen = i.texts("yuki", chat).await;
        assert_eq!(
            seen,
            vec!["are you there?".to_string(), format!("[x1] {WHY}")],
            "the room was told the fix"
        );
    }

    /// **A one-to-one hears a credits refusal each time it fails** (#957;
    /// Yuki, 2026-10-10): the first time whole, then short, so the person is
    /// never left with silence.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_one_to_one_hears_a_refusal_each_time_it_fails() {
        let mut i = Install::new("no-credits", &[("yuki", &["x2"])]).await;
        i.answer_with(|_, phase| -> Rt {
            match phase {
                Phase::Answer => Arc::new(Records::new(|_| {
                    Some(anyhow::Error::new(vilago_core::Refused {
                        service: vilago_core::Service::OpenRouter,
                        kind: vilago_core::Kind::NoCredits,
                        until: None,
                        raw: "openrouter returned 402 Payment Required: {}".into(),
                    }))
                })),
                _ => Arc::new(Says::new("")),
            }
        });
        let chat = i.one_to_one("yuki", "x2").await;
        for text in ["are you there?", "hello?"] {
            i.says("yuki", chat, text).await;
            let arrived = i.deliver().await;
            i.walk(&arrived).await;
            i.deliver().await;
        }
        assert_eq!(
            i.texts("yuki", chat).await,
            vec![
                "are you there?".to_string(),
                "[x2] OpenRouter has no credits left, so I couldn't answer. Add some at \
                 openrouter.ai/settings/credits, then write to me again."
                    .to_string(),
                "hello?".to_string(),
                "[x2] OpenRouter still has no credits.".to_string(),
            ]
        );
    }

    /// **A job's fire does not say a refusal again** (#957, review): the
    /// short line answers a person's message. A job firing every five
    /// minutes into a one-to-one would otherwise say it 288 times a day.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_jobs_fire_does_not_say_a_refusal_again() {
        let mut i = Install::new("no-credits-job", &[("yuki", &["x4"])]).await;
        i.answer_with(|_, phase| -> Rt {
            match phase {
                Phase::Answer => Arc::new(Records::new(|_| {
                    Some(anyhow::Error::new(vilago_core::Refused {
                        service: vilago_core::Service::OpenRouter,
                        kind: vilago_core::Kind::NoCredits,
                        until: None,
                        raw: "openrouter returned 402 Payment Required: {}".into(),
                    }))
                })),
                _ => Arc::new(Says::new("")),
            }
        });
        let chat = i.one_to_one("yuki", "x4").await;
        i.says("yuki", chat, "are you there?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        let s = vilago_core::Schedules::open(&i.home)
            .unwrap()
            .create(
                vilago_core::ConvId::direct(
                    &crate::hermetic::address("x4"),
                    &crate::hermetic::address("yuki"),
                ),
                "*/5 * * * *".into(),
                "say the reminder".into(),
                true,
                vilago_core::HumanId("yuki".into()),
                None,
                None,
                false,
                vilago_core::now(),
            )
            .unwrap();
        for _ in 0..2 {
            let (inst, ctx, chat_id) =
                crate::schedules::schedule_fire_account(&i.accounts, &i.st.registry, &s)
                    .await
                    .expect("a member account in the room");
            crate::schedules::fire_scheduled(&i.home, &i.accounts, &i.st, &s, &inst, &ctx, chat_id)
                .await
                .expect("fire_scheduled");
            i.deliver().await;
        }
        assert_eq!(
            i.texts("yuki", chat).await,
            vec![
                "are you there?".to_string(),
                "[x4] OpenRouter has no credits left, so I couldn't answer. Add some at \
                 openrouter.ai/settings/credits, then write to me again."
                    .to_string(),
            ]
        );
    }

    /// Yuki asks `agent` for something in their 1:1, and the message is
    /// delivered -- nothing walked. The chat, on Yuki's account.
    async fn asked_in_a_one_to_one(i: &Install, agent: &str) -> ChatId {
        let chat = i.one_to_one("yuki", agent).await;
        i.says("yuki", chat, "make me an agent that watches the deploys")
            .await;
        i.deliver().await;
        chat
    }

    /// **A failed creation asked for in a 1:1 is said there.** `say_as`
    /// looked in `st.rooms`, which never holds a 1:1, so it said nothing.
    /// MEASURED 2026-09-22 00:13:31: "and could not say so in the room".
    #[tokio::test(flavor = "multi_thread")]
    async fn say_as_reaches_the_one_to_one_it_was_asked_in() {
        let i = Install::new("say-as", &[("yuki", &["p1"])]).await;
        assert!(
            crate::state::devrig(&i.home).load().rooms.is_empty(),
            "no `vilago group` room, as on a first run"
        );
        let chat = asked_in_a_one_to_one(&i, "p1").await;
        let req = vilago_core::Pending {
            kind: vilago_core::AgentKind::Agent,
            seq: 2,
            proposal: 1,
            human: vilago_core::HumanId("yuki".into()),
            asked_by: vilago_core::AgentId("p1".into()),
            conv: ConvId::direct(&address("p1"), &address("yuki")),
            purpose: "watch the deploys".into(),
            provider: None,
            model: None,
            room: false,
            persona: Default::default(),
            job: None,
            card: None,
            request: None,
            row: None,
        };
        say_as(i.agents_manager(), &i.st, &req, "I could not make it")
            .await
            .expect("said");
        i.deliver().await;
        let seen = i.texts("yuki", chat).await;
        assert_eq!(
            seen.last().map(String::as_str),
            Some("I could not make it"),
            "{seen:?}"
        );
    }

    /// **An install asked for in a 1:1 is reported there.** The install
    /// path reports through `say_from`, and its first version copied
    /// `say_as`'s body from before `say_as` stopped reading `st.rooms`.
    #[tokio::test(flavor = "multi_thread")]
    async fn say_from_reaches_the_one_to_one_it_was_asked_in() {
        let i = Install::new("say-from", &[("yuki", &["p2"])]).await;
        assert!(
            crate::state::devrig(&i.home).load().rooms.is_empty(),
            "no `vilago group` room, as on a first run"
        );
        let chat = asked_in_a_one_to_one(&i, "p2").await;
        say_from(
            i.agents_manager(),
            &i.st,
            &vilago_core::HumanId("yuki".into()),
            &vilago_core::AgentId("p2".into()),
            &ConvId::direct(&address("p2"), &address("yuki")),
            "ripgrep is installed",
        )
        .await
        .expect("said");
        i.deliver().await;
        let seen = i.texts("yuki", chat).await;
        assert_eq!(
            seen.last().map(String::as_str),
            Some("ripgrep is installed"),
            "{seen:?}"
        );
    }
}

/// **A work turn that stops for an install, and what a routed turn's tools
/// are handed** -- what the source check `the_call_sites_are_wired` read in
/// `work_turn` and `take_turn_on`.
#[cfg(test)]
mod what_the_tools_are_handed {
    use super::*;
    use crate::rooms::find_by_grpid;
    use crate::rooms::seat_of;
    use crate::work::work_turn;
    use crate::work::Work;
    use vilago_core::ConvId;
    use vilago_core::EventKind;
    use vilago_core::Memory;
    use vilago_core::Timeline;
    use vilago_tools::Requester;

    type Rt = Arc<dyn vilago_core::Runtime + Send + Sync>;

    /// Whether this kernel can confine `run`; the tools' own tests skip
    /// without it, for the same reason.
    fn confinable() -> bool {
        vilago_sandbox::landlock_for_tests()
    }

    /// A row Yuki asked `agent` for in the group "crew", then `agent`'s work
    /// turn on it. The work turn runs a command that is not installed, and
    /// if `asks` it puts an install question out for the row -- what
    /// `install_tool` records, which needs mise to reach -- and stops without
    /// `task_act`. Returns the row, what the seat recorded, and the turn's
    /// runtime.
    async fn a_work_turn(
        tag: &str,
        agent: &str,
        asks: bool,
    ) -> (vilago_core::TaskId, Vec<String>, Arc<Says>) {
        let mut i = Install::new(tag, &[("yuki", &[agent])]).await;
        let (inst, _) = i.agent(agent);
        let key = inst.key();
        let group = i.group("yuki", "crew", &[agent]).await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let conv = ConvId(grpid);
        let first = i.deliver().await;
        i.walk(&first).await;
        let id = vilago_core::Tasks::open(&i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(vilago_core::Party::Human {
                    human: inst.human.clone(),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("src/fib.go").unwrap(),
                to: vilago_core::Party::Agent {
                    instance: key.clone(),
                },
                ..Default::default()
            })
            .unwrap()
            .id;

        let (home, row, human, asked_by, c) = (
            i.home.clone(),
            id.clone(),
            inst.human.clone(),
            inst.agent.clone(),
            conv.clone(),
        );
        let work = Arc::new(
            Says::new("go is not installed; I asked for it")
                .calling(
                    "run",
                    serde_json::json!({"command": "no-such-command-346 --version"}),
                )
                .on_ask(move || {
                    if asks {
                        vilago_core::Installs::open(&home)
                            .unwrap()
                            .propose_for(
                                &human,
                                &asked_by,
                                &c,
                                &vilago_core::TurnId::generated("work"),
                                "go",
                                "1.27.1",
                                "core:go",
                                Some(&row),
                            )
                            .unwrap();
                    }
                }),
        );
        let w = work.clone();
        i.answer_with(move |_, phase| -> Rt {
            match phase {
                Phase::Work { .. } => w.clone(),
                _ => Arc::new(Says::new("")),
            }
        });
        crate::work::as_if_its_wake_started_it(&i.home);
        work_turn(
            &Work {
                handed_on: false,
                home: i.home.clone(),
                accounts: i.accounts.clone(),
                st: Arc::new(i.st.clone()),
                key: key.clone(),
                requester: Some(Requester::Owner),
                unattended: false,
            },
            &id,
        )
        .await
        .expect("the work turn");
        // Every turn it set off has run: a second ask is not still on its way.
        crate::work::until_no_work_is_owed(&i.home).await;
        assert_eq!(work.asks().len(), 1, "the work turn was asked once");

        let seat = seat_of(&i.st.registry, &key).expect("a seat");
        let recorded = Timeline::open(&i.home, &seat)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.kind {
                EventKind::Decision { what, .. } => Some(what),
                _ => None,
            })
            .collect();
        (id, recorded, work)
    }

    /// **A work turn that stopped for an install says so** (#346), in the
    /// seat, rather than that it left the row where it was -- which is what
    /// the same turn records with no question out.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_work_turn_waiting_on_an_install_says_so() {
        let (id, recorded, _) = a_work_turn("work-waits", "w1", true).await;
        let key = InstanceKey::new("yuki", "w1");
        assert!(
            recorded.contains(&format!("{key} is waiting on an install for {}", id.0)),
            "{recorded:?}"
        );
        assert!(
            !recorded.contains(&format!("{key} left {} where it was", id.0)),
            "{recorded:?}"
        );

        let (id, recorded, _) = a_work_turn("work-left", "w2", false).await;
        let key = InstanceKey::new("yuki", "w2");
        assert!(
            recorded.contains(&format!("{key} left {} where it was", id.0)),
            "with no question out, the row was left: {recorded:?}"
        );
    }

    /// **A Codex agent's work turn it declines hands its row back** (#1250;
    /// deploy's review of #1259): the decline lasts while the agent is on
    /// Codex, so the row isn't left Claimed to be tried again. It is
    /// declined by the agent, with the reason as its note, and the turn
    /// leaves no "left it where it was". The runtime stands in for the
    /// decline, which a scripted runtime never reaches.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_work_turn_codex_declines_hands_its_row_back() {
        const WHY: &str = "I only answer Yuki: I run on Codex, which can't keep Yuki's login \
                           safe in a turn somebody else asks for.";
        struct Declines;
        impl vilago_core::Runtime for Declines {
            fn name(&self) -> &str {
                "declines"
            }
            fn continuity(&self) -> vilago_core::Continuity {
                vilago_core::Continuity::Harness
            }
            fn tool_reach(&self) -> vilago_core::ToolReach {
                vilago_core::ToolReach::Surface
            }
            fn ask(&self, _: vilago_core::Ask<'_>) -> anyhow::Result<vilago_core::Answer> {
                Err(anyhow::Error::new(crate::credentials::CodexDeclines(
                    WHY.into(),
                )))
            }
        }
        let mut i = Install::new("work-codex-declines", &[("yuki", &["w9"])]).await;
        let (inst, _) = i.agent("w9");
        let key = inst.key();
        let group = i.group("yuki", "crew", &["w9"]).await;
        // A first message, so the group reaches w9's account and has a board.
        i.says("yuki", group, "hello").await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let conv = ConvId(grpid);
        let first = i.deliver().await;
        i.walk(&first).await;
        let tasks = vilago_core::Tasks::open(&i.home).unwrap();
        let id = tasks
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(vilago_core::Party::Human {
                    human: inst.human.clone(),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("src/fib.go").unwrap(),
                to: vilago_core::Party::Agent {
                    instance: key.clone(),
                },
                ..Default::default()
            })
            .unwrap()
            .id;
        i.answer_with(move |_, phase| -> Rt {
            match phase {
                Phase::Work { .. } => Arc::new(Declines),
                _ => Arc::new(Says::new("")),
            }
        });
        crate::work::as_if_its_wake_started_it(&i.home);
        let _ = work_turn(
            &Work {
                handed_on: false,
                home: i.home.clone(),
                accounts: i.accounts.clone(),
                st: Arc::new(i.st.clone()),
                key: key.clone(),
                requester: Some(Requester::Other {
                    address: "bob@x".into(),
                    party: None,
                }),
                unattended: false,
            },
            &id,
        )
        .await;
        crate::work::until_no_work_is_owed(&i.home).await;
        let row = tasks
            .sweep(vilago_core::Sweep::Tick)
            .unwrap()
            .rows
            .into_iter()
            .find(|r| r.id == id)
            .expect("the row");
        assert_eq!(row.state, vilago_core::State::Declined, "{row:?}");
        assert_eq!(row.outcome_note.as_deref(), Some(WHY));
        let last = tasks.history(&id).unwrap().pop().expect("its moves");
        assert_eq!(
            last.by,
            Some(vilago_core::Party::Agent {
                instance: key.clone()
            }),
            "declined by the agent"
        );
        let seat = seat_of(&i.st.registry, &key).expect("a seat");
        let left = Timeline::open(&i.home, &seat)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .any(|e| matches!(e.kind, EventKind::Decision { what, .. } if what.contains("where it was")));
        assert!(!left, "it said it left the row where it was");
        // The decline is the move the room is told: no "stopped on ... It's
        // still w9's" beside it.
        let card = crate::board::cards(&i.home)
            .load()
            .by_conv
            .get(&conv.slug())
            .cloned()
            .expect("the group's card");
        let raw = i.accounts[&card.account]
            .get_webxdc_status_updates(
                deltachat::message::MsgId::new(card.msg),
                deltachat::webxdc::StatusUpdateSerial::new(0),
            )
            .await
            .unwrap();
        let stopped: Vec<String> = serde_json::from_str::<Vec<serde_json::Value>>(&raw)
            .unwrap()
            .into_iter()
            .filter_map(|u| u["info"].as_str().map(str::to_string))
            .filter(|l| l.contains("stopped on"))
            .collect();
        assert!(stopped.is_empty(), "{stopped:?}");
    }

    /// **A routed work turn's tools are handed its row** (#346): `run` of a
    /// command that is not installed says the row comes back when the
    /// install finishes, naming it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_routed_work_turns_tools_are_handed_its_row() {
        if !confinable() {
            return;
        }
        let (id, _, work) = a_work_turn("work-row", "w3", false).await;
        let ran = &work.asks()[0].tool_results;
        assert_eq!(ran.len(), 1, "{ran:?}");
        assert!(
            ran[0].contains(&format!(
                "Then stop, without `task_act`: {} comes back to you",
                id.0
            )),
            "{}",
            ran[0]
        );
    }

    /// **A work turn names its room as the room's members see it** (#678):
    /// what it remembers there is filed under the group's own name. The group
    /// is in no `st.rooms` list -- `Install::group` records none -- and the
    /// name a work turn was given was the grpid.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_work_turn_names_its_room_by_the_chats_own_name() {
        let mut i = Install::new("work-room-name", &[("yuki", &["w4"])]).await;
        let (inst, _) = i.agent("w4");
        let key = inst.key();
        let group = i.group("yuki", "crew", &["w4"]).await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let conv = ConvId(grpid);
        // Said in, so the group reaches w4's account: a chat it does not
        // have is named by its grpid, which is all it can be named by.
        i.says("yuki", group, "hello crew").await;
        let first = i.deliver().await;
        i.walk(&first).await;
        let id = vilago_core::Tasks::open(&i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(vilago_core::Party::Human {
                    human: inst.human.clone(),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("notes.md").unwrap(),
                to: vilago_core::Party::Agent {
                    instance: key.clone(),
                },
                ..Default::default()
            })
            .unwrap()
            .id;
        let work = Arc::new(Says::new("noted").calling(
            "remember",
            serde_json::json!({"text": "the crew ships on Fridays"}),
        ));
        let w = work.clone();
        i.answer_with(move |_, phase| -> Rt {
            match phase {
                Phase::Work { .. } => w.clone(),
                _ => Arc::new(Says::new("")),
            }
        });
        crate::work::as_if_its_wake_started_it(&i.home);
        work_turn(
            &Work {
                handed_on: false,
                home: i.home.clone(),
                accounts: i.accounts.clone(),
                st: Arc::new(i.st.clone()),
                key: key.clone(),
                requester: Some(Requester::Owner),
                unattended: false,
            },
            &id,
        )
        .await
        .expect("the work turn");
        let kept = Memory::open(&i.home, &key).unwrap().all().unwrap();
        assert_eq!(kept.len(), 1, "{kept:?} {:?}", work.asks());
        assert_eq!(
            kept[0].provenance.conv_name.as_deref(),
            Some("crew"),
            "{kept:?}"
        );
    }

    /// **Each agent answers a message as what its sender is to IT** (#673).
    /// In a group of Yuki, Sam, Yuki's j1 and Sam's s1, Sam asks j1 to recall,
    /// and j1 shows him nothing learned in Yuki's one-to-one, whichever
    /// account claimed the message. The requester used to be resolved once,
    /// against the claiming account: when s1's copy came first, j1 answered
    /// Sam as Yuki, with Yuki's memory open to him. And Sam's `@j1` reaches j1
    /// whichever account claimed (#663).
    #[tokio::test(flavor = "multi_thread")]
    async fn each_agent_answers_a_message_as_what_its_sender_is_to_it() {
        for s1_claims in [true, false] {
            let mut i = Install::new(
                &format!("asker-{s1_claims}"),
                &[("yuki", &["j1"]), ("sam", &["s1"])],
            )
            .await;
            let (j1, _) = i.agent("j1");
            let (s1, _) = i.agent("s1");
            let memory = Memory::open(&i.home, &j1.key()).unwrap();
            for (text, audience) in [
                (
                    "the launch is friday",
                    vec![address("yuki"), address("sam")],
                ),
                ("yuki's bank is the credit union", vec![address("yuki")]),
            ] {
                memory
                    .remember(
                        text,
                        vilago_core::memory::Provenance {
                            conv: ConvId("elsewhere".into()),
                            conv_name: Some("elsewhere".into()),
                            audience,
                            audience_resolved: true,
                            learned_at: "0".into(),
                            ring: false,
                        },
                    )
                    .unwrap();
            }
            let j1_says = Arc::new(
                Says::new("that is what I remember")
                    .calling("recall", serde_json::json!({"query": ""})),
            );
            let (j1_key, said) = (j1.key(), j1_says.clone());
            i.answer_with(move |key, phase| -> Rt {
                match phase {
                    Phase::Answer if *key == j1_key => said.clone(),
                    _ => Arc::new(Says::new("")),
                }
            });
            let group = i.group("yuki", "crew", &["sam", "j1", "s1"]).await;
            let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
                .await
                .unwrap()
                .grpid;
            i.says("yuki", group, "welcome, Sam").await;
            let first = i.deliver().await;
            i.walk(&first).await;
            i.deliver().await;
            let sams = find_by_grpid(i.person("sam"), &grpid)
                .await
                .unwrap()
                .expect("the group reached Sam");
            sams.accept(i.person("sam")).await.unwrap();
            i.says("sam", sams, "@j1 what do you remember?").await;
            let mut arrived = i.deliver().await;
            // The copy on the claiming account first: the first walked claims.
            let claimer = if s1_claims { s1.account } else { j1.account };
            arrived.sort_by_key(|a| a.account != Some(claimer));
            assert_eq!(arrived[0].account, Some(claimer));
            i.walk(&arrived).await;

            let to_sam: Vec<_> = j1_says
                .asks()
                .into_iter()
                .filter(|a| a.message.contains("what do you remember?"))
                .collect();
            assert_eq!(
                to_sam.len(),
                1,
                "s1 claims: {s1_claims}; j1 answered Sam once"
            );
            // **Recall ran**: what j1 learned with Sam there is shown to him.
            assert!(
                to_sam[0]
                    .tool_results
                    .iter()
                    .any(|r| r.contains("the launch is friday")),
                "s1 claims: {s1_claims}; recall showed Sam nothing: {:?}",
                to_sam[0].tool_results
            );
            for r in &to_sam[0].tool_results {
                assert!(
                    !r.contains("credit union"),
                    "s1 claims: {s1_claims}; Yuki's one-to-one reached Sam: {r}"
                );
            }
        }
    }

    /// **A routed answer turn is handed who is in the room** (#299), in its
    /// text and in its tools, and records what it pasted. In a group with Yuki
    /// and Sam, the first answer turn is pasted what h1 learned with both
    /// there and not what it learned in Yuki's 1:1. Sam, who is not h1's
    /// owner, asks it to `recall`, and is shown the first and not the second;
    /// his turn starts fresh (#1168), so it is pasted the first again, and
    /// only that. Yuki's next turn there continues his conversation and is not
    /// pasted it again. And Yuki's 1:1 answer turn afterwards is
    /// told of the group, a conversation everybody in the 1:1 was in.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_routed_turns_tools_are_handed_who_is_here() {
        let mut i = Install::new("recall-here", &[("yuki", &["h1"]), ("sam", &[])]).await;
        let (inst, _) = i.agent("h1");
        let memory = Memory::open(&i.home, &inst.key()).unwrap();
        for (text, audience) in [
            (
                "the launch is friday",
                vec![address("yuki"), address("sam")],
            ),
            ("yuki's bank is the credit union", vec![address("yuki")]),
        ] {
            memory
                .remember(
                    text,
                    vilago_core::memory::Provenance {
                        conv: ConvId("elsewhere".into()),
                        conv_name: Some("elsewhere".into()),
                        audience,
                        audience_resolved: true,
                        learned_at: "0".into(),
                        ring: false,
                    },
                )
                .unwrap();
        }
        let answer = Arc::new(
            Says::new("that is what I remember")
                .calling("recall", serde_json::json!({"query": ""})),
        );
        let a = answer.clone();
        i.answer_with(move |_, phase| -> Rt {
            match phase {
                Phase::Answer => a.clone(),
                _ => Arc::new(Says::new("")),
            }
        });
        let group = i.group("yuki", "crew", &["sam", "h1"]).await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        // A group is sent to its members with its first message.
        i.says("yuki", group, "welcome, Sam").await;
        let first = i.deliver().await;
        i.walk(&first).await;
        i.deliver().await;
        // Sam's own copy of the group, accepted as Sam would in the app.
        let sams = find_by_grpid(i.person("sam"), &grpid)
            .await
            .unwrap()
            .expect("the group reached Sam");
        sams.accept(i.person("sam")).await.unwrap();
        i.says("sam", sams, "h1, what do you remember?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;

        let asks = answer.asks();
        let to_sam: Vec<_> = asks
            .iter()
            .filter(|a| a.message.contains("what do you remember?"))
            .collect();
        assert_eq!(to_sam.len(), 1, "h1 answered Sam once: {} asks", asks.len());
        let recalled = &to_sam[0].tool_results;
        assert_eq!(recalled.len(), 1, "{recalled:?}");
        assert!(
            recalled[0].contains("the launch is friday"),
            "what h1 learned with Sam there is shown to Sam: {}",
            recalled[0]
        );
        assert!(
            !recalled[0].contains("credit union"),
            "what h1 learned in Yuki's 1:1 is not: {}",
            recalled[0]
        );

        let header = vilago_core::memory::PASTE_HEADER;
        let pasted: Vec<&str> = asks
            .iter()
            .map(|a| a.message.as_str())
            .filter(|m| m.contains("welcome, Sam") && m.contains(header))
            .filter(|m| !m.contains("what do you remember?"))
            .collect();
        assert_eq!(pasted.len(), 1, "the first answer turn was pasted into");
        assert!(
            pasted[0].contains("the launch is friday") && !pasted[0].contains("credit union"),
            "{}",
            pasted[0]
        );
        // Sam's turn is one h1's person didn't ask for, so it starts fresh
        // (#1168): it hasn't the paste Yuki's turn had, and is pasted again
        // what everybody here was present for, and only that.
        assert!(
            to_sam[0].message.contains(header)
                && to_sam[0].message.contains("the launch is friday")
                && !to_sam[0].message.contains("credit union"),
            "Sam's fresh turn: {}",
            to_sam[0].message
        );
        // Yuki's next turn there continues his conversation, which Sam's
        // didn't touch: recorded as shown, so not pasted again.
        i.says("yuki", group, "h1, one more thing").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let yukis: Vec<String> = answer
            .asks()
            .iter()
            .map(|a| a.message.clone())
            .filter(|m| m.contains("one more thing"))
            .collect();
        assert_eq!(yukis.len(), 1, "{yukis:#?}");
        assert!(
            !yukis[0].contains(header),
            "what was pasted into Yuki's turn was pasted again: {}",
            yukis[0]
        );

        let dm = i.one_to_one("yuki", "h1").await;
        i.says("yuki", dm, "anything new?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let asks = answer.asks();
        let in_the_dm: Vec<&str> = asks
            .iter()
            .map(|a| a.message.as_str())
            .filter(|m| m.contains("anything new?"))
            .collect();
        assert_eq!(in_the_dm.len(), 1, "{in_the_dm:#?}");
        assert!(
            in_the_dm[0].contains("[your other conversations"),
            "the 1:1's answer turn was told of the group: {}",
            in_the_dm[0]
        );
    }
}

/// **An agent's work in one room does not wait for its work in another**
/// (#618), and its rows in one room still run one at a time, oldest first.
/// Through `deliver_wakes`, which hands rows Yuki asked for to the agent in
/// process.
#[cfg(test)]
mod work_in_two_rooms {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;
    use vilago_core::ConvId;

    type Rt = Arc<dyn vilago_core::Runtime + Send + Sync>;

    /// What the work turns did, in order: `start <row>` and `end <row>`.
    #[derive(Default)]
    struct Seen {
        said: Mutex<Vec<String>>,
        changed: std::sync::Condvar,
    }

    impl Seen {
        /// Says `start <row>`, waits up to `wait` for any second turn to
        /// start, then says `end <row>`. Runs inside the turn's ask, which is
        /// on a blocking thread.
        fn turn(&self, row: &str, wait: Duration) {
            let mut said = self.said.lock().unwrap();
            said.push(format!("start {row}"));
            self.changed.notify_all();
            let (mut said, _) = self
                .changed
                .wait_timeout_while(said, wait, |s| {
                    s.iter().filter(|l| l.starts_with("start ")).count() < 2
                })
                .unwrap();
            said.push(format!("end {row}"));
            self.changed.notify_all();
        }

        /// The lines once there are `n`, or whatever there is after a minute.
        async fn lines(&self, n: usize) -> Vec<String> {
            let until = std::time::Instant::now() + Duration::from_secs(60);
            loop {
                let said = self.said.lock().unwrap().clone();
                if said.len() >= n || std::time::Instant::now() > until {
                    return said;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }

    /// Yuki's install with `agent` in the groups "room a" and "room b", whose
    /// work turns each run [`Seen::turn`] with `wait`.
    async fn two_rooms(
        tag: &str,
        agent: &str,
        wait: Duration,
    ) -> (Install, Arc<Seen>, ConvId, ConvId) {
        let mut i = Install::new(tag, &[("yuki", &[agent])]).await;
        let seen = Arc::new(Seen::default());
        let s = seen.clone();
        i.answer_with(move |_, phase| -> Rt {
            match phase {
                Phase::Work { task, .. } => {
                    let (s, row) = (s.clone(), task.0.clone());
                    Arc::new(Says::new("").on_ask(move || s.turn(&row, wait)))
                }
                _ => Arc::new(Says::new("")),
            }
        });
        let mut convs = Vec::new();
        for name in ["room a", "room b"] {
            let group = i.group("yuki", name, &[agent]).await;
            let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
                .await
                .unwrap()
                .grpid;
            convs.push(ConvId(grpid));
        }
        let first = i.deliver().await;
        i.walk(&first).await;
        let b = convs.pop().unwrap();
        let a = convs.pop().unwrap();
        (i, seen, a, b)
    }

    /// A row Yuki asked `agent` for in `conv`, about `file`. Two rows about one
    /// file in one room would make the second wait for the first, so each row
    /// here gets its own.
    fn yuki_asks(i: &Install, agent: &str, conv: &ConvId, file: &str) -> String {
        let (inst, _) = i.agent(agent);
        vilago_core::Tasks::open(&i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(vilago_core::Party::Human {
                    human: inst.human.clone(),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new(file).unwrap(),
                to: vilago_core::Party::Agent {
                    instance: inst.key(),
                },
                ..Default::default()
            })
            .unwrap()
            .id
            .0
    }

    /// **One room in two installs is two lanes** (#683). Both installs have
    /// Yuki's one-to-one with wl4, named the same in both, and a row for wl4
    /// in it. Each turn waits up to 20 s for another to start: one lane for
    /// the two ran them start, end, start, end.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_same_room_in_two_installs_is_worked_at_the_same_time() {
        let seen = Arc::new(Seen::default());
        let mut installs = Vec::new();
        for tag in ["lanes-home-a", "lanes-home-b"] {
            let mut i = Install::new(tag, &[("yuki", &["wl4"])]).await;
            let s = seen.clone();
            i.answer_with(move |_, phase| -> Rt {
                match phase {
                    Phase::Work { task, .. } => {
                        let (s, row) = (s.clone(), task.0.clone());
                        Arc::new(
                            Says::new("").on_ask(move || s.turn(&row, Duration::from_secs(20))),
                        )
                    }
                    _ => Arc::new(Says::new("")),
                }
            });
            i.one_to_one("yuki", "wl4").await;
            let room = ConvId::direct(&address("wl4"), &address("yuki"));
            yuki_asks(&i, "wl4", &room, "docs/a.md");
            installs.push(i);
        }
        for i in &installs {
            crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
                .await
                .unwrap();
        }
        let lines = seen.lines(4).await;
        assert_eq!(lines.len(), 4, "both rows were worked: {lines:?}");
        assert!(
            lines[..2].iter().all(|l| l.starts_with("start ")),
            "the second install's row started only after the first's ended: {lines:?}"
        );
    }

    /// **Two rooms, at the same time.** Each turn waits up to 20 s for the
    /// other to start. One lane per agent ran the second only after the
    /// first gave up waiting: start, end, start, end.
    #[tokio::test(flavor = "multi_thread")]
    async fn rows_in_two_rooms_are_worked_at_the_same_time() {
        let (i, seen, a, b) = two_rooms("lanes-two", "wl1", Duration::from_secs(20)).await;
        let (in_a, in_b) = (
            yuki_asks(&i, "wl1", &a, "docs/a.md"),
            yuki_asks(&i, "wl1", &b, "docs/b.md"),
        );
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        let lines = seen.lines(4).await;
        assert_eq!(lines.len(), 4, "both rows were worked: {lines:?}");
        let started: std::collections::BTreeSet<_> = lines[..2].iter().cloned().collect();
        assert_eq!(
            started,
            [format!("start {in_a}"), format!("start {in_b}")]
                .into_iter()
                .collect(),
            "the second room's row started before the first's ended: {lines:?}"
        );
    }

    /// **One room, one turn at a time**, which is what the lane is for: a
    /// second turn there would resume the same session. The first row is
    /// handed over and starts, waiting 5 s for a second turn to start. The
    /// second row is asked for and handed over in a delivery of its own while
    /// the first is running, and must start only after the first ends.
    ///
    /// And the agent is owed work while the first runs, so the stranded-row
    /// sweep does not see it idle.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_row_in_the_same_room_waits_for_the_first() {
        let (i, seen, a, _) = two_rooms("lanes-one", "wl2", Duration::from_secs(5)).await;
        let first = yuki_asks(&i, "wl2", &a, "docs/a.md");
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        assert_eq!(seen.lines(1).await, vec![format!("start {first}")]);
        assert!(
            crate::work::OwedWork::busy(&i.home).contains(&i.agent("wl2").0.key()),
            "owed work while the first row runs"
        );
        let second = yuki_asks(&i, "wl2", &a, "docs/b.md");
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        assert_eq!(
            seen.lines(4).await,
            vec![
                format!("start {first}"),
                format!("end {first}"),
                format!("start {second}"),
                format!("end {second}"),
            ]
        );
    }
}

/// **`learn_keys` at boot, for a person recorded with no key** (#655).
#[cfg(test)]
mod learning_keys {
    use super::*;
    use crate::keys::learn_keys;

    /// **A person who has a key keeps it**, whatever other key carries their
    /// address. `learn_keys` used to add whichever key dc-core returned for
    /// the address, at every boot.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_person_with_a_key_keeps_it() {
        let mut i = Install::new("learn-keeps", &[("yuki", &["lk1"])]).await;
        i.add_other_key_for("yuki").await;
        let before = i.st.registry.humans[0].fingerprints.clone();
        assert_eq!(before.len(), 1);
        let mut st = i.st.clone();
        assert!(!learn_keys(i.agents_manager(), &mut st).await.unwrap());
        assert_eq!(st.registry.humans[0].fingerprints, before);
    }

    /// **A person with no key is bound to the one key carrying their
    /// address, and to nothing when two do**: two keys under one address is
    /// a person this cannot tell from somebody else.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_person_with_none_is_bound_to_the_one_key_and_not_to_two() {
        let mut i = Install::new("learn-none", &[("yuki", &["lk2"])]).await;
        let theirs = i.st.registry.humans[0].fingerprints.clone();
        i.st.registry.humans[0].fingerprints.clear();
        let mut st = i.st.clone();
        assert!(learn_keys(i.agents_manager(), &mut st).await.unwrap());
        assert_eq!(st.registry.humans[0].fingerprints, theirs, "their own key");

        i.add_other_key_for("yuki").await;
        let mut st = i.st.clone();
        assert!(!learn_keys(i.agents_manager(), &mut st).await.unwrap());
        assert!(
            st.registry.humans[0].fingerprints.is_empty(),
            "two keys carry the address, so neither"
        );
    }
}

/// **Each agent's key, recorded from its own account** (#655, D7).
#[cfg(test)]
mod learning_agent_keys {
    use super::*;

    /// **An agent is recorded with the key its own account signs with**:
    /// when it is made (`onboarding::add_agent`, which `Install::new` goes
    /// through), and again at boot for an install from before agents kept
    /// one. Another key carrying its address changes nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_is_recorded_with_its_own_accounts_key() {
        let mut i = Install::new("learn-agent", &[("yuki", &["la1", "la2"])]).await;
        let mut own = Vec::new();
        for inst in i.st.registry.instances.clone() {
            let key = crate::rooms::own_key(&i.accounts[&inst.account]).await;
            assert!(key.is_some());
            assert_eq!(inst.key, key, "{} when made", inst.agent.0);
            own.push(key);
        }
        assert_ne!(own[0], own[1]);
        i.add_other_key_for("la2").await;

        let mut st = i.st.clone();
        for inst in &mut st.registry.instances {
            inst.key = None;
        }
        assert!(crate::keys::learn_agent_keys(i.agents_manager(), &mut st).await);
        let keys: Vec<Option<String>> = st
            .registry
            .instances
            .iter()
            .map(|i| i.key.clone())
            .collect();
        assert_eq!(keys, own, "at boot");
        assert!(
            !crate::keys::learn_agent_keys(i.agents_manager(), &mut st).await,
            "unchanged"
        );
    }
}

/// **A person whose Delta Chat moves to a new address with the same key is
/// still their agents' person** (Yuki on base, 2026-09-29). dc-core follows
/// the key and gives its contact the new address; the harness has to follow
/// too, or the agent is told its person writes from the old address, their
/// one-to-one is somewhere else, and their card cannot be sent.
#[cfg(test)]
mod a_person_whose_address_moved {
    use super::*;
    use crate::keys::follow_the_sender;
    use crate::rooms::presence;
    use crate::rooms::reach_conv;
    use crate::rooms::seat_of;
    use crate::state::load_state;
    use vilago_core::ConvId;

    /// **Mail to a person's moved address reaches them**, as a relay delivers
    /// to whichever address dc-core picks. dc-core addresses a message by the
    /// relays signed into the person's key, so after a move an agent writes to
    /// the old address or the new one -- a race inside dc-core, which made
    /// `their_agent_follows_their_key_to_the_new_address` fail whenever the
    /// new side won and the harness dropped the mail. Here the envelope says
    /// the new address every time: a real message from j1, its recipient the
    /// one dc-core's new side gives.
    #[tokio::test(flavor = "multi_thread")]
    async fn mail_to_a_moved_address_reaches_its_person() {
        let i = Install::new("moved-route", &[("yuki", &["j1"])]).await;
        let dm = i.one_to_one("yuki", "j1").await;
        let moved = i.moves("yuki", "yuki-moved").await;
        let (_, j1) = i.agent("j1");
        let yuki = deltachat::contact::Contact::lookup_id_by_addr(
            &j1,
            &address("yuki"),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .expect("Yuki is a contact of j1's");
        let chat = ChatId::create_for_contact(&j1, yuki).await.unwrap();
        chat::send_text_msg(&j1, chat, "to the new address".into())
            .await
            .unwrap();
        let mut mail = i.sent_by(&j1).await.take_where(|_| true);
        assert_eq!(mail.len(), 1, "one message from j1");
        mail[0].to = vec![moved.clone()];
        let mut got = Vec::new();
        for a in i
            .hand_on(&address("j1"), &j1, mail)
            .await
            .iter()
            .filter(|a| a.account.is_none())
        {
            got.push(
                Message::load_from_db(i.person("yuki"), a.msg_id)
                    .await
                    .unwrap()
                    .get_text(),
            );
        }
        assert_eq!(got, ["to the new address"], "Yuki got it at {moved}");

        // **And never back to the account that sent it**: what Yuki writes
        // from his new address goes to j1, not to Yuki.
        i.says("yuki", dm, "hello").await;
        let back: Vec<_> = i
            .deliver()
            .await
            .into_iter()
            .filter(|a| a.account.is_none())
            .collect();
        assert!(back.is_empty(), "Yuki was delivered his own mail: {back:?}");
    }

    /// **The rows turn is shown the one-to-one's rows from before the move**
    /// (#572), as "already on the board", so it does not raise them again.
    /// They are under the chat's old name.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_rows_turn_sees_the_rows_from_before_the_move() {
        let mut i = Install::new("moved-rows-turn", &[("yuki", &["j1"])]).await;
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let said = Arc::new(Says::new("noted"));
        let s = said.clone();
        i.answer_with(move |_, _| s.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>);
        // Yuki's key, recorded as pairing records it (#655).
        assert!(!i.st.registry.humans[0].fingerprints.is_empty());
        let key = InstanceKey::new("yuki", "j1");
        let old = ConvId::direct(&address("j1"), &address("yuki"));
        vilago_core::Tasks::open(&i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: old.clone(),
                by: Some(vilago_core::Party::Agent {
                    instance: key.clone(),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("docs/from-before.md").unwrap(),
                to: vilago_core::Party::Agent {
                    instance: key.clone(),
                },
                ..Default::default()
            })
            .unwrap();
        let dm = i.one_to_one("yuki", "j1").await;
        i.moves("yuki", "yuki-moved").await;
        i.says("yuki", dm, "hello again").await;
        let arrived = i.deliver().await;
        let mut st = Arc::new(i.st.clone());
        for a in &arrived {
            if let Some(account) = a.account {
                follow_the_sender(&i.home, &i.accounts[&account], a.msg_id, &mut st).await;
            }
        }
        i.st = (*st).clone();
        i.walk(&arrived).await;
        let rows_ask = said
            .asks()
            .into_iter()
            .find(|a| {
                a.message.contains("Already on the board")
                    || a.message.contains("Nothing is on the board")
            })
            .expect("a rows turn ran");
        assert!(
            rows_ask.message.contains("docs/from-before.md"),
            "the row from before the move is on the board it was shown: {}",
            rows_ask.message
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn their_agent_follows_their_key_to_the_new_address() {
        let mut i = Install::new("moved", &[("yuki", &["j1"])]).await;
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let said = Arc::new(Says::new("hi Yuki"));
        let s = said.clone();
        i.answer_with(move |_, _| s.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>);
        // Boot binds Yuki to his key, by the address he paired from.
        // Yuki's key, recorded as pairing records it (#655).
        assert!(!i.st.registry.humans[0].fingerprints.is_empty());
        let key = InstanceKey::new("yuki", "j1");
        let dm = i.one_to_one("yuki", "j1").await;

        // His Delta Chat moves: a new address, the same key.
        let moved = i.moves("yuki", "yuki-moved").await;
        i.says("yuki", dm, "hello").await;
        let arrived = i.deliver().await;
        // dc-core gave his key-contact on j1's account the new address, as
        // it did on base.
        let (_, j1) = i.agent("j1");
        let contact = deltachat::contact::Contact::lookup_id_by_addr(
            &j1,
            &moved,
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .expect("the new address is a contact on j1's account");
        let fp = deltachat::contact::Contact::get_by_id(&j1, contact)
            .await
            .unwrap()
            .fingerprint()
            .map(|f| f.hex())
            .expect("it carries a key");
        assert_eq!(
            i.st.registry
                .human_by_fingerprint(&fp)
                .map(|h| h.id.0.as_str()),
            Some("yuki"),
            "Yuki's key"
        );
        assert!(i.st.registry.person_by_recorded_address(&moved).is_none());

        // The loop's step, before the walk.
        let mut st = Arc::new(i.st.clone());
        for a in &arrived {
            if let Some(account) = a.account {
                follow_the_sender(&i.home, &i.accounts[&account], a.msg_id, &mut st).await;
            }
        }
        i.st = (*st).clone();
        assert_eq!(
            i.st.registry.humans[0].addresses,
            [moved.clone(), address("yuki")]
        );
        assert_eq!(
            load_state(&i.home).unwrap().registry.humans[0].addresses[0],
            moved,
            "written"
        );
        assert_eq!(
            seat_of(&i.st.registry, &key),
            Some(ConvId::direct(&address("j1"), &moved)),
            "his one-to-one is the chat he writes in"
        );

        i.walk(&arrived).await;
        let asks = said.asks();
        let system = &asks.last().expect("a turn ran").system;
        assert!(
            system.contains(&format!(
                "who writes from {moved} (and wrote before from {}, which is theirs too)",
                address("yuki")
            )),
            "the agent was not told where its person writes from now, and before"
        );

        // **The one-to-one named by the old address is the same chat**, and
        // Yuki is in it: a capture of it, or a schedule in it, still reaches it.
        let old = ConvId::direct(&address("j1"), &address("yuki"));
        let new = ConvId::direct(&address("j1"), &moved);
        let (inst, _) = i.agent("j1");
        // A keyless contact still carrying the old address, with a chat of
        // its own -- as j1's account on base holds one for Yuki's old address.
        // It is not his one-to-one, so it must not be the one found.
        let keyless = deltachat::contact::Contact::create(&j1, "Yuki (old)", &address("yuki"))
            .await
            .unwrap();
        let stale = ChatId::create_for_contact(&j1, keyless).await.unwrap();
        let chat = reach_conv(&j1, &i.st.registry, &old)
            .await
            .unwrap()
            .expect("the old conversation is reached");
        assert_eq!(
            Some(chat),
            reach_conv(&j1, &i.st.registry, &new).await.unwrap(),
            "and it is the chat he writes in"
        );
        assert_ne!(chat, stale, "not the keyless contact's chat");
        let here = presence(&j1, &old, &i.st.registry, &inst)
            .await
            .expect("who is in it can be read");
        assert!(here.humans.contains(&vilago_core::HumanId("yuki".into())));

        // And the line that opens j1's page goes to that chat (#803), on
        // its Tasks card there.
        i.says("yuki", dm, "agent config").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert_eq!(
            crate::board::test_lines::open_lines_of(&i.home, &i.accounts, &i.st.registry, &key)
                .await
                .into_iter()
                .map(|(_, href)| href)
                .collect::<Vec<_>>(),
            ["index.html#agent-j1"],
            "the line that opens j1's page"
        );
        i.deliver().await;
        let ctx = i.person("yuki");
        let mut names = Vec::new();
        for item in chat::get_chat_msgs(ctx, dm).await.unwrap() {
            if let chat::ChatItem::Message { msg_id } = item {
                names.extend(
                    Message::load_from_db(ctx, msg_id)
                        .await
                        .unwrap()
                        .get_filename(),
                );
            }
        }
        assert_eq!(
            names,
            ["tasks.xdc"],
            "the Tasks card, and no Agent Config card"
        );
    }
}

/// **An agent with a turn running in another room still answers here**
/// (#621, Yuki 2026-09-30: what an agent does in one room does not change
/// whether it answers in another). The ring passed over any agent with a turn
/// running anywhere, so in a group where it was the only agent nobody
/// answered.
#[cfg(test)]
mod a_turn_elsewhere {
    use super::*;
    use vilago_core::ConvId;
    use vilago_core::EventKind;
    use vilago_core::Timeline;

    type Rt = Arc<dyn vilago_core::Runtime + Send + Sync>;

    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_mid_turn_in_another_room_still_answers_here() {
        let mut i = Install::new("turn-elsewhere", &[("yuki", &["te1"])]).await;
        i.answer_with(|_, phase| match phase {
            Phase::Answer => Arc::new(Says::new("here")) as Rt,
            _ => Arc::new(Says::new("")) as Rt,
        });
        let (inst, _) = i.agent("te1");
        let key = inst.key();
        let chat = i.group("yuki", "room b", &["te1"]).await;
        let conv = ConvId(
            chat::Chat::load_from_db(i.person("yuki"), chat)
                .await
                .unwrap()
                .grpid,
        );
        // A turn of te1's running in some other room, marked the way the walk
        // and a work turn mark one.
        let _elsewhere = crate::work::InFlight::mark(&i.home, &inst.agent);
        i.says("yuki", chat, "are you there?").await;
        let (i, conv, key) = (&i, &conv, &key);
        until(
            "te1 answering in room b",
            std::time::Duration::from_millis(50),
            || async move {
                let arrived = i.deliver().await;
                i.walk(&arrived).await;
                let answered = Timeline::open(&i.home, conv)
                    .and_then(|t| t.read_all())
                    .unwrap_or_default()
                    .iter()
                    .any(|e| {
                        matches!(&e.kind, EventKind::TurnOutcome { instance, reply: Some(_), .. }
                            if instance == key)
                    });
                if answered {
                    Ok(())
                } else {
                    Err("no answer yet".to_string())
                }
            },
        )
        .await;
    }
}

/// **A dc-core info message starts no round** (#645). Setting a group's
/// image on a group in use sends every member a "group image changed"
/// message, and dc-core delivers it as an `IncomingMsg`: with nothing
/// stopping it, each `change_icon` offered the floor to every agent there.
#[cfg(test)]
mod an_info_message {
    use super::*;

    type Rt = Arc<dyn vilago_core::Runtime + Send + Sync>;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_image_change_starts_no_turn() {
        let mut i = Install::new("info-msg", &[("yuki", &["im1"])]).await;
        let runtime = Arc::new(Says::new("hi"));
        let r = runtime.clone();
        i.answer_with(move |_, _| r.clone() as Rt);
        let chat = i.group("yuki", "the room", &["im1"]).await;
        i.says("yuki", chat, "hello").await;
        let first = i.deliver().await;
        i.walk(&first).await;
        let before = runtime.asks().len();
        assert!(
            before > 0,
            "the agent answered the hello, so it would answer again"
        );

        let icon = i.home.join("icon.png");
        std::fs::write(
            &icon,
            crate::badge::render_group(crate::badge::STONE, crate::badge::space()[0]),
        )
        .unwrap();
        chat::set_chat_profile_image(i.person("yuki"), chat, icon.to_str().unwrap())
            .await
            .unwrap();
        let arrived = i.deliver().await;
        let mut infos = 0;
        for a in &arrived {
            if let Some(account) = a.account {
                let m = Message::load_from_db(&i.accounts[&account], a.msg_id)
                    .await
                    .unwrap();
                infos += usize::from(m.is_info());
            }
        }
        assert!(infos > 0, "the agent was sent the notice: {arrived:?}");
        i.walk(&arrived).await;
        assert_eq!(runtime.asks().len(), before, "no turn for an info message");
    }
}

/// **The harness never writes into a room's folder through a link** (#674).
/// `docs/` is read-write to every member of the room, so a name the harness
/// is about to write there can already be a link one of them planted.
#[cfg(test)]
mod links_in_a_room_folder {
    use super::*;
    use vilago_core::Actor;
    use vilago_core::ConvId;
    use vilago_core::EventKind;

    /// **A long reply's folder copy is not written through a link at its
    /// name.** The copy is named `<agent>-<unix seconds>.md`, so a link is
    /// planted at every name the next minute could give it. The file they
    /// point at is untouched, and the reply still reaches Yuki.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_long_replys_copy_is_not_written_through_a_link() {
        let mut i = Install::new("link-long-reply", &[("yuki", &["lr1"])]).await;
        let long: String = (1..=60)
            .map(|n| format!("line {n} of a long answer\n"))
            .collect();
        assert!(vilago_core::event::too_long_for_one_message(&long));
        let l = long.clone();
        i.answer_with(move |_, phase| match phase {
            Phase::Answer => Arc::new(Says::new(&l)) as Arc<dyn vilago_core::Runtime + Send + Sync>,
            _ => Arc::new(Says::new("")),
        });
        let conv = ConvId::direct(&address("lr1"), &address("yuki"));
        let docs = vilago_tools::room_dir(&i.home, &conv).unwrap().join("docs");
        let outside = i.home.join("outside.txt");
        std::fs::write(&outside, "untouched").unwrap();
        let now = vilago_core::now();
        for t in now..now + 60 {
            std::os::unix::fs::symlink(&outside, docs.join(format!("lr1-{t}.md"))).unwrap();
        }
        let chat = i.one_to_one("yuki", "lr1").await;
        i.says("yuki", chat, "tell me everything").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert_eq!(
            std::fs::read_to_string(&outside).unwrap(),
            "untouched",
            "the reply was written through a link"
        );
        i.deliver().await;
        let seen = i.texts("yuki", chat).await;
        assert!(
            seen.iter().any(|t| t.contains("line 1 of a long answer")),
            "the reply still reached Yuki: {seen:?}"
        );
    }

    /// **A call's note is not written through a link at its name.** A link
    /// whose target does not exist yet passed the old `exists()` check, and
    /// the write then created the target wherever it pointed. One is planted
    /// at the note's name for this minute and the next; the target is never
    /// created, and the note lands at the next free name as a regular file.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_calls_note_is_not_written_through_a_link() {
        let mut i = Install::new("link-call-note", &[("yuki", &["cn1"])]).await;
        i.answer_with(move |_, phase| match phase {
            Phase::Note => Arc::new(Says::new(
                "Topic: planning the week\n\n12:00 — Yuki asked for a plan for the week.",
            )) as Arc<dyn vilago_core::Runtime + Send + Sync>,
            _ => Arc::new(Says::new("")),
        });
        let (inst, _) = i.agent("cn1");
        let conv = ConvId::direct(&address("cn1"), &address("yuki"));
        let calls = vilago_tools::room_dir(&i.home, &conv)
            .unwrap()
            .join("docs")
            .join("calls");
        std::fs::create_dir_all(&calls).unwrap();
        let nowhere = i.home.join("created-through-a-link.md");
        let start = chrono::Local::now();
        for at in [start, start + chrono::Duration::seconds(60)] {
            let stem = format!(
                "{} - call with Yuki about: planning the week",
                at.format("%y-%m-%d %H:%M")
            );
            std::os::unix::fs::symlink(&nowhere, calls.join(format!("{stem}.md"))).unwrap();
        }
        let yukis_key = i.st.registry.humans[0].fingerprints[0].clone();
        let said = vilago_core::Event {
            seq: 1,
            at: vilago_core::now(),
            conv: conv.clone(),
            actor: Actor::Person {
                address: address("yuki"),
                key: Some(yukis_key.clone()),
            },
            cause: None,
            kind: EventKind::Said {
                parts: vec![vilago_core::Part::text("can you plan the week")],
                msg: None,
                via: None,
            },
        };
        let written = crate::rows::note_the_call(
            &i.home,
            &inst.key(),
            &conv,
            "Yuki",
            &i.accounts,
            &address("yuki"),
            Some(&yukis_key),
            "Yuki",
            &[said],
            &Default::default(),
        )
        .await
        .unwrap();
        assert!(!nowhere.exists(), "the note was written through a link");
        let path = written.path.expect("a note was written");
        assert!(
            std::fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_file(),
            "{} is a regular file",
            path.display()
        );
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("Yuki asked for a plan"),
            "{} holds the note",
            path.display()
        );
    }

    /// **The note posted is the one written, not whatever its name points at
    /// by then** (#1000). The note was written through a handle and then read
    /// back by its name to post: a member watching `docs/calls` could swap the
    /// name for a link to a file only the harness can read in between, and the
    /// harness posted that file to the room. The swap is made here between the
    /// two; Yuki gets the note.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_note_posted_is_the_one_written() {
        let mut i = Install::new("link-call-post", &[("yuki", &["cp1"])]).await;
        i.answer_with(move |_, phase| match phase {
            Phase::Note => Arc::new(Says::new(
                "Topic: planning the week\n\n12:00 — Yuki asked for a plan for the week.",
            )) as Arc<dyn vilago_core::Runtime + Send + Sync>,
            _ => Arc::new(Says::new("")),
        });
        let dm = i.one_to_one("yuki", "cp1").await;
        i.says("yuki", dm, "hello").await;
        i.deliver().await;
        let (inst, ctx) = i.agent("cp1");
        let conv = ConvId::direct(&address("cp1"), &address("yuki"));
        let yukis_key = i.st.registry.humans[0].fingerprints[0].clone();
        let said = vilago_core::Event {
            seq: 1,
            at: vilago_core::now(),
            conv: conv.clone(),
            actor: Actor::Person {
                address: address("yuki"),
                key: Some(yukis_key.clone()),
            },
            cause: None,
            kind: EventKind::Said {
                parts: vec![vilago_core::Part::text("can you plan the week")],
                msg: None,
                via: None,
            },
        };
        let written = crate::rows::note_the_call(
            &i.home,
            &inst.key(),
            &conv,
            "Yuki",
            &i.accounts,
            &address("yuki"),
            Some(&yukis_key),
            "Yuki",
            &[said],
            &Default::default(),
        )
        .await
        .unwrap();
        let path = written.path.clone().expect("a note was written");
        let secret = i.home.join("only-the-harness-reads-this");
        std::fs::write(&secret, "SECRET-PASSWORD").unwrap();
        std::fs::rename(&path, path.with_extension("moved")).unwrap();
        std::os::unix::fs::symlink(&secret, &path).unwrap();

        let yuki_there = deltachat::contact::Contact::lookup_id_by_addr(
            &ctx,
            &address("yuki"),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .expect("Yuki is cp1's contact");
        let chat = ChatId::create_for_contact(&ctx, yuki_there).await.unwrap();
        let timeline = vilago_core::Timeline::open(&i.home, &conv).unwrap();
        crate::calls::post_the_note(
            &ctx,
            chat,
            &timeline,
            &inst.key(),
            &address("yuki"),
            &written,
        )
        .await;
        i.deliver().await;

        let yuki = i.person("yuki");
        let mut got = Vec::new();
        for item in chat::get_chat_msgs(yuki, dm).await.unwrap() {
            if let chat::ChatItem::Message { msg_id } = item {
                let m = Message::load_from_db(yuki, msg_id).await.unwrap();
                if let Some(f) = m.get_file(yuki) {
                    got.push(std::fs::read_to_string(f).unwrap());
                }
            }
        }
        assert_eq!(got.len(), 1, "one file, the note: {got:?}");
        assert!(
            !got[0].contains("SECRET"),
            "the link's target was posted: {got:?}"
        );
        assert!(got[0].contains("Yuki asked for a plan"), "{got:?}");
    }
}

/// **A routed turn's tools close when the harness stops waiting** (#677).
#[cfg(test)]
mod a_turn_past_its_ceiling {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;

    /// A routed runtime that records how long its tool surface has left.
    struct Probe {
        remaining: Mutex<Vec<Option<Duration>>>,
    }

    impl vilago_core::Runtime for Probe {
        fn name(&self) -> &str {
            "probe"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            self.remaining.lock().unwrap().push(ask.tools.remaining());
            Ok(vilago_core::Answer {
                text: "ok".into(),
                added: vec![
                    vilago_core::history::Entry::user(ask.message),
                    vilago_core::history::Entry::assistant("ok"),
                ],
                handle: None,
                usage: None,
                tool_calls: 0,
            })
        }
    }

    /// **The surface an answer turn is handed closes at the answer phase's
    /// ceiling**, measured from when `take_turn_bounded` started waiting: the
    /// same instant its timeout fires. Unbounded, a routed turn the room was
    /// told had failed went on calling tools.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_answer_turns_tools_close_at_the_answer_ceiling() {
        let mut i = Install::new("turn-deadline", &[("yuki", &["td1"])]).await;
        let probe = Arc::new(Probe {
            remaining: Mutex::new(Vec::new()),
        });
        let p = probe.clone();
        i.answer_with(move |_, phase| match phase {
            Phase::Answer => p.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>,
            _ => Arc::new(Says::new("")),
        });
        let chat = i.one_to_one("yuki", "td1").await;
        i.says("yuki", chat, "hello").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let seen = probe.remaining.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "one answer turn: {seen:?}");
        let left = seen[0].expect("the answer turn's tools have a deadline");
        let ceiling = Phase::Answer.ceiling();
        assert!(
            left <= ceiling && left > ceiling - Duration::from_secs(30),
            "{left:?} left of a {ceiling:?} ceiling"
        );
    }
}

/// **What a room is told is recorded as what happened** (#675).
#[cfg(test)]
mod what_the_room_was_told {
    use super::*;
    use vilago_core::Actor;
    use vilago_core::ConvId;
    use vilago_core::EventKind;
    use vilago_core::Timeline;

    /// The turn outcomes on a conversation, as (ok, note).
    fn outcomes(i: &Install, conv: &ConvId) -> Vec<(bool, Option<String>)> {
        Timeline::open(&i.home, conv)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.kind {
                EventKind::TurnOutcome { ok, note, .. } => Some((ok, note)),
                _ => None,
            })
            .collect()
    }

    /// **A reply that was not sent is recorded as not sent.** It was recorded
    /// as delivered before the send, so a failed send left the room's record
    /// saying an answer went out. Here the chat does not exist.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_reply_that_was_not_sent_is_not_recorded_as_delivered() {
        let i = Install::new("say-unsent", &[("yuki", &["us1"])]).await;
        let (inst, ctx) = i.agent("us1");
        let conv = ConvId::direct(&address("us1"), &address("yuki"));
        let timeline = Timeline::open(&i.home, &conv).unwrap();
        let said = crate::ring::say_to_room(
            crate::ring::Saying {
                home: &i.home,
                timeline: &timeline,
                key: &inst.key(),
                tip: 0,
                ctx: &ctx,
                chat_id: ChatId::new(9999),
                sender: &address("yuki"),
                registry: &i.st.registry,
                began: vilago_core::now(),
            },
            "an answer",
        )
        .await;
        assert!(said.is_err(), "the send failed");
        let told = outcomes(&i, &conv);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(!told[0].0, "recorded as not delivered: {told:?}");
        assert!(
            told[0]
                .1
                .as_deref()
                .is_some_and(|n| n.contains("was not sent")),
            "{told:?}"
        );
    }

    /// **A reply made while a visitor was asked for is held** (#971 R3b;
    /// deploy): its turn began with Yuki's tools, so it isn't said in the
    /// group; Yuki has it in his one-to-one, with why.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_reply_is_held_when_a_visitor_was_asked_for_while_it_was_made() {
        let i = Install::new("say-held", &[("yuki", &["j1"])]).await;
        let fam = i.group("yuki", "Family", &["j1"]).await;
        i.says("yuki", fam, "hello").await;
        let arrived = i.deliver().await;
        let (inst, ctx) = i.agent("j1");
        let mine = arrived
            .iter()
            .find(|a| a.account == Some(inst.account))
            .expect("Family reached j1")
            .chat_id;
        let grpid = crate::dc::chat(&ctx, mine).await.unwrap().grpid;
        let conv = ConvId(grpid.clone());
        let timeline = Timeline::open(&i.home, &conv).unwrap();
        let began = vilago_core::now();
        vilago_core::VisitRequests::open(&i.home)
            .unwrap()
            .ask(
                &vilago_core::HumanId("yuki".into()),
                &grpid,
                "AAAA1111",
                1,
                1,
                "00aa11bb22cc33dd",
            )
            .unwrap();
        let said = crate::ring::say_to_room(
            crate::ring::Saying {
                home: &i.home,
                timeline: &timeline,
                key: &inst.key(),
                tip: 0,
                ctx: &ctx,
                chat_id: mine,
                sender: &address("yuki"),
                registry: &i.st.registry,
                began,
            },
            "the bank is the credit union",
        )
        .await;
        assert!(said.is_err(), "held");
        // **Nor in the group's record** (#1202's review, Q1): its tail and
        // `search_room` read it, so the next turn in front of the visitor
        // would have it. That a reply was held is kept, not what it said.
        let record = format!("{:?}", timeline.read_all().unwrap());
        assert!(
            !record.contains("credit union"),
            "in the group's record: {record}"
        );
        assert!(record.contains("held"), "not recorded as held: {record}");
        i.deliver().await;
        let room = i.texts("yuki", fam).await;
        assert!(
            !room.iter().any(|t| t.contains("credit union")),
            "said in the group: {room:?}"
        );
        let dm = i.one_to_one("yuki", "j1").await;
        i.deliver().await;
        let told = i.texts("yuki", dm).await;
        assert!(
            told.iter()
                .any(|t| t.contains("I held my reply") && t.contains("credit union")),
            "{told:?}"
        );
    }

    /// **A broken turn in a group with a visitor says only that** (#971 R3b;
    /// deploy): the error can carry what the CLI printed, so the group hears
    /// a fixed line and the detail goes to the person's one-to-one.
    #[test]
    fn a_broken_turn_in_a_group_with_a_visitor_says_only_that() {
        let notice =
            "[j1] I could not answer that: claude: reading statement.pdf failed".to_string();
        let (room, seat) = crate::turn_failed::broke_notice_here(notice.clone(), "j1", true);
        assert_eq!(room, "[j1] I could not answer that.");
        assert_eq!(seat.as_deref(), Some(notice.as_str()));
        let (room, seat) = crate::turn_failed::broke_notice_here(notice.clone(), "j1", false);
        assert_eq!((room, seat), (notice, None));
    }

    /// **One agent's failed send does not end the round** (#675). Both
    /// agents answer at length, which goes out as a file, and neither account
    /// can store the file: each reply's send fails. The walk returned at the
    /// first failure, so the other agent was never offered the floor. Now
    /// both are asked, and both failures are recorded as turns that were not
    /// ok -- whichever the ring offers first.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_send_that_fails_does_not_end_the_round() {
        use std::os::unix::fs::PermissionsExt;
        let mut i = Install::new("send-fails", &[("yuki", &["sf1", "sf2"])]).await;
        let answers: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let log = answers.clone();
        let long: String = (1..=60)
            .map(|n| format!("line {n} of a long answer\n"))
            .collect();
        i.answer_with(move |key, phase| match phase {
            Phase::Answer => {
                let (log, who) = (log.clone(), key.agent.0.clone());
                Arc::new(Says::new(&long).on_ask(move || log.lock().unwrap().push(who.clone())))
                    as Arc<dyn vilago_core::Runtime + Send + Sync>
            }
            _ => Arc::new(Says::new("")),
        });
        let group = i.group("yuki", "a room", &["sf1", "sf2"]).await;
        // Both named, so both are offered the floor whatever the reading says.
        i.says("yuki", group, "@sf1 @sf2 tell me everything").await;
        let arrived = i.deliver().await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let blobdirs: Vec<std::path::PathBuf> = ["sf1", "sf2"]
            .iter()
            .map(|a| i.agent(a).1.get_blobdir().to_path_buf())
            .collect();
        for d in &blobdirs {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o500)).unwrap();
        }
        i.walk(&arrived).await;
        for d in &blobdirs {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let mut asked = answers.lock().unwrap().clone();
        asked.sort();
        assert_eq!(
            asked,
            vec!["sf1".to_string(), "sf2".to_string()],
            "both were offered the floor, the second after the first's send failed"
        );
        let unsent = outcomes(&i, &ConvId(grpid.clone()))
            .into_iter()
            .filter(|(ok, note)| !ok && note.as_deref().is_some_and(|n| n.contains("was not sent")))
            .count();
        assert_eq!(unsent, 2, "{:?}", outcomes(&i, &ConvId(grpid)));
    }

    /// **An agent's sign of life reaches the person** (#685): the reaction
    /// it leaves on the message it answered is on the person's copy once
    /// delivered. A sweep of `dc::send_reaction` sending nothing passed every
    /// test.
    ///
    /// **The answer waits until sl1 has sent the acknowledgement.**
    /// `show_alive` sends it from a spawned task, and a turn that ends first
    /// stops that task before it sends anything: the reply stands in for the
    /// mark, by design. The scripted answer takes milliseconds, so under load
    /// the task often had not run yet, and no reaction was ever sent (#671).
    #[tokio::test(flavor = "multi_thread")]
    async fn the_sign_of_life_reaches_the_person() {
        let mut i = Install::new("sign-of-life", &[("yuki", &["sl1"])]).await;
        let chat = i.one_to_one("yuki", "sl1").await;
        i.says("yuki", chat, "are you there").await;
        let yuki = i.person("yuki").clone();
        let mut mine = None;
        for item in chat::get_chat_msgs(&yuki, chat).await.unwrap() {
            if let chat::ChatItem::Message { msg_id } = item {
                let m = Message::load_from_db(&yuki, msg_id).await.unwrap();
                if m.get_text() == "are you there" {
                    mine = Some((msg_id, m.rfc724_mid().to_string()));
                }
            }
        }
        let (mine, rfc724) = mine.expect("Yuki's message in his chat");
        let (_, sl1) = i.agent("sl1");
        i.answer_with(move |_, _| {
            let (sl1, rfc724) = (sl1.clone(), rfc724.clone());
            Arc::new(Says::new("here").on_ask(move || {
                tokio::runtime::Handle::current().block_on(until(
                    "sl1's own reaction, before it answers",
                    std::time::Duration::from_millis(50),
                    || {
                        let (sl1, rfc724) = (sl1.clone(), rfc724.clone());
                        async move {
                            if let Ok(Some(copy)) =
                                Message::load_by_rfc724_mid_optional(&sl1, &rfc724).await
                            {
                                let marks =
                                    deltachat::reaction::get_msg_reactions(&sl1, copy.get_id())
                                        .await
                                        .unwrap();
                                if !marks.is_empty() {
                                    return Ok(());
                                }
                            }
                            Err("no reaction yet".to_string())
                        }
                    },
                ))
            })) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        // Delivered until it is there, bounded: one pass can run before the
        // reaction is in sl1's outbox.
        let (i, yuki) = (&i, &yuki);
        until(
            "sl1's reaction reaching Yuki",
            std::time::Duration::from_millis(100),
            || async move {
                i.deliver().await;
                if deltachat::reaction::get_msg_reactions(yuki, mine)
                    .await
                    .unwrap()
                    .is_empty()
                {
                    Err("none yet".to_string())
                } else {
                    Ok(())
                }
            },
        )
        .await;
    }

    /// **An agent taken out of a group is no longer in it** (#685), and one
    /// still in it is: `rooms::still_in`, whose group answer is dc-core's
    /// `is_contact_in_chat` through `dc::is_in_chat`. A sweep of it always
    /// answering yes passed every test.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_taken_out_of_a_group_is_no_longer_in_it() {
        let mut i = Install::new("still-in", &[("yuki", &["si1"])]).await;
        i.answer_with(|_, _| {
            Arc::new(Says::new("")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let group = i.group("yuki", "crew", &["si1"]).await;
        i.says("yuki", group, "hello crew").await;
        let arrived = i.deliver().await;
        let a = arrived
            .iter()
            .find(|a| a.account.is_some())
            .expect("it reached si1")
            .clone();
        let (_, ctx) = i.agent("si1");
        assert!(
            crate::rooms::still_in(&ctx, a.chat_id).await.unwrap(),
            "in it"
        );
        let yuki = i.person("yuki");
        let si1 = deltachat::contact::Contact::lookup_id_by_addr(
            yuki,
            &address("si1"),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .expect("si1 on Yuki's account");
        chat::remove_contact_from_chat(yuki, group, si1)
            .await
            .unwrap();
        i.deliver().await;
        assert!(
            !crate::rooms::still_in(&ctx, a.chat_id).await.unwrap(),
            "taken out, and still said to be in it"
        );
    }

    /// **A message recorded is marked seen on the agent's account**, which
    /// is what sends the person the read receipt. Nothing checked it: a sweep
    /// of `dc::mark_seen` doing nothing passed every test (#685).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_recorded_is_marked_seen() {
        let mut i = Install::new("marked-seen", &[("yuki", &["ms1"])]).await;
        i.answer_with(|_, _| {
            Arc::new(Says::new("")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let chat = i.one_to_one("yuki", "ms1").await;
        i.says("yuki", chat, "are you there").await;
        let arrived = i.deliver().await;
        let a = arrived
            .iter()
            .find(|a| a.account.is_some())
            .expect("it reached ms1")
            .clone();
        let (_, ctx) = i.agent("ms1");
        let state = || async {
            Message::load_from_db(&ctx, a.msg_id)
                .await
                .unwrap()
                .get_state()
        };
        assert_ne!(
            state().await,
            deltachat::message::MessageState::InSeen,
            "the premise: not seen before the walk"
        );
        i.walk(&arrived).await;
        assert_eq!(state().await, deltachat::message::MessageState::InSeen);
    }

    /// **A message whose record fails after its claim is handed back**
    /// (#675). The room's conversation file is a directory here, so the
    /// record fails. The claim used to stay: the message was then never
    /// answered. Now it is queued for the next process, and once the file can
    /// be written the same message is claimed and recorded.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_claimed_and_not_recorded_is_handed_back() {
        let mut i = Install::new("claim-unrecorded", &[("yuki", &["cu1"])]).await;
        i.answer_with(|_, _| {
            Arc::new(Says::new("")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let conv = ConvId::direct(&address("cu1"), &address("yuki"));
        let file = Timeline::open(&i.home, &conv).unwrap().path().to_path_buf();
        std::fs::create_dir_all(&file).unwrap();
        let chat = i.one_to_one("yuki", "cu1").await;
        i.says("yuki", chat, "are you there").await;
        let arrived = i.deliver().await;
        let a = arrived
            .iter()
            .find(|a| a.account.is_some())
            .expect("it reached cu1")
            .clone();
        let (inst, ctx) = i.agent("cu1");
        let observe = || {
            on_message(Observed {
                home: i.home.clone(),
                accounts: i.accounts.clone(),
                agent: ctx.clone(),
                inst: inst.clone(),
                st: Arc::new(i.st.clone()),
                chat_id: a.chat_id,
                msg_id: a.msg_id,
                spoken: None,
                drive: true,
                person_earlier: false,
                resume: None,
            })
        };
        assert!(observe().await.is_err(), "the record failed");
        assert_eq!(
            crate::work::redo(&i.home).load().messages,
            vec![(inst.account, a.msg_id.to_u32())],
            "queued for the next process"
        );
        std::fs::remove_dir(&file).unwrap();
        observe()
            .await
            .expect("recorded once the file can be written");
        let said = Timeline::open(&i.home, &conv)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter(|e| matches!(e.kind, EventKind::Said { .. }))
            .count();
        assert_eq!(said, 1, "the claim was handed back, so it is taken again");
        assert!(
            crate::work::redo(&i.home).load().messages.is_empty(),
            "recorded, so it is no longer queued for the next process (#697)"
        );
    }

    /// An install where Yuki says "are you there" to `agent`, whose one-to-one
    /// conversation file is a directory, so recording the message fails until
    /// the directory is removed. Returns the agent's copy and that path.
    async fn unrecordable(tag: &str, agent: &str) -> (Install, Arrived, std::path::PathBuf) {
        let mut i = Install::new(tag, &[("yuki", &[agent])]).await;
        i.answer_with(|_, _| {
            Arc::new(Says::new("")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let conv = ConvId::direct(&address(agent), &address("yuki"));
        let file = Timeline::open(&i.home, &conv).unwrap().path().to_path_buf();
        std::fs::create_dir_all(&file).unwrap();
        let chat = i.one_to_one("yuki", agent).await;
        i.says("yuki", chat, "are you there").await;
        let arrived = i.deliver().await;
        let a = arrived
            .iter()
            .find(|a| a.account.is_some())
            .expect("it reached the agent")
            .clone();
        (i, a, file)
    }

    fn observed(i: &Install, agent: &str, a: &Arrived) -> Observed {
        let (inst, ctx) = i.agent(agent);
        Observed {
            home: i.home.clone(),
            accounts: i.accounts.clone(),
            agent: ctx.clone(),
            inst: inst.clone(),
            st: Arc::new(i.st.clone()),
            chat_id: a.chat_id,
            msg_id: a.msg_id,
            spoken: None,
            drive: true,
            person_earlier: false,
            resume: None,
        }
    }

    /// What the agent said in `chat` that tells the person their message
    /// waits for the next process.
    async fn told_it_waits(ctx: &Context, chat: ChatId) -> Vec<Message> {
        let mut out = Vec::new();
        for item in chat::get_chat_msgs(ctx, chat).await.unwrap() {
            if let chat::ChatItem::Message { msg_id } = item {
                let m = Message::load_from_db(ctx, msg_id).await.unwrap();
                if m.get_text()
                    .contains("a second try a minute later failed too")
                {
                    out.push(m);
                }
            }
        }
        out
    }

    /// **A handed-back message is tried again about a minute later** (#697),
    /// by the tick's `queue_the_retries`: once the conversation file can be
    /// written, the same message is claimed, recorded once, and taken out of
    /// `redo.json`.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_handed_back_message_is_tried_again_a_minute_later() {
        let (i, a, file) = unrecordable("claim-retry", "cr1").await;
        assert!(
            on_message(observed(&i, "cr1", &a)).await.is_err(),
            "the record failed"
        );
        std::fs::remove_dir(&file).unwrap();
        let st = Arc::new(i.st.clone());
        let queues: crate::serve::Queues = Default::default();
        let lanes = crate::cli::Lanes::new();
        let then = std::time::Instant::now() + crate::work::RETRY_AFTER;
        let drains =
            crate::serve::queue_the_retries(&i.home, &i.accounts, &st, &queues, &lanes, then).await;
        assert_eq!(drains.len(), 1, "the retry was queued");
        for d in drains {
            d.await.expect("the walk");
        }
        let conv = ConvId::direct(&address("cr1"), &address("yuki"));
        let said = Timeline::open(&i.home, &conv)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter(|e| matches!(e.kind, EventKind::Said { .. }))
            .count();
        assert_eq!(said, 1, "the retry recorded it");
        assert!(
            crate::work::redo(&i.home).load().messages.is_empty(),
            "recorded, so it is no longer queued for the next process"
        );
    }

    /// **A retry that fails too is told once, and waits** (#697). The retry
    /// is due a minute after the first failure and is returned once. Its
    /// failure tells Yuki in the chat, quoting his message; a third failure
    /// tells nobody and queues nothing; the message stays in `redo.json`.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_retry_that_fails_too_is_told_once_and_waits() {
        let (i, a, _file) = unrecordable("claim-told", "ct1").await;
        let (inst, ctx) = i.agent("ct1");
        assert!(
            on_message(observed(&i, "ct1", &a)).await.is_err(),
            "the record failed"
        );
        let now = std::time::Instant::now();
        assert!(
            crate::work::retries_due(&i.home, now).is_empty(),
            "not due yet"
        );
        let then = now + crate::work::RETRY_AFTER;
        assert_eq!(
            crate::work::retries_due(&i.home, then),
            vec![(inst.account, a.msg_id.to_u32())],
            "due a minute later"
        );
        assert!(
            crate::work::retries_due(&i.home, then).is_empty(),
            "returned once"
        );
        assert!(
            told_it_waits(&ctx, a.chat_id).await.is_empty(),
            "nobody is told before the retry"
        );
        assert!(
            on_message(observed(&i, "ct1", &a)).await.is_err(),
            "the retry fails too"
        );
        let notices = told_it_waits(&ctx, a.chat_id).await;
        assert_eq!(notices.len(), 1, "told once");
        assert_eq!(
            notices[0].quoted_text().as_deref(),
            Some("are you there"),
            "the notice quotes the message it is about"
        );
        assert!(
            on_message(observed(&i, "ct1", &a)).await.is_err(),
            "a third failure"
        );
        assert_eq!(
            told_it_waits(&ctx, a.chat_id).await.len(),
            1,
            "never told twice"
        );
        assert!(
            crate::work::retries_due(&i.home, then + crate::work::RETRY_AFTER * 10).is_empty(),
            "never retried twice"
        );
        assert_eq!(
            crate::work::redo(&i.home).load().messages,
            vec![(inst.account, a.msg_id.to_u32())],
            "it waits for the next process"
        );
    }

    /// **A message recorded and then failed is not handed back** (#675):
    /// once it is written down, a restart answering it again would answer it
    /// twice. The task store cannot be opened here (mode 000), and the walk
    /// reads it with `?` for every candidate, before its turn: so the walk
    /// fails after the message is recorded. The error is asserted, so the
    /// premise cannot change unnoticed -- a directory in its place failed on
    /// one filesystem and not on another (deploy, gating #696).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_recorded_and_then_failed_is_not_handed_back() {
        let mut i = Install::new("recorded-then-failed", &[("yuki", &["rf1"])]).await;
        i.answer_with(|_, _| {
            Arc::new(Says::new("")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        use std::os::unix::fs::PermissionsExt;
        let tasks = i.home.join("tasks.jsonl");
        std::fs::write(&tasks, "{}\n").unwrap();
        std::fs::set_permissions(&tasks, std::fs::Permissions::from_mode(0o000)).unwrap();
        let chat = i.one_to_one("yuki", "rf1").await;
        i.says("yuki", chat, "are you there").await;
        let arrived = i.deliver().await;
        let a = arrived
            .iter()
            .find(|a| a.account.is_some())
            .expect("it reached rf1")
            .clone();
        let (inst, ctx) = i.agent("rf1");
        let out = on_message(Observed {
            home: i.home.clone(),
            accounts: i.accounts.clone(),
            agent: ctx.clone(),
            inst: inst.clone(),
            st: Arc::new(i.st.clone()),
            chat_id: a.chat_id,
            msg_id: a.msg_id,
            spoken: None,
            drive: true,
            person_earlier: false,
            resume: None,
        })
        .await;
        std::fs::set_permissions(&tasks, std::fs::Permissions::from_mode(0o600)).unwrap();
        let e = out.expect_err("the premise: the walk failed");
        assert!(
            format!("{e:#}").contains("Permission denied"),
            "the premise: it failed on the task store: {e:#}"
        );
        let conv = ConvId::direct(&address("rf1"), &address("yuki"));
        let said = Timeline::open(&i.home, &conv)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter(|e| matches!(e.kind, EventKind::Said { .. }))
            .count();
        assert_eq!(said, 1, "the premise: it was recorded first");
        assert!(
            crate::work::redo(&i.home).load().messages.is_empty(),
            "a recorded message is not handed back"
        );
    }

    /// **Every message of a burst is recorded, however long the burst**
    /// (#675). The room's queue dropped its oldest copy past 64, and that
    /// copy was never claimed or recorded. Here 70 of Yuki's messages queue
    /// while the room's lane is held, as they would behind a long walk.
    #[tokio::test(flavor = "multi_thread")]
    async fn every_message_of_a_long_burst_is_recorded() {
        let mut i = Install::new("burst-all", &[("yuki", &["bq1"])]).await;
        i.answer_with(|_, _| {
            Arc::new(Says::new("")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let chat = i.one_to_one("yuki", "bq1").await;
        for n in 0..70 {
            i.says("yuki", chat, &format!("message {n}")).await;
        }
        let arrived = i.deliver().await;
        let mine: Vec<&Arrived> = arrived.iter().filter(|a| a.account.is_some()).collect();
        assert_eq!(mine.len(), 70, "every message reached bq1");
        let (inst, ctx) = i.agent("bq1");
        let st = Arc::new(i.st.clone());
        let queues: crate::serve::Queues = Default::default();
        let lanes = crate::cli::Lanes::new();
        let lane = crate::rooms::lane_key_for("", inst.account, mine[0].chat_id);
        let held = lanes.lock(lane.clone()).await;
        for a in &mine {
            crate::serve::queue_for_the_room(
                &i.home,
                &i.accounts,
                &st,
                &queues,
                &lanes,
                &ctx,
                &inst,
                a.chat_id,
                a.msg_id,
            )
            .await;
        }
        let queued = || queues.lock().unwrap().get(&lane).map_or(0, Vec::len);
        // Said if it never fills (#987 review), rather than falling through.
        crate::hermetic::until(
            "the burst queued behind the held lane",
            std::time::Duration::from_millis(100),
            || {
                let n = queued();
                async move {
                    if n >= 70 {
                        Ok(())
                    } else {
                        Err(format!("{n} queued"))
                    }
                }
            },
        )
        .await;
        drop(held);
        let conv = ConvId::direct(&address("bq1"), &address("yuki"));
        let recorded = || {
            Timeline::open(&i.home, &conv)
                .unwrap()
                .read_all()
                .unwrap()
                .into_iter()
                .filter(|e| {
                    matches!(e.kind, EventKind::Said { .. })
                        && matches!(e.actor, Actor::Person { .. })
                })
                .count()
        };
        crate::hermetic::until(
            "every message of the burst recorded",
            std::time::Duration::from_millis(100),
            || {
                let (r, q) = (recorded(), queued());
                async move {
                    if r >= 70 && q == 0 {
                        Ok(())
                    } else {
                        Err(format!("{r} recorded, {q} queued"))
                    }
                }
            },
        )
        .await;
        assert_eq!(recorded(), 70, "every message of the burst is recorded");
    }
}

/// **What a work turn asked for is carried out when it ends** (#680).
#[cfg(test)]
mod what_a_work_turn_asked_for {
    use super::*;
    use crate::work::work_turn;
    use crate::work::Work;
    use vilago_core::ConvId;
    use vilago_tools::Requester;

    /// **An Agent Config card a work turn asked for is sent when the turn
    /// ends.** A work turn's own list was files, key cards and questions, so
    /// the card waited for the next 30-second tick.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_config_card_a_work_turn_asked_for_is_sent_when_it_ends() {
        let mut i = Install::new("work-asks-card", &[("yuki", &["wc1"])]).await;
        // The card lists the providers, so the home needs one. Nothing is
        // asked of it: the address is a closed port.
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.plain]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"plain/m\"\n",
        )
        .unwrap();
        let (inst, _) = i.agent("wc1");
        let key = inst.key();
        let group = i.group("yuki", "crew", &["wc1"]).await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let conv = ConvId(grpid);
        let first = i.deliver().await;
        i.walk(&first).await;
        let id = vilago_core::Tasks::open(&i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(vilago_core::Party::Human {
                    human: inst.human.clone(),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("settings").unwrap(),
                to: vilago_core::Party::Agent {
                    instance: key.clone(),
                },
                ..Default::default()
            })
            .unwrap()
            .id;
        let work = Arc::new(
            Says::new("I asked for the card").calling("agent_config", serde_json::json!({})),
        );
        let w = work.clone();
        i.answer_with(move |_, phase| match phase {
            Phase::Work { .. } => w.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>,
            _ => Arc::new(Says::new("")),
        });
        crate::work::as_if_its_wake_started_it(&i.home);
        work_turn(
            &Work {
                handed_on: false,
                home: i.home.clone(),
                accounts: i.accounts.clone(),
                st: Arc::new(i.st.clone()),
                key: key.clone(),
                requester: Some(Requester::Owner),
                unattended: false,
            },
            &id,
        )
        .await
        .expect("the work turn");
        // **At least one turn, not exactly one** (#683). The row was made
        // straight in the store, so no wake had been delivered for it, and
        // `work_turn` ends with `deliver_wakes`, which hands the row to wc1
        // again and spawns a second turn before `work_turn` returns. Under
        // the gate's load that turn asked before this line read the count
        // (2, not 1); alone the test passed 12 of 12.
        let asked = work.asks();
        assert!(!asked.is_empty(), "the work turn ran");
        // **Answered with the line that opens its page** (#803), when the
        // work turn ended.
        let lines =
            crate::board::test_lines::open_lines_of(&i.home, &i.accounts, &i.st.registry, &key)
                .await;
        assert_eq!(
            lines
                .iter()
                .map(|(_, href)| href.as_str())
                .collect::<Vec<_>>(),
            ["index.html#agent-wc1"],
            "the line went out when the work turn ended: {:?}",
            asked[0].tool_results
        );
        assert!(
            vilago_core::agentcards::AgentCards::open(&i.home)
                .unwrap()
                .cards_of(&inst.human)
                .unwrap()
                .is_empty(),
            "and no Agent Config card"
        );
    }
}

/// **A row reaches its agent once, whichever path starts its turn** (#851).
///
/// A work turn ends with `deliver_wakes`, which hands out every row whose
/// transitions are past the wake cursor. A turn started some OTHER way -- a
/// sweep's `hand_out`, or `start_work` for a row the answering turn claimed --
/// leaves the cursor where it was, so the turn's own closing delivery finds the
/// row's creation undelivered and queues a second turn on it. #850 measured that
/// shape in tests that called `work_turn` directly; these drive the production
/// paths and leave the row open, as a turn waiting on an install does, so the
/// second turn is a real model call rather than a no-op on a closed row.
mod a_row_is_worked_once {
    use super::*;
    use crate::work::Work;
    use vilago_core::ConvId;
    use vilago_core::Party;
    use vilago_core::TaskId;
    use vilago_tools::Requester;

    /// An install with one agent in a group, a row Yuki put on the board for it
    /// that no wake has delivered, and a work turn that leaves the row open.
    async fn a_row_nobody_has_delivered(
        tag: &str,
        agent: &str,
    ) -> (Install, InstanceKey, ConvId, TaskId, Arc<Says>) {
        let mut i = Install::new(tag, &[("yuki", &[agent])]).await;
        let (inst, _) = i.agent(agent);
        let key = inst.key();
        let group = i.group("yuki", "crew", &[agent]).await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let conv = ConvId(grpid);
        let first = i.deliver().await;
        i.walk(&first).await;
        let id = vilago_core::Tasks::open(&i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(Party::Human {
                    human: inst.human.clone(),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("src/fib.go").unwrap(),
                to: Party::Agent {
                    instance: key.clone(),
                },
                ..Default::default()
            })
            .unwrap()
            .id;
        // No `task_act`: the row stays Claimed after the turn, so a second
        // turn on it would run rather than return at `is_terminal`.
        let work = Arc::new(Says::new("I looked at it and stopped"));
        let w = work.clone();
        i.answer_with(move |_, phase| match phase {
            Phase::Work { .. } => w.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>,
            _ => Arc::new(Says::new("")),
        });
        (i, key, conv, id, work)
    }

    fn work_for(i: &Install, key: &InstanceKey) -> Work {
        Work {
            handed_on: false,
            home: i.home.clone(),
            accounts: i.accounts.clone(),
            st: Arc::new(i.st.clone()),
            key: key.clone(),
            requester: Some(Requester::Owner),
            unattended: false,
        }
    }

    /// What the answering turn writes when the agent claims a row it was
    /// given: `task_act claim`, by the agent, in the row's room.
    fn the_answering_turn_claims(i: &Install, key: &InstanceKey, conv: &ConvId, id: &TaskId) {
        vilago_core::Tasks::open(&i.home)
            .unwrap()
            .append(
                id,
                conv,
                Some(Party::Agent {
                    instance: key.clone(),
                }),
                vilago_core::TaskAct::Claimed,
            )
            .unwrap();
    }

    /// **The sweep's path**: `hand_out`, used at boot and by the mid-session
    /// sweep for a row that was assigned and never handed out.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_row_the_sweep_hands_out_is_worked_once() {
        let (i, key, _, id, work) = a_row_nobody_has_delivered("once-sweep", "o1").await;
        let rows = vilago_core::Tasks::open(&i.home).unwrap().rows().unwrap();
        crate::work::hand_out(
            &i.home,
            &i.accounts,
            &i.st,
            &rows,
            std::slice::from_ref(&id),
            crate::work::Why {
                said: "was assigned and never handed out",
                because: "a test",
            },
        )
        .unwrap();
        crate::work::until_no_work_is_owed(&i.home).await;
        assert_eq!(
            work.asks().len(),
            1,
            "{key} was asked to work {} once",
            id.0
        );
    }

    /// **The answering turn's path**: the agent claims a row it was given, so
    /// `start_work` starts it, and the walk's delivery has not run yet.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_row_claimed_before_its_wake_is_worked_once() {
        let (i, key, conv, id, work) = a_row_nobody_has_delivered("once-claim", "o2").await;
        let since = vilago_core::Tasks::open(&i.home).unwrap().tip().unwrap();
        the_answering_turn_claims(&i, &key, &conv, &id);
        crate::work::start_work(work_for(&i, &key), since);
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        crate::work::until_no_work_is_owed(&i.home).await;
        assert_eq!(
            work.asks().len(),
            1,
            "{key} was asked to work {} once",
            id.0
        );
    }

    /// **The same two, the other way round**: the wake has handed the row out
    /// (and moved the cursor past it) when the answering turn claims it. No
    /// cursor is behind here, so a fix that only moves the cursor does not
    /// reach this one.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_row_claimed_after_its_wake_is_worked_once() {
        let (i, key, conv, id, work) = a_row_nobody_has_delivered("once-woken", "o3").await;
        let since = vilago_core::Tasks::open(&i.home).unwrap().tip().unwrap();
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        the_answering_turn_claims(&i, &key, &conv, &id);
        crate::work::start_work(work_for(&i, &key), since);
        crate::work::until_no_work_is_owed(&i.home).await;
        assert_eq!(
            work.asks().len(),
            1,
            "{key} was asked to work {} once",
            id.0
        );
    }
}

/// **A row an agent gives itself waits for what it names, and is told how
/// that ended** (#884 PR 1, LLD tests 1 and 3), through the production paths:
/// the answering turn's `start_work`, then the walk's `deliver_wakes`.
mod a_row_waits_for_what_it_names {
    use super::*;
    use crate::work::Work;
    use vilago_core::ConvId;
    use vilago_core::Party;
    use vilago_core::TaskAct;
    use vilago_core::TaskId;
    use vilago_tools::Requester;

    /// One agent in a group. Its answering turn raised a row for Yuki ("merge
    /// it"), and a row of its own to do after that one. Returns the tip from
    /// before the turn, as `start_work` takes it.
    async fn a_row_after_yukis(
        tag: &str,
        agent: &str,
    ) -> (Install, InstanceKey, ConvId, TaskId, TaskId, Arc<Says>, u64) {
        let mut i = Install::new(tag, &[("yuki", &[agent])]).await;
        let (inst, _) = i.agent(agent);
        let key = inst.key();
        let group = i.group("yuki", "crew", &[agent]).await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let conv = ConvId(grpid);
        let first = i.deliver().await;
        i.walk(&first).await;
        let me = Party::Agent {
            instance: key.clone(),
        };
        let tasks = vilago_core::Tasks::open(&i.home).unwrap();
        let since = tasks.tip().unwrap();
        let merge = tasks
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(me.clone()),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("src/release/").unwrap(),
                to: Party::Human {
                    human: inst.human.clone(),
                },
                note: Some("merge it".into()),
                ..Default::default()
            })
            .unwrap()
            .id;
        let mine = tasks
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(me.clone()),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("docs/notes.md").unwrap(),
                to: me,
                note: Some("write the release note".into()),
                after: vec![merge.clone()],
                ..Default::default()
            })
            .unwrap()
            .id;
        let work = Arc::new(Says::new("I looked at it and stopped"));
        let w = work.clone();
        i.answer_with(move |_, phase| match phase {
            Phase::Work { .. } => w.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>,
            _ => Arc::new(Says::new("")),
        });
        (i, key, conv, merge, mine, work, since)
    }

    fn work_for(i: &Install, key: &InstanceKey) -> Work {
        Work {
            handed_on: false,
            home: i.home.clone(),
            accounts: i.accounts.clone(),
            st: Arc::new(i.st.clone()),
            key: key.clone(),
            requester: Some(Requester::Owner),
            unattended: false,
        }
    }

    /// The answering turn's half and the walk's delivery, then wait.
    async fn the_turn_ends(i: &Install, key: &InstanceKey, since: u64) {
        crate::work::start_work(work_for(i, key), since);
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        crate::work::until_no_work_is_owed(&i.home).await;
    }

    async fn ended_by_yuki(i: &Install, conv: &ConvId, id: &TaskId, act: TaskAct) {
        vilago_core::Tasks::open(&i.home)
            .unwrap()
            .append(
                id,
                conv,
                Some(Party::Human {
                    human: vilago_core::HumanId("yuki".into()),
                }),
                act,
            )
            .unwrap();
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        crate::work::until_no_work_is_owed(&i.home).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_row_an_agent_gave_itself_waits_until_what_it_names_ends() {
        let (i, key, conv, merge, mine, work, since) = a_row_after_yukis("after-self", "af1").await;
        the_turn_ends(&i, &key, since).await;
        assert!(
            work.asks().is_empty(),
            "nothing ran before {} ended: {:?}",
            merge.0,
            work.asks()
                .iter()
                .map(|a| a.message.clone())
                .collect::<Vec<_>>()
        );

        ended_by_yuki(
            &i,
            &conv,
            &merge,
            TaskAct::Closed {
                decided: false,
                note: Some("merged".into()),
                files: Vec::new(),
                links: Vec::new(),
            },
        )
        .await;
        let asked = work.asks();
        assert_eq!(asked.len(), 1, "{} ran once, after {}", mine.0, merge.0);
        assert!(
            asked[0].message.contains(&format!("[{}]", mine.0)),
            "{}",
            asked[0].message
        );
        assert!(
            asked[0].message.contains(&format!(
                "- {} \"src/release/\" was closed by yuki: merged\n",
                merge.0
            )),
            "{}",
            asked[0].message
        );
    }

    /// **Both rows its own, and the first one's turn closes it before the
    /// walk's wake pass runs** (#884, the final review). In a group the walk
    /// delivers only after every agent has answered, while `start_work` runs
    /// right after this one's answer -- so t1's turn can close t1 and run its
    /// own wake pass first. t2 was then waiting on nothing, belonged to the
    /// agent that raised it, and was nobody's to hand out until the sweep.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_row_of_its_own_runs_when_its_first_rows_turn_closes_it() {
        let mut i = Install::new("after-own-two", &[("yuki", &["af3"])]).await;
        let (inst, _) = i.agent("af3");
        let key = inst.key();
        let group = i.group("yuki", "crew", &["af3"]).await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let conv = ConvId(grpid);
        let first = i.deliver().await;
        i.walk(&first).await;
        let me = Party::Agent {
            instance: key.clone(),
        };
        let tasks = vilago_core::Tasks::open(&i.home).unwrap();
        let since = tasks.tip().unwrap();
        let draft = tasks
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(me.clone()),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("src/draft/").unwrap(),
                to: me.clone(),
                note: Some("draft the post".into()),
                ..Default::default()
            })
            .unwrap()
            .id;
        let publish = tasks
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(me.clone()),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("docs/publish.md").unwrap(),
                to: me.clone(),
                note: Some("publish it".into()),
                after: vec![draft.clone()],
                ..Default::default()
            })
            .unwrap()
            .id;
        // t1's turn closes t1, once.
        let (home, closes, by) = (i.home.clone(), draft.clone(), me.clone());
        let (room, once) = (
            conv.clone(),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        let work = Arc::new(Says::new("done").on_ask(move || {
            if !once.swap(true, std::sync::atomic::Ordering::SeqCst) {
                vilago_core::Tasks::open(&home)
                    .unwrap()
                    .append(
                        &closes,
                        &room,
                        Some(by.clone()),
                        TaskAct::Closed {
                            decided: false,
                            note: Some("drafted".into()),
                            files: Vec::new(),
                            links: Vec::new(),
                        },
                    )
                    .unwrap();
            }
        }));
        let w = work.clone();
        i.answer_with(move |_, phase| match phase {
            Phase::Work { .. } => w.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>,
            _ => Arc::new(Says::new("")),
        });

        // The answering turn's half only: the walk has not delivered yet.
        crate::work::start_work(work_for(&i, &key), since);
        crate::work::until_no_work_is_owed(&i.home).await;
        let asked = work.asks();
        assert_eq!(
            asked.len(),
            2,
            "{} ran, then {}: {:?}",
            draft.0,
            publish.0,
            asked.iter().map(|a| a.message.clone()).collect::<Vec<_>>()
        );
        assert!(
            asked[1].message.contains(&format!("[{}]", publish.0)),
            "{}",
            asked[1].message
        );
        assert!(
            asked[1].message.contains(&format!(
                "- {} \"src/draft/\" was closed by af3: drafted\n",
                draft.0
            )),
            "{}",
            asked[1].message
        );
    }

    /// **A cancel reaches the row waiting on it** (Yuki, 2026-10-11): it is
    /// handed out, told, and its agent decides.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancel_hands_the_waiting_row_out_saying_so() {
        let (i, key, conv, merge, mine, work, since) =
            a_row_after_yukis("after-cancel", "af2").await;
        the_turn_ends(&i, &key, since).await;
        assert!(work.asks().is_empty());
        ended_by_yuki(
            &i,
            &conv,
            &merge,
            TaskAct::cancelled(Some("not shipping".into())),
        )
        .await;
        let asked = work.asks();
        assert_eq!(asked.len(), 1, "{} ran once", mine.0);
        assert!(
            asked[0].message.contains(&format!(
                "- {} \"src/release/\" was cancelled by yuki: not shipping\n",
                merge.0
            )),
            "{}",
            asked[0].message
        );
    }
}

/// **A row that waits behind a running work turn says so** (#838).
///
/// Rows for one agent in one room run one at a time, so a one-second send
/// waited behind an hour-long code turn and nobody was told: on home, j1 said
/// it by hand. The wait stays; the room is told what it is waiting for.
#[cfg(test)]
mod a_row_behind_a_running_turn {
    use super::*;
    use crate::work::Again;
    use crate::work::Work;
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering;
    use std::sync::Mutex;
    use vilago_core::ConvId;
    use vilago_core::Party;
    use vilago_tools::Requester;

    #[tokio::test(flavor = "multi_thread")]
    async fn the_room_is_told_what_a_queued_row_waits_for() {
        let mut i = Install::new("waits-behind", &[("yuki", &["q1"])]).await;
        let (inst, _) = i.agent("q1");
        let key = inst.key();
        let group = i.group("yuki", "crew", &["q1"]).await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let conv = ConvId(grpid);
        // A group reaches an agent's account with its first message, and the
        // notice is sent from that account.
        i.says("yuki", group, "the plan for today").await;
        let first = i.deliver().await;
        i.walk(&first).await;
        let row = |pointer: &str| {
            vilago_core::Tasks::open(&i.home)
                .unwrap()
                .create(vilago_core::NewRow {
                    conv: conv.clone(),
                    by: Some(Party::Human {
                        human: inst.human.clone(),
                    }),
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer::new(pointer).unwrap(),
                    to: Party::Agent {
                        instance: key.clone(),
                    },
                    ..Default::default()
                })
                .unwrap()
                .id
        };
        let long = row("src/feature.rs");
        let short = row("docs/probe.xdc");

        // The first work turn holds its lane until the test lets it go.
        let started = Arc::new(AtomicBool::new(false));
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = Mutex::new(held);
        let (s, first_ask) = (started.clone(), Arc::new(AtomicBool::new(true)));
        let work = Arc::new(Says::new("done").on_ask(move || {
            if first_ask.swap(false, Ordering::SeqCst) {
                s.store(true, Ordering::SeqCst);
                let _ = held
                    .lock()
                    .unwrap()
                    .recv_timeout(std::time::Duration::from_secs(60));
            }
        }));
        let w = work.clone();
        i.answer_with(move |_, phase| match phase {
            Phase::Work { .. } => w.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>,
            _ => Arc::new(Says::new("")),
        });
        crate::work::as_if_its_wake_started_it(&i.home);
        let work_for = || Work {
            handed_on: false,
            home: i.home.clone(),
            accounts: i.accounts.clone(),
            st: Arc::new(i.st.clone()),
            key: key.clone(),
            requester: Some(Requester::Owner),
            unattended: false,
        };

        crate::work::work_each_room(work_for(), vec![long.clone()], Again::Always);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !started.load(Ordering::SeqCst) {
            assert!(
                std::time::Instant::now() < deadline,
                "the long turn started"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        crate::work::work_each_room(work_for(), vec![short.clone()], Again::IfNew);

        // `long` has no title, so it is named by its pointer, as `headline` does.
        let told = "[q1] ⏸️ 1 task waits for \"src/feature.rs\", which I started under a \
                    minute ago. I'll start it when it's done."
            .to_string();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            i.deliver().await;
            let seen = i.texts("yuki", group).await;
            if seen.contains(&told) {
                // Once, and only for the row that waited: the long one went
                // onto an idle lane and said nothing.
                assert_eq!(
                    seen.iter().filter(|t| t.contains(" waits for ")).count(),
                    1,
                    "{seen:?}"
                );
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Yuki was told what the row waits for: {seen:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        // The wait itself is unchanged: the short row has not started.
        assert_eq!(
            work.asks().len(),
            0,
            "nothing finished while the lane is held"
        );

        release.send(()).unwrap();
        crate::work::until_no_work_is_owed(&i.home).await;
        let asked = work.asks();
        assert_eq!(asked.len(), 2, "each row was worked once, in turn");
        assert!(
            asked[0].message.contains("src/feature.rs"),
            "{:?}",
            asked[0].message
        );
        assert!(
            asked[1].message.contains("docs/probe.xdc"),
            "{:?}",
            asked[1].message
        );
    }
}

/// **A work turn that stopped in a group with a visitor says only that** (#971
/// F-b; Yuki, 2026-10-24): the reason can carry what the CLI printed, so the
/// group's line names the task alone and the whole line goes to the person's
/// one-to-one, as a chat turn's does (`turn_failed::broke_notice_here`). The
/// control, the same group with nobody visiting, says why on its line.
#[cfg(test)]
mod a_stopped_work_turn {
    use super::the_in_flight_marker::{work, Down};
    use super::*;
    use crate::work::work_turn;
    use vilago_core::{ConvId, Party};

    #[tokio::test(flavor = "multi_thread")]
    async fn in_a_group_with_a_visitor_says_only_that_it_stopped() {
        for visitor in [false, true] {
            let tag = if visitor {
                "stopped-visitor"
            } else {
                "stopped-control"
            };
            let mut i = Install::new(tag, &[("yuki", &["w1"])]).await;
            i.add_stranger("ann").await;
            let key = i.agent("w1").0.key();
            let members: &[&str] = if visitor { &["w1", "ann"] } else { &["w1"] };
            let group = i.group("yuki", "crew", members).await;
            i.says("yuki", group, "hello").await;
            i.deliver().await;
            let conv = ConvId(
                chat::Chat::load_from_db(i.person("yuki"), group)
                    .await
                    .unwrap()
                    .grpid,
            );
            if visitor {
                let ann = crate::rooms::own_key(i.person("ann")).await.unwrap();
                i.st.registry
                    .add_visitor(vilago_core::Visitor {
                        key: ann,
                        address: address("ann"),
                        name: "Ann".into(),
                        group: conv.0.clone(),
                        group_name: "crew".into(),
                        made_by: vilago_core::HumanId("yuki".into()),
                        made_at: vilago_core::now(),
                        rest: Default::default(),
                    })
                    .unwrap();
                crate::state::save_state(&i.home, &i.st).unwrap();
            }
            let id = vilago_core::Tasks::open(&i.home)
                .unwrap()
                .create(vilago_core::NewRow {
                    conv: conv.clone(),
                    by: Some(Party::Human {
                        human: key.human.clone(),
                    }),
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer::new("src/fib.go").unwrap(),
                    to: Party::Agent {
                        instance: key.clone(),
                    },
                    ..Default::default()
                })
                .unwrap()
                .id;
            i.answer_with(|_, phase| match phase {
                Phase::Work { .. } => Arc::new(Down) as Arc<dyn vilago_core::Runtime + Send + Sync>,
                _ => Arc::new(Says::new("")),
            });
            crate::work::as_if_its_wake_started_it(&i.home);
            let _ = work_turn(&work(&i, &key, false), &id).await;
            let card = crate::board::cards(&i.home)
                .load()
                .by_conv
                .get(&conv.slug())
                .cloned()
                .expect("the group's card");
            let raw = i.accounts[&card.account]
                .get_webxdc_status_updates(
                    deltachat::message::MsgId::new(card.msg),
                    deltachat::webxdc::StatusUpdateSerial::new(0),
                )
                .await
                .unwrap();
            let lines: Vec<String> = serde_json::from_str::<Vec<serde_json::Value>>(&raw)
                .unwrap()
                .into_iter()
                .filter_map(|u| u["info"].as_str().map(str::to_string))
                .filter(|l| l.contains("stopped on"))
                .collect();
            assert_eq!(lines.len(), 1, "{lines:?}");
            let dm = i.one_to_one("yuki", "w1").await;
            i.deliver().await;
            let told: Vec<String> = i
                .texts("yuki", dm)
                .await
                .into_iter()
                .filter(|t| t.contains("the provider is down"))
                .collect();
            if visitor {
                assert!(
                    !lines[0].contains("the provider is down"),
                    "the reason reached the group: {}",
                    lines[0]
                );
                assert_eq!(told.len(), 1, "the person wasn't told why: {told:?}");
            } else {
                assert!(lines[0].contains("the provider is down"), "{}", lines[0]);
                assert!(told.is_empty(), "{told:?}");
            }
        }
    }
}

/// **A work turn's in-flight marker is there while it runs, and gone when it
/// returns** (#868): after success, after an error, on a turn handed on, and
/// when the steps after the model call hang. j2's `in-flight/j2` outlived
/// its turn on home, and every deploy refused until it was removed by hand.
#[cfg(test)]
mod the_in_flight_marker {
    use super::*;
    use crate::work::work_turn;
    use crate::work::Work;
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering;
    use vilago_core::ConvId;
    use vilago_core::Party;
    use vilago_tools::Requester;

    /// A runtime that fails every ask, as a provider that is down does.
    pub(super) struct Down;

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

    /// One agent, a row for it, and the marker's path. `rt` answers the work
    /// turn; `seen` is set when the marker was there during the model call.
    async fn a_row(
        tag: &str,
        agent: &str,
        rt: impl Fn(Arc<AtomicBool>, PathBuf) -> Arc<dyn vilago_core::Runtime + Send + Sync>,
    ) -> (
        Install,
        InstanceKey,
        vilago_core::TaskId,
        PathBuf,
        Arc<AtomicBool>,
    ) {
        let mut i = Install::new(tag, &[("yuki", &[agent])]).await;
        let (inst, _) = i.agent(agent);
        let key = inst.key();
        let group = i.group("yuki", "crew", &[agent]).await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let conv = ConvId(grpid);
        let first = i.deliver().await;
        i.walk(&first).await;
        let id = vilago_core::Tasks::open(&i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(Party::Human {
                    human: inst.human.clone(),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("src/fib.go").unwrap(),
                to: Party::Agent {
                    instance: key.clone(),
                },
                ..Default::default()
            })
            .unwrap()
            .id;
        let marker = crate::work::in_flight_dir(&i.home).join(agent);
        let seen = Arc::new(AtomicBool::new(false));
        let work = rt(seen.clone(), marker.clone());
        i.answer_with(move |_, phase| match phase {
            Phase::Work { .. } => work.clone(),
            _ => Arc::new(Says::new("")),
        });
        crate::work::as_if_its_wake_started_it(&i.home);
        (i, key, id, marker, seen)
    }

    /// Says `reply`, after noting whether the marker was there, and what it
    /// said.
    fn watching(
        seen: Arc<AtomicBool>,
        marker: PathBuf,
    ) -> Arc<dyn vilago_core::Runtime + Send + Sync> {
        Arc::new(Says::new("done").on_ask(move || {
            let said = std::fs::read_to_string(&marker).unwrap_or_default();
            let ours = format!("pid {} since ", std::process::id());
            seen.store(said.starts_with(&ours), Ordering::SeqCst);
        }))
    }

    pub(super) fn work(i: &Install, key: &InstanceKey, handed_on: bool) -> Work {
        Work {
            handed_on,
            home: i.home.clone(),
            accounts: i.accounts.clone(),
            st: Arc::new(i.st.clone()),
            key: key.clone(),
            requester: Some(Requester::Owner),
            unattended: false,
        }
    }

    /// **A held work turn leaves its row the agent's** (#957 PR 2): not
    /// asked, kept in the hold, neither stranded nor given up on, and
    /// handed back at the reset.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_held_work_turn_leaves_its_row_for_the_reset() {
        let (i, key, id, _marker, seen) = a_row("held-work", "w1", watching).await;
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let e = crate::holds::Entry {
            paid_by: None,
            name: "local".into(),
        };
        let r = vilago_core::Refused {
            service: vilago_core::Service::Claude,
            kind: vilago_core::Kind::UsageLimit,
            until: Some(vilago_core::now() + 3600),
            raw: "x".into(),
        };
        crate::holds::record(&i.home, &e, Err(&r), vilago_core::now());
        work_turn(&work(&i, &key, false), &id)
            .await
            .expect("the work turn");
        assert!(!seen.load(Ordering::SeqCst), "the held provider was asked");
        let row = vilago_core::Tasks::open(&i.home)
            .unwrap()
            .row(&id)
            .unwrap()
            .unwrap();
        assert_eq!(row.state, vilago_core::State::Claimed, "still the agent's");
        assert!(crate::holds::held_rows(&i.home).contains(&id.0));
        assert!(
            crate::work::not_held(&i.home, vec![id.clone()]).is_empty(),
            "boot would re-hand it"
        );
        // **Boot leaves it be** (#957 PR 2): claimed three times, a held row
        // is still not given up on as "Interrupted 3 times" -- the release
        // hands it back.
        let tasks = vilago_core::Tasks::open(&i.home).unwrap();
        for _ in 0..2 {
            tasks
                .append(
                    &id,
                    &row.origin,
                    Some(Party::Agent {
                        instance: key.clone(),
                    }),
                    vilago_core::TaskAct::Claimed,
                )
                .unwrap();
        }
        crate::work::recover_dropped_work(vilago_home::here::Here::new(
            &i.home,
            &i.accounts,
            &i.st,
        ))
        .await
        .unwrap();
        let after = tasks.row(&id).unwrap().unwrap();
        assert_eq!(
            after.state,
            vilago_core::State::Claimed,
            "given up on at boot: {:?}",
            after.outcome_note
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn it_is_gone_when_a_work_turn_succeeds() {
        let (i, key, id, marker, seen) = a_row("inflight-ok", "m1", watching).await;
        work_turn(&work(&i, &key, false), &id)
            .await
            .expect("the work turn");
        assert!(
            seen.load(Ordering::SeqCst),
            "the marker was there, saying this process, while the model ran"
        );
        assert!(!marker.exists(), "and gone when work_turn returned");
        crate::work::until_no_work_is_owed(&i.home).await;
    }

    /// **A withdraw between the work turn's read and its claim is kept**
    /// (#1529, B7): Yuki withdraws the row after the turn read it Open and
    /// before it claimed it. The claim isn't written over the withdraw, so
    /// the row stays withdrawn, nothing is asked of the model, and a restart
    /// has no claimed row to run again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancel_between_read_and_claim_is_kept() {
        let within = std::time::Duration::from_secs(60);
        let (i, key, id, _marker, asked) = a_row("claim-after-cancel", "m6", |asked, _| {
            Arc::new(Says::new("done").on_ask(move || asked.store(true, Ordering::SeqCst)))
        })
        .await;
        let (home, row) = (i.home.clone(), id.clone());
        crate::work::before_the_claim(&i.home)
            .lock()
            .unwrap()
            .insert(
                i.home.clone(),
                Box::new(move || {
                    let t = vilago_core::Tasks::open(&home).unwrap();
                    let read = t.row(&row).unwrap().unwrap();
                    let yuki = Party::Human {
                        human: vilago_core::HumanId("yuki".into()),
                    };
                    vilago_core::authorize(&read, &yuki, "cancel").expect("Yuki's to withdraw");
                    t.append(
                        &row,
                        &read.origin,
                        Some(yuki),
                        vilago_core::act_from("cancel", Some("not now".into()), None, Vec::new())
                            .unwrap(),
                    )
                    .unwrap();
                }),
            );
        tokio::time::timeout(within, work_turn(&work(&i, &key, false), &id))
            .await
            .expect("the work turn took too long")
            .expect("the work turn");
        let ran = crate::work::before_the_claim(&i.home)
            .lock()
            .unwrap()
            .remove(&i.home)
            .is_none();
        assert!(ran, "the hook never ran");
        let t = vilago_core::Tasks::open(&i.home).unwrap();
        assert_eq!(
            t.row(&id).unwrap().unwrap().state,
            vilago_core::State::Cancelled,
            "the withdraw was written over"
        );
        assert!(
            !t.history(&id)
                .unwrap()
                .iter()
                .any(|m| matches!(m.act, vilago_core::TaskAct::Claimed)),
            "claimed after it was withdrawn"
        );
        assert!(!asked.load(Ordering::SeqCst), "the withdrawn work was done");
        tokio::time::timeout(within, crate::work::until_no_work_is_owed(&i.home))
            .await
            .expect("work still owed");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn it_is_gone_when_a_work_turn_fails() {
        let (i, key, id, marker, _) = a_row("inflight-err", "m2", |_, _| Arc::new(Down)).await;
        let _ = work_turn(&work(&i, &key, false), &id).await;
        assert!(!marker.exists(), "gone after a turn whose provider failed");
        crate::work::until_no_work_is_owed(&i.home).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn it_is_gone_when_a_handed_on_turn_ends() {
        let (i, key, id, marker, seen) = a_row("inflight-hand", "m3", watching).await;
        work_turn(&work(&i, &key, true), &id)
            .await
            .expect("the work turn");
        assert!(seen.load(Ordering::SeqCst), "there while it ran");
        assert!(!marker.exists(), "gone after a turn that was handed on");
        crate::work::until_no_work_is_owed(&i.home).await;
    }

    /// **The steps after the model call hang** -- the shape of j2's marker on
    /// home -- and the turn still ends, at its ceiling, and takes its marker
    /// with it.
    #[tokio::test(flavor = "multi_thread")]
    async fn it_is_gone_when_the_steps_after_the_turn_hang() {
        let (i, key, id, marker, seen) = a_row("inflight-hang", "m4", watching).await;
        let second = std::time::Duration::from_secs(1);
        crate::work::post_turn_ceilings(&i.home)
            .lock()
            .unwrap()
            .insert(i.home.clone(), second);
        crate::work::post_turn_waits(&i.home)
            .lock()
            .unwrap()
            .insert(i.home.clone(), std::time::Duration::from_secs(300));
        let started = std::time::Instant::now();
        work_turn(&work(&i, &key, false), &id)
            .await
            .expect("cut, not failed");
        let took = started.elapsed();
        crate::work::post_turn_waits(&i.home)
            .lock()
            .unwrap()
            .remove(&i.home);
        crate::work::post_turn_ceilings(&i.home)
            .lock()
            .unwrap()
            .remove(&i.home);
        assert!(seen.load(Ordering::SeqCst), "there while it ran");
        // Cut at a 1 s ceiling against a 300 s wait: well under it is a
        // cut, with room for a loaded machine (#987; it was 15 s of 30).
        assert!(
            took < std::time::Duration::from_secs(120),
            "the hang was cut at the ceiling: {took:?}"
        );
        assert!(!marker.exists(), "and the marker went with it");
    }
}

/// **A file sent in chat is copied where the agent can read it** (#832, LLD
/// §10), with real dc-core between the accounts.
#[cfg(test)]
mod a_file_sent_in_chat {
    use super::*;
    use crate::dc::Viewtype;

    /// Every file under any room's `inbox/chat/`, as (name, bytes).
    fn copies(i: &Install) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        let Ok(rooms) = std::fs::read_dir(i.home.join("shared")) else {
            return out;
        };
        for room in rooms.flatten() {
            let Ok(files) = std::fs::read_dir(room.path().join("inbox/chat")) else {
                continue;
            };
            for f in files.flatten() {
                out.push((
                    f.file_name().to_string_lossy().into_owned(),
                    std::fs::read(f.path()).unwrap_or_default(),
                ));
            }
        }
        out.sort();
        out
    }

    /// Yuki sends `name` to j1 and the turn runs; returns the install and what
    /// the agent was told.
    async fn sent(tag: &str, viewtype: Viewtype, name: &str, bytes: &[u8]) -> (Install, String) {
        let mut i = Install::new(tag, &[("yuki", &["j1"])]).await;
        let answers = Arc::new(Says::new("seen"));
        let a = answers.clone();
        i.answer_with(move |_, phase| match phase {
            Phase::Answer => a.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>,
            _ => Arc::new(Says::new("")),
        });
        let chat = i.one_to_one("yuki", "j1").await;
        i.sends_file("yuki", chat, viewtype, name, bytes).await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let told = answers
            .asks()
            .first()
            .map(|a| a.message.clone())
            .unwrap_or_default();
        (i, told)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_zip_is_copied_byte_for_byte_and_its_path_is_in_the_turn() {
        let (i, told) = sent("att-zip", Viewtype::File, "notes.zip", b"PK-zip-bytes").await;
        let c = copies(&i);
        assert_eq!(c.len(), 1, "{c:?}");
        assert!(c[0].0.ends_with("-notes.zip"), "{}", c[0].0);
        assert_eq!(c[0].1, b"PK-zip-bytes");
        assert!(
            told.contains("inbox/chat/") && told.contains("notes.zip"),
            "{told}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_image_is_copied_too() {
        let jpeg = [
            0xff, 0xd8, 0xff, 0xe0, 0, 0x10, b'J', b'F', b'I', b'F', 0, 1, 1,
        ];
        let (i, told) = sent("att-image", Viewtype::Image, "photo.jpg", &jpeg).await;
        let c = copies(&i);
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(c[0].1, jpeg);
        assert!(told.contains("inbox/chat/"), "{told}");
    }

    /// Deploy review P1-a: an audio file is never transcribed, so a copy
    /// gated on a transcript would never have been made.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_audio_file_is_copied_and_does_not_promise_a_transcript() {
        let (i, told) = sent("att-audio", Viewtype::Audio, "song.mp3", b"ID3-audio").await;
        assert_eq!(copies(&i).len(), 1, "{:?}", copies(&i));
        // **An audio file alone gets a turn** (#883): nothing transcribes one,
        // so it is ready once it is here, and the agent is told where it is.
        assert!(
            told.contains("[an audio file: song.mp3"),
            "no turn ran for an audio file sent alone: {told:?}"
        );
        let conv = vilago_core::ConvId::direct(&address("j1"), &address("yuki"));
        let said: Vec<String> = vilago_core::Timeline::open(&i.home, &conv)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.kind {
                vilago_core::EventKind::Said { parts, .. } => {
                    Some(vilago_core::event::what_was_said(&parts))
                }
                _ => None,
            })
            .collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(
            said[0].starts_with("[an audio file: song.mp3 — in the room's folder at `inbox/chat/"),
            "{}",
            said[0]
        );
        assert!(!said[0].contains("not transcribed"), "{}", said[0]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_voice_note_is_copied_and_with_no_transcript_still_gets_a_turn() {
        let (i, told) = sent("att-voice", Viewtype::Voice, "voice.ogg", b"OggS-voice").await;
        let c = copies(&i);
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(c[0].1, b"OggS-voice");
        // **No transcript is not "wait for ever"** (#883): this install has no
        // whisper model, so nothing transcribes it, and nothing will later.
        // The turn runs and is told why there are no words.
        assert!(told.contains("could not be transcribed"), "{told:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_sticker_is_not_copied() {
        let png: &[u8] = &[
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52,
            0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 0x0d, 0x49,
            0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xff, 0xff, 0x3f, 0, 5, 0xfe, 2, 0xfe, 0xa7,
            0x35, 0x81, 0x84, 0, 0, 0, 0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        let (i, _) = sent("att-sticker", Viewtype::Sticker, "s.png", png).await;
        assert!(copies(&i).is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_hostile_name_is_copied_under_its_safe_form() {
        let (i, told) = sent("att-hostile", Viewtype::File, "x$(touch pwned).zip", b"z").await;
        let c = copies(&i);
        assert_eq!(c.len(), 1, "{c:?}");
        assert!(c[0].0.ends_with("-x_touch_pwned.zip"), "{}", c[0].0);
        assert!(!told.contains("-x$(touch"), "{told}");
    }

    /// Both agents receive the message; one copy is made.
    /// Yuki's #t297 answer: only the board card is left out; any other app a
    /// person sends is copied for review.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_board_card_is_not_copied_but_another_app_is() {
        let card = vilago_board::card("", false, false, "").unwrap();
        let (i, _) = sent("att-card", Viewtype::Webxdc, "tasks.xdc", &card).await;
        assert!(copies(&i).is_empty(), "the board card: {:?}", copies(&i));
        let other = vilago_core::xdc::build(&[
            ("index.html", b"<html></html>"),
            ("manifest.toml", b"name = \"Other app\"\n"),
        ]);
        let (i, told) = sent("att-xdc", Viewtype::Webxdc, "other.xdc", &other).await;
        let c = copies(&i);
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(c[0].1, other);
        assert!(told.contains("inbox/chat/"), "{told}");
    }

    /// §6: a file whose message came first and whose bytes land later is
    /// copied by `note_it_arrived`, and its `Arrived` carries the copy -- or
    /// the reason there is none.
    async fn a_late_file(tag: &str, config: Option<&str>) -> (Install, Vec<vilago_core::Event>) {
        use vilago_core::event::{MediaKind, Part, Readiness};
        use vilago_core::{Actor, ConvId, EventKind, Timeline};
        let i = Install::new(tag, &[("yuki", &["j1"])]).await;
        if let Some(c) = config {
            std::fs::write(i.home.join("config.toml"), c).unwrap();
        }
        let chat = i.one_to_one("yuki", "j1").await;
        i.sends_file("yuki", chat, Viewtype::File, "late.zip", b"late-bytes")
            .await;
        // Delivered, but never walked: nothing has copied it yet.
        let arrived = i.deliver().await;
        let at = arrived
            .iter()
            .find(|a| a.account.is_some())
            .expect("j1 got it");
        let (_, ctx) = i.agent("j1");
        let m = Message::load_from_db(&ctx, at.msg_id).await.unwrap();
        let conv = ConvId::direct(&address("j1"), &address("yuki"));
        let tl = Timeline::open(&i.home, &conv).unwrap();
        // What `on_message` wrote when the bytes were not here yet.
        tl.append(
            Actor::Core,
            None,
            EventKind::Said {
                parts: vec![Part::Media {
                    kind: MediaKind::File,
                    name: Some("late.zip".into()),
                    bytes: None,
                    readiness: Readiness::AwaitingDownload,
                    copied: Default::default(),
                }],
                msg: Some(vilago_core::MsgRef {
                    rfc724: m.rfc724_mid().to_string(),
                    seen_at: vilago_core::ChatKey::new(vilago_core::AccountId(1), 7),
                    local_id: 1,
                }),
                via: None,
            },
        )
        .unwrap();
        crate::latefiles::note_it_arrived(&i.home, &ctx, &i.st.registry, at.msg_id)
            .await
            .unwrap();
        let events = tl.read_all().unwrap();
        (i, events)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_that_lands_late_is_copied_and_the_arrival_says_where() {
        let (i, events) = a_late_file("att-late", None).await;
        let copied = events
            .iter()
            .find_map(|e| match &e.kind {
                vilago_core::EventKind::Arrived { copied, .. } => Some(copied.clone()),
                _ => None,
            })
            .expect("an arrival was written");
        let vilago_core::attach::Copied::At { path, .. } = copied else {
            panic!("{copied:?}")
        };
        let c = copies(&i);
        assert_eq!(c.len(), 1, "{c:?}");
        assert!(path.ends_with(&c[0].0), "{path} vs {}", c[0].0);
        assert_eq!(c[0].1, b"late-bytes");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_late_file_that_is_not_copied_says_why() {
        let cfg = "[providers.local]\nkind = \"openai-compatible\"\n\
                   base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n\
                   [attachments]\nmax_mib = 0\n";
        let (i, events) = a_late_file("att-late-off", Some(cfg)).await;
        assert!(copies(&i).is_empty());
        let copied = events
            .iter()
            .find_map(|e| match &e.kind {
                vilago_core::EventKind::Arrived { copied, .. } => Some(copied.clone()),
                _ => None,
            })
            .expect("an arrival was written");
        let vilago_core::attach::Copied::NotCopied { reason } = copied else {
            panic!("{copied:?}")
        };
        assert!(reason.contains("turned off"), "{reason}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_with_two_agents_gets_exactly_one_copy() {
        let mut i = Install::new("att-group", &[("yuki", &["g1", "g2"])]).await;
        i.answer_with(|_, _| Arc::new(Says::new("")));
        let group = i.group("yuki", "files", &["g1", "g2"]).await;
        let first = i.deliver().await;
        i.walk(&first).await;
        i.sends_file("yuki", group, Viewtype::File, "plan.pdf", b"%PDF-plan")
            .await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let c = copies(&i);
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(c[0].1, b"%PDF-plan");
    }

    /// **#832, a file that lands after its words.** Yuki sends j1 a file over
    /// dc-core's 140,000-byte split, and only the words are delivered: what
    /// MEASURED on base, 2026-10-09, with an 8.9 MB PDF. Returns the install,
    /// Yuki's chat, j1's copy, the file, and the runtime that records turns.
    async fn words_before_the_file(tag: &str) -> (Install, ChatId, Arrived, Vec<u8>, Arc<Says>) {
        let mut i = Install::new(tag, &[("yuki", &["j1"])]).await;
        let answers = Arc::new(Says::new("seen"));
        let a = answers.clone();
        i.answer_with(move |_, phase| match phase {
            Phase::Answer => a.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>,
            _ => Arc::new(Says::new("")),
        });
        let chat = i.one_to_one("yuki", "j1").await;
        let big: Vec<u8> = (0..200_000u32).map(|n| (n % 251) as u8).collect();
        i.sends_file("yuki", chat, Viewtype::File, "report.pdf", &big)
            .await;
        let arrived = i.deliver_all_but_files().await;
        let at = arrived
            .iter()
            .find(|a| a.account.is_some())
            .expect("j1 got the words")
            .clone();
        i.walk(&arrived).await;
        (i, chat, at, big, answers)
    }

    /// The reactions on Yuki's own message, as his app shows them.
    async fn on_yukis_message(i: &Install, chat: ChatId) -> String {
        let yuki = i.person("yuki");
        let mut mine = None;
        for item in chat::get_chat_msgs(yuki, chat).await.unwrap() {
            if let chat::ChatItem::Message { msg_id } = item {
                if !Message::load_from_db(yuki, msg_id).await.unwrap().is_info() {
                    mine = Some(msg_id);
                }
            }
        }
        deltachat::reaction::get_msg_reactions(yuki, mine.expect("Yuki's message"))
            .await
            .unwrap()
            .to_string()
    }

    fn what_j1_was_told(answers: &Says) -> Vec<String> {
        answers.asks().into_iter().map(|a| a.message).collect()
    }

    fn queues_and_lanes() -> (crate::serve::Queues, crate::cli::Lanes) {
        (Default::default(), crate::cli::Lanes::new())
    }

    /// The words are recorded with the file still to come, a ⏳ goes on them,
    /// and no turn runs. When the file lands it is copied, the turn runs with
    /// it, and the ⏳ comes down.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_that_lands_after_its_words_is_waited_for_then_answered() {
        use vilago_core::event::{Part, Readiness};
        use vilago_core::{ConvId, EventKind, Timeline};
        let (i, chat, at, big, answers) = words_before_the_file("late-landed").await;
        assert!(
            what_j1_was_told(&answers).is_empty(),
            "no turn without the file"
        );
        let conv = ConvId::direct(&address("j1"), &address("yuki"));
        let tl = Timeline::open(&i.home, &conv).unwrap();
        let parts = tl
            .read_all()
            .unwrap()
            .into_iter()
            .find_map(|e| match e.kind {
                EventKind::Said { parts, .. } => Some(parts),
                _ => None,
            })
            .expect("the words are recorded");
        assert!(
            parts.iter().any(|p| matches!(p,
                Part::Media { name: Some(n), bytes: Some(200_000), readiness: Readiness::AwaitingDownload, .. }
                if n == "report.pdf")),
            "the file is recorded as coming: {parts:?}"
        );
        assert_eq!(
            crate::latefiles::late_files(&i.home).load().messages.len(),
            1
        );
        i.deliver_all_but_files().await;
        assert!(
            on_yukis_message(&i, chat)
                .await
                .contains(crate::latefiles::WAITING),
            "Yuki sees it wait: {}",
            on_yukis_message(&i, chat).await
        );

        i.deliver().await;
        let (_, ctx) = i.agent("j1");
        let st = Arc::new(i.st.clone());
        let (queues, lanes) = queues_and_lanes();
        let drain = crate::latefiles::file_landed(
            &i.home,
            &i.accounts,
            &st,
            &queues,
            &lanes,
            &ctx,
            at.msg_id,
        )
        .await
        .expect("the waiting turn is queued");
        drain.await.unwrap();

        let told = what_j1_was_told(&answers);
        assert_eq!(told.len(), 1, "one turn, once the file is here: {told:?}");
        assert!(
            told[0].contains("inbox/chat/") && told[0].contains("report.pdf"),
            "{}",
            told[0]
        );
        let c = copies(&i);
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(c[0].1, big);
        assert!(crate::latefiles::late_files(&i.home)
            .load()
            .messages
            .is_empty());
        let ii = &i;
        crate::hermetic::until(
            "the ⏳ coming down",
            std::time::Duration::from_millis(100),
            || async move {
                ii.deliver().await;
                let shown = on_yukis_message(ii, chat).await;
                if shown.contains(crate::latefiles::WAITING) {
                    Err(shown)
                } else {
                    Ok(())
                }
            },
        )
        .await;
        // Taken, so a tick after it answers nothing again.
        assert!(crate::latefiles::on_tick(
            &i.home,
            &i.accounts,
            &st,
            &queues,
            &lanes,
            vilago_core::now() + crate::latefiles::WAIT_FOR_A_LATE_FILE + 1,
        )
        .await
        .is_empty());
    }

    /// **The ⏳ comes down when the wait ends, by the harness itself** -- not
    /// left to a turn's sign of life, which in a group is often another
    /// account's, and so cannot clear the one the holding account put up.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_hourglass_comes_down_when_the_wait_ends() {
        use vilago_core::{ConvId, Timeline};
        let (i, chat, at, _, _) = words_before_the_file("late-hourglass").await;
        i.deliver_all_but_files().await;
        assert!(on_yukis_message(&i, chat)
            .await
            .contains(crate::latefiles::WAITING));
        let (_, ctx) = i.agent("j1");
        let conv = ConvId::direct(&address("j1"), &address("yuki"));
        let tl = Timeline::open(&i.home, &conv).unwrap();
        crate::latefiles::resumed(
            &ctx,
            at.msg_id,
            &tl,
            &conv,
            crate::latefiles::Resume::Arrived,
        )
        .await;
        let ii = &i;
        crate::hermetic::until(
            "the ⏳ coming down, with the file still away",
            std::time::Duration::from_millis(100),
            || async move {
                ii.deliver_all_but_files().await;
                let shown = on_yukis_message(ii, chat).await;
                if shown.contains(crate::latefiles::WAITING) {
                    Err(shown)
                } else {
                    Ok(())
                }
            },
        )
        .await;
    }

    /// Ten minutes and no file: the turn runs anyway, told the file has not
    /// arrived, and the record says the wait ended.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_that_never_lands_lets_the_turn_run_after_ten_minutes() {
        use vilago_core::{ConvId, EventKind, Timeline};
        let (i, _, _, _, answers) = words_before_the_file("late-never").await;
        let st = Arc::new(i.st.clone());
        let (queues, lanes) = queues_and_lanes();
        let now = vilago_core::now();
        assert!(
            crate::latefiles::on_tick(&i.home, &i.accounts, &st, &queues, &lanes, now + 60)
                .await
                .is_empty(),
            "a minute on, it still waits"
        );
        assert!(what_j1_was_told(&answers).is_empty());
        let drains = crate::latefiles::on_tick(
            &i.home,
            &i.accounts,
            &st,
            &queues,
            &lanes,
            now + crate::latefiles::WAIT_FOR_A_LATE_FILE + 1,
        )
        .await;
        assert_eq!(drains.len(), 1);
        for d in drains {
            d.await.unwrap();
        }
        let told = what_j1_was_told(&answers);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(
            told[0].contains("report.pdf") && told[0].contains("not downloaded yet"),
            "{}",
            told[0]
        );
        assert!(copies(&i).is_empty());
        assert!(crate::latefiles::late_files(&i.home)
            .load()
            .messages
            .is_empty());
        let conv = ConvId::direct(&address("j1"), &address("yuki"));
        let ended = Timeline::open(&i.home, &conv)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .any(|e| {
                matches!(&e.kind,
                EventKind::Decision { what, .. } if what.starts_with("stopped waiting for a file"))
            });
        assert!(ended, "the record says the wait ended");
    }

    /// A file that landed while nothing was listening -- a restart -- is found
    /// on the next tick, inside the ten minutes, and answered with the file.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_that_landed_unheard_is_found_on_the_tick() {
        let (i, _, _, big, answers) = words_before_the_file("late-unheard").await;
        i.deliver().await;
        let st = Arc::new(i.st.clone());
        let (queues, lanes) = queues_and_lanes();
        let drains = crate::latefiles::on_tick(
            &i.home,
            &i.accounts,
            &st,
            &queues,
            &lanes,
            vilago_core::now(),
        )
        .await;
        assert_eq!(drains.len(), 1, "landed, so answered now");
        for d in drains {
            d.await.unwrap();
        }
        let told = what_j1_was_told(&answers);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("inbox/chat/"), "{}", told[0]);
        let c = copies(&i);
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(c[0].1, big);
    }

    /// **A voice note over dc-core's split** (B21 on #1538): Yuki records 41 s
    /// for j1, and only its pre-message is delivered -- the words-less
    /// message sent ahead with the recording's length and no file. Returns
    /// the install, Yuki's chat, j1's copy, its Message-ID, and the runtime
    /// that records turns.
    async fn voice_before_its_file(tag: &str) -> (Install, ChatId, Arrived, String, Arc<Says>) {
        let mut i = Install::new(tag, &[("yuki", &["j1"])]).await;
        let answers = Arc::new(Says::new("heard"));
        let a = answers.clone();
        i.answer_with(move |_, phase| match phase {
            Phase::Answer => a.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>,
            _ => Arc::new(Says::new("")),
        });
        let chat = i.one_to_one("yuki", "j1").await;
        let yuki = i.person("yuki");
        let src = i.home.join("outgoing-note.ogg");
        let big: Vec<u8> = (0..200_000u32).map(|n| (n % 251) as u8).collect();
        std::fs::write(&src, &big).unwrap();
        let mut m = Message::new(Viewtype::Voice);
        m.set_file_and_deduplicate(yuki, &src, Some("note.ogg"))
            .unwrap();
        m.set_duration(41_000);
        chat::send_msg(yuki, chat, &mut m).await.unwrap();
        let arrived = i.deliver_all_but_files().await;
        let at = arrived
            .iter()
            .find(|a| a.account.is_some())
            .expect("j1 got its words")
            .clone();
        let (_, j1) = i.agent("j1");
        let rfc724 = Message::load_from_db(&j1, at.msg_id)
            .await
            .unwrap()
            .rfc724_mid()
            .to_string();
        (i, chat, at, rfc724, answers)
    }

    /// What whisper hears in the note `rfc724`, kept as `words_of` keeps it:
    /// this install has no model.
    fn will_be_heard(rfc724: &str, words: &str) {
        crate::media::SAID
            .get_or_init(Default::default)
            .lock()
            .unwrap()
            .insert(
                rfc724.into(),
                Arc::new(tokio::sync::OnceCell::new_with(Some(Some(
                    words.to_string(),
                )))),
            );
    }

    /// **A voice note that lands late is heard for its turn** (B21 on
    /// #1538). Its message was recorded from its pre-message, and its turn
    /// waited for the file; the words heard when it landed are what the turn
    /// answers, and they are said back to Yuki.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_voice_note_that_lands_late_is_transcribed_for_its_turn() {
        let (i, chat, at, rfc724, answers) = voice_before_its_file("late-voice").await;
        i.walk(std::slice::from_ref(&at)).await;
        assert!(
            what_j1_was_told(&answers).is_empty(),
            "no turn without the file"
        );
        assert_eq!(
            crate::latefiles::late_files(&i.home).load().messages.len(),
            1
        );
        will_be_heard(&rfc724, "see you at noon");
        i.deliver().await;
        let (_, ctx) = i.agent("j1");
        let st = Arc::new(i.st.clone());
        let (queues, lanes) = queues_and_lanes();
        let drain = crate::latefiles::file_landed(
            &i.home,
            &i.accounts,
            &st,
            &queues,
            &lanes,
            &ctx,
            at.msg_id,
        )
        .await
        .expect("the waiting turn is queued");
        drain.await.unwrap();

        let told = what_j1_was_told(&answers);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("see you at noon"), "{}", told[0]);
        let ii = &i;
        crate::hermetic::until(
            "the words said back to Yuki",
            std::time::Duration::from_millis(100),
            || async move {
                ii.deliver().await;
                let texts = ii.texts("yuki", chat).await;
                if texts.iter().any(|t| t.contains("see you at noon")) {
                    Ok(())
                } else {
                    Err(format!("{texts:?}"))
                }
            },
        )
        .await;
    }

    /// **A voice note whose file lands while it is waited for is heard on its
    /// first walk** (B21 on #1538): `words_of` waits for it off the room
    /// lane, as the walk would with the lane held.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_voice_note_whose_file_lands_while_waited_for_is_heard_at_once() {
        let (i, _, at, rfc724, _) = voice_before_its_file("late-voice-wait").await;
        will_be_heard(&rfc724, "see you at noon");
        let (_, j1) = i.agent("j1");
        let (home, st, msg_id) = (i.home.clone(), i.st.clone(), at.msg_id);
        let heard =
            tokio::spawn(async move { crate::media::words_of(&home, &j1, &st, msg_id).await });
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        i.deliver().await;
        assert_eq!(heard.await.unwrap().as_deref(), Some("see you at noon"));
    }

    /// **A voice note whose file landed after that wait waits for its words**
    /// (B21 on #1538): it landed before its walk, and nothing had tried to
    /// hear it. Its turn waits rather than being told it couldn't be
    /// transcribed, and the tick hears it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_voice_note_that_landed_after_its_wait_waits_for_its_words() {
        let (i, _, at, rfc724, answers) = voice_before_its_file("late-voice-after").await;
        let (_, j1) = i.agent("j1");
        assert_eq!(
            crate::media::words_of(&i.home, &j1, &i.st, at.msg_id).await,
            None,
            "its file isn't here"
        );
        i.deliver().await;
        i.on_message_alone(&at).await;
        assert!(
            what_j1_was_told(&answers).is_empty(),
            "{:?}",
            what_j1_was_told(&answers)
        );
        assert_eq!(
            crate::latefiles::late_files(&i.home).load().messages.len(),
            1,
            "it waits for its words"
        );
        will_be_heard(&rfc724, "see you at noon");
        let st = Arc::new(i.st.clone());
        let (queues, lanes) = queues_and_lanes();
        let drains = crate::latefiles::on_tick(
            &i.home,
            &i.accounts,
            &st,
            &queues,
            &lanes,
            vilago_core::now(),
        )
        .await;
        assert_eq!(drains.len(), 1, "landed, so heard now");
        for d in drains {
            d.await.unwrap();
        }
        let told = what_j1_was_told(&answers);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(
            told[0].contains("see you at noon") && !told[0].contains("could not be transcribed"),
            "{}",
            told[0]
        );
    }
}

/// **A message's walk fits in half the stack production gives it** (#882's
/// red main). A person's message in a one-to-one, through the walk and the
/// agent's turn, polled on a thread of [`WALK_STACK_BUDGET`] -- a debug build,
/// whose frames are larger than the release build production runs. An overflow
/// aborts the test binary naming this test, which is the point: the poll chain
/// grows with features, and this says so before production's workers do.
#[cfg(test)]
mod the_walks_stack {
    use super::*;

    /// Half of [`crate::WORKER_STACK`]. MEASURED 2026-10-06: the debug walk
    /// needed over 2 MiB once #882 grew `on_message`.
    const WALK_STACK_BUDGET: usize = crate::WORKER_STACK / 2;

    #[test]
    fn a_message_walk_fits_in_half_a_workers_stack() {
        let done = std::thread::Builder::new()
            .name("a_message_walk_fits_in_half_a_workers_stack".into())
            .stack_size(WALK_STACK_BUDGET)
            .spawn(|| {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .thread_stack_size(crate::WORKER_STACK)
                    .build()
                    .unwrap();
                rt.block_on(async {
                    let mut i = Install::new("walk-stack", &[("yuki", &["wb1"])]).await;
                    i.answer_with(|_, phase| match phase {
                        Phase::Answer => Arc::new(Says::new("noted"))
                            as Arc<dyn vilago_core::Runtime + Send + Sync>,
                        _ => Arc::new(Says::new("")),
                    });
                    let dm = i.one_to_one("yuki", "wb1").await;
                    i.says("yuki", dm, "what is on today?").await;
                    let arrived = i.deliver().await;
                    i.walk(&arrived).await;
                    i.deliver().await;
                    i.texts("yuki", dm).await
                })
            })
            .unwrap()
            .join()
            .expect("the walk ran");
        assert!(
            done.iter().any(|t| t == "noted"),
            "the turn answered: {done:?}"
        );
    }
}

/// **`run` is given the person's mail and calendar only in a turn they
/// asked for** (#914), **and their crate registry too** (#1919): the tool
/// context a turn's `run` and file tools get, as `tool_wiring` builds it for
/// the turn's own requester.
#[cfg(test)]
mod the_persons_data_in_a_turn {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn run_has_their_calendar_only_when_they_asked() {
        let i = Install::new("cal-fence", &[("yuki", &["j1"])]).await;
        let conv = vilago_core::ConvId::direct(&address("j1"), &address("yuki"));
        let cal = crate::config::Config::capabilities_calendar_dir(&i.home, "yuki");
        let mail = crate::config::Config::capabilities_mail_dir(&i.home, "yuki");
        let cargo = crate::config::Config::cargo_home(&i.home, "yuki");
        let theirs = i.tool_ctx("j1", vilago_tools::Requester::Owner, &conv, None);
        assert!(theirs.person_dirs.contains(&cal) && theirs.person_dirs.contains(&mail));
        assert!(theirs.person_dirs.contains(&cargo));
        for who in [
            vilago_tools::Requester::Other {
                address: "mia@example.org".into(),
                party: None,
            },
            vilago_tools::Requester::System,
        ] {
            let other = i.tool_ctx("j1", who.clone(), &conv, None);
            assert!(
                other.person_dirs.is_empty(),
                "{who:?}: {:?}",
                other.person_dirs
            );
        }
    }
}

/// **A row its person asked for, ended in their own one-to-one, is said
/// there** (#925): its close note reaches Yuki's chat as a message, once;
/// nothing for a cancelled row, one Yuki closed himself, or one in a group.
///
/// **Waited for** (#1495, deploy's re-review F3): a result under its row's
/// line is sent [`crate::work::AFTER_ITS_LINE`] after the pass, so a chat
/// read straight after it holds nothing yet -- and a check that something
/// was NOT said passes whether or not it would have been.
#[cfg(test)]
mod how_a_row_ended_is_said {
    use super::*;
    use vilago_core::{ConvId, ForWhom, Party, TaskAct, Tasks};

    /// **Yuki's one-to-one once a text in it holds `marker`**, and then once
    /// whatever the same pass sends with it has arrived too ([`settled`]).
    async fn once_said(i: &Install, dm: ChatId, marker: &str) -> Vec<String> {
        crate::hermetic::until(
            &format!("Yuki's one-to-one holding {marker:?}"),
            std::time::Duration::from_millis(20),
            || async move {
                i.deliver().await;
                let all = i.texts("yuki", dm).await;
                if all.iter().any(|m| m.contains(marker)) {
                    Ok(())
                } else {
                    Err(all.join("\n"))
                }
            },
        )
        .await;
        settled(i, dm).await
    }

    /// **What Yuki's one-to-one holds once anything a pass sends after it
    /// would have arrived**: well past [`crate::work::AFTER_ITS_LINE`], so a
    /// check for what was not said means something.
    async fn settled(i: &Install, dm: ChatId) -> Vec<String> {
        tokio::time::sleep(crate::work::AFTER_ITS_LINE * 15).await;
        i.deliver().await;
        i.texts("yuki", dm).await
    }

    fn j1() -> Party {
        Party::Agent {
            instance: vilago_core::InstanceKey::new("yuki", "j1"),
        }
    }

    /// A row for Yuki in `conv`, ended at once by `by` with `act`.
    fn ended(i: &Install, conv: &ConvId, by: Party, act: TaskAct) {
        let tasks = Tasks::open(&i.home).unwrap();
        let made = tasks
            .create_checked(
                vilago_core::NewRow {
                    conv: conv.clone(),
                    by: Some(j1()),
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer::new("the link").unwrap(),
                    to: j1(),
                    title: Some("send the link".into()),
                    for_whom: Some(ForWhom::Person {
                        human: vilago_core::HumanId("yuki".into()),
                        unattended: false,
                        call_when_done: false,
                    }),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        tasks
            .apply_as_harness(&made.id, conv, Some(by), None, act, |now| {
                !now.state.is_terminal()
            })
            .unwrap();
    }

    fn closed(note: &str) -> TaskAct {
        TaskAct::Closed {
            note: Some(note.into()),
            files: Vec::new(),
            decided: false,
            links: Vec::new(),
        }
    }

    /// A row Yuki asked j1 to ring him for, ended at once by j1 with `act`.
    fn ended_ringing(i: &Install, conv: &ConvId, act: TaskAct, what: &str) {
        let tasks = Tasks::open(&i.home).unwrap();
        let made = tasks
            .create_checked(
                vilago_core::NewRow {
                    conv: conv.clone(),
                    by: Some(j1()),
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer::new(what).unwrap(),
                    to: j1(),
                    title: Some(what.into()),
                    for_whom: Some(ForWhom::Person {
                        human: vilago_core::HumanId("yuki".into()),
                        unattended: false,
                        call_when_done: true,
                    }),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        tasks
            .apply_as_harness(&made.id, conv, Some(j1()), None, act, |now| {
                !now.state.is_terminal()
            })
            .unwrap();
    }

    /// Yuki's clock reads `hour` now: a fixed `Etc/GMT` offset.
    fn yuki_at(i: &Install, hour: u64) {
        let utc = (vilago_core::now() / 3600) % 24;
        let ahead = ((hour + 24 - utc) % 24) as i64;
        let ahead = if ahead > 12 { ahead - 24 } else { ahead };
        let zone = match ahead {
            0 => "Etc/GMT".to_string(),
            a if a > 0 => format!("Etc/GMT-{a}"),
            a => format!("Etc/GMT+{}", -a),
        };
        vilago_core::Zones::open(&i.home)
            .set(
                &vilago_core::HumanId("yuki".into()),
                &zone,
                vilago_core::now(),
            )
            .unwrap();
    }

    /// **A row Yuki asked to be rung for rings him when it ends** (#935 piece
    /// 3), beside its line; in his quiet hours it rings nobody, and nothing is
    /// said beyond the line, which is there.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_row_he_asked_to_be_rung_for_rings_beside_its_line() {
        let i = Install::new("rung-when-done", &[("yuki", &["j1"])]).await;
        let dm = i.one_to_one("yuki", "j1").await;
        i.says("yuki", dm, "hello").await;
        let first = i.deliver().await;
        i.walk(&first).await;
        std::fs::write(i.home.join("realtime.key"), "k").unwrap();
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n\
             [realtime]\nbase_url = \"http://127.0.0.1:9/v1\"\n\
             api_key_file = \"realtime.key\"\n",
        )
        .unwrap();
        let one = ConvId::direct(&address("j1"), &address("yuki"));
        let calls = || {
            vilago_core::callrequests::CallRequests::open(&i.home)
                .unwrap()
                .calls()
                .unwrap()
        };

        yuki_at(&i, 12);
        ended_ringing(&i, &one, closed("RINGMARKER all green"), "the green build");
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        let texts = once_said(&i, dm, "RINGMARKER").await;
        let placed = calls();
        assert_eq!(placed.len(), 1, "rung");
        assert_eq!(placed[0].request.asked.about, "the green build: it's done");
        // **Bare, under its line** (#1495): the only line in the chat.
        assert!(
            texts.iter().any(|m| m == "RINGMARKER all green"),
            "and its summary: {texts:?}"
        );
        let in_dm = texts.join("\n");
        assert!(!in_dm.contains("(#"), "no number for people: {in_dm}");

        yuki_at(&i, 23);
        ended_ringing(&i, &one, closed("QUIETMARKER"), "the late build");
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        let texts = once_said(&i, dm, "QUIETMARKER").await;
        assert_eq!(calls().len(), 1, "not rung in his quiet hours");
        assert!(texts.iter().any(|m| m == "QUIETMARKER"), "{texts:?}");
        let in_dm = texts.join("\n");
        assert!(
            !in_dm.contains("didn't ring you"),
            "nothing beyond the line: {in_dm}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_row_done_in_yukis_one_to_one_is_said_there_once() {
        let i = Install::new("told-result", &[("yuki", &["j1"])]).await;
        let dm = i.one_to_one("yuki", "j1").await;
        let group = i.group("yuki", "crew", &["j1"]).await;
        i.says("yuki", dm, "hello").await;
        i.says("yuki", group, "hello").await;
        let first = i.deliver().await;
        i.walk(&first).await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let one = ConvId::direct(&address("j1"), &address("yuki"));
        ended(&i, &one, j1(), closed("LINKMARKER https://example.org/x"));
        ended(
            &i,
            &one,
            j1(),
            TaskAct::cancelled(Some("CANCELMARKER".into())),
        );
        ended(
            &i,
            &one,
            Party::Human {
                human: vilago_core::HumanId("yuki".into()),
            },
            closed("SELFMARKER"),
        );
        ended(&i, &ConvId(grpid), j1(), closed("GROUPMARKER"));
        for _ in 0..2 {
            crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
                .await
                .unwrap();
        }
        let texts = once_said(&i, dm, "LINKMARKER").await;
        // Bare or by its title (#1495): which depends on whose line went
        // last, and either is the note said.
        assert_eq!(
            texts
                .iter()
                .filter(|m| m.contains("LINKMARKER https://example.org/x"))
                .count(),
            1,
            "the note is said once in Yuki's one-to-one: {texts:?}"
        );
        let in_dm = texts.join("\n");
        for quiet in ["CANCELMARKER", "SELFMARKER", "GROUPMARKER"] {
            assert!(!in_dm.contains(quiet), "{quiet} was said: {in_dm}");
        }
        let in_group = i.texts("yuki", group).await.join("\n");
        assert!(
            !in_group.contains("GROUPMARKER"),
            "said in the group: {in_group}"
        );
    }

    /// **Review I2: an answer is not a result.** j1 records the answer Yuki
    /// gave it in their one-to-one; he said it, so it is not said back to
    /// him as something j1 finished.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_answer_its_agent_records_is_not_said_back_as_finished() {
        let i = Install::new("told-answer", &[("yuki", &["j1"])]).await;
        let dm = i.one_to_one("yuki", "j1").await;
        i.says("yuki", dm, "hello").await;
        let first = i.deliver().await;
        i.walk(&first).await;
        let one = ConvId::direct(&address("j1"), &address("yuki"));
        let tasks = Tasks::open(&i.home).unwrap();
        let made = tasks
            .create_checked(
                vilago_core::NewRow {
                    conv: one.clone(),
                    by: Some(j1()),
                    verb: vilago_core::Verb::Decide,
                    pointer: vilago_core::Pointer::new("trip").unwrap(),
                    to: Party::Human {
                        human: vilago_core::HumanId("yuki".into()),
                    },
                    title: Some("which day".into()),
                    for_whom: Some(ForWhom::Person {
                        human: vilago_core::HumanId("yuki".into()),
                        unattended: false,
                        call_when_done: false,
                    }),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        tasks
            .apply_as_harness(
                &made.id,
                &one,
                Some(j1()),
                Some(vilago_core::Action::Decide),
                TaskAct::Closed {
                    note: Some("ANSWERMARKER Friday".into()),
                    files: Vec::new(),
                    decided: true,
                    links: Vec::new(),
                },
                |now| !now.state.is_terminal(),
            )
            .unwrap();
        // **And one that is said, in the same pass**, so that its arriving
        // shows the pass has said what it was going to.
        ended(&i, &one, j1(), closed("CONTROLMARKER"));
        crate::work::deliver_wakes(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        let in_dm = once_said(&i, dm, "CONTROLMARKER").await.join("\n");
        assert!(
            !in_dm.contains("ANSWERMARKER"),
            "said back as a result: {in_dm}"
        );
    }
}

/// **An agent rings its own person** (#935): placed in their one-to-one and
/// counted; and whatever stops the call -- declined, not placeable, asked too
/// long ago -- what it was for still reaches them there as a message.
#[cfg(test)]
mod an_agent_rings_its_person {
    use super::*;
    use vilago_core::callrequests::{Asked, CallRequests};
    use vilago_core::{AgentId, ConvId, EventKind, HumanId, Timeline, TurnId};

    fn asked() -> Asked {
        Asked {
            about: "the green build".into(),
            brief: "BRIEFMARKER main is green and the deploy is queued.".into(),
            in_person: true,
            written: false,
            row: None,
        }
    }

    /// Yuki's one-to-one with j1, said into once so both sides have it.
    async fn yuki_and_j1(name: &str, realtime: bool) -> (Install, ChatId, ConvId) {
        let i = Install::new(name, &[("yuki", &["j1"])]).await;
        let dm = i.one_to_one("yuki", "j1").await;
        i.says("yuki", dm, "hello").await;
        let first = i.deliver().await;
        i.walk(&first).await;
        // After the walk, so the hello reaches no model: a voice vendor that
        // is never dialled, since a call that is declined never reaches it.
        if realtime {
            std::fs::write(i.home.join("realtime.key"), "k").unwrap();
            std::fs::write(
                i.home.join("config.toml"),
                "[providers.local]\nkind = \"openai-compatible\"\n\
                 base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n\
                 [realtime]\nbase_url = \"http://127.0.0.1:9/v1\"\n\
                 api_key_file = \"realtime.key\"\n",
            )
            .unwrap();
        }
        (i, dm, ConvId::direct(&address("j1"), &address("yuki")))
    }

    /// Deliver until Yuki's one-to-one holds `marker`, for the task that sends
    /// it after the call; what it holds then. Fails saying so if it never
    /// does (#987), rather than handing back what it held when a count of
    /// passes ran out.
    async fn until_yuki_reads(i: &Install, dm: ChatId, marker: &str) -> String {
        crate::hermetic::until(
            &format!("Yuki's one-to-one holding {marker:?}"),
            std::time::Duration::from_millis(200),
            || async move {
                i.deliver().await;
                let all = i.texts("yuki", dm).await.join("\n");
                if all.contains(marker) {
                    Ok(all)
                } else {
                    Err(all)
                }
            },
        )
        .await
    }

    /// **Asking to be rung raises no row, and the rows step is told why**
    /// (#1118): the reply asked for the call, and the step after it reads
    /// that off `calls.jsonl`, as it reads a file sent off the outbox (#1056).
    #[tokio::test(flavor = "multi_thread")]
    async fn the_rows_step_is_told_the_reply_asked_for_a_call() {
        type Rt = Arc<dyn vilago_core::Runtime + Send + Sync>;
        // Each turn's phase and the runtime that answered it.
        type Seen = Arc<std::sync::Mutex<Vec<(Phase, Arc<Says>)>>>;
        let (mut i, dm, _) = yuki_and_j1("rung-no-row", false).await;
        let seen: Seen = Arc::default();
        {
            let seen = seen.clone();
            i.answer_with(move |_, phase| -> Rt {
                let rt = Arc::new(match phase {
                    Phase::Answer => Says::new("Calling you now.").calling(
                        "call_person",
                        serde_json::json!({"about": "the green build", "brief": "Main is green."}),
                    ),
                    _ => Says::new(""),
                });
                seen.lock().unwrap().push((phase.clone(), rt.clone()));
                rt
            });
        }
        i.says("yuki", dm, "can you call me about the build?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let asks = |want: fn(&Phase) -> bool| -> Vec<vilago_core::runtime::FakeAsk> {
            seen.lock()
                .unwrap()
                .iter()
                .filter(|(p, _)| want(p))
                .flat_map(|(_, rt)| rt.asks())
                .collect()
        };
        let answered = asks(|p| matches!(p, Phase::Answer));
        assert!(
            answered
                .iter()
                .flat_map(|a| &a.tool_results)
                .any(|r| r.contains("right after this turn")),
            "the reply asked for the call: {:?}",
            answered.iter().map(|a| &a.tool_results).collect::<Vec<_>>()
        );
        let rows = asks(|p| matches!(p, Phase::Rows));
        assert_eq!(rows.len(), 1, "one rows step, for Yuki's message");
        assert!(
            rows[0]
                .message
                .contains("Already done in the reply: it asked to ring Yuki about the green build"),
            "{}",
            rows[0].message
        );
        assert!(
            rows[0].message.contains("Raise nothing for the call."),
            "{}",
            rows[0].message
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_declined_call_sends_what_it_was_for() {
        let (i, dm, conv) = yuki_and_j1("placed-declined", true).await;
        let store = CallRequests::open(&i.home).unwrap();
        store
            .request(
                &HumanId("yuki".into()),
                &AgentId("j1".into()),
                &conv,
                &TurnId("m:call@x".into()),
                asked(),
            )
            .unwrap();
        crate::calls::place_calls(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        let calls = store.calls().unwrap();
        assert_eq!(calls.len(), 1, "placed, and counted (ADR 0007 §6)");

        // The call reaches Yuki's phone, in his one-to-one with j1.
        i.deliver().await;
        let yuki = i.person("yuki");
        let mut his = None;
        for item in deltachat::chat::get_chat_msgs(yuki, dm).await.unwrap() {
            if let deltachat::chat::ChatItem::Message { msg_id } = item {
                let m = deltachat::message::Message::load_from_db(yuki, msg_id)
                    .await
                    .unwrap();
                if m.get_viewtype() == deltachat::message::Viewtype::Call {
                    his = Some(msg_id);
                }
            }
        }
        let his = his.expect("j1's call reached Yuki's one-to-one");

        // Yuki declines, and his decline reaches j1's account.
        yuki.end_call(his).await.unwrap();
        i.deliver().await;
        // What the event loop does on j1's `CallEnded`.
        assert!(
            crate::calls::placed_call_ended(
                &i.home,
                calls[0].account,
                deltachat::message::MsgId::new(calls[0].msg)
            ),
            "the placed call was waiting for its answer"
        );

        let read = until_yuki_reads(&i, dm, "BRIEFMARKER").await;
        assert!(
            read.contains("You declined my call about the green build."),
            "{read}"
        );
        assert!(read.contains("BRIEFMARKER main is green"), "{read}");
        let why: Vec<String> = Timeline::open(&i.home, &conv)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.kind {
                EventKind::Decision { what, reason } if what.contains("was not answered") => {
                    Some(reason)
                }
                _ => None,
            })
            .collect();
        assert!(
            why.iter().any(|r| r.contains("declined")),
            "the record says it was declined: {why:?}"
        );
    }

    /// **A job's call in his quiet hours rings nobody** (#935 1b): checked
    /// again as it would ring, it is held, not counted, and what it was for
    /// is sent saying why.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_jobs_call_in_quiet_hours_is_sent_instead() {
        let (i, dm, conv) = yuki_and_j1("placed-quiet", true).await;
        // A fixed offset where it is 23:00 now: `Etc/GMT-3` is 3 hours ahead.
        let utc = (vilago_core::now() / 3600) % 24;
        let ahead = ((23 + 24 - utc) % 24) as i64;
        let ahead = if ahead > 12 { ahead - 24 } else { ahead };
        let zone = match ahead {
            0 => "Etc/GMT".to_string(),
            a if a > 0 => format!("Etc/GMT-{a}"),
            a => format!("Etc/GMT+{}", -a),
        };
        vilago_core::Zones::open(&i.home)
            .set(&HumanId("yuki".into()), &zone, vilago_core::now())
            .unwrap();
        let store = CallRequests::open(&i.home).unwrap();
        store
            .request(
                &HumanId("yuki".into()),
                &AgentId("j1".into()),
                &conv,
                &TurnId::scheduled(&vilago_core::ScheduleId("s1".into()), vilago_core::now()),
                Asked {
                    in_person: false,
                    ..asked()
                },
            )
            .unwrap();
        crate::calls::place_calls(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        assert!(
            store.calls().unwrap().is_empty(),
            "nothing rang, nothing counted"
        );
        let read = until_yuki_reads(&i, dm, "BRIEFMARKER").await;
        assert!(read.contains("inside your quiet hours"), "{read}");
    }

    /// **A call Yuki rings that cannot connect says why** (Yuki, 2026-10-09: "it
    /// should send me a message"): the voice service here is unreachable, so
    /// j1 ends the call and tells him so in their one-to-one.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_he_rings_that_cannot_connect_says_why() {
        let (i, dm, _) = yuki_and_j1("incoming-why", true).await;
        i.person("yuki")
            .place_outgoing_call(dm, "v=0".into(), false)
            .await
            .expect("Yuki's call");
        let arrived = i.deliver().await;
        let a = arrived
            .iter()
            .find(|a| a.account.is_some())
            .expect("it reached j1");
        let ctx = i.accounts[&a.account.unwrap()].clone();
        let chat = deltachat::message::Message::load_from_db(&ctx, a.msg_id)
            .await
            .unwrap()
            .get_chat_id();
        let (inst, _) = i.agent("j1");
        crate::calls::take_or_decline_call(
            &i.home,
            &i.st,
            &inst,
            &i.accounts,
            &ctx,
            a.msg_id,
            chat,
            "v=0",
            false,
            &Default::default(),
        )
        .await
        .expect("handled");
        let read = until_yuki_reads(&i, dm, "couldn't take your call").await;
        assert!(
            read.contains("I couldn't take your call: it failed on my side"),
            "{read}"
        );
    }

    /// **A call j1 places that is picked up and cannot connect says why**,
    /// with what it was for (Yuki, 2026-10-09).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_picked_up_that_cannot_connect_says_why() {
        let (i, dm, conv) = yuki_and_j1("placed-why", true).await;
        let store = CallRequests::open(&i.home).unwrap();
        store
            .request(
                &HumanId("yuki".into()),
                &AgentId("j1".into()),
                &conv,
                &TurnId("m:call@x".into()),
                asked(),
            )
            .unwrap();
        crate::calls::place_calls(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        let calls = store.calls().unwrap();
        assert_eq!(calls.len(), 1);
        i.deliver().await;
        // What the event loop does on `OutgoingCallAccepted`, with an answer
        // that cannot connect.
        assert!(crate::calls::placed_call_answered(
            &i.home,
            calls[0].account,
            deltachat::message::MsgId::new(calls[0].msg),
            "not an answer".into(),
        ));
        let read = until_yuki_reads(&i, dm, "couldn't connect it").await;
        assert!(
            read.contains(
                "You picked up my call about the green build, and I couldn't connect it:"
            ),
            "{read}"
        );
        assert!(read.contains("BRIEFMARKER"), "and what it was for: {read}");
    }

    /// **No voice vendor, and a call asked for long ago**: neither rings,
    /// neither is counted, and each one's brief is sent with why.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_that_cannot_ring_sends_what_it_was_for() {
        let (i, dm, conv) = yuki_and_j1("placed-refused", false).await;
        let store = CallRequests::open(&i.home).unwrap();
        store
            .request(
                &HumanId("yuki".into()),
                &AgentId("j1".into()),
                &conv,
                &TurnId("m:call@x".into()),
                asked(),
            )
            .unwrap();
        crate::calls::place_calls(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        assert!(store.calls().unwrap().is_empty(), "nothing was placed");
        let read = until_yuki_reads(&i, dm, "BRIEFMARKER").await;
        assert!(
            read.contains("I couldn't ring you about the green build:"),
            "{read}"
        );

        // Asked an hour ago -- before the harness stopped, say.
        let old = serde_json::json!({
            "event": "requested", "seq": 90, "at": vilago_core::now() - 3600,
            "human": "yuki", "asked_by": "j1", "conv": conv.0, "turn": "m:old@x",
            "about": "the old thing", "brief": "OLDMARKER it happened",
        });
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(i.home.join("calls.jsonl"))
            .unwrap();
        use std::io::Write as _;
        writeln!(f, "{old}").unwrap();
        crate::calls::place_calls(&i.home, &i.accounts, &i.st)
            .await
            .unwrap();
        assert!(store.calls().unwrap().is_empty(), "not rung an hour late");
        let read = until_yuki_reads(&i, dm, "OLDMARKER").await;
        assert!(read.contains("too late for a call"), "{read}");
    }
}

/// **A provider at its limit is held** (#957 PR 2): not asked again until
/// the reset, the one-to-one told once, and one round at the reset from the
/// latest message.
#[cfg(test)]
mod a_held_provider {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    type Rt = Arc<dyn vilago_core::Runtime + Send + Sync>;

    /// Fails its first `fails` asks with `err()`, then says `text`; keeps
    /// what each ask was given.
    struct Limited {
        fails: usize,
        err: Box<dyn Fn() -> anyhow::Error + Send + Sync>,
        text: String,
        n: AtomicUsize,
        asked: Mutex<Vec<String>>,
    }

    impl Limited {
        fn new(
            fails: usize,
            text: &str,
            err: impl Fn() -> anyhow::Error + Send + Sync + 'static,
        ) -> Arc<Self> {
            Arc::new(Limited {
                fails,
                err: Box::new(err),
                text: text.into(),
                n: AtomicUsize::new(0),
                asked: Mutex::new(Vec::new()),
            })
        }
        fn asks(&self) -> Vec<String> {
            self.asked.lock().unwrap().clone()
        }
    }

    impl vilago_core::Runtime for Limited {
        fn name(&self) -> &str {
            "limited"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            self.asked.lock().unwrap().push(ask.message.to_string());
            if self.n.fetch_add(1, Ordering::SeqCst) < self.fails {
                return Err((self.err)());
            }
            Ok(vilago_core::Answer {
                text: self.text.clone(),
                added: vec![],
                handle: None,
                usage: None,
                tool_calls: 0,
            })
        }
    }

    pub(super) const UNTIL_IN: u64 = 3600;

    pub(super) fn usage_limit(until: u64) -> anyhow::Error {
        anyhow::Error::new(vilago_core::Refused {
            service: vilago_core::Service::Claude,
            kind: vilago_core::Kind::UsageLimit,
            until: Some(until),
            raw: "You've hit your limit".into(),
        })
    }

    /// The install's one provider, so `provider_for` resolves an entry: the
    /// scripted runtime still answers, but the hold is checked and kept.
    pub(super) fn one_provider(i: &Install) {
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
    }

    pub(super) fn local() -> crate::holds::Entry {
        crate::holds::Entry {
            paid_by: None,
            name: "local".into(),
        }
    }

    pub(super) fn queues_and_lanes() -> (crate::serve::Queues, crate::cli::Lanes) {
        (Default::default(), crate::cli::Lanes::new())
    }

    /// The first message is refused at the limit and starts the hold; the
    /// one-to-one hears so once, with the reset in Yuki's clock; the second
    /// message asks nothing and says nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_held_one_to_one_says_so_once_and_asks_nothing() {
        let mut i = Install::new("held-1to1", &[("yuki", &["h1"])]).await;
        one_provider(&i);
        let until = vilago_core::now() + UNTIL_IN;
        let rt = Limited::new(1, "back now", move || usage_limit(until));
        let r = rt.clone();
        i.answer_with(move |_, phase| -> Rt {
            match phase {
                Phase::Answer => r.clone(),
                _ => Arc::new(Says::new("")),
            }
        });
        let chat = i.one_to_one("yuki", "h1").await;
        for text in ["are you there?", "hello?"] {
            i.says("yuki", chat, text).await;
            let arrived = i.deliver().await;
            i.walk(&arrived).await;
            i.deliver().await;
        }
        let when = crate::refusals::clock(&i.home, &vilago_core::HumanId("yuki".into()))(until);
        assert_eq!(
            i.texts("yuki", chat).await,
            vec![
                "are you there?".to_string(),
                format!("[h1] I've hit Claude's usage limit until {when}. I'll answer then."),
                "hello?".to_string(),
            ]
        );
        assert_eq!(rt.asks().len(), 1, "the held provider was asked again");
        let h = crate::holds::Refusals::load(&i.home)
            .hold(crate::health::Whose::Install, "local", vilago_core::now())
            .cloned()
            .expect("held");
        assert_eq!(h.waiting.len(), 1, "one chat waits");
    }

    /// **A rate limit holds in silence**, and the first 429 after it is
    /// said (PR 1's line) and does not hold again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_rate_limit_holds_in_silence_and_does_not_loop() {
        let mut i = Install::new("held-rate", &[("yuki", &["h2"])]).await;
        one_provider(&i);
        let rate = || {
            anyhow::Error::new(vilago_core::Refused {
                service: vilago_core::Service::OpenRouter,
                kind: vilago_core::Kind::RateLimited,
                until: None,
                raw: "429".into(),
            })
        };
        let rt = Limited::new(9, "", rate);
        let r = rt.clone();
        i.answer_with(move |_, phase| -> Rt {
            match phase {
                Phase::Answer => r.clone(),
                _ => Arc::new(Says::new("")),
            }
        });
        let chat = i.one_to_one("yuki", "h2").await;
        i.says("yuki", chat, "one").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        assert_eq!(
            i.texts("yuki", chat).await,
            vec!["one".to_string()],
            "a rate hold says nothing"
        );
        // The minute passes; the hold is taken as the tick would.
        let due = crate::holds::take_due(&i.home, vilago_core::now() + 61);
        assert_eq!(due.len(), 1);
        i.says("yuki", chat, "two").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        assert_eq!(
            i.texts("yuki", chat).await.last().unwrap(),
            "[h2] OpenRouter is limiting how often I can ask it. Try again in a minute."
        );
        assert!(
            crate::holds::held_now(&i.home, &local(), vilago_core::now()).is_none(),
            "held again straight after a rate hold"
        );
    }

    /// **In a group the held agent sits out and the other answers**, saying
    /// nothing; named, it says its line once.
    #[tokio::test(flavor = "multi_thread")]
    async fn in_a_group_the_held_agent_sits_out_and_named_says_so_once() {
        let mut i = Install::new("held-group", &[("yuki", &["g1", "g2"])]).await;
        std::fs::write(
            i.home.join("config.toml"),
            "[agents]\n\"g1\" = \"limited\"\n\"g2\" = \"plain\"\n\n\
             [providers.limited]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n\n\
             [providers.plain]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let until = vilago_core::now() + UNTIL_IN;
        let limited = crate::holds::Entry {
            paid_by: None,
            name: "limited".into(),
        };
        let r = vilago_core::Refused {
            service: vilago_core::Service::Claude,
            kind: vilago_core::Kind::UsageLimit,
            until: Some(until),
            raw: "x".into(),
        };
        assert!(crate::holds::record(&i.home, &limited, Err(&r), vilago_core::now()).is_some());
        let g1 = Limited::new(0, "g1 here", || anyhow::anyhow!("unused"));
        let a = g1.clone();
        i.answer_with(move |key, phase| -> Rt {
            match (phase, key.agent.0.as_str()) {
                (_, "g1") => a.clone(),
                (Phase::Answer, _) => Arc::new(Says::new("g2 here")),
                _ => Arc::new(Says::new("")),
            }
        });
        let group = i.group("yuki", "crew", &["g1", "g2"]).await;
        let first = i.deliver().await;
        i.walk(&first).await;
        i.says("yuki", group, "who has this one?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        let said = i.texts("yuki", group).await;
        assert!(said.iter().any(|t| t == "g2 here"), "{said:?}");
        assert!(
            !said.iter().any(|t| t.starts_with("[g1]")),
            "a held agent spoke unnamed: {said:?}"
        );
        for text in ["@g1 are you there?", "@g1?"] {
            i.says("yuki", group, text).await;
            let arrived = i.deliver().await;
            i.walk(&arrived).await;
            i.deliver().await;
        }
        let said = i.texts("yuki", group).await;
        assert_eq!(
            said.iter()
                .filter(|t| t.starts_with("[g1] I've hit Claude's usage limit"))
                .count(),
            1,
            "{said:?}"
        );
        assert!(g1.asks().is_empty(), "the held agent was asked");
    }

    /// **At the reset, one round from the latest message**: the held chat is
    /// answered once, and the answer's turn is given what was said meanwhile.
    #[tokio::test(flavor = "multi_thread")]
    async fn at_the_reset_one_round_answers_what_was_said_meanwhile() {
        let mut i = Install::new("held-release", &[("yuki", &["h3"])]).await;
        one_provider(&i);
        let until = vilago_core::now() + UNTIL_IN;
        let rt = Limited::new(1, "back now", move || usage_limit(until));
        let r = rt.clone();
        i.answer_with(move |_, phase| -> Rt {
            match phase {
                Phase::Answer => r.clone(),
                _ => Arc::new(Says::new("")),
            }
        });
        let chat = i.one_to_one("yuki", "h3").await;
        for text in ["are you there?", "hello?"] {
            i.says("yuki", chat, text).await;
            let arrived = i.deliver().await;
            i.walk(&arrived).await;
            i.deliver().await;
        }
        let st = Arc::new(i.st.clone());
        let (queues, lanes) = queues_and_lanes();
        assert!(
            crate::holds::on_tick(&i.home, &i.accounts, &st, &queues, &lanes, until - 1)
                .await
                .is_empty(),
            "released before its reset"
        );
        let drains = crate::holds::on_tick(&i.home, &i.accounts, &st, &queues, &lanes, until).await;
        assert_eq!(drains.len(), 1, "one round per waiting chat");
        for d in drains {
            d.await.unwrap();
        }
        i.deliver().await;
        let asks = rt.asks();
        assert_eq!(asks.len(), 2, "{asks:?}");
        assert!(
            asks[1].contains("hello?"),
            "the round ran from the latest: {}",
            asks[1]
        );
        assert_eq!(i.texts("yuki", chat).await.last().unwrap(), "back now");
        assert!(
            crate::holds::on_tick(&i.home, &i.accounts, &st, &queues, &lanes, until + 30)
                .await
                .is_empty(),
            "released twice"
        );
    }

    /// **A ring note met by a hold is said once, then answered at the
    /// reset** (#1023, LLD §5): the hold waits on its echo, and the round at
    /// the reset is the note's, framed as the ring.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_held_ring_note_is_answered_at_the_reset() {
        let mut i = Install::new("held-ring", &[("yuki", &["h6"])]).await;
        one_provider(&i);
        let until = vilago_core::now() + UNTIL_IN;
        let rt = Limited::new(1, "back now", move || usage_limit(until));
        let r = rt.clone();
        i.answer_with(move |_, phase| -> Rt {
            match phase {
                Phase::Answer => r.clone(),
                _ => Arc::new(Says::new("")),
            }
        });
        let chat = i.one_to_one("yuki", "h6").await;
        let st = Arc::new(i.st.clone());
        let (queues, lanes) = queues_and_lanes();
        let heard = crate::pebble::note::hear(
            &i.home,
            &i.accounts,
            &st,
            &lanes,
            crate::pebble::note::Note {
                person: vilago_core::HumanId("yuki".into()),
                agent: None,
                words: "remind me to stretch".into(),
            },
        )
        .await
        .unwrap();
        heard.walk.await.unwrap();
        i.deliver().await;
        let said = i.texts("yuki", chat).await;
        assert_eq!(
            said.iter().filter(|t| t.contains("usage limit")).count(),
            1,
            "the hold said once: {said:?}"
        );
        let drains = crate::holds::on_tick(&i.home, &i.accounts, &st, &queues, &lanes, until).await;
        assert_eq!(drains.len(), 1, "the note's round at the reset");
        for d in drains {
            d.await.unwrap();
        }
        i.deliver().await;
        let asks = rt.asks();
        assert_eq!(asks.len(), 2, "{asks:?}");
        assert!(
            asks[1].contains(
                "[message from Yuki, spoken into their Pebble ring]\nremind me to stretch"
            ),
            "{}",
            asks[1]
        );
        assert_eq!(i.texts("yuki", chat).await.last().unwrap(), "back now");
    }

    /// **A held note is answered as itself even when a held job takes the
    /// lane first at the reset** (#1106's security review, I1): the job's
    /// reply was not the note's answer, so the note does not stand down;
    /// and the job, answered, is no longer the ask in front of it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_ring_note_held_with_a_job_is_answered_as_itself() {
        let mut i = Install::new("held-ring-job", &[("yuki", &["h7"])]).await;
        one_provider(&i);
        let until = vilago_core::now() + UNTIL_IN;
        let rt = Limited::new(1, "back now", move || usage_limit(until));
        let r = rt.clone();
        i.answer_with(move |_, phase| -> Rt {
            match phase {
                Phase::Answer => r.clone(),
                _ => Arc::new(Says::new("")),
            }
        });
        i.one_to_one("yuki", "h7").await;
        let st = Arc::new(i.st.clone());
        let (_, lanes) = queues_and_lanes();
        // The agent's side of the chat, for the job to fire into.
        let (inst, ctx) = i.agent("h7");
        let chat_id = crate::rooms::open_seat(&ctx, &st.registry, &inst.key())
            .await
            .unwrap();
        let conv = vilago_core::ConvId::direct(&address("h7"), &address("yuki"));
        let job = vilago_core::Schedules::open(&i.home)
            .unwrap()
            .create(
                conv.clone(),
                "*/5 * * * *".into(),
                "check my mail".into(),
                true,
                vilago_core::HumanId("yuki".into()),
                None,
                None,
                false,
                vilago_core::now(),
            )
            .unwrap();
        let fire = || async {
            let (inst, ctx, chat_id) =
                crate::schedules::schedule_fire_account(&i.accounts, &i.st.registry, &job)
                    .await
                    .unwrap();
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
            .unwrap();
        };
        // The job meets the limit and starts the hold; the note is held.
        fire().await;
        let heard = crate::pebble::note::hear(
            &i.home,
            &i.accounts,
            &st,
            &lanes,
            crate::pebble::note::Note {
                person: vilago_core::HumanId("yuki".into()),
                agent: None,
                words: "remind me to stretch".into(),
            },
        )
        .await
        .unwrap();
        heard.walk.await.unwrap();
        assert_eq!(rt.asks().len(), 1, "only the job reached the model");
        // The reset, with the job first on the lane.
        crate::holds::take_due(&i.home, until);
        fire().await;
        crate::pebble::note::resume(
            &i.home,
            &i.accounts,
            &st,
            &lanes,
            &inst,
            chat_id,
            &heard.echo,
        )
        .await
        .unwrap();
        let asks = rt.asks();
        assert_eq!(asks.len(), 3, "{asks:?}");
        assert!(asks[1].contains("[scheduled job"), "{}", asks[1]);
        assert!(
            asks[2].contains(
                "[message from Yuki, spoken into their Pebble ring]\nremind me to stretch"
            ),
            "the note was not its own walk's ask: {}",
            asks[2]
        );
    }

    /// **A job held three times runs once at the reset**, noted once in its
    /// chat; a job deleted during the hold does not run.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_held_job_is_noted_once_and_runs_once_after_the_reset() {
        let mut i = Install::new("held-job", &[("yuki", &["h4"])]).await;
        one_provider(&i);
        let until = vilago_core::now() + UNTIL_IN;
        let rt = Limited::new(0, "the briefing", || anyhow::anyhow!("unused"));
        let r = rt.clone();
        i.answer_with(move |_, _| -> Rt { r.clone() });
        let chat = i.one_to_one("yuki", "h4").await;
        // The agent's side of the chat exists once a message has crossed it,
        // as in PR 1's job test; this one is answered, before the hold.
        i.says("yuki", chat, "hi").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        let before = rt.asks().len();
        let rr = vilago_core::Refused {
            service: vilago_core::Service::Claude,
            kind: vilago_core::Kind::UsageLimit,
            until: Some(until),
            raw: "x".into(),
        };
        crate::holds::record(&i.home, &local(), Err(&rr), vilago_core::now());
        let store = vilago_core::Schedules::open(&i.home).unwrap();
        let conv = vilago_core::ConvId::direct(&address("h4"), &address("yuki"));
        let job = |prompt: &str| {
            store
                .create(
                    conv.clone(),
                    "*/5 * * * *".into(),
                    prompt.into(),
                    true,
                    vilago_core::HumanId("yuki".into()),
                    None,
                    None,
                    false,
                    vilago_core::now(),
                )
                .unwrap()
        };
        let kept = job("News briefing");
        let gone = job("Weather");
        for s in [&kept, &kept, &kept, &gone] {
            let (inst, ctx, chat_id) =
                crate::schedules::schedule_fire_account(&i.accounts, &i.st.registry, s)
                    .await
                    .unwrap();
            crate::schedules::fire_scheduled(&i.home, &i.accounts, &i.st, s, &inst, &ctx, chat_id)
                .await
                .unwrap();
        }
        i.deliver().await;
        let said = i.texts("yuki", chat).await;
        assert_eq!(
            said.iter()
                .filter(|t| t.contains("News briefing waits for Claude"))
                .count(),
            1,
            "{said:?}"
        );
        assert_eq!(rt.asks().len(), before, "a held job asked the model");
        store.delete(&gone.id, vilago_core::now()).unwrap();
        let st = Arc::new(i.st.clone());
        let (queues, lanes) = queues_and_lanes();
        crate::holds::on_tick(&i.home, &i.accounts, &st, &queues, &lanes, until).await;
        // The job runs on its own task, as a fired one does: wait for its
        // asks, then until no more come. Each run asks twice -- its answer
        // and its rows step -- so the job runs are counted by their answer
        // turns, which open "[scheduled job".
        let start = std::time::Instant::now();
        while rt.asks().len() == before && start.elapsed() < std::time::Duration::from_secs(60) {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let (mut seen, mut still) = (rt.asks().len(), 0);
        while still < 20 && start.elapsed() < std::time::Duration::from_secs(90) {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let now = rt.asks().len();
            still = if now == seen { still + 1 } else { 0 };
            seen = now;
        }
        let asks = rt.asks();
        let runs: Vec<&String> = asks[before..]
            .iter()
            .filter(|a| a.starts_with("[scheduled job"))
            .collect();
        assert_eq!(
            runs.len(),
            1,
            "run once, and the deleted one not at all: {runs:?}"
        );
        assert!(runs[0].contains("News briefing"), "{}", runs[0]);
    }

    /// A held job's chat, its agent's runtime and how many asks came before.
    async fn a_held_job_room(tag: &str, agent: &str) -> (Install, Arc<Limited>, usize, u64) {
        let mut i = Install::new(tag, &[("yuki", &[agent])]).await;
        one_provider(&i);
        let until = vilago_core::now() + UNTIL_IN;
        let rt = Limited::new(0, "the briefing", || anyhow::anyhow!("unused"));
        let r = rt.clone();
        i.answer_with(move |_, _| -> Rt { r.clone() });
        let chat = i.one_to_one("yuki", agent).await;
        i.says("yuki", chat, "hi").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        let before = rt.asks().len();
        let rr = vilago_core::Refused {
            service: vilago_core::Service::Claude,
            kind: vilago_core::Kind::UsageLimit,
            until: Some(until),
            raw: "x".into(),
        };
        crate::holds::record(&i.home, &local(), Err(&rr), vilago_core::now());
        (i, rt, before, until)
    }

    /// Wait until a job's answer turn has been asked of `rt`, or 60 s.
    async fn a_job_ran(rt: &Limited, before: usize) -> usize {
        let start = std::time::Instant::now();
        let runs = || {
            rt.asks()[before..]
                .iter()
                .filter(|a| a.starts_with("[scheduled job"))
                .count()
        };
        while runs() == 0 && start.elapsed() < std::time::Duration::from_secs(60) {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        runs()
    }

    /// **The release does not wait on a busy room** (the final review; #571):
    /// with a walk holding the job's room, the tick returns at once, and the
    /// job runs when the room is free.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_held_job_waits_for_its_room_without_stopping_the_tick() {
        let (i, rt, before, until) = a_held_job_room("held-job-busy", "h5").await;
        let conv = vilago_core::ConvId::direct(&address("h5"), &address("yuki"));
        let s = vilago_core::Schedules::open(&i.home)
            .unwrap()
            .create(
                conv,
                "*/5 * * * *".into(),
                "News briefing".into(),
                true,
                vilago_core::HumanId("yuki".into()),
                None,
                None,
                false,
                vilago_core::now(),
            )
            .unwrap();
        let (inst, ctx, chat_id) =
            crate::schedules::schedule_fire_account(&i.accounts, &i.st.registry, &s)
                .await
                .unwrap();
        crate::schedules::fire_scheduled(&i.home, &i.accounts, &i.st, &s, &inst, &ctx, chat_id)
            .await
            .unwrap();
        let st = Arc::new(i.st.clone());
        let (queues, lanes) = queues_and_lanes();
        let busy = lanes
            .lock(crate::rooms::lane_key_for("", inst.account, chat_id))
            .await;
        let ticked = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            crate::holds::on_tick(&i.home, &i.accounts, &st, &queues, &lanes, until),
        )
        .await;
        assert!(ticked.is_ok(), "the tick waited for a busy room");
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(rt.asks().len(), before, "it ran while its room was busy");
        drop(busy);
        assert_eq!(
            a_job_ran(&rt, before).await,
            1,
            "it did not run once the room was free"
        );
    }

    /// **A one-shot that fired during the hold still runs once after it**
    /// (the Review Focus; the final review): its fire consumed its slot, so
    /// it is no longer live, and the release finds it by its id.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_held_one_shot_still_runs_after_it_fired() {
        let (i, rt, before, until) = a_held_job_room("held-one-shot", "h6").await;
        let conv = vilago_core::ConvId::direct(&address("h6"), &address("yuki"));
        let store = vilago_core::Schedules::open(&i.home).unwrap();
        let now = vilago_core::now();
        let s = store
            .create(
                conv,
                "0 9 * * *".into(),
                "News briefing".into(),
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
                .unwrap();
        crate::schedules::fire_scheduled(&i.home, &i.accounts, &i.st, &s, &inst, &ctx, chat_id)
            .await
            .unwrap();
        // As `fire_due` records it: the slot is consumed.
        store.fired(&s.id, now).unwrap();
        assert!(
            !store.live(now).unwrap().iter().any(|x| x.id == s.id),
            "still live"
        );
        let st = Arc::new(i.st.clone());
        let (queues, lanes) = queues_and_lanes();
        crate::holds::on_tick(&i.home, &i.accounts, &st, &queues, &lanes, until).await;
        assert_eq!(
            a_job_ran(&rt, before).await,
            1,
            "the one-shot did not run at the reset"
        );
    }

    /// **A hold on Yuki's Claude holds Mia's agent on it** (#996), and her
    /// one-to-one hears it is Yuki's.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_hold_on_the_founders_claude_is_said_as_his_to_mia() {
        let mut i = Install::new("held-founders", &[("yuki", &["j1"]), ("mia", &["m1"])]).await;
        one_provider(&i);
        crate::providers::ChatProviders::open(&i.home)
            .add(
                &vilago_core::HumanId("yuki".into()),
                "claude-yuki",
                crate::providers::Added::claude("sonnet"),
                10,
            )
            .unwrap();
        i.st.providers.agents.insert(
            "mia/m1".into(),
            crate::state::Assignment {
                provider: "claude-yuki".into(),
                model: None,
            },
        );
        crate::state::save_state(&i.home, &i.st).unwrap();
        let until = vilago_core::now() + UNTIL_IN;
        let yukis = crate::holds::Entry {
            paid_by: Some(vilago_core::HumanId("yuki".into())),
            name: "claude-yuki".into(),
        };
        let r = vilago_core::Refused {
            service: vilago_core::Service::Claude,
            kind: vilago_core::Kind::UsageLimit,
            until: Some(until),
            raw: "x".into(),
        };
        assert!(crate::holds::record(&i.home, &yukis, Err(&r), vilago_core::now()).is_some());
        let m1 = Limited::new(0, "here", || anyhow::anyhow!("unused"));
        let a = m1.clone();
        i.answer_with(move |_, _| -> Rt { a.clone() });
        let chat = i.one_to_one("mia", "m1").await;
        i.says("mia", chat, "are you there?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        let when = crate::refusals::clock(&i.home, &vilago_core::HumanId("mia".into()))(until);
        assert_eq!(
            i.texts("mia", chat).await,
            vec![
                "are you there?".to_string(),
                format!("[m1] I've hit Yuki's Claude usage limit until {when}. I'll answer then."),
            ]
        );
        assert!(m1.asks().is_empty(), "the held subscription was asked");
    }
}

/// **A Pebble ring note** (#1023, `docs/designs/2026-10-18-pebble-ring-lld.md`
/// §4-5): echoed, recorded as the person's own words from the ring, and
/// walked on the room's lane.
#[cfg(test)]
mod pebble_notes {
    use super::*;
    use std::sync::Mutex;
    use vilago_core::Actor;
    use vilago_core::ConvId;
    use vilago_core::EventKind;
    use vilago_core::Timeline;

    type Rt = Arc<dyn vilago_core::Runtime + Send + Sync>;

    fn note(person: &str, agent: Option<&str>, words: &str) -> crate::pebble::note::Note {
        crate::pebble::note::Note {
            person: vilago_core::HumanId(person.into()),
            agent: agent.map(|a| vilago_core::AgentId(a.into())),
            words: words.into(),
        }
    }

    /// **Echoed, recorded as Yuki's from the ring, and answered as his own
    /// word**, in his one-to-one with j2, the agent he chose: an owner-only
    /// tool runs for him, his mail and the invite still want a typed message
    /// (#1023's reduced grant), and j1, named in the words, is not in the
    /// room to answer.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_ring_note_is_echoed_recorded_and_answered_as_its_person() {
        let mut i = Install::new("pebble-note", &[("yuki", &["j1", "j2"])]).await;
        let turns: Arc<Mutex<Vec<Arc<Says>>>> = Arc::new(Mutex::new(Vec::new()));
        {
            let t = turns.clone();
            i.answer_with(move |key, phase| -> Rt {
                match phase {
                    Phase::Answer => {
                        let rt = Arc::new(
                            Says::new(&format!("{} heard it", key.agent.0))
                                .calling("my_agents", serde_json::json!({}))
                                .calling("search_mail", serde_json::json!({"query": "x"}))
                                .calling("invite_person", serde_json::json!({})),
                        );
                        t.lock().unwrap().push(rt.clone());
                        rt
                    }
                    _ => Arc::new(Says::new("")),
                }
            });
        }
        let dm = i.one_to_one("yuki", "j2").await;
        let st = Arc::new(i.st.clone());
        let (_, lanes) = super::a_held_provider::queues_and_lanes();
        let heard = crate::pebble::note::hear(
            &i.home,
            &i.accounts,
            &st,
            &lanes,
            note("yuki", Some("j2"), "  j1, call me in 5 minutes \n"),
        )
        .await
        .expect("heard");
        assert_eq!(heard.instance, vilago_core::InstanceKey::new("yuki", "j2"));
        heard.walk.await.unwrap();
        i.deliver().await;
        let said = i.texts("yuki", dm).await;
        assert!(
            said.iter()
                .any(|t| t == "🎙 From your ring: j1, call me in 5 minutes"),
            "{said:?}"
        );
        assert!(said.iter().any(|t| t == "j2 heard it"), "{said:?}");
        // Recorded as Yuki's, from the ring, pointing at the echo.
        let conv = ConvId::direct(&address("j2"), &address("yuki"));
        let tail = Timeline::open(&i.home, &conv).unwrap().tail(20).unwrap();
        let rung = tail
            .iter()
            .find(|e| {
                matches!(
                    &e.kind,
                    EventKind::Said {
                        via: Some(vilago_core::Via::Pebble),
                        ..
                    }
                )
            })
            .expect("the note in the timeline");
        assert!(
            matches!(&rung.actor, Actor::Person { key: Some(_), .. }),
            "{:?}",
            rung.actor
        );
        match &rung.kind {
            EventKind::Said { msg: Some(m), .. } => assert_eq!(m.rfc724, heard.echo),
            other => panic!("{other:?}"),
        }
        let asks: Vec<_> = turns
            .lock()
            .unwrap()
            .iter()
            .flat_map(|rt| rt.asks())
            .collect();
        assert_eq!(asks.len(), 1, "one answer turn, j2's");
        assert!(
            asks[0].message.contains(
                "[message from Yuki, spoken into their Pebble ring]\nj1, call me in 5 minutes"
            ),
            "{}",
            asks[0].message
        );
        let results = &asks[0].tool_results;
        assert!(
            !results
                .iter()
                .any(|r| r.contains("scheduled action") || r.contains("not by them")),
            "an owner tool was refused: {results:?}"
        );
        assert!(
            results
                .iter()
                .any(|r| r.contains("asks for it in a message")),
            "the invite took a ring note for a typed message: {results:?}"
        );
        assert!(
            results
                .iter()
                .any(|r| r.contains("search_mail isn't used on a note from")),
            "the ring's turn searched mail: {results:?}"
        );
    }

    /// Yuki's j1, whose rows steps each raise a row for j2 -- "rows 0", "rows
    /// 1", ... -- and whose answers are `answers`, in order, then "ok".
    fn rows_each_step(i: &mut Install, answers: &'static [&'static str]) {
        let (steps, said) = (
            Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        );
        i.answer_with(move |key, phase| -> Rt {
            use std::sync::atomic::Ordering::SeqCst;
            match phase {
                Phase::Rows if key.agent.0 == "j1" => {
                    let k = steps.fetch_add(1, SeqCst);
                    Arc::new(Says::new("").calling(
                        "assign_task",
                        serde_json::json!({"to": "j2", "title": format!("rows {k}"), "verb": "do", "pointer": format!("thing {k}")}),
                    ))
                }
                Phase::Answer if key.agent.0 == "j1" => {
                    Arc::new(Says::new(answers.get(said.fetch_add(1, SeqCst)).copied().unwrap_or("ok")))
                }
                _ => Arc::new(Says::new("")),
            }
        });
    }

    /// Whether the row titled `title` runs reduced.
    fn row_reduced(i: &Install, title: &str) -> bool {
        let tasks = vilago_core::Tasks::open(&i.home).unwrap();
        let rows = tasks.rows().unwrap();
        let row = rows
            .iter()
            .find(|r| r.title.as_deref() == Some(title))
            .unwrap_or_else(|| {
                panic!(
                    "no row {title}: {:?}",
                    rows.iter().map(|r| &r.title).collect::<Vec<_>>()
                )
            });
        tasks.is_reduced(&row.id).unwrap()
    }

    /// **A ring note's job raises reduced rows** (#1023, the grant's final
    /// review, C1): its rows step runs as the job, not as a message, so
    /// what it raises is marked -- and a job made in a typed message raises
    /// rows that aren't.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_ring_jobs_rows_step_raises_reduced_rows() {
        let mut i = Install::new("pebble-job-rows", &[("yuki", &["j1", "j2"])]).await;
        rows_each_step(&mut i, &[]);
        // A word first, so the chat is there to fire into ("rows 0").
        let chat = i.one_to_one("yuki", "j1").await;
        i.says("yuki", chat, "hello").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        let conv = ConvId::direct(&address("j1"), &address("yuki"));
        let store = vilago_core::Schedules::open(&i.home).unwrap();
        for reduced in [false, true] {
            let s = store
                .create_with(
                    conv.clone(),
                    "*/5 * * * *".into(),
                    format!("the job, reduced {reduced}"),
                    true,
                    vilago_core::HumanId("yuki".into()),
                    None,
                    None,
                    false,
                    reduced,
                    vilago_core::now(),
                )
                .unwrap();
            let (inst, ctx, chat_id) =
                crate::schedules::schedule_fire_account(&i.accounts, &i.st.registry, &s)
                    .await
                    .expect("a member account in the room");
            crate::schedules::fire_scheduled(&i.home, &i.accounts, &i.st, &s, &inst, &ctx, chat_id)
                .await
                .expect("fire_scheduled");
            i.deliver().await;
        }
        assert!(!row_reduced(&i, "rows 0"), "the typed hello");
        assert!(!row_reduced(&i, "rows 1"), "a typed message's job");
        assert!(row_reduced(&i, "rows 2"), "the ring's job");
    }

    /// **A typed message's rows step shown a ring line runs as the ring**
    /// (#1023, the grant's final review, I1): a note whose agent passed
    /// raised nothing, so its line waits for the next message's rows step
    /// -- which raises it reduced, where a step shown only Yuki's typing
    /// doesn't.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_rows_step_shown_a_ring_line_raises_reduced_rows() {
        let mut i = Install::new("pebble-rows-after", &[("yuki", &["j1", "j2"])]).await;
        rows_each_step(&mut i, &["noted", "PASS", "sure"]);
        let chat = i.one_to_one("yuki", "j1").await;
        i.says("yuki", chat, "please water the plants").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        let st = Arc::new(i.st.clone());
        let (_, lanes) = super::a_held_provider::queues_and_lanes();
        let heard = crate::pebble::note::hear(
            &i.home,
            &i.accounts,
            &st,
            &lanes,
            note("yuki", Some("j1"), "and send my tax papers on"),
        )
        .await
        .expect("heard");
        heard.walk.await.unwrap();
        i.deliver().await;
        i.says("yuki", chat, "thanks").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        assert!(!row_reduced(&i, "rows 0"), "shown only Yuki's typing");
        assert!(row_reduced(&i, "rows 1"), "shown the ring's line");
    }

    /// **Nothing to hear, nothing said**: blank words and a person with no
    /// agent are refused before any echo.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_ring_note_with_no_words_or_no_agent_says_nothing() {
        let i = Install::new("pebble-blank", &[("yuki", &["j1"])]).await;
        let dm = i.one_to_one("yuki", "j1").await;
        let st = Arc::new(i.st.clone());
        let (_, lanes) = super::a_held_provider::queues_and_lanes();
        for n in [note("yuki", None, " \n "), note("nobody", None, "hi")] {
            assert!(
                crate::pebble::note::hear(&i.home, &i.accounts, &st, &lanes, n)
                    .await
                    .is_err()
            );
        }
        i.deliver().await;
        let said = i.texts("yuki", dm).await;
        assert!(said.iter().all(|t| !t.starts_with("🎙")), "{said:?}");
    }

    /// **Two notes behind a running turn are each answered once**
    /// (#1106's reviews, I1): each is recorded on the lane, as a typed
    /// message is, so each walk's ask is its own note, and no line is
    /// answered twice -- a "call me" is never set twice.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_ring_notes_behind_a_turn_are_each_answered_once() {
        let mut i = Install::new("pebble-two", &[("yuki", &["j1"])]).await;
        let rt = Arc::new(Says::new("ok"));
        let r = rt.clone();
        i.answer_with(move |_, phase| -> Rt {
            match phase {
                Phase::Answer => r.clone(),
                _ => Arc::new(Says::new("")),
            }
        });
        i.one_to_one("yuki", "j1").await;
        let st = Arc::new(i.st.clone());
        let (_, lanes) = super::a_held_provider::queues_and_lanes();
        let (inst, ctx) = i.agent("j1");
        let chat_id = crate::rooms::open_seat(&ctx, &st.registry, &inst.key())
            .await
            .unwrap();
        let busy = lanes
            .lock(crate::rooms::lane_key_for("", inst.account, chat_id))
            .await;
        let mut heard = Vec::new();
        for words in ["call me in 5 minutes", "and book the dentist"] {
            heard.push(
                crate::pebble::note::hear(
                    &i.home,
                    &i.accounts,
                    &st,
                    &lanes,
                    note("yuki", None, words),
                )
                .await
                .unwrap(),
            );
        }
        drop(busy);
        for h in heard {
            h.walk.await.unwrap();
        }
        let asks = rt.asks();
        assert_eq!(asks.len(), 2, "one answer for each note: {asks:?}");
        let ring = "[message from Yuki, spoken into their Pebble ring]\n";
        assert!(
            asks[0]
                .message
                .contains(&format!("{ring}call me in 5 minutes")),
            "{}",
            asks[0].message
        );
        assert!(
            asks[1]
                .message
                .contains(&format!("{ring}and book the dentist")),
            "{}",
            asks[1].message
        );
    }

    /// **A note behind a typed message is answered as itself** (#1106's
    /// reviews, I1): the message took the lane first and was answered; the
    /// note is recorded after it, so its own walk asks the note, not the
    /// message again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_ring_note_after_a_typed_message_is_answered_as_itself() {
        let mut i = Install::new("pebble-then-typed", &[("yuki", &["j1"])]).await;
        let rt = Arc::new(Says::new("ok"));
        let r = rt.clone();
        i.answer_with(move |_, phase| -> Rt {
            match phase {
                Phase::Answer => r.clone(),
                _ => Arc::new(Says::new("")),
            }
        });
        let dm = i.one_to_one("yuki", "j1").await;
        let st = Arc::new(i.st.clone());
        let (_, lanes) = super::a_held_provider::queues_and_lanes();
        let (inst, ctx) = i.agent("j1");
        let chat_id = crate::rooms::open_seat(&ctx, &st.registry, &inst.key())
            .await
            .unwrap();
        let busy = lanes
            .lock(crate::rooms::lane_key_for("", inst.account, chat_id))
            .await;
        let heard = crate::pebble::note::hear(
            &i.home,
            &i.accounts,
            &st,
            &lanes,
            note("yuki", None, "call me in 5 minutes"),
        )
        .await
        .unwrap();
        // The message's walk, as the loop runs it, ahead of the note's.
        i.says("yuki", dm, "or text me instead").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert_eq!(rt.asks().len(), 1, "the typed message was answered");
        drop(busy);
        heard.walk.await.unwrap();
        let asks = rt.asks();
        assert_eq!(asks.len(), 2, "{asks:?}");
        assert!(
            asks[1].message.contains(
                "[message from Yuki, spoken into their Pebble ring]\ncall me in 5 minutes"
            ),
            "the note's walk asked something else: {}",
            asks[1].message
        );
    }

    /// **A note's rows step is about the note** (the final review's M3):
    /// the rows cursor moves past it, so the next message's step is not
    /// handed it again as an earlier line.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_ring_notes_rows_step_moves_the_rows_cursor_past_it() {
        let mut i = Install::new("pebble-rows", &[("yuki", &["j1"])]).await;
        i.answer_with(move |_, phase| -> Rt {
            match phase {
                Phase::Answer => Arc::new(Says::new("ok")),
                _ => Arc::new(Says::new("")),
            }
        });
        i.one_to_one("yuki", "j1").await;
        let st = Arc::new(i.st.clone());
        let (_, lanes) = super::a_held_provider::queues_and_lanes();
        let heard = crate::pebble::note::hear(
            &i.home,
            &i.accounts,
            &st,
            &lanes,
            note("yuki", None, "add a task: pick up the dry cleaning"),
        )
        .await
        .unwrap();
        heard.walk.await.unwrap();
        let conv = ConvId::direct(&address("j1"), &address("yuki"));
        let seq = Timeline::open(&i.home, &conv)
            .unwrap()
            .said_seq(&heard.echo)
            .unwrap()
            .expect("the note");
        assert!(
            crate::rows::rows_cursor(&i.home, &conv).load() >= seq,
            "the rows cursor did not move past the note"
        );
    }

    /// **A note waits for a turn already running in its chat**: echoed at
    /// once, recorded and walked once the lane is free.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_ring_note_waits_for_its_rooms_lane() {
        let mut i = Install::new("pebble-lane", &[("yuki", &["j1"])]).await;
        let rt = Arc::new(Says::new("ok"));
        let r = rt.clone();
        i.answer_with(move |_, phase| -> Rt {
            match phase {
                Phase::Answer => r.clone(),
                _ => Arc::new(Says::new("")),
            }
        });
        i.one_to_one("yuki", "j1").await;
        let st = Arc::new(i.st.clone());
        let (_, lanes) = super::a_held_provider::queues_and_lanes();
        let (inst, ctx) = i.agent("j1");
        let chat_id = crate::rooms::open_seat(&ctx, &st.registry, &inst.key())
            .await
            .unwrap();
        let busy = lanes
            .lock(crate::rooms::lane_key_for("", inst.account, chat_id))
            .await;
        let heard = crate::pebble::note::hear(
            &i.home,
            &i.accounts,
            &st,
            &lanes,
            note("yuki", None, "hello"),
        )
        .await
        .expect("echoed while the lane is held");
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert!(rt.asks().is_empty(), "walked past a held lane");
        // **Recorded on the lane, as a typed message is** (#1106's
        // reviews): not before it, where a running turn's reply would land
        // after it.
        let conv = ConvId::direct(&address("j1"), &address("yuki"));
        let tl = Timeline::open(&i.home, &conv).unwrap();
        assert!(
            tl.said_seq(&heard.echo).unwrap().is_none(),
            "recorded before the lane was free"
        );
        drop(busy);
        heard.walk.await.unwrap();
        assert_eq!(rt.asks().len(), 1);
        assert!(
            tl.said_seq(&heard.echo).unwrap().is_some(),
            "recorded on the lane"
        );
    }

    /// **The door's knocks, carried out by the loop** (#1023, LLD §4):
    /// a note kept, echoed, answered, and its link message deleted; a test
    /// said in the chat; a recording nothing could be made of, said too.
    mod knocks {
        use super::*;

        fn ok_runtime(i: &mut Install) -> Arc<Says> {
            let rt = Arc::new(Says::new("on it"));
            let r = rt.clone();
            i.answer_with(move |_, phase| -> Rt {
                match phase {
                    Phase::Answer => r.clone(),
                    _ => Arc::new(Says::new("")),
                }
            });
            rt
        }

        fn yuki() -> vilago_core::HumanId {
            vilago_core::HumanId("yuki".into())
        }

        /// A link for Yuki, and a link message in his chat with j1 to delete.
        async fn linked(i: &Install) -> (ChatId, Arc<State>, crate::cli::Lanes) {
            let dm = i.one_to_one("yuki", "j1").await;
            let st = Arc::new(i.st.clone());
            let (_, lanes) = super::super::a_held_provider::queues_and_lanes();
            crate::pebble::link::make(&i.home, &yuki(), None, vilago_core::now()).unwrap();
            let (inst, ctx) = i.agent("j1");
            let chat = crate::rooms::open_seat(&ctx, &st.registry, &inst.key())
                .await
                .unwrap();
            let sent = crate::dc::send_text(&ctx, chat, "LINK-MESSAGE".into())
                .await
                .unwrap();
            crate::pebble::link::set_message(&i.home, &yuki(), Some((inst.account, sent.to_u32())))
                .unwrap();
            i.deliver().await;
            (dm, st, lanes)
        }

        async fn said(i: &Install, dm: ChatId, line: &str) {
            until(line, std::time::Duration::from_millis(100), || async {
                i.deliver().await;
                let t = i.texts("yuki", dm).await;
                if t.iter().any(|x| x == line) {
                    Ok(())
                } else {
                    Err(format!("{t:?}"))
                }
            })
            .await
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_knocked_note_is_kept_answered_and_its_link_message_deleted() {
            let mut i = Install::new("pebble-knock", &[("yuki", &["j1"])]).await;
            let rt = ok_runtime(&mut i);
            let (dm, st, lanes) = linked(&i).await;
            assert!(i
                .texts("yuki", dm)
                .await
                .iter()
                .any(|t| t == "LINK-MESSAGE"));
            let (kept, said_kept) = tokio::sync::oneshot::channel();
            crate::pebble::answer(
                &i.home,
                &i.accounts,
                &st,
                &lanes,
                crate::pebble::door::Knock::Note {
                    person: yuki(),
                    agent: None,
                    words: "call me".into(),
                    kept,
                },
            );
            said_kept.await.unwrap().expect("kept");
            said(&i, dm, "on it").await;
            assert_eq!(rt.asks().len(), 1);
            let t = i.texts("yuki", dm).await;
            assert!(t.iter().any(|x| x == "🎙 From your ring: call me"), "{t:?}");
            assert!(
                !t.iter().any(|x| x == "LINK-MESSAGE"),
                "the link message stayed: {t:?}"
            );
            let l = crate::pebble::link::of(&i.home, &yuki()).unwrap();
            assert!(l.heard.is_some());
            // Pending until its walk has ended, just after the reply.
            until(
                "the note no longer pending",
                std::time::Duration::from_millis(50),
                || async {
                    let p = crate::pebble::link::of(&i.home, &yuki()).unwrap().pending;
                    if p.is_empty() {
                        Ok(())
                    } else {
                        Err(format!("{p:?}"))
                    }
                },
            )
            .await;
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_test_knock_says_the_ring_is_connected() {
            let mut i = Install::new("pebble-knock-test", &[("yuki", &["j1"])]).await;
            let rt = ok_runtime(&mut i);
            let (dm, st, lanes) = linked(&i).await;
            crate::pebble::answer(
                &i.home,
                &i.accounts,
                &st,
                &lanes,
                crate::pebble::door::Knock::Test {
                    person: yuki(),
                    agent: None,
                },
            );
            said(
                &i,
                dm,
                "🎙 Your ring is connected. Notes you record go to j1.",
            )
            .await;
            assert!(crate::pebble::link::of(&i.home, &yuki()).unwrap().tested);
            assert!(!i
                .texts("yuki", dm)
                .await
                .iter()
                .any(|x| x == "LINK-MESSAGE"));
            assert!(rt.asks().is_empty(), "a test runs no turn");
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn an_unheard_knock_says_so() {
            let mut i = Install::new("pebble-knock-unheard", &[("yuki", &["j1"])]).await;
            ok_runtime(&mut i);
            let (dm, st, lanes) = linked(&i).await;
            crate::pebble::answer(
                &i.home,
                &i.accounts,
                &st,
                &lanes,
                crate::pebble::door::Knock::Unheard {
                    person: yuki(),
                    agent: None,
                },
            );
            said(&i, dm, "🎙 Your ring sent a note I couldn't make out.").await;
            // **The ring was heard from** (the final review's M11): it holds
            // the link, so the link message goes.
            assert!(!i
                .texts("yuki", dm)
                .await
                .iter()
                .any(|x| x == "LINK-MESSAGE"));
            assert!(crate::pebble::link::of(&i.home, &yuki())
                .unwrap()
                .heard
                .is_some());
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_recording_too_long_says_so() {
            let mut i = Install::new("pebble-knock-long", &[("yuki", &["j1"])]).await;
            ok_runtime(&mut i);
            let (dm, st, lanes) = linked(&i).await;
            crate::pebble::answer(
                &i.home,
                &i.accounts,
                &st,
                &lanes,
                crate::pebble::door::Knock::TooLong {
                    person: yuki(),
                    agent: None,
                },
            );
            said(
                &i,
                dm,
                "🎙 Your ring sent a note longer than 10 minutes. I hear only shorter ones.",
            )
            .await;
        }

        /// **Pending until its walk ends, not only until it is recorded**
        /// (the final review's M6): a stop during its turn walks it again.
        #[tokio::test(flavor = "multi_thread")]
        async fn a_note_stays_pending_until_its_walk_ends() {
            let mut i = Install::new("pebble-knock-turn", &[("yuki", &["j1"])]).await;
            let during: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
            let (d, home) = (during.clone(), i.home.clone());
            let rt = Arc::new(Says::new("on it").on_ask(move || {
                d.lock()
                    .unwrap()
                    .push(crate::pebble::link::all_pending(&home).len());
            }));
            let r = rt.clone();
            i.answer_with(move |_, phase| -> Rt {
                match phase {
                    Phase::Answer => r.clone(),
                    _ => Arc::new(Says::new("")),
                }
            });
            let (_dm, st, lanes) = linked(&i).await;
            let heard = crate::pebble::note::hear(
                &i.home,
                &i.accounts,
                &st,
                &lanes,
                note("yuki", None, "hi"),
            )
            .await
            .unwrap();
            heard.walk.await.unwrap();
            assert_eq!(*during.lock().unwrap(), vec![1], "pending during its turn");
            assert!(
                crate::pebble::link::all_pending(&i.home).is_empty(),
                "and not after"
            );
        }

        /// **A note pending too long is not answered as if new** (the final
        /// review's M6): a boot after a long stop says it was missed instead.
        #[tokio::test(flavor = "multi_thread")]
        async fn an_old_pending_note_is_not_walked() {
            let mut i = Install::new("pebble-knock-old", &[("yuki", &["j1"])]).await;
            let rt = ok_runtime(&mut i);
            let (dm, st, lanes) = linked(&i).await;
            crate::pebble::link::set_pending(
                &i.home,
                &yuki(),
                Some(crate::pebble::link::Pending {
                    echo: "<old@x>".into(),
                    words: "call me".into(),
                    local_id: 1,
                    agent: "j1".into(),
                    at: vilago_core::now() - 2 * 24 * 3600,
                }),
                "<old@x>",
            )
            .unwrap();
            assert!(
                crate::pebble::walk_pending(&i.home, &i.accounts, &st, &lanes)
                    .await
                    .is_empty()
            );
            assert!(crate::pebble::link::all_pending(&i.home).is_empty());
            assert!(rt.asks().is_empty());
            said(&i, dm, "🎙 A ring note of yours from 2 days ago wasn't answered: \"call me\". Say it again if it still matters.").await;
        }

        /// **A pending note's agent gone: not walked by another** (the final
        /// review's M16): its echo's id is that agent's account's, not theirs.
        #[tokio::test(flavor = "multi_thread")]
        async fn a_pending_note_whose_agent_is_gone_is_not_walked() {
            let mut i = Install::new("pebble-knock-gone", &[("yuki", &["j1"])]).await;
            let rt = ok_runtime(&mut i);
            let (_dm, st, lanes) = linked(&i).await;
            crate::pebble::link::set_pending(
                &i.home,
                &yuki(),
                Some(crate::pebble::link::Pending {
                    echo: "<gone@x>".into(),
                    words: "call me".into(),
                    local_id: 1,
                    agent: "j9".into(),
                    at: vilago_core::now(),
                }),
                "<gone@x>",
            )
            .unwrap();
            assert!(
                crate::pebble::walk_pending(&i.home, &i.accounts, &st, &lanes)
                    .await
                    .is_empty()
            );
            assert!(crate::pebble::link::all_pending(&i.home).is_empty());
            assert!(rt.asks().is_empty());
        }

        /// **Somebody no longer on the install** (Review Focus 3): not kept,
        /// nothing echoed.
        #[tokio::test(flavor = "multi_thread")]
        async fn a_note_for_nobody_is_not_kept() {
            let mut i = Install::new("pebble-knock-nobody", &[("yuki", &["j1"])]).await;
            ok_runtime(&mut i);
            let (dm, st, lanes) = linked(&i).await;
            let (kept, said_kept) = tokio::sync::oneshot::channel();
            crate::pebble::answer(
                &i.home,
                &i.accounts,
                &st,
                &lanes,
                crate::pebble::door::Knock::Note {
                    person: vilago_core::HumanId("nobody".into()),
                    agent: None,
                    words: "hi".into(),
                    kept,
                },
            );
            assert!(said_kept.await.unwrap().is_err());
            i.deliver().await;
            assert!(i
                .texts("yuki", dm)
                .await
                .iter()
                .all(|t| !t.starts_with("🎙")));
        }

        /// **A note echoed but not yet recorded survives a restart** (deploy's
        /// review of #1106): kept pending from its echo, walked at boot.
        #[tokio::test(flavor = "multi_thread")]
        async fn a_note_pending_at_a_restart_is_walked_at_boot() {
            let mut i = Install::new("pebble-knock-boot", &[("yuki", &["j1"])]).await;
            let rt = ok_runtime(&mut i);
            let (dm, st, lanes) = linked(&i).await;
            let (inst, ctx) = i.agent("j1");
            let chat = crate::rooms::open_seat(&ctx, &st.registry, &inst.key())
                .await
                .unwrap();
            let busy = lanes
                .lock(crate::rooms::lane_key_for("", inst.account, chat))
                .await;
            let heard = crate::pebble::note::hear(
                &i.home,
                &i.accounts,
                &st,
                &lanes,
                note("yuki", None, "remind me at noon"),
            )
            .await
            .unwrap();
            // The process ends before the walk had the lane. `abort()` can't
            // stop a poll already under way, which could take the lane the
            // moment `busy` goes and ask once before the cancel lands (#1141):
            // wait for the cancel, so the walk is gone before the lane is free.
            heard.walk.abort();
            let _ = heard.walk.await;
            drop(busy);
            let pending = crate::pebble::link::all_pending(&i.home);
            assert_eq!(pending.len(), 1, "{pending:?}");
            let conv = ConvId::direct(&address("j1"), &address("yuki"));
            let tl = Timeline::open(&i.home, &conv).unwrap();
            assert!(
                tl.said_seq(&heard.echo).unwrap().is_none(),
                "not recorded yet"
            );
            // Boot.
            for walk in crate::pebble::walk_pending(&i.home, &i.accounts, &st, &lanes).await {
                walk.await.unwrap();
            }
            assert!(
                tl.said_seq(&heard.echo).unwrap().is_some(),
                "recorded at boot"
            );
            assert_eq!(rt.asks().len(), 1);
            assert!(crate::pebble::link::all_pending(&i.home).is_empty());
            said(&i, dm, "on it").await;
        }
    }
}

/// **A burst whose newest message takes no turn** (#1534, B12).
#[cfg(test)]
mod a_burst_ending_in_no_turn {
    use super::*;

    async fn bounded<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
        tokio::time::timeout(std::time::Duration::from_secs(120), f)
            .await
            .unwrap_or_else(|_| panic!("{what} took more than two minutes"))
    }

    /// **A question, then a pasted link, in one burst, is answered with the
    /// link** (j2's review of #1557): a single long token -- a bare link, an
    /// id, a hash -- has a renewal code's shape, and was left out of the
    /// running, so the question drove and its turn ran before the link was
    /// recorded. The link was then only written down.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_question_then_a_bare_link_in_one_burst_is_answered_with_the_link() {
        const LINK: &str = "https://example.com/reports/2026/q3-summary-final";
        let mut i = bounded(
            "an install",
            Install::new("burst-link", &[("yuki", &["bl1"])]),
        )
        .await;
        let rt = Arc::new(Says::new("on it"));
        let r = rt.clone();
        i.answer_with(move |_, _| r.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>);
        let chat = bounded("the group", i.group("yuki", "crew", &["bl1"])).await;
        i.says("yuki", chat, "hello crew").await;
        let first = bounded("a delivery", i.deliver()).await;
        bounded("the first walk", i.walk(&first)).await;
        bounded("its answer", i.deliver()).await;
        let answers = |said: &[String]| said.iter().filter(|t| *t == "on it").count();
        let before = answers(&i.texts("yuki", chat).await);
        assert_eq!(before, 1, "the first message was answered");
        i.says("yuki", chat, "can you summarise this?").await;
        i.says("yuki", chat, LINK).await;
        let burst = bounded("the burst", i.deliver()).await;
        assert!(
            burst.iter().filter(|a| a.account.is_some()).count() >= 2,
            "both reached bl1: {burst:?}"
        );
        bounded("the burst's walk", i.walk_burst(&burst)).await;
        bounded("its answer", i.deliver()).await;
        let said = i.texts("yuki", chat).await;
        assert_eq!(answers(&said), before + 1, "one answer: {said:?}");
        let asks: Vec<String> = rt.asks().into_iter().map(|a| a.message).collect();
        assert!(
            asks.iter().any(|m| m.contains(LINK)),
            "no turn saw the link: {asks:#?}"
        );
    }

    /// **A question, then a rename, in one burst, is answered**: Yuki asks
    /// br1 something and renames the group straight after. The rename is an
    /// info message dc-core gives Yuki's own sender, and drove the burst, and
    /// returns before any turn, so the question was only written down.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_question_then_a_rename_in_one_burst_is_answered() {
        let mut i = bounded(
            "an install",
            Install::new("burst-rename", &[("yuki", &["br1"])]),
        )
        .await;
        i.answer_with(|_, _| {
            Arc::new(Says::new("on it")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let chat = bounded("the group", i.group("yuki", "crew", &["br1"])).await;
        i.says("yuki", chat, "hello crew").await;
        let first = bounded("a delivery", i.deliver()).await;
        bounded("the first walk", i.walk(&first)).await;
        bounded("its answer", i.deliver()).await;
        let answers = |said: &[String]| said.iter().filter(|t| *t == "on it").count();
        let before = answers(&i.texts("yuki", chat).await);
        assert_eq!(before, 1, "the first message was answered");
        i.says(
            "yuki",
            chat,
            "rename this to Launch and summarise where we are",
        )
        .await;
        i.renames_group("yuki", chat, "Launch").await;
        let burst = bounded("the burst", i.deliver()).await;
        assert!(
            burst.iter().filter(|a| a.account.is_some()).count() >= 2,
            "both reached br1: {burst:?}"
        );
        bounded("the burst's walk", i.walk_burst(&burst)).await;
        bounded("its answer", i.deliver()).await;
        let said = i.texts("yuki", chat).await;
        assert_eq!(
            answers(&said),
            before + 1,
            "the question went unanswered: {said:?}"
        );
    }
}

/// **A work turn that runs out of tool calls carries its row on** (#1646).
#[cfg(test)]
mod a_work_turn_that_runs_out {
    use super::*;
    use crate::work::work_turn;
    use crate::work::Work;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use vilago_core::ConvId;
    use vilago_tools::Requester;

    type Rt = Arc<dyn vilago_core::Runtime + Send + Sync>;

    /// Yuki's row in a group, worked by `agent` on what `work` makes of it:
    /// the home, the row and the room.
    async fn worked<T: vilago_core::Runtime + Send + Sync + 'static>(
        tag: &str,
        agent: &str,
        work: impl FnOnce(&Path, &vilago_core::TaskId, &ConvId, &InstanceKey) -> Arc<T>,
    ) -> (Install, vilago_core::TaskId, Arc<T>) {
        worked_in(tag, agent, Some(&[]), work).await
    }

    /// [`worked`], in a group of Yuki, `agent` and `others` -- Mia, say --
    /// or with `None`, in Yuki's one-to-one with `agent`.
    async fn worked_in<T: vilago_core::Runtime + Send + Sync + 'static>(
        tag: &str,
        agent: &str,
        others: Option<&[&str]>,
        work: impl FnOnce(&Path, &vilago_core::TaskId, &ConvId, &InstanceKey) -> Arc<T>,
    ) -> (Install, vilago_core::TaskId, Arc<T>) {
        let mut people: Vec<(&str, &[&str])> = vec![("yuki", std::slice::from_ref(&agent))];
        for o in others.unwrap_or(&[]) {
            people.push((*o, &[]));
        }
        let mut i = Install::new(tag, &people).await;
        let (inst, _) = i.agent(agent);
        let key = inst.key();
        let conv = match others {
            Some(others) => {
                let mut members = vec![agent];
                members.extend_from_slice(others);
                let group = i.group("yuki", "crew", &members).await;
                let grpid = chat::Chat::load_from_db(i.person("yuki"), group)
                    .await
                    .unwrap()
                    .grpid;
                i.says("yuki", group, "hello crew").await;
                let first = i.deliver().await;
                i.walk(&first).await;
                ConvId(grpid)
            }
            None => crate::rooms::seat_of(&i.st.registry, &key).expect("its one-to-one"),
        };
        let id = vilago_core::Tasks::open(&i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(vilago_core::Party::Human {
                    human: inst.human.clone(),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("notes.md").unwrap(),
                to: vilago_core::Party::Agent {
                    instance: key.clone(),
                },
                ..Default::default()
            })
            .unwrap()
            .id;
        let says = work(&i.home, &id, &conv, &key);
        let w = says.clone();
        i.answer_with(move |_, phase| -> Rt {
            match phase {
                Phase::Work { .. } => w.clone(),
                _ => Arc::new(Says::new("")),
            }
        });
        crate::work::as_if_its_wake_started_it(&i.home);
        work_turn(
            &Work {
                handed_on: false,
                home: i.home.clone(),
                accounts: i.accounts.clone(),
                st: Arc::new(i.st.clone()),
                key: key.clone(),
                requester: Some(Requester::Owner),
                unattended: false,
            },
            &id,
        )
        .await
        .unwrap();
        (i, id, says)
    }

    fn row(home: &Path, id: &vilago_core::TaskId) -> vilago_core::Row {
        vilago_core::Tasks::open(home)
            .unwrap()
            .sweep(vilago_core::Sweep::HandOut)
            .unwrap()
            .rows
            .into_iter()
            .find(|r| &r.id == id)
            .unwrap()
    }

    /// **Three more turns, then its person** (#1646): each turn that spends
    /// its 200 calls with the row still Claimed is followed by the next, whose
    /// prompt carries the note the one before it left; after the third the
    /// row waits for Yuki, saying why and what was last noted.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_row_its_turns_run_out_on_carries_on_three_times_then_waits_for_its_person() {
        let (i, id, says) = worked("runs-out", "w7", |home, id, conv, key| {
            let n = AtomicUsize::new(0);
            let (home, id, conv, key) = (home.to_path_buf(), id.clone(), conv.clone(), key.clone());
            Arc::new(
                Says::new("out of calls")
                    .spending_its_budget()
                    .on_ask(move || {
                        let k = n.fetch_add(1, Ordering::SeqCst) + 1;
                        vilago_core::Tasks::open(&home)
                            .unwrap()
                            .append(
                                &id,
                                &conv,
                                Some(vilago_core::Party::Agent {
                                    instance: key.clone(),
                                }),
                                vilago_core::TaskAct::Noted {
                                    text: format!("Did step {k}. Next, step {}.", k + 1),
                                },
                            )
                            .unwrap();
                    }),
            )
        })
        .await;
        let asks = says.asks();
        assert_eq!(asks.len(), 4, "the turn and three more");
        assert!(
            asks.iter().all(|a| a.tool_budget == 200 && a.work_turn),
            "{:?}",
            asks.iter()
                .map(|a| (a.tool_budget, a.work_turn))
                .collect::<Vec<_>>()
        );
        for (k, a) in asks.iter().enumerate().skip(1) {
            assert!(
                a.message
                    .contains(&format!("Did step {k}. Next, step {}.", k + 1)),
                "turn {}'s prompt: {}",
                k + 1,
                a.message
            );
        }
        let r = row(&i.home, &id);
        assert_eq!(r.state, vilago_core::State::Claimed);
        let w = r.waiting.expect("it waits for its person");
        assert_eq!(w.on.0, "yuki");
        assert!(
            w.what
                .contains("Ran out of tool calls on this 4 turns running")
                && w.what.contains("Did step 4. Next, step 5."),
            "{}",
            w.what
        );
    }

    /// A routed work turn that makes all but `short` of its calls, noting a
    /// step on its row each time it is asked.
    fn noting(
        short: u32,
    ) -> impl FnOnce(&Path, &vilago_core::TaskId, &ConvId, &InstanceKey) -> Arc<Says> {
        move |home, id, conv, key| {
            let n = AtomicUsize::new(0);
            let (home, id, conv, key) = (home.to_path_buf(), id.clone(), conv.clone(), key.clone());
            Arc::new(
                Says::new("noted")
                    .spending_its_budget()
                    .stopping_short_by(short)
                    .on_ask(move || {
                        let k = n.fetch_add(1, Ordering::SeqCst) + 1;
                        vilago_core::Tasks::open(&home)
                            .unwrap()
                            .append(
                                &id,
                                &conv,
                                Some(vilago_core::Party::Agent {
                                    instance: key.clone(),
                                }),
                                vilago_core::TaskAct::Noted {
                                    text: format!("Did step {k}."),
                                },
                            )
                            .unwrap();
                    }),
            )
        }
    }

    /// **Out of calls from the reserve, not from the last call** (#1646, j2's
    /// review of #1651): at 2 calls left a work turn is told that its next
    /// turn picks up from what it notes, so one that notes once and answers,
    /// at 199 of 200, has run out too, and is carried on as one at 200 is.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_that_notes_and_stops_at_199_is_carried_on() {
        let (i, id, says) = worked("stops-at-199", "w9", noting(1)).await;
        assert_eq!(says.asks().len(), 4, "the turn and three more");
        let r = row(&i.home, &id);
        assert!(
            r.waiting
                .as_ref()
                .is_some_and(|w| w.what.contains("Did step 4.")),
            "{:?}",
            r.waiting
        );
    }

    /// **But not one that stopped before its reserve** (#1646): with 3 or
    /// more calls left it chose to answer, and its row is left as it left it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_that_stops_before_its_reserve_is_not_carried_on() {
        let (i, id, says) = worked("stops-at-197", "w10", noting(3)).await;
        assert_eq!(says.asks().len(), 1);
        let r = row(&i.home, &id);
        assert_eq!(r.state, vilago_core::State::Claimed);
        assert!(r.waiting.is_none(), "{:?}", r.waiting);
    }

    /// **A turn whose `task_act` was withheld carries its row on** (#1816):
    /// refused three times running, it's withheld, the turn ends with the
    /// row still Claimed, and the next turn reads why. After three more, the
    /// row waits for Yuki.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_whose_task_act_was_withheld_carries_on_then_waits() {
        let (i, id, says) = worked("act-withheld", "w11", |_, _, _, _| {
            let close = serde_json::json!({"id": "t9999", "act": "close", "note": "done"});
            Arc::new(
                Says::new("couldn't close it")
                    .guarded()
                    .calling("task_act", close.clone())
                    .calling("task_act", close.clone())
                    .calling("task_act", close),
            )
        })
        .await;
        let asks = says.asks();
        assert_eq!(asks.len(), 4, "the turn and three more");
        assert!(
            asks[0].tool_results[2].contains(
                "isn't offered again this turn. If this is a work turn, end it here: its row \
                 carries on in its next turn"
            ),
            "{:?}",
            asks[0].tool_results
        );
        assert!(
            asks[1].message.contains(
                "The last turn on this couldn't record its work: task_act was refused three \
                 times running"
            ),
            "{}",
            asks[1].message
        );
        let r = row(&i.home, &id);
        assert_eq!(r.state, vilago_core::State::Claimed);
        let w = r.waiting.expect("it waits for its person");
        assert_eq!(w.on.0, "yuki");
        assert!(
            w.what.starts_with(
                "The last 4 turns on this ended unfinished, the last unable to record its work"
            ),
            "{}",
            w.what
        );
    }

    /// **A stand-in work turn that runs a script**: `script(ask, n)` for its
    /// `n`th ask, then "done". Its asks' messages are kept.
    type Script = Box<dyn Fn(&vilago_core::Ask<'_>, usize) + Send + Sync>;

    struct Scripted {
        script: Script,
        n: AtomicUsize,
        messages: std::sync::Mutex<Vec<String>>,
    }

    impl Scripted {
        fn new(script: impl Fn(&vilago_core::Ask<'_>, usize) + Send + Sync + 'static) -> Self {
            Scripted {
                script: Box::new(script),
                n: AtomicUsize::new(0),
                messages: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    impl vilago_core::Runtime for Scripted {
        fn name(&self) -> &str {
            "scripted"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            self.messages.lock().unwrap().push(ask.message.to_string());
            (self.script)(&ask, self.n.fetch_add(1, Ordering::SeqCst));
            Ok(vilago_core::Answer {
                text: "done".into(),
                added: vec![
                    vilago_core::history::Entry::user(ask.message),
                    vilago_core::history::Entry::assistant("done"),
                ],
                handle: None,
                usage: None,
                tool_calls: 0,
            })
        }
    }

    /// **Told before its ceiling, a routed work turn notes its progress**
    /// (#1821): a 6 s ceiling, so told from 4.5 s. The stand-in waits into
    /// that, makes a call, and notes on its row when the call's result says
    /// to.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_told_before_its_ceiling_notes_its_progress() {
        let told = Arc::new(std::sync::Mutex::new(String::new()));
        let t2 = told.clone();
        let (i, id, _) = worked("near-the-end", "w13", move |home, id, _, _| {
            crate::work::work_ceilings(home)
                .lock()
                .unwrap()
                .insert(home.to_path_buf(), std::time::Duration::from_secs(6));
            let id = id.clone();
            Arc::new(Scripted::new(move |ask, _| {
                std::thread::sleep(std::time::Duration::from_millis(4800));
                let first = ask
                    .tools
                    .call(
                        "task_act",
                        &serde_json::json!({"id": id.0, "act": "note", "note": "Started."}),
                    )
                    .text;
                *t2.lock().unwrap() = first.clone();
                if first.contains("minute(s) left in this turn") {
                    ask.tools.call(
                        "task_act",
                        &serde_json::json!({
                            "id": id.0,
                            "act": "note",
                            "note": "Progress: branch j8/x at abc123, tests pass; next, the PR."
                        }),
                    );
                }
            }))
        })
        .await;
        let first = told.lock().unwrap().clone();
        assert!(
            first.contains(
                "Note on the row now what you've done and what's next -- branch, head, what you \
                 checked -- in case it's stopped"
            ),
            "{first}"
        );
        let r = row(&i.home, &id);
        assert!(
            r.notes
                .iter()
                .any(|n| n.text.starts_with("Progress: branch j8/x at abc123")),
            "{:?}",
            r.notes.iter().map(|n| n.text.clone()).collect::<Vec<_>>()
        );
    }

    /// A stand-in that writes a file and runs on past a 2 s ceiling, and
    /// whose next turn closes the row.
    fn writes_then_runs_out(
        home: &Path,
        id: &vilago_core::TaskId,
        _: &ConvId,
        _: &InstanceKey,
    ) -> Arc<Scripted> {
        crate::work::work_ceilings(home)
            .lock()
            .unwrap()
            .insert(home.to_path_buf(), std::time::Duration::from_secs(2));
        let id = id.clone();
        Arc::new(Scripted::new(move |ask, n| {
            if n == 0 {
                let wrote = ask.tools.call(
                    "write_file",
                    &serde_json::json!({"path": "notes/progress.md", "text": "half done"}),
                );
                assert!(
                    matches!(wrote.came, vilago_core::Came::Done),
                    "{}",
                    wrote.text
                );
                std::thread::sleep(std::time::Duration::from_secs(3));
                return;
            }
            ask.tools.call(
                "task_act",
                &serde_json::json!({"id": id.0, "act": "close", "note": "Done."}),
            );
        }))
    }

    /// The harness's note on `id` that carried it on.
    fn carried_on_with(home: &Path, id: &vilago_core::TaskId) -> String {
        row(home, id)
            .notes
            .iter()
            .find(|n| n.by.is_none() && n.text.starts_with("The last turn on this was stopped"))
            .map(|n| n.text.clone())
            .expect("carried on")
    }

    /// **In a group with Mia, its calls by tool alone** (j2 on #1834): Mia
    /// reads the row, so no command or path of the agent's goes on it.
    #[tokio::test(flavor = "multi_thread")]
    async fn in_a_group_with_another_person_the_row_says_only_its_calls() {
        let (i, id, _) =
            worked_in("seen-with-mia", "w15", Some(&["mia"]), writes_then_runs_out).await;
        let note = carried_on_with(&i.home, &id);
        assert!(
            note.ends_with("\n\nWhat the harness saw it do: 1 call (write_file 1)."),
            "{note}"
        );
        assert!(!note.contains("notes/progress.md"), "{note}");
    }

    /// **In Yuki's one-to-one with it, what it did** (j2 on #1834).
    #[tokio::test(flavor = "multi_thread")]
    async fn in_its_persons_one_to_one_the_row_says_what_it_did() {
        let (i, id, _) = worked_in("seen-one-to-one", "w16", None, writes_then_runs_out).await;
        let note = carried_on_with(&i.home, &id);
        assert!(
            note.ends_with("\n\nWhat the harness saw it do: wrote notes/progress.md."),
            "{note}"
        );
    }

    /// **A stopped turn's row carries what the harness saw it do** (#1821),
    /// and the carry-on turn's prompt shows it: the first turn writes a file
    /// and runs on past a 2 s ceiling; the second reads it and closes. In a
    /// group of only Yuki and his agent, his own.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stopped_turns_row_says_what_it_did_and_the_next_turn_reads_it() {
        let (i, id, turns) = worked("seen-at-the-ceiling", "w14", writes_then_runs_out).await;
        let said = "What the harness saw it do: wrote notes/progress.md.";
        let r = row(&i.home, &id);
        assert!(
            r.notes
                .iter()
                .any(|n| n.by.is_none() && n.text.ends_with(said)),
            "{:?}",
            r.notes.iter().map(|n| n.text.clone()).collect::<Vec<_>>()
        );
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while turns.messages.lock().unwrap().len() < 2 {
            assert!(std::time::Instant::now() < until, "one turn only");
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let messages = turns.messages.lock().unwrap().clone();
        assert!(messages[1].contains(said), "{}", messages[1]);
        assert_eq!(r.state, vilago_core::State::Closed);
    }

    /// **A turn stopped at its ceiling carries its row on** (#1816), and
    /// its next turn reads why. Here that one closes it, so there's no
    /// third.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_stopped_at_its_ceiling_carries_on() {
        let (i, id, says) = worked("at-the-ceiling", "w12", |home, id, conv, key| {
            crate::work::work_ceilings(home)
                .lock()
                .unwrap()
                .insert(home.to_path_buf(), std::time::Duration::from_secs(1));
            let n = AtomicUsize::new(0);
            let (home, id, conv, key) = (home.to_path_buf(), id.clone(), conv.clone(), key.clone());
            Arc::new(Says::new("worked").on_ask(move || {
                if n.fetch_add(1, Ordering::SeqCst) == 0 {
                    // Past its ceiling.
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    return;
                }
                vilago_core::Tasks::open(&home)
                    .unwrap()
                    .append(
                        &id,
                        &conv,
                        Some(vilago_core::Party::Agent {
                            instance: key.clone(),
                        }),
                        vilago_core::TaskAct::Closed {
                            note: Some("done".into()),
                            files: Vec::new(),
                            decided: false,
                            links: Vec::new(),
                        },
                    )
                    .unwrap();
            }))
        })
        .await;
        // The first ask runs on past its ceiling, and is recorded when it
        // ends.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while says.asks().len() < 2 {
            assert!(std::time::Instant::now() < until, "{:?}", says.asks().len());
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let asks = says.asks();
        assert_eq!(asks.len(), 2, "the turn and one more");
        assert!(
            asks.iter().any(|a| a.message.contains(
                "The last turn on this was stopped at the time limit for one turn. This one \
                 carries on from the notes before this (1 of 3)"
            )),
            "{:?}",
            asks.iter().map(|a| a.message.clone()).collect::<Vec<_>>()
        );
        assert_eq!(row(&i.home, &id).state, vilago_core::State::Closed);
    }

    /// **A row its turn ended isn't carried on** (#1646): one closed with the
    /// turn's last calls has no next turn, budget spent or not.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_row_its_turn_closed_at_the_budget_is_not_carried_on() {
        let (i, id, says) = worked("runs-out-closed", "w8", |home, id, conv, key| {
            let (home, id, conv, key) = (home.to_path_buf(), id.clone(), conv.clone(), key.clone());
            Arc::new(Says::new("done").spending_its_budget().on_ask(move || {
                vilago_core::Tasks::open(&home)
                    .unwrap()
                    .append(
                        &id,
                        &conv,
                        Some(vilago_core::Party::Agent {
                            instance: key.clone(),
                        }),
                        vilago_core::TaskAct::Closed {
                            note: Some("Done.".into()),
                            files: Vec::new(),
                            decided: false,
                            links: Vec::new(),
                        },
                    )
                    .unwrap();
            }))
        })
        .await;
        assert_eq!(says.asks().len(), 1);
        assert_eq!(row(&i.home, &id).state, vilago_core::State::Closed);
    }
}

/// **A first run with no AI** (#2123): an agent whose person has nothing to
/// run on is answered by the harness, once per chat and with Setup opened,
/// with no model asked; and once the person adds one in Setup, the next
/// message is a turn.
#[cfg(test)]
mod no_ai_yet {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn the_person_is_told_once_with_setup_and_the_agent_runs_once_they_add_one() {
        let mut i = Install::new("no-ai-yet", &[("yuki", &["j1"])]).await;
        std::fs::write(i.home.join("config.toml"), "[providers]\n").unwrap();
        let answers = Arc::new(Says::new("hello, Yuki"));
        let a = answers.clone();
        i.answer_with(move |_, _| a.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>);
        let chat = i.one_to_one("yuki", "j1").await;
        let key = InstanceKey::new("yuki", "j1");
        let choose = [(
            crate::turn_failed::CHOOSE_LINE.to_string(),
            crate::turn_failed::CHOOSE_HREF.to_string(),
        )];

        for (n, words) in ["hello j1", "are you there?"].into_iter().enumerate() {
            i.says("yuki", chat, words).await;
            let arrived = i.deliver().await;
            i.walk(&arrived).await;
            i.deliver().await;
            let seen = i.texts("yuki", chat).await;
            let told = seen
                .iter()
                .filter(|t| t.contains(crate::turn_failed::NO_AI_LINE))
                .count();
            assert_eq!(told, 1, "after message {}: {seen:?}", n + 1);
            assert!(
                answers.asks().is_empty(),
                "a model was asked: {:?}",
                answers
                    .asks()
                    .iter()
                    .map(|a| &a.message)
                    .collect::<Vec<_>>()
            );
            let lines =
                crate::board::test_lines::open_lines_of(&i.home, &i.accounts, &i.st.registry, &key)
                    .await;
            assert_eq!(lines, choose, "after message {}", n + 1);
        }

        // **Yuki chooses one in Setup**: what Setup records for him.
        crate::providers::ChatProviders::open(&i.home)
            .add(
                &vilago_core::HumanId("yuki".into()),
                "openrouter-yuki",
                crate::providers::Added {
                    kind: "openai-compatible".into(),
                    base_url: "http://127.0.0.1:9/v1".into(),
                    model: "m".into(),
                    backend: None,
                    keyless: true,
                    context: None,
                },
                1,
            )
            .unwrap();
        // **Through the resolver a real turn uses** (j2's review of #2129):
        // this test's scripted runtime answers before it, so it's asked here.
        let cfg = crate::providers::load_config(&i.home).unwrap();
        assert_eq!(
            crate::providers::provider_for(&i.home, &cfg, &i.st, &key)
                .map(|c| c.name)
                .map_err(|e| format!("{e:#}")),
            Ok("openrouter-yuki".to_string()),
            "j1 doesn't run on what Yuki added"
        );
        i.says("yuki", chat, "and now?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        assert!(
            answers
                .asks()
                .iter()
                .any(|a| a.message.contains("and now?")),
            "j1 wasn't asked: {:?}",
            answers
                .asks()
                .iter()
                .map(|a| &a.message)
                .collect::<Vec<_>>()
        );
        let seen = i.texts("yuki", chat).await;
        assert!(
            seen.iter().any(|t| t.contains("hello, Yuki")),
            "the answer didn't reach Yuki: {seen:?}"
        );
    }
}
