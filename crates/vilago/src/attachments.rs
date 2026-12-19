//! The copy of a file sent in chat, put where the agent can read it (#832).
//!
//! The design is `docs/designs/2026-10-06-attachments-in-lld.md`; the types
//! that need no dc-core live in [`vilago_core::attach`]. What lives here:
//!
//! - [`copyable`] — whether THIS account should copy this message: the bytes
//!   are here and it is a file that is not the board card. Not a readiness.
//! - [`copy_once`] — one copy per claim key, process-wide, single-flight.
//!   The entry is removed when the copy finishes, so a failure is never
//!   cached and a later caller retries.
//! - [`copy_in`] — the copy itself, through handles on the conversation
//!   folder, in `spawn_blocking` off the async workers.
//!
//! Everything here is best-effort by design: a copy that fails is a mention
//! that says why, never a message that is lost.

use crate::dc::{DownloadState, Message, Viewtype};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::OnceCell;
use vilago_core::attach::{safe_name, Copied};
use vilago_core::ids::ConvId;

/// **The caps** (`[attachments]` in `config.toml`, LLD §5).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    /// The most a copy may be, in MiB. 0 turns copying off.
    pub(crate) max_mib: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { max_mib: 50 }
    }
}

impl Limits {
    pub(crate) fn from_config(cfg: &crate::config::Config) -> Limits {
        Limits {
            max_mib: cfg.attachments.max_mib,
        }
    }

    /// The limits in the install's `config.toml`. A config that will not load
    /// is the operator's to fix and is reported elsewhere; it must not lose a
    /// message, so the defaults stand in.
    pub(crate) fn load(home: &Path) -> Limits {
        crate::providers::load_config(home)
            .map(|c| Limits::from_config(&c))
            .unwrap_or_default()
    }

    /// `Some` when copying is turned off.
    fn refusal(&self) -> Option<Copied> {
        (self.max_mib == 0).then(|| Copied::NotCopied {
            reason: "copying attachments is turned off on this install".into(),
        })
    }

    fn max_bytes(&self) -> u64 {
        self.max_mib.saturating_mul(1024 * 1024)
    }
}

/// **Whether this account should copy this message's file** (LLD §4).
///
/// `download_state() == Done && has_file()`, not a readiness: a downloaded
/// voice note is `AwaitingTranscription` until its transcript is in hand,
/// and the copy must not wait for words that may never come (deploy review
/// P1-a; since #883 an audio file is `Ready` once here, and a voice note with
/// no transcript is `Degraded`, not held).
///
/// `has_file()` drops Call, Text and Unknown, which have no file. Stickers are
/// left out as noise. Of the webxdc apps, only the BOARD CARD is left out:
/// any other `.xdc` a person sends is copied for review (Yuki, #t297).
pub(crate) async fn copyable(ctx: &crate::dc::Context, msg: &Message) -> bool {
    msg.download_state() == DownloadState::Done
        && msg.get_viewtype().has_file()
        && msg.get_viewtype() != Viewtype::Sticker
        && !is_the_board_card(ctx, msg).await
}

/// The board card, named the way `renewal.rs` names it: the manifest name read
/// back off the archive. The viewtype alone says "an app", not "the board".
async fn is_the_board_card(ctx: &crate::dc::Context, msg: &Message) -> bool {
    msg.get_viewtype() == Viewtype::Webxdc
        && msg
            .get_webxdc_info(ctx)
            .await
            .is_ok_and(|i| vilago_board::is_board_name(&i.name))
}

/// **One copy per claim key**, process-wide.
///
/// Shaped like `media::SAID` and keyed like `message_key` (`conv|Message-ID`),
/// because a `Copied` is a path in one conversation, not a fact about
/// content. Callers that arrive while a copy is running await the same
/// [`OnceCell`]; a caller that arrives after it finished runs `copy_in`
/// again, which finds the existing `*-<id>-*` by id and hash (LLD §5 step 4)
/// and makes no second file — so a restart is covered the same way.
///
/// **The entry is removed when the copy finishes, success or failure** (j3
/// round 2, P2 3): the map holds only copies IN FLIGHT, needs no bound and no
/// `clear()`, and a transient `NotCopied` ("the disk is nearly full") is not
/// reused for that message.
fn in_flight() -> &'static Mutex<HashMap<String, Arc<OnceCell<Copied>>>> {
    static MAP: OnceLock<Mutex<HashMap<String, Arc<OnceCell<Copied>>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// **The copied attachment's name** (LLD §2): `YYYY-MM-DD-<id>-<safe name>`.
