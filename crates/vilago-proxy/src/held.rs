//! **A held change's body, read whole** (#1970; Yuki, 23 Nov: a podcast's
//! 6 to 15 MB episodes, published to Cloudflare Pages through a connection
//! that asks before changes).
//!
//! A yes names the body's SHA-256, so the body is read whole before the
//! proxy rules on it: hashed as it arrives, kept in memory up to
//! [`IN_MEMORY`], and past that written to a file of the proxy's own
//! ([`Spill`]), never more than [`HELD_MAX`]. **That file is in the proxy's
//! own folder** ([`crate::Init::spill_dir`]): `proxy/spill` in the home,
//! 0700, the one place the confined proxy may write, and in no turn's
//! Landlock grants, so a turn can't reach it. It goes when the body is
//! dropped, sent or not, and the harness empties the folder at each start,
//! so one left by a proxy that died mid-read goes then.
//!
//! **The check stays exact:** nothing is sent until the whole body is read
//! and its hash is the one the yes names. A body that's one byte different
//! is a new card, and nothing of it goes out. What's sent is the file the
//! hash was taken over ([`FileBody`]).
//!
//! The card never needs the body itself: its size, its content type, and how
//! many files it carries ([`Files`]), with its start only when it's small.

use bytes::{Bytes, BytesMut};
use http_body_util::BodyExt as _;
use hyper::body::{Frame, Incoming, SizeHint};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWriteExt as _, ReadBuf};

/// What's kept in memory of a held change's body: the most the rules read,
/// and all of a small one.
pub(crate) const IN_MEMORY: usize = 1024 * 1024;

/// **The biggest held change asked about**: 256 MiB, MEASURED against the
/// podcast's 6 to 15 MB episodes with room to spare. Smaller under test, so
/// the refusal is tested without sending a quarter of a gigabyte.
#[cfg(not(test))]
pub(crate) const HELD_MAX: u64 = 256 * 1024 * 1024;
#[cfg(test)]
pub(crate) const HELD_MAX: u64 = 16 * 1024 * 1024;

/// A held change's body, read whole.
pub(crate) struct Whole {
    /// Its first [`IN_MEMORY`] bytes: all of it, when it's no bigger.
    pub(crate) head: Bytes,
    pub(crate) len: u64,
    /// SHA-256 of all of it, in hex.
    pub(crate) sha256: String,
    /// All of it, when it's bigger than [`IN_MEMORY`].
    pub(crate) spill: Option<Spill>,
    /// How many files it carries, where it says ([`Files`]).
    pub(crate) files: Option<u64>,
}

impl Whole {
    /// Whether it's all in [`Whole::head`].
    pub(crate) fn in_memory(&self) -> bool {
        self.spill.is_none()
    }
}

/// Why a held change's body wasn't read whole.
pub(crate) enum Unread {
    /// Over [`HELD_MAX`], with the bytes that had come when it was stopped.
    TooBig(u64),
    /// It didn't arrive whole, or its file couldn't be written.
    Broken,
}

/// **A file of the proxy's own, holding one body**, gone when dropped.
pub(crate) struct Spill {
    path: PathBuf,
}

impl Drop for Spill {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

static SPILLS: AtomicU64 = AtomicU64::new(0);

impl Spill {
    /// A new file in `dir`, readable by this user only.
    async fn create(dir: &Path) -> std::io::Result<(Spill, tokio::fs::File)> {
        let n = SPILLS.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("vilago-proxy-{}-{n}.body", std::process::id()));
        let file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .await?;
        Ok((Spill { path }, file))
    }
}

