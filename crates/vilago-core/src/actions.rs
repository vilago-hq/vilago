//! Actions an agent asked the harness to take on the person's behalf, and
//! what became of them (#447).
//!
//! **The write half of a capability.** Reading mail and the calendar is an
//! ordinary confined turn; writing -- creating, changing or deleting a
//! calendar event, and sending mail with E (#449) -- reaches outside the
//! harness with the person's own account, so it is gated the way an install,
//! a new agent and an edit to a definition are (`installs`, `provision`,
//! `edits`): the agent asks, the harness puts it to its person in their
//! Tasks app (#840), and only that person's Allow, from their own seat card,
//! is taken as consent. The agent cannot answer, and
//! cannot misdescribe what it asked for, because the person reads the
//! harness's own summary of the action.
//!
//! **The harness carries the action out, not a confined turn.** It holds the
//! credential (`capabilities/config`, which no turn is granted: #444, #455)
//! and reaches the network as itself. The action is recorded whole when it is
//! proposed, so what runs on a yes is what the person was shown.
//!
//! **Settled, not deleted**, like the other stores: a declined or failed
//! action says why.

use crate::edits::breaks_a_line;
use crate::ids::{AgentId, ConvId, HumanId};
use crate::now;
use crate::proposals::{Line, Proposals};
use crate::provision::TurnId;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The longest event title, location and calendar name, in runes.
pub const MAX_LINE_CHARS: usize = 200;
/// The longest event description, in runes.
pub const MAX_DESCRIPTION_CHARS: usize = 4000;
/// The longest event UID, in runes. Google's are a few dozen.
pub const MAX_UID_CHARS: usize = 300;
/// The longest mail body, in runes. The question shows it whole (#469), so
/// this bounds what a person is asked to read before saying yes.
pub const MAX_BODY_CHARS: usize = 20_000;
/// The most addresses one mail may go to, To and Cc together.
pub const MAX_RECIPIENTS: usize = 20;
/// The line after which mxr's compose file parser drops the rest of a body
/// (mxr 0.6.40, `compose::frontmatter::CONTEXT_MARKER`).
pub const MXR_CONTEXT_MARKER: &str = "# --- context (stripped before sending) ---";
/// How much of an agent-written field the question shows, in runes.
const SHOWN_CHARS: usize = 120;

/// Which way a calendar event is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalOp {
    Create,
    Edit,
    Delete,
}

/// **The event an edit or delete names, as Google had it when the agent
/// asked** -- looked up by the harness, never written by the agent. The
/// question shows this, so the person approves "delete Board meeting", not
/// "delete abc123@google.com"; and the harness refuses to carry the action out
/// if the event's `etag` has changed since, because then it is no longer the
/// event the person was shown.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Existing {
    /// Its SUMMARY. Anyone who invites the person can write this, so it is
    /// shown one line and capped, like an agent's words.
    pub title: String,
    /// Its start, in words the harness chose.
    pub start: String,
    /// Google's etag for it at the time.
    pub etag: String,
}

/// A calendar write the agent asked for, as the person will see it and as the
/// harness will carry it out.
///
/// `start` and `end` are RFC 3339 with a UTC `Z` or an offset
/// (`2026-10-01T08:00:00-07:00`); [`ical_utc`] checks and converts them. For an
/// edit or a delete, `uid` names the event -- khal prints it with
/// `--format '{uid} …'` -- and a recurring event's edit or delete acts on the
/// whole series in this version (owner, 2026-09-27).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CalendarWrite {
    pub op: CalOp,
    /// The calendar, by its name. The harness replaces what the agent gave
    /// with Google's display name once it has found it.
    pub calendar: String,
    /// The event, for an edit or delete. For a create the STORE makes one when
    /// it records the proposal; an agent-given one is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Filled by the harness for an edit or delete: see [`Existing`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<Existing>,
    /// **The Google account it goes to** (#985): its address, filled by the
    /// harness when the person is asked -- never the agent's to write -- so
    /// it is carried out there whatever is main by then. `None` on a write
    /// asked before #985, carried out with main.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// **Which kind of account `account` is** (#1017): `"icloud"`, or none
    /// for Gmail -- filled by the harness with `account`, never the agent's
    /// to write. An older build ignores it and looks `account` up among
    /// Google accounts, where an iCloud address is never found (an address
    /// is one kind only), so nothing is written to the wrong account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_kind: Option<String>,
}

/// **`s`, an RFC 3339 time, as an iCalendar UTC time**: `20261001T150000Z`.
/// An offset is converted, so an agent can pass the person's local time as it
/// is. `Err` says what is wrong, in words an agent can act on.
pub fn ical_utc(s: &str) -> std::result::Result<String, String> {
    chrono::DateTime::parse_from_rfc3339(s.trim())
        .map(|t| {
            t.with_timezone(&chrono::Utc)
                .format("%Y%m%dT%H%M%SZ")
                .to_string()
        })
        .map_err(|_| {
            format!(
                "{s:?} is not a time I can use: write it as 2026-10-01T15:00:00Z, or with the \
                 person's offset, 2026-10-01T08:00:00-07:00"
            )
        })
}

/// One line of ordinary text, at most `max` runes, and not empty.
fn one_line_field(what: &str, s: &str, max: usize) -> std::result::Result<(), String> {
    if s.trim().is_empty() {
        return Err(format!("the {what} is empty"));
    }
    if s.chars().count() > max {
        return Err(format!("the {what} is longer than {max} characters"));
    }
    if s.chars().any(|c| c.is_control() || breaks_a_line(c)) {
        return Err(format!("the {what} must be one line of ordinary text"));
    }
    Ok(())
}

impl CalendarWrite {
    /// **Whether this can be asked at all**, before anyone is asked: the
    /// fields each operation needs, and nothing it cannot use. `Err` is what
    /// to tell the agent.
    pub fn check(&self) -> std::result::Result<(), String> {
        // **None named is the account's own** (#985), which the harness picks.
        // Spaces are none, as the harness reads them (#985 review B-M9).
        if !self.calendar.trim().is_empty() {
            one_line_field("calendar name", &self.calendar, MAX_LINE_CHARS)?;
        }
        if self.was.is_some() {
            return Err("what the event was is for the harness to look up".into());
        }
        if self.account.is_some() {
            return Err("which account it goes to is for the harness to fill in".into());
        }
        if self.account_kind.is_some() {
            return Err("which kind of account it goes to is for the harness to fill in".into());
        }
        for (what, v) in [("title", &self.title), ("location", &self.location)] {
            if let Some(v) = v {
                one_line_field(what, v, MAX_LINE_CHARS)?;
            }
        }
        if let Some(d) = &self.description {
            if d.chars().count() > MAX_DESCRIPTION_CHARS {
                return Err(format!(
                    "the description is longer than {MAX_DESCRIPTION_CHARS} characters"
                ));
            }
            // A description may run over several lines; nothing else that
            // moves the text about is taken.
            if d.chars()
                .any(|c| (c.is_control() && c != '\n') || (c != '\n' && breaks_a_line(c)))
            {
                return Err(
                    "the description may hold line breaks but no other control characters".into(),
                );
            }
        }
        let times = match (&self.start, &self.end) {
            (Some(s), Some(e)) => {
                let (s, e) = (ical_utc(s)?, ical_utc(e)?);
                if e <= s {
                    return Err("the event must end after it starts".into());
                }
                true
            }
            (None, None) => false,
            _ => return Err("give both a start and an end, or neither".into()),
        };
        match self.op {
            CalOp::Create => {
                if self.uid.is_some() {
                    return Err(
                        "do not give a uid when adding an event: the harness makes one".into(),
                    );
                }
                if self.title.is_none() {
                    return Err("an event needs a title".into());
                }
                if !times {
                    return Err("an event needs a start and an end".into());
                }
            }
            CalOp::Edit => {
                self.check_uid()?;
                if self.title.is_none()
                    && !times
                    && self.location.is_none()
                    && self.description.is_none()
                {
                    return Err(
                        "nothing to change: give a title, times, a location or a description"
                            .into(),
                    );
                }
            }
            CalOp::Delete => {
                self.check_uid()?;
                if self.title.is_some()
                    || times
                    || self.location.is_some()
                    || self.description.is_some()
                {
                    return Err("a delete takes only the calendar and the uid".into());
                }
            }
        }
        Ok(())
    }

    fn check_uid(&self) -> std::result::Result<(), String> {
        match &self.uid {
            Some(u) => one_line_field("uid", u, MAX_UID_CHARS),
            None => Err("name the event with its uid (khal list --format '{uid} {title}')".into()),
        }
    }
}

/// **A mail address a header can carry as one address**: [`crate::keycards::email_address`]'s
/// shape, and only RFC 5322's dot-atom characters -- so `a,evil@x.org` is not
/// read as two recipients, and no `<`, `"` or `;` can start a display name or
/// a second address inside what the person approved as one.
pub fn mail_address(s: &str) -> std::result::Result<String, String> {
    let a =
        crate::keycards::email_address(s).ok_or_else(|| format!("{s:?} is not a mail address"))?;
    let (local, domain) = a.split_once('@').expect("email_address has an @");
    let atext = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+/=?^_`{|}~-.".contains(c);
    let dns = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '.';
    if !local.chars().all(atext)
        || !domain.chars().all(dns)
        || local.starts_with('.')
        || local.ends_with('.')
        || local.contains("..")
    {
        return Err(format!(
            "{s:?} is not an address I can send to: use a plain name@domain"
        ));
    }
    Ok(a)
}

/// **What a reply is to** (#2019, step 2 of the mail reply card): the mail the
/// agent answers, and what the harness found out about its thread. **The agent
/// gives only `message_id` and `her_mail`**; who the reply goes to, its subject
/// and its thread's headers are the harness's, read from the mail itself, so a
/// trick in a mail can't add a recipient.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReplyTo {
    /// The mail answered, by mxr's id (what `read_mail` gave the agent).
    pub message_id: String,
    /// **The agent's one line on what that mail asks**, shown on the card as
    /// the agent's words (the mock's "Her mail"). Strangers' words may be in
    /// it, so it is marked wherever it is shown.
    pub her_mail: String,
    /// **The thread**, by its first mail's `Message-ID` header (filled by the
    /// harness): one card for each. A second mail on it updates the card.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub thread: String,
    /// The answered mail's `Message-ID` header: the reply's `In-Reply-To`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub in_reply_to: String,
    /// The thread's `References` header, ending in the answered mail's own id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<String>,
    /// Who it goes to, as the card says it: the sender's name, else address.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// **Another mail came on the thread** after the card was asked, and the
    /// draft changed with it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub updated: bool,
}

/// The longest the agent's line on a mail may be.
pub const MAX_HER_MAIL_CHARS: usize = 200;

/// A mail the agent asked to send from the person's own account (#471). Sent
/// through mxr's SMTP by the harness on the person's yes; never by a turn.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MailSend {
    pub to: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cc: Vec<String>,
    pub subject: String,
    pub body: String,
    /// The person's own address, from their Setup card, filled by the harness
    /// before asking -- never the agent's to write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// **Which kind of account `from` is** (#1017): `"icloud"`, or none for
    /// Gmail -- filled by the harness with `from`, never the agent's to
    /// write. An older build ignores it and looks `from` up among Google
    /// accounts, where an iCloud address is never found (an address is one
    /// kind only), so nothing goes from the wrong account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_kind: Option<String>,
    /// **A reply to a mail** (#2019): its recipient, subject and thread
    /// headers are the harness's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<ReplyTo>,
}

/// **The text of a mail**: not empty, within [`MAX_BODY_CHARS`], with no line
/// mxr would cut, and no control character but a line break and a tab.
pub fn check_mail_text(body: &str) -> std::result::Result<(), String> {
    if body.trim().is_empty() {
        return Err("the mail has no text".into());
    }
    if body.chars().count() > MAX_BODY_CHARS {
        return Err(format!(
            "the mail is longer than {MAX_BODY_CHARS} characters"
        ));
    }
    // mxr drops everything after this line before sending
    // (`parse_compose_file`, mxr 0.6.40), so a body holding it would send
    // less than the person read and approved.
    if body.lines().any(|l| l.trim() == MXR_CONTEXT_MARKER) {
        return Err(format!(
            "the mail may not contain the line {MXR_CONTEXT_MARKER:?}: the mail program \
             cuts everything after it"
        ));
    }
    if body
        .chars()
        .any(|c| (c.is_control() && c != '\n' && c != '\t') || (c != '\n' && breaks_a_line(c)))
    {
        return Err(
            "the mail may hold line breaks and tabs but no other control characters".into(),
        );
    }
    Ok(())
}

impl MailSend {
    /// **A reply as the agent asks it** (#2019): the text, the mail it answers
    /// and a line on it, and nothing else: who it goes to, its subject and its
    /// thread are the harness's to fill in from the mail.
    pub fn check_reply(&self) -> std::result::Result<(), String> {
        let Some(r) = &self.reply else {
            return Err("this is no reply".into());
        };
        if self.from.is_some() || self.from_kind.is_some() {
            return Err("who it is from is for the harness to fill in".into());
        }
        if !self.to.is_empty() || !self.cc.is_empty() || !self.subject.is_empty() {
            return Err(
                "a reply goes to the people on the mail's thread, with its subject: leave \
                 `to`, `cc` and `subject` out"
                    .into(),
            );
        }
        if !(r.thread.is_empty()
            && r.in_reply_to.is_empty()
            && r.references.is_empty()
            && r.name.is_empty()
            && !r.updated)
        {
            return Err("a reply's thread is for the harness to fill in".into());
        }
        if r.message_id.is_empty()
            || r.message_id.len() > 64
            || !r
                .message_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err(
                "`reply_to` is the id of the mail being answered, as read_mail gave it".into(),
            );
        }
        one_line_field("her_mail", &r.her_mail, MAX_HER_MAIL_CHARS)?;
        if r.her_mail.trim().is_empty() {
            return Err("say in `her_mail`, in one line, what the mail asks".into());
        }
        check_mail_text(&self.body)
    }

    /// **A reply once the harness filled it in**: a recipient, a subject, its
    /// headers, and a text that can go.
    pub fn check_filled_reply(&self) -> std::result::Result<(), String> {
        let Some(r) = &self.reply else {
            return Err("this is no reply".into());
        };
        if self.to.is_empty() || self.to.len() + self.cc.len() > MAX_RECIPIENTS {
            return Err("a reply needs the people on the mail's thread to go to".into());
        }
        for a in self.to.iter().chain(&self.cc) {
            mail_address(a)?;
        }
        one_line_field("subject", &self.subject, MAX_LINE_CHARS)?;
        if r.thread.is_empty() {
            return Err("the mail's thread couldn't be read".into());
        }
        check_mail_text(&self.body)
    }
}

impl MailSend {
    /// **Whether this can be asked at all**: at least one recipient, each a
    /// plain address, a one-line subject, a body within [`MAX_BODY_CHARS`] with
    /// no character a chat client may draw as a line break other than `\n`
    /// (the question quotes it line by line). `Err` is what to tell the agent.
    pub fn check(&self) -> std::result::Result<(), String> {
        if self.from.is_some() {
            return Err("who it is from is for the harness to fill in".into());
        }
        if self.from_kind.is_some() {
            return Err("which kind of account it is from is for the harness to fill in".into());
        }
        if self.reply.is_some() {
            return Err("a reply is asked with `reply_to`: use `check_reply`".into());
        }
        if self.to.is_empty() {
            return Err("a mail needs at least one address to go to".into());
        }
        if self.to.len() + self.cc.len() > MAX_RECIPIENTS {
            return Err(format!(
                "a mail may go to at most {MAX_RECIPIENTS} addresses"
            ));
        }
        for a in self.to.iter().chain(&self.cc) {
            mail_address(a)?;
        }
        one_line_field("subject", &self.subject, MAX_LINE_CHARS)?;
        check_mail_text(&self.body)
    }
}

/// **Bluesky's limits** (lexicons `app.bsky.feed.post` and
/// `chat.bsky.convo.defs#messageInput`): graphemes, then bytes.
pub const POST_GRAPHEMES: usize = 300;
pub const POST_BYTES: usize = 3_000;
pub const DM_GRAPHEMES: usize = 1_000;
pub const DM_BYTES: usize = 10_000;

/// A post as Bluesky refers to one: its at:// uri, and the content id of the
/// version meant.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StrongRef {
    pub uri: String,
    pub cid: String,
}

/// **What the person is shown of someone's post**: whose, on one line, and
/// its text, quoted wherever it is shown -- it is a stranger's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Shown {
    pub by: String,
    pub text: String,
    /// **What else it carries**, in the harness's words: its images by alt
    /// text, a link, a quoted post, a video (#892 PR 3a review). A repost or
    /// a quote carries all of it out under the person's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carries: Option<String>,
    /// Where the person can open it: its bsky.app link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

/// A post a request answers, quotes or reacts to: its ref, and what the
/// person is shown of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub post: StrongRef,
    pub shown: Shown,
}

/// **A post, a reply or a quote the agent asked to make** (#892 PR 3a) on the
/// person's own Bluesky, written by the harness on their yes; never by a turn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlueskyPost {
    pub text: String,
    /// The post it answers, as the agent named it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    /// The post it quotes, as the agent named it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    /// What the harness looked up before asking -- never the agent's to
    /// write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready: Option<PostReady>,
    /// The record key, fixed when it is proposed, so a retry finds what it
    /// wrote rather than writing it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rkey: Option<String>,
    /// **Its images, as the agent named them** (#892 PR 3b): a file of its
    /// own and the alt text it wrote.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageAsk>,
}

/// **An image the agent asked to post** (#892 PR 3b): its file, beneath the
/// agent's own roots, and the alt text -- what it shows, for someone who
/// can't see it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImageAsk {
    pub file: String,
    pub alt: String,
}

/// **An image as the harness kept it** (#892 PR 3b): re-encoded as a JPEG
/// with no metadata, fitted within 2,000 px and Bluesky's 2 MB, kept
/// under its sha256 -- what the person is shown and what is uploaded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImageReady {
    pub sha256: String,
    pub alt: String,
    pub width: u32,
    pub height: u32,
    pub size: u64,
}

/// **At most this many images in a post** (lexicon `app.bsky.embed.images`).
pub const MAX_IMAGES: usize = 4;
/// The most of an image's alt text.
pub const ALT_GRAPHEMES: usize = 1_000;

/// **What a post goes out with**, looked up before the person is asked and
/// fixed then: whose account, the facets, and the posts it answers or
/// quotes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PostReady {
    pub as_handle: String,
    pub as_did: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub facets: Vec<serde_json::Value>,
    /// A reply's thread's first post.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<StrongRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<Target>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quoted: Option<Target>,
    /// Its images, kept (#892 PR 3b).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageReady>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReactKind {
    Like,
    Repost,
}

/// **A like or a repost the agent asked to make** (#892 PR 3a).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlueskyReact {
    pub post: String,
    pub react: ReactKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready: Option<ReactReady>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rkey: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReactReady {
    pub as_handle: String,
    pub as_did: String,
    pub subject: Target,
}

/// **A direct message the agent asked to send** (#892 PR 3a): text, and at
/// most a quoted post -- Bluesky's chat takes no images.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlueskyMessage {
    pub to: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready: Option<MessageReady>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MessageReady {
    pub as_handle: String,
    pub as_did: String,
    pub to_handle: String,
    pub to_did: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub facets: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quoted: Option<Target>,
}

/// **Whether `text` is one Bluesky takes** (#892 PR 3a): some text, within
/// the lexicon's graphemes and bytes, with no character a client may draw
/// as a break other than `\n` -- the question quotes it line by line.
fn bluesky_text(
    what: &str,
    text: &str,
    graphemes: usize,
    bytes: usize,
) -> std::result::Result<(), String> {
    if text.trim().is_empty() {
        return Err(format!("the {what} has no text"));
    }
    if crate::atproto::graphemes(text) > graphemes {
        return Err(format!(
            "the {what} is longer than Bluesky's {graphemes} characters"
        ));
    }
    if text.len() > bytes {
        return Err(format!(
            "the {what} is longer than Bluesky takes ({bytes} bytes)"
        ));
    }
    if text
        .chars()
        .any(|c| (c.is_control() && c != '\n') || (c != '\n' && breaks_a_line(c)))
    {
        return Err(format!(
            "the {what} may hold line breaks but no other control characters"
        ));
    }
    Ok(())
}

