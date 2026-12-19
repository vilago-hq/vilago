//! **A relay that keeps what it is sent**, for tests that need dc-core's
//! real outgoing mail.
//!
//! Since dc-core v2.61 ("queue messages for SMTP before encryption") the
//! outgoing queue holds a message BEFORE it is encrypted and signed; dc-core
//! renders the wire form only as it sends, in code no other crate can call
//! (`mimefactory::render_queued_mail_with_context`, `pub(crate)`). Reading the
//! queue, as the hermetic tier did, now hands a recipient plaintext, which
//! vilago rightly refuses (#655). MEASURED: every walk test failed that way.
//!
//! So a test account is given this as its relay and sends for real: dc-core
//! connects over plain TCP on 127.0.0.1, logs in (it always does; any login is
//! accepted), and each message it sends is kept, with its envelope, for the
//! test to hand on. One per account, so a message is known by where it
//! arrived -- two accounts can carry one address.
//!
//! **It also gives the account a mailbox that never answers** (`imap_port`).
//! An account whose transport has no IMAP server fails each connect at once.
//! When its I/O stops, its inbox loop's wake-up channel closes, so the wait
//! before the next try ends at once too. The loop then never yields: the stop
//! waits out its 30 s timeout, and the task, which the abort cannot reach,
//! keeps a runtime thread for good. MEASURED on v2.63.0: `delete_transport`
//! took 30.0 s, the loop flooded the event channel, and five moved-address
//! tests hung. A mailbox that accepts and stays silent leaves the loop waiting
//! on a socket, where a stop reaches it.
//!
//! `std` threads, not tokio: the client side is dc-core's own, and this side
//! is a few lines of the protocol.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

/// One message as the relay received it.
#[derive(Clone, Debug)]
pub struct Caught {
    /// The envelope sender (`MAIL FROM`).
    pub from: String,
    /// The envelope recipients (`RCPT TO`), in order.
    pub to: Vec<String>,
    /// The message as sent, dot-unstuffed.
    pub data: Vec<u8>,
}

/// A relay on 127.0.0.1 that keeps every message, in the order it arrived.
pub struct SmtpSink {
    port: u16,
    imap_port: u16,
    kept: Arc<Mutex<Kept>>,
}

/// What the relay holds: the messages not yet taken, and every message's
/// recipients ever, taken or not.
#[derive(Default)]
struct Kept {
    caught: Vec<Caught>,
    sent: Vec<Vec<String>>,
}

impl SmtpSink {
    /// Listening, on a port of the system's choosing.
    pub fn start() -> SmtpSink {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port for the relay");
        let port = listener.local_addr().expect("its address").port();
        let kept: Arc<Mutex<Kept>> = Arc::default();
        let keep = kept.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let keep = keep.clone();
                std::thread::spawn(move || {
                    let _ = serve(stream, &keep);
                });
            }
        });
        SmtpSink {
            port,
            imap_port: silent_mailbox(),
            kept,
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// The mailbox that never answers (see the module's note).
    pub fn imap_port(&self) -> u16 {
        self.imap_port
    }

    /// **Take what was sent and `keep` accepts**, oldest first. The rest stays
    /// for a later take.
    pub fn take_where(&self, keep: impl Fn(&Caught) -> bool) -> Vec<Caught> {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let (taken, left): (Vec<Caught>, Vec<Caught>) =
            kept.caught.drain(..).partition(|c| keep(c));
        kept.caught = left;
        taken
    }

    /// How many messages have arrived and not been taken.
    pub fn waiting(&self) -> usize {
        self.kept
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .caught
            .len()
    }

    /// **How many messages went to somebody other than `me`**, ever, taken
    /// or not: what sending cost anybody. One to its own sender only -- the
    /// copy dc-core sends its other devices -- is no cost to anybody.
    pub fn sent_beyond(&self, me: &str) -> usize {
        let kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        kept.sent
            .iter()
            .filter(|to| to.iter().any(|t| !t.eq_ignore_ascii_case(me)))
            .count()
    }
}

/// **A port that accepts and says nothing**, holding each connection until
/// its client closes it.
fn silent_mailbox() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port for the mailbox");
    let port = listener.local_addr().expect("its address").port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut stream, &mut std::io::sink());
            });
        }
    });
    port
}

/// The address inside `<...>`, or the argument as given.
fn address_in(arg: &str) -> String {
    match (arg.find('<'), arg.find('>')) {
        (Some(a), Some(b)) if a < b => arg[a + 1..b].to_string(),
        _ => arg.trim().to_string(),
    }
}

