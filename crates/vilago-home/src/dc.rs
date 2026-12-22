//! **The harness's door to dc-core** (#685). A module that needs dc-core
//! calls it through here, so that what the harness does with an account is
//! in one file and the rest can be read, and later tested, without one.
//!
//! **No other production file names `deltachat::`**, and the test below
//! fails on one that does. A dc-core type is re-exported here; an operation
//! is a function here, one dc-core call with the same arguments unless its
//! doc says otherwise. Test code may name dc-core directly. How it got here,
//! in stages: #685.

use anyhow::Result;

/// The dc-core types the harness passes around, named through here.
pub use deltachat::accounts::Accounts;
pub use deltachat::calls::WhoCanCallMe;
pub use deltachat::chat::Chat;
pub use deltachat::chat::ChatId;
pub use deltachat::chat::ChatItem;
pub use deltachat::chatlist::Chatlist;
pub use deltachat::config::Config;
pub use deltachat::constants::Blocked;
pub use deltachat::constants::Chattype;
pub use deltachat::constants::DC_GCL_ARCHIVED_ONLY;
pub use deltachat::constants::DC_GCL_NO_SPECIALS;
pub use deltachat::contact::Contact;
pub use deltachat::contact::ContactId;
pub use deltachat::contact::Origin;
pub use deltachat::context::Context;

/// **A test account's address** (dc-core v2.61, upstream `f7c97d8`): a
/// transport with no login -- what dc-core's own test context does. Before
/// v2.61 setting the address made that transport implicitly; it now refuses
/// ("Address does not belong to any transport"). Since v2.66 the first
/// transport is the primary address, and `Config::ConfiguredAddr` is gone, so
/// there is nothing more to set.
#[cfg(any(test, feature = "test-support"))]
pub async fn give_test_address(ctx: &Context, addr: &str) -> Result<()> {
    deltachat::transport::add_pseudo_transport(ctx, addr).await
}
pub use deltachat::download::DownloadState;
pub use deltachat::key::DcKey;
pub use deltachat::message::Message;
pub use deltachat::message::MsgId;
pub use deltachat::message::Viewtype;
pub use deltachat::mimeparser::SystemMessage;
pub use deltachat::webxdc::StatusUpdateSerial;
pub use deltachat::Event;
pub use deltachat::EventEmitter;
pub use deltachat::EventType;

/// **What every send asks first** (#971, #1641): may `ctx` say anything in
/// `chat`? The harness's answer is `floor::may_speak`, which boot registers
/// with [`register_gate`]. This file names no module above it, so it holds
/// the gate rather than calling the floor.
pub type Gate =
    for<'a> fn(
        &'a Context,
        ChatId,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>>;

static GATE: std::sync::OnceLock<Gate> = std::sync::OnceLock::new();

/// **The send gate, registered once, at boot** (#1641). A second call is
/// ignored: there is one gate in a process.
pub fn register_gate(gate: Gate) {
    let _ = GATE.set(gate);
}

/// **`chat` past the registered gate** (#971). **With none registered,
/// every send is refused**, so a path that never registered one cannot send
/// ungated.
async fn gated(ctx: &Context, chat: ChatId) -> Result<()> {
    gated_by(GATE.get().copied(), ctx, chat).await
}

/// [`gated`], with the gate it asks given.
async fn gated_by(gate: Option<Gate>, ctx: &Context, chat: ChatId) -> Result<()> {
    match gate {
        Some(gate) => gate(ctx, chat).await,
        None => anyhow::bail!(
            "nothing is sent: no send gate is registered, and every send asks one \
             whether the chat may be spoken in (#971)"
        ),
    }
}

/// **`chat` as `ctx` holds it.**
pub async fn chat(ctx: &Context, chat: ChatId) -> Result<Chat> {
    Chat::load_from_db(ctx, chat).await
}

/// **`text` sent into `chat`** from `ctx`'s account, unless the chat is
/// silent (`floor::may_speak`, #971).
pub async fn send_text(ctx: &Context, chat: ChatId, text: String) -> Result<MsgId> {
    gated(ctx, chat).await?;
    deltachat::chat::send_text_msg(ctx, chat, text).await
}

/// **`text` sent into `chat` past the gate** (#971 transparency): an
/// envoy's Job, which `envoy_job::show_if_due` sends from inside
/// `floor::may_speak`, after its silence check, so that it goes out
/// before what the envoy was about to say. Every other send is [`send_text`].
pub async fn send_text_ungated(ctx: &Context, chat: ChatId, text: String) -> Result<MsgId> {
    deltachat::chat::send_text_msg(ctx, chat, text).await
}

