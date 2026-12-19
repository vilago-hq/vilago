//! A minimal zip writer — the `.xdc` builder. Each file is deflated when that
//! makes it smaller, and stored otherwise.
//!
//! **Here rather than in `vilago-board` because there are two apps now.** It
//! was the board's private module until the file reviewer needed the same
//! three-file archive; a second copy would be two zip writers to keep
//! identical, and a reviewer that depended on the task board to build its own
//! asset would be a stranger dependency than moving 100 lines.
//!
//! A `.xdc` is a zip, and this is the whole of what building one needs: a
//! header, the bytes, and a central directory, per file.
//!
//! **Deflated since #803.** The Tasks app took in the Agent Config card's
//! screens and its card came to 152,658 bytes stored, over dc-core's 140 KiB
//! threshold, above which an encrypted send is split into two messages that
//! arrive an IMAP cycle apart. Deflated, its page is 41,488 bytes of 128,289
//! (MEASURED with zlib level 9, 2026-10-04). The setup screens still to come
//! would have pushed it far past the threshold stored. `miniz_oxide`'s raw
//! deflate is what zip's method 8 holds; a PNG, already compressed, is
//! stored.
//!
//! Deterministic on purpose: no timestamps, and a fixed deflate level. The
//! same app produces the same bytes, so a card that did not change does not
//! look like a new one.