/// Read `body` whole, as a yes names it, spilling into `dir` past
/// [`IN_MEMORY`]. `content_type` says how to count its files.
pub(crate) async fn read(
    body: Incoming,
    dir: &Path,
    content_type: Option<&str>,
) -> Result<Whole, Unread> {
    let mut body = body;
    let mut sha = ring::digest::Context::new(&ring::digest::SHA256);
    let mut files = Files::new(content_type);
    let mut head = BytesMut::new();
    let mut len: u64 = 0;
    let mut spill: Option<(Spill, tokio::fs::File)> = None;
    while let Some(frame) = body.frame().await {
        let Ok(frame) = frame else {
            return Err(Unread::Broken);
        };
        let Ok(chunk) = frame.into_data() else {
            // Trailers: nothing a yes names.
            continue;
        };
        len += chunk.len() as u64;
        if len > HELD_MAX {
            return Err(Unread::TooBig(len));
        }
        sha.update(&chunk);
        files.feed(&chunk);
        if let Some((_, f)) = spill.as_mut() {
            f.write_all(&chunk).await.map_err(|_| Unread::Broken)?;
        } else if head.len() + chunk.len() <= IN_MEMORY {
            head.extend_from_slice(&chunk);
        } else {
            let (s, mut f) = Spill::create(dir).await.map_err(|_| Unread::Broken)?;
            f.write_all(&head).await.map_err(|_| Unread::Broken)?;
            f.write_all(&chunk).await.map_err(|_| Unread::Broken)?;
            // The head keeps only the first [`IN_MEMORY`] bytes.
            let room = IN_MEMORY - head.len();
            head.extend_from_slice(&chunk[..room.min(chunk.len())]);
            spill = Some((s, f));
        }
    }
    let spill = match spill {
        Some((s, mut f)) => {
            f.flush().await.map_err(|_| Unread::Broken)?;
            f.sync_all().await.map_err(|_| Unread::Broken)?;
            Some(s)
        }
        None => None,
    };
    Ok(Whole {
        head: head.freeze(),
        len,
        sha256: crate::server::hex(sha.finish().as_ref()),
        spill,
        files: files.count(),
    })
}

/// How many files an in-memory body carries ([`Files`]).
pub(crate) fn count_files(content_type: Option<&str>, body: &[u8]) -> Option<u64> {
    let mut f = Files::new(content_type);
    f.feed(body);
    f.count()
}

/// **A spilled body, sent from its file**, which goes when it's dropped.
/// A read that fails ends it short, so its server never gets it whole.
pub(crate) struct FileBody {
    file: tokio::fs::File,
    left: u64,
    _spill: Spill,
}

impl FileBody {
    pub(crate) async fn open(spill: Spill, len: u64) -> std::io::Result<FileBody> {
        let file = tokio::fs::File::open(&spill.path).await?;
        Ok(FileBody {
            file,
            left: len,
            _spill: spill,
        })
    }
}

impl hyper::body::Body for FileBody {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        if self.left == 0 {
            return Poll::Ready(None);
        }
        let want = self.left.min(64 * 1024) as usize;
        let mut buf = vec![0u8; want];
        let mut rb = ReadBuf::new(&mut buf);
        match Pin::new(&mut self.file).poll_read(cx, &mut rb) {
            Poll::Ready(Ok(())) => {
                let n = rb.filled().len();
                if n == 0 {
                    // Shorter than it was: end it, short.
                    self.left = 0;
                    return Poll::Ready(None);
                }
                self.left -= n as u64;
                buf.truncate(n);
                Poll::Ready(Some(Ok(Frame::data(Bytes::from(buf)))))
            }
            Poll::Ready(Err(_)) => {
                self.left = 0;
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.left == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.left)
    }
}

/// **How many files a body carries**, as its card says: the items of a
/// JSON array (Cloudflare Pages' `assets/upload` sends one, an item a
/// file), or the parts of a `multipart/` body. Counted as the body arrives,
/// so none of it is kept for this. None for any other body: one.
enum Files {
    Json {
        depth: u32,
        string: bool,
        escaped: bool,
        items: u64,
        empty: bool,
        started: bool,
        not: bool,
    },
    Multipart {
        delimiter: Vec<u8>,
        tail: Vec<u8>,
        seen: u64,
    },
    Other,
}

impl Files {
    fn new(content_type: Option<&str>) -> Files {
        let ct = content_type.unwrap_or("").to_ascii_lowercase();
        if ct.starts_with("multipart/") {
            let boundary = content_type
                .unwrap_or("")
                .split(';')
                .filter_map(|p| p.trim().split_once('='))
                .find(|(k, _)| k.trim().eq_ignore_ascii_case("boundary"))
                .map(|(_, v)| v.trim().trim_matches('"').to_string());
            return match boundary {
                Some(b) if !b.is_empty() => Files::Multipart {
                    delimiter: format!("--{b}").into_bytes(),
                    tail: Vec::new(),
                    seen: 0,
                },
                _ => Files::Other,
            };
        }
        if ct.contains("json") {
            return Files::Json {
                depth: 0,
                string: false,
                escaped: false,
                items: 0,
                empty: true,
                started: false,
                not: false,
            };
        }
        Files::Other
    }

