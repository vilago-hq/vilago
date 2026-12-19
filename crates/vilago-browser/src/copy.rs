//! **The harness's own Chrome for Testing** (#1110 LLD §4.3). Each copy is
//! `chrome-<version>` under `<home>/chrome`, fetched and kept current by the
//! harness. It is never an agent's download: an agent can write anything
//! into its own `~/.agent-browser/browsers`, and a program planted there that
//! the harness started would run outside the agent's sandbox, with Chrome's
//! grants.

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// A copy: its version, its folder (granted read and execute), its binary,
/// and when it was downloaded.
#[derive(Debug)]
pub struct Found {
    pub version: String,
    /// `chrome-<version>`, granted read and execute.
    pub dir: PathBuf,
    /// The binary in it.
    pub bin: PathBuf,
    pub downloaded: SystemTime,
}

/// `155.0.8059.84` as numbers, so that 155 sorts above 99. None for
/// anything else.
fn version_key(v: &str) -> Option<Vec<u32>> {
    v.split('.').map(|n| n.parse().ok()).collect()
}

/// **The newest copy, by version** (#1067 §4). It looks for `chrome` in
/// the folder, then for `chrome-linux64/chrome`. A folder whose name is not
/// a version, or that has no binary, is passed over, and so is a link, as a
/// folder or as the binary (#1067's deferred minor): the harness runs what
/// it finds outside every sandbox.
pub fn newest(chromes: &Path) -> Result<Found> {
    let none = || anyhow::anyhow!("there is no Chrome in {} yet", chromes.display());
    let entries = std::fs::read_dir(chromes).map_err(|_| none())?;
    let mut best: Option<(Vec<u32>, String, PathBuf, PathBuf)> = None;
    for e in entries.flatten() {
        let Ok(meta) = std::fs::symlink_metadata(e.path()) else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(version) = name.strip_prefix("chrome-") else {
            continue;
        };
        let Some(key) = version_key(version) else {
            continue;
        };
        let dir = e.path();
        if std::fs::symlink_metadata(dir.join(UNPACKING)).is_ok() {
            continue;
        }
        let Some(bin) = ["chrome", "chrome-linux64/chrome"]
            .iter()
            .map(|b| dir.join(b))
            .find(|b| std::fs::symlink_metadata(b).is_ok_and(|m| m.is_file()))
        else {
            continue;
        };
        if best.as_ref().is_none_or(|(k, ..)| key > *k) {
            best = Some((key, version.to_string(), dir, bin));
        }
    }
    let (_, version, dir, bin) = best.ok_or_else(none)?;
    let downloaded = downloaded_at(&dir)?;
    Ok(Found {
        version,
        dir,
        bin,
        downloaded,
    })
}

/// **When it was downloaded: the older of the folder's creation and
/// modification times** (#1067 §4). [`install_zip`] unpacks into the
/// folder once, so both are the download. The older of
/// the two is used, so touching the folder never makes a Chrome look newer.
fn downloaded_at(dir: &Path) -> Result<SystemTime> {
    let m = std::fs::metadata(dir).with_context(|| format!("read {}", dir.display()))?;
    let modified = m.modified()?;
    Ok(match m.created() {
        Ok(created) => created.min(modified),
        Err(_) => modified,
    })
}

/// **How long a Chrome counts as current without asking** (Yuki,
/// 2026-10-18): 14 days.
pub const FRESH_FOR: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// **Keep it current** (#1067 §4). A Chrome downloaded [`FRESH_FOR`] ago or
/// less is used. An older one is used only while it is still the current
/// Stable or newer, which `stable` says. [`fetch`] does nothing while the
/// Stable is unchanged, so refusing a current copy would leave nothing to
/// fetch until the next release.
pub fn check_fresh(
    found: &Found,
    now: SystemTime,
    stable: impl FnOnce() -> Result<String>,
) -> Result<()> {
    let age = now.duration_since(found.downloaded).unwrap_or_default();
    if age <= FRESH_FOR {
        return Ok(());
    }
    let days = age.as_secs() / 86_400;
    match stable() {
        Ok(v) => match (version_key(&found.version), version_key(&v)) {
            (Some(mine), Some(current)) if mine >= current => Ok(()),
            _ => bail!(
                "this Chrome ({}, downloaded {days} days ago) is older than the current Stable {v}",
                found.version
            ),
        },
        Err(e) => bail!(
            "this Chrome ({}, downloaded {days} days ago) may be out of date, and the \
             current Stable could not be checked ({e:#})",
            found.version
        ),
    }
}