/// **`msg` sent into `chat`** from `ctx`'s account, unless the chat is
/// silent (`floor::may_speak`, #971).
pub async fn send(ctx: &Context, chat: ChatId, msg: &mut Message) -> Result<MsgId> {
    gated(ctx, chat).await?;
    deltachat::chat::send_msg(ctx, chat, msg).await
}

/// **`ctx`'s own account taken out of `chat`**: it leaves the group. A
/// removed agent's last act (#2214).
pub async fn leave_chat(ctx: &Context, chat: ChatId) -> Result<()> {
    deltachat::chat::remove_contact_from_chat(ctx, chat, ContactId::SELF).await
}

/// **`ids` deleted from `ctx`'s account**, and for everybody in the chat
/// when `for_all` is set and dc-core allows it (its own messages only).
pub async fn delete_messages(ctx: &Context, ids: &[MsgId], for_all: bool) -> Result<()> {
    deltachat::message::delete_msgs_ext(ctx, ids, for_all).await
}

/// **The status updates on the webxdc `msg` past serial `from`**, as
/// dc-core gives them: a JSON array of `{payload, serial, max_serial, …}`.
/// dc-core never prunes this log; a reader keeps its own cursor (#681).
pub async fn webxdc_updates(ctx: &Context, msg: MsgId, from: u32) -> Result<String> {
    ctx.get_webxdc_status_updates(msg, StatusUpdateSerial::new(from))
        .await
}

/// **`update` sent to the webxdc `msg`**: a status update's JSON, which
/// dc-core keeps in the app's log and sends to the chat (#681). Not into a
/// silent chat (`floor::may_speak`, #971).
pub async fn send_webxdc_update(ctx: &Context, msg: MsgId, update: &str) -> Result<()> {
    let chat = deltachat::message::Message::load_from_db(ctx, msg)
        .await?
        .get_chat_id();
    gated(ctx, chat).await?;
    ctx.send_webxdc_status_update(msg, update).await?;
    Ok(())
}

/// **`ids` marked seen** on `ctx`'s account, which sends the read receipts.
pub async fn mark_seen(ctx: &Context, ids: Vec<MsgId>) -> Result<()> {
    deltachat::message::markseen_msgs(ctx, ids).await
}

/// **Whether the person declined a call this account placed** (#935), rather
/// than letting it ring out: dc-core's state of the call's message.
pub async fn call_declined(ctx: &Context, msg: MsgId) -> bool {
    matches!(
        deltachat::calls::call_state(ctx, msg).await,
        Ok(deltachat::calls::CallState::Declined)
    )
}

/// **The ICE servers dc-core hands a call**, as it gives them.
pub async fn ice_servers(ctx: &Context) -> Result<String> {
    deltachat::calls::ice_servers(ctx).await
}

/// **Everything in `chat`, oldest first**: its messages and dc-core's day
/// markers, as dc-core lists them.
pub async fn chat_items(ctx: &Context, chat: ChatId) -> Result<Vec<ChatItem>> {
    deltachat::chat::get_chat_msgs(ctx, chat).await
}

/// **`contact` added to the group `chat`**, unless the group is silent
/// (`floor::may_speak`, #971): dc-core tells the group who joined.
pub async fn add_to_chat(ctx: &Context, chat: ChatId, contact: ContactId) -> Result<()> {
    gated(ctx, chat).await?;
    deltachat::chat::add_contact_to_chat(ctx, chat, contact).await
}

/// **Who is in `chat`**, as `ctx`'s account holds it.
pub async fn members(ctx: &Context, chat: ChatId) -> Result<Vec<ContactId>> {
    deltachat::chat::get_chat_contacts(ctx, chat).await
}

/// **Whether `contact` is in `chat`.**
pub async fn is_in_chat(ctx: &Context, chat: ChatId, contact: ContactId) -> Result<bool> {
    deltachat::chat::is_contact_in_chat(ctx, chat, contact).await
}

/// **A new group named `name`** on `ctx`'s account.
pub async fn create_group(ctx: &Context, name: &str) -> Result<ChatId> {
    deltachat::chat::create_group(ctx, name).await
}

/// **A securejoin link**: to `ctx`'s account, or into `group` when given.
/// dc-core makes a new auth token on every call.
pub async fn securejoin_qr(ctx: &Context, group: Option<ChatId>) -> Result<String> {
    deltachat::securejoin::get_securejoin_qr(ctx, group).await
}

