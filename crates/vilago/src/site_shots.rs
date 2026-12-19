//! **Pictures of where a website login got to** (Yuki, 2026-11-24: "It would
//! be good for the agent to show a screen shot after login as a progress
//! indicator. Or a failed state if it failed."): when `site_login`'s `keep`
//! keeps a session, the page the login reached; when a login fails, the
//! screen it stopped on, with why. Posted from the main loop, as a code's
//! ask is ([`crate::typed_codes::nudge`]).
//!
//! - **In the person's own one-to-one with the agent alone**, from the
//!   agent's account. A page can show private details, a patient portal's
//!   say, so never in a group: there, the agent says only a line (`keep`'s
//!   and `failed`'s answers tell it to).
//! - **Sent by the harness, and seen by no agent.** The picture is in memory
//!   until it's posted, and dropped an hour after it was taken if it can't
//!   be. It's never written to a note, a log, the timeline or memory: the
//!   message is its only copy.
//! - **No picture, a line**: when the browser gives none, the words go
//!   alone.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use vilago_core::InstanceKey;
use vilago_home::here::Here;

/// **A picture owed to a person's one-to-one with the agent `key`.**
struct Shot {
    home: PathBuf,
    key: InstanceKey,
    picture: Option<Vec<u8>>,
    words: String,
    /// When it was taken, in Unix seconds: one not posted an hour later is
    /// dropped.
    at: u64,
}

/// How long a picture not yet posted is kept, in seconds.
const KEPT: u64 = 3600;

/// **What's owed, per install**, as `typed_codes`' registry is.
#[derive(Default)]
struct Shots(Mutex<Vec<Shot>>);

fn shots(home: &Path) -> std::sync::MutexGuard<'static, Vec<Shot>> {
    vilago_core::install::Install::of(home)
        .get::<Shots>()
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// **What a login came to**, in the person's words: the site, whether it
/// worked, and why not.
pub(crate) fn words(site: &str, why: Option<&str>, pictured: bool) -> String {
    match (why, pictured) {
        (None, true) => format!("Logged in to {site}. This is the page it reached."),
        (None, false) => format!("Logged in to {site}."),
        (Some(why), true) => {
            format!("The login to {site} didn't go through: {why}. This is where it stopped.")
        }
        (Some(why), false) => format!("The login to {site} didn't go through: {why}."),
    }
}

/// **A picture owed to `key`'s person**, with `words`: posted from the main
/// loop.
pub(crate) fn owe(home: &Path, key: &InstanceKey, picture: Option<Vec<u8>>, words: String) {
    shots(home).push(Shot {
        home: home.to_path_buf(),
        key: key.clone(),
        picture,
        words,
        at: vilago_core::now(),
    });
    crate::typed_codes::nudge();
}

/// **What's owed in `home`**, for a test: each one's agent, words and
/// picture's size.
#[cfg(test)]
pub(crate) fn owed(home: &Path) -> Vec<(InstanceKey, String, Option<usize>)> {
    shots(home)
        .iter()
        .filter(|s| s.home == home)
        .map(|s| {
            (
                s.key.clone(),
                s.words.clone(),
                s.picture.as_ref().map(Vec::len),
            )
        })
        .collect()
}

/// **What's owed, posted** in each person's own one-to-one with the agent,
/// from the main loop. One whose post fails stays owed, and is tried again
/// on the next nudge or tick, till it's an hour old.
pub(crate) async fn post_owed(at: Here<'_>) {
    let home = at.home();
    let now = vilago_core::now();
    let mine: Vec<Shot> = {
        let mut all = shots(home);
        all.retain(|s| s.home != home || s.at + KEPT > now);
        let (mine, rest): (Vec<Shot>, Vec<Shot>) = std::mem::take(&mut *all)
            .into_iter()
            .partition(|s| s.home == home);
        *all = rest;
        mine
    };
    for s in mine {
        if let Err(e) = post(Here::new(home, at.accounts(), at.state()), &s).await {
            eprintln!(
                "vilago: {}'s picture of a website login wasn't posted, and is tried again: {e:#}",
                s.key
            );
            shots(home).push(s);
        }
    }
}

/// **One picture, in the person's own one-to-one with its agent**, from the
/// agent's account.
async fn post(at: Here<'_>, s: &Shot) -> anyhow::Result<()> {
    use anyhow::Context as _;
    let (accounts, st) = (at.accounts(), at.state());
    let seat = crate::rooms::seat_of(&st.registry, &s.key)
        .context("the agent has no one-to-one with its person")?;
    anyhow::ensure!(
        st.registry
            .is_own_one_to_one(&crate::board::card_conv(&st.registry, &seat), &s.key),
        "its seat isn't the person's own one-to-one"
    );
    let inst = st
        .registry
        .instances
        .iter()
        .find(|i| i.key() == s.key)
        .context("the agent isn't here")?;
    let ctx = accounts
        .get(&inst.account)
        .context("the agent's account isn't open")?;
    let chat = crate::rooms::open_seat(ctx, &st.registry, &s.key).await?;
    match &s.picture {
        Some(jpeg) => {
            let mut msg = crate::dc::Message::new(crate::dc::Viewtype::Image);
            msg.set_file_from_bytes(ctx, "login.jpg", jpeg, Some("image/jpeg"))?;
            msg.set_text(s.words.clone());
            crate::dc::send(ctx, chat, &mut msg).await?;
        }
        None => {
            crate::dc::send_text(ctx, chat, s.words.clone()).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hermetic::Install;

    /// **What a login came to, in words**: the site, and why not.
    #[test]
    fn what_a_login_came_to() {
        assert_eq!(
            words("portal.example.org", None, true),
            "Logged in to portal.example.org. This is the page it reached."
        );
        assert_eq!(
            words("portal.example.org", Some("the site asked for a code that never came"), true),
            "The login to portal.example.org didn't go through: the site asked for a code that never came. This is where it stopped."
        );
        assert_eq!(words("a.example", None, false), "Logged in to a.example.");
    }

    /// **A picture goes to the person's own one-to-one with the agent, once**,
    /// with its words; one with no picture goes as words alone; and an
    /// agent with no one-to-one leaves its picture owed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_picture_goes_to_the_persons_own_one_to_one_once() {
        let i = Install::new("site-shots", &[("yuki", &["g7"])]).await;
        let key = InstanceKey::new("yuki", "g7");
        let dm = i.one_to_one("yuki", "g7").await;
        let jpeg = vec![
            0xff, 0xd8, 0xff, 0xe0, 0, 0x10, b'J', b'F', b'I', b'F', 0, 1, 1,
        ];
        owe(&i.home, &key, Some(jpeg), words("a.example", None, true));
        owe(
            &i.home,
            &key,
            None,
            words("b.example", Some("no code came"), false),
        );
        let nobody = InstanceKey::new("yuki", "nobody");
        owe(&i.home, &nobody, None, words("c.example", None, false));
        post_owed(Here::new(&i.home, &i.accounts, &i.st)).await;
        i.deliver().await;
        let said = i.texts("yuki", dm).await;
        assert!(
            said.iter()
                .any(|t| t == "Logged in to a.example. This is the page it reached."),
            "{said:?}"
        );
        assert!(
            said.iter()
                .any(|t| t == "The login to b.example didn't go through: no code came."),
            "{said:?}"
        );
        let left = owed(&i.home);
        assert_eq!(left.len(), 1, "{left:?}");
        assert_eq!(left[0].0, nobody);
        post_owed(Here::new(&i.home, &i.accounts, &i.st)).await;
        i.deliver().await;
        assert_eq!(i.texts("yuki", dm).await, said, "posted twice");
    }
}