/// Chrome for Testing's list: the one `agent-browser install` reads too.
pub const VERSIONS: &str = "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json";

/// **The current Stable**, from Chrome for Testing's list: asked by the
/// harness, and only for a copy older than [`FRESH_FOR`].
pub fn stable_version() -> Result<String> {
    let client = reqwest::blocking::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(20))
        .build()?;
    let body: serde_json::Value = client.get(VERSIONS).send()?.error_for_status()?.json()?;
    body.pointer("/channels/Stable/version")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .context("the list names no Stable version")
}

/// **The Stable's version and its linux64 zip**, from Chrome for Testing's
/// list. https only.
pub fn stable_download(list: &serde_json::Value) -> Result<(String, String)> {
    let stable = list
        .pointer("/channels/Stable")
        .context("the list names no Stable")?;
    let version = stable["version"]
        .as_str()
        .context("the Stable has no version")?;
    version_key(version).with_context(|| format!("{version:?} is not a version"))?;
    let url = stable
        .pointer("/downloads/chrome")
        .and_then(|d| d.as_array())
        .and_then(|d| d.iter().find(|e| e["platform"] == "linux64"))
        .and_then(|e| e["url"].as_str())
        .context("the Stable has no linux64 Chrome")?;
    if !url.starts_with(DOWNLOADS) {
        bail!("{url} is not Chrome for Testing's own download");
    }
    Ok((version.to_string(), url.to_string()))
}

/// **Where Chrome for Testing's downloads are** (deploy's review of PR 1):
/// nothing the harness runs comes from anywhere else.
const DOWNLOADS: &str = "https://storage.googleapis.com/chrome-for-testing-public/";

/// **What a copy holds while it is unpacked**: [`newest`] passes such a
/// folder over, so a half-unpacked copy is never run.
const UNPACKING: &str = ".unpacking";

/// **Unzip a download into `chrome-<version>`**, marked [`UNPACKING`] until
/// it is whole. It is unpacked where it stays, since nothing but
/// vilago-core's `atomic` renames into place (#356). What a run that stopped
/// part way left there goes first. `/usr/bin/unzip` is the image's
/// (Containerfile), never a program from a folder an agent can write.
pub fn install_zip(zip: &Path, chromes: &Path, version: &str) -> Result<PathBuf> {
    version_key(version).with_context(|| format!("{version:?} is not a version"))?;
    let dest = chromes.join(format!("chrome-{version}"));
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::create_dir_all(&dest).with_context(|| format!("make {}", dest.display()))?;
    let mark = dest.join(UNPACKING);
    std::fs::write(&mark, "").with_context(|| format!("mark {}", dest.display()))?;
    let st = std::process::Command::new("/usr/bin/unzip")
        .arg("-q")
        .arg(zip)
        .arg("-d")
        .arg(&dest)
        .status()
        .context("run unzip")?;
    if !st.success() {
        let _ = std::fs::remove_dir_all(&dest);
        bail!("unzip {} failed: {st}", zip.display());
    }
    std::fs::remove_file(&mark).with_context(|| format!("unmark {}", dest.display()))?;
    Ok(dest)
}

/// **Keep the `keep` newest copies**: a Chrome may be running from the
/// previous one.
pub fn prune(chromes: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(chromes) else {
        return;
    };
    let mut all: Vec<(Vec<u32>, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let key = version_key(name.strip_prefix("chrome-")?)?;
            Some((key, e.path()))
        })
        .collect();
    all.sort();
    let n = all.len().saturating_sub(keep);
    for (_, p) in all.into_iter().take(n) {
        let _ = std::fs::remove_dir_all(p);
    }
}

/// **Fetch the current Stable** into `chromes`, unless it's there. The
/// version is returned.
pub fn fetch(chromes: &Path) -> Result<String> {
    let client = reqwest::blocking::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(600))
        .build()?;
    let list: serde_json::Value = client.get(VERSIONS).send()?.error_for_status()?.json()?;
    let (version, url) = stable_download(&list)?;
    let dest = chromes.join(format!("chrome-{version}"));
    if dest.is_dir() && !dest.join(UNPACKING).exists() {
        return Ok(version);
    }
    std::fs::create_dir_all(chromes)?;
    let zip = chromes.join(format!(".download-{version}.zip"));
    let mut f = std::fs::File::create(&zip)?;
    let got = client
        .get(&url)
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|mut r| r.copy_to(&mut f));
    drop(f);
    if let Err(e) = got {
        let _ = std::fs::remove_file(&zip);
        return Err(e.into());
    }
    let installed = install_zip(&zip, chromes, &version);
    let _ = std::fs::remove_file(&zip);
    installed?;
    prune(chromes, 2);
    Ok(version)
}

