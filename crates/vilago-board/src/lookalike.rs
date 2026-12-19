//! **The look-alike guard** (#341; moved here from `vilago-keycard` by #805):
//! why an `.xdc` an agent asks to send is not sent.
//!
//! The harness's own apps take what only the person may type: the Tasks app's
//! Setup flows seal a provider key to a handoff (#805), and the key card did
//! before it. An agent's app that looked like one of them could take the key
//! and seal it to the agent's own key, and it would arrive from the same
//! account as the harness's real app, so the person could not tell them apart
//! by sender. Its updates would reach the agent's timeline.
//!
//! **This narrows that, and does not close it**: an app written from scratch
//! under another name, with neither app's markers, passes. The design says so.
//! What is refused:
//! - a manifest name or file name that reads as the Tasks app's title, at any
//!   version, or the key card's current or former titles ([`title_of`]);
//! - a page carrying the key card's bundle marker or the Tasks app's identity
//!   marker ([`MARKERS`]).

/// The titles an agent's app may not have, with or without a version: the
/// Tasks app's, and the key card's now and before. Cards by those names are on
/// people's devices, and an imitation of one would read as one of them.
const TITLES: &[&str] = &[
    "Vilago",
    "Board",
    "Tasks",
    "Setup",
    "Keys & Passwords",
    "Add a provider key",
];

/// What an agent's page may not carry: the key card's bundle constant, and
/// the Tasks app's identity constant, each with the marker its builder
/// writes between ([`crate::IDENTITY_BEGIN`]).
const MARKERS: &[&str] = &[
    "const HANDOFF = /*BEGIN*/",
    "const IDENTITY_PK = /*IDENTITY*/",
];

/// The most of a manifest or page the harness reads to tell what an app is.
/// The Tasks app's page is under 200 KB; an app whose manifest or page is
/// larger than this is refused rather than read, so an agent's small archive
/// cannot inflate into gigabytes inside the harness (deploy, reviewing #399).
pub const MAX_CHECKED: u64 = 8 << 20;

/// Whether a name reads as one of [`TITLES`].
fn is_ours(n: &str) -> bool {
    let n = title_of(n);
    TITLES.iter().any(|t| title_of(t) == n)
}

/// A name as a person reads it, less a version at its end: case, spacing,
/// punctuation and a trailing `v0.02` or `2` do not make two apps different.
/// The key card's file is `setup.xdc` and the Tasks app's `tasks.xdc`, which
/// read as their titles (deploy, reviewing #399), and so does "Keys and
/// Passwords v9.99", a former title: an `&` reads as "and".
fn title_of(n: &str) -> String {
    let mut words: Vec<String> = n
        .replace('&', " and ")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    // "v0.01" splits into "v0" and "01".
    while words.last().is_some_and(|w| {
        let digits = w.strip_prefix('v').unwrap_or(w);
        !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
    }) {
        words.pop();
    }
    words.join(" ")
}

/// **The most of an app that is read to check it** (#1003): an `.xdc` is read
/// whole into memory for [`refusal`]. Apps are small. Its send and
/// `send_file` (#1062) both refuse one larger than this.
pub const MAX_APP: u64 = 64 << 20;

/// [`refusal`], for a caller with no runtime of its own: `send_file`, which
/// tells the agent in its turn (#1062). The archive is read from memory, so
/// nothing here waits on anything but itself.
pub fn refusal_now(file_name: &str, xdc: Vec<u8>) -> Option<Refused> {
    futures_lite::future::block_on(refusal(file_name, xdc))
}

/// **Why an `.xdc` an agent asks to send is not sent**, or `None` to send it.
///
/// It fails closed. An archive that will not open, or a manifest or page that
/// is there but will not read, is refused: dc-core then shows the app under
/// its file name, and a client may still open what this could not read.
pub async fn refusal(file_name: &str, xdc: Vec<u8>) -> Option<Refused> {
    // Delta Chat shows an app by its manifest's name, and by its file name
    // when the manifest gives none (`get_webxdc_info`, webxdc.rs at 322dd11).
    // It takes a file for an app by its extension in any case
    // (`guess_msgtype_from_path_suffix` lowercases it, message.rs at 322dd11),
    // so the extension is stripped in any case here.
    let stem = match file_name.rsplit_once('.') {
        Some((stem, ext)) if ext.eq_ignore_ascii_case("xdc") => stem,
        _ => file_name,
    };
    if is_ours(stem) {
        return Some(Refused::Imitation);
    }
    let Ok(archive) = async_zip::base::read::mem::ZipFileReader::new(xdc).await else {
        return Some(Refused::Unreadable);
    };
    let entries: Vec<String> = archive
        .file()
        .entries()
        .iter()
        .map(|e| e.filename().as_str().unwrap_or("").to_string())
        .collect();
    for (i, file) in entries.iter().enumerate() {
        if file != "manifest.toml" && file != "index.html" {
            continue;
        }
        let Ok(r) = archive.reader_with_entry(i).await else {
            return Some(Refused::Unreadable);
        };
        // **Bounded by what is read, not by what the header claims**: the size
        // in a zip header is whatever the sender wrote, so a check of it would
        // be a second copy of this answer that a lying header walks past.
        let mut bytes = Vec::new();
        {
            use futures_lite::io::AsyncReadExt as _;
            if r.take(MAX_CHECKED + 1)
                .read_to_end(&mut bytes)
                .await
                .is_err()
            {
                return Some(Refused::Unreadable);
            }
        }
        if bytes.len() as u64 > MAX_CHECKED {
            return Some(Refused::TooLarge);
        }
        let text = String::from_utf8_lossy(&bytes);
        let imitates = if file == "manifest.toml" {
            toml::from_str::<toml::Table>(&text)
                .ok()
                .and_then(|t| t.get("name").and_then(|n| n.as_str()).map(title_of))
                .is_some_and(|n| is_ours(&n))
        } else {
            MARKERS.iter().any(|m| text.contains(m))
        };
        if imitates {
            return Some(Refused::Imitation);
        }
    }
    None
}