fn serve(stream: TcpStream, keep: &Mutex<Kept>) -> std::io::Result<()> {
    let mut out = stream.try_clone()?;
    let mut lines = BufReader::new(stream);
    out.write_all(b"220 sink ESMTP\r\n")?;
    let (mut from, mut to) = (String::new(), Vec::new());
    let mut line = Vec::new();
    loop {
        line.clear();
        if lines.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        let cmd = String::from_utf8_lossy(&line).trim_end().to_string();
        let upper = cmd.to_ascii_uppercase();
        let words = cmd.split_whitespace().count();
        if upper.starts_with("EHLO") {
            out.write_all(b"250-sink\r\n250-AUTH PLAIN LOGIN\r\n250-8BITMIME\r\n250 SMTPUTF8\r\n")?;
        } else if upper.starts_with("HELO") {
            out.write_all(b"250 sink\r\n")?;
        } else if upper.starts_with("AUTH PLAIN") {
            // With the credentials on the line, or after an empty prompt.
            if words < 3 {
                out.write_all(b"334 \r\n")?;
                lines.read_until(b'\n', &mut Vec::new())?;
            }
            out.write_all(b"235 accepted\r\n")?;
        } else if upper.starts_with("AUTH LOGIN") {
            // The user may come on the line; the password always follows.
            if words < 3 {
                out.write_all(b"334 VXNlcm5hbWU6\r\n")?;
                lines.read_until(b'\n', &mut Vec::new())?;
            }
            out.write_all(b"334 UGFzc3dvcmQ6\r\n")?;
            lines.read_until(b'\n', &mut Vec::new())?;
            out.write_all(b"235 accepted\r\n")?;
        } else if upper.starts_with("MAIL FROM:") {
            from = address_in(&cmd["MAIL FROM:".len()..]);
            to.clear();
            out.write_all(b"250 ok\r\n")?;
        } else if upper.starts_with("RCPT TO:") {
            to.push(address_in(&cmd["RCPT TO:".len()..]));
            out.write_all(b"250 ok\r\n")?;
        } else if upper == "DATA" {
            out.write_all(b"354 go on\r\n")?;
            let mut data = Vec::new();
            loop {
                line.clear();
                if lines.read_until(b'\n', &mut line)? == 0 {
                    return Ok(());
                }
                if line == b".\r\n" || line == b".\n" {
                    break;
                }
                // A leading dot was doubled by the client (RFC 5321 4.5.2).
                let body = if line.starts_with(b"..") {
                    &line[1..]
                } else {
                    &line[..]
                };
                data.extend_from_slice(body);
            }
            let mut kept = keep.lock().unwrap_or_else(|e| e.into_inner());
            kept.sent.push(to.clone());
            kept.caught.push(Caught {
                from: from.clone(),
                to: std::mem::take(&mut to),
                data,
            });
            out.write_all(b"250 kept\r\n")?;
        } else if upper == "RSET" {
            from.clear();
            to.clear();
            out.write_all(b"250 ok\r\n")?;
        } else if upper == "NOOP" {
            out.write_all(b"250 ok\r\n")?;
        } else if upper == "QUIT" {
            out.write_all(b"221 bye\r\n")?;
            return Ok(());
        } else {
            out.write_all(b"502 not here\r\n")?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    /// A plain client's session: login, one message with a dot-stuffed line,
    /// two recipients. What it kept is what was meant.
    #[test]
    fn a_message_is_kept_with_its_envelope_and_unstuffed() {
        let sink = SmtpSink::start();
        let mut c = TcpStream::connect(("127.0.0.1", sink.port())).unwrap();
        let mut r = BufReader::new(c.try_clone().unwrap());
        let mut said = String::new();
        let mut expect = |r: &mut BufReader<TcpStream>, code: &str| {
            loop {
                said.clear();
                r.read_line(&mut said).unwrap();
                if said.as_bytes().get(3) != Some(&b'-') {
                    break;
                }
            }
            assert!(said.starts_with(code), "wanted {code}, got {said}");
        };
        expect(&mut r, "220");
        for (send, code) in [
            ("EHLO t\r\n", "250"),
            ("AUTH PLAIN AGEAYg==\r\n", "235"),
            ("MAIL FROM:<a@x>\r\n", "250"),
            ("RCPT TO:<b@x>\r\n", "250"),
            ("RCPT TO:<c@x>\r\n", "250"),
            ("DATA\r\n", "354"),
            ("Subject: s\r\n\r\n..dot\r\nbody\r\n.\r\n", "250"),
            ("QUIT\r\n", "221"),
        ] {
            c.write_all(send.as_bytes()).unwrap();
            expect(&mut r, code);
        }
        let _ = r.read_to_end(&mut Vec::new());
        assert_eq!(sink.waiting(), 1);
        let got = sink.take_where(|_| true);
        assert_eq!(got[0].from, "a@x");
        assert_eq!(got[0].to, vec!["b@x", "c@x"]);
        assert_eq!(got[0].data, b"Subject: s\r\n\r\n.dot\r\nbody\r\n");
        assert_eq!(sink.waiting(), 0);
        assert_eq!(sink.sent_beyond("a@x"), 1, "taken, and still counted");
        assert_eq!(sink.sent_beyond("b@x"), 1);
    }

    /// The mailbox takes a connection and says nothing, even when spoken to.
    #[test]
    fn the_mailbox_accepts_and_stays_silent() {
        let sink = SmtpSink::start();
        let mut c = TcpStream::connect(("127.0.0.1", sink.imap_port())).unwrap();
        c.write_all(b"a1 CAPABILITY\r\n").unwrap();
        c.set_read_timeout(Some(std::time::Duration::from_millis(300)))
            .unwrap();
        let err = c.read(&mut [0; 16]).unwrap_err();
        assert!(
            matches!(
                err.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ),
            "{err}"
        );
    }
}