///
/// `id` is the first 6 hex digits of SHA-256 over the claim key, the same on
/// every account and across restarts — it is what identifies a copy. The date
/// is cosmetic: it only sorts a listing, and nothing matches on it, because
/// dc-core clamps a message's `Date` to the receiving account's own clock
/// (`mimeparser.rs:729`) and two accounts would disagree.
#[cfg(test)]
fn copy_name(claim_key: &str, safe: &str, now_utc: chrono::DateTime<chrono::Utc>) -> String {
    let id = copy_id(claim_key, 6);
    format!("{}-{id}-{safe}", now_utc.format("%Y-%m-%d"))
}

/// The first `n` hex digits of SHA-256 over the claim key. `n` is 6, or 12
/// when a file is already sitting at the 6-digit name with different bytes.
fn copy_id(claim_key: &str, n: usize) -> String {
    use sha2::{Digest as _, Sha256};
    let mut h = Sha256::new();
    h.update(claim_key.as_bytes());
    let d = h.finalize();
    d.iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
        .chars()
        .take(n)
        .collect()
}

/// **Copy it, once per message** (LLD §4). Never fails: a copy that cannot be
/// made is a `NotCopied` that says why. Shared by `on_message` and by
/// `note_it_arrived` (§6), which is why the claim key is the caller's.
pub(crate) async fn copy_once(
    home: &Path,
    conv: &ConvId,
    claim_key: &str,
    ctx: &crate::dc::Context,
    msg: &Message,
    limits: Limits,
) -> Copied {
    single_flight(claim_key, copy_in(home, conv, claim_key, ctx, msg, limits)).await
}

/// One run of `work` per claim key at a time: callers that arrive while it
/// runs await the same cell. Off the map the moment it finishes, success or
/// failure.
async fn single_flight(claim_key: &str, work: impl std::future::Future<Output = Copied>) -> Copied {
    let cell = {
        let mut map = in_flight().lock().expect("copy map mutex poisoned");
        map.entry(claim_key.to_string())
            .or_insert_with(|| Arc::new(OnceCell::new()))
            .clone()
    };
    let mine = cell.get_or_init(|| async {
        let out = work.await;
        // **Off the map the moment it finishes**, success or failure (j3
        // round 2, P2 3): the map holds copies in flight and nothing else.
        let mut map = in_flight().lock().expect("copy map mutex poisoned");
        map.remove(claim_key);
        out
    });
    mine.await.clone()
}

fn msg_kind(msg: &Message) -> vilago_core::event::MediaKind {
    crate::media::media_kind(msg).unwrap_or(vilago_core::event::MediaKind::Other)
}

/// **The copy itself** (LLD §5), through handles on the conversation folder.
///
/// A member can write the whole folder and so can plant links, so every step
/// is through a handle that refuses one: `inbox/` and `inbox/chat/` are opened
/// with `Dir::open_dir` (`O_NOFOLLOW`), the size is checked before anything is
/// opened, the disk floor is read through the handle, and the final name is
/// given by `linkat` from an open file — never by a path the member could have
/// swapped.
async fn copy_in(
    home: &Path,
    conv: &ConvId,
    claim_key: &str,
    ctx: &crate::dc::Context,
    msg: &Message,
    limits: Limits,
) -> Copied {
    if let Some(off) = limits.refusal() {
        return off;
    }
    // Size, before anything is opened (LLD §5 step 2).
    let filebytes = match msg.get_filebytes(ctx).await {
        Ok(Some(n)) => n,
        Ok(None) => 0,
        Err(e) => {
            eprintln!("vilago: could not size an attachment for {conv:?}: {e:#}");
            return Copied::NotCopied {
                reason: "it could not be read".into(),
            };
        }
    };
    if filebytes > limits.max_bytes() {
        return Copied::NotCopied {
            reason: format!(
                "{} MiB is over the {} MiB limit",
                filebytes / (1024 * 1024),
                limits.max_mib
            ),
        };
    }
    let Some(src_path) = msg.get_file(ctx) else {
        return Copied::NotCopied {
            reason: "it could not be read".into(),
        };
    };
    let safe = safe_name(msg.get_filename().as_deref(), msg_kind(msg));
    let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
    // The blocking half: everything with a file descriptor in it.
    let work = BlockingCopy {
        home: home.to_path_buf(),
        conv: conv.clone(),
        claim_key: claim_key.to_string(),
        date,
        safe,
        src_path,
        cap: limits.max_bytes(),
        source_digest: Default::default(),
    };
    match tokio::task::spawn_blocking(move || work.run()).await {
        Ok(c) => c,
        Err(e) => {
            eprintln!("vilago: the copy task failed for {conv:?}: {e:#}");
            Copied::NotCopied {
                reason: "it could not be read".into(),
            }
        }
    }
}

/// The disk floor (LLD §5 step 3): a copy is refused when less than this
/// would be free after it. Every copied attachment doubles that file's disk
/// use on the volume that also holds the account databases.
const DISK_FLOOR_BYTES: u64 = 1024 * 1024 * 1024;

