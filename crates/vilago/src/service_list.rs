//! **vilago's signed service list, on the harness's side** (#1831): `vilago
//! catalog export` and `verify`, the cached list put in use at a start, and
//! the list fetched from vilago.dev at boot and once a day. What a list is,
//! how it's checked and kept: `vilago_core::ponto::published`.

use anyhow::{bail, Context as _, Result};
use std::future::Future;
use std::path::Path;
use std::time::Duration;
use vilago_core::ponto::published::{self, Pinned, Taken};

/// **Where the list is published**: vilago.dev's Pages project.
pub(crate) const HOST: &str = "vilago.dev";
const LIST_URL: &str = "https://vilago.dev/catalog/v1.json";
const SIGNATURE_URL: &str = "https://vilago.dev/catalog/v1.json.sig";
/// **The install key's OpenSSH signature** (#2112 PR A): read first, then
/// [`SIGNATURE_URL`], Yuki's raw one.
const SSHSIG_URL: &str = "https://vilago.dev/catalog/v1.json.sshsig";
/// The signatures, in the order they're tried.
const SIGNATURE_URLS: [&str; 2] = [SSHSIG_URL, SIGNATURE_URL];
/// **How often it's fetched**: once a day, and at each start.
const EVERY: Duration = Duration::from_secs(24 * 3600);
/// **After a fetch that failed, an hour** (j2's review of #1844): a list
/// and its signature published a moment apart, or a short outage, cost an
/// hour, not a day.
const AGAIN: Duration = Duration::from_secs(3600);
/// The most one fetch waits, for its name and for its answer.
const FETCH_WITHIN: Duration = Duration::from_secs(30);

/// **The list fetched now and once a day** (#1831), on a task of its own,
/// by the harness and never an agent; an hour after one that failed.
/// `false`, and nothing fetched, while no key is pinned or while the
/// install's operator says `[service_list] fetch = false`.
pub(crate) fn fetch_daily(home: &Path, cfg: &crate::config::Config) -> bool {
    // **Never from a test** (#1831): with Yuki's key pinned, every test that
    // boots would reach vilago.dev. Tests drive `fetching` and `fetch_from`
    // with keys and getters of their own.
    if cfg!(test) {
        return false;
    }
    fetching(home, cfg, published::pinned())
}

/// [`fetch_daily`], with the keys it verifies by (#2074 PR 3: any of them).
fn fetching(home: &Path, cfg: &crate::config::Config, keys: Vec<Pinned>) -> bool {
    if !cfg.fetches_the_service_list() || keys.is_empty() {
        return false;
    }
    let home = home.to_path_buf();
    tokio::spawn(async move {
        loop {
            let r = fetch_from(&home, &keys, |url| get_pinned(HOST, url)).await;
            let wait = next_in(&r);
            say(r);
            tokio::time::sleep(wait).await;
        }
    });
    true
}

/// **When the next fetch is**: a day after a list taken or the same one
/// again, an hour after a failure.
fn next_in(r: &Result<Taken>) -> Duration {
    if r.is_ok() {
        EVERY
    } else {
        AGAIN
    }
}

/// **One line for what a fetch did**: a newer list taken, or why the one in
/// use stays. Nothing for the same list again.
fn say(r: Result<Taken>) {
    match r {
        Ok(Taken::New(serial)) => {
            println!("vilago: took vilago.dev's service list, serial {serial}")
        }
        Ok(Taken::Same(_)) => {}
        Err(e) => eprintln!(
            "vilago: vilago.dev's service list isn't taken, so the one in use stays: {e:#}"
        ),
    }
}

