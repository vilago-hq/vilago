//! **A zip read without trusting it** (Ponto step 10b4b): what a bundle's
//! maker could put in one to be read as something else is refused.

use super::*;

fn file_of(tag: &str, bytes: &[u8]) -> File {
    let dir = crate::test_support::scratch(tag);
    let p = dir.join("z.zip");
    std::fs::write(&p, bytes).unwrap();
    File::open(p).unwrap()
}

fn refused(tag: &str, bytes: &[u8]) -> String {
    format!("{:#}", entries(&file_of(tag, bytes)).unwrap_err())
}

const BIG: &[u8] = &[b'a'; 4096];

/// **Files and folders, read back as they were**: stored and deflated, a
/// folder named with its `/` and one by its mode, a file that runs and one
/// that doesn't, and a file a Unix made with no type in its mode.
#[test]
fn a_zips_files_and_folders_are_read_back() {
    let z = test_zip(&[
        ("manifest.json", 0o100_644, b"{}"),
        ("server/", 0o040_755, b""),
        ("bin", 0o040_755, b""),
        ("server/index.js", 0o644, BIG),
        ("bin/run", 0o100_755, b"#!/bin/sh\n"),
    ]);
    let f = file_of("unzip-ok", &z);
    let all = entries(&f).unwrap();
    let got: Vec<(String, Kind, u64)> = all
        .iter()
        .map(|e| (e.path.display().to_string(), e.kind, e.size))
        .collect();
    assert_eq!(
        got,
        [
            ("manifest.json".into(), Kind::File { runs: false }, 2),
            ("server".into(), Kind::Folder, 0),
            ("bin".into(), Kind::Folder, 0),
            ("server/index.js".into(), Kind::File { runs: false }, 4096),
            ("bin/run".into(), Kind::File { runs: true }, 10),
        ]
    );
    assert_eq!(all[3].method, 8, "deflated");
    assert_eq!(all[0].method, 0, "stored");
    assert_eq!(read(&f, &all[0]).unwrap(), b"{}");
    assert_eq!(read(&f, &all[3]).unwrap(), BIG);
    assert_eq!(read(&f, &all[4]).unwrap(), b"#!/bin/sh\n");
}

/// **A path that isn't one inside it is refused**: absolute, `..`, `.`, an
/// empty part, a backslash, a control character, or too long.
#[test]
fn a_path_outside_it_is_refused() {
    for name in [
        "/etc/passwd",
        "../x",
        "a/../../x",
        "./x",
        "a//b",
        "a\\..\\b",
        "a\nb",
        "",
        &("a/".repeat(600) + "f"),
        &"x".repeat(256),
    ] {
        let said = refused("unzip-path", &test_zip(&[(name, 0o644, b"x")]));
        assert!(said.contains("isn't a path inside it"), "{name:?}: {said}");
    }
    assert_eq!(path_of("a/b.js"), Some(PathBuf::from("a/b.js")));
    assert_eq!(
        path_of(&"x".repeat(255)).map(|p| p.as_os_str().len()),
        Some(255)
    );
}

/// **Nothing but files and folders**: a link, a FIFO, a device; a folder
/// with data; a name twice; and a file where another entry needs a
/// folder, either way round.
#[test]
fn only_files_and_folders_once_each() {
    let said = refused("unzip-link", &test_zip(&[("l", 0o120_777, b"/etc/passwd")]));
    assert!(said.contains("l is a link"), "{said}");
    for mode in [0o010_644, 0o020_644, 0o060_644, 0o140_644] {
        let said = refused("unzip-odd", &test_zip(&[("p", mode, b"")]));
        assert!(
            said.contains("p isn't a file or a folder"),
            "{mode:o}: {said}"
        );
    }
    let said = refused("unzip-folder-file", &test_zip(&[("d/", 0o100_644, b"")]));
    assert!(said.contains("isn't a file or a folder"), "{said}");
    let said = refused("unzip-full-folder", &test_zip(&[("d/", 0o040_755, b"x")]));
    assert!(said.contains("a folder with something in it"), "{said}");
    let said = refused(
        "unzip-twice",
        &test_zip(&[("a", 0o644, b"1"), ("a", 0o644, b"2")]),
    );
    assert!(said.contains("a is in it twice"), "{said}");
    let said = refused(
        "unzip-twice-folder",
        &test_zip(&[("a/", 0o040_755, b""), ("a", 0o040_755, b"")]),
    );
    assert!(said.contains("a is in it twice"), "{said}");
    for files in [
        [("a", 0o644, &b"1"[..]), ("a/b", 0o644, &b"2"[..])],
        [("a/b/c", 0o644, &b"2"[..]), ("a/b", 0o644, &b"1"[..])],
    ] {
        let said = refused("unzip-file-folder", &test_zip(&files));
        assert!(said.contains(", which is a file"), "{said}");
    }
}