/// One copy's blocking work, in `spawn_blocking`.
struct BlockingCopy {
    home: std::path::PathBuf,
    conv: ConvId,
    claim_key: String,
    date: String,
    safe: String,
    src_path: std::path::PathBuf,
    cap: u64,
    source_digest: std::cell::OnceCell<String>,
}

enum Fail {
    /// `O_TMPFILE` refused on this filesystem: use the `.part` fallback.
    NotTmpFile(std::io::Error),
    /// The final name was taken between the find and the link.
    Eexists,
    /// Something else; the `Copied` already says why.
    Other(Copied, String),
}

impl BlockingCopy {
    fn run(self) -> Copied {
        let conv = self.conv.0.clone();
        match self.try_run() {
            Ok(c) => c,
            Err((reason, detail)) => {
                // The operator log gets the detail; the reason the agent sees
                // never carries a host path (LLD §5 step 9).
                eprintln!("vilago: a copy in {conv:?} failed: {detail}");
                reason
            }
        }
    }

    /// The digest of the source, read once and kept: every comparison with
    /// an existing file is against this. Bounded by the cap.
    fn digest(&self) -> &str {
        self.source_digest
            .get_or_init(|| match std::fs::File::open(&self.src_path) {
                Ok(mut f) => sha_bounded(&mut f, self.cap),
                Err(_) => String::new(),
            })
    }

    fn try_run(self) -> Result<Copied, (Copied, String)> {
        // The conversation folder, then `inbox`, then `inbox/chat`, each
        // refusing a link (LLD §5 step 1).
        let room = vilago_tools::room_dir(&self.home, &self.conv).map_err(|e| {
            (
                not_copied("it could not be read"),
                format!("room dir: {e:#}"),
            )
        })?;
        let room = vilago_core::atomic::Dir::open_nofollow(&room)
            .map_err(|e| (not_copied("it could not be read"), format!("room: {e}")))?;
        let chat = room
            .open_dir("inbox")
            .and_then(|i| i.open_dir("chat"))
            .map_err(|e| {
                (
                    not_copied("inbox/chat is not a plain directory"),
                    format!("inbox/chat: {e}"),
                )
            })?;
        // The disk floor, through the handle (LLD §5 step 3).
        if let Some(free) = free_on(&chat) {
            if free.saturating_sub(self.cap) < DISK_FLOOR_BYTES {
                return Err((
                    not_copied("the disk is nearly full"),
                    format!("{} bytes free, floor {DISK_FLOOR_BYTES}", free),
                ));
            }
        }
        // **Already copied?** An entry matching `????-??-??-<id>-*` for this
        // id, a regular file, with the same SHA-256 within the cap, IS the
        // copy: `At` with that name, nothing written (LLD §5 step 4).
        if let Some(existing) = self.find_same(&chat)? {
            return Ok(existing);
        }
        self.write(6, &chat)
    }

    /// Write under the `id_len`-digit id. 6 first; 12 on a name clash with
    /// different bytes (LLD §5 step 6).
    fn write(
        &self,
        id_len: usize,
        chat: &vilago_core::atomic::Dir,
    ) -> Result<Copied, (Copied, String)> {
        let final_name = format!("{}-{}-{}", self.date, self.id_of(id_len), self.safe);
        let attempt = match self.write_via_tmpfile(chat, &final_name) {
            // No `O_TMPFILE` on this filesystem: the per-attempt fallback
            // (LLD §5 step 7), which meets a clash the same way.
            Err(Fail::NotTmpFile(e))
                if e.raw_os_error() == Some(libc::EOPNOTSUPP)
                    || e.raw_os_error() == Some(libc::EISDIR) =>
            {
                self.write_via_part(chat, &final_name)
            }
            other => other,
        };
        match attempt {
            Ok(sha256) => Ok(Copied::At {
                path: format!("inbox/chat/{final_name}"),
                sha256,
            }),
            Err(Fail::Eexists) => {
                // Something appeared between the find and the link (LLD §5
                // step 6). Hash what is there, at most cap + 1 bytes.
                if self.hash_at(chat, &final_name) {
                    Ok(Copied::At {
                        path: format!("inbox/chat/{final_name}"),
                        sha256: self.digest().to_string(),
                    })
                } else if id_len == 6 {
                    self.write(12, chat)
                } else {
                    Err((
                        not_copied("something else is already at that name in inbox/chat"),
                        format!("name taken: {final_name}"),
                    ))
                }
            }
            // `O_TMPFILE` failed for a reason that is NOT the filesystem
            // refusing it: refuse rather than fall back, so a permission or
            // fd problem does not silently become the .part path.
            Err(Fail::NotTmpFile(e)) => {
                Err((not_copied("it could not be read"), format!("tmpfile: {e}")))
            }
            Err(Fail::Other(reason, detail)) => Err((reason, detail)),
        }
    }