/// **The list and a signature, fetched by `get` and taken** if they pass
/// `published::take`: the OpenSSH signature first, then the raw one (#2112
/// PR A), the first that's taken. Otherwise nothing changes, and why each
/// wasn't is said.
async fn fetch_from<G, F>(home: &Path, keys: &[Pinned], get: G) -> Result<Taken>
where
    G: Fn(&'static str) -> F,
    F: Future<Output = Result<Vec<u8>>>,
{
    let list = get(LIST_URL).await.context("the list")?;
    let mut why = Vec::new();
    for url in SIGNATURE_URLS {
        let name = url.rsplit('/').next().unwrap_or(url);
        match get(url).await {
            Ok(signature) => match published::take(home, keys, &list, &signature) {
                Ok(t) => return Ok(t),
                Err(e) => why.push(format!("with {name}: {e:#}")),
            },
            Err(e) => why.push(format!("{name}: {e:#}")),
        }
    }
    bail!("{}", why.join("; "))
}

/// **One file from `host`, at an address checked public** (as #1822's
/// pages are fetched, `ponto_connect::fetch`): the name resolved here, every
/// address public, the request pinned to the one checked, never through a
/// proxy from the environment, no redirect followed, an answer within
/// [`FETCH_WITHIN`], and at most `published::LIST_MAX`.
async fn get_pinned(host: &str, url: &str) -> Result<Vec<u8>> {
    let (status, body) = get_status(host, url).await?;
    if !(200..300).contains(&status) {
        bail!("{url} answered {status}");
    }
    Ok(body)
}

/// **[`get_pinned`], with what it answered**, a refusal included: what the
/// signer tells "none published" (a 404) from "can't see it" by.
async fn get_status(host: &str, url: &str) -> Result<(u16, Vec<u8>)> {
    let addrs: Vec<std::net::SocketAddr> =
        tokio::time::timeout(FETCH_WITHIN, tokio::net::lookup_host((host, 443)))
            .await
            .map_err(|_| anyhow::anyhow!("{host} didn't resolve in time"))?
            .with_context(|| format!("{host} doesn't resolve"))?
            .collect();
    let Some(first) = addrs.first().copied() else {
        bail!("{host} doesn't resolve");
    };
    if let Some(a) = addrs.iter().find(|a| !crate::ponto_connect::public(a.ip())) {
        bail!(
            "{host} is at {}, which isn't on the public internet",
            a.ip()
        );
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .https_only(true)
        .timeout(FETCH_WITHIN)
        .resolve(host, first)
        .user_agent("vilago (its service list)")
        .build()?;
    let mut r = client.get(url).send().await?;
    let status = r.status().as_u16();
    if !r.status().is_success() {
        return Ok((status, Vec::new()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = r.chunk().await? {
        body.extend_from_slice(&chunk);
        if body.len() > published::LIST_MAX {
            bail!("{url} is more than {} bytes", published::LIST_MAX);
        }
    }
    Ok((status, body))
}

/// **vilago.dev's list now, as the signer holds a new one against it**
/// (#2074 PR 3; the plan's section 2).
#[derive(Debug)]
pub(crate) enum Live {
    /// None is published: vilago.dev answered 404.
    None,
    /// Signed by a pinned key, at a schema this build doesn't read: only its
    /// serial counts, as a floor.
    Serial(u64),
    /// Signed by a pinned key, and read.
    List(published::List),
}

/// **vilago.dev's list, fetched now** and verified with `keys`: what it
/// says, or why it can't be seen, in words for the person. Anything but a
/// list that verifies, or a 404, is a reason not to sign.
pub(crate) async fn live_now(keys: &[Pinned]) -> std::result::Result<Live, String> {
    let fetched = async {
        let (status, list) = get_status(HOST, LIST_URL).await?;
        if status == 404 {
            return Ok(None);
        }
        if status != 200 {
            bail!("vilago.dev answered {status} for its list");
        }
        // **Each signature published** (#2112 PR A): the OpenSSH one, then
        // the raw one.
        let mut sigs = Vec::new();
        for url in SIGNATURE_URLS {
            let (status, sig) = get_status(HOST, url).await?;
            if status == 200 {
                sigs.push(sig);
            }
        }
        if sigs.is_empty() {
            bail!("vilago.dev has no signature for its list");
        }
        Ok(Some((list, sigs)))
    };
    match fetched.await {
        Ok(None) => Ok(Live::None),
        Ok(Some((list, sigs))) => live_of(keys, &list, &sigs),
        Err(e) => Err(format!(
            "I can't see vilago.dev's list now ({e:#}), so I can't check against it"
        )),
    }
}

/// **What a fetched list and its signatures say**, as [`live_now`] reads
/// them: the list verifies if any of them does, each by its key's own form.
/// One that doesn't verify is said as such, since it's worth knowing.
pub(crate) fn live_of(
    keys: &[Pinned],
    list: &[u8],
    sigs: &[Vec<u8>],
) -> std::result::Result<Live, String> {
    let mut why = Vec::new();
    if !sigs
        .iter()
        .any(|sig| match published::verify_list(keys, list, sig) {
            Ok(_) => true,
            Err(e) => {
                why.push(format!("{e:#}"));
                false
            }
        })
    {
        return Err(format!(
            "vilago.dev's list doesn't verify with a pinned key ({}): someone should look \
             at what it serves before anything is signed",
            why.join("; ")
        ));
    }
    match published::read(list) {
        Ok(l) => Ok(Live::List(l)),
        Err(_) => match published::head(list) {
            Some((_, serial)) => Ok(Live::Serial(serial)),
            None => Err("vilago.dev's list verifies, but has no serial to read".to_string()),
        },
    }
}

/// **At a start, the cached list in use** where one is kept and the key is
/// pinned; one line when it is, or why a cached list isn't. Nothing while
/// no key is pinned.
pub(crate) fn load_at_start(home: &Path) {
    match published::load(home, &published::pinned()) {
        Ok(Some(serial)) => {
            println!("vilago: the service list in use is the signed one, serial {serial}")
        }
        Ok(None) => {}
        Err(e) => {
            eprintln!("vilago: the cached service list isn't used, so this build's own is: {e:#}")
        }
    }
}

const USAGE: &str = "usage: vilago catalog export [--serial N] [--out FILE]\n       \
                     vilago catalog verify LIST SIGNATURE [--key HEX]\n\
                     (SIGNATURE: v1.json.sshsig, an OpenSSH signature, or v1.json.sig, 64 raw bytes)";

/// **`vilago catalog`**: `export` writes this build's list, for the release
/// step to sign offline and publish; `verify` checks a signed list as the
/// harness would take it, before it's published.
pub(crate) fn catalog_cmd(args: &[String]) -> Result<()> {
    let flag = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .map(|i| args.get(i + 1).cloned().context(USAGE))
            .transpose()
    };
    match args.first().map(String::as_str) {
        Some("export") => {
            let serial = match flag("--serial")? {
                Some(s) => s.parse().context("--serial takes a whole number")?,
                None => published::SERIAL,
            };
            if serial < published::SERIAL {
                bail!(
                    "serial {serial} is below this build's own, {}: no harness would take it",
                    published::SERIAL
                );
            }
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            let bytes = published::export(serial, &now)?;
            match flag("--out")? {
                Some(out) => {
                    std::fs::write(&out, &bytes).with_context(|| format!("write {out}"))?;
                    println!("wrote {out}: serial {serial}, {} bytes", bytes.len());
                }
                None => {
                    use std::io::Write as _;
                    std::io::stdout().write_all(&bytes)?;
                }
            }
            Ok(())
        }
        Some("verify") => {
            let (Some(list), Some(sig)) = (args.get(1), args.get(2)) else {
                bail!("{USAGE}");
            };
            let bytes = std::fs::read(list).with_context(|| format!("read {list}"))?;
            let sig = std::fs::read(sig).with_context(|| format!("read {sig}"))?;
            // **Either file, by its content** (#2112 PR A). A key given with
            // `--key` that this build pins is taken in its pinned form only,
            // as a harness takes it (j2's 1 on #2117); one it doesn't pin,
            // in the form of the signature given.
            let keys = match flag("--key")? {
                Some(hex) => vec![published::given_key(&hex, &sig)?],
                None => published::pinned(),
            };
            if keys.is_empty() {
                bail!("no key is pinned in this build yet: give it with --key");
            }
            let by = published::verify_list(&keys, &bytes, &sig)?;
            // **Which key verified, and in which form** (#2074 PR 3, #2112
            // PR A): Yuki's raw or the install's OpenSSH signature.
            println!(
                "signed by {} ({})",
                published::whose(&keys[by].key).unwrap_or("the key given with --key"),
                keys[by].form.said()
            );
            let l = published::read(&bytes)?;
            published::no_looser_than_built_in(&l)?;
            println!(
                "ok: serial {}, issued {}, {} services and {} local servers",
                l.serial,
                l.issued_at,
                l.entries.len(),
                l.local.len()
            );
            Ok(())
        }
        _ => bail!("{USAGE}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ponto_setup::catalog_facts;
    use ed25519_dalek::{Signer, SigningKey};
    use vilago_core::HumanId;

    /// **A newer list's new entry appears in Setup** (#1831): taken with the
    /// tests' own key, it's in "Connect a service", beside every built-in
    /// one.
    #[test]
    fn a_newer_lists_new_entry_appears_in_setup() {
        let home = vilago_core::test_support::scratch("service-list-setup");
        let yuki = HumanId("yuki".into());
        let before = catalog_facts(&home, &yuki);
        assert!(!before.iter().any(|e| e["id"] == "todo-two"));
        let mut l: published::List = serde_json::from_slice(
            &published::export(published::SERIAL + 1, "2026-11-20T23:00:00Z").unwrap(),
        )
        .unwrap();
        let mut e = l
            .entries
            .iter()
            .find(|e| e.id().as_str() == "todoist")
            .unwrap()
            .clone();
        e.description.id = vilago_core::ponto::Id::parse("todo-two").unwrap();
        e.description.name = "Todo Two".into();
        e.description.placeholder.env = vec!["TODO_TWO_TOKEN".into()];
        l.entries.push(e);
        let bytes = serde_json::to_vec(&l).unwrap();
        let k = SigningKey::from_bytes(&[7; 32]);
        let sig = k.sign(&bytes).to_bytes();
        published::take(&home, &[Pinned::raw(k.verifying_key())], &bytes, &sig).unwrap();
        let after = catalog_facts(&home, &yuki);
        assert_eq!(after.len(), before.len() + 1);
        let two = after
            .iter()
            .find(|e| e["id"] == "todo-two")
            .expect("listed");
        assert_eq!(two["name"], "Todo Two");
        assert_eq!(two["linked"], false);
        published::forget();
    }

    fn signed_newer(serial: u64, k: &SigningKey) -> (Vec<u8>, Vec<u8>) {
        let bytes = published::export(serial, "2026-11-20T23:00:00Z").unwrap();
        let sig = k.sign(&bytes).to_bytes().to_vec();
        (bytes, sig)
    }

    /// `bytes`' OpenSSH signature by `k`, for the service list.
    fn sshsigned(k: &SigningKey, bytes: &[u8]) -> Vec<u8> {
        use vilago_core::sshsig::{armor, signed_data, Purpose};
        let sig = k.sign(&signed_data(Purpose::ServiceList, bytes));
        armor(&k.verifying_key(), Purpose::ServiceList, &sig).into_bytes()
    }

    /// **With vilago.dev unreachable, the built-in list is used** (#1831):
    /// a name that doesn't resolve, through the pinned fetch, and nothing is
    /// kept or put in use.
    #[tokio::test]
    async fn with_vilago_dev_unreachable_the_built_in_list_is_used() {
        let home = vilago_core::test_support::scratch("service-list-offline");
        let k = SigningKey::from_bytes(&[7; 32]);
        let r = tokio::time::timeout(
            FETCH_WITHIN + Duration::from_secs(5),
            fetch_from(&home, &[Pinned::raw(k.verifying_key())], |url| {
                let url = url.replace(HOST, "vilago-dev.invalid");
                async move { get_pinned("vilago-dev.invalid", &url).await }
            }),
        )
        .await
        .expect("within its deadline");
        assert!(r.is_err());
        assert_eq!(published::in_use(), published::SERIAL);
        assert_eq!(
            vilago_core::ponto::catalog::entries(),
            vilago_core::ponto::catalog::built_in()
        );
        assert!(!published::folder(&home).exists(), "nothing kept");
    }

    /// **A fetched list is taken, and a bad one changes nothing**: the list
    /// and its signature, from the two addresses, then one signed by
    /// another key.
    #[tokio::test]
    async fn a_fetched_list_is_taken_and_a_bad_one_changes_nothing() {
        let home = vilago_core::test_support::scratch("service-list-fetched");
        let k = SigningKey::from_bytes(&[7; 32]);
        let (list, sig) = signed_newer(published::SERIAL + 1, &k);
        let asked = std::sync::Mutex::new(Vec::new());
        let got = fetch_from(&home, &[Pinned::raw(k.verifying_key())], |url| {
            asked.lock().unwrap().push(url);
            let b = match url {
                SSHSIG_URL => Err(anyhow::anyhow!("{url} answered 404")),
                SIGNATURE_URL => Ok(sig.clone()),
                _ => Ok(list.clone()),
            };
            async move { b }
        })
        .await
        .unwrap();
        assert_eq!(got, Taken::New(published::SERIAL + 1));
        assert_eq!(
            *asked.lock().unwrap(),
            [LIST_URL, SSHSIG_URL, SIGNATURE_URL]
        );
        let (newer, _) = signed_newer(published::SERIAL + 2, &k);
        let (_, by_another) =
            signed_newer(published::SERIAL + 2, &SigningKey::from_bytes(&[8; 32]));
        let r = fetch_from(&home, &[Pinned::raw(k.verifying_key())], |url| {
            let b = if url == SIGNATURE_URL || url == SSHSIG_URL {
                by_another.clone()
            } else {
                newer.clone()
            };
            async move { Ok::<_, anyhow::Error>(b) }
        })
        .await;
        assert!(r.is_err());
        assert_eq!(published::in_use(), published::SERIAL + 1);
        assert_eq!(
            std::fs::read(published::folder(&home).join(published::LIST)).unwrap(),
            list
        );
        published::forget();
    }

    /// **The install key's OpenSSH signature is read first** (#2112 PR A):
    /// a list it signs is taken from `v1.json.sshsig` alone, and kept as
    /// such. Where the `.sshsig` published is stale, Yuki's `.sig` beside it
    /// is tried, and taken.
    #[tokio::test]
    async fn the_openssh_signature_is_read_first_then_the_raw_one() {
        let home = vilago_core::test_support::scratch("service-list-sshsig");
        let (yuki, install) = (
            SigningKey::from_bytes(&[7; 32]),
            SigningKey::from_bytes(&[9; 32]),
        );
        let keys = [
            Pinned::raw(yuki.verifying_key()),
            Pinned::sshsig(install.verifying_key()),
        ];
        let (list, _) = signed_newer(published::SERIAL + 1, &yuki);
        let by_install = sshsigned(&install, &list);
        let asked = std::sync::Mutex::new(Vec::new());
        let got = fetch_from(&home, &keys, |url| {
            asked.lock().unwrap().push(url);
            let b = if url == SSHSIG_URL {
                by_install.clone()
            } else {
                list.clone()
            };
            async move { Ok::<_, anyhow::Error>(b) }
        })
        .await
        .unwrap();
        assert_eq!(got, Taken::New(published::SERIAL + 1));
        assert_eq!(*asked.lock().unwrap(), [LIST_URL, SSHSIG_URL]);
        assert_eq!(
            std::fs::read(published::folder(&home).join(published::SSHSIG)).unwrap(),
            by_install
        );
        // The next list, signed raw by Yuki; the `.sshsig` still the old one.
        let (newer, by_yuki) = signed_newer(published::SERIAL + 2, &yuki);
        let got = fetch_from(&home, &keys, |url| {
            let b = match url {
                SSHSIG_URL => by_install.clone(),
                SIGNATURE_URL => by_yuki.clone(),
                _ => newer.clone(),
            };
            async move { Ok::<_, anyhow::Error>(b) }
        })
        .await
        .unwrap();
        assert_eq!(got, Taken::New(published::SERIAL + 2));
        // **Each by its own form only**: the install's raw signature isn't.
        let (third, raw_by_install) = signed_newer(published::SERIAL + 3, &install);
        let r = fetch_from(&home, &keys, |url| {
            let b = if url == LIST_URL {
                third.clone()
            } else {
                raw_by_install.clone()
            };
            async move { Ok::<_, anyhow::Error>(b) }
        })
        .await;
        assert!(r.is_err(), "{r:?}");
        assert_eq!(published::in_use(), published::SERIAL + 2);
        // **What the signer reads live**: either signature that verifies.
        assert!(matches!(
            live_of(&keys, &newer, &[by_install.clone(), by_yuki.clone()]),
            Ok(Live::List(_))
        ));
        assert!(live_of(&keys, &newer, &[by_install]).is_err());
        published::forget();
    }

    fn config(toml: &str) -> crate::config::Config {
        toml::from_str(&format!(
            "{toml}\n[providers.local]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n"
        ))
        .unwrap()
    }

    /// **Nothing is fetched while no key is pinned** (#1831): no task, and
    /// no address asked.
    #[tokio::test]
    async fn a_test_never_fetches_and_no_key_fetches_nothing() {
        let home = vilago_core::test_support::scratch("service-list-no-key");
        // **A test never fetches** (#1831): Yuki's key is pinned, and boot's
        // fetch would otherwise reach vilago.dev from every test that boots.
        assert!(!published::pinned().is_empty(), "Yuki's key, pinned");
        assert!(!fetch_daily(&home, &config("")));
        // **No key, no fetch.**
        assert!(!fetching(&home, &config(""), Vec::new()));
        assert!(!published::folder(&home).exists());
    }

    /// **The install's operator can say no** (j2's review of #1844):
    /// `[service_list] fetch = false` fetches nothing, key or none; the
    /// section without it, or none, fetches.
    #[tokio::test]
    async fn the_operator_can_turn_the_fetch_off() {
        let home = vilago_core::test_support::scratch("service-list-off");
        let off = config("[service_list]\nfetch = false");
        assert!(!off.fetches_the_service_list());
        let k = SigningKey::from_bytes(&[7; 32]).verifying_key();
        assert!(
            !fetching(&home, &off, vec![Pinned::raw(k)]),
            "off, with a key"
        );
        assert!(config("").fetches_the_service_list());
        assert!(config("[service_list]").fetches_the_service_list());
        assert!(config("[service_list]\nfetch = true").fetches_the_service_list());
    }

    /// **An hour after a failed fetch, a day after any other** (j2's review
    /// of #1844).
    #[test]
    fn a_failed_fetch_is_tried_again_in_an_hour() {
        assert_eq!(next_in(&Err(anyhow::anyhow!("offline"))), AGAIN);
        assert_eq!(next_in(&Ok(Taken::New(2))), EVERY);
        assert_eq!(next_in(&Ok(Taken::Same(2))), EVERY);
        assert_eq!(AGAIN, Duration::from_secs(3600));
    }

    /// **`vilago catalog export` and `verify`**: the export reads back as
    /// this build's list, and `verify` takes it signed by the key it's given
    /// and refuses it by another.
    #[test]
    fn export_and_verify_on_the_command_line() {
        let dir = vilago_core::test_support::scratch("service-list-cli");
        let out = dir.join("v1.json");
        let s = |v: &str| v.to_string();
        // This build's serial: one below it is refused.
        catalog_cmd(&[
            s("export"),
            s("--serial"),
            published::SERIAL.to_string(),
            s("--out"),
            s(out.to_str().unwrap()),
        ])
        .unwrap();
        let bytes = std::fs::read(&out).unwrap();
        assert_eq!(published::read(&bytes).unwrap().serial, published::SERIAL);
        let k = SigningKey::from_bytes(&[7; 32]);
        let sig = dir.join("v1.json.sig");
        std::fs::write(&sig, k.sign(&bytes).to_bytes()).unwrap();
        let hex = |k: &SigningKey| {
            k.verifying_key()
                .as_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };
        let verify = |key: String| {
            catalog_cmd(&[
                s("verify"),
                s(out.to_str().unwrap()),
                s(sig.to_str().unwrap()),
                s("--key"),
                key,
            ])
        };
        verify(hex(&k)).unwrap();
        assert!(verify(hex(&SigningKey::from_bytes(&[8; 32]))).is_err());
        // **Without --key, the pinned keys** (#1831): the tests' isn't one.
        assert!(catalog_cmd(&[
            s("verify"),
            s(out.to_str().unwrap()),
            s(sig.to_str().unwrap())
        ])
        .is_err());
        // **An OpenSSH signature, by its content** (#2112 PR A): taken with
        // --key in that form; a raw one over it, or another namespace's, not.
        std::fs::write(&sig, sshsigned(&k, &bytes)).unwrap();
        verify(hex(&k)).unwrap();
        assert!(verify(hex(&SigningKey::from_bytes(&[8; 32]))).is_err());
        let as_file = {
            use vilago_core::sshsig::{armor, signed_data, Purpose};
            armor(
                &k.verifying_key(),
                Purpose::File,
                &k.sign(&signed_data(Purpose::File, &bytes)),
            )
        };
        std::fs::write(&sig, as_file).unwrap();
        assert!(verify(hex(&k)).is_err(), "a file signature isn't a list's");
        // **A pinned key, in its pinned form only** (j2's 1 on #2117): Yuki's
        // offline key over an OpenSSH signature, and the install's over 64
        // raw bytes, are refused for their form, as every harness refuses
        // them.
        let (yukis, installs) = (published::KEYS[0].0, published::KEYS[1].0);
        std::fs::write(&sig, sshsigned(&k, &bytes)).unwrap();
        let e = verify(yukis.to_string()).unwrap_err();
        assert!(
            format!("{e:#}").contains("pinned for 64 raw bytes only"),
            "{e:#}"
        );
        std::fs::write(&sig, k.sign(&bytes).to_bytes()).unwrap();
        let e = verify(installs.to_string()).unwrap_err();
        assert!(
            format!("{e:#}").contains("this signature is 64 raw bytes"),
            "{e:#}"
        );
        assert!(catalog_cmd(&[s("export"), s("--serial"), s("0")]).is_err());
    }
}