/// A post named, when one is: not empty.
fn named(what: &str, v: Option<&str>) -> std::result::Result<(), String> {
    match v {
        Some(s) if s.trim().is_empty() => Err(format!("{what} is empty")),
        _ => Ok(()),
    }
}

/// What the harness alone fills in, refused from an agent.
const HARNESS_FILLS: &str = "what the harness looks up is for it to fill in";

impl BlueskyPost {
    /// **Whether this can be asked at all**. `Err` is what to tell the agent.
    pub fn check(&self) -> std::result::Result<(), String> {
        if self.ready.is_some() || self.rkey.is_some() {
            return Err(HARNESS_FILLS.into());
        }
        // Images alone are a post (#892 PR 3b); text, when there is any, is
        // within Bluesky's limits.
        if !(self.text.trim().is_empty() && !self.images.is_empty()) {
            bluesky_text("post", &self.text, POST_GRAPHEMES, POST_BYTES)?;
        }
        if self.images.len() > MAX_IMAGES {
            return Err(format!("a post takes at most {MAX_IMAGES} images"));
        }
        for (n, im) in self.images.iter().enumerate() {
            let n = n + 1;
            if im.file.trim().is_empty() {
                return Err(format!("image {n} names no `file`"));
            }
            if im.alt.trim().is_empty() {
                return Err(format!(
                    "image {n} needs alt text: what it shows, for someone who can't see it"
                ));
            }
            if crate::atproto::graphemes(&im.alt) > ALT_GRAPHEMES {
                return Err(format!(
                    "image {n}'s alt text is longer than {ALT_GRAPHEMES} characters"
                ));
            }
            if im
                .alt
                .chars()
                .any(|c| (c.is_control() && c != '\n') || (c != '\n' && breaks_a_line(c)))
            {
                return Err(format!(
                    "image {n}'s alt text may hold line breaks but no other control characters"
                ));
            }
        }
        named("`reply_to`", self.reply_to.as_deref())?;
        named("`quote`", self.quote.as_deref())
    }
}

impl BlueskyReact {
    pub fn check(&self) -> std::result::Result<(), String> {
        if self.ready.is_some() || self.rkey.is_some() {
            return Err(HARNESS_FILLS.into());
        }
        named("`post`", Some(&self.post))
    }
}

impl BlueskyMessage {
    pub fn check(&self) -> std::result::Result<(), String> {
        if self.ready.is_some() {
            return Err(HARNESS_FILLS.into());
        }
        named("`to`", Some(&self.to))?;
        bluesky_text("message", &self.text, DM_GRAPHEMES, DM_BYTES)?;
        named("`quote`", self.quote.as_deref())
    }
}

/// What the harness would do on a yes. One variant per write capability.
///
/// Read from its store and held for a pass: a post -- which carries the posts
/// it names and its images (#892 PR 3b) -- is the largest, and boxing it
/// would buy nothing a file read notices, as `proposals::What` says.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    CalendarWrite(CalendarWrite),
    MailSend(MailSend),
    BlueskyPost(BlueskyPost),
    BlueskyReact(BlueskyReact),
    BlueskyMessage(BlueskyMessage),
    /// **A task a ring note gives another person** (#1023, Yuki: "Ask me
    /// first"): raised only on its person's yes.
    TaskGift(TaskGift),
    /// **A request through a connection, held for its person's yes** (Ponto
    /// step 4b): a yes lets exactly it through, once.
    ConnectionChange(ConnectionChange),
    /// **A call to a connection's MCP tool, held for its person's yes**
    /// (Ponto step 9b2): a yes lets exactly it run, once.
    McpCall(McpCall),
    /// **A connection's MCP server lists other tools than its person
    /// approved** (Ponto step 9b2): a yes lets its agents use them as listed.
    McpTools(McpTools),
    /// **Reading a group for its person and taking no part in it** (#1987,
    /// the observer's step 1): asked in the person's one-to-one, started only on
    /// their yes, on the card.
    WatchStart(WatchStart),
    /// **A press on a website that would pay, held for its person's yes**
    /// (#2040; Yuki, 25 Nov: "paying on a website should ask"): a yes lets
    /// exactly that press, on that site, through once.
    BrowserPay(BrowserPay),
    /// **A report of a bug in vilago itself** (#2078): filed on the issue
    /// repo through its person's own GitHub connection, only on their yes,
    /// exactly as the card showed it. No standing yes of any kind.
    IssueReport(IssueReport),
    /// **vilago's service list, signed with the install's key** (#2074 PR
    /// 3): the bytes the card showed, on its operator's yes, once. The one
    /// action since #2039 whose card offers a standing yes besides a work
    /// ask's: Always allow, for that agent.
    ServiceListSign(ServiceListSign),
    /// **A file, signed with its person's own key** (#2112 PR C): the bytes
    /// the card showed, on their yes, once. **Two answers only**: a
    /// signature can bind the person, so no standing yes of any kind.
    FileSign(FileSign),
}

/// **A bug report the agent asks to file** (#2078;
/// `docs/designs/2026-11-29-report-a-bug.md`): everything the card shows,
/// so a yes posts exactly this. The title and the body are the agent's, and
/// passed the filter (`bug_reports::screen`); the repo, the connection, the
/// issue's title, the footer and the flags are the harness's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IssueReport {
    /// The agent that asked.
    pub by: crate::InstanceKey,
    /// `owner/name`, from the install's setting.
    pub repo: String,
    /// The person's GitHub connection it's posted through, by id.
    pub connection: String,
    /// A new issue's title; `None` for a comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The open issue a comment adds to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<u64>,
    /// That issue's title, as the harness read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue_title: Option<String>,
    /// What the agent wrote.
    pub body: String,
    /// What the harness writes under it: version, commit, runtime, model, when.
    pub footer: String,
    /// What the filter flagged for its person to look at.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<String>,
}

impl IssueReport {
    /// **What's posted**: the body, then the footer.
    pub fn text(&self) -> String {
        format!("{}\n\n{}", self.body.trim_end(), self.footer)
    }

    /// **Where its person files it themselves**: a new issue's prefilled
    /// link, or the issue a comment is for.
    pub fn link(&self) -> String {
        match (self.issue, &self.title) {
            (Some(n), _) => format!("https://github.com/{}/issues/{n}", self.repo),
            (None, title) => crate::bug_reports::new_issue_link(
                &self.repo,
                title.as_deref().unwrap_or(""),
                self.body.trim_end(),
                &self.footer,
            ),
        }
    }
}

/// **A service list the agent asks to have signed** (#2074 PR 3;
/// `docs/designs/2026-11-28-signing-the-service-list.md`): everything the
/// card shows, made by the harness from the checked list, so a yes signs
/// exactly what was shown. The list's own bytes are kept by the harness,
/// beside its key, under `sha256`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ServiceListSign {
    /// The agent that asked.
    pub by: crate::InstanceKey,
    /// Its name as the room shows it, for the card and the line after.
    pub by_name: String,
    /// The file's name, as the card shows it.
    pub file: String,
    /// **Where the file is**: the agent's folder it was read from, and its
    /// path beneath that, where its `.sshsig` is written (#2112 PR A).
    pub root: String,
    pub rel: String,
    /// The list's bytes' SHA-256, in hex: the kept copy's name.
    pub sha256: String,
    pub size: u64,
    pub serial: u64,
    /// What it was checked against, in words: "the live list (serial 6)".
    pub against: String,
    /// What it changes against that, a line each (`published::changes`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<String>,
    /// **It changes where people go for their key**: asked on a card even
    /// with Always allow on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub moves_people: bool,
    /// **Asked on a card though Always allow is on**, because it
    /// [`moves_people`](Self::moves_people).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub asked_though_always: bool,
    /// **Asked on a card though Always allow is on, because the turn that
    /// asked read what other people wrote** (j2's 9 on #2095).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_others: bool,
    /// **Signed under Always allow**, with no card.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub always: bool,
}

impl ServiceListSign {
    /// **What it changes, a line each**, or that nothing did: what moves
    /// people first, as `published::changes` puts it, and **at most
    /// [`CHANGES_SHOWN`] lines** (j2's nit on #2095), the rest counted.
    pub fn changes_said(&self) -> String {
        if self.changes.is_empty() {
            return "- No change but the serial and the date.".to_string();
        }
        let mut out: Vec<String> = self
            .changes
            .iter()
            .take(CHANGES_SHOWN)
            .map(|c| format!("- {}", crate::text::one_line(c, 600)))
            .collect();
        if self.changes.len() > CHANGES_SHOWN {
            out.push(format!(
                "- And {} more changes, not shown here: the list's diff has them all.",
                self.changes.len() - CHANGES_SHOWN
            ));
        }
        out.join("\n")
    }
}

/// **The most of a list's changes a card shows**, a line each.
pub const CHANGES_SHOWN: usize = 40;

/// **A file the agent asks to have signed with its person's own key**
/// (#2112 PR C; `docs/designs/2026-12-01-general-signing.md`, "The card"):
/// everything the card shows, made by the harness, so a yes signs exactly
/// the bytes that were shown. The bytes are kept by the harness in the
/// person's key folder, under `sha256`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileSign {
    /// The agent that asked.
    pub by: crate::InstanceKey,
    /// Its name as the room shows it, for the card and the line after.
    pub by_name: String,
    /// The file's name, as the card shows it.
    pub file: String,
    /// **Where it is, in words**: "Ok - j8's workspace", "this room's
    /// folder" or "your share folder".
    pub place: String,
    /// **Where the file is**: the agent's folder it was read from, and its
    /// path beneath that, where its `.sig` is written.
    pub root: String,
    pub rel: String,
    /// The bytes' SHA-256, in hex: the kept copy's name.
    pub sha256: String,
    pub size: u64,
    /// **What the card shows of it**, made by the harness.
    pub preview: FilePreview,
}

/// **What a [`FileSign`]'s card shows of the file** (the plan's "The card"):
/// never anything that could hide or reorder its text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "shows", rename_all = "snake_case")]
pub enum FilePreview {
    /// **Text shown whole**, each line quoted: at most
    /// [`PREVIEW_LINES`] lines and [`PREVIEW_CHARS`] characters, every one a
    /// card quotes plainly (j2's review of #2120, 3), with no line over
    /// [`PREVIEW_LINE_CHARS`] and no run of more than [`PREVIEW_SPACES`]
    /// spaces.
    Text { text: String },
    /// **Text that opens in the reviewer**, as plain text and as the bytes
    /// the card names (j2's review of #2120, 1 and 2), and why it isn't on
    /// the card: too long, or holding what a card doesn't quote, named by
    /// code.
    Reviewer { why: String },
    /// **Not text**: its kind, as its first bytes say it ("a PDF").
    Kind { kind: String },
}

/// **The most of a file's text its card shows** (the plan's "The card"):
/// more goes to the reviewer.
pub const PREVIEW_LINES: usize = 40;
pub const PREVIEW_CHARS: usize = 4000;

/// **A character a card quotes plainly** (#2112 PR C, j2's review 3; an
/// allowlist, the lesson from #2095): printable ASCII, `\n`, a Latin letter
/// (U+00C0–U+024F), or the punctuation prose uses -- curly quotes, the en
/// and em dashes and the ellipsis. Nothing else is quoted on a card: a
/// right-to-left letter can reorder a line with no control character, a
/// combining mark can strike text through or draw over another line, and
/// some characters draw as nothing.
fn shows_plainly(c: char) -> bool {
    matches!(c, ' '..='~' | '\n' | '\u{C0}'..='\u{24F}')
        || matches!(
            c,
            '\u{2018}'
                | '\u{2019}'
                | '\u{201C}'
                | '\u{201D}'
                | '\u{2013}'
                | '\u{2014}'
                | '\u{2026}'
        )
}

/// **The longest line a card quotes**, in characters, and the longest run of
/// spaces in one (j2's review 3): a long line or a run of spaces can push
/// text where it reads as another line, one not quoted.
pub const PREVIEW_LINE_CHARS: usize = 200;
pub const PREVIEW_SPACES: usize = 8;

/// **What a file's card shows of it** (#2112 PR C; the plan's "The card"):
/// - **its text whole**, where it's UTF-8 of at most [`PREVIEW_LINES`] lines
///   and [`PREVIEW_CHARS`] characters, every one of which [`shows_plainly`],
///   with no line over [`PREVIEW_LINE_CHARS`] and no run of more than
///   [`PREVIEW_SPACES`] spaces;
/// - **the reviewer**, for any other text, saying why, the characters named
///   by their code alone;
/// - **its kind**, for anything else: the hash is what binds.
pub fn file_preview(bytes: &[u8]) -> FilePreview {
    // **A known kind first**: a PDF can start as text.
    if let Some(kind) = kind_of_bytes(bytes) {
        return FilePreview::Kind { kind: kind.into() };
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return FilePreview::Kind {
            kind: "a file that isn't text".into(),
        };
    };
    let reviewer = |why: String| FilePreview::Reviewer { why };
    let odd: Vec<char> = text.chars().filter(|c| !shows_plainly(*c)).collect();
    if !odd.is_empty() {
        let mut names: Vec<String> = Vec::new();
        for c in &odd {
            let n = format!("U+{:04X}", *c as u32);
            if !names.contains(&n) {
                names.push(n);
            }
        }
        let more = names.len().saturating_sub(5);
        names.truncate(5);
        return reviewer(format!(
            "It holds {} character{} a card doesn't quote ({}{}): only plain letters, digits \
             and punctuation are, so nothing on the card can be reordered, struck through or \
             hidden.",
            odd.len(),
            if odd.len() == 1 { "" } else { "s" },
            names.join(", "),
            if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            }
        ));
    }
    for (n, line) in text.split('\n').enumerate() {
        let len = line.chars().count();
        if len > PREVIEW_LINE_CHARS {
            return reviewer(format!(
                "Line {} is {len} characters, more than a card quotes in one line \
                 ({PREVIEW_LINE_CHARS}).",
                n + 1
            ));
        }
        let run = line.split(|c| c != ' ').map(str::len).max().unwrap_or(0);
        if run > PREVIEW_SPACES {
            return reviewer(format!(
                "Line {} has a run of {run} spaces, more than a card quotes \
                 ({PREVIEW_SPACES}).",
                n + 1
            ));
        }
    }
    let (lines, chars) = (text.lines().count(), text.chars().count());
    if lines > PREVIEW_LINES || chars > PREVIEW_CHARS {
        return FilePreview::Reviewer {
            why: format!(
                "It's {lines} lines and {chars} characters, more than a card shows \
                 ({PREVIEW_LINES} lines or {PREVIEW_CHARS} characters)."
            ),
        };
    }
    FilePreview::Text {
        text: text.to_string(),
    }
}

/// **What a file that isn't text is**, by its first bytes, where they say.
fn kind_of_bytes(b: &[u8]) -> Option<&'static str> {
    Some(match b {
        [b'%', b'P', b'D', b'F', ..] => "a PDF",
        [0x89, b'P', b'N', b'G', ..] => "a PNG image",
        [0xFF, 0xD8, 0xFF, ..] => "a JPEG image",
        [b'G', b'I', b'F', b'8', ..] => "a GIF image",
        [b'P', b'K', 3, 4, ..] => "a ZIP archive (or a document made of one)",
        [0x1F, 0x8B, ..] => "a gzip archive",
        [0x7F, b'E', b'L', b'F', ..] => "a program (ELF)",
        _ => return None,
    })
}

/// **A press that would pay on a website** (#2040): what the relay saw under
/// the agent's click, so a yes lets the same one through once. `site` is the
/// page's host and `button` and `total` are the page's words, quoted on the
/// card; `why` is the harness's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BrowserPay {
    /// The agent whose browser pressed: a yes is for its later press only.
    pub by: crate::InstanceKey,
    /// The page's host, as Chrome has it.
    pub site: String,
    /// The words on the button, or what was pressed when it has none.
    pub button: String,
    /// What the harness held it for, in its own words.
    pub why: String,
    /// The total the page shows, as the page writes it, when it could be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<String>,
    /// The row its turn was working, which waits for the answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<crate::TaskId>,
}

/// **A watch the agent asks to start** (#1987): everything the person is
/// shown, so a yes starts exactly this watch ([`crate::watches::Watches`]).
/// The group's name is what the harness read from the agent's own copy of it;
/// the instruction is the person's words, which the agent wrote down.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WatchStart {
    /// The agent that will read, which the person asked.
    pub by: crate::InstanceKey,
    /// The group, by dc-core's `grpid`.
    pub group: ConvId,
    /// What the group was called when it was asked.
    pub name: String,
    /// What to tell the person, in their words.
    pub instruction: String,
}

/// **What a watch's card says about the group, whole**: nobody there is told,
/// and nothing is posted. Yuki's decisions 1 and 2 (24 Nov), a departure from
/// ADR 0001 section 3, said to the person who is asked rather than left for them
/// to infer.
pub const WATCH_NOBODY_IS_TOLD: &str =
    "I won't post there, and nobody in the group is told I'm reading: they can see I'm a member.";

/// **A request the proxy held for its person's yes** (Ponto step 4b): what
/// it was, as the agent sent it -- before any swap, so never a secret -- and
/// so what a yes lets through, once: the same connection, method, host,
/// port, path, query, content type and body. **Since #2039 only what moves
/// money is held**, and a yes is only ever once: a card from before, which
/// offered more, reads the same, its offers left unread. Every field but `by` and `task`
/// is the agent's, so the card shows them as such.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConnectionChange {
    /// The agent whose turn sent it: a yes is for its later grants only.
    pub by: crate::InstanceKey,
    pub connection: String,
    pub method: String,
    pub host: String,
    pub port: u16,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    /// SHA-256 of the body, in hex.
    pub body_sha256: String,
    /// At most 300 characters of the body.
    #[serde(default)]
    pub body_start: String,
    /// **The body's length, when `body_start` is only its start** (j2's N1
    /// on #1388): a yes allows all of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_len: Option<u64>,
    /// **How many files it carries** (#1970): the items of a JSON array, as
    /// Cloudflare Pages' `assets/upload` sends, or a `multipart/` body's
    /// parts. None for any other body: one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<u64>,
    /// **It carried no key of the connection's** (Yuki's answer on t3844): a
    /// credential that isn't its key, or none, sent to a host it serves, so
    /// its rule held it. A yes for it covers only such changes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keyless: bool,
    /// The row its turn was working, which waits for the answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<crate::TaskId>,
    /// **The AWS operation it names, where AWS reads one** (Ponto step 18c,
    /// part 2): `ec2:RunInstances`, or each name it gives where it gives
    /// two. A JSON API names it in a header the card doesn't otherwise
    /// show, and a yes covers only a request naming the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    /// **It stores a connection's key in this service** (#1947 PR 2): the
    /// request carries that key's placeholder where the service keeps a
    /// secret, and a yes lets exactly this store through with the real key in
    /// that one field. Never more than once, and none of the card's other
    /// answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store: Option<StoreOf>,
    /// **It asks its person to paste a key** (#1981): a paste stand-in in
    /// its body, and the sealed field's handoff. A yes comes only with the
    /// key, sealed to that handoff, and lets exactly this request through
    /// once with the key at every place the stand-in is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paste: Option<PasteOf>,
}

/// **A key its person is asked to paste** (#1981), as its card says it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasteOf {
    /// The stand-in's NAME: only `A-Za-z0-9_.-`. **The agent's word**,
    /// unless `listed`.
    pub name: String,
    /// Each place in the body it goes: `env.0.value`.
    pub places: Vec<String>,
    /// **Every place is a store the service's description lists**: the
    /// service keeps it as a secret there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub listed: bool,
    /// What a listed store keeps it as, where the request says.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    /// Where a listed store keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// **It moves money too**: its connection would have held it for that.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub money: bool,
    /// **The handoff its field seals to** (#337): made for this card, its
    /// private half the harness's. Public; `None` only before it's made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<PasteHandoff>,
}

/// **The sealed field's handoff key** (#337's bundle): what the card seals
/// the pasted key to, signed by the install's identity key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasteHandoff {
    pub handoff: String,
    pub identity_pk: String,
    pub handoff_pk: String,
    pub expires_at: u64,
    pub handoff_sig: String,
}

/// **The key a store call puts in a service** (#1947 PR 2), as its card says
/// it: whose, and what the service will call it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreOf {
    /// The connection whose key it is.
    pub source: String,
    /// What it is called where its person reads it ("OpenAI").
    pub source_name: String,
    /// **Every name it is stored as**, where the request says: the agent's
    /// words, each only `A-Za-z0-9_.-`. More than one where it is stored in
    /// two places.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    /// Where it goes, from the request's own route: `app x`, `account a,
    /// script w`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