    /// `O_TMPFILE`, hashed as it is filled, fsynced, then `linkat` from the
    /// open file — which refuses an existing name natively (LLD §5 step 5).
    /// The hash of the bytes written, on success.
    fn write_via_tmpfile(
        &self,
        chat: &vilago_core::atomic::Dir,
        final_name: &str,
    ) -> Result<String, Fail> {
        let mut f = chat
            .tmpfile(0o644)
            .map_err(|(e, _supported)| Fail::NotTmpFile(e))?;
        self.fill_and_link(chat, &mut f, final_name)
    }

    /// Fill `f` from the source, fsync it, and name it `final_name` from the
    /// open file. Shared by both paths.
    fn fill_and_link(
        &self,
        chat: &vilago_core::atomic::Dir,
        f: &mut std::fs::File,
        final_name: &str,
    ) -> Result<String, Fail> {
        let sha = fill_bounded(&self.src_path, f, self.cap)
            .map_err(|e| Fail::Other(not_copied("it could not be read"), format!("copy: {e:#}")))?;
        f.sync_all()
            .map_err(|e| Fail::Other(not_copied("it could not be read"), format!("fsync: {e}")))?;
        chat.link_as(f, final_name).map_err(|e| {
            if e.raw_os_error() == Some(libc::EEXIST) {
                Fail::Eexists
            } else {
                Fail::Other(not_copied("it could not be read"), format!("link: {e}"))
            }
        })?;
        chat.sync().map_err(|e| {
            Fail::Other(
                not_copied("it could not be read"),
                format!("fsync dir: {e}"),
            )
        })?;
        Ok(sha)
    }

    /// The per-attempt fallback: its own `.part` name, linked FROM THE OPEN
    /// FILE so a swapped `.part` name names the hashed inode anyway, the
    /// `.part` removed on every path, a day's leftovers swept first (LLD §5
    /// step 7).
    fn write_via_part(
        &self,
        chat: &vilago_core::atomic::Dir,
        final_name: &str,
    ) -> Result<String, Fail> {
        let _ = chat.remove_older_than(".", ".part", std::time::Duration::from_secs(86_400));
        let part = format!(
            ".{final_name}.{}-{:08x}.part",
            std::process::id(),
            urandom_u32()
        );
        let out = (|| {
            let mut f = chat.create_new(&part, 0o644).map_err(|e| {
                Fail::Other(
                    not_copied("it could not be read"),
                    format!("create {part}: {e}"),
                )
            })?;
            self.fill_and_link(chat, &mut f, final_name)
        })();
        let _ = chat.remove(&part);
        out
    }

    /// The existing entry for this copy, when its bytes match (LLD §5 step 4):
    /// an entry named for the 6-digit OR the 12-digit id, every one checked,
    /// the first whose bytes match is the copy. A two-GiB file planted at a
    /// name is hashed no further than the cap.
    fn find_same(
        &self,
        chat: &vilago_core::atomic::Dir,
    ) -> Result<Option<Copied>, (Copied, String)> {
        let ids = [self.id_of(6), self.id_of(12)];
        let entries = std::fs::read_dir(chat.fd_path())
            .map_err(|e| (not_copied("it could not be read"), format!("list: {e}")))?;
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .filter(|n| ids.iter().any(|id| name_matches_id(n, id)))
            .collect();
        names.sort();
        for name in names {
            if self.hash_at(chat, &name) {
                return Ok(Some(Copied::At {
                    path: format!("inbox/chat/{name}"),
                    sha256: self.digest().to_string(),
                }));
            }
        }
        Ok(None)
    }

    /// Whether the file at `name` (regular, no link) has these bytes. Reads at
    /// most cap + 1, so anything bigger counts as different (LLD §5 step 6).
    fn hash_at(&self, chat: &vilago_core::atomic::Dir, name: &str) -> bool {
        let Ok(f) = chat.open_read(name) else {
            return false; // a directory or a link planted there: different
        };
        let size = f.metadata().map(|m| m.len()).unwrap_or(u64::MAX);
        if size > self.cap {
            return false;
        }
        sha_bounded(&mut { f }, self.cap) == self.digest()
    }

    fn id_of(&self, n: usize) -> String {
        copy_id(&self.claim_key, n)
    }
}

/// Whether `name` is `????-??-??-<id>-*` for this id: the date is cosmetic,
/// the id is what names the copy (LLD §2, §5 step 4).
fn name_matches_id(name: &str, id: &str) -> bool {
    let b: Vec<char> = name.chars().collect();
    if b.len() < 10 + 1 + id.len() + 1 {
        return false;
    }
    let dash = |i: usize, c: char| b[i] == c;
    let digits = |mut r: std::ops::Range<usize>| r.all(|i| b[i].is_ascii_digit());
    digits(0..4)
        && dash(4, '-')
        && digits(5..7)
        && dash(7, '-')
        && digits(8..10)
        && dash(10, '-')
        && name[11..].starts_with(&format!("{id}-"))
}