/// **`reaction` sent on `msg`**, unless its chat is silent
/// (`floor::may_speak`, #971).
pub async fn send_reaction(ctx: &Context, msg: MsgId, reaction: &str) -> Result<MsgId> {
    let chat = deltachat::message::Message::load_from_db(ctx, msg)
        .await?
        .get_chat_id();
    gated(ctx, chat).await?;
    deltachat::reaction::send_reaction(ctx, msg, reaction).await
}

/// **`chat`'s picture set to the image at `path`**, unless the chat is
/// silent (`floor::may_speak`, #971): dc-core tells the group.
pub async fn set_chat_image(ctx: &Context, chat: ChatId, path: &str) -> Result<()> {
    gated(ctx, chat).await?;
    deltachat::chat::set_chat_profile_image(ctx, chat, path).await
}

/// **This account's own card**: its vCard, which carries its key.
pub async fn own_card(ctx: &Context) -> Result<String> {
    deltachat::contact::make_vcard(ctx, &[ContactId::SELF]).await
}

/// **`card` imported onto `ctx`**, and the contact it made there: `None`
/// when the import made none, which a caller that needs the contact turns
/// into its own error, and one that does not ignores, as each did before
/// (deploy, reviewing #757).
pub async fn import_card(ctx: &Context, card: &str) -> Result<Option<ContactId>> {
    Ok(deltachat::contact::import_vcard(ctx, card)
        .await?
        .first()
        .copied())
}

/// **`contact`, as `from` holds it, passed on to `to`**: its card, key
/// included, imported there. The contact it made on `to` is returned.
pub async fn pass_on(
    from: &Context,
    contact: ContactId,
    to: &Context,
) -> Result<Option<ContactId>> {
    let card = deltachat::contact::make_vcard(from, &[contact]).await?;
    import_card(to, &card).await
}

/// **Each of `a` and `b` holds the other's card**, so each holds the other's
/// key: what a 1:1 send and a key-contact group member both need, with no
/// handshake. Returns `b` as a contact on `a`, and `a` as a contact on `b`.
pub async fn exchange_cards(
    a: &Context,
    b: &Context,
) -> Result<(Option<ContactId>, Option<ContactId>)> {
    let b_on_a = import_card(a, &own_card(b).await?).await?;
    let a_on_b = import_card(b, &own_card(a).await?).await?;
    Ok((b_on_a, a_on_b))
}

#[cfg(test)]
mod the_door {
    /// **Only this file names `deltachat::`** among the harness's production
    /// files (#685). The list of files not moved yet came down to nothing in
    /// stages; a file that names dc-core now fails here. dc.rs is in the
    /// answer on purpose: a search that read nothing would find nobody, and
    /// pass a test that only asked for nobody else.
    ///
    /// **Named by its crate too** (#1641): the door is `vilago-home`'s now,
    /// so a `dc.rs` anywhere else, or this one back in `vilago`, fails.
    #[test]
    fn only_the_door_names_dc_core() {
        let mut naming: Vec<String> = vilago_core::test_support::production_sources()
            .into_iter()
            // The harness's files, its children's (#1634) and its bottom
            // layer's (#1641).
            .filter(|(p, _)| {
                p.parent().is_some_and(|d| {
                    d.ends_with("vilago/src")
                        || d.ends_with("vilago-sshagent/src")
                        || d.ends_with("vilago-integrations/src")
                        || d.ends_with("vilago-home/src")
                })
            })
            .filter(|(_, t)| t.contains("deltachat::"))
            .filter_map(|(p, _)| {
                let crate_dir = p.parent()?.parent()?.file_name()?;
                Some(format!(
                    "{}/src/{}",
                    crate_dir.to_string_lossy(),
                    p.file_name()?.to_string_lossy()
                ))
            })
            .collect();
        naming.sort();
        assert_eq!(
            naming,
            ["vilago-home/src/dc.rs"],
            "only vilago-home's dc.rs may name deltachat::; call dc-core through it"
        );
    }
}

/// **The send gate** (#971, #1641).
#[cfg(test)]
mod the_send_gate {
    use super::*;

    /// **With no gate registered, a send is refused**, and says why: a path
    /// that forgets to register one sends nothing rather than sending ungated.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_unregistered_gate_refuses_a_send() {
        let (_accounts, ctx) = crate::a_real_dc_core_account::one().await;
        let e = gated_by(None, &ctx, ChatId::new(10)).await.unwrap_err();
        assert!(format!("{e:#}").contains("#971"), "{e:#}");
    }
}