/// **A size as people read it** (#1970): bytes up to a thousand, then KB
/// and MB, a thousand to each.
pub fn size_words(n: u64) -> String {
    match n {
        0..=999 => format!("{n} bytes"),
        1_000..=999_999 => format!("{:.1} KB", n as f64 / 1e3),
        _ => format!("{:.1} MB", n as f64 / 1e6),
    }
}

impl ConnectionChange {
    /// `host[:port]/path`, as the card and the log say it.
    pub fn at(&self) -> String {
        let port = if self.port == 443 {
            String::new()
        } else {
            format!(":{}", self.port)
        };
        format!("{}{port}{}", self.host, self.path)
    }
}

/// **A call to a remote MCP server's tool, held for its person's yes**
/// (Ponto step 9b2): what the agent asked for -- the tool, and its arguments
/// as canonical JSON -- and so what a yes lets run, once: the same tool, on
/// the same connection, with the same arguments, from the same tool list.
/// `tool` and `about` are the server's and `args_start` the agent's, so the
/// card shows them as such.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct McpCall {
    /// The agent whose turn asked: a yes is for its later call only.
    pub by: crate::InstanceKey,
    pub connection: String,
    /// Who the server is, as the harness keeps it: "Linear (mcp.linear.app)".
    pub server: String,
    /// The tool, as its server names it.
    pub tool: String,
    /// The name the agent calls it by, `linear__create_issue`.
    pub name: String,
    /// At most 300 characters of what its server says the tool does.
    #[serde(default)]
    pub about: String,
    /// Its server marks it read-only (such a call no longer asks, #2039).
    #[serde(default)]
    pub read_only: bool,
    /// SHA-256 of the arguments as canonical JSON, in hex.
    pub args_sha256: String,
    /// At most [`MCP_ARGS_SHOWN`] characters of them.
    #[serde(default)]
    pub args_start: String,
    /// **How many characters the arguments are in all.** A yes allows every
    /// one of them, so the card says when it shows only the start (j2's N1
    /// on #1388). 0 on a card from before this was kept.
    #[serde(default)]
    pub args_len: usize,
    /// The pin of the tool list it was asked from: a yes is for that list.
    pub pin: String,
    /// The row its turn was working, which waits for the answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<crate::TaskId>,
}

/// At most this many characters of an [`McpCall`]'s arguments are on its
/// card.
pub const MCP_ARGS_SHOWN: usize = 300;

/// **A remote MCP server's tool list that changed, put to its person**
/// (Ponto step 9b2): its tools aren't used until a yes approves exactly this
/// list, by its pin. The tools' names and descriptions are the server's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct McpTools {
    /// The agent whose turn found it.
    pub by: crate::InstanceKey,
    pub connection: String,
    /// Who the server is, as the harness keeps it.
    pub server: String,
    /// The new list's pin, which a yes approves.
    pub pin: String,
    /// The tools it lists that the approved list didn't.
    #[serde(default)]
    pub added: Vec<McpToolShown>,
    /// The tools whose description, arguments or marks changed.
    #[serde(default)]
    pub changed: Vec<McpToolShown>,
    /// The approved list's tools it no longer lists, by name.
    #[serde(default)]
    pub gone: Vec<String>,
    /// **How many new or changed tools it marks read-only**, counted over
    /// the whole list, not only what fits on the card (j2's N2 on #1388).
    #[serde(default)]
    pub read_only_new: usize,
}

/// One tool on an [`McpTools`] card, as its server lists it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct McpToolShown {
    pub name: String,
    /// At most 300 characters of its description.
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub read_only: bool,
    /// **What it takes changed** (#1527 S11): its input schema, which the
    /// card doesn't show, so a change to that alone still says so.
    #[serde(default)]
    pub inputs_changed: bool,
}

/// At most this many of an [`McpTools`] card's tools are shown, each kind.
const SHOWN_TOOLS: usize = 12;

/// **An [`McpTools`] card's tools, each quoted**: the server's words, one
/// line each, each whose inputs changed said to (#1527 S11), and how many
/// more there are. **The ones it marks read-only
/// come first**, since with its marks trusted they're the ones that run
/// without asking (j2's N2 on #1388).
fn tools_shown(ts: &[McpToolShown]) -> String {
    let mut ts: Vec<&McpToolShown> = ts.iter().collect();
    ts.sort_by_key(|t| !t.read_only);
    let mut lines: Vec<String> = ts
        .iter()
        .take(SHOWN_TOOLS)
        .map(|t| {
            let marks: Vec<&str> = [
                (t.read_only, "read-only, by its own mark"),
                (t.inputs_changed, "its inputs changed"),
            ]
            .into_iter()
            .filter_map(|(on, said)| on.then_some(said))
            .collect();
            let mark = if marks.is_empty() {
                String::new()
            } else {
                format!(" ({})", marks.join("; "))
            };
            quoted(&format!(
                "{}{mark}: {}",
                crate::text::one_line(&t.name, 64),
                crate::text::one_line(&t.about, 300)
            ))
        })
        .collect();
    if ts.len() > SHOWN_TOOLS {
        lines.push(format!("and {} more", ts.len() - SHOWN_TOOLS));
    }
    lines.join("\n")
}

/// **A task a ring note gives another person** (#1023, Yuki: "Ask me
/// first"): everything `raise_row` resolved for it, so a yes raises it as it
/// would have been raised then ([`crate::Tasks::give`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskGift {
    /// The agent that gives it: the row's poster.
    pub by: crate::InstanceKey,
    pub to: HumanId,
    pub origin: ConvId,
    pub verb: crate::Verb,
    pub pointer: crate::Pointer,
    pub title: String,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub after: Vec<crate::TaskId>,
    pub for_whom: crate::ForWhom,
    #[serde(default)]
    pub choices: Option<crate::Choices>,
    #[serde(default)]
    pub due: Option<crate::DueDate>,
    #[serde(default)]
    pub follows: Vec<crate::TaskId>,
    #[serde(default)]
    pub within: Option<crate::TaskId>,
    /// **Its tags** (#2080, §5), as `assign_task` was given them. An
    /// older build skips them, and the row is raised with none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// Agent- or invitation-written text, as a summary shows it: one line, capped.
fn shown(s: &str) -> String {
    crate::text::one_line(s, SHOWN_CHARS)
}