fn urandom_u32() -> u32 {
    let mut b = [0u8; 4];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        use std::io::Read as _;
        let _ = f.read_exact(&mut b);
    }
    u32::from_le_bytes(b)
}

fn not_copied(reason: &str) -> Copied {
    Copied::NotCopied {
        reason: reason.to_string(),
    }
}

/// SHA-256 over at most `cap` bytes of `r`.
fn sha_bounded(r: &mut impl std::io::Read, cap: u64) -> String {
    use sha2::{Digest as _, Sha256};
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut seen: u64 = 0;
    loop {
        match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                h.update(&buf[..n]);
                seen += n as u64;
                if seen > cap {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    vilago_core::hex::encode(&h.finalize())
}

/// The bytes of `src`, all of them but no more than `cap`, into `f`, hashed
/// as they go; the SHA-256 of what was written. One byte beyond the cap is an
/// error rather than a truncated copy.
fn fill_bounded(src: &Path, f: &mut std::fs::File, cap: u64) -> std::io::Result<String> {
    use sha2::{Digest as _, Sha256};
    use std::io::{Read as _, Write as _};
    let mut s = std::fs::File::open(src)?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut written: u64 = 0;
    loop {
        let n = s.read(&mut buf)?;
        if n == 0 {
            return Ok(vilago_core::hex::encode(&h.finalize()));
        }
        if written + n as u64 > cap {
            return Err(std::io::Error::new(
                std::io::ErrorKind::FileTooLarge,
                "the file grew past the cap while it was being copied",
            ));
        }
        f.write_all(&buf[..n])?;
        h.update(&buf[..n]);
        written += n as u64;
    }
}

/// Free bytes on the filesystem `d` is on, through the handle (LLD §5 step 3).
fn free_on(d: &vilago_core::atomic::Dir) -> Option<u64> {
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `fstatvfs` writes only into `s`, which is owned here and fully
    // initialised by the call before it is read.
    let fd = d.as_raw_fd();
    (unsafe { libc::fstatvfs(fd, &mut s) } == 0).then(|| s.f_bavail as u64 * s.f_frsize as u64)
}

#[cfg(test)]
mod naming {
    use super::*;

    /// Deterministic per claim key; two claim keys differ. The date is
    /// cosmetic and is only checked to be there.
    #[test]
    fn the_name_is_the_date_the_id_and_the_safe_name() {
        let now = chrono::Utc::now();
        let a = copy_name("conv1|<a@x>", "Tasks_Filter_Toggles.zip", now);
        let b = copy_name("conv1|<b@x>", "Tasks_Filter_Toggles.zip", now);
        assert_ne!(a, b);
        assert_eq!(a, copy_name("conv1|<a@x>", "Tasks_Filter_Toggles.zip", now));
        // The safe name may hold no dash it was not given (safe_name keeps
        // only [A-Za-z0-9._-]), so split on what the NAME layout adds: the
        // date is the first 10 chars, then -, then the id, then -, then the
        // safe name.
        let date = &a[..10];
        let rest = &a[11..];
        let (id, safe) = rest.split_once('-').expect("the id dash: {a}");
        assert_eq!(date, now.format("%Y-%m-%d").to_string(), "{a}");
        assert_eq!(id.len(), 6, "the 6-digit id: {a}");
        assert_eq!(safe, "Tasks_Filter_Toggles.zip");
    }

    #[test]
    fn the_id_is_sha_of_the_claim_key() {
        assert_eq!(copy_id("k", 6), copy_id("k", 6));
        assert_eq!(copy_id("k", 12).len(), 12);
        assert_ne!(copy_id("k", 6), copy_id("j", 6));
    }

    /// A different day does not hide an existing copy: the id matches.
    #[test]
    fn names_match_on_the_id_whatever_the_date() {
        assert!(name_matches_id("2026-10-05-3f9a2c-x.zip", "3f9a2c"));
        assert!(name_matches_id("2026-10-06-3f9a2c-x.zip", "3f9a2c"));
        assert!(!name_matches_id("2026-10-06-3f9a2d-x.zip", "3f9a2c"));
        assert!(!name_matches_id("3f9a2c-x.zip", "3f9a2c"), "no date");
        assert!(!name_matches_id("inbox-yuki-j1", "3f9a2c"));
    }
}

/// The copy engine against a scratch home and a real file standing in for
/// dc-core's blob (LLD §10).
#[cfg(test)]
mod copying {
    use super::*;
    use std::os::unix::fs::symlink;

    fn job(home: &Path, key: &str, src: &Path, safe: &str, cap: u64) -> BlockingCopy {
        BlockingCopy {
            home: home.to_path_buf(),
            conv: ConvId("conv1".into()),
            claim_key: key.into(),
            date: "2026-10-06".into(),
            safe: safe.into(),
            src_path: src.to_path_buf(),
            cap,
            source_digest: Default::default(),
        }
    }

    fn setup(
        tag: &str,
        bytes: &[u8],
    ) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let home = vilago_core::test_support::scratch(tag);
        let src = home.join("blob.bin");
        std::fs::write(&src, bytes).unwrap();
        let room = vilago_tools::room_dir(&home, &ConvId("conv1".into())).unwrap();
        (home, src, room)
    }

    fn entries(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d)
            .map(|r| {
                r.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    const MB: u64 = 1024 * 1024;

    /// **MEASURED by hand, on the disk to measure** (#832, LLD §4 and §5):
    /// which write path its filesystem takes, and how long a 50 MiB copy --
    /// read, hash, write, fsync, link, fsync of the directory -- holds the
    /// room lane. Run as
    /// `VILAGO_MEASURE_DIR=<a dir on that disk> cargo test -p vilago --bin vilago
    /// -- --ignored --nocapture measure_a_50_mib_copy`.
    #[test]
    #[ignore = "a measurement, run by hand on the disk it measures"]
    fn measure_a_50_mib_copy() {
        let under = std::env::var_os("VILAGO_MEASURE_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| vilago_core::test_support::scratch("measure"));
        let home = under.join(format!("vilago-measure-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        // Pseudo-random, so a compressing filesystem cannot flatter it.
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        let bytes: Vec<u8> = (0..50 * MB)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect();
        let src = home.join("blob.bin");
        std::fs::write(&src, &bytes).unwrap();
        let room = vilago_tools::room_dir(&home, &ConvId("conv1".into())).unwrap();
        let chat = room.join("inbox/chat");
        std::fs::create_dir_all(&chat).unwrap();
        let via = match vilago_core::atomic::Dir::open_nofollow(&chat)
            .unwrap()
            .tmpfile(0o644)
        {
            Ok(_) => "O_TMPFILE".to_string(),
            Err((e, _)) => format!("the .part fallback ({e})"),
        };
        let started = std::time::Instant::now();
        let c = job(&home, "m:measure@x", &src, "fifty.bin", 60 * MB).run();
        let took = started.elapsed();
        println!(
            "MEASURED: 50 MiB into {} via {via} in {took:?}: {}",
            chat.display(),
            path_of(&c)
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    fn path_of(c: &Copied) -> String {
        match c {
            Copied::At { path, .. } => path.clone(),
            other => panic!("expected a copy, got {other:?}"),
        }
    }

    #[test]
    fn the_copy_is_byte_for_byte_with_nothing_left_beside_it() {
        let (home, src, room) = setup("copy-bytes", b"hello zip");
        let c = job(&home, "k1", &src, "notes.zip", 50 * MB).run();
        let Copied::At { path, sha256 } = &c else {
            panic!("{c:?}")
        };
        assert!(path.starts_with("inbox/chat/2026-10-06-"), "{path}");
        assert_eq!(std::fs::read(room.join(path)).unwrap(), b"hello zip");
        assert_eq!(sha256.len(), 64);
        assert_eq!(entries(&room.join("inbox/chat")).len(), 1, "no temp file");
    }

    #[test]
    fn an_image_is_copied_like_any_file() {
        let jpeg = [0xff, 0xd8, 0xff, 0xe0, 0, 0x10, b'J', b'F', b'I', b'F', 0];
        let (home, src, room) = setup("copy-image", &jpeg);
        let c = job(&home, "img", &src, "photo.jpg", 50 * MB).run();
        let p = path_of(&c);
        assert!(p.ends_with("-photo.jpg"), "{p}");
        assert_eq!(std::fs::read(room.join(&p)).unwrap(), jpeg);
    }

    #[test]
    fn copying_again_after_a_restart_on_a_later_day_finds_the_file_by_its_id() {
        let (home, src, room) = setup("copy-again", b"same bytes");
        let first = path_of(&job(&home, "k", &src, "a.txt", 50 * MB).run());
        let mut later = job(&home, "k", &src, "a.txt", 50 * MB);
        later.date = "2026-10-09".into();
        assert_eq!(path_of(&later.run()), first);
        assert_eq!(entries(&room.join("inbox/chat")).len(), 1);
    }

    #[test]
    fn the_same_id_with_different_bytes_is_not_overwritten() {
        let (home, src, room) = setup("copy-clash", b"mine");
        let chat = room.join("inbox/chat");
        std::fs::create_dir_all(&chat).unwrap();
        let id = copy_id("k", 6);
        let taken = format!("2026-10-06-{id}-a.txt");
        std::fs::write(chat.join(&taken), b"someone else's").unwrap();
        let p = path_of(&job(&home, "k", &src, "a.txt", 50 * MB).run());
        assert_ne!(p, format!("inbox/chat/{taken}"));
        assert!(p.contains(&copy_id("k", 12)), "{p}");
        assert_eq!(std::fs::read(chat.join(&taken)).unwrap(), b"someone else's");
        assert_eq!(std::fs::read(room.join(&p)).unwrap(), b"mine");
    }

    #[test]
    fn a_stale_part_file_does_not_stop_a_copy() {
        let (home, src, room) = setup("copy-part", b"bytes");
        let chat = room.join("inbox/chat");
        std::fs::create_dir_all(&chat).unwrap();
        let stale = ".2026-10-06-abcdef-a.txt.1-00000000.part";
        std::fs::write(chat.join(stale), b"junk").unwrap();
        let j = job(&home, "k", &src, "a.txt", 50 * MB);
        let dir = vilago_core::atomic::Dir::open_nofollow(&chat).unwrap();
        let final_name = format!("2026-10-06-{}-a.txt", copy_id("k", 6));
        j.write_via_part(&dir, &final_name).ok().expect("a copy");
        assert_eq!(std::fs::read(chat.join(&final_name)).unwrap(), b"bytes");
        // Its own `.part` is gone; the stale one is another attempt's, and is
        // swept only when a day old.
        let mut want = vec![stale.to_string(), final_name];
        want.sort();
        assert_eq!(entries(&chat), want);
    }

    /// The fallback meets a same-day clash the way the `O_TMPFILE` path does:
    /// a different file at the name is not overwritten, and the copy goes to
    /// the 12-digit id.
    #[test]
    fn the_part_fallback_meets_a_clash_with_the_longer_id() {
        let (home, src, room) = setup("copy-part-clash", b"mine");
        let chat = room.join("inbox/chat");
        std::fs::create_dir_all(&chat).unwrap();
        let taken = format!("2026-10-06-{}-a.txt", copy_id("k", 6));
        std::fs::write(chat.join(&taken), b"theirs").unwrap();
        let j = job(&home, "k", &src, "a.txt", 50 * MB);
        let dir = vilago_core::atomic::Dir::open_nofollow(&chat).unwrap();
        assert!(matches!(j.write_via_part(&dir, &taken), Err(Fail::Eexists)));
        assert_eq!(std::fs::read(chat.join(&taken)).unwrap(), b"theirs");
        assert_eq!(entries(&chat), vec![taken], "its own .part is gone");
    }

    /// After a clash the copy has the 12-digit id; a run on a later day finds
    /// it, by either length, and makes no second copy.
    #[test]
    fn a_twelve_digit_copy_is_found_again_on_a_later_day() {
        let (home, src, room) = setup("copy-twelve", b"mine");
        let chat = room.join("inbox/chat");
        std::fs::create_dir_all(&chat).unwrap();
        std::fs::write(
            chat.join(format!("2026-10-06-{}-a.txt", copy_id("k", 6))),
            b"theirs",
        )
        .unwrap();
        let first = path_of(&job(&home, "k", &src, "a.txt", 50 * MB).run());
        assert!(first.contains(&copy_id("k", 12)), "{first}");
        let mut later = job(&home, "k", &src, "a.txt", 50 * MB);
        later.date = "2026-10-09".into();
        assert_eq!(path_of(&later.run()), first);
        assert_eq!(entries(&chat).len(), 2, "theirs and ours, no third");
    }

    /// A huge file planted at the final name is hashed no further than the
    /// cap, and counts as different.
    #[test]
    fn a_huge_file_at_the_name_is_not_read_to_the_end() {
        let (home, src, room) = setup("copy-sparse", b"mine");
        let chat = room.join("inbox/chat");
        std::fs::create_dir_all(&chat).unwrap();
        let name = format!("2026-10-06-{}-a.txt", copy_id("k", 6));
        let f = std::fs::File::create(chat.join(&name)).unwrap();
        f.set_len(2 * 1024 * MB).unwrap(); // sparse
        let p = path_of(&job(&home, "k", &src, "a.txt", 50 * MB).run());
        assert!(p.contains(&copy_id("k", 12)), "{p}");
    }

    #[test]
    fn over_the_cap_is_not_copied_and_leaves_nothing() {
        let (home, src, room) = setup("copy-cap", &vec![7u8; (2 * MB) as usize]);
        let c = job(&home, "k", &src, "big.bin", MB).run();
        assert!(matches!(c, Copied::NotCopied { .. }), "{c:?}");
        assert!(entries(&room.join("inbox/chat")).is_empty());
    }

    /// **A link planted at `inbox` or `inbox/chat` writes nothing outside.**
    /// One at `inbox` is moved aside, as itself, by `room_dir` (the link
    /// sweep's L1), and the copy lands in a real inbox made in its place; one
    /// at `inbox/chat` is refused.
    #[test]
    fn a_link_planted_at_inbox_or_chat_writes_nothing_outside() {
        for at in ["inbox", "inbox/chat"] {
            let (home, src, room) = setup("copy-link", b"x");
            let outside = home.join("outside");
            std::fs::create_dir_all(&outside).unwrap();
            // Positive control: with no link, it copies.
            assert!(matches!(
                job(&home, "ctl", &src, "a.txt", 50 * MB).run(),
                Copied::At { .. }
            ));
            if at == "inbox" {
                std::fs::remove_dir_all(room.join("inbox")).unwrap();
            } else {
                std::fs::remove_dir_all(room.join("inbox/chat")).unwrap();
            }
            symlink(&outside, room.join(at)).unwrap();
            let c = job(&home, "k", &src, "a.txt", 50 * MB).run();
            assert!(entries(&outside).is_empty(), "{at}: wrote through the link");
            if at == "inbox" {
                assert!(matches!(c, Copied::At { .. }), "{at}: {c:?}");
                let aside = entries(&room)
                    .into_iter()
                    .find(|n| n.starts_with(".inbox.not-a-folder-"))
                    .expect("the link set aside");
                assert_eq!(std::fs::read_link(room.join(&aside)).unwrap(), outside);
                assert!(std::fs::symlink_metadata(room.join("inbox"))
                    .unwrap()
                    .is_dir());
                assert!(room.join(path_of(&c)).is_file(), "{c:?}");
            } else {
                assert!(matches!(c, Copied::NotCopied { .. }), "{at}: {c:?}");
            }
        }
    }

    #[test]
    fn a_reason_never_names_the_host() {
        let (home, _src, _room) = setup("copy-reason", b"x");
        let gone = home.join("no-such-blob");
        let big = home.join("big.bin");
        std::fs::write(&big, vec![1u8; (2 * MB) as usize]).unwrap();
        let reasons: Vec<Copied> = vec![
            job(&home, "k", &gone, "a.txt", 50 * MB).run(),
            job(&home, "k2", &big, "a.txt", MB).run(),
            Limits { max_mib: 0 }.refusal().expect("off"),
        ];
        for c in reasons {
            let Copied::NotCopied { reason } = c else {
                panic!("expected a reason, got {c:?}")
            };
            assert!(!reason.contains(home.to_str().unwrap()), "{reason}");
            assert!(!reason.contains("/proc/"), "{reason}");
            assert!(!reason.contains("$VILAGO_HOME"), "{reason}");
        }
        assert!(Limits { max_mib: 1 }.refusal().is_none());
    }

    /// Two callers for one claim key make one run and share its result; a
    /// third after they finish runs again, and a failure is not remembered.
    #[tokio::test]
    async fn two_callers_share_one_copy_and_a_failure_is_not_cached() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let runs = Arc::new(AtomicUsize::new(0));
        let work = |runs: Arc<AtomicUsize>, out: Copied| async move {
            runs.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            out
        };
        let ok = Copied::At {
            path: "inbox/chat/x".into(),
            sha256: "0".into(),
        };
        let (a, b) = tokio::join!(
            single_flight("flight-1", work(runs.clone(), ok.clone())),
            single_flight("flight-1", work(runs.clone(), ok.clone())),
        );
        assert_eq!((a, b), (ok.clone(), ok.clone()));
        assert_eq!(runs.load(Ordering::SeqCst), 1, "one copy for two callers");
        // A failure is not cached: the next caller runs again and can succeed.
        let failed = single_flight(
            "flight-2",
            work(runs.clone(), not_copied("the disk is nearly full")),
        )
        .await;
        assert!(matches!(failed, Copied::NotCopied { .. }));
        let retry = single_flight("flight-2", work(runs.clone(), ok.clone())).await;
        assert_eq!(retry, ok);
        assert_eq!(runs.load(Ordering::SeqCst), 3);
        assert!(
            in_flight().lock().unwrap().is_empty(),
            "nothing left in the map"
        );
    }

    #[test]
    fn a_hostile_name_lands_as_its_safe_form() {
        let (home, src, room) = setup("copy-hostile", b"x");
        let safe = safe_name(
            Some("x$(touch pwned).zip"),
            vilago_core::event::MediaKind::Other,
        );
        let p = path_of(&job(&home, "k", &src, &safe, 50 * MB).run());
        assert!(p.ends_with("-x_touch_pwned.zip"), "{p}");
        assert!(room.join(&p).is_file());
    }
}
