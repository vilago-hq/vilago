//! **A stand-in person joins an install somewhere else** (#1795): the scan in
//! a cloud install's real run, done without a phone.
//!
//! Given an invite in `VILAGO_JOIN_INVITE` -- from a droplet's
//! `/root/vilago-invite.txt`, say -- a new chatmail account joins it the way a
//! phone's scan does (`join_securejoin`, as `live_first_run` does), and checks
//! what a first run with no AI gives its person (#2123):
//!   - the Vilago app arrives in the chat, with the line that opens Setup
//!     on "Choose your AI";
//!   - the person's first message is answered by the harness, "I need an AI
//!     to think with first", with no model to ask.
//!
//! **Off unless the invite is given**: it spends a chatmail account, on the
//! relay `VILAGO_CHATMAIL` names (else nine.testrun.org), and pairs with
//! whatever install the invite is for.

use std::time::{Duration, Instant};

const CHOOSE: &str = "Choose your AI: tap to open";
const NO_AI: &str =
    "I need an AI to think with first: open Setup in the Vilago app and choose one.";

#[test]
#[ignore = "live: needs VILAGO_JOIN_INVITE (spends a chatmail account)"]
fn a_stand_in_joins_and_is_asked_to_choose_an_ai() {
    let invite = std::env::var("VILAGO_JOIN_INVITE").expect(
        "this live test was run without VILAGO_JOIN_INVITE: set it to an install's invite \
         (spends a chatmail account)",
    );
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    let dir = vilago_core::test_support::scratch_root()
        .join(format!("vilago-join-an-install-{}", std::process::id()));
    let joined = rt.block_on(join(&dir, invite.trim()));
    // **The stand-in's account goes as soon as the join ends**, and its
    // relay password with it (j2, #2150). The scratch root goes at exit
    // too, but not from a run that was killed.
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(e) = joined {
        panic!("{e:#}");
    }
}

async fn join(dir: &std::path::Path, invite: &str) -> anyhow::Result<()> {
    use anyhow::Context as _;
    let _ = std::fs::remove_dir_all(dir);
    let mut accounts = deltachat::accounts::Accounts::new(dir.to_path_buf(), true).await?;
    let id = accounts.add_account().await?;
    let ctx = accounts.get_account(id).context("the account just added")?;
    let relay = std::env::var("VILAGO_CHATMAIL")
        .ok()
        .filter(|d| !d.trim().is_empty())
        .unwrap_or_else(|| "nine.testrun.org".into());
    let body = std::process::Command::new("curl")
        .args(["-sS", "-X", "POST", &format!("https://{relay}/new")])
        .output()?;
    let doc: serde_json::Value = serde_json::from_slice(&body.stdout)
        .with_context(|| String::from_utf8_lossy(&body.stdout).to_string())?;
    let addr = doc["email"].as_str().context("no email")?;
    ctx.set_config(deltachat::config::Config::Addr, Some(addr))
        .await?;
    ctx.set_config(
        deltachat::config::Config::MailPw,
        Some(doc["password"].as_str().context("no password")?),
    )
    .await?;
    ctx.set_config(deltachat::config::Config::Displayname, Some("Yuki"))
        .await?;
    ctx.set_config(deltachat::config::Config::Bot, Some("0"))
        .await?;
    ctx.configure().await.context("configuring the person")?;
    accounts.start_io().await;
    eprintln!("join: the person is {addr}");
    let chat = deltachat::securejoin::join_securejoin(&ctx, invite)
        .await
        .context("join_securejoin")?;
    eprintln!("join: scan accepted, handshake running");

    // **Bounded**: a handshake and a reply are minutes a hop at worst.
    let deadline = Instant::now() + Duration::from_secs(900);
    let (mut board, mut choose, mut said_hello) = (false, false, false);
    loop {
        for item in deltachat::chat::get_chat_msgs(&ctx, chat).await? {
            let deltachat::chat::ChatItem::Message { msg_id } = item else {
                continue;
            };
            let m = deltachat::message::Message::load_from_db(&ctx, msg_id).await?;
            if m.get_viewtype() == deltachat::message::Viewtype::Webxdc {
                board = true;
                let raw = ctx
                    .get_webxdc_status_updates(
                        msg_id,
                        deltachat::webxdc::StatusUpdateSerial::new(0),
                    )
                    .await?;
                let updates: Vec<serde_json::Value> = serde_json::from_str(&raw)?;
                if updates.iter().any(|u| {
                    u["info"].as_str() == Some(CHOOSE)
                        && u["href"].as_str() == Some("index.html#setup")
                }) {
                    choose = true;
                }
            } else if m.get_from_id() != deltachat::contact::ContactId::SELF
                && m.get_text().contains(NO_AI)
            {
                anyhow::ensure!(
                    board && choose,
                    "the line came before the Vilago app and Setup"
                );
                eprintln!(
                    "join: PASSED: the Vilago app, Setup opened on Choose your AI, and the line"
                );
                accounts.stop_io().await;
                return Ok(());
            }
        }
        // **The first message, once Setup is open**: what a person who has
        // joined does next.
        if board && choose && !said_hello {
            let mut m = deltachat::message::Message::new(deltachat::message::Viewtype::Text);
            m.set_text("hello, are you there?".into());
            deltachat::chat::send_msg(&ctx, chat, &mut m).await?;
            said_hello = true;
            eprintln!("join: the Vilago app and Setup's line arrived; said hello");
        }
        if Instant::now() >= deadline {
            accounts.stop_io().await;
            anyhow::bail!(
                "not within 15 minutes: board {board}, choose {choose}, said hello {said_hello}"
            );
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}