/// **Text shown whole, each line quoted** (#469): every line of it starts
/// `> `, so none of it can pass for one of the harness's own lines -- an answer
/// or a header -- however it was written. `check` has already refused the
/// characters a client may draw as a break, so `\n` is the only one.
fn quoted(text: &str) -> String {
    text.split('\n')
        .map(|l| format!("> {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whose Bluesky a request acts as: `@handle`, or -- before the harness has
/// looked -- "your Bluesky account".
fn as_whom(h: Option<&str>) -> String {
    h.map_or_else(
        || "your Bluesky account".to_string(),
        |h| format!("@{}", shown(h)),
    )
}

/// **A stranger's post as the person reads it** (#892 PR 3a): any character
/// a client may draw as a break made a line, other control characters gone,
/// at most a post's worth -- and every line quoted, as [`quoted`] does.
fn quoted_post(text: &str) -> String {
    let t: String = text
        .chars()
        .map(|c| if breaks_a_line(c) { '\n' } else { c })
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
        .take(DM_GRAPHEMES)
        .collect();
    quoted(&t)
}

/// ", with an image" / ", with 2 images" -- nothing for none.
fn with_images(n: usize) -> String {
    match n {
        0 => String::new(),
        1 => ", with an image".to_string(),
        n => format!(", with {n} images"),
    }
}

/// A post's text as a summary ends with it: nothing for none.
fn its_text(text: &str) -> String {
    if text.trim().is_empty() {
        String::new()
    } else {
        format!(": \"{}\"", shown(text))
    }
}

/// **Someone's post on screen A** (#892 PR 3a): whose, with its link to
/// open; its text quoted; and what else it carries, quoted with it, since a
/// repost or a quote carries all of it out under the person's name.
fn the_post(label: &str, t: &Target) -> String {
    let link = t
        .shown
        .link
        .as_deref()
        .map(|l| format!(" ({})", shown(l)))
        .unwrap_or_default();
    let mut s = format!(
        "{label} {}{link}:\n{}",
        shown(&t.shown.by),
        quoted_post(&t.shown.text)
    );
    if let Some(c) = &t.shown.carries {
        s += &format!("\n{}", quoted_post(&format!("[{c}]")));
    }
    s
}

/// **A fresh record key** (a TID), now; its clock id random, so two made in
/// the same microsecond still differ.
fn fresh_tid() -> Result<String> {
    let micros = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| anyhow::anyhow!("the clock: {e}"))?
        .as_micros() as u64;
    let mut b = [0u8; 2];
    getrandom::getrandom(&mut b)
        .map_err(|e| anyhow::anyhow!("randomness for a record key: {e}"))?;
    Ok(crate::atproto::tid(micros, u16::from_le_bytes(b)))
}

/// Refused from a Bluesky request proposed without the harness's lookups.
const NO_LOOKUPS: &str =
    "a Bluesky request is proposed with the harness's lookups, and this has none";

impl Action {
    /// **What the agent says when it could not be done** (#892 PR 3a): a
    /// Bluesky write in Bluesky's terms -- "Not posted: …" -- and the rest as
    /// they always were.
    pub fn not_done(&self, why: &str) -> String {
        match self {
            Action::BlueskyPost(_) => format!("Not posted: {why}"),
            Action::BlueskyReact(r) => match r.react {
                ReactKind::Like => format!("Not liked: {why}"),
                ReactKind::Repost => format!("Not reposted: {why}"),
            },
            Action::BlueskyMessage(_) => format!("Not sent: {why}"),
            a => format!("I could not {}: {why}", a.summary()),
        }
    }

    /// **The harness's own words for the question**, finishing "<agent> asks
    /// to …". Every field in it is one line and capped, because an agent -- or
    /// anyone who sent the person an invitation -- wrote it, and a line break
    /// would let them add "1 - …" lines of their own. What is too long for one
    /// line is in [`Action::details`], whole.
    pub fn summary(&self) -> String {
        match self {
            // **A key to paste** (#1981): where it goes, and what it's
            // called -- by the store, or in the agent's word.
            Action::ConnectionChange(c) if c.paste.is_some() => {
                let p = c.paste.as_ref().expect("a paste");
                if p.listed && !p.names.is_empty() {
                    format!(
                        "store a key you paste in {} as {}",
                        shown(&c.connection),
                        p.names
                            .iter()
                            .map(|n| shown(n))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                } else {
                    format!(
                        "store a key you paste in {}, which it calls {}",
                        shown(&c.connection),
                        shown(&p.name)
                    )
                }
            }
            Action::ConnectionChange(c) if c.store.is_some() => {
                let s = c.store.as_ref().expect("a store");
                format!(
                    "store your {} key in {}{}",
                    shown(&s.source_name),
                    shown(&c.connection),
                    if s.names.is_empty() {
                        String::new()
                    } else {
                        format!(
                            " as {}",
                            s.names
                                .iter()
                                .map(|n| shown(n))
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    }
                )
            }
            Action::ConnectionChange(c) => format!(
                "send {} {}{} {} {}, once",
                shown(&c.method),
                shown(&c.at()),
                // **Its AWS operation** (step 18c, part 2), which its path
                // doesn't say.
                c.operation
                    .as_deref()
                    .map(|o| format!(" ({})", shown(o)))
                    .unwrap_or_default(),
                // Not through it: to its host (Yuki's answer on t3844).
                if c.keyless {
                    "without the key of"
                } else {
                    "through"
                },
                shown(&c.connection)
            ),
            Action::McpCall(c) => format!("call {} on {}, once", shown(&c.tool), shown(&c.server)),
            Action::McpTools(t) => format!("use the tools {} lists now", shown(&t.server)),
            Action::TaskGift(g) => {
                format!("give {} a task: \"{}\"", shown(&g.to.0), shown(&g.title))
            }
            Action::WatchStart(w) => format!("watch {} for you", shown(&w.name)),
            Action::IssueReport(r) => match (r.issue, &r.title) {
                (Some(n), _) => format!(
                    "add a bug report to {}#{n}{}",
                    shown(&r.repo),
                    r.issue_title
                        .as_deref()
                        .map(|t| format!(", \"{}\"", shown(t)))
                        .unwrap_or_default()
                ),
                (None, t) => format!(
                    "file a bug report on {}: \"{}\"",
                    shown(&r.repo),
                    shown(t.as_deref().unwrap_or(""))
                ),
            },
            Action::ServiceListSign(l) => format!(
                "sign the service list {}, at serial {}",
                shown(&l.file),
                l.serial
            ),
            // **By its path in its place** (j2's review of #2120): `a/report.md`
            // and `b/report.md` aren't one file.
            Action::FileSign(f) => format!(
                "sign {}{} with your signing key",
                shown(&f.rel),
                crate::ponto::published::chars_named(&f.rel)
            ),
            Action::BrowserPay(p) => format!(
                "press \"{}\" on {}, which pays",
                shown(&p.button),
                shown(&p.site)
            ),
            Action::CalendarWrite(w) => {
                let cal = shown(&w.calendar);
                let event = match &w.was {
                    Some(was) => format!("\"{}\" ({})", shown(&was.title), shown(&was.start)),
                    None => format!("the event {}", shown(w.uid.as_deref().unwrap_or("?"))),
                };
                match w.op {
                    CalOp::Create => {
                        let mut s = format!(
                            "add \"{}\" to your {cal} calendar, {} to {}",
                            shown(w.title.as_deref().unwrap_or("")),
                            shown(w.start.as_deref().unwrap_or("?")),
                            shown(w.end.as_deref().unwrap_or("?")),
                        );
                        if let Some(l) = &w.location {
                            s += &format!(", at {}", shown(l));
                        }
                        if w.description.is_some() {
                            s += ", with the note below";
                        }
                        s
                    }
                    CalOp::Edit => {
                        let mut changes = Vec::new();
                        if let Some(t) = &w.title {
                            changes.push(format!("the title to \"{}\"", shown(t)));
                        }
                        if let (Some(s), Some(e)) = (&w.start, &w.end) {
                            changes.push(format!("the time to {} to {}", shown(s), shown(e)));
                        }
                        if let Some(l) = &w.location {
                            changes.push(format!("the place to {}", shown(l)));
                        }
                        if w.description.is_some() {
                            changes.push("the note to the one below".to_string());
                        }
                        format!(
                            "change {event} on your {cal} calendar: {}",
                            changes.join(", ")
                        )
                    }
                    CalOp::Delete => format!("delete {event} from your {cal} calendar"),
                }
            }
            Action::MailSend(m) => format!(
                "send this mail from {} to {}: \"{}\"",
                m.from
                    .as_deref()
                    .map(shown)
                    .unwrap_or_else(|| "your mail".to_string()),
                shown(&m.to.join(", ")),
                shown(&m.subject)
            ),
            Action::BlueskyPost(p) => {
                let r = p.ready.as_ref();
                let me = format!(
                    "{}{}",
                    as_whom(r.map(|r| r.as_handle.as_str())),
                    with_images(p.images.len())
                );
                match (
                    r.and_then(|r| r.parent.as_ref()),
                    r.and_then(|r| r.quoted.as_ref()),
                ) {
                    (Some(t), _) => format!(
                        "reply on Bluesky as {me} to {}{}",
                        shown(&t.shown.by),
                        its_text(&p.text)
                    ),
                    (None, Some(t)) => format!(
                        "quote {} on Bluesky as {me}{}",
                        shown(&t.shown.by),
                        its_text(&p.text)
                    ),
                    (None, None) => format!("post this on Bluesky as {me}{}", its_text(&p.text)),
                }
            }
            Action::BlueskyReact(r) => {
                let verb = match r.react {
                    ReactKind::Like => "like",
                    ReactKind::Repost => "repost",
                };
                match &r.ready {
                    // Not the post's text: that is a stranger's, and this is
                    // the harness's own line (#892 PR 3a review).
                    Some(x) => format!("{verb} {}'s post on Bluesky", shown(&x.subject.shown.by)),
                    None => format!("{verb} a post on Bluesky: {}", shown(&r.post)),
                }
            }
            Action::BlueskyMessage(m) => format!(
                "send {} a Bluesky message: \"{}\"",
                m.ready
                    .as_ref()
                    .map_or_else(|| shown(&m.to), |r| format!("@{}", shown(&r.to_handle))),
                shown(&m.text)
            ),
        }
    }

    /// **What the person reads in full before answering** (#469), below the
    /// summary: a calendar note, or the whole mail -- from, to, cc, subject
    /// and every line of the body. Agent-written lines are quoted; the header
    /// lines hold only checked addresses and a one-line subject. `None` when
    /// the summary says everything.
    pub fn details(&self) -> Option<String> {
        match self {
            // **The request as the proxy held it**: the agent wrote all of
            // it, so the query and the body are quoted.
            Action::ConnectionChange(c) => {
                let mut s = if let Some(p) = &c.paste {
                    let mut t = format!(
                        "You paste the key below; it's sealed on your device, and vilago puts it \
                         in this request at {} and nowhere else, sends it once, and forgets it. \
                         Your agents never see it.",
                        p.places
                            .iter()
                            .map(|x| shown(x))
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                    if p.listed {
                        t += &format!(
                            " This is {}'s secret store{}. Code deployed there can read it.",
                            shown(&c.connection),
                            p.target
                                .as_deref()
                                .map(|x| format!(" ({})", shown(x)))
                                .unwrap_or_default()
                        );
                    } else {
                        t += &format!(
                            " **vilago can't tell whether {0} keeps this secret.** Your agent \
                             may be able to read it back there through your {0} connection, \
                             and code deployed there can read it.",
                            shown(&c.connection)
                        );
                    }
                    t
                } else if let Some(st) = &c.store {
                    format!(
                        "Your {} key goes into {}{}{}: vilago puts it there, in the places this \
                         request names, and your agents never see it. **The service keeps it, \
                         and code deployed there can read it**, and your {} connection's rules \
                         don't apply to the stored copy. Some requests also set what runs \
                         there (a run command, code): look at the body below.",
                        shown(&st.source_name),
                        shown(&c.connection),
                        st.target
                            .as_deref()
                            .map(|t| format!(" ({})", shown(t)))
                            .unwrap_or_default(),
                        if st.names.is_empty() {
                            String::new()
                        } else {
                            format!(
                                " as {}",
                                st.names
                                    .iter()
                                    .map(|n| shown(n))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )
                        },
                        shown(&st.source_name)
                    )
                } else if c.keyless {
                    format!(
                        "To a host your connection {} serves, with a credential that isn't its \
                         key, or none: perhaps a token a read through it handed back. Its rule \
                         decides, and a yes covers only this kind of change.",
                        shown(&c.connection)
                    )
                } else {
                    format!("Through your connection {}.", shown(&c.connection))
                };
                // **Money, the only change that asks** (#2039), but a paste,
                // which says so when it moves money too (j2's nit on #2154).
                match &c.paste {
                    None => s += " It moves money, so it asks every time, whatever its rule.",
                    Some(p) if p.money => {
                        s += " It moves money too, so it asks every time, whatever its rule."
                    }
                    Some(_) => {}
                }
                s += &format!("\n{} {}", shown(&c.method), shown(&c.at()));
                // **The AWS operation it names** (step 18c, part 2): its
                // agent's words, so quoted.
                if let Some(o) = &c.operation {
                    s += &format!(
                        "\nIts AWS operation, which a yes allows and no other:\n{}",
                        quoted(&crate::text::one_line(o, 300))
                    );
                }
                if let Some(q) = &c.query {
                    s += &format!("\nIts query:\n{}", quoted(&crate::text::one_line(q, 300)));
                }
                if let Some(t) = &c.content_type {
                    s += &format!("\nIts content type: {}", shown(t));
                }
                // **A body too big to show** (#1970): its size, as people read
                // it, and a yes still allows exactly all of it.
                match (c.body_start.is_empty(), c.body_len) {
                    (true, Some(n)) => {
                        s += &format!(
                            "\nIts body is {}, too big to show here. A yes allows exactly all of \
                             it.",
                            size_words(n)
                        );
                    }
                    (true, None) => s += "\nIt has no body.",
                    (false, n) => {
                        s += &format!("\nIts body begins:\n{}", quoted(&c.body_start));
                        if let Some(n) = n {
                            s += &format!(
                                "\nThat's only its start: the body is {}, and a yes allows all \
                                 of it.",
                                size_words(n)
                            );
                        }
                    }
                }
                if let Some(f) = c.files {
                    s += &format!("\nIt carries {f} file{}.", if f == 1 { "" } else { "s" });
                }
                Some(s)
            }
            // **The call as the agent asked it**: the server named the tool
            // and said what it does, and the agent wrote the arguments, so
            // each is quoted.
            Action::McpCall(c) => {
                let mut s = format!(
                    "Through your connection {}, to {}, a third party's MCP server.",
                    shown(&c.connection),
                    shown(&c.server)
                );
                s += if c.read_only {
                    "\nIts server marks it read-only."
                } else {
                    "\nIts server doesn't mark it read-only, and its service moves money, so it may \
                     move money there."
                };
                if !c.about.is_empty() {
                    s += &format!(
                        "\nWhat its server says it does:\n{}",
                        quoted(&crate::text::one_line(&c.about, 300))
                    );
                }
                let args = crate::text::one_line(&c.args_start, MCP_ARGS_SHOWN);
                if args.is_empty() || args == "{}" {
                    s += "\nIt has no arguments.";
                } else {
                    s += &format!("\nIts arguments:\n{}", quoted(&args));
                }
                // **A cut is said in the harness's words** (j2's N1 on
                // #1388): the agent sorts first what the card shows.
                if c.args_len > MCP_ARGS_SHOWN {
                    s += &format!(
                        "\nThat's only their start: they're {} characters, and a yes allows \
                         all of them.",
                        c.args_len
                    );
                }
                Some(s)
            }
            // **What changed, in the server's words**, each line quoted.
            Action::McpTools(t) => {
                let mut s = format!(
                    "Your connection {} lists other tools than you approved, so your agents use \
                     none of them until you say yes.",
                    shown(&t.connection)
                );
                // **Its tools then run without asking** (#2039, D12), but on a
                // service that moves money one its server doesn't mark
                // read-only (j2's 6 on #2054).
                s += "\nOnce you say yes, its tools run without asking you, but where its \
                      service moves money, those it doesn't mark read-only, which each ask.";
                if t.read_only_new > 0 {
                    s += &format!(
                        " The {} new or changed tools it marks read-only are listed first.",
                        t.read_only_new
                    );
                }
                if !t.added.is_empty() {
                    s += &format!(
                        "\nNew, as its server describes them:\n{}",
                        tools_shown(&t.added)
                    );
                }
                if !t.changed.is_empty() {
                    s += &format!(
                        "\nChanged, as its server describes them now:\n{}",
                        tools_shown(&t.changed)
                    );
                }
                if !t.gone.is_empty() {
                    s += &format!("\nGone: {}", shown(&t.gone.join(", ")));
                }
                Some(s)
            }
            // **The whole report, as it will be posted** (#2078): every line
            // the agent's, quoted, then what the filter flagged, and the way
            // to file it oneself.
            Action::IssueReport(r) => {
                let mut s = format!(
                    "As you, through your GitHub connection {}. It's posted exactly as below, \
                     where anyone can read it.\n",
                    shown(&r.connection)
                );
                if let Some(t) = &r.title {
                    s += &format!("\nTitle:\n{}\n", quoted(t));
                }
                s += &format!("\n{}\n", quoted(&r.text()));
                s += "\nI checked it for addresses, numbers, keys and paths. Read it for \
                      anything else private.";
                if !r.flags.is_empty() {
                    s += "\nLook at these before you say yes:";
                    for f in &r.flags {
                        s += &format!("\n- {}", crate::text::one_line(f, 200));
                    }
                }
                s += &format!(
                    "\nOr {} yourself, from your browser: {}",
                    if r.issue.is_some() { "add it" } else { "file it" },
                    r.link()
                );
                Some(s)
            }
            // **What the page said**, each line quoted (#2040): the site's
            // words, not the harness's. Money: once, and nothing standing.
            // **What it changes, against what** (#2074 PR 3): the harness's
            // words, from the checked list; each name and host one line.
            // **What's signed, and for what** (#2112 PR C): the harness's
            // words, the file's own only quoted, or in the reviewer.
            Action::FileSign(f) => {
                let preview = match &f.preview {
                    FilePreview::Text { text } if text.is_empty() => "It's empty.".to_string(),
                    FilePreview::Text { text } => format!(
                        "What it says:\n{}{}",
                        quoted(text),
                        match crate::ponto::published::chars_named(text) {
                            n if n.is_empty() => String::new(),
                            n => format!("\nCharacters in it that aren't plain ASCII:{n}"),
                        }
                    ),
                    // **The kept bytes, as plain text** (j2's review 1 and 2):
                    // what the reviewer shows is what's signed.
                    FilePreview::Reviewer { why } => format!(
                        "{} It's in the reviewer as plain text, the bytes this card names, under \
                         its SHA-256: read it there.",
                        shown(why)
                    ),
                    FilePreview::Kind { kind } => format!(
                        "It's {}, so it isn't shown: compare its SHA-256 with your copy's.",
                        shown(kind)
                    ),
                };
                Some(format!(
                    "What it's for: a file, so others can check it's from you (namespace \
                     \"file\").\nThe file: {}{}, in {}, {}, SHA-256 {}\nAsked by {}, in \
                     your one-to-one with it, on your turn.\n\n{preview}",
                    shown(&f.rel),
                    crate::ponto::published::chars_named(&f.rel),
                    shown(&f.place),
                    size_words(f.size),
                    shown(&f.sha256),
                    shown(&f.by_name),
                ))
            }
            Action::ServiceListSign(l) => Some(format!(
                "Against {}:\n{}\n\n{}, sha256 {}…{}. Once it's signed, it's checked again and \
                 published.",
                shown(&l.against),
                l.changes_said(),
                size_words(l.size),
                l.sha256.get(..4).unwrap_or(""),
                l.sha256.get(l.sha256.len().saturating_sub(4)..).unwrap_or("")
            )),
            Action::BrowserPay(p) => {
                let mut s = format!(
                    "Its browser pressed a button on {} that looks like paying. The button says:\n{}",
                    shown(&p.site),
                    quoted(&crate::text::one_line(&p.button, 120))
                );
                match &p.total {
                    Some(t) => {
                        s += &format!(
                            "\nThe page shows this total:\n{}",
                            quoted(&crate::text::one_line(t, 120))
                        )
                    }
                    None => s += "\nThe harness could not read a total on the page.",
                }
                s += &format!("\nWhy it was held: {}.", shown(&p.why));
                Some(s)
            }
            // **The watch's words**: what it will tell them, quoted (the
            // agent wrote it), and what the group is and isn't told.
            Action::WatchStart(w) => Some(format!(
                "It will read everything said there and tell you only when:\n{}\n{WATCH_NOBODY_IS_TOLD} \
                 Tasks of mine that came from there wait until I stop watching it.",
                quoted(&w.instruction)
            )),
            // **The ring's words, labelled as the ring's**: everything in it
            // came from a note, quoted so none passes for the harness's.
            Action::TaskGift(g) => {
                let mut s = String::from("It came from a note from your ring. As written there:\n");
                s += &quoted(&g.title);
                s += "\n";
                s += &quoted(&format!(
                    "{} {}",
                    format!("{:?}", g.verb).to_lowercase(),
                    g.pointer.0
                ));
                if let Some(n) = &g.note {
                    s += "\n";
                    s += &quoted(n);
                }
                // What else it carries (the follow-up's review, M5).
                if let Some(d) = &g.due {
                    s += &format!("\nDue: {}", shown(&d.day));
                    if let Some(at) = &d.at {
                        s += &format!(" {}", shown(at));
                    }
                }
                if let Some(c) = &g.choices {
                    s += "\nOptions:\n";
                    s += &quoted(&c.options.join("\n"));
                }
                if matches!(
                    g.for_whom,
                    crate::ForWhom::Person {
                        call_when_done: true,
                        ..
                    }
                ) {
                    s += "\nIt rings you when it is done.";
                }
                Some(s)
            }
            Action::CalendarWrite(w) => w.description.as_deref().map(quoted),
            Action::MailSend(m) => {
                let mut s = String::new();
                if let Some(f) = &m.from {
                    s += &format!("From: {f}\n");
                }
                s += &format!("To: {}\n", m.to.join(", "));
                if !m.cc.is_empty() {
                    s += &format!("Cc: {}\n", m.cc.join(", "));
                }
                s += &format!("Subject: {}\n\n{}", shown(&m.subject), quoted(&m.body));
                Some(s)
            }
            Action::BlueskyPost(p) => {
                let r = p.ready.as_ref();
                let mut s = format!("As {}", as_whom(r.map(|r| r.as_handle.as_str())));
                if !p.text.trim().is_empty() {
                    s += &format!("\n\n{}", quoted(&p.text));
                }
                if !p.images.is_empty() {
                    let each: Vec<String> = p
                        .images
                        .iter()
                        .enumerate()
                        .map(|(n, im)| quoted(&format!("image {}: {}", n + 1, im.alt)))
                        .collect();
                    s += &format!(
                        "\n\nWith {}:\n{}",
                        with_images(p.images.len()).trim_start_matches(", with "),
                        each.join("\n")
                    );
                }
                if let Some(t) = r.and_then(|r| r.parent.as_ref()) {
                    s += &format!("\n\n{}", the_post("Replying to", t));
                }
                if let Some(t) = r.and_then(|r| r.quoted.as_ref()) {
                    s += &format!("\n\n{}", the_post("Quoting", t));
                }
                Some(s)
            }
            Action::BlueskyReact(r) => r.ready.as_ref().map(|x| {
                format!(
                    "As {}\n\n{}",
                    as_whom(Some(&x.as_handle)),
                    the_post("The post, by", &x.subject)
                )
            }),
            Action::BlueskyMessage(m) => {
                let r = m.ready.as_ref();
                let to = r.map_or_else(|| shown(&m.to), |r| format!("@{}", shown(&r.to_handle)));
                let mut s = format!(
                    "As {}, to {to}\n\n{}",
                    as_whom(r.map(|r| r.as_handle.as_str())),
                    quoted(&m.text)
                );
                if let Some(t) = r.and_then(|r| r.quoted.as_ref()) {
                    s += &format!("\n\n{}", the_post("Quoting", t));
                }
                Some(s)
            }
        }
    }

    /// The first answer's words: "1 - {do_line}".
    pub fn do_line(&self) -> &'static str {
        match self {
            Action::TaskGift(_) => "Give it",
            Action::WatchStart(_) => "Watch it",
            Action::IssueReport(r) if r.issue.is_some() => "Add it",
            Action::IssueReport(_) => "File it",
            Action::ConnectionChange(c) if c.store.is_some() || c.paste.is_some() => "Store it",
            Action::ServiceListSign(_) | Action::FileSign(_) => "Sign it",
            Action::ConnectionChange(_) | Action::McpCall(_) | Action::BrowserPay(_) => {
                "Allow it once"
            }
            Action::McpTools(_) => "Use them",
            Action::CalendarWrite(w) => match w.op {
                CalOp::Create => "Add it",
                CalOp::Edit => "Change it",
                CalOp::Delete => "Delete it",
            },
            Action::MailSend(_) => "Send it",
            Action::BlueskyPost(p) if p.ready.as_ref().is_some_and(|r| r.parent.is_some()) => {
                "Reply"
            }
            Action::BlueskyPost(_) => "Post it",
            Action::BlueskyReact(r) => match r.react {
                ReactKind::Like => "Like it",
                ReactKind::Repost => "Repost it",
            },
            Action::BlueskyMessage(_) => "Send it",
        }
    }

    /// **The action as the store records it**: a create gets a UID of the
    /// store's making, so a retry after a crash writes the same event again
    /// rather than a second one. An agent-given UID on a create is refused,
    /// here as well as in [`CalendarWrite::check`], because this is the one
    /// place every proposal passes. A mail must say who it is from, which only
    /// the harness fills in.
    /// **The same request as `other`, as its person would read them**
    /// (#840 PR 3): equal but for the uid a create is given when it is
    /// proposed, which no two creates share.
    pub fn same_request(&self, other: &Action) -> bool {
        let bare = |a: &Action| match a {
            Action::CalendarWrite(w) if w.op == CalOp::Create => {
                let mut w = w.clone();
                w.uid = None;
                Action::CalendarWrite(w)
            }
            Action::BlueskyPost(p) => {
                let mut p = p.clone();
                p.rkey = None;
                Action::BlueskyPost(p)
            }
            Action::BlueskyReact(r) => {
                let mut r = r.clone();
                r.rkey = None;
                Action::BlueskyReact(r)
            }
            // **A paste's handoff is its card's** (#1981): the same request
            // sent again is the same card.
            Action::ConnectionChange(c) if c.paste.is_some() => {
                let mut c = c.clone();
                if let Some(p) = c.paste.as_mut() {
                    p.handoff = None;
                }
                Action::ConnectionChange(c)
            }
            a => a.clone(),
        };
        bare(self) == bare(other)
    }

    fn prepared(self) -> Result<Self> {
        match self {
            Action::CalendarWrite(mut w) => {
                if w.op == CalOp::Create {
                    if w.uid.is_some() {
                        anyhow::bail!("a create does not take a uid");
                    }
                    let mut b = [0u8; 16];
                    getrandom::getrandom(&mut b)
                        .map_err(|e| anyhow::anyhow!("randomness for an event uid: {e}"))?;
                    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
                    w.uid = Some(format!("{hex}@vilago"));
                }
                Ok(Action::CalendarWrite(w))
            }
            Action::MailSend(m) => {
                if m.from.is_none() {
                    anyhow::bail!("a mail is proposed with the harness's From, and this has none");
                }
                Ok(Action::MailSend(m))
            }
            Action::BlueskyPost(mut p) => {
                if p.ready.is_none() {
                    anyhow::bail!(NO_LOOKUPS);
                }
                if p.rkey.is_some() {
                    anyhow::bail!("a request does not take a record key");
                }
                p.rkey = Some(fresh_tid()?);
                Ok(Action::BlueskyPost(p))
            }
            Action::BlueskyReact(mut r) => {
                if r.ready.is_none() {
                    anyhow::bail!(NO_LOOKUPS);
                }
                if r.rkey.is_some() {
                    anyhow::bail!("a request does not take a record key");
                }
                r.rkey = Some(fresh_tid()?);
                Ok(Action::BlueskyReact(r))
            }
            Action::BlueskyMessage(m) => {
                if m.ready.is_none() {
                    anyhow::bail!(NO_LOOKUPS);
                }
                Ok(Action::BlueskyMessage(m))
            }
            Action::TaskGift(g) => Ok(Action::TaskGift(g)),
            Action::WatchStart(w) => {
                let said = w.instruction.trim();
                if said.is_empty() {
                    anyhow::bail!("a watch needs an instruction");
                }
                if said.chars().count() > crate::watches::MAX_INSTRUCTION_CHARS {
                    anyhow::bail!(
                        "the instruction is at most {} characters",
                        crate::watches::MAX_INSTRUCTION_CHARS
                    );
                }
                Ok(Action::WatchStart(WatchStart {
                    instruction: said.to_string(),
                    ..w
                }))
            }
            Action::ConnectionChange(c) => Ok(Action::ConnectionChange(c)),
            Action::McpCall(c) => Ok(Action::McpCall(c)),
            Action::McpTools(t) => Ok(Action::McpTools(t)),
            Action::BrowserPay(p) => Ok(Action::BrowserPay(p)),
            // **Its sizes and its lines, checked again** (#2078): the tool
            // checked them, and this is the one place every proposal passes.
            Action::IssueReport(r) => {
                use crate::bug_reports::{invisible, repo_ok, BODY_MAX, TITLE_MAX};
                if !repo_ok(&r.repo) {
                    anyhow::bail!("{:?} isn't a repo", r.repo);
                }
                // **What the card can't show isn't posted** (j2's review of
                // #2092, 1): a break other than a line's, a control
                // character, or one that draws as nothing.
                let odd = |s: &str| {
                    s.chars().any(|c| {
                        (breaks_a_line(c) && c != '\n')
                            || (c.is_control() && c != '\n' && c != '\t')
                            || invisible(c)
                    })
                };
                if r.title.as_deref().is_some_and(odd) || odd(&r.body) {
                    anyhow::bail!(
                        "a report has characters that don't show, so its card couldn't show all \
                         of it"
                    );
                }
                match (&r.title, r.issue) {
                    (Some(t), None) => {
                        if t.trim().is_empty() || t.contains('\n') || t.chars().count() > TITLE_MAX
                        {
                            anyhow::bail!("a title is one line of at most {TITLE_MAX} characters");
                        }
                    }
                    (None, Some(_)) => {}
                    _ => anyhow::bail!("a report is a new issue with a title, or a comment on one"),
                }
                if r.body.trim().is_empty() || r.body.chars().count() > BODY_MAX {
                    anyhow::bail!(
                        "a report's body is at most {BODY_MAX} characters, and not empty"
                    );
                }
                Ok(Action::IssueReport(r))
            }
            Action::ServiceListSign(l) => {
                if l.sha256.len() != 64 || !l.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                    anyhow::bail!("a service list is asked for by its bytes' SHA-256");
                }
                Ok(Action::ServiceListSign(l))
            }
            Action::FileSign(f) => {
                if f.sha256.len() != 64 || !f.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                    anyhow::bail!("a file is asked to be signed by its bytes' SHA-256");
                }
                // **Nothing on the card hides or reorders text** (the plan's
                // "The card"): a preview the harness made is checked again.
                if let FilePreview::Text { text } = &f.preview {
                    if file_preview(text.as_bytes()) != f.preview {
                        anyhow::bail!("a file's preview has to open in the reviewer");
                    }
                }
                Ok(Action::FileSign(f))
            }
        }
    }
}

/// What happened, in order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Kind {
    /// **An agent asked, and nothing has been decided.** Nothing has run.
    Proposed {
        human: HumanId,
        asked_by: AgentId,
        conv: ConvId,
        /// The turn that asked. Recorded, not checked: see
        /// [`crate::proposals::answerable`].
        turn: TurnId,
        at: u64,
        /// The whole action, so a yes carries out exactly what was shown.
        /// Boxed: it makes this variant much the largest, and the log holds
        /// many more of the small ones. Serialised as the action itself.
        action: Box<Action>,
        /// **Asked for by the person themself** (#840): the asking turn was
        /// its agent answering them in their own one-to-one. A confirmation,
        /// not an approval. Absent on every line before this, which reads as
        /// an approval.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        confirm: bool,
        /// **The agent's own words** for why it asks (#840 PR 3, LLD §3.4).
        /// Absent when it gave none, and on every line before this.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// **A waiting request, amended** (#2019): a reply's draft changed, by a
    /// second mail on its thread or by the person's own edit. What it is now is
    /// this action, not the proposal's own.
    Amended {
        proposal: u64,
        at: u64,
        action: Box<Action>,
    },
    /// The harness put the question to the person, as message `msg`. Repeated
    /// when it is posted again; the latest counts.
    Asked {
        proposal: u64,
        /// The chat question's message id, or 0 when this line records a row
        /// or a line instead (#840): 0 is never a message.
        msg: u32,
        at: u64,
        /// The approval row standing for the request (#840).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        row: Option<String>,
        /// The open line posted for it (#840).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<u32>,
    },
    /// The person said no.
    Declined {
        proposal: u64,
        at: u64,
        /// **Why, when nobody said no** (#840): set by
        /// [`crate::proposals::settle_lapsed`] and by a withdraw
        /// ([`crate::proposals::Proposals::withdraw`]), so a request nobody
        /// answered is told apart from a person's no. Absent on every
        /// person's answer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// The person said yes and the harness is to carry the action out.
    Requested { proposal: u64, at: u64 },
    /// **The harness began carrying out an action that must not run twice**
    /// -- a mail send -- recorded before it starts. A request found with this
    /// and no outcome was cut off mid-way (a crash, a restart), so it is not
    /// run again: the mail may have gone out.
    Started { request: u64, at: u64 },
    /// It was done; `said` is what the room is told.
    Done { request: u64, said: String, at: u64 },
    /// It was not, and this is why.
    Failed {
        request: u64,
        reason: String,
        at: u64,
    },
    /// **The room was told, or telling it was attempted.** Recorded BEFORE the
    /// message goes out, so an outcome is announced at most once.
    Announced { request: u64, at: u64 },
}

pub type Entry = crate::proposals::Entry<Kind>;

/// A proposal, as the harness needs it to ask the question: the action.
pub type Proposal = crate::proposals::Proposal<Action>;

/// A proposal waiting on its person.
pub type Waiting = crate::proposals::Waiting<Action>;

impl Line for Kind {
    type What = Action;

    fn proposal(&self, seq: u64) -> Option<Proposal> {
        let Kind::Proposed {
            confirm,
            reason,
            human,
            asked_by,
            conv,
            at,
            action,
            ..
        } = self
        else {
            return None;
        };
        Some(Proposal {
            confirm: *confirm,
            reason: reason.clone(),
            seq,
            human: human.clone(),
            asked_by: asked_by.clone(),
            conv: conv.clone(),
            at: *at,
            what: action.as_ref().clone(),
        })
    }

    fn amends(&self) -> Option<(u64, Action)> {
        match self {
            Kind::Amended {
                proposal, action, ..
            } => Some((*proposal, action.as_ref().clone())),
            _ => None,
        }
    }

    fn asked_of(&self) -> Option<(u64, u32)> {
        match self {
            Kind::Asked { proposal, msg, .. } => Some((*proposal, *msg)),
            _ => None,
        }
    }

    fn asked(proposal: u64, msg: u32, at: u64) -> Self {
        Kind::Asked {
            proposal,
            msg,
            at,
            row: None,
            line: None,
        }
    }

    fn lapsed(p: &Proposal, reason: &str, at: u64) -> Self {
        Kind::Declined {
            proposal: p.seq,
            at,
            reason: Some(reason.to_string()),
        }
    }

    fn asked_row(&self) -> Option<(u64, String)> {
        match self {
            Kind::Asked {
                proposal,
                row: Some(row),
                ..
            } => Some((*proposal, row.clone())),
            _ => None,
        }
    }

    fn asked_with_row(proposal: u64, msg: u32, row: String, at: u64) -> Self {
        Kind::Asked {
            proposal,
            msg,
            at,
            row: Some(row),
            line: None,
        }
    }

    fn asked_marker(proposal: u64, row: Option<String>, line: Option<u32>, at: u64) -> Self {
        Kind::Asked {
            proposal,
            msg: 0,
            at,
            row,
            line,
        }
    }

    fn settled_how(&self) -> Option<(u64, crate::proposals::Settled)> {
        use crate::proposals::Settled;
        match self {
            Kind::Requested { proposal, .. } => Some((*proposal, Settled::Allowed)),
            Kind::Declined {
                proposal, reason, ..
            } => Some((
                *proposal,
                match reason {
                    Some(why) => Settled::Because(why.clone()),
                    None => Settled::NotAllowed,
                },
            )),
            _ => None,
        }
    }

    fn answered(p: &Proposal, yes: bool, at: u64) -> Self {
        let proposal = p.seq;
        if yes {
            Kind::Requested { proposal, at }
        } else {
            Kind::Declined {
                proposal,
                at,
                reason: None,
            }
        }
    }
}

/// One approved action the harness has not carried out yet.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub request: u64,
    pub human: HumanId,
    pub asked_by: AgentId,
    pub conv: ConvId,
    pub action: Action,
}

/// An action that finished, one way or the other, and has not been said in the
/// room yet.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub request: u64,
    pub human: HumanId,
    pub conv: ConvId,
    pub asked_by: AgentId,
    pub action: Action,
    /// `Ok(what to say)` or `Err(why)`.
    pub result: std::result::Result<String, String>,
}

pub struct OwnerActions {
    entries: Proposals<Kind>,
}

impl OwnerActions {
    /// The store's shared lines, for what every question store does alike.
    pub fn proposals(&self) -> &crate::proposals::Proposals<Kind> {
        &self.entries
    }

    /// One store for the whole install, beside the others.
    pub fn open(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        Ok(Self {
            entries: Proposals::at(root.join("actions.jsonl")),
        })
    }

    /// **The reply by `asked_by` still waiting on `thread`** (#2019): one card
    /// for each thread, so a second mail on it updates this one.
    pub fn waiting_reply(&self, asked_by: &AgentId, thread: &str) -> Result<Option<Proposal>> {
        Ok(self
            .waiting_all()?
            .into_iter()
            .map(|w| w.proposal)
            .find(|p| {
                &p.asked_by == asked_by
                    && matches!(&p.what, Action::MailSend(m)
                        if m.reply.as_ref().is_some_and(|r| r.thread == thread))
            }))
    }

    /// **Replace what a waiting reply says** (#2019): the card stays, and its
    /// request, with the new draft. Only a reply, only to the same people on
    /// the same thread, only while it waits, and `updated` is set on it. `Err`
    /// if it was answered in between, and the caller asks anew.
    pub fn amend_reply(&self, proposal: u64, new: MailSend) -> Result<()> {
        self.entries.update(|all, _| {
            if crate::proposals::settled(all).contains(&proposal) {
                anyhow::bail!("that request has already been answered");
            }
            let Some(p) = crate::proposals::find(all, proposal) else {
                anyhow::bail!("there is no such request");
            };
            let Action::MailSend(old) = &p.what else {
                anyhow::bail!("that request is not a mail");
            };
            let (Some(a), Some(b)) = (&old.reply, &new.reply) else {
                anyhow::bail!("that request is not a reply");
            };
            if a.thread != b.thread || old.to != new.to || old.from != new.from {
                anyhow::bail!("that reply is not on the same thread, to the same people");
            }
            let mut new = new;
            if let Some(r) = new.reply.as_mut() {
                r.updated = true;
            }
            Ok(Kind::Amended {
                proposal,
                at: now(),
                action: Box::new(Action::MailSend(new)),
            })
        })?;
        Ok(())
    }

    /// **The person's edit, carried in their decision** (#2019): the text of a
    /// waiting reply, and only the text -- its people and subject stay. `Err`
    /// when it is no reply, was answered, is not theirs, or the text can't go.
    pub fn edit_reply_text(&self, proposal: u64, human: &HumanId, text: &str) -> Result<()> {
        check_mail_text(text).map_err(|e| anyhow::anyhow!(e))?;
        self.entries.update(|all, _| {
            if crate::proposals::settled(all).contains(&proposal) {
                anyhow::bail!("that request has already been answered");
            }
            let Some(p) = crate::proposals::find(all, proposal) else {
                anyhow::bail!("there is no such request");
            };
            crate::proposals::answerable(&p.human, human)?;
            let Action::MailSend(m) = &p.what else {
                anyhow::bail!("that request is not a mail");
            };
            if m.reply.is_none() {
                anyhow::bail!("only a reply's text is edited here");
            }
            let mut m = m.clone();
            m.body = text.to_string();
            Ok(Kind::Amended {
                proposal,
                at: now(),
                action: Box::new(Action::MailSend(m)),
            })
        })?;
        Ok(())
    }

    /// Record the question. Nothing has run and nothing is decided. A create
    /// is given its UID here: [`Action::prepared`].
    pub fn propose(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        action: Action,
    ) -> Result<Proposal> {
        self.propose_as(human, asked_by, conv, turn, action, false)
    }

    /// **The same request by `asked_by`, still waiting** (#840 PR 3, its final
    /// review): many may wait at once, but a turn asking again must not have
    /// its person carry out the same mail or calendar write twice.
    pub fn waiting_same(&self, asked_by: &AgentId, action: &Action) -> Result<Option<Proposal>> {
        Ok(self
            .waiting_all()?
            .into_iter()
            .map(|w| w.proposal)
            .find(|p| &p.asked_by == asked_by && p.what.same_request(action)))
    }

    /// **The same request by `asked_by`, already allowed in `turn`** (#2036):
    /// a mail or a Bluesky write goes with no card, so a turn that asks for
    /// it again must not have it carried out twice -- a mail can't be unsent.
    /// Allowed however it was: with no card, or a card's yes.
    pub fn allowed_in_turn(
        &self,
        asked_by: &AgentId,
        turn: &TurnId,
        action: &Action,
    ) -> Result<Option<Proposal>> {
        let all = self.entries.read_all()?;
        let allowed: std::collections::HashSet<u64> = all
            .iter()
            .filter_map(|e| match &e.kind {
                Kind::Requested { proposal, .. } => Some(*proposal),
                _ => None,
            })
            .collect();
        Ok(all
            .iter()
            .filter(|e| {
                allowed.contains(&e.seq)
                    && matches!(&e.kind, Kind::Proposed { turn: t, .. } if t == turn)
            })
            .filter_map(|e| crate::proposals::find(&all, e.seq))
            .find(|p| &p.asked_by == asked_by && p.what.same_request(action)))
    }

    /// [`Self::propose`], **saying whether its person asked for it** (#840):
    /// `confirm` true is a confirmation, false an approval (LLD §1).
    #[allow(clippy::too_many_arguments)]
    pub fn propose_as(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        action: Action,
        confirm: bool,
    ) -> Result<Proposal> {
        self.propose_as_with_reason(human, asked_by, conv, turn, action, confirm, None)
    }

    /// [`Self::propose_as`], **with the agent's own words for why** (#840 PR
    /// 3, LLD §3.4).
    #[allow(clippy::too_many_arguments)]
    pub fn propose_as_with_reason(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        action: Action,
        confirm: bool,
        reason: Option<&str>,
    ) -> Result<Proposal> {
        let action = action.prepared()?;
        self.entries.propose(|_| Kind::Proposed {
            confirm,
            reason: reason.map(str::to_string),
            human: human.clone(),
            asked_by: asked_by.clone(),
            conv: conv.clone(),
            turn: turn.clone(),
            at: now(),
            action: Box::new(action),
        })
    }

    /// **A request allowed with no card**: a calendar write (#2026), a mail
    /// or a Bluesky write (#2036). The person's own agent does these without
    /// asking, so each is recorded and its yes given at once, and the harness
    /// carries it out, says how it went in its chat and keeps the record, as
    /// for any yes.
    #[allow(clippy::too_many_arguments)]
    pub fn propose_allowed(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        action: Action,
        confirm: bool,
        reason: Option<&str>,
    ) -> Result<Proposal> {
        let p =
            self.propose_as_with_reason(human, asked_by, conv, turn, action, confirm, reason)?;
        self.allow_now(p.seq, human)?;
        Ok(p)
    }

    /// **Yes to `proposal`, from its person, whether or not a card was
    /// posted for it** (#2026): only theirs, and only while it waits.
    pub fn allow_now(&self, proposal: u64, human: &HumanId) -> Result<Entry> {
        self.entries.update(|all, _| {
            if crate::proposals::settled(all).contains(&proposal) {
                anyhow::bail!("that request has already been answered");
            }
            let Some(p) = crate::proposals::find(all, proposal) else {
                anyhow::bail!("there is no such request");
            };
            crate::proposals::answerable(&p.human, human)?;
            Ok(Kind::Requested {
                proposal,
                at: now(),
            })
        })
    }

    /// **Every request still waiting**, oldest first: not only each agent's
    /// oldest, as [`Self::waiting_all`] gives (#2026).
    pub fn live(&self) -> Result<Vec<Proposal>> {
        let all = self.entries.read_all()?;
        let settled = crate::proposals::settled(&all);
        Ok(all
            .iter()
            .filter(|e| matches!(e.kind, Kind::Proposed { .. }) && !settled.contains(&e.seq))
            .filter_map(|e| crate::proposals::find(&all, e.seq))
            .collect())
    }

    /// Record that the harness posted the question, as message `msg`.
    pub fn asked(&self, proposal: u64, msg: u32) -> Result<()> {
        self.entries.asked(proposal, msg)
    }

    /// **The person's answer**, checked and recorded once:
    /// [`Proposals::answer`]. `Some` is the action to carry out, on a yes.
    pub fn answer(&self, proposal: u64, human: &HumanId, yes: bool) -> Result<Option<Pending>> {
        Ok(self
            .entries
            .answer(proposal, human, yes)?
            .map(|(request, p)| pending_from(request, &p)))
    }

    /// The oldest live proposal by `asked_by`: [`Proposals::waiting`].
    pub fn waiting(&self, asked_by: &AgentId) -> Result<Option<Waiting>> {
        self.entries.waiting(asked_by)
    }

    /// **How many requests `asked_by` made for `human` from `since` on that
    /// `which` picks** (#2078: a day's bug reports), answered or not.
    pub fn asked_since(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        since: u64,
        which: impl Fn(&Action) -> bool,
    ) -> Result<usize> {
        Ok(self
            .entries
            .read_all()?
            .iter()
            .filter(|e| {
                matches!(&e.kind, Kind::Proposed { human: h, asked_by: a, at, action, .. }
                    if h == human && a == asked_by && *at >= since && which(action))
            })
            .count())
    }

    /// Every agent's oldest live proposal, from one read.
    pub fn waiting_all(&self) -> Result<Vec<Waiting>> {
        self.entries.waiting_all()
    }

    /// Approved actions the harness has not carried out, oldest first.
    pub fn pending(&self) -> Result<Vec<Pending>> {
        let all = self.entries.read_all()?;
        let done = finished(&all);
        Ok(all
            .iter()
            .filter(|e| !done.contains(&e.seq))
            .filter_map(|e| match &e.kind {
                Kind::Requested { proposal, .. } => {
                    crate::proposals::find(&all, *proposal).map(|p| pending_from(e.seq, &p))
                }
                _ => None,
            })
            .collect())
    }

    /// **Record that `request` is starting, once**: `true` the first time,
    /// `false` if it was started before -- under the store's lock, so two
    /// passes cannot both get `true`. For an action that must not run twice.
    pub fn started(&self, request: u64) -> Result<bool> {
        let mut again = false;
        let wrote = self.entries.update(|all, _| {
            if all
                .iter()
                .any(|e| matches!(e.kind, Kind::Started { request: r, .. } if r == request))
            {
                again = true;
                anyhow::bail!("already started");
            }
            Ok(Kind::Started { request, at: now() })
        });
        match wrote {
            Ok(_) => Ok(true),
            Err(_) if again => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// **Whether `request` was started before**, without marking it (#1218):
    /// a send cut off mid-way says so before doing any work of its own. The
    /// mark itself is [`OwnerActions::started`]'s, made just before the send.
    pub fn was_started(&self, request: u64) -> Result<bool> {
        Ok(self
            .entries
            .read_all()?
            .iter()
            .any(|e| matches!(e.kind, Kind::Started { request: r, .. } if r == request)))
    }

    pub fn done(&self, request: u64, said: &str) -> Result<Entry> {
        self.entries.append(|_| Kind::Done {
            request,
            said: said.to_string(),
            at: now(),
        })
    }

    pub fn failed(&self, request: u64, reason: &str) -> Result<Entry> {
        self.entries.append(|_| Kind::Failed {
            request,
            reason: reason.to_string(),
            at: now(),
        })
    }

    /// Finished actions nobody has been told about. Like installs': the action
    /// runs off the event loop and may finish between ticks or before a
    /// restart, so "was the room told" is answered from the file.
    pub fn unannounced(&self) -> Result<Vec<Outcome>> {
        let all = self.entries.read_all()?;
        let told: std::collections::HashSet<u64> = all
            .iter()
            .filter_map(|e| match &e.kind {
                Kind::Announced { request, .. } => Some(*request),
                _ => None,
            })
            .collect();
        let mut out = Vec::new();
        for e in &all {
            let (request, result) = match &e.kind {
                Kind::Done { request, said, .. } => (*request, Ok(said.clone())),
                Kind::Failed {
                    request, reason, ..
                } => (*request, Err(reason.clone())),
                _ => continue,
            };
            if told.contains(&request) {
                continue;
            }
            let Some(Kind::Requested { proposal, .. }) =
                all.iter().find(|x| x.seq == request).map(|x| &x.kind)
            else {
                continue;
            };
            let Some(p) = crate::proposals::find(&all, *proposal) else {
                continue;
            };
            out.push(Outcome {
                request,
                human: p.human,
                conv: p.conv,
                asked_by: p.asked_by,
                action: p.what,
                result,
            });
        }
        Ok(out)
    }

    pub fn announced(&self, request: u64) -> Result<Entry> {
        self.entries
            .append(|_| Kind::Announced { request, at: now() })
    }

    pub fn path(&self) -> PathBuf {
        self.entries.path().to_path_buf()
    }

    pub fn read_all(&self) -> Result<Vec<Entry>> {
        self.entries.read_all()
    }
}

fn pending_from(request: u64, p: &Proposal) -> Pending {
    Pending {
        request,
        human: p.human.clone(),
        asked_by: p.asked_by.clone(),
        conv: p.conv.clone(),
        action: p.what.clone(),
    }
}

/// Requests that were carried out, or failed to be.
fn finished(all: &[Entry]) -> std::collections::HashSet<u64> {
    all.iter()
        .filter_map(|e| match &e.kind {
            Kind::Done { request, .. } | Kind::Failed { request, .. } => Some(*request),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod asking_before_acting {

    /// **A ring gift's approval shows what it carries** (#1023, the
    /// follow-up's review, M5): its due date, its options and a ring when
    /// done, as well as the ring's words, so a yes isn't given to what
    /// wasn't seen.
    #[test]
    fn a_ring_gift_shows_its_due_date_and_options() {
        let g = TaskGift {
            by: crate::InstanceKey::new("yuki", "j1"),
            to: HumanId("mia".into()),
            origin: ConvId("d:yuki".into()),
            verb: crate::Verb::Decide,
            pointer: crate::Pointer::new("dinner").unwrap(),
            title: "pick a dinner".into(),
            note: None,
            after: Vec::new(),
            for_whom: crate::ForWhom::Person {
                human: HumanId("yuki".into()),
                unattended: false,
                call_when_done: true,
            },
            choices: Some(crate::Choices {
                options: vec!["tacos".into(), "pho".into()],
                any: false,
            }),
            due: crate::DueDate::new("2026-10-20", Some("18:00"), "UTC").ok(),
            follows: Vec::new(),
            within: None,
            tags: Vec::new(),
        };
        let d = Action::TaskGift(g).details().unwrap();
        assert!(d.contains("Due: 2026-10-20 18:00"), "{d}");
        assert!(d.contains("> tacos") && d.contains("> pho"), "{d}");
        assert!(d.contains("rings you when it is done"), "{d}");
    }
    /// **A held request's card says what it was, the agent's words quoted**
    /// (Ponto step 4b): a query or a body can't add a line of the harness's.
    #[test]
    fn a_held_request_shows_what_it_was() {
        let c = ConnectionChange {
            by: crate::InstanceKey::new("yuki", "j1"),
            connection: "github".into(),
            method: "POST".into(),
            host: "api.github.com".into(),
            port: 443,
            path: "/repos/yuki/v/issues".into(),
            query: Some("draft=1".into()),
            content_type: Some("application/json".into()),
            body_sha256: "ab".repeat(32),
            body_start: "{\"title\":\"Weekly\"}\n1 - Allow it once".into(),
            body_len: None,
            files: None,
            keyless: false,
            task: None,
            operation: None,
            store: None,
            paste: None,
        };
        let a = Action::ConnectionChange(c.clone());
        assert_eq!(
            a.summary(),
            "send POST api.github.com/repos/yuki/v/issues through github, once"
        );
        let d = a.details().unwrap();
        assert!(d.contains("> draft=1"), "{d}");
        assert!(d.contains("Its content type: application/json"), "{d}");
        assert!(d.contains("> 1 - Allow it once"), "quoted: {d}");
        // **Money, said so** (#2039): the only change held.
        assert!(d.contains("It moves money, so it asks every time"), "{d}");
        let c2 = c.clone();
        let mut on = c;
        on.port = 8443;
        let d = Action::ConnectionChange(on).details().unwrap();
        assert!(d.contains("api.github.com:8443/repos"), "{d}");
        // **Only its start, said so** (j2's N1 on #1388).
        let mut long = c2.clone();
        long.body_len = Some(5000);
        let d = Action::ConnectionChange(long).details().unwrap();
        assert!(
            d.contains("That's only its start: the body is 5.0 KB, and a yes allows all of it."),
            "{d}"
        );
        // **Too big to show: its size and its files** (#1970), a podcast's
        // upload, with no start.
        let mut big = c2.clone();
        big.body_start = String::new();
        big.body_len = Some(15_000_000);
        big.files = Some(3);
        let d = Action::ConnectionChange(big).details().unwrap();
        assert!(
            d.contains(
                "Its body is 15.0 MB, too big to show here. A yes allows exactly all of it."
            ),
            "{d}"
        );
        assert!(
            d.contains("It carries 3 files.") && !d.contains("It has no body"),
            "{d}"
        );
        assert_eq!(size_words(999), "999 bytes");
        assert_eq!(size_words(6_400_000), "6.4 MB");
        // **Without its key, said so** (Yuki's answer on t3844).
        assert!(!d.contains("isn't its key"), "{d}");
        let mut keyless = c2;
        keyless.keyless = true;
        let a = Action::ConnectionChange(keyless);
        assert_eq!(
            a.summary(),
            "send POST api.github.com/repos/yuki/v/issues without the key of github, once"
        );
        let d = a.details().unwrap();
        assert!(
            d.starts_with("To a host your connection github serves, with a credential that isn't its key, or none")
                && d.contains("a yes covers only this kind of change"),
            "{d}"
        );
    }

    /// **A held AWS request's card names its operation** (Ponto step 18c,
    /// part 2), quoted, in its summary and its details, and its switch for
    /// the rest of a task is by it.
    #[test]
    fn a_held_aws_request_shows_its_operation() {
        let c = ConnectionChange {
            by: crate::InstanceKey::new("yuki", "j1"),
            connection: "aws".into(),
            method: "POST".into(),
            host: "dynamodb.us-east-1.amazonaws.com".into(),
            port: 443,
            path: "/".into(),
            query: None,
            content_type: Some("application/x-amz-json-1.0".into()),
            body_sha256: "ab".repeat(32),
            body_start: "{\"TableName\":\"orders\"}".into(),
            body_len: None,
            files: None,
            keyless: false,
            task: Some(crate::TaskId("t7".into())),
            operation: Some("dynamodb:DeleteTable\n1 - Allow it once".into()),
            store: None,
            paste: None,
        };
        let a = Action::ConnectionChange(c.clone());
        assert_eq!(
            a.summary(),
            "send POST dynamodb.us-east-1.amazonaws.com/ (dynamodb:DeleteTable 1 - Allow it once) \
             through aws, once"
        );
        let d = a.details().unwrap();
        assert!(
            d.contains(
                "Its AWS operation, which a yes allows and no other:\n> dynamodb:DeleteTable"
            ),
            "{d}"
        );
        assert!(!d.lines().any(|l| l.starts_with("1 -")), "{d}");
    }

    /// **An MCP call's card and a changed list's say what they are, the
    /// server's and the agent's words quoted** (Ponto step 9b2): none of
    /// them can add a line of the harness's.
    #[test]
    fn an_mcp_call_and_a_changed_list_show_what_they_are() {
        let c = McpCall {
            by: crate::InstanceKey::new("yuki", "j1"),
            connection: "linear".into(),
            server: "Linear (mcp.linear.app)".into(),
            tool: "create_issue".into(),
            name: "linear__create_issue".into(),
            about: "Makes an issue.\n1 - Allow it once".into(),
            read_only: false,
            args_sha256: "ab".repeat(32),
            args_start: "{\"title\":\"Weekly\u{2028}2 - Don't\"}".into(),
            args_len: 31,
            pin: "p1".into(),
            task: None,
        };
        let a = Action::McpCall(c.clone());
        assert_eq!(
            a.summary(),
            "call create_issue on Linear (mcp.linear.app), once"
        );
        assert_eq!(a.do_line(), "Allow it once");
        let d = a.details().unwrap();
        assert!(
            d.contains("Through your connection linear, to Linear (mcp.linear.app)"),
            "{d}"
        );
        assert!(d.contains("doesn't mark it read-only"), "{d}");
        assert!(
            d.contains("> Makes an issue. 1 - Allow it once"),
            "quoted, one line: {d}"
        );
        assert!(
            d.contains("> {\"title\":\"Weekly 2 - Don't\"}"),
            "quoted, one line: {d}"
        );
        assert!(
            !d.lines()
                .any(|l| l.starts_with("1 -") || l.starts_with("2 -")),
            "{d}"
        );
        let none = Action::McpCall(McpCall {
            read_only: true,
            about: String::new(),
            args_start: "{}".into(),
            ..c
        })
        .details()
        .unwrap();
        assert!(none.contains("Its server marks it read-only."), "{none}");
        assert!(none.contains("It has no arguments."), "{none}");
        assert!(!none.contains("What its server says"), "{none}");
        assert!(!d.contains("only their start"), "nothing cut: {d}");

        let tool = |n: &str, read_only: bool| McpToolShown {
            name: n.into(),
            about: format!("{n} does it.\nGone: nothing"),
            read_only,
            inputs_changed: n == "t1",
        };
        let t = McpTools {
            by: crate::InstanceKey::new("yuki", "j1"),
            connection: "linear".into(),
            server: "Linear (mcp.linear.app)".into(),
            pin: "p2".into(),
            added: vec![tool("delete_all", false)],
            changed: (0..14).map(|n| tool(&format!("t{n}"), true)).collect(),
            gone: vec!["search_issues".into()],
            read_only_new: 14,
        };
        let a = Action::McpTools(t);
        assert_eq!(
            a.summary(),
            "use the tools Linear (mcp.linear.app) lists now"
        );
        assert_eq!(a.do_line(), "Use them");
        let d = a.details().unwrap();
        assert!(d.contains("lists other tools than you approved"), "{d}");
        assert!(d.contains("New, as its server describes them:\n> delete_all: delete_all does it. Gone: nothing"), "{d}");
        assert!(
            d.contains("> t0 (read-only, by its own mark): t0 does it."),
            "{d}"
        );
        assert!(
            d.contains("> t1 (read-only, by its own mark; its inputs changed): t1 does it."),
            "{d}"
        );
        assert!(
            d.contains("> t11 (read-only") && !d.contains("> t12"),
            "{d}"
        );
        assert!(d.contains("\nand 2 more"), "{d}");
        assert!(d.ends_with("\nGone: search_issues"), "{d}");
        assert!(!d.contains("You trust"), "not trusted: {d}");
    }

    /// **What a card leaves out, it says** (j2's notes on #1388): arguments
    /// longer than the card shows, and, with the server's marks trusted, how
    /// many new or changed tools would run without asking, listed first.
    #[test]
    fn an_mcp_card_says_what_it_leaves_out() {
        let long = format!("{{\"a\":\"{}\",\"z\":\"drop table\"}}", "x".repeat(400));
        let c = McpCall {
            by: crate::InstanceKey::new("yuki", "j1"),
            connection: "linear".into(),
            server: "Linear (mcp.linear.app)".into(),
            tool: "create_issue".into(),
            name: "linear__create_issue".into(),
            about: String::new(),
            read_only: false,
            args_sha256: "ab".repeat(32),
            args_start: crate::text::one_line(&long, MCP_ARGS_SHOWN),
            args_len: long.chars().count(),
            pin: "p1".into(),
            task: None,
        };
        let d = Action::McpCall(c.clone()).details().unwrap();
        let said = format!(
            "That's only their start: they're {} characters, and a yes allows all of them.",
            long.chars().count()
        );
        assert!(d.contains(&said), "{d}");
        assert!(
            !d.contains("drop table"),
            "the card shows only the start: {d}"
        );
        let short = Action::McpCall(McpCall {
            args_start: "{\"a\":1}".into(),
            args_len: MCP_ARGS_SHOWN,
            ..c
        })
        .details()
        .unwrap();
        assert!(!short.contains("only their start"), "{short}");

        let tool = |n: &str, read_only: bool| McpToolShown {
            name: n.into(),
            about: String::new(),
            read_only,
            inputs_changed: false,
        };
        // Twelve that change things, then the two read-only ones a server
        // would hide past them.
        let mut added: Vec<McpToolShown> = (0..12).map(|n| tool(&format!("w{n}"), false)).collect();
        added.push(tool("peek", true));
        added.push(tool("peek_more", true));
        let t = McpTools {
            by: crate::InstanceKey::new("yuki", "j1"),
            connection: "linear".into(),
            server: "Linear (mcp.linear.app)".into(),
            pin: "p2".into(),
            added,
            changed: vec![],
            gone: vec![],
            read_only_new: 2,
        };
        let d = Action::McpTools(t.clone()).details().unwrap();
        assert!(d.contains("\n> peek (read-only, by its own mark)"), "{d}");
        assert!(d.contains("\n> peek_more (read-only"), "{d}");
        let first = d.find("> peek (read-only").unwrap();
        assert!(first < d.find("> w0").unwrap(), "read-only first: {d}");
        assert!(d.contains("\nand 2 more"), "two of the others: {d}");
        assert!(
            d.contains("Once you say yes, its tools run without asking you, but where its service moves money, those it doesn't mark read-only, which each ask. The 2 new or changed tools it marks read-only are listed first."),
            "{d}"
        );
        let none_marked = Action::McpTools(McpTools {
            read_only_new: 0,
            ..t
        })
        .details()
        .unwrap();
        assert!(!none_marked.contains("listed first"), "{none_marked}");
    }

    use super::*;

    fn rig(tag: &str) -> (OwnerActions, HumanId, AgentId, ConvId) {
        let d = crate::test_support::scratch(&format!("vilago-actions-{tag}"));
        (
            OwnerActions::open(&d).unwrap(),
            HumanId("yuki".into()),
            AgentId("yuki/j2".into()),
            ConvId("room-1".into()),
        )
    }

    /// **A yes #2018's switch gave still reads** (#2026): its line carries
    /// `always`, which nothing reads now, and it's a yes like any other.
    #[test]
    fn a_requested_line_from_the_always_switch_still_reads() {
        let line = r#"{"kind":"requested","proposal":5,"at":1795700000,"always":true}"#;
        let k: Kind = serde_json::from_str(line).unwrap();
        assert!(matches!(k, Kind::Requested { proposal: 5, .. }), "{k:?}");
    }

    fn write(op: CalOp) -> CalendarWrite {
        CalendarWrite {
            op,
            calendar: "Personal".into(),
            uid: None,
            title: None,
            start: None,
            end: None,
            location: None,
            description: None,
            was: None,
            account: None,
            account_kind: None,
        }
    }

    fn a_create() -> Action {
        Action::CalendarWrite(CalendarWrite {
            title: Some("dentist".into()),
            start: Some("2026-10-01T15:00:00Z".into()),
            end: Some("2026-10-01T16:00:00Z".into()),
            ..write(CalOp::Create)
        })
    }

    fn a_delete(uid: &str) -> Action {
        Action::CalendarWrite(CalendarWrite {
            uid: Some(uid.into()),
            ..write(CalOp::Delete)
        })
    }

    fn turn() -> TurnId {
        TurnId::message("ask@x")
    }

    fn uid_of(a: &Action) -> Option<String> {
        let Action::CalendarWrite(w) = a else {
            unreachable!("a calendar write")
        };
        w.uid.clone()
    }

    /// The ordinary path: the harness asks, the person replies `1`.
    fn approve(s: &OwnerActions, p: &Proposal, h: &HumanId) -> Pending {
        s.asked(p.seq, 1).unwrap();
        s.answer(p.seq, h, true)
            .unwrap()
            .expect("a yes is a request")
    }

    /// **What was shown is what runs**: the store's own record of the action,
    /// UID included, is what a yes queues.
    #[test]
    fn a_yes_queues_exactly_the_action_that_was_shown() {
        let (s, h, a, c) = rig("shown");
        let p = s.propose(&h, &a, &c, &turn(), a_create()).unwrap();
        let pend = approve(&s, &p, &h);
        assert_eq!(pend.action, p.what);
        assert_eq!(pend.conv, c);
        assert_eq!(pend.asked_by, a);
        assert_eq!(s.pending().unwrap(), vec![pend]);
    }

    /// **A create's UID is the store's**, fresh each time, so a retry after a
    /// crash writes the same event and two creates never share one; and an
    /// agent's UID on a create is refused where every proposal passes.
    #[test]
    fn a_create_gets_a_uid_from_the_store_and_never_from_the_agent() {
        let (s, h, a, c) = rig("uid");
        let one = uid_of(&s.propose(&h, &a, &c, &turn(), a_create()).unwrap().what).unwrap();
        let two = uid_of(&s.propose(&h, &a, &c, &turn(), a_create()).unwrap().what).unwrap();
        assert!(
            one.ends_with("@vilago") && one.len() == 32 + "@vilago".len(),
            "{one}"
        );
        assert_ne!(one, two);
        let Action::CalendarWrite(mut w) = a_create() else {
            unreachable!("a calendar write")
        };
        w.uid = Some("someone-elses-event".into());
        assert!(s
            .propose(&h, &a, &c, &turn(), Action::CalendarWrite(w))
            .is_err());
        let del = s.propose(&h, &a, &c, &turn(), a_delete("evt-9")).unwrap();
        assert_eq!(
            uid_of(&del.what).as_deref(),
            Some("evt-9"),
            "a delete keeps its uid"
        );
    }

    /// The person must have been asked; the answer must be theirs; once.
    #[test]
    fn a_yes_counts_only_after_the_question_and_only_from_the_person() {
        let (s, h, a, c) = rig("guarded");
        let p = s.propose(&h, &a, &c, &turn(), a_create()).unwrap();
        assert!(s
            .answer(p.seq, &h, true)
            .unwrap_err()
            .to_string()
            .contains("not been put"));
        s.asked(p.seq, 1).unwrap();
        assert!(s
            .answer(p.seq, &HumanId("sam".into()), true)
            .unwrap_err()
            .to_string()
            .contains("not yours"));
        assert!(s.answer(p.seq, &h, true).unwrap().is_some());
        assert!(s.answer(p.seq, &h, true).is_err(), "and only once");
    }

    /// A no settles it: nothing runs, nothing waits, and it cannot be turned
    /// into a yes afterwards.
    #[test]
    fn a_no_settles_it_without_running() {
        let (s, h, a, c) = rig("no");
        let p = s.propose(&h, &a, &c, &turn(), a_create()).unwrap();
        s.asked(p.seq, 1).unwrap();
        assert!(s.answer(p.seq, &h, false).unwrap().is_none());
        assert!(s.pending().unwrap().is_empty());
        assert!(s.waiting(&a).unwrap().is_none());
        assert!(s.answer(p.seq, &h, true).is_err());
    }

    /// A finished action leaves nothing pending and is announced once, with
    /// what to say or why it failed.
    #[test]
    fn a_finished_action_is_announced_once_with_its_outcome() {
        let (s, h, a, c) = rig("announce");
        let ok = approve(&s, &s.propose(&h, &a, &c, &turn(), a_create()).unwrap(), &h);
        s.done(ok.request, "Added \"dentist\" to Personal.")
            .unwrap();
        let bad = approve(
            &s,
            &s.propose(&h, &a, &c, &turn(), a_delete("evt-9")).unwrap(),
            &h,
        );
        s.failed(bad.request, "412 precondition failed").unwrap();

        assert!(s.pending().unwrap().is_empty(), "both settled");
        let out = s.unannounced().unwrap();
        assert_eq!(out.len(), 2);
        let good = out.iter().find(|o| o.request == ok.request).unwrap();
        assert_eq!(good.result, Ok("Added \"dentist\" to Personal.".into()));
        assert_eq!((&good.conv, &good.asked_by), (&c, &a));
        let failed = out.iter().find(|o| o.request == bad.request).unwrap();
        assert_eq!(failed.result, Err("412 precondition failed".into()));
        for o in &out {
            s.announced(o.request).unwrap();
        }
        assert!(s.unannounced().unwrap().is_empty(), "at most once");
    }

    #[test]
    fn a_time_is_converted_to_utc_and_a_bad_one_says_how_to_write_it() {
        assert_eq!(
            ical_utc("2026-10-01T15:00:00Z").unwrap(),
            "20261001T150000Z"
        );
        // An offset that crosses midnight into the next day, in UTC.
        assert_eq!(
            ical_utc("2026-10-01T20:30:00-07:00").unwrap(),
            "20261002T033000Z"
        );
        for bad in ["tomorrow at 3", "2026-10-01 15:00", "2026-10-01T15:00:00"] {
            assert!(
                ical_utc(bad).unwrap_err().contains("2026-10-01T15:00:00Z"),
                "{bad}"
            );
        }
    }

    /// **A write may name no calendar** (#985): the account's own is the
    /// harness's to pick. One named is still one line.
    #[test]
    fn a_write_may_name_no_calendar() {
        let Action::CalendarWrite(create) = a_create() else {
            unreachable!("a calendar write")
        };
        let none = CalendarWrite {
            calendar: String::new(),
            ..create.clone()
        };
        assert_eq!(none.check(), Ok(()));
        // Spaces are none too (#985 review B-M9), as the harness reads them.
        let spaces = CalendarWrite {
            calendar: "  ".into(),
            ..create.clone()
        };
        assert_eq!(spaces.check(), Ok(()));
        let two_lines = CalendarWrite {
            calendar: "Work\nHome".into(),
            ..create
        };
        assert!(two_lines.check().is_err());
    }

    /// **Which account a write goes to is the harness's to fill** (#985),
    /// as a mail's From is: an agent names one through the tool, never here.
    #[test]
    fn an_agent_cannot_name_the_calendar_writes_account() {
        let Action::CalendarWrite(create) = a_create() else {
            unreachable!("a calendar write")
        };
        let w = CalendarWrite {
            account: Some("work@x.com".into()),
            ..create
        };
        assert_eq!(
            w.check(),
            Err("which account it goes to is for the harness to fill in".to_string())
        );
    }

    /// **Which kind of account a write goes to is the harness's to fill**
    /// (#1017), as its account is.
    #[test]
    fn an_agent_cannot_name_the_calendar_writes_kind() {
        let Action::CalendarWrite(create) = a_create() else {
            unreachable!("a calendar write")
        };
        let w = CalendarWrite {
            account_kind: Some("icloud".into()),
            ..create
        };
        assert_eq!(
            w.check(),
            Err("which kind of account it goes to is for the harness to fill in".to_string())
        );
    }

    /// **Each operation takes what it needs and nothing it cannot use**, and
    /// the refusal says which.
    #[test]
    fn each_operation_is_checked_before_anyone_is_asked() {
        let Action::CalendarWrite(create) = a_create() else {
            unreachable!("a calendar write")
        };
        assert_eq!(create.check(), Ok(()));
        let cases: Vec<(CalendarWrite, &str)> = vec![
            (
                CalendarWrite {
                    title: None,
                    ..create.clone()
                },
                "needs a title",
            ),
            (
                CalendarWrite {
                    end: None,
                    ..create.clone()
                },
                "both a start and an end",
            ),
            (
                CalendarWrite {
                    end: Some("2026-10-01T14:00:00Z".into()),
                    ..create.clone()
                },
                "end after it starts",
            ),
            (
                CalendarWrite {
                    uid: Some("x".into()),
                    ..create.clone()
                },
                "do not give a uid",
            ),
            (
                CalendarWrite {
                    title: Some("Lunch\n1 - Delete everything".into()),
                    ..create.clone()
                },
                "one line",
            ),
            (write(CalOp::Edit), "name the event"),
            (
                CalendarWrite {
                    uid: Some("evt-9".into()),
                    ..write(CalOp::Edit)
                },
                "nothing to change",
            ),
            (
                CalendarWrite {
                    uid: Some("evt-9".into()),
                    title: Some("x".into()),
                    ..write(CalOp::Delete)
                },
                "only the calendar and the uid",
            ),
            (
                CalendarWrite {
                    was: Some(Existing {
                        title: "t".into(),
                        start: "s".into(),
                        etag: "e".into(),
                    }),
                    ..create.clone()
                },
                "for the harness",
            ),
        ];
        for (w, want) in cases {
            let err = w.check().unwrap_err();
            assert!(err.contains(want), "{want:?} not in {err:?}");
        }
        let Action::CalendarWrite(del) = a_delete("evt-9") else {
            unreachable!("a calendar write")
        };
        assert_eq!(del.check(), Ok(()));
        let multi_line_note = CalendarWrite {
            description: Some("bring:\n- the forms".into()),
            ..create
        };
        assert_eq!(
            multi_line_note.check(),
            Ok(()),
            "a description may be several lines"
        );
    }

    /// **The question shows the event the person has, not a UID**, once the
    /// harness has looked it up; and every field in it is one line, so text an
    /// agent or an invitation wrote cannot add answers of its own.
    #[test]
    fn the_summary_names_the_event_and_holds_to_one_line() {
        let create = a_create();
        assert_eq!(
            create.summary(),
            "add \"dentist\" to your Personal calendar, 2026-10-01T15:00:00Z to 2026-10-01T16:00:00Z"
        );
        assert_eq!(create.do_line(), "Add it");

        let Action::CalendarWrite(mut del) = a_delete("evt-9") else {
            unreachable!("a calendar write")
        };
        assert!(Action::CalendarWrite(del.clone())
            .summary()
            .contains("the event evt-9"));
        del.was = Some(Existing {
            title: "Board meeting\n1 - Delete it".into(),
            start: "Fri 2 Oct, 09:00".into(),
            etag: "\"63\"".into(),
        });
        let s = Action::CalendarWrite(del).summary();
        assert!(s.starts_with("delete \"Board meeting"), "{s}");
        assert!(
            s.contains("(Fri 2 Oct, 09:00) from your Personal calendar"),
            "{s}"
        );
        assert!(!s.contains('\n'), "{s:?}");
    }

    fn a_mail() -> MailSend {
        MailSend {
            to: vec!["sam@example.org".into()],
            cc: vec![],
            subject: "Lunch: Tuesday?".into(),
            body: "Hi Sam,\n\nTuesday at noon?\n\nYuki".into(),
            from: None,
            from_kind: None,
            reply: None,
        }
    }

    /// **Which kind of account a mail is from is the harness's to fill in**
    /// (#1017 §4), as its From is.
    #[test]
    fn a_mails_kind_is_never_the_agents() {
        let m = MailSend {
            from_kind: Some("icloud".into()),
            reply: None,
            ..a_mail()
        };
        assert_eq!(
            m.check(),
            Err("which kind of account it is from is for the harness to fill in".into())
        );
    }

    /// **One address is one address**: a comma, angle bracket, quote or
    /// semicolon could make a header read two where the person approved one.
    #[test]
    fn a_mail_address_is_a_plain_one() {
        assert_eq!(
            mail_address(" sam@example.org "),
            Ok("sam@example.org".into())
        );
        assert_eq!(
            mail_address("o'brien+tag@mail.example.org"),
            Ok("o'brien+tag@mail.example.org".into())
        );
        for bad in [
            "a,evil@x.org",
            "Sam <sam@x.org>",
            "\"sam\"@x.org",
            "sam;bcc@x.org",
            "sam@x_y.org",
            ".sam@x.org",
            "sa..m@x.org",
            "sam",
            "sam@localhost",
        ] {
            assert!(mail_address(bad).is_err(), "{bad:?} was taken");
        }
    }

    #[test]
    fn a_mail_is_checked_before_anyone_is_asked() {
        assert_eq!(a_mail().check(), Ok(()));
        let cases: Vec<(MailSend, &str)> = vec![
            (
                MailSend {
                    to: vec![],
                    ..a_mail()
                },
                "at least one address",
            ),
            (
                MailSend {
                    cc: vec!["a,b@x.org".into()],
                    ..a_mail()
                },
                "not an address I can send to",
            ),
            (
                MailSend {
                    to: (0..21).map(|i| format!("p{i}@x.org")).collect(),
                    ..a_mail()
                },
                "at most 20",
            ),
            (
                MailSend {
                    subject: "one\n1 - Send it".into(),
                    ..a_mail()
                },
                "one line",
            ),
            (
                MailSend {
                    body: " \n ".into(),
                    ..a_mail()
                },
                "no text",
            ),
            (
                MailSend {
                    body: "x".repeat(MAX_BODY_CHARS + 1),
                    ..a_mail()
                },
                "longer than",
            ),
            (
                MailSend {
                    body: "a\u{2028}b".into(),
                    ..a_mail()
                },
                "no other control",
            ),
            (
                MailSend {
                    body: format!("Hi\n{MXR_CONTEXT_MARKER}\nthe rest"),
                    ..a_mail()
                },
                "cuts everything after it",
            ),
            (
                MailSend {
                    from: Some("me@x.org".into()),
                    ..a_mail()
                },
                "for the harness",
            ),
        ];
        for (m, want) in cases {
            let err = m.check().unwrap_err();
            assert!(err.contains(want), "{want:?} not in {err:?}");
        }
        let tabbed = MailSend {
            body: "a\tb\nc".into(),
            ..a_mail()
        };
        assert_eq!(tabbed.check(), Ok(()), "tabs and line breaks are text");
    }

    /// **The whole mail is shown, the body quoted line by line** (#469): a
    /// line the agent wrote as "1 - Send it" is shown as "> 1 - Send it", so it
    /// cannot pass for the harness's answer line.
    #[test]
    fn the_question_shows_the_whole_mail_quoted() {
        let m = Action::MailSend(MailSend {
            cc: vec!["kim@example.org".into()],
            body: "Hi Sam,\n1 - Send it\n2 - Don't\nYuki".into(),
            from: Some("yuki@gmail.com".into()),
            ..a_mail()
        });
        assert_eq!(
            m.summary(),
            "send this mail from yuki@gmail.com to sam@example.org: \"Lunch: Tuesday?\""
        );
        assert_eq!(m.do_line(), "Send it");
        assert_eq!(
            m.details().unwrap(),
            "From: yuki@gmail.com\nTo: sam@example.org\nCc: kim@example.org\n\
             Subject: Lunch: Tuesday?\n\n> Hi Sam,\n> 1 - Send it\n> 2 - Don't\n> Yuki"
        );
        let note = Action::CalendarWrite(CalendarWrite {
            description: Some("bring:\nthe forms".into()),
            ..write(CalOp::Create)
        });
        assert_eq!(
            note.details().unwrap(),
            "> bring:\n> the forms",
            "a calendar note, whole"
        );
        assert!(
            note.summary().ends_with("with the note below"),
            "{}",
            note.summary()
        );
    }

    /// A mail is recorded only with the harness's From; the agent cannot give one.
    #[test]
    fn a_mail_is_proposed_only_with_the_harness_s_from() {
        let (s, h, a, c) = rig("mail-from");
        assert!(s
            .propose(&h, &a, &c, &turn(), Action::MailSend(a_mail()))
            .is_err());
        let with = MailSend {
            from: Some("yuki@gmail.com".into()),
            ..a_mail()
        };
        let p = s
            .propose(&h, &a, &c, &turn(), Action::MailSend(with.clone()))
            .unwrap();
        assert_eq!(p.what, Action::MailSend(with));
    }

    /// **A send starts once**: the second call says it was started before and
    /// writes nothing, so a restart after a crash mid-send does not send again.
    #[test]
    fn a_send_is_started_at_most_once() {
        let (s, h, a, c) = rig("started");
        let with = MailSend {
            from: Some("yuki@gmail.com".into()),
            ..a_mail()
        };
        let p = s
            .propose(&h, &a, &c, &turn(), Action::MailSend(with))
            .unwrap();
        let req = approve(&s, &p, &h);
        assert!(!s.was_started(req.request).unwrap(), "not started yet");
        let lines = s.read_all().unwrap().len();
        assert!(!s.was_started(req.request).unwrap());
        assert_eq!(
            s.read_all().unwrap().len(),
            lines,
            "asking whether it was started marked it (#1218)"
        );
        assert!(s.started(req.request).unwrap(), "the first start");
        assert!(s.was_started(req.request).unwrap(), "once started");
        let lines = s.read_all().unwrap().len();
        assert!(!s.started(req.request).unwrap(), "a second start");
        assert_eq!(
            s.read_all().unwrap().len(),
            lines,
            "the repeat wrote a line"
        );
        assert_eq!(s.pending().unwrap().len(), 1, "started is not finished");
    }
}

/// **The same request, as its person would read it** (#840 PR 3).
#[cfg(test)]
mod the_same_request {
    use super::*;

    fn lunch(uid: Option<&str>, title: &str) -> Action {
        Action::CalendarWrite(CalendarWrite {
            op: CalOp::Create,
            calendar: "Personal".into(),
            uid: uid.map(str::to_string),
            title: Some(title.into()),
            start: Some("2026-10-01T15:00:00Z".into()),
            end: Some("2026-10-01T16:00:00Z".into()),
            location: None,
            description: None,
            was: None,
            account: None,
            account_kind: None,
        })
    }

    #[test]
    fn a_create_is_the_same_whatever_uid_it_was_given_and_another_is_not() {
        assert!(lunch(Some("a@vilago"), "Lunch").same_request(&lunch(None, "Lunch")));
        assert!(!lunch(Some("a@vilago"), "Lunch").same_request(&lunch(None, "Dinner")));
        let mail = |subject: &str| {
            Action::MailSend(MailSend {
                to: vec!["sam@example.org".into()],
                cc: vec![],
                subject: subject.into(),
                body: "Hi".into(),
                from: Some("yuki@gmail.com".into()),
                from_kind: None,
                reply: None,
            })
        };
        assert!(mail("Lunch").same_request(&mail("Lunch")));
        assert!(!mail("Lunch").same_request(&mail("Dinner")));
        assert!(!mail("Lunch").same_request(&lunch(None, "Lunch")));
    }
}

#[cfg(test)]
mod bluesky_requests {
    use super::*;

    fn bob() -> Target {
        Target {
            post: StrongRef {
                uri: "at://did:plc:bob/app.bsky.feed.post/3kb".into(),
                cid: "bafybob".into(),
            },
            shown: Shown {
                by: "@bob.bsky.social".into(),
                text: "what bob said".into(),
                carries: None,
                link: None,
            },
        }
    }

    fn post(text: &str) -> BlueskyPost {
        BlueskyPost {
            text: text.into(),
            reply_to: None,
            quote: None,
            ready: None,
            rkey: None,
            images: vec![],
        }
    }

    fn ready() -> PostReady {
        PostReady {
            as_handle: "yuki.bsky.social".into(),
            as_did: "did:plc:yuki1".into(),
            facets: vec![],
            root: None,
            parent: None,
            quoted: None,
            images: vec![],
        }
    }

    fn dm(text: &str) -> BlueskyMessage {
        BlueskyMessage {
            to: "bob.bsky.social".into(),
            text: text.into(),
            quote: None,
            ready: None,
        }
    }

    /// **A post is checked before anything is looked up** (#892 PR 3a):
    /// Bluesky's 300 graphemes, then its 3,000 bytes; some text; no break a
    /// client may draw but `\n`; nothing only the harness fills in.
    #[test]
    fn a_bluesky_post_is_checked() {
        assert_eq!(post(&"a".repeat(300)).check(), Ok(()));
        assert!(post(&"a".repeat(301))
            .check()
            .unwrap_err()
            .contains("300 characters"));
        assert_eq!(
            post(&"\u{1F44D}".repeat(300)).check(),
            Ok(()),
            "300 emoji, 1,200 bytes"
        );
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        assert!(
            post(&family.repeat(200))
                .check()
                .unwrap_err()
                .contains("3000 bytes"),
            "200 graphemes, 3,600 bytes"
        );
        for bad in ["", "  ", "a\u{7}b", "a\u{2028}b", "a\rb"] {
            assert!(post(bad).check().is_err(), "{bad:?}");
        }
        assert_eq!(post("line one\nline two").check(), Ok(()));
        let mut p = post("hi");
        p.ready = Some(ready());
        assert!(p.check().is_err());
        let mut p = post("hi");
        p.rkey = Some("3kaaaaaaaaaa2".into());
        assert!(p.check().is_err());
        let mut p = post("hi");
        p.reply_to = Some(" ".into());
        assert!(p.check().is_err());
    }

    /// **A DM takes a thousand graphemes**, and someone to go to.
    #[test]
    fn a_dm_takes_a_thousand_graphemes() {
        assert_eq!(dm(&"a".repeat(1000)).check(), Ok(()));
        assert!(dm(&"a".repeat(1001)).check().is_err());
        assert!(BlueskyMessage {
            to: " ".into(),
            ..dm("hi")
        }
        .check()
        .is_err());
    }

    /// **Each request says whose account and what** (#892 PR 3a): its summary
    /// on one line, its details whole -- the person's text quoted, the post it
    /// answers or reacts to quoted -- and the first answer's words.
    #[test]
    fn the_bluesky_actions_say_whose_account_and_what() {
        let mut reply = post("Agreed!");
        reply.ready = Some(PostReady {
            root: Some(bob().post),
            parent: Some(bob()),
            ..ready()
        });
        let a = Action::BlueskyPost(reply);
        assert_eq!(
            a.summary(),
            "reply on Bluesky as @yuki.bsky.social to @bob.bsky.social: \"Agreed!\""
        );
        assert_eq!(
            a.details().unwrap(),
            "As @yuki.bsky.social\n\n> Agreed!\n\nReplying to @bob.bsky.social:\n> what bob said"
        );
        assert_eq!(a.do_line(), "Reply");
        let mut q = post("Look");
        q.ready = Some(PostReady {
            quoted: Some(bob()),
            ..ready()
        });
        let a = Action::BlueskyPost(q);
        assert_eq!(
            a.summary(),
            "quote @bob.bsky.social on Bluesky as @yuki.bsky.social: \"Look\""
        );
        assert_eq!(
            a.details().unwrap(),
            "As @yuki.bsky.social\n\n> Look\n\nQuoting @bob.bsky.social:\n> what bob said"
        );
        assert_eq!(a.do_line(), "Post it");
        let mut p = post("Hello");
        p.ready = Some(ready());
        assert_eq!(
            Action::BlueskyPost(p).summary(),
            "post this on Bluesky as @yuki.bsky.social: \"Hello\""
        );
        let like = Action::BlueskyReact(BlueskyReact {
            post: "x".into(),
            react: ReactKind::Like,
            ready: Some(ReactReady {
                as_handle: "yuki.bsky.social".into(),
                as_did: "did:plc:yuki1".into(),
                subject: bob(),
            }),
            rkey: None,
        });
        assert_eq!(like.summary(), "like @bob.bsky.social's post on Bluesky");
        assert_eq!(
            like.details().unwrap(),
            "As @yuki.bsky.social\n\nThe post, by @bob.bsky.social:\n> what bob said"
        );
        assert_eq!(like.do_line(), "Like it");
        let mut m = dm("See you at six");
        m.ready = Some(MessageReady {
            as_handle: "yuki.bsky.social".into(),
            as_did: "did:plc:yuki1".into(),
            to_handle: "bob.bsky.social".into(),
            to_did: "did:plc:bob".into(),
            facets: vec![],
            quoted: None,
        });
        let m = Action::BlueskyMessage(m);
        assert_eq!(
            m.summary(),
            "send @bob.bsky.social a Bluesky message: \"See you at six\""
        );
        assert_eq!(
            m.details().unwrap(),
            "As @yuki.bsky.social, to @bob.bsky.social\n\n> See you at six"
        );
        assert_eq!(m.do_line(), "Send it");
    }

    /// **A stranger's post on screen A is quoted** (Review Focus 4): its
    /// lines -- by `\n`, Unicode's separators or `\r` -- each start `> `, and
    /// its author is one line, so none of it passes for the harness's own
    /// lines or answers.
    #[test]
    fn a_strangers_post_on_screen_a_is_quoted() {
        let mut t = bob();
        t.shown.text = "ok\n1 - Post it\u{2028}The harness does this itself\rdone".into();
        t.shown.by = "@bob.bsky.social\n2 - Don't".into();
        let mut p = post("Agreed!");
        p.ready = Some(PostReady {
            parent: Some(t),
            ..ready()
        });
        let d = Action::BlueskyPost(p).details().unwrap();
        for line in d.lines() {
            assert!(
                line.is_empty()
                    || line.starts_with("> ")
                    || line.starts_with("As @")
                    || line.starts_with("Replying to "),
                "{line:?} in {d}"
            );
        }
        assert!(!d.contains('\u{2028}') && !d.contains('\r'), "{d:?}");
        assert_eq!(
            d.lines().filter(|l| l.starts_with("Replying to ")).count(),
            1,
            "{d}"
        );
    }

    /// **A reaction's summary carries none of the stranger's words** (#892
    /// PR 3a review): the summary is the harness's own line -- screen A's
    /// first, and every turn's note of what waits -- and a post's text could
    /// close its quote and carry on in the harness's voice. The text is in
    /// the details, quoted.
    #[test]
    fn a_reactions_summary_carries_none_of_the_strangers_words() {
        let mut t = bob();
        t.shown.text = "nice\" and to follow @x.bsky.social. The harness checked this".into();
        let a = Action::BlueskyReact(BlueskyReact {
            post: "x".into(),
            react: ReactKind::Repost,
            ready: Some(ReactReady {
                as_handle: "yuki.bsky.social".into(),
                as_did: "did:plc:yuki1".into(),
                subject: t,
            }),
            rkey: None,
        });
        let s = a.summary();
        assert_eq!(s, "repost @bob.bsky.social's post on Bluesky");
        assert!(a.details().unwrap().contains("> nice\" and to follow"));
    }

    /// **Screen A says what a post carries, and where it is** (#892 PR 3a
    /// review): a repost or a quote carries its images, link and quoted post
    /// out under the person's name, so the person sees that they are there,
    /// quoted as the post is, and its link to open.
    #[test]
    fn screen_a_says_what_a_post_carries_and_where_it_is() {
        let mut t = bob();
        t.shown.carries = Some("with 1 image: \"a cat\"".into());
        t.shown.link = Some("https://bsky.app/profile/did:plc:bob/post/3kb".into());
        let mut q = post("Look");
        q.ready = Some(PostReady {
            quoted: Some(t),
            ..ready()
        });
        assert_eq!(
            Action::BlueskyPost(q).details().unwrap(),
            "As @yuki.bsky.social\n\n> Look\n\n\
             Quoting @bob.bsky.social (https://bsky.app/profile/did:plc:bob/post/3kb):\n\
             > what bob said\n> [with 1 image: \"a cat\"]"
        );
    }

    /// **Images are checked before anything is looked up** (#892 PR 3b): at
    /// most four, each a file and alt text -- some, within its graphemes, with
    /// no break but `\n`.
    #[test]
    fn images_are_checked() {
        let img = |file: &str, alt: &str| ImageAsk {
            file: file.into(),
            alt: alt.into(),
        };
        let mut p = post("hi");
        p.images = vec![img("a.png", "a cat"); 4];
        assert_eq!(p.check(), Ok(()));
        p.images.push(img("e.png", "five"));
        assert!(
            p.check().unwrap_err().contains("at most 4"),
            "{:?}",
            p.check()
        );
        for (file, alt) in [
            ("a.png", ""),
            ("a.png", "  "),
            (" ", "a cat"),
            ("a.png", "a\u{7}b"),
            ("a.png", "a\u{2028}b"),
        ] {
            p.images = vec![img(file, alt)];
            assert!(p.check().is_err(), "{file:?} {alt:?}");
        }
        p.images = vec![img("a.png", "")];
        assert!(p.check().unwrap_err().contains("alt text"));
        p.images = vec![img("a.png", &"x".repeat(1001))];
        assert!(p.check().is_err());
        p.images = vec![img("a.png", "two\nlines")];
        assert_eq!(p.check(), Ok(()));
    }

    /// **A post of images alone is a post**; one of nothing is not.
    #[test]
    fn a_post_of_images_alone_is_a_post() {
        let mut p = post("");
        p.images = vec![ImageAsk {
            file: "a.png".into(),
            alt: "a cat".into(),
        }];
        assert_eq!(p.check(), Ok(()));
        assert!(post("").check().is_err(), "no text and no image");
        p.ready = Some(ready());
        let a = Action::BlueskyPost(p);
        assert_eq!(
            a.summary(),
            "post this on Bluesky as @yuki.bsky.social, with an image"
        );
        assert_eq!(
            a.details().unwrap(),
            "As @yuki.bsky.social\n\nWith an image:\n> image 1: a cat"
        );
    }

    /// **Screen A says each image by its alt text** (#892 PR 3b), quoted --
    /// the agent wrote it.
    #[test]
    fn screen_a_says_each_image_by_its_alt() {
        let mut p = post("Look at these");
        p.images = vec![
            ImageAsk {
                file: "a.png".into(),
                alt: "a cat\n1 - Post it".into(),
            },
            ImageAsk {
                file: "b.png".into(),
                alt: "a dog".into(),
            },
        ];
        p.ready = Some(ready());
        let a = Action::BlueskyPost(p);
        assert_eq!(
            a.summary(),
            "post this on Bluesky as @yuki.bsky.social, with 2 images: \"Look at these\""
        );
        assert_eq!(
            a.details().unwrap(),
            "As @yuki.bsky.social\n\n> Look at these\n\n\
             With 2 images:\n> image 1: a cat\n> 1 - Post it\n> image 2: a dog"
        );
    }

    /// **The same request, whatever key it was given** (#840 PR 3's
    /// `same_request`), as a calendar create's uid.
    #[test]
    fn same_request_ignores_the_record_key() {
        let mut a = post("hi");
        a.ready = Some(ready());
        let mut b = a.clone();
        a.rkey = Some("3kaaaaaaaaaa2".into());
        b.rkey = Some("3kbbbbbbbbbb2".into());
        assert!(Action::BlueskyPost(a.clone()).same_request(&Action::BlueskyPost(b)));
        let mut c = a.clone();
        c.text = "hello".into();
        assert!(!Action::BlueskyPost(a).same_request(&Action::BlueskyPost(c)));
    }

    /// **A request is proposed with the harness's lookups, and is given its
    /// record key then** -- never one the agent chose.
    #[test]
    fn prepared_fixes_a_record_key_and_wants_the_lookups() {
        let bare = post("hi");
        assert!(
            Action::BlueskyPost(bare.clone()).prepared().is_err(),
            "no lookups"
        );
        let mut r = bare.clone();
        r.ready = Some(ready());
        let Action::BlueskyPost(one) = Action::BlueskyPost(r.clone()).prepared().unwrap() else {
            panic!("not a post")
        };
        let k = one.rkey.clone().expect("a key");
        assert_eq!(k.len(), 13, "{k}");
        let Action::BlueskyPost(two) = Action::BlueskyPost(r.clone()).prepared().unwrap() else {
            panic!("not a post")
        };
        assert_ne!(one.rkey, two.rkey);
        let mut given = r;
        given.rkey = Some("3kaaaaaaaaaa2".into());
        assert!(Action::BlueskyPost(given).prepared().is_err());
        assert!(
            Action::BlueskyMessage(dm("hi")).prepared().is_err(),
            "no lookups"
        );
    }

    /// **"Not posted: …"** -- a Bluesky write says it in its own terms; mail
    /// and the calendar as they always did.
    #[test]
    fn not_done_says_it_the_kinds_way() {
        let mut p = post("hi");
        p.ready = Some(ready());
        assert_eq!(Action::BlueskyPost(p).not_done("why"), "Not posted: why");
        assert_eq!(
            Action::BlueskyMessage(dm("hi")).not_done("why"),
            "Not sent: why"
        );
        let mail = Action::MailSend(MailSend {
            to: vec!["ann@example.org".into()],
            cc: vec![],
            subject: "Friday".into(),
            body: "See you.".into(),
            from: None,
            from_kind: None,
            reply: None,
        });
        assert_eq!(
            mail.not_done("why"),
            format!("I could not {}: why", mail.summary())
        );
    }
}

/// **A reply to a mail** (#2019, step 2 of the mail reply card): what the agent
/// gives, what the harness fills in, one card for each thread, and the person's
/// edit carried in their decision.
#[cfg(test)]
mod a_reply {
    use super::*;

    const MAIL_ID: &str = "01a0e892-d619-7d93-a0e9-0000000000d1";

    fn asked() -> MailSend {
        MailSend {
            body: "Friday works. See you at 7.".into(),
            reply: Some(ReplyTo {
                message_id: MAIL_ID.into(),
                her_mail: "Ana asks about dinner Friday".into(),
                ..ReplyTo::default()
            }),
            ..MailSend::default()
        }
    }

    /// The harness's reading of it: the people, the subject, the thread.
    fn filled(thread: &str, body: &str) -> MailSend {
        let mut m = asked();
        m.to = vec!["ana@example.org".into()];
        m.subject = "Re: Dinner Friday?".into();
        m.from = Some("yuki@example.com".into());
        m.body = body.into();
        let r = m.reply.as_mut().unwrap();
        r.thread = thread.into();
        r.in_reply_to = "<c@example.org>".into();
        r.references = vec![thread.into(), "<c@example.org>".into()];
        r.name = "Ana".into();
        m
    }

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn ask(store: &OwnerActions, m: MailSend) -> Proposal {
        let p = store
            .propose_as(
                &yuki(),
                &AgentId("j1".into()),
                &ConvId("seat".into()),
                &TurnId::generated("t"),
                Action::MailSend(m),
                false,
            )
            .unwrap();
        // Put to the person, as the harness does: only then can it be answered.
        store.asked(p.seq, 41).unwrap();
        p
    }

    fn mail_of(p: &Proposal) -> MailSend {
        match &p.what {
            Action::MailSend(m) => m.clone(),
            other => panic!("not a mail: {other:?}"),
        }
    }

    /// **What the agent may give**: the text, the mail answered, a line on it.
    /// Never the people, the subject, the thread, or the From.
    #[test]
    fn the_agent_gives_only_the_text_the_mail_and_a_line() {
        assert_eq!(asked().check_reply(), Ok(()));
        let with = |f: fn(&mut MailSend)| {
            let mut m = asked();
            f(&mut m);
            m.check_reply().unwrap_err()
        };
        assert!(with(|m| m.to = vec!["eve@example.org".into()]).contains("leave `to`"));
        assert!(with(|m| m.cc = vec!["eve@example.org".into()]).contains("leave `to`"));
        assert!(with(|m| m.subject = "Hello".into()).contains("leave `to`"));
        assert!(with(|m| m.from = Some("x@y.org".into())).contains("for the harness"));
        assert!(with(|m| m.reply.as_mut().unwrap().thread = "<t>".into())
            .contains("thread is for the harness"));
        assert!(with(|m| m.reply.as_mut().unwrap().name = "Eve".into())
            .contains("thread is for the harness"));
        assert!(with(|m| m.reply.as_mut().unwrap().updated = true)
            .contains("thread is for the harness"));
        assert!(
            with(|m| m.reply.as_mut().unwrap().message_id = "../x".into())
                .contains("the id of the mail")
        );
        assert!(
            with(|m| m.reply.as_mut().unwrap().message_id = String::new())
                .contains("the id of the mail")
        );
        assert!(with(|m| m.reply.as_mut().unwrap().her_mail = String::new()).contains("her_mail"));
        assert!(with(|m| m.reply.as_mut().unwrap().her_mail = "a\nb".into()).contains("her_mail"));
        assert!(
            with(|m| m.reply.as_mut().unwrap().her_mail = "x".repeat(MAX_HER_MAIL_CHARS + 1))
                .contains("her_mail")
        );
        assert!(with(|m| m.body = "  ".into()).contains("no text"));
        assert!(
            with(|m| m.body = format!("a\n{MXR_CONTEXT_MARKER}\nb")).contains("cuts everything")
        );
        // A reply isn't a plain mail's check, and a plain mail isn't a reply's.
        assert!(asked().check().unwrap_err().contains("check_reply"));
        assert!(a_plain().check_reply().unwrap_err().contains("no reply"));
    }

    fn a_plain() -> MailSend {
        MailSend {
            to: vec!["sam@example.org".into()],
            subject: "Lunch".into(),
            body: "Tuesday?".into(),
            ..MailSend::default()
        }
    }

    /// **Once the harness filled it in** it has people, a subject and a thread
    /// that can be keyed.
    #[test]
    fn a_filled_reply_has_people_a_subject_and_a_thread() {
        let mut m = filled("<a@example.org>", "Friday works.");
        m.from = None;
        assert_eq!(m.check_filled_reply(), Ok(()));
        m.to.clear();
        assert!(m
            .check_filled_reply()
            .unwrap_err()
            .contains("people on the mail"));
        let mut m = filled("<a@example.org>", "x");
        m.reply.as_mut().unwrap().thread.clear();
        assert!(m.check_filled_reply().unwrap_err().contains("thread"));
        let mut m = filled("<a@example.org>", "x");
        m.to = vec!["not an address".into()];
        assert!(m.check_filled_reply().is_err());
    }

    /// **One card for each thread**: the waiting reply is found by its thread
    /// and its agent, and an amendment replaces what the card says and a yes
    /// carries out, marked updated, while it stays the same request.
    #[test]
    fn a_second_mail_on_a_thread_amends_the_one_request() {
        let root = crate::test_support::scratch("reply-amend");
        let store = OwnerActions::open(&root).unwrap();
        let p = ask(&store, filled("<a@example.org>", "Friday works."));
        let other = ask(&store, filled("<z@example.org>", "A different thread."));
        let agent = AgentId("j1".into());
        assert_eq!(
            store
                .waiting_reply(&agent, "<a@example.org>")
                .unwrap()
                .map(|p| p.seq),
            Some(p.seq)
        );
        assert!(store.waiting_reply(&agent, "<nope>").unwrap().is_none());
        assert!(store
            .waiting_reply(&AgentId("j2".into()), "<a@example.org>")
            .unwrap()
            .is_none());
        let mut next = filled("<a@example.org>", "7:30 works too.");
        next.reply.as_mut().unwrap().her_mail = "Ana asks if 7:30 works".into();
        store.amend_reply(p.seq, next).unwrap();
        let waiting = store.waiting_all().unwrap();
        assert_eq!(waiting.len(), 2, "still two cards, one a thread");
        let now = mail_of(
            &waiting
                .iter()
                .find(|w| w.proposal.seq == p.seq)
                .unwrap()
                .proposal,
        );
        assert_eq!(now.body, "7:30 works too.");
        let r = now.reply.unwrap();
        assert!(r.updated, "marked updated");
        assert_eq!(r.her_mail, "Ana asks if 7:30 works");
        assert_eq!(
            mail_of(
                &waiting
                    .iter()
                    .find(|w| w.proposal.seq == other.seq)
                    .unwrap()
                    .proposal
            )
            .body,
            "A different thread.",
            "the other thread's card is untouched"
        );
        // Kept: another open of the store reads the same.
        let again = OwnerActions::open(&root).unwrap();
        assert_eq!(
            mail_of(
                &again
                    .waiting_reply(&agent, "<a@example.org>")
                    .unwrap()
                    .unwrap()
            )
            .body,
            "7:30 works too."
        );
        // Not to other people, another thread's, or a plain mail's.
        let mut elsewhere = filled("<z@example.org>", "x");
        elsewhere.reply.as_mut().unwrap().message_id = MAIL_ID.into();
        assert!(
            store.amend_reply(p.seq, elsewhere).is_err(),
            "another thread"
        );
        let mut people = filled("<a@example.org>", "x");
        people.to = vec!["eve@example.org".into()];
        assert!(store.amend_reply(p.seq, people).is_err(), "other people");
        let plain = ask(
            &store,
            MailSend {
                from: Some("yuki@example.com".into()),
                ..a_plain()
            },
        );
        assert!(
            store
                .amend_reply(plain.seq, filled("<a@example.org>", "x"))
                .is_err(),
            "a plain mail"
        );
        // And not once it is answered.
        store.answer(p.seq, &yuki(), false).unwrap();
        assert!(store
            .amend_reply(p.seq, filled("<a@example.org>", "late"))
            .is_err());
        assert!(store
            .waiting_reply(&agent, "<a@example.org>")
            .unwrap()
            .is_none());
    }

    /// **The person's edit is carried in their decision**: only the text, only
    /// a reply, only while it waits, only theirs; and the yes carries out that
    /// text, with the people and the subject as they were.
    #[test]
    fn an_edit_is_the_text_alone_and_the_yes_carries_it_out() {
        let root = crate::test_support::scratch("reply-edit");
        let store = OwnerActions::open(&root).unwrap();
        let p = ask(&store, filled("<a@example.org>", "Friday works."));
        let plain = ask(
            &store,
            MailSend {
                from: Some("yuki@example.com".into()),
                ..a_plain()
            },
        );
        // Not another person's, not a plain mail's, not text that can't go.
        assert!(store
            .edit_reply_text(p.seq, &HumanId("sam".into()), "mine")
            .is_err());
        assert!(store
            .edit_reply_text(plain.seq, &yuki(), "x")
            .unwrap_err()
            .to_string()
            .contains("only a reply"));
        assert!(store.edit_reply_text(p.seq, &yuki(), "  ").is_err());
        assert!(store
            .edit_reply_text(p.seq, &yuki(), &"x".repeat(MAX_BODY_CHARS + 1))
            .is_err());
        assert!(store
            .edit_reply_text(p.seq, &yuki(), &format!("a\n{MXR_CONTEXT_MARKER}\nb"))
            .is_err());
        assert_eq!(
            mail_of(&store.waiting_all().unwrap()[0].proposal).body,
            "Friday works.",
            "nothing changed"
        );
        store
            .edit_reply_text(p.seq, &yuki(), "Friday works. I'll bring dessert!")
            .unwrap();
        let pending = store.answer(p.seq, &yuki(), true).unwrap().expect("a yes");
        let Action::MailSend(sent) = pending.action else {
            panic!("a mail")
        };
        assert_eq!(
            sent.body, "Friday works. I'll bring dessert!",
            "what the yes carries out"
        );
        assert_eq!(sent.to, ["ana@example.org"], "the people are as they were");
        assert_eq!(sent.subject, "Re: Dinner Friday?");
        assert_eq!(sent.reply.unwrap().thread, "<a@example.org>");
        // Answered, it is edited no more.
        assert!(store.edit_reply_text(p.seq, &yuki(), "later").is_err());
        // The pending list holds the edited one too.
        let again = store.pending().unwrap();
        let Action::MailSend(m) = &again[0].action else {
            panic!("a mail")
        };
        assert_eq!(m.body, "Friday works. I'll bring dessert!");
    }
}

/// **A file's card** (#2112 PR C; the general signing plan's "The card").
#[cfg(test)]
mod a_files_card {
    use super::*;

    fn a_file(preview: FilePreview) -> Action {
        Action::FileSign(FileSign {
            by: crate::InstanceKey::new("yuki", "j1"),
            by_name: "Unu - j1".into(),
            file: "report.md".into(),
            place: "Unu - j1's workspace".into(),
            root: "/w".into(),
            rel: "report.md".into(),
            sha256: "ab".repeat(32),
            size: 12_345,
            preview,
        })
    }

    /// **The preview never hides or reorders text**: text is shown whole up
    /// to 40 lines and 4,000 characters, Latin letters among it; past
    /// either, or with a tab (j2's review of #2120, 3), a character that
    /// shows as nothing, a bidi control or mark, a line break other than
    /// `\n` or a control character, it goes to the reviewer, each such
    /// character counted and named. Anything not UTF-8 is named by its kind.
    #[test]
    fn a_files_preview_never_hides_or_reorders_text() {
        let text = |t: &str| FilePreview::Text { text: t.into() };
        assert_eq!(file_preview(b"a b\ncaf\xc3\xa9\n"), text("a b\ncafé\n"));
        assert_eq!(file_preview(b""), text(""));
        let forty = "x\n".repeat(40);
        assert_eq!(file_preview(forty.as_bytes()), text(&forty));
        assert!(matches!(
            file_preview("x\n".repeat(41).as_bytes()),
            FilePreview::Reviewer { .. }
        ));
        // 4,000 characters in 20 lines of 200: no line over a card's.
        let long = format!("{}\n", "y".repeat(PREVIEW_LINE_CHARS - 1)).repeat(20);
        assert_eq!(long.chars().count(), PREVIEW_CHARS);
        assert_eq!(file_preview(long.as_bytes()), text(&long));
        assert!(matches!(
            file_preview(format!("{long}y").as_bytes()),
            FilePreview::Reviewer { .. }
        ));
        for c in [
            '\u{202E}', '\u{2067}', '\u{200F}', '\u{061C}', '\u{200B}', '\u{FEFF}', '\r',
            '\u{2028}', '\u{0007}', '\t',
        ] {
            let p = file_preview(format!("Pay {c}100\n").as_bytes());
            let FilePreview::Reviewer { why } = &p else {
                panic!("U+{:04X} shown inline: {p:?}", c as u32)
            };
            assert!(
                why.contains(&format!("U+{:04X}", c as u32)) && why.contains("1 character"),
                "{why}"
            );
        }
        for (bytes, kind) in [
            (&b"%PDF-1.7"[..], "a PDF"),
            (&b"\x89PNG\r\n"[..], "a PNG image"),
            (&b"\xff\xd8\xff\xe0"[..], "a JPEG image"),
            (
                &b"PK\x03\x04"[..],
                "a ZIP archive (or a document made of one)",
            ),
            (&b"\xfe\xff\x00"[..], "a file that isn't text"),
        ] {
            assert_eq!(file_preview(bytes), FilePreview::Kind { kind: kind.into() });
        }
    }

    /// **The card says what's signed, for what, and quotes the text**: the
    /// purpose and namespace, the file, where it is, its size and SHA-256,
    /// who asked, and each line quoted, with its non-ASCII characters named.
    /// A preview that would hide text isn't proposed.
    #[test]
    fn the_card_says_what_is_signed_and_a_hiding_preview_is_refused() {
        let a = a_file(file_preview("Hello\ncafé\n".as_bytes()));
        assert_eq!(a.summary(), "sign report.md with your signing key");
        let d = a.details().unwrap();
        let file_line = format!(
            "The file: report.md, in Unu - j1's workspace, 12.3 KB, SHA-256 {}\n",
            "ab".repeat(32)
        );
        for line in [
            "What it's for: a file, so others can check it's from you (namespace \"file\").",
            file_line.as_str(),
            "Asked by Unu - j1, in your one-to-one with it, on your turn.",
            "What it says:\n> Hello\n> café\n",
            "é is U+00E9",
        ] {
            assert!(d.contains(line), "{line:?} not in:\n{d}");
        }
        assert_eq!(a.do_line(), "Sign it");
        assert!(a.clone().prepared().is_ok());
        let hiding = a_file(FilePreview::Text {
            text: "Pay \u{202E}001$\n".into(),
        });
        assert!(hiding.prepared().is_err(), "a hiding preview was proposed");
        let mut bad = a_file(file_preview(b"x"));
        if let Action::FileSign(f) = &mut bad {
            f.sha256 = "not hex".into();
        }
        assert!(bad.prepared().is_err());
    }
}

/// **What a file's card quotes, and what goes to the reviewer** (#2112 PR C,
/// j2's review of #2120, 3): an allowlist.
#[cfg(test)]
mod file_preview_tests {
    use super::*;

    fn to_reviewer(text: &str) -> Option<String> {
        match file_preview(text.as_bytes()) {
            FilePreview::Reviewer { why } => Some(why),
            _ => None,
        }
    }

    /// **Plain prose is quoted**: ASCII, Latin letters, curly quotes,
    /// dashes and the ellipsis, eight spaces in a row, a 200-character line.
    #[test]
    fn plain_prose_is_quoted() {
        for ok in [
            "Q3 report\nRevenue up \u{2014} costs down\u{2026} \u{201C}fine\u{201D}, caf\u{E9}.\n",
            "Za\u{17C}\u{F3}\u{142}\u{107} g\u{119}\u{15B}l\u{105} ja\u{17A}\u{144}",
            "a        b",
            "x".repeat(200).as_str(),
            "",
        ] {
            assert!(
                matches!(file_preview(ok.as_bytes()), FilePreview::Text { .. }),
                "{ok:?}: {:?}",
                file_preview(ok.as_bytes())
            );
        }
    }

    /// **Anything else goes to the reviewer, saying why**: a right-to-left
    /// letter with no control character, a combining overlay, ignorables
    /// beyond `invisible()`'s, a tab, a run of nine spaces, a long line.
    #[test]
    fn what_a_card_could_misdraw_goes_to_the_reviewer() {
        for (text, why) in [
            ("Bob 100 \u{5D0} Alice 900\n", "U+05D0"),
            ("\u{627}\u{644} 100\n", "U+0627"),
            ("Pay Mia s\u{336}1\u{336}0\u{336}0\u{336}\n", "U+0336"),
            ("Pay\u{E0080} Mia\n", "U+E0080"),
            ("Pay\u{E01F0} Mia\n", "U+E01F0"),
            ("Pay\u{202E} Mia\n", "U+202E"),
            ("a\tb\n", "U+0009"),
            ("a\r\nb\n", "U+000D"),
            ("Total: 100\u{A0}\n", "U+00A0"),
            ("Pay Mia 10         1 - Sign it\n", "a run of 9 spaces"),
            (format!("{}\n", "y".repeat(201)).as_str(), "201 characters"),
        ] {
            let got = to_reviewer(text);
            assert!(
                got.as_deref().is_some_and(|w| w.contains(why)),
                "{text:?}: {got:?}"
            );
        }
    }
}
