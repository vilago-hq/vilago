//! **The ring app's form** (#1023, LLD "What the ring sends"): the
//! `multipart/form-data` body the Pebble app posts, read from a bounded
//! buffer, and nothing else. Parts it knows: `transcription`, `audio`,
//! `test`, `recordedAt`; any other is ignored. Anything malformed is
//! refused, never a panic.

/// The most words a note may carry: a five-minute recording's worth, twice.
pub(crate) const WORDS_MAX: usize = 16 * 1024;
const NAME_MAX: usize = 64;
const FILENAME_MAX: usize = 200;
const HEAD_MAX: usize = 2048;
/// The app sends four parts; a form of more is not the app's.
const PARTS_MAX: usize = 16;

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Form {
    pub(crate) transcription: Option<String>,
    pub(crate) audio: Option<Audio>,
    pub(crate) test: bool,
    pub(crate) recorded_at: Option<u64>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Audio {
    pub(crate) name: String,
    pub(crate) bytes: Vec<u8>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Bad {
    Malformed,
    TooLong,
}

/// The boundary of a `multipart/form-data` content type; `None` for any
/// other type, or a boundary RFC 2046 would not allow.
pub(crate) fn boundary(content_type: &str) -> Option<String> {
    let mut params = content_type.split(';');
    if !params
        .next()?
        .trim()
        .eq_ignore_ascii_case("multipart/form-data")
    {
        return None;
    }
    params.find_map(|p| {
        let (k, v) = p.split_once('=')?;
        if !k.trim().eq_ignore_ascii_case("boundary") {
            return None;
        }
        let v = v.trim().trim_matches('"');
        (!v.is_empty() && v.len() <= 70).then(|| v.to_string())
    })
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// **The form in `body`**, split on `boundary`.
pub(crate) fn parse(body: &[u8], boundary: &str) -> Result<Form, Bad> {
    let delim = format!("--{boundary}").into_bytes();
    let sep = [b"\r\n".as_slice(), &delim].concat();
    let first = find(body, &delim).ok_or(Bad::Malformed)?;
    let mut rest = &body[first + delim.len()..];
    let mut form = Form::default();
    // **Only the four names it reads are checked for a second copy**, and
    // the parts are counted (the final review's I1): a list of every name
    // compared with every other was quadratic in an 8 MiB body.
    let mut had = [false; 4];
    let mut parts = 0;
    loop {
        if rest.starts_with(b"--") {
            return Ok(form);
        }
        rest = rest.strip_prefix(b"\r\n").ok_or(Bad::Malformed)?;
        let end = find(rest, &sep).ok_or(Bad::Malformed)?;
        let part = &rest[..end];
        rest = &rest[end + sep.len()..];
        let head_end = find(part, b"\r\n\r\n").ok_or(Bad::Malformed)?;
        let (head, content) = (&part[..head_end], &part[head_end + 4..]);
        parts += 1;
        if parts > PARTS_MAX {
            return Err(Bad::Malformed);
        }
        let (name, filename) = disposition(head)?;
        if let Some(i) = ["transcription", "audio", "test", "recordedAt"]
            .iter()
            .position(|k| *k == name)
        {
            if std::mem::replace(&mut had[i], true) {
                return Err(Bad::Malformed);
            }
        }
        match name.as_str() {
            "transcription" => {
                if content.len() > WORDS_MAX {
                    return Err(Bad::TooLong);
                }
                let words = std::str::from_utf8(content).map_err(|_| Bad::Malformed)?;
                form.transcription = Some(words.to_string());
            }
            "audio" => {
                form.audio = Some(Audio {
                    name: filename.unwrap_or_default(),
                    bytes: content.to_vec(),
                })
            }
            "test" => form.test = content == b"true",
            "recordedAt" => {
                form.recorded_at = std::str::from_utf8(content)
                    .ok()
                    .and_then(|t| t.trim().parse().ok())
            }
            _ => {}
        }
    }
}

/// A part's `name`, and its `filename` when it has one, from its headers.
fn disposition(head: &[u8]) -> Result<(String, Option<String>), Bad> {
    if head.len() > HEAD_MAX {
        return Err(Bad::Malformed);
    }
    let head = std::str::from_utf8(head).map_err(|_| Bad::Malformed)?;
    for line in head.split("\r\n") {
        let (k, v) = line.split_once(':').ok_or(Bad::Malformed)?;
        if !k.trim().eq_ignore_ascii_case("content-disposition") {
            continue;
        }
        let name = param(v, "name").ok_or(Bad::Malformed)?;
        let filename = param(v, "filename");
        if name.is_empty()
            || name.len() > NAME_MAX
            || filename.as_ref().is_some_and(|f| f.len() > FILENAME_MAX)
        {
            return Err(Bad::Malformed);
        }
        return Ok((name, filename));
    }
    Err(Bad::Malformed)
}

/// `key="value"` from a header's parameters.
fn param(v: &str, key: &str) -> Option<String> {
    v.split(';').skip(1).find_map(|p| {
        let (k, val) = p.split_once('=')?;
        (k.trim() == key).then(|| val.trim().trim_matches('"').to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(name: &str, extra: &str, body: &[u8]) -> Vec<u8> {
        let mut v =
            format!("--BOUNDARY\r\nContent-Disposition: form-data; name=\"{name}\"{extra}\r\n\r\n")
                .into_bytes();
        v.extend_from_slice(body);
        v.extend_from_slice(b"\r\n");
        v
    }

    fn body(parts: &[Vec<u8>]) -> Vec<u8> {
        let mut v: Vec<u8> = parts.concat();
        v.extend_from_slice(b"--BOUNDARY--\r\n");
        v
    }

    /// **The app's own test event**, as `IndexWebhookTestEventPayloadTest`
    /// lays it out (coredevices/mobileapp 1.15.0.1).
    #[test]
    fn the_apps_test_event_reads_as_a_test() {
        let b = body(&[
            part("transcription", "", b"Index webhook test event"),
            part("test", "", b"true"),
            part("recordedAt", "", b"1760786400000"),
            part("client", "", b"ring"),
        ]);
        let f = parse(&b, "BOUNDARY").unwrap();
        assert!(f.test);
        assert_eq!(f.transcription.as_deref(), Some("Index webhook test event"));
        assert_eq!(f.recorded_at, Some(1_760_786_400_000));
        assert!(f.audio.is_none());
    }

    /// **An older app's request** (Recueil's capture, CoreApp 1.7): audio
    /// and no transcription, and no `X-Index-*` headers.
    #[test]
    fn an_older_apps_audio_only_note_reads() {
        let audio = b"\x00\x00\x00\x1cftypM4A \r\n--BOUNDAR\r\n\x00".to_vec();
        let b = body(&[
            part("recordedAt", "", b"1760786400000"),
            part("client", "", b"ring"),
            part(
                "audio",
                "; filename=\"rec1.m4a\"\r\nContent-Type: audio/mp4",
                &audio,
            ),
        ]);
        let f = parse(&b, "BOUNDARY").unwrap();
        let a = f.audio.expect("the audio");
        assert_eq!(a.name, "rec1.m4a");
        assert_eq!(a.bytes, audio, "every byte, CRLF and all");
        assert!(f.transcription.is_none());
        assert!(!f.test);
    }

    #[test]
    fn transcription_only_and_both() {
        let only = body(&[part("transcription", "", "call me in 5 minutes".as_bytes())]);
        assert_eq!(
            parse(&only, "BOUNDARY").unwrap().transcription.as_deref(),
            Some("call me in 5 minutes")
        );
        let both = body(&[
            part("audio", "; filename=\"r.m4a\"", b"abc"),
            part("transcription", "", "über".as_bytes()),
        ]);
        let f = parse(&both, "BOUNDARY").unwrap();
        assert_eq!(f.transcription.as_deref(), Some("über"));
        assert_eq!(f.audio.unwrap().bytes, b"abc");
    }

    #[test]
    fn the_boundary_comes_from_the_content_type() {
        assert_eq!(
            boundary("multipart/form-data; boundary=abc").as_deref(),
            Some("abc")
        );
        assert_eq!(
            boundary("Multipart/Form-Data; charset=utf-8; boundary=\"a b\"").as_deref(),
            Some("a b")
        );
        assert!(boundary("application/json").is_none());
        assert!(boundary("multipart/form-data").is_none());
        assert!(boundary(&format!("multipart/form-data; boundary={}", "x".repeat(71))).is_none());
    }

    /// **What is not the app's form is refused, never a panic** (Review
    /// Focus 4).
    #[test]
    fn a_malformed_form_is_refused() {
        let good = part("transcription", "", b"hi");
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("no opening delimiter", b"hello".to_vec()),
            ("no closing delimiter", good.clone()),
            (
                "no blank line",
                b"--BOUNDARY\r\nContent-Disposition: form-data; name=\"x\"\r\nhi\r\n--BOUNDARY--\r\n"
                    .to_vec(),
            ),
            ("no name", body(&[b"--BOUNDARY\r\nContent-Disposition: form-data\r\n\r\nhi\r\n".to_vec()])),
            ("a part twice", body(&[good.clone(), good.clone()])),
            ("not utf-8", body(&[part("transcription", "", b"\xff\xfe")])),
            (
                "a huge filename",
                body(&[part("audio", &format!("; filename=\"{}\"", "a".repeat(10 * 1024)), b"x")]),
            ),
            ("no disposition", body(&[b"--BOUNDARY\r\nX-Other: 1\r\n\r\nhi\r\n".to_vec()])),
        ];
        for (what, b) in cases {
            assert_eq!(parse(&b, "BOUNDARY"), Err(Bad::Malformed), "{what}");
        }
    }

    #[test]
    fn too_many_words_are_refused() {
        let b = body(&[part("transcription", "", &vec![b'a'; WORDS_MAX + 1])]);
        assert_eq!(parse(&b, "BOUNDARY"), Err(Bad::TooLong));
        let ok = body(&[part("transcription", "", &vec![b'a'; WORDS_MAX])]);
        assert!(parse(&ok, "BOUNDARY").is_ok());
    }

    /// **A form of many parts is refused, and quickly** (the final review's
    /// I1): the app sends four; one with thousands of names must not tie up
    /// the runtime comparing them.
    #[test]
    fn a_form_of_many_parts_is_refused() {
        let parts: Vec<Vec<u8>> = (0..100_000)
            .map(|n| part(&format!("p{n}"), "", b"x"))
            .collect();
        let b = body(&parts);
        let began = std::time::Instant::now();
        assert_eq!(parse(&b, "BOUNDARY"), Err(Bad::Malformed));
        assert!(
            began.elapsed() < std::time::Duration::from_secs(1),
            "{:?}",
            began.elapsed()
        );
        // An unknown part twice is no harm; a known one twice is refused.
        let b = body(&[
            part("foo", "", b"1"),
            part("foo", "", b"2"),
            part("transcription", "", b"hi"),
        ]);
        assert_eq!(
            parse(&b, "BOUNDARY").unwrap().transcription.as_deref(),
            Some("hi")
        );
    }

    /// **The shape Ktor writes** (the app's HTTP client): an unquoted name,
    /// and a length on the part.
    #[test]
    fn the_apps_client_shape_reads() {
        let b = b"--BOUNDARY\r\nContent-Disposition: form-data; name=transcription\r\n\
            Content-Length: 7\r\n\r\ncall me\r\n--BOUNDARY--\r\n";
        assert_eq!(
            parse(b, "BOUNDARY").unwrap().transcription.as_deref(),
            Some("call me")
        );
    }

    #[test]
    fn unknown_parts_are_ignored() {
        let b = body(&[part("foo", "", b"bar"), part("transcription", "", b"hi")]);
        assert_eq!(
            parse(&b, "BOUNDARY").unwrap().transcription.as_deref(),
            Some("hi")
        );
    }
}