/// Byte `at` of `z`, changed.
fn with(mut z: Vec<u8>, at: usize, bytes: &[u8]) -> Vec<u8> {
    z[at..at + bytes.len()].copy_from_slice(bytes);
    z
}

/// Where the directory's first entry starts, in a zip [`test_zip`] made.
fn dir_at(z: &[u8]) -> usize {
    u32_at(z, z.len() - 6) as usize
}

/// Where its directory's entry `i` starts.
fn entry_at(z: &[u8], i: usize) -> usize {
    let mut at = dir_at(z);
    for _ in 0..i {
        at += 46
            + [28, 30, 32]
                .iter()
                .map(|o| u16_at(z, at + o) as usize)
                .sum::<usize>();
    }
    at
}

/// **What a zip says of itself is held to**: encrypted, a method it
/// doesn't read, sizes that differ for a stored file, a file too big, all
/// of them too big, a name that isn't text, ZIP64's marks, and parts.
#[test]
fn what_an_entry_says_is_held_to() {
    let z = test_zip(&[("a", 0o644, b"x")]);
    let d = dir_at(&z);
    let said = refused(
        "unzip-encrypted",
        &with(z.clone(), d + 8, &1u16.to_le_bytes()),
    );
    assert!(said.contains("a is encrypted"), "{said}");
    let said = refused(
        "unzip-strong",
        &with(z.clone(), d + 8, &0x40u16.to_le_bytes()),
    );
    assert!(said.contains("a is encrypted"), "{said}");
    let said = refused(
        "unzip-method",
        &with(z.clone(), d + 10, &12u16.to_le_bytes()),
    );
    assert!(said.contains("(method 12)"), "{said}");
    let said = refused(
        "unzip-stored",
        &with(z.clone(), d + 24, &2u32.to_le_bytes()),
    );
    assert!(said.contains("stored, but its sizes differ"), "{said}");
    let said = refused("unzip-name", &with(z.clone(), d + 46, &[0xff]));
    assert!(said.contains("name isn't text"), "{said}");
    for (at, v) in [(d + 20, 0xFFFF_FFFFu32), (d + 42, 0xFFFF_FFFF)] {
        let said = refused("unzip-zip64", &with(z.clone(), at, &v.to_le_bytes()));
        assert!(said.contains("ZIP64"), "{said}");
    }
    let said = refused("unzip-disk", &with(z.clone(), d + 34, &1u16.to_le_bytes()));
    assert!(said.contains("ZIP64"), "{said}");
    let end = z.len() - 22;
    let said = refused(
        "unzip-parts",
        &with(z.clone(), end + 4, &1u16.to_le_bytes()),
    );
    assert!(said.contains("split in parts"), "{said}");
    let said = refused(
        "unzip-parts-2",
        &with(z.clone(), end + 6, &1u16.to_le_bytes()),
    );
    assert!(said.contains("split in parts"), "{said}");
    let said = refused(
        "unzip-parts-3",
        &with(z.clone(), end + 8, &2u16.to_le_bytes()),
    );
    assert!(said.contains("split in parts"), "{said}");
    let said = refused(
        "unzip-64-total",
        &with(with(z.clone(), end + 8, &[0xff; 2]), end + 10, &[0xff; 2]),
    );
    assert!(said.contains("ZIP64"), "{said}");
    // A ZIP64 locator just before the end record.
    let mut loc = z[..end].to_vec();
    loc.extend_from_slice(b"PK\x06\x07");
    loc.extend_from_slice(&[0; 16]);
    loc.extend_from_slice(&z[end..]);
    let said = refused("unzip-locator", &loc);
    assert!(said.contains("ZIP64"), "{said}");
    // **Bigger than it may be**, by what its directory claims.
    let said = refused(
        "unzip-file-max",
        &with(
            with(z.clone(), d + 10, &8u16.to_le_bytes()),
            d + 24,
            &((FILE_MAX + 1) as u32).to_le_bytes(),
        ),
    );
    assert!(said.contains("bigger than the"), "{said}");
    let at_most = (FILE_MAX as u32).to_le_bytes();
    let five: Vec<(String, u32, &[u8])> = (0..5)
        .map(|i| (format!("f{i}"), 0o644, &b"x"[..]))
        .collect();
    let five: Vec<(&str, u32, &[u8])> = five.iter().map(|(n, m, d)| (n.as_str(), *m, *d)).collect();
    let mut z5 = test_zip(&five);
    for i in 0..5 {
        let at = entry_at(&z5, i);
        z5 = with(z5, at + 10, &8u16.to_le_bytes());
        z5 = with(z5, at + 24, &at_most);
    }
    let said = refused("unzip-total-max", &z5);
    assert!(said.contains("its files hold more than"), "{said}");
}