/// CRC-32 (IEEE), which the zip central directory requires per entry.
pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, e) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *e = c;
    }
    let mut c = 0xFFFF_FFFFu32;
    for b in data {
        c = table[((c ^ *b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

/// The deflate level: fixed, so the same file always deflates to the same
/// bytes.
const LEVEL: u8 = 9;

/// Builds a zip holding `files` as `(name, bytes)`, each deflated when that
/// is smaller and stored otherwise.
pub fn build(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut dir = Vec::new();
    for (name, data) in files {
        let off = out.len() as u32;
        let crc = crc32(data);
        let n = name.as_bytes();
        let deflated = miniz_oxide::deflate::compress_to_vec(data, LEVEL);
        // Method 8 (deflate) needs version 2.0; method 0 (stored), 1.0.
        let (method, version, body): (u16, u16, &[u8]) = if deflated.len() < data.len() {
            (8, 20, &deflated)
        } else {
            (0, 10, data)
        };

        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&version.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0x21u16.to_le_bytes()); // mod date: 1980-01-01
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(n.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(n);
        out.extend_from_slice(body);

        dir.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        dir.extend_from_slice(&20u16.to_le_bytes()); // version made by
        dir.extend_from_slice(&version.to_le_bytes()); // version needed
        dir.extend_from_slice(&0u16.to_le_bytes());
        dir.extend_from_slice(&method.to_le_bytes());
        dir.extend_from_slice(&0u16.to_le_bytes());
        dir.extend_from_slice(&0x21u16.to_le_bytes());
        dir.extend_from_slice(&crc.to_le_bytes());
        dir.extend_from_slice(&(body.len() as u32).to_le_bytes());
        dir.extend_from_slice(&(data.len() as u32).to_le_bytes());
        dir.extend_from_slice(&(n.len() as u16).to_le_bytes());
        dir.extend_from_slice(&0u16.to_le_bytes()); // extra
        dir.extend_from_slice(&0u16.to_le_bytes()); // comment
        dir.extend_from_slice(&0u16.to_le_bytes()); // disk
        dir.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        dir.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        dir.extend_from_slice(&off.to_le_bytes());
        dir.extend_from_slice(n);
    }
    let dir_off = out.len() as u32;
    let dir_len = dir.len() as u32;
    out.extend_from_slice(&dir);

    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk
    out.extend_from_slice(&0u16.to_le_bytes()); // dir start disk
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&dir_len.to_le_bytes());
    out.extend_from_slice(&dir_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out
}

/// **The script every app we ship carries, to report the device's time zone**
/// (#825, #863).
///
/// **Only while the device disagrees with the harness, and only once per open.**
/// The app tells it the zone the harness holds for the person and whether they
/// were already asked about a different one (`window.vilagoZoneKnown`, from the
/// newest facts once the app's replay is done); it sends `{type: "zone",
/// timeZone}` when `Intl`'s zone differs and they were not. So a device in the
/// stored zone sends nothing, ever: dc-core never prunes an app's update log,
/// and an update on every open would grow it without end (review of #887).
/// After travel it sends on each open until the harness moves the zone (a
/// device-set one, on the second report in a row) or asks (one the person
/// said). An app that is told no zone -- one that gets no facts, as the
/// reviewer does -- sends nothing; the Tasks card, in every 1:1, does.
/// MEASURED 2026-10-05 that a webXDC app reads the device's real IANA zone
/// through `Intl` and that its update reaches the harness.
///
/// **Off unless the card is built for a person's 1:1 with their own agent.**
/// An app cannot see which chat it is in, and an update goes to every member,
/// so in a group it would tell the room where somebody is. [`report_zone`]
/// turns it on for the one chat where it belongs, and the harness refuses a
/// report from anywhere else (`zone_reports.rs`): dc-core records no sender
/// for an update.
///
/// Every app's page carries this exactly: `every_app_reports_its_zone`.
pub const ZONE_REPORT: &str = r#"<script>
/* vilago: report this device's time zone (#825, #863) */
(function () {
  var REPORT = /*ZONE*/false/*ZONE_END*/;
  var sent = false;
  // The app sets window.vilagoZoneKnown = {zone, settled} from the harness's
  // newest word, once its replay is done, and calls this. Either may happen
  // first, so this also looks when it loads.
  window.vilagoZone = function () {
    var known = window.vilagoZoneKnown;
    if (!REPORT || sent || !known || known.settled || !window.webxdc) return;
    try {
      var zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
      if (!zone || zone === known.zone) return;
      sent = true;
      window.webxdc.sendUpdate({ payload: { type: "zone", timeZone: zone } }, "");
    } catch (e) {}
  };
  window.vilagoZone();
})();
</script>"#;

const ZONE_OFF: &str = "/*ZONE*/false/*ZONE_END*/";

/// `page` with [`ZONE_REPORT`] turned on, or unchanged when `on` is false.
///
/// Refused unless the page carries the script exactly once, so a page that
/// lost it, or carries two, fails at build rather than shipping silently.
pub fn report_zone(page: &str, on: bool) -> anyhow::Result<String> {
    if page.matches(ZONE_REPORT).count() != 1 {
        anyhow::bail!("the page does not carry the zone report exactly once");
    }
    if !on {
        return Ok(page.to_string());
    }
    let on_script = ZONE_REPORT.replace(ZONE_OFF, "/*ZONE*/true/*ZONE_END*/");
    Ok(page.replace(ZONE_REPORT, &on_script))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Every app in the tree loads `webxdc.js` before it uses
    /// `window.webxdc`.** Delta Chat defines `window.webxdc` in that file,
    /// which it serves to an app only when the page asks for it. The key card
    /// did not, and opened on a white screen on Yuki's phone and desktop
    /// (#338): its first `window.webxdc.setUpdateListener` threw a TypeError
    /// before anything was drawn. Its node tests had handed it a `webxdc` of
    /// their own, and node is not on the gate's path, so this is checked here.
    #[test]
    fn every_app_loads_webxdc_js_before_it_uses_it() {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        let mut pages = Vec::new();
        for entry in std::fs::read_dir(crates).unwrap() {
            let page = entry.unwrap().path().join("app/index.html");
            if page.is_file() {
                pages.push(page);
            }
        }
        // A scan that finds nothing checks nothing: the two apps the
        // harness sends must be among what it found.
        for app in ["vilago-board", "vilago-reviewer"] {
            assert!(
                pages.iter().any(|p| p.starts_with(crates.join(app))),
                "{app}'s app/index.html was not found among {pages:?}"
            );
        }
        const TAG: &str = r#"<script src="webxdc.js"></script>"#;
        for page in &pages {
            let html = std::fs::read_to_string(page).unwrap();
            let loads = html
                .find(TAG)
                .unwrap_or_else(|| panic!("{} never loads webxdc.js", page.display()));
            let first_use = html
                .match_indices("webxdc.")
                .map(|(i, _)| i)
                .find(|&i| !html[i..].starts_with("webxdc.js"));
            if let Some(used) = first_use {
                assert!(
                    loads < used,
                    "{} uses window.webxdc before it loads webxdc.js",
                    page.display()
                );
            }
        }
    }

    /// **Every app in the tree carries the zone report** (#825): Yuki asked for
    /// it on every xdc we ship. Found as `every_app_loads_webxdc_js_before_it_uses_it`
    /// finds them, and placed after `webxdc.js` like every other use of it.
    #[test]
    fn every_app_reports_its_zone() {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        let mut found = 0;
        for entry in std::fs::read_dir(crates).unwrap() {
            let page = entry.unwrap().path().join("app/index.html");
            if !page.is_file() {
                continue;
            }
            found += 1;
            let html = std::fs::read_to_string(&page).unwrap();
            assert_eq!(
                html.matches(ZONE_REPORT).count(),
                1,
                "{} does not carry vilago_core::xdc::ZONE_REPORT exactly once",
                page.display()
            );
            let loads = html.find(r#"<script src="webxdc.js"></script>"#).unwrap();
            assert!(
                loads < html.find(ZONE_REPORT).unwrap(),
                "{}",
                page.display()
            );
        }
        // The board and the reviewer: the key card's went with it (#1578).
        assert!(found >= 2, "only {found} apps were found");
    }

    #[test]
    fn the_zone_report_is_off_until_it_is_turned_on() {
        let page = format!("<p>x</p>{ZONE_REPORT}");
        assert_eq!(report_zone(&page, false).unwrap(), page);
        let on = report_zone(&page, true).unwrap();
        assert!(
            on.contains("var REPORT = /*ZONE*/true/*ZONE_END*/;"),
            "{on}"
        );
        assert!(!on.contains(ZONE_OFF));
        assert!(report_zone("<p>none</p>", true).is_err());
        assert!(report_zone(&format!("{page}{ZONE_REPORT}"), true).is_err());
    }

    #[test]
    fn crc32_matches_the_known_vector() {
        // "123456789" -> 0xCBF43926 is the standard CRC-32 check value. A
        // hand-rolled table is exactly the thing to pin against a published
        // number rather than against itself.
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn the_archive_is_readable_by_a_real_unzip() {
        // The bytes are written by hand, so the assertion worth making is that
        // something which is NOT this code can read them. A structural
        // self-check would agree with its own mistakes.
        // A page that deflates (#803) beside two too small to: one entry of
        // each method.
        let big = "<p>a paragraph of an app's page</p>\n".repeat(500);
        let z = build(&[
            ("index.html", b"<h1>hi</h1>".as_slice()),
            ("manifest.toml", b"name = \"t\"".as_slice()),
            ("big.html", big.as_bytes()),
        ]);
        assert!(
            z.len() < big.len(),
            "big.html was deflated: {} bytes",
            z.len()
        );
        let dir =
            crate::test_support::scratch_root().join(format!("vilagozip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.xdc");
        std::fs::write(&p, &z).unwrap();

        let Ok(out) = std::process::Command::new("unzip")
            .arg("-t")
            .arg(&p)
            .output()
        else {
            eprintln!("skipping: no unzip on this box");
            return;
        };
        let said = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(out.status.success(), "unzip -t failed: {said}");
        assert!(said.contains("No errors"), "{said}");

        let listed = std::process::Command::new("unzip")
            .arg("-p")
            .arg(&p)
            .arg("index.html")
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&listed.stdout), "<h1>hi</h1>");
        let inflated = std::process::Command::new("unzip")
            .arg("-p")
            .arg(&p)
            .arg("big.html")
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&inflated.stdout),
            big,
            "deflated and read back whole"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