    fn feed(&mut self, chunk: &[u8]) {
        match self {
            Files::Json {
                depth,
                string,
                escaped,
                items,
                empty,
                started,
                not,
            } => {
                for &b in chunk {
                    if *not {
                        return;
                    }
                    if *string {
                        if *escaped {
                            *escaped = false;
                        } else if b == b'\\' {
                            *escaped = true;
                        } else if b == b'"' {
                            *string = false;
                        }
                        continue;
                    }
                    if !*started {
                        if b.is_ascii_whitespace() {
                            continue;
                        }
                        // Only a top-level array counts its items.
                        *started = true;
                        if b != b'[' {
                            *not = true;
                            return;
                        }
                        *depth = 1;
                        continue;
                    }
                    match b {
                        b'"' => {
                            *string = true;
                            if *depth == 1 {
                                *empty = false;
                            }
                        }
                        b'[' | b'{' => {
                            if *depth == 1 {
                                *empty = false;
                            }
                            *depth += 1;
                        }
                        b']' | b'}' => *depth = depth.saturating_sub(1),
                        b',' if *depth == 1 => *items += 1,
                        b if !b.is_ascii_whitespace() && *depth == 1 => *empty = false,
                        _ => {}
                    }
                }
            }
            Files::Multipart {
                delimiter,
                tail,
                seen,
            } => {
                // Across chunks: the end of the last one, then this one.
                let mut hay = std::mem::take(tail);
                hay.extend_from_slice(chunk);
                let d = delimiter.len();
                let mut i = 0;
                while i + d <= hay.len() {
                    if &hay[i..i + d] == delimiter.as_slice() {
                        *seen += 1;
                        i += d;
                    } else {
                        i += 1;
                    }
                }
                // What's left unread, which the next chunk may finish: never
                // a delimiter already counted.
                *tail = hay[i.min(hay.len())..].to_vec();
            }
            Files::Other => {}
        }
    }

    fn count(&self) -> Option<u64> {
        match self {
            Files::Json {
                depth: 0,
                items,
                empty,
                started: true,
                not: false,
                ..
            } => Some(if *empty { 0 } else { items + 1 }),
            // Each part opens with the delimiter, and the last one closes
            // the body with it too.
            Files::Multipart { seen, .. } if *seen > 0 => Some(seen - 1),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(ct: &str, chunks: &[&str]) -> Option<u64> {
        let mut f = Files::new(Some(ct));
        for c in chunks {
            f.feed(c.as_bytes());
        }
        f.count()
    }

    #[test]
    fn a_json_array_counts_its_items_and_nothing_else_does() {
        let three = r#"[{"key":"a","value":"x,y","metadata":{"contentType":"audio/mpeg"}},{"key":"b"},{"key":"c\"],["}]"#;
        assert_eq!(count("application/json", &[three]), Some(3));
        // Split anywhere, the same.
        for at in 1..three.len() {
            assert_eq!(
                count("application/json", &[&three[..at], &three[at..]]),
                Some(3),
                "split at {at}"
            );
        }
        assert_eq!(count("application/json", &[" [ ] "]), Some(0));
        assert_eq!(
            count("application/json", &[r#"{"a":[1,2,3]}"#]),
            None,
            "an object is one"
        );
        assert_eq!(count("application/json", &[r#"[1,2"#]), None, "not closed");
        assert_eq!(count("audio/mpeg", &["[1,2]"]), None);
    }

    #[test]
    fn a_multipart_body_counts_its_parts() {
        let b = "--XyZ\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\n1\r\n--XyZ\r\nContent-Disposition: form-data; \
                 name=\"b\"\r\n\r\n2\r\n--XyZ--\r\n";
        let ct = "multipart/form-data; boundary=\"XyZ\"";
        assert_eq!(count(ct, &[b]), Some(2));
        for at in 1..b.len() {
            assert_eq!(count(ct, &[&b[..at], &b[at..]]), Some(2), "split at {at}");
        }
        assert_eq!(
            count("multipart/form-data", &[b]),
            None,
            "no boundary named"
        );
    }
}