/// **Nothing before it, nothing after, nothing it says twice**: data before
/// its first entry, data after its end record, a directory that isn't
/// where it says, a local header that names another, one that isn't
/// there, data that runs into the directory, and two entries that share
/// their data.
#[test]
fn a_zip_means_one_thing() {
    let z = test_zip(&[("a", 0o644, b"one"), ("b", 0o644, b"two")]);
    let mut before = b"MZ".to_vec();
    before.extend_from_slice(&z);
    assert!(refused("unzip-before", &before).contains("isn't where its end record says"));
    let mut after = z.clone();
    after.extend_from_slice(b"junk");
    assert!(refused("unzip-after", &after).contains("no end record at its end"));
    assert!(refused("unzip-short", b"PK").contains("it's 2 bytes"));
    let d = dir_at(&z);
    let n = z.len();
    let said = refused(
        "unzip-dir-len",
        &with(z.clone(), n - 10, &((n - 22 - d) as u32 - 1).to_le_bytes()),
    );
    assert!(said.contains("isn't where its end record says"), "{said}");
    // One entry fewer in the end record than in the directory.
    let said = refused(
        "unzip-dir-more",
        &with(
            with(z.clone(), n - 14, &1u16.to_le_bytes()),
            n - 12,
            &1u16.to_le_bytes(),
        ),
    );
    assert!(
        said.contains("holds more than its end record says"),
        "{said}"
    );
    let said = refused(
        "unzip-dir-fewer",
        &with(
            with(z.clone(), n - 14, &3u16.to_le_bytes()),
            n - 12,
            &3u16.to_le_bytes(),
        ),
    );
    assert!(said.contains("its directory ends early"), "{said}");
    let said = refused("unzip-dir-sig", &with(z.clone(), d, b"PK\x09\x09"));
    assert!(said.contains("isn't a zip's"), "{said}");
    // The second entry's local header names `a`.
    let b = entry_at(&z, 1);
    let second = u32_at(&z, b + 42) as usize;
    let said = refused("unzip-local-name", &with(z.clone(), second + 30, b"a"));
    assert!(said.contains("b's own header names another"), "{said}");
    let said = refused("unzip-local-sig", &with(z.clone(), second, b"PK\x09\x09"));
    assert!(said.contains("b isn't where its directory says"), "{said}");
    // The second's data claimed longer, into the directory.
    let said = refused(
        "unzip-into-dir",
        &with(
            with(z.clone(), b + 20, &100u32.to_le_bytes()),
            b + 10,
            &8u16.to_le_bytes(),
        ),
    );
    assert!(said.contains("b's data runs into its directory"), "{said}");
}

/// **Two entries whose data overlap**, each header its own: refused.
#[test]
fn entries_that_share_their_data_are_refused() {
    // `a`'s data claimed to run on over `b`'s header.
    let z = test_zip(&[("a", 0o644, b"1"), ("b", 0o644, b"2")]);
    let d = dir_at(&z);
    let mut z = with(z, d + 20, &10u32.to_le_bytes());
    z = with(z, d + 24, &10u32.to_le_bytes());
    let said = refused("unzip-span", &z);
    assert!(said.contains("share their data"), "{said}");
}

/// **A file is what its directory says**: inflated to its size and no
/// more, at its size, with its CRC-32.
#[test]
fn a_files_contents_are_checked_as_read() {
    let z = test_zip(&[("big", 0o644, BIG), ("small", 0o644, b"abc")]);
    let d = dir_at(&z);
    let f = file_of(
        "unzip-crc",
        &with(z.clone(), entry_at(&z, 1) + 16, &0u32.to_le_bytes()),
    );
    let all = entries(&f).unwrap();
    assert!(format!("{:#}", read(&f, &all[1]).unwrap_err()).contains("isn't what its CRC-32 says"));
    // Said smaller than it inflates to.
    let f = file_of(
        "unzip-inflate",
        &with(z.clone(), d + 24, &100u32.to_le_bytes()),
    );
    let all = entries(&f).unwrap();
    let said = format!("{:#}", read(&f, &all[0]).unwrap_err());
    assert!(said.contains("doesn't inflate to the 100 bytes"), "{said}");
    // Said bigger than it inflates to.
    let f = file_of(
        "unzip-short-file",
        &with(z.clone(), d + 24, &5000u32.to_le_bytes()),
    );
    let all = entries(&f).unwrap();
    let said = format!("{:#}", read(&f, &all[0]).unwrap_err());
    assert!(said.contains("is 4096 bytes, not the 5000"), "{said}");
}