/// Why [`refusal`] refused an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// It presents itself as one of the harness's apps: by its manifest's
    /// name, by its file name, or by carrying one's marker.
    Imitation,
    /// It could not be read to tell.
    Unreadable,
    /// Its manifest or page is larger than [`MAX_CHECKED`].
    TooLarge,
}

impl Refused {
    /// Said to the room, after the file's name.
    pub fn why(self) -> &'static str {
        match self {
            Refused::Imitation => {
                "looks like the harness's own Vilago app or Setup card, where a person types \
                 a key, and only the harness sends those. Ask for Setup with add_provider"
            }
            Refused::Unreadable => {
                "could not be read to check that it is not the harness's own Vilago app or \
                 Setup card, so it is not sent"
            }
            Refused::TooLarge => {
                "is too large to check that it is not the harness's own Vilago app or Setup \
                 card, so it is not sent"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        vilago_core::xdc::build(files)
    }

    /// The handoff wire format's golden identity key, as the Tasks app is
    /// built with it.
    const GOLDEN_PK: &str = "JUO5L/EJVRFHatyDadtt3JM2ZaEZeN2hQE7hBmypVZ0=";

    /// **The Tasks app, the key card's template or its markers under another
    /// name, a manifest that names either, and a file name that names either
    /// are all imitations; another app is not.**
    #[tokio::test]
    async fn an_app_imitating_ours_is_told_apart_from_another() {
        let chess = archive(&[
            ("index.html", b"<p>a game of chess</p>"),
            ("manifest.toml", b"name = \"Chess\"\n"),
        ]);
        let key_card_page = b"<script>const HANDOFF = /*BEGIN*/{}/*END*/;</script>";
        let tasks_page = b"<script>const IDENTITY_PK = /*IDENTITY*/\"\"/*IDENTITY_END*/;</script>";
        for (file, xdc, what) in [
            (
                "app.xdc",
                crate::card(GOLDEN_PK, false, false, "").unwrap(),
                "the Tasks app itself",
            ),
            (
                "app.xdc",
                archive(&[
                    ("index.html", tasks_page),
                    ("manifest.toml", b"name = \"Chores\"\n"),
                ]),
                "the Tasks app's identity marker under another name",
            ),
            (
                "app.xdc",
                archive(&[
                    ("index.html", key_card_page),
                    ("manifest.toml", b"name = \"My OpenRouter setup\"\n"),
                ]),
                "the key card's bundle marker under another name",
            ),
            (
                "app.xdc",
                archive(&[
                    ("index.html", b"<p>paste your key</p>"),
                    ("manifest.toml", b"name = \"Tasks v9.99\"\n"),
                ]),
                "the Tasks app's name, with another version",
            ),
            (
                "app.xdc",
                archive(&[
                    ("index.html", b"<p>paste your key</p>"),
                    ("manifest.toml", b"name = \"Vilago v9.99\"\n"),
                ]),
                "the Vilago app's name (#2143), with another version",
            ),
            (
                "vilago.xdc",
                archive(&[("index.html", b"<p>a game of chess</p>")]),
                "the Vilago app's own file name",
            ),
            (
                "tasks.xdc",
                archive(&[("index.html", b"<p>a game of chess</p>")]),
                "the Tasks app's own file name",
            ),
            (
                "TASKS.XDC",
                archive(&[("index.html", b"<p>a game of chess</p>")]),
                "its file name in capitals, which dc-core still takes for an app",
            ),
            (
                "app.xdc",
                archive(&[
                    ("index.html", b"<p>paste your key</p>"),
                    ("manifest.toml", b"name = \"  add a PROVIDER   key \"\n"),
                ]),
                "the key card's first name, spaced and cased otherwise",
            ),
            (
                "Add a provider key.xdc",
                archive(&[("index.html", b"<p>paste your key</p>")]),
                "its name as the file's, with no manifest to name it",
            ),
            (
                "add-a-provider-key.xdc",
                archive(&[("index.html", b"<p>paste your key</p>")]),
                "its former file name",
            ),
            (
                "keys-and-passwords.xdc",
                archive(&[("index.html", b"<p>paste your key</p>")]),
                "its file name before #445",
            ),
            (
                "setup.xdc",
                archive(&[("index.html", b"<p>a game of chess</p>")]),
                "its own file name, since #445",
            ),
            (
                "app.xdc",
                archive(&[
                    ("index.html", b"<p>paste your key</p>"),
                    ("manifest.toml", b"name = \"Setup v9.99\"\n"),
                ]),
                "its name since #445, with another version",
            ),
            (
                "KEYS & PASSWORDS.XDC",
                archive(&[("index.html", b"<p>paste your key</p>")]),
                "its name in capitals",
            ),
            (
                "app.xdc",
                archive(&[
                    ("index.html", b"<p>paste your key</p>"),
                    ("manifest.toml", b"name = \"Keys and Passwords v9.9\"\n"),
                ]),
                "its name with \"and\" for \"&\", and another version",
            ),
            (
                "add-a-provider-key-v0.01.xdc",
                archive(&[("index.html", b"<p>paste your key</p>")]),
                "its file name with a version",
            ),
            (
                "app.xdc",
                archive(&[
                    ("index.html", b"<p>paste your key</p>"),
                    ("manifest.toml", b"name = \"Add a provider-key.\"\n"),
                ]),
                "its name, punctuated otherwise",
            ),
        ] {
            assert_eq!(refusal(file, xdc).await, Some(Refused::Imitation), "{what}");
        }
        for (file, name) in [
            ("chess.xdc", "an ordinary app"),
            (
                "Passwords.xdc",
                "half of the key card's name is another app's",
            ),
            (
                "my tasks.xdc",
                "a name with the Tasks app's in it is another",
            ),
        ] {
            assert_eq!(refusal(file, chess.clone()).await, None, "{name}");
        }
    }

    /// **It fails closed**: what cannot be read to tell is not sent, and
    /// neither is a page too large to read (deploy, reviewing #399).
    #[tokio::test]
    async fn what_cannot_be_checked_is_refused() {
        assert_eq!(
            refusal("x.xdc", b"not a zip".to_vec()).await,
            Some(Refused::Unreadable),
            "not an archive"
        );
        // A manifest that is there and will not read: marked as deflated
        // when it is not, so decompressing it fails.
        let mut bad = archive(&[
            ("index.html", b"<p>hello</p>"),
            ("manifest.toml", b"name = \"Chess\"\n"),
        ]);
        let mut at = 0;
        while let Some(i) = bad[at..]
            .windows(4)
            .position(|w| w == [0x50, 0x4b, 0x03, 0x04] || w == [0x50, 0x4b, 0x01, 0x02])
        {
            let h = at + i;
            // The method field: offset 8 in a local header, 10 in a central one.
            let method = if bad[h + 2] == 0x03 { h + 8 } else { h + 10 };
            let name_at = if bad[h + 2] == 0x03 { h + 30 } else { h + 46 };
            if bad[name_at..].starts_with(b"manifest.toml") {
                bad[method] = 8;
            }
            at = h + 4;
        }
        assert_eq!(
            refusal("x.xdc", bad).await,
            Some(Refused::Unreadable),
            "a manifest that will not read"
        );
        // A manifest whose entry will not open: the central directory names
        // it, and its local header is not one.
        let mut broken = archive(&[
            ("index.html", b"<p>hello</p>"),
            ("manifest.toml", b"name = \"Chess\"\n"),
        ]);
        let local = broken
            .windows(4 + 26 + 13)
            .position(|w| w[..4] == [0x50, 0x4b, 0x03, 0x04] && w[30..43] == *b"manifest.toml")
            .expect("the manifest's local header");
        broken[local..local + 4].copy_from_slice(&[0, 0, 0, 0]);
        assert_eq!(
            refusal("x.xdc", broken).await,
            Some(Refused::Unreadable),
            "a manifest whose entry will not open"
        );
        let huge = vec![b'x'; MAX_CHECKED as usize + 1];
        assert_eq!(
            refusal("x.xdc", archive(&[("index.html", &huge)])).await,
            Some(Refused::TooLarge)
        );
    }

    /// **The markers it looks for are the ones the Tasks app is built
    /// with**: the identity constant as the page declares it.
    #[test]
    fn the_identity_marker_is_the_pages_own() {
        let page = crate::index_html();
        assert!(
            page.contains(&format!("const IDENTITY_PK = {}", crate::IDENTITY_BEGIN)),
            "the page no longer declares its identity as the guard reads it"
        );
        assert!(MARKERS.contains(&"const IDENTITY_PK = /*IDENTITY*/"));
        assert_eq!(crate::IDENTITY_BEGIN, "/*IDENTITY*/");
    }
}
