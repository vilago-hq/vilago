//! **A zip, read without trusting it** (Ponto step 10b4b): an MCPB bundle,
//! which is its maker's file, unpacked in the install's sandbox
//! (`vilago mcpb-unpack`).
//!
//! **What it reads is one plain zip, and nothing a zip can be made to mean
//! twice.** Its central directory is where its end record says, ending
//! where that record starts, so nothing is before it or after it; each
//! entry's local header names it as the directory does; and no two
//! entries' data overlap, as a zip bomb's do. Not ZIP64, not split, and
//! not encrypted. Stored or deflated, each file checked against its size
//! and its CRC-32 as it's read.
//!
//! **Its entries are files and folders, at paths inside it.** No link, no
//! device, no FIFO; no path that's absolute, has `..`, `.` or an empty
//! part, or a backslash; no name twice, and no file where another entry
//! needs a folder. A file runs if its maker's Unix mode says it does.
//!
//! **Bounded** by [`FILE_MAX`] a file and [`TOTAL_MAX`] in all, so what a
//! small zip claims to inflate to is refused before any of it is.

use anyhow::{anyhow, bail, Context as _, Result};
use std::collections::HashSet;
use std::fs::File;
use std::os::unix::fs::FileExt as _;
use std::path::{Path, PathBuf};

/// The most a file in it may hold, inflated.
pub const FILE_MAX: u64 = 256 << 20;
/// The most all its files may hold, inflated.
pub const TOTAL_MAX: u64 = 1 << 30;
/// The most its central directory may take.
const DIRECTORY_MAX: u64 = 64 << 20;
/// The end record's size, without its comment.
const END: usize = 22;

/// **What an entry is.**
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder,
    /// A file, and whether its Unix mode says it runs.
    File {
        runs: bool,
    },
}

/// **One entry**, its path checked as above.
#[derive(Clone, Debug)]
pub struct Entry {
    /// Down from the zip's top, each part a name.
    pub path: PathBuf,
    pub kind: Kind,
    /// Its size, inflated.
    pub size: u64,
    method: u16,
    crc: u32,
    compressed: u64,
    /// Where its data starts, once its local header is read.
    data_at: u64,
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

fn read_at(f: &File, at: u64, n: u64) -> Result<Vec<u8>> {
    let mut buf = vec![0; usize::try_from(n)?];
    f.read_exact_at(&mut buf, at)
        .map_err(|_| anyhow!("it ends before its own directory says it does"))?;
    Ok(buf)
}

/// **A name in it as a path**: down from its top, each part a name. One
/// that starts with `/` has an empty first part.
fn path_of(name: &str) -> Option<PathBuf> {
    if name.is_empty()
        || name.len() > 1024
        || name.contains('\\')
        || name.chars().any(char::is_control)
    {
        return None;
    }
    let mut p = PathBuf::new();
    for part in name.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.len() > 255 {
            return None;
        }
        p.push(part);
    }
    Some(p)
}