/// **What wakes the keeper** (deploy's review of #1131): at most one wake
/// waits, so a run of failed starts -- a full disk, say -- means one fetch
/// at a time, never one per start: kicks during a fetch make one more.
type Kick = std::sync::mpsc::SyncSender<()>;

fn kicks() -> (Kick, std::sync::mpsc::Receiver<()>) {
    std::sync::mpsc::sync_channel(1)
}

/// Wake the keeper, unless a wake already waits.
fn kick(k: &Kick) {
    let _ = k.try_send(());
}

static KICK: std::sync::OnceLock<std::sync::Mutex<Kick>> = std::sync::OnceLock::new();

/// **Keep `chromes` current, on a thread of its own** (LLD §4.3). It checks
/// at boot and every 12 hours, and whenever [`ready`] finds nothing fit. It
/// fetches when there is no copy, or the newest is neither from the last 14
/// days nor the current Stable. One per process; a second call does nothing.
pub fn keep_current(chromes: PathBuf) {
    let (tx, rx) = kicks();
    if KICK.set(std::sync::Mutex::new(tx)).is_err() {
        return;
    }
    std::thread::Builder::new()
        .name("chrome-copy".into())
        .spawn(move || loop {
            let fit = newest(&chromes)
                .and_then(|f| check_fresh(&f, SystemTime::now(), stable_version))
                .is_ok();
            if !fit {
                match fetch(&chromes) {
                    Ok(v) => println!("vilago: Chrome {v} is ready for agents' browsers"),
                    Err(e) => {
                        eprintln!("vilago: Chrome for agents' browsers could not be fetched: {e:#}")
                    }
                }
            }
            let _ = rx.recv_timeout(Duration::from_secs(12 * 3600));
        })
        .expect("start the Chrome copy's thread");
}