/// **Its entries, in its directory's order**, every one checked as above.
pub fn entries(f: &File) -> Result<Vec<Entry>> {
    let len = f.metadata().context("reading its size")?.len();
    if len < END as u64 {
        bail!("it isn't a zip: it's {len} bytes");
    }
    let tail_len = len.min(END as u64 + 0xFFFF);
    let tail = read_at(f, len - tail_len, tail_len)?;
    // **The end record whose comment ends the file**: nothing after it.
    let end = (0..=tail.len() - END)
        .rev()
        .find(|&i| {
            tail[i..i + 4] == *b"PK\x05\x06"
                && i + END + u16_at(&tail, i + 20) as usize == tail.len()
        })
        .context("it isn't a zip: it has no end record at its end")?;
    let e = &tail[end..];
    let end_at = len - tail_len + end as u64;
    let (here, total) = (u16_at(e, 8), u16_at(e, 10));
    let (dir_len, dir_at) = (u64::from(u32_at(e, 12)), u64::from(u32_at(e, 16)));
    if u16_at(e, 4) != 0 || u16_at(e, 6) != 0 || here != total {
        bail!("it's a zip split in parts, which the harness doesn't read");
    }
    let zip64 = total == 0xFFFF
        || dir_len == 0xFFFF_FFFF
        || dir_at == 0xFFFF_FFFF
        || (end_at >= 20 && read_at(f, end_at - 20, 4)? == b"PK\x06\x07");
    if zip64 {
        bail!("it's a ZIP64, which the harness doesn't read");
    }
    // **Its directory ends where its end record starts**, so nothing is
    // between them, and nothing is before its first entry but entries.
    if dir_at.checked_add(dir_len) != Some(end_at) || dir_len > DIRECTORY_MAX {
        bail!("its directory isn't where its end record says");
    }
    let dir = read_at(f, dir_at, dir_len)?;
    let (mut out, mut names, mut sum) = (Vec::new(), HashSet::new(), 0u64);
    let mut at = 0usize;
    for _ in 0..total {
        let h = dir.get(at..at + 46).context("its directory ends early")?;
        if h[..4] != *b"PK\x01\x02" {
            bail!("its directory isn't a zip's");
        }
        let (n, x, c) = (
            u16_at(h, 28) as usize,
            u16_at(h, 30) as usize,
            u16_at(h, 32) as usize,
        );
        let raw = dir
            .get(at + 46..at + 46 + n)
            .context("its directory ends early")?;
        let name = std::str::from_utf8(raw)
            .ok()
            .context("an entry's name isn't text")?
            .to_string();
        at += 46 + n + x + c;
        let (made_by, flags, method) = (u16_at(h, 4), u16_at(h, 8), u16_at(h, 10));
        let (crc, compressed, size) = (
            u32_at(h, 16),
            u64::from(u32_at(h, 20)),
            u64::from(u32_at(h, 24)),
        );
        let (disk, external, local) = (u16_at(h, 34), u32_at(h, 38), u64::from(u32_at(h, 42)));
        // Bit 0 and bit 6: encrypted.
        if flags & 0x41 != 0 {
            bail!("{name} is encrypted");
        }
        if method != 0 && method != 8 {
            bail!("{name} is compressed in a way the harness doesn't read (method {method})");
        }
        if disk != 0 || [compressed, size, local].contains(&0xFFFF_FFFF) {
            bail!("{name} is ZIP64's, which the harness doesn't read");
        }
        if method == 0 && compressed != size {
            bail!("{name} is stored, but its sizes differ");
        }
        // **Its Unix mode**, where a Unix or a Mac made it.
        let mode = if matches!(made_by >> 8, 3 | 19) {
            external >> 16
        } else {
            0
        };
        let named_folder = name.ends_with('/');
        let kind = match mode & 0o170_000 {
            0 if named_folder => Kind::Folder,
            0 | 0o100_000 if !named_folder => Kind::File {
                runs: mode & 0o111 != 0,
            },
            0o040_000 => Kind::Folder,
            0o120_000 => bail!("{name} is a link, which no bundle the harness unpacks holds"),
            _ => bail!("{name} isn't a file or a folder"),
        };
        if kind == Kind::Folder && size != 0 {
            bail!("{name} is a folder with something in it");
        }
        let path = path_of(name.strip_suffix('/').unwrap_or(&name))
            .with_context(|| format!("{name:?} isn't a path inside it"))?;
        if !names.insert(path.clone()) {
            bail!("{name} is in it twice");
        }
        if size > FILE_MAX {
            bail!("{name} is bigger than the {FILE_MAX} bytes a file in it may be");
        }
        sum += size;
        if sum > TOTAL_MAX {
            bail!("its files hold more than the {TOTAL_MAX} bytes a bundle may");
        }
        out.push((
            raw.to_vec(),
            local,
            Entry {
                path,
                kind,
                size,
                method,
                crc,
                compressed,
                data_at: 0,
            },
        ));
    }
    if at != dir.len() {
        bail!("its directory holds more than its end record says");
    }
    // **No file where another entry needs a folder.**
    let files: HashSet<&Path> = out
        .iter()
        .filter(|(_, _, e)| e.kind != Kind::Folder)
        .map(|(_, _, e)| e.path.as_path())
        .collect();
    for (_, _, e) in &out {
        if let Some(a) = e.path.ancestors().skip(1).find(|a| files.contains(a)) {
            bail!(
                "{} is in {}, which is a file",
                e.path.display(),
                a.display()
            );
        }
    }
    // **Each local header names its entry as the directory does**, and its
    // data ends before the next begins and before the directory.
    let mut spans = Vec::new();
    for (raw, local, e) in &mut out {
        let h = read_at(f, *local, 30)?;
        if h[..4] != *b"PK\x03\x04" {
            bail!("{} isn't where its directory says", e.path.display());
        }
        let (n, x) = (u64::from(u16_at(&h, 26)), u64::from(u16_at(&h, 28)));
        if read_at(f, *local + 30, n)? != *raw {
            bail!("{}'s own header names another", e.path.display());
        }
        e.data_at = *local + 30 + n + x;
        let ends = e.data_at + e.compressed;
        if ends > dir_at {
            bail!("{}'s data runs into its directory", e.path.display());
        }
        spans.push((*local, ends));
    }
    spans.sort_unstable();
    if spans.windows(2).any(|w| w[1].0 < w[0].1) {
        bail!("two of its entries share their data, as a zip bomb's do");
    }
    Ok(out.into_iter().map(|(_, _, e)| e).collect())
}