/// **The copy to run**, or why not. Something unfit wakes the keeper.
pub fn ready(chromes: &Path) -> Result<Found> {
    let found = newest(chromes)
        .and_then(|f| check_fresh(&f, SystemTime::now(), stable_version).map(|()| f));
    if found.is_err() {
        if let Some(k) = KICK.get() {
            let _ = k.lock().map(|t| kick(&t));
        }
    }
    found.map_err(|e| anyhow::anyhow!("{e:#}. Chrome is being updated; try again in a minute"))
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::{Duration, SystemTime};

    #[test]
    fn the_newest_chrome_is_found_by_version_and_folders_without_one_are_passed_over() {
        let b = vilago_core::test_support::scratch("chrome-find");
        let bin = |dir: &str, rel: &str| {
            let p = b.join(dir).join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "").unwrap();
        };
        bin("chrome-99.0.1.2", "chrome");
        bin("chrome-155.0.8059.84", "chrome-linux64/chrome");
        bin("chrome-beta", "chrome");
        bin("chromium-200.0.0.0", "chrome");
        std::fs::create_dir_all(b.join("chrome-156.0.1.1")).unwrap(); // no binary
        let f = newest(&b).unwrap();
        assert_eq!(f.version, "155.0.8059.84");
        assert_eq!(f.dir, b.join("chrome-155.0.8059.84"));
        assert_eq!(f.bin, b.join("chrome-155.0.8059.84/chrome-linux64/chrome"));
    }

    #[test]
    fn the_download_is_the_older_of_creation_and_modification() {
        let d = vilago_core::test_support::scratch("chrome-age");
        let back = SystemTime::now() - Duration::from_secs(15 * 86_400);
        std::fs::File::open(&d).unwrap().set_modified(back).unwrap();
        let at = downloaded_at(&d).unwrap();
        assert!(
            at <= back + Duration::from_secs(1),
            "{at:?} is newer than {back:?}"
        );
    }

    fn found(version: &str, days_ago: u64, now: SystemTime) -> Found {
        Found {
            version: version.into(),
            dir: PathBuf::from("/b"),
            bin: PathBuf::from("/b/chrome"),
            downloaded: now - Duration::from_secs(days_ago * 86_400),
        }
    }

    #[test]
    fn a_chrome_from_the_last_14_days_is_used_without_asking() {
        let now = SystemTime::now();
        check_fresh(&found("155.0.1.1", 14, now), now, || {
            panic!("asked for the Stable")
        })
        .unwrap();
    }

    #[test]
    fn an_older_chrome_is_used_while_it_is_still_the_stable() {
        let now = SystemTime::now();
        check_fresh(&found("155.0.1.1", 15, now), now, || Ok("155.0.1.1".into())).unwrap();
        check_fresh(&found("156.0.1.1", 15, now), now, || Ok("155.0.1.1".into()))
            .expect("newer than the Stable is not stale");
    }

    #[test]
    fn an_older_chrome_is_refused_once_a_newer_stable_exists() {
        let now = SystemTime::now();
        let e =
            check_fresh(&found("155.0.1.1", 15, now), now, || Ok("156.0.2.2".into())).unwrap_err();
        let e = format!("{e:#}");
        for part in ["155.0.1.1", "15 days ago", "156.0.2.2"] {
            assert!(e.contains(part), "{part:?} missing from: {e}");
        }
    }

    #[test]
    fn an_older_chrome_is_refused_when_the_stable_cannot_be_read() {
        let now = SystemTime::now();
        let e = check_fresh(&found("155.0.1.1", 30, now), now, || bail!("timed out")).unwrap_err();
        let e = format!("{e:#}");
        for part in ["could not be checked", "timed out"] {
            assert!(e.contains(part), "{part:?} missing from: {e}");
        }
    }

    /// **A link is not a copy** (#1067's deferred minor; LLD §4.3): the
    /// harness runs what it finds, outside every sandbox.
    #[test]
    fn a_linked_folder_or_binary_is_passed_over() {
        let b = vilago_core::test_support::scratch("copy-links");
        let real = b.join("real");
        std::fs::create_dir_all(real.join("chrome-linux64")).unwrap();
        std::fs::write(real.join("chrome-linux64/chrome"), "").unwrap();
        std::os::unix::fs::symlink(&real, b.join("chrome-200.0.0.0")).unwrap();
        std::fs::create_dir_all(b.join("chrome-150.0.0.0/chrome-linux64")).unwrap();
        std::os::unix::fs::symlink("/bin/sh", b.join("chrome-150.0.0.0/chrome-linux64/chrome"))
            .unwrap();
        std::fs::create_dir_all(b.join("chrome-100.0.0.0/chrome-linux64")).unwrap();
        std::fs::write(b.join("chrome-100.0.0.0/chrome-linux64/chrome"), "").unwrap();
        assert_eq!(newest(&b).unwrap().version, "100.0.0.0");
    }

    #[test]
    fn the_stable_and_its_linux_zip_are_read_from_the_list() {
        let list = serde_json::json!({"channels": {"Stable": {"version": "155.0.8059.84",
            "downloads": {"chrome": [
                {"platform": "mac-arm64", "url": "https://x/mac.zip"},
                {"platform": "linux64", "url": "https://storage.googleapis.com/chrome-for-testing-public/155.0.8059.84/linux64/chrome-linux64.zip"}]}}}});
        assert_eq!(
            stable_download(&list).unwrap(),
            (
                "155.0.8059.84".to_string(),
                "https://storage.googleapis.com/chrome-for-testing-public/155.0.8059.84/linux64/chrome-linux64.zip".to_string()
            )
        );
        let http = serde_json::json!({"channels": {"Stable": {"version": "1.2.3.4",
            "downloads": {"chrome": [{"platform": "linux64", "url": "http://x/c.zip"}]}}}});
        assert!(stable_download(&http).is_err(), "https only");
        // Only Chrome for Testing's own bucket (deploy's review of PR 1).
        for elsewhere in [
            "https://example.com/chrome-linux64.zip",
            "https://storage.googleapis.com/another-bucket/chrome-linux64.zip",
            "https://storage.googleapis.com.example.com/chrome-for-testing-public/c.zip",
        ] {
            let l = serde_json::json!({"channels": {"Stable": {"version": "1.2.3.4",
                "downloads": {"chrome": [{"platform": "linux64", "url": elsewhere}]}}}});
            assert!(stable_download(&l).is_err(), "{elsewhere}");
        }
        assert!(stable_download(&serde_json::json!({})).is_err());
    }

    /// A stored (uncompressed) zip, built here so the test needs no `zip`.
    fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut c = 0xFFFF_FFFFu32;
            for &b in data {
                c ^= u32::from(b);
                for _ in 0..8 {
                    c = if c & 1 != 0 {
                        (c >> 1) ^ 0xEDB8_8320
                    } else {
                        c >> 1
                    };
                }
            }
            !c
        }
        let (mut out, mut central) = (Vec::new(), Vec::new());
        for (name, data) in entries {
            let (off, crc, n) = (out.len() as u32, crc32(data), data.len() as u32);
            out.extend(0x0403_4b50u32.to_le_bytes());
            for v in [20u16, 0, 0, 0, 0] {
                out.extend(v.to_le_bytes());
            }
            for v in [crc, n, n] {
                out.extend(v.to_le_bytes());
            }
            out.extend((name.len() as u16).to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend(name.as_bytes());
            out.extend(*data);
            central.extend(0x0201_4b50u32.to_le_bytes());
            for v in [0x0314u16, 20, 0, 0, 0, 0] {
                central.extend(v.to_le_bytes());
            }
            for v in [crc, n, n] {
                central.extend(v.to_le_bytes());
            }
            for v in [name.len() as u16, 0, 0, 0, 0] {
                central.extend(v.to_le_bytes());
            }
            central.extend((0o100755u32 << 16).to_le_bytes());
            central.extend(off.to_le_bytes());
            central.extend(name.as_bytes());
        }
        let (cd_off, cd_len) = (out.len() as u32, central.len() as u32);
        out.extend(&central);
        out.extend(0x0605_4b50u32.to_le_bytes());
        for v in [0u16, 0, entries.len() as u16, entries.len() as u16] {
            out.extend(v.to_le_bytes());
        }
        out.extend(cd_len.to_le_bytes());
        out.extend(cd_off.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out
    }

    /// **A copy still marked as unpacking is passed over, and unpacked
    /// again** (the gate, #356: nothing but vilago-core's `atomic` renames
    /// into place, so the copy is unpacked where it stays, marked until
    /// whole).
    #[test]
    fn a_copy_still_being_unpacked_is_passed_over_and_unpacked_again() {
        let b = vilago_core::test_support::scratch("copy-unpacking");
        for v in ["154.0.1.2", "155.0.8059.84"] {
            let d = b.join(format!("chrome-{v}/chrome-linux64"));
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("chrome"), "").unwrap();
        }
        std::fs::write(b.join("chrome-155.0.8059.84/.unpacking"), "").unwrap();
        assert_eq!(newest(&b).unwrap().version, "154.0.1.2");
        let zip = b.join("c.zip");
        std::fs::write(
            &zip,
            stored_zip(&[("chrome-linux64/chrome", b"#!/bin/sh\n")]),
        )
        .unwrap();
        install_zip(&zip, &b, "155.0.8059.84").unwrap();
        assert_eq!(newest(&b).unwrap().version, "155.0.8059.84");
        assert!(!b.join("chrome-155.0.8059.84/.unpacking").exists());
    }

    #[test]
    fn a_zip_is_installed_whole_under_its_version_and_found() {
        let b = vilago_core::test_support::scratch("copy-install");
        let zip = b.join("c.zip");
        std::fs::write(
            &zip,
            stored_zip(&[("chrome-linux64/chrome", b"#!/bin/sh\n")]),
        )
        .unwrap();
        let dir = install_zip(&zip, &b, "155.0.8059.84").unwrap();
        assert_eq!(dir, b.join("chrome-155.0.8059.84"));
        let f = newest(&b).unwrap();
        assert_eq!(f.bin, b.join("chrome-155.0.8059.84/chrome-linux64/chrome"));
        assert!(!dir.join(UNPACKING).exists());
        assert!(
            install_zip(&zip, &b, "../x").is_err(),
            "a version, or nothing"
        );
    }

    #[test]
    fn with_no_copy_the_agent_is_told_its_being_updated() {
        let b = vilago_core::test_support::scratch("copy-none");
        let e = format!("{:#}", ready(&b).unwrap_err());
        assert!(e.contains("being updated"), "{e}");
    }

    #[test]
    fn only_the_two_newest_copies_are_kept() {
        let b = vilago_core::test_support::scratch("copy-prune");
        for v in ["1.0.0.0", "3.0.0.0", "2.0.0.0"] {
            std::fs::create_dir_all(b.join(format!("chrome-{v}/chrome-linux64"))).unwrap();
        }
        prune(&b, 2);
        assert!(!b.join("chrome-1.0.0.0").exists());
        assert!(b.join("chrome-2.0.0.0").exists() && b.join("chrome-3.0.0.0").exists());
    }

    /// **A run of failed starts wakes the keeper once** (deploy's review of
    /// #1131): on a full disk each start fails, and each kick would have
    /// fetched Chrome again.
    #[test]
    fn many_kicks_wake_the_keeper_once() {
        let (tx, rx) = kicks();
        for _ in 0..5 {
            kick(&tx);
        }
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_err(), "one wake, however many kicks");
    }
}