/// **A file's contents**, inflated to the size its directory says and no
/// more, and checked against its CRC-32.
pub fn read(f: &File, e: &Entry) -> Result<Vec<u8>> {
    let raw = read_at(f, e.data_at, e.compressed)?;
    let data = if e.method == 8 {
        let limit = usize::try_from(e.size)?;
        miniz_oxide::inflate::decompress_to_vec_with_limit(&raw, limit).map_err(|_| {
            anyhow!(
                "{} doesn't inflate to the {} bytes its directory says",
                e.path.display(),
                e.size
            )
        })?
    } else {
        raw
    };
    if data.len() as u64 != e.size {
        bail!(
            "{} is {} bytes, not the {} its directory says",
            e.path.display(),
            data.len(),
            e.size
        );
    }
    if crate::xdc::crc32(&data) != e.crc {
        bail!("{} isn't what its CRC-32 says", e.path.display());
    }
    Ok(data)
}

/// **A zip for a test**: each entry `(name, its maker's Unix mode, data)`,
/// deflated when that's smaller, made by a Unix.
#[cfg(any(test, feature = "test-support"))]
pub fn test_zip(files: &[(&str, u32, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut dir = Vec::new();
    for (name, mode, data) in files {
        let off = out.len() as u32;
        let crc = crate::xdc::crc32(data);
        let deflated = miniz_oxide::deflate::compress_to_vec(data, 6);
        let (method, body): (u16, &[u8]) = if deflated.len() < data.len() {
            (8, &deflated)
        } else {
            (0, data)
        };
        let n = name.as_bytes();
        let fixed = |made_by: Option<u16>| {
            let mut h = Vec::new();
            if let Some(m) = made_by {
                h.extend_from_slice(&m.to_le_bytes());
            }
            h.extend_from_slice(&20u16.to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes());
            h.extend_from_slice(&method.to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes());
            h.extend_from_slice(&0x21u16.to_le_bytes());
            h.extend_from_slice(&crc.to_le_bytes());
            h.extend_from_slice(&(body.len() as u32).to_le_bytes());
            h.extend_from_slice(&(data.len() as u32).to_le_bytes());
            h.extend_from_slice(&(n.len() as u16).to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes());
            h
        };
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&fixed(None));
        out.extend_from_slice(n);
        out.extend_from_slice(body);
        dir.extend_from_slice(b"PK\x01\x02");
        dir.extend_from_slice(&fixed(Some(3 << 8 | 20)));
        dir.extend_from_slice(&[0; 6]); // comment, disk, internal
        dir.extend_from_slice(&(mode << 16).to_le_bytes());
        dir.extend_from_slice(&off.to_le_bytes());
        dir.extend_from_slice(n);
    }
    let (dir_at, dir_len) = (out.len() as u32, dir.len() as u32);
    out.extend_from_slice(&dir);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&dir_len.to_le_bytes());
    out.extend_from_slice(&dir_at.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[cfg(test)]
mod tests;
