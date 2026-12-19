use crate::dc::Context;
use crate::dc::Message;
use crate::dc::Viewtype;
use crate::state::State;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use vilago_core::Actor;
use vilago_core::EventKind;
use vilago_core::Readiness;

/// How far back a late arrival may correct a message it belongs to.
///
/// A bound rather than the whole timeline: this runs on every `MsgsChanged`,
/// which is often, and a scan of a 2,000-entry room per event would be a cost
/// paid mostly to find nothing. An attachment that arrives later than this is
/// one nobody is still waiting on.
pub(crate) const ARRIVAL_LOOKBACK: usize = 200;

/// One shared result per message, so four accounts run whisper once.
///
/// Every agent's account receives its own copy of a group message, and all four
/// reach [`words_of`] before any dedupe claim has happened -- the claim lives
/// in `on_message`, behind the room lane, which is the thing this moved off.
/// So the de-duplication has to be here, and a `OnceCell` is exactly it: the
/// first copy to arrive transcribes, the rest await the same answer.
pub(crate) type Transcript = std::sync::Arc<tokio::sync::OnceCell<Option<String>>>;
pub(crate) type Transcripts = std::sync::Mutex<std::collections::HashMap<String, Transcript>>;
pub(crate) static SAID: std::sync::OnceLock<Transcripts> = std::sync::OnceLock::new();

/// How many messages' transcripts are remembered.
///
/// A bound rather than a lifetime: the map exists to make copies of ONE message
/// agree, and copies arrive within seconds of each other. Anything still in it
/// after a few hundred messages is not waiting for anybody.
pub(crate) const TRANSCRIPTS_REMEMBERED: usize = 256;

/// The words in a message, if it is a voice note -- **resolved before the room
/// lane is taken.**
///
/// MEASURED 2026-09-18: 6.0s of voice took 1.2s, 21.1s took 1.8s, 31.0s took
/// 3.0s. Transcribing inside the walk held the ROOM lane for that long, and the
/// lane is the whole room rather than one agent -- a two-minute note would have
/// stalled everybody for about twelve seconds.
///
/// **The cost is ordering**, accepted deliberately (owner, 2026-09-18): a
/// message typed while a note is being transcribed reaches the room first.
/// "We want to keep the lane clear, even if a typed message gets in front of a
/// transcription... the most likely place where that matters is multi humans so
/// not blocking is the right call."
pub(crate) async fn words_of(
    home: &Path,
    ctx: &Context,
    st: &State,
    msg_id: crate::dc::MsgId,
) -> Option<String> {
    let msg = Message::load_from_db(ctx, msg_id).await.ok()?;
    let coming = msg.get_viewtype() != Viewtype::Voice
        && matches!(
            coming_file(ctx, &msg).await,
            Some((vilago_core::MediaKind::Audio, ..))
        );
    if msg.get_viewtype() != Viewtype::Voice && !coming {
        return None;
    }
    // **Nothing an unknown person says is heard** (#971 §1): their room is
    // silent, and their audio isn't sent to be transcribed.
    if !from_somebody_known(ctx, st, &msg).await {
        return None;
    }
    // **A voice note over 140,000 bytes comes as its words first** (B21 on
    // #1538): a pre-message, with the recording's length and no file. Its
    // file is waited for here, off the room lane, as the walk waits with the
    // lane held, so a note that lands meanwhile is heard on its first walk.
    // One that doesn't is marked, so the walk waits for its words rather
    // than saying it couldn't be heard.
    let msg = if coming {
        let landed = fetch_if_stubbed(ctx, msg).await;
        if landed.get_viewtype() != Viewtype::Voice {
            not_heard_yet(landed.rfc724_mid(), true);
            return None;
        }
        landed
    } else {
        msg
    };
    // The one key that means the same thing on every account.
    let key = msg.rfc724_mid().to_string();
    not_heard_yet(&key, false);
    if key.is_empty() {
        return transcribe_if_spoken(home, ctx, &msg).await;
    }
    let cell = {
        let m = SAID.get_or_init(Default::default);
        let mut m = m.lock().unwrap_or_else(|e| e.into_inner());
        if m.len() > TRANSCRIPTS_REMEMBERED {
            m.clear();
        }
        m.entry(key).or_default().clone()
    };
    cell.get_or_init(|| transcribe_if_spoken(home, ctx, &msg))
        .await
        .clone()
}

/// **Whether `msg` is from somebody heard here** (#971 §1): a person this
/// install knows, an agent of its own, or a visitor of the chat's group, who
/// is heard as a person is (#971 §2.5). Nothing anybody else says is sent to
/// be transcribed, and nothing they show is decoded (C4 on #1538).
async fn from_somebody_known(ctx: &Context, st: &State, msg: &Message) -> bool {
    let Ok(from) = crate::dc::Contact::get_by_id(ctx, msg.get_from_id()).await else {
        return false;
    };
    let key = from.fingerprint().map(|f| f.hex());
    let group = crate::dc::chat(ctx, msg.get_chat_id())
        .await
        .ok()
        .map(|c| c.grpid)
        .filter(|g| !g.is_empty());
    st.registry.known_in(key.as_deref(), group.as_deref())
}

/// **The voice notes whose files hadn't landed when [`words_of`] waited**
/// (B21 on #1538), by Message-ID: from somebody heard, and not heard yet.
/// `mark` puts one in, and hearing it takes it out.
static NOT_HEARD_YET: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();

fn not_heard_yet(rfc724: &str, mark: bool) {
    if rfc724.is_empty() {
        return;
    }
    let m = NOT_HEARD_YET.get_or_init(Default::default);
    let mut m = m.lock().unwrap_or_else(|e| e.into_inner());
    if !mark {
        m.remove(rfc724);
        return;
    }
    if m.len() > TRANSCRIPTS_REMEMBERED {
        m.clear();
    }
    m.insert(rfc724.to_string());
}

/// **Whether the voice note `rfc724` is still to be heard** (B21 on #1538):
/// its file landed after [`words_of`] gave up waiting for it, so nothing has
/// tried to hear it, and its walk waits for its words as for a late file.
pub(crate) fn still_to_be_heard(rfc724: &str) -> bool {
    NOT_HEARD_YET
        .get()
        .is_some_and(|m| m.lock().unwrap_or_else(|e| e.into_inner()).contains(rfc724))
}

/// What each message was seen to carry, by Message-ID.
///
/// **The same shape as `SAID`, and for the same reason.** The images are
/// resolved where the dc-core handle is -- in the event loop, with the account
/// that received the message -- and they are needed where it is not: inside a
/// routed turn, which has a conversation, a tail and no filesystem. Threading
/// them through five `Turn` construction sites and the whole walk would put an
/// argument nobody reads into every one of them.
///
/// Keyed by Message-ID because that is what a timeline event carries and what
/// means the same thing on every account.
pub(crate) type Pictures =
    std::sync::Mutex<std::collections::HashMap<String, Vec<vilago_core::Seen>>>;
pub(crate) static LOOKED_AT: std::sync::OnceLock<Pictures> = std::sync::OnceLock::new();

/// How many messages' images are remembered.
///
/// Small, because each entry is a fitted PNG in base64 -- up to
/// `HEAVIEST_IMAGE` of it. The cache exists to carry one message from the
/// event loop into the turn it starts, which is seconds; anything still here
/// after thirty-two messages is not being looked at by anybody.
pub(crate) const PICTURES_REMEMBERED: usize = 32;

/// Fit a message's images for a model and remember them by Message-ID.
///
/// **Only somebody heard here is looked at** (C4 on #1538), as only they are
/// heard ([`words_of`]): ten large pictures from a stranger in a room of four
/// asked for forty decodes, each allowed [`ATTACHMENT_ALLOC`].
///
/// **Once per message, not once per copy** (#359): every agent's account
/// receives its own copy of a group message, and each copy reaches here.
/// They await one fitting (C4 on #1538), even when they come together, and
/// a message already remembered is not decoded again.
///
/// **A few at a time** ([`DECODES_AT_ONCE`]), **on the blocking pool**:
/// decoding, resizing and PNG-encoding an image is CPU work of unbounded
/// size, and an async worker thread doing it holds up every other task
/// scheduled on that thread.
pub(crate) async fn look_at(st: &State, msg: Message, ctx: Context) {
    use vilago_core::MediaKind as K;
    if !matches!(media_kind(&msg), Some(K::Image | K::Gif | K::Sticker)) {
        return;
    }
    if !from_somebody_known(&ctx, st, &msg).await {
        return;
    }
    let rfc724 = msg.rfc724_mid().to_string();
    if rfc724.is_empty() {
        return fit(msg, ctx, rfc724).await;
    }
    if LOOKED_AT
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&rfc724)
    {
        return;
    }
    let cell = {
        let m = FITTING.get_or_init(Default::default);
        let mut m = m.lock().unwrap_or_else(|e| e.into_inner());
        if m.len() > TRANSCRIPTS_REMEMBERED {
            m.clear();
        }
        m.entry(rfc724.clone()).or_default().clone()
    };
    cell.get_or_init(|| fit(msg, ctx, rfc724)).await;
}

/// **One fitting per message**, which every copy of it awaits (C4 on #1538).
static FITTING: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<tokio::sync::OnceCell<()>>>>,
> = std::sync::OnceLock::new();

/// **How many pictures are decoded at once** (C4 on #1538), each allowed
/// [`ATTACHMENT_ALLOC`].
pub(crate) const DECODES_AT_ONCE: usize = 2;

/// Fit `msg`'s images, one of [`DECODES_AT_ONCE`], and remember them.
async fn fit(msg: Message, ctx: Context, rfc724: String) {
    static DECODES: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    let Ok(_one_of_a_few) = DECODES
        .get_or_init(|| tokio::sync::Semaphore::new(DECODES_AT_ONCE))
        .acquire()
        .await
    else {
        return;
    };
    #[cfg(test)]
    let counted = rfc724.clone();
    let seen = match tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        let _counted = decoding::Counted::new(&counted);
        images_on(&msg, &ctx)
    })
    .await
    {
        Ok(seen) => seen,
        Err(e) => {
            eprintln!("vilago: fitting the images on {rfc724} failed: {e}");
            return;
        }
    };
    if !seen.is_empty() {
        println!(
            "vilago: {rfc724} came with {} image(s) a model can look at",
            seen.len()
        );
    }
    note_what_it_showed(&rfc724, seen);
}

/// **What the tests count of decoding** (C4 on #1538): how many run at once
/// at most, and how many each message had.
#[cfg(test)]
pub(crate) mod decoding {
    use std::sync::atomic::{AtomicUsize, Ordering};
    pub(crate) static NOW: AtomicUsize = AtomicUsize::new(0);
    pub(crate) static MOST: AtomicUsize = AtomicUsize::new(0);
    pub(crate) static OF: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    /// One decode, counted while it runs.
    pub(crate) struct Counted;

    impl Counted {
        pub(crate) fn new(rfc724: &str) -> Counted {
            OF.lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(rfc724.to_string());
            let now = NOW.fetch_add(1, Ordering::SeqCst) + 1;
            MOST.fetch_max(now, Ordering::SeqCst);
            Counted
        }
    }

    impl Drop for Counted {
        fn drop(&mut self) {
            NOW.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// How many times the message `rfc724` was decoded.
    pub(crate) fn times(rfc724: &str) -> usize {
        OF.lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|r| *r == rfc724)
            .count()
    }
}

/// Remember what a message showed, for the turn it is about to start.
pub(crate) fn note_what_it_showed(rfc724: &str, seen: Vec<vilago_core::Seen>) {
    if seen.is_empty() || rfc724.is_empty() {
        return;
    }
    let m = LOOKED_AT.get_or_init(Default::default);
    let mut m = m.lock().unwrap_or_else(|e| e.into_inner());
    if m.len() > PICTURES_REMEMBERED {
        m.clear();
    }
    m.insert(rfc724.to_string(), seen);
}

/// What the message this turn is about showed, if anything.
///
/// **The newest thing a PERSON said**, which is the same message `turn_text`
/// frames the turn around -- an agent's reply offers the floor to the next
/// agent, and framing the turn on that would hand an agent the picture from a
/// message it is not answering.
pub(crate) fn what_this_turn_can_see(tail: &[vilago_core::Event]) -> Vec<vilago_core::Seen> {
    let Some(rfc724) = tail
        .iter()
        .rev()
        .filter(|e| matches!(e.actor, Actor::Person { .. }))
        .find_map(|e| match &e.kind {
            EventKind::Said { msg: Some(m), .. } => Some(m.rfc724.clone()),
            _ => None,
        })
    else {
        return Vec::new();
    };
    LOOKED_AT
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&rfc724)
        .cloned()
        .unwrap_or_default()
}

/// **The longest edge an image is sent at.**
///
/// A phone screenshot is 1179x2556 and a desktop one can be 3840 wide. Sent
/// whole that is megabytes of base64 in the prompt, and every provider charges
/// for it by the tile. 1568 is Anthropic's own recommended maximum and OpenAI's
/// high-detail tiling tops out around the same place: past it nobody sees more
/// and everybody pays more.
pub(crate) const LONGEST_EDGE: u32 = 1568;

/// **The most an image may weigh after downscaling.**
///
/// A backstop, not the usual path -- an image that is still this big after
/// being fitted to `LONGEST_EDGE` is one a provider will refuse anyway, and
/// refusing it here means the turn still runs with the rest of the message.
pub(crate) const HEAVIEST_IMAGE: usize = 4 << 20;

/// **The largest attachment a picture is read from**, its longest side, and
/// what decoding it may take (deploy's review of #1163): a phone's photo
/// fits, and nothing much bigger is read.
const ATTACHMENT_BYTES: u64 = 32 << 20;
const ATTACHMENT_SIDE: u32 = 12_000;
const ATTACHMENT_ALLOC: u64 = 256 << 20;

/// **The kinds of picture read from someone else** (deploy's review of #1163,
/// B1), told from the bytes, never from a file's name, and only these.
/// dc-core turns on more of `image`'s decoders than vilago lists -- ICO among
/// them, whose embedded PNG is decoded with no limits, so a few MB of it can
/// ask for many GB -- and the format is fixed here before any decoder is
/// built. A PNG's own decoder is built with the limits, so its chunks are
/// bounded too.
const PICTURE_FORMATS: [image::ImageFormat; 4] = [
    image::ImageFormat::Jpeg,
    image::ImageFormat::Png,
    image::ImageFormat::Gif,
    image::ImageFormat::WebP,
];

/// **A picture from someone else, decoded within bounds** (deploy's review of
/// #1163, B1 and I2): its kind from its content and one of
/// [`PICTURE_FORMATS`], at most `side` px a side and `alloc` bytes decoded,
/// and not empty -- a GIF's 0×0 screen gives a picture with no pixels.
pub(crate) fn decode_untrusted(bytes: &[u8], side: u32, alloc: u64) -> Result<image::DynamicImage> {
    let format = image::guess_format(bytes).context("it isn't a picture")?;
    if !PICTURE_FORMATS.contains(&format) {
        anyhow::bail!("a picture of kind {format:?} isn't read");
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(side);
    limits.max_image_height = Some(side);
    limits.max_alloc = Some(alloc);
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    reader.limits(limits);
    let img = reader.decode().context("decoding it")?;
    if img.width() == 0 || img.height() == 0 {
        anyhow::bail!("it has no pixels");
    }
    Ok(img)
}

/// **A file of someone else's, read only when it is at most `max` bytes**
/// (deploy's review of #1163): its size from its metadata first, and no more
/// than that read even if it grew since.
pub(crate) fn read_capped(path: &Path, max: u64) -> Result<Vec<u8>> {
    use std::io::Read as _;
    let reading = || format!("reading {}", path.display());
    let len = std::fs::metadata(path).with_context(reading)?.len();
    if len > max {
        anyhow::bail!(
            "{} is {} KB, over {} KB",
            path.display(),
            len >> 10,
            max >> 10
        );
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .with_context(reading)?
        .take(max + 1)
        .read_to_end(&mut bytes)
        .with_context(reading)?;
    if bytes.len() as u64 > max {
        anyhow::bail!("{} grew past {} KB", path.display(), max >> 10);
    }
    Ok(bytes)
}

/// The images on a message, ready for a model to look at.
///
/// **Only the arriving message's.** An agent that saw a screenshot remembers it
/// afterwards as `[an image: shot.png]` -- the same thing a person's memory of
/// a chat is -- and replaying a megabyte of base64 on every turn for the life
/// of a conversation would cost more than the whole rest of the prompt.
///
/// **Re-encoded as PNG rather than passed through.** The bytes on disk may be
/// anything dc-core accepted, and every provider states a short list it takes.
/// Decoding and re-encoding once is the difference between "this works" and
/// "this works for the formats we happened to test".
///
/// Failure is a log and no image: the turn runs on the words, and an agent that
/// is not shown a picture answers about the message. Refusing the turn because
/// a thumbnail would not decode would be a worse trade.
pub(crate) fn images_on(msg: &Message, ctx: &Context) -> Vec<vilago_core::Seen> {
    use vilago_core::MediaKind as K;
    let Some(kind) = media_kind(msg) else {
        return Vec::new();
    };
    // Stickers and GIFs are content too, and a photo of a whiteboard is the
    // case this exists for. Video and audio are not images and no provider
    // takes them this way.
    if !matches!(kind, K::Image | K::Gif | K::Sticker) {
        return Vec::new();
    }
    let Some(path) = msg.get_file(ctx) else {
        return Vec::new();
    };
    let name = msg.get_filename().unwrap_or_else(|| "an image".into());
    match fit_for_a_model(&path) {
        Ok(base64) => vec![vilago_core::Seen {
            media_type: "image/png".into(),
            base64,
            name,
        }],
        Err(e) => {
            eprintln!("vilago: {name} could not be shown to a model: {e:#}");
            Vec::new()
        }
    }
}

/// Decode, fit, re-encode, base64.
pub(crate) fn fit_for_a_model(path: &Path) -> Result<String> {
    use base64::Engine;
    // **By its content, within bounds** (deploy's review of #1163): its
    // sender names the file, and `image::open` picks a decoder by that name.
    let bytes = read_capped(path, ATTACHMENT_BYTES)?;
    let img = decode_untrusted(&bytes, ATTACHMENT_SIDE, ATTACHMENT_ALLOC)
        .with_context(|| format!("reading {}", path.display()))?;
    let (w, h) = (img.width(), img.height());
    // `thumbnail` keeps the aspect ratio and only ever shrinks, so an image
    // already small enough passes through at its own size.
    let img = if w.max(h) > LONGEST_EDGE {
        img.thumbnail(LONGEST_EDGE, LONGEST_EDGE)
    } else {
        img
    };
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png)
        .context("re-encoding as PNG")?;
    let bytes = png.into_inner();
    if bytes.len() > HEAVIEST_IMAGE {
        anyhow::bail!(
            "it is {} MB even fitted to {LONGEST_EDGE}px, which every provider refuses",
            bytes.len() >> 20
        );
    }
    Ok(base64::engine::general_purpose::STANDARD.encode(&bytes))
}

/// Say which build is running, first thing.
///
/// **There is one binary path and one systemd unit.** Worktrees stop two
/// sessions sharing a checkout; they do nothing about
/// `~/.local/bin/vilago`, which both of them install to and which one service
/// runs. So the process gives no sign of whose build it is, and a log read
/// against the wrong assumption is a diagnosis of the wrong thing.
///
/// MEASURED 2026-09-18: several minutes went into "the dedupe fix did not
/// work", from repeats that were really produced by a build from two minutes
/// BEFORE the fix. The only thing that settled it was comparing the deploy
/// timestamp against the log by hand. One line at boot answers it instead.
///
/// In the LOG rather than only in a file, because the log is what somebody is
/// reading when the question comes up. `deploy/install.sh` writes the file;
/// this reads it back and says so.
///
/// Silent when there is no file: an install that predates this, or a binary
/// run straight out of `target/`, is not a fault and should not print a
/// warning at every boot.
pub(crate) fn say_which_build_this_is(home: &Path) {
    let Ok(s) = std::fs::read_to_string(home.join("installed-from")) else {
        return;
    };
    let s = s.trim();
    if !s.is_empty() {
        println!("vilago: running {s}");
    }
}

/// **The loaded whisper, once per process.**
///
/// 141 MB of weights and a model context: loading it per voice note would cost
/// seconds every time, and loading it at boot would cost every install that
/// never receives one. So: on first use, and kept.
pub(crate) static EARS: std::sync::OnceLock<Option<vilago_voice::Ears>> =
    std::sync::OnceLock::new();

/// The words in a voice message, or `None` if it is not one.
///
/// **The transcript becomes the message**, which is n-way's ruling and the
/// right one: an agent told "there is a voice message here" can do nothing
/// with that, and an agent handed the audio has nothing to play it with.
///
/// **Off the reactor**, because both the decode and the model are blocking CPU
/// work, and the first call may also fetch 148 MB.
///
/// **Failure is a `None` and a log, never a dead turn.** A note in a format we
/// cannot read, or a model that will not fetch, leaves the message exactly as
/// it was -- `[a voice message — not transcribed yet]`, which is honest. The
/// failure this is designed against is the opposite one: n-way's transcriber
/// was wired in, unit-tested, and never fired, and the agent told its owner
/// "there isn't one available to me" while the harness held a working one.
pub(crate) async fn transcribe_if_spoken(
    home: &Path,
    ctx: &Context,
    msg: &Message,
) -> Option<String> {
    if msg.get_viewtype() != Viewtype::Voice {
        return None;
    }
    let path = msg.get_file(ctx)?;
    let home = home.to_path_buf();
    let began = std::time::Instant::now();
    let out = tokio::task::spawn_blocking(move || {
        let heard = vilago_voice::decode(&path)?;
        let words = ears(&home)?.hear(&heard)?;
        Ok::<_, anyhow::Error>((words, heard.seconds))
    })
    .await;
    match out {
        Ok(Ok((words, secs))) if !words.trim().is_empty() => {
            println!(
                "vilago: heard {secs:.1}s of voice in {:.1}s: {:?}",
                began.elapsed().as_secs_f32(),
                words.chars().take(60).collect::<String>()
            );
            Some(words)
        }
        // **Empty is a real answer and not a failure.** Two seconds of room
        // noise transcribes to nothing, and putting an empty string in front
        // of an agent as though somebody had spoken is worse than saying there
        // was a voice message it could not make out.
        Ok(Ok((_, secs))) => {
            println!("vilago: {secs:.1}s of voice with no words in it");
            None
        }
        Ok(Err(e)) => {
            eprintln!("vilago: could not transcribe a voice message: {e:#}");
            None
        }
        Err(e) => {
            eprintln!("vilago: the transcriber panicked: {e}");
            None
        }
    }
}

/// **The loaded whisper**, loaded on first use and kept: the FIRST voice
/// note in an install pays for the download, and says so on the way past.
/// Blocking: call it off the reactor.
fn ears(home: &Path) -> Result<&'static vilago_voice::Ears> {
    EARS.get_or_init(|| match vilago_voice::Ears::ready(home) {
        Ok(e) => Some(e),
        Err(e) => {
            eprintln!("vilago: no transcription available: {e:#}");
            None
        }
    })
    .as_ref()
    .context("the transcriber could not be loaded")
}

/// **The words in a Pebble ring's recording** (#1023), decoded from bytes
/// and never written: the audio lives only as long as this takes. Off the
/// reactor, as a voice message's is. Logs how long it took, **never the
/// words**.
pub(crate) async fn hear_bytes(home: &Path, bytes: Vec<u8>) -> Result<String> {
    let home = home.to_path_buf();
    let began = std::time::Instant::now();
    let (words, secs) = tokio::task::spawn_blocking(move || {
        let heard = vilago_voice::decode_bytes(bytes, Some("m4a"))?;
        let words = ears(&home)?.hear(&heard)?;
        Ok::<_, anyhow::Error>((words, heard.seconds))
    })
    .await
    .context("the transcriber panicked")??;
    println!(
        "vilago: heard {secs:.1}s of a ring note in {:.1}s",
        began.elapsed().as_secs_f32()
    );
    Ok(words)
}

/// What a message's download state asks of the harness.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Fetch {
    /// It is here, or it never will be. Either way nothing to ask for.
    Nothing,
    /// Ask for the rest.
    Kick,
    /// Somebody already did. dc-core REFUSES a second `download_full` while one
    /// is in progress -- "Download already in progress" -- so asking again
    /// would turn a message that was arriving into a logged error.
    JustWait,
}

/// **Which states are worth asking about**, as a rule that can be read.
///
/// `Failure` is the one that earns this function. A download that failed once
/// is the ordinary way a large attachment goes missing, and asking again is the
/// whole remedy -- dc-core's own `download_full` accepts `Failure` for exactly
/// that reason. Treating it as terminal, which is what "it failed, so it
/// failed" would do, gives up on the case the retry exists for.
///
/// `Undecipherable` IS terminal: the bytes may be here and cannot be read, and
/// asking again fetches the same undecipherable bytes.
pub(crate) fn what_to_do_about(state: crate::dc::DownloadState) -> Fetch {
    use crate::dc::DownloadState as D;
    match state {
        D::Done | D::Undecipherable => Fetch::Nothing,
        D::Available | D::Failure => Fetch::Kick,
        D::InProgress => Fetch::JustWait,
    }
}

/// **How long the room waits for a stubbed attachment.**
///
/// The room lane is held while this runs, so it is a visible pause in a chat.
/// Eight seconds is long enough for an ordinary attachment on a working link
/// and short enough that nobody wonders whether the harness has died.
///
/// It should be RARE. `DownloadLimit` defaults to 0 -- no limit -- and we never
/// set it, so dc-core downloads everything automatically and a message only
/// lands here when the post-message of a split has not arrived yet or a fetch
/// has already failed. The 140 KiB figure in `Readiness`'s own doc is inherited
/// from n-way's configuration and does not describe ours.
pub(crate) const WAIT_FOR_AN_ATTACHMENT: std::time::Duration = std::time::Duration::from_secs(8);

/// Ask dc-core for the rest of a message, and wait briefly for it.
///
/// **`download_full` only KICKS the fetch.** It returns in about no time and
/// does not wait, which is what the note on `media_readiness` has said since
/// the readiness rule was written -- and nothing has ever called it. So a
/// stubbed attachment was detected, recorded as `AwaitingDownload`, reported
/// honestly to the agent, and then never fetched. That state was terminal.
///
/// **A `Failure` is retried here too**, which is the case worth having: a
/// download that failed once is the ordinary way a large attachment goes
/// missing, and asking again is the whole remedy. dc-core refuses a second
/// `download_full` while one is `InProgress`, so the kick is only sent for the
/// two states that accept it.
///
/// Returns the message as it now stands -- reloaded, because the state lives in
/// the database and the handle in hand is a copy from before the fetch.
///
/// **What is NOT here**: an attachment that lands after the wait. It stays
/// recorded as still-coming, and nothing re-renders the event when the bytes
/// finally arrive. That needs the readiness of a stored part to be refreshable
/// rather than frozen at receipt, which is a bigger change than this one.
pub(crate) async fn fetch_if_stubbed(ctx: &Context, msg: Message) -> Message {
    use crate::dc::DownloadState as D;
    let id = msg.get_id();
    match what_to_do_about(msg.download_state()) {
        Fetch::Nothing => return msg,
        Fetch::Kick => {
            if let Err(e) = id.download_full(ctx).await {
                // Not fatal: the message is still a message, and the agent is
                // told the attachment has not arrived. Said out loud because a
                // fetch nobody asked about is a file that silently never comes.
                eprintln!("vilago: could not ask for the rest of {id}: {e:#}");
                return msg;
            }
        }
        Fetch::JustWait => {}
    }
    let until = std::time::Instant::now() + WAIT_FOR_AN_ATTACHMENT;
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        let Ok(fresh) = Message::load_from_db(ctx, id).await else {
            return msg;
        };
        match fresh.download_state() {
            D::Done => {
                println!("vilago: fetched the rest of {id}");
                return fresh;
            }
            D::Failure | D::Undecipherable => {
                eprintln!("vilago: the rest of {id} could not be fetched");
                return fresh;
            }
            D::Available | D::InProgress if std::time::Instant::now() < until => {}
            _ => {
                // Still coming. The agent is told so rather than told nothing,
                // which is the half of this that already worked.
                println!("vilago: the rest of {id} has not arrived yet");
                return fresh;
            }
        }
    }
}

/// dc-core's download state, mapped onto the readiness rule. The rule itself
/// lives in `vilago_core` so it is testable without dc-core; this is only the
/// translation, and a new dc-core state has exactly one place to be added.
pub(crate) fn media_readiness(msg: &Message, kind: vilago_core::MediaKind) -> Readiness {
    use crate::dc::DownloadState as D;
    use vilago_core::Arrival;
    let arrival = match msg.download_state() {
        D::Done => Arrival::Here,
        // `DownloadFullMessage` only KICKS the fetch; something must poll until
        // it is Done, bounded.
        D::Available | D::InProgress => Arrival::Pending,
        D::Failure => Arrival::Failed,
        D::Undecipherable => Arrival::Undecipherable,
    };
    Readiness::for_media(arrival, kind)
}

/// dc-core's viewtype, carried through rather than reinterpreted. `None` for a
/// plain text message and for the types that are not media.
pub(crate) fn media_kind(msg: &Message) -> Option<vilago_core::MediaKind> {
    use crate::dc::Viewtype as V;
    use vilago_core::MediaKind as K;
    Some(match msg.get_viewtype() {
        V::Image => K::Image,
        V::Gif => K::Gif,
        V::Sticker => K::Sticker,
        V::Audio => K::Audio,
        V::Voice => K::Voice,
        V::Video => K::Video,
        V::File => K::File,
        V::Vcard => K::Vcard,
        V::Text | V::Unknown => return None,
        // A viewtype we do not model is still something a person sent.
        _ => K::Other,
    })
}

/// **A file still on its way** (#832). dc-core stores a pre-message -- the
/// words it sends ahead of a file over 140,000 bytes -- as `Viewtype::Text`,
/// and keeps the file's own kind where nothing outside dc-core can read it
/// (`PostMessageViewtype`; its getter is test-only). The name and the size it
/// does hand out, so a file part can be recorded for the file before it
/// lands. The kind is read from the hints that are public: a picture has a
/// size, a video a size and a length, a recording a length. `None` for
/// anything that is not a pre-message.
pub(crate) async fn coming_file(
    ctx: &Context,
    msg: &Message,
) -> Option<(vilago_core::MediaKind, String, Option<u64>)> {
    use crate::dc::DownloadState as D;
    use vilago_core::MediaKind as K;
    if msg.download_state() == D::Done || msg.get_viewtype() != crate::dc::Viewtype::Text {
        return None;
    }
    let name = msg.get_filename()?;
    let bytes = msg.get_filebytes(ctx).await.ok().flatten();
    let kind = match (msg.get_width() > 0, msg.get_duration() > 0) {
        (true, true) => K::Video,
        (true, false) => K::Image,
        (false, true) => K::Audio,
        (false, false) => K::File,
    };
    Some((kind, name, bytes))
}

/// Multi-call binaries that dispatch on `argv[0]` and re-resolve the tool at
/// spawn time. Each reads a config file outside the sandbox to decide what to
/// run, so each fails the same way.
pub(crate) const VERSION_MANAGERS: &[&str] =
    &["mise", "rtx", "asdf", "volta", "pyenv", "rbenv", "nodenv"];

/// **Asking for the rest of a message that arrived as a stub.**
#[cfg(test)]
mod fetching_an_attachment {
    use super::*;
    use deltachat::download::DownloadState as D;

    /// **A failed download is retried, and that is the point of the change.**
    /// A download that failed once is the ordinary way a large attachment goes
    /// missing; asking again is the whole remedy, and dc-core's own
    /// `download_full` accepts `Failure` for exactly that reason. Treating it
    /// as terminal gives up on the case the retry exists for.
    #[test]
    fn a_failed_download_is_asked_for_again() {
        assert_eq!(what_to_do_about(D::Failure), Fetch::Kick);
    }

    /// The ordinary stub: dc-core has the metadata and not the bytes.
    #[test]
    fn a_stub_is_asked_for() {
        assert_eq!(what_to_do_about(D::Available), Fetch::Kick);
    }

    /// **Never a second kick while one is in flight.** dc-core refuses it --
    /// "Download already in progress" -- so asking again would turn a message
    /// that was arriving into a logged error.
    #[test]
    fn a_download_already_running_is_waited_for_and_not_kicked_again() {
        assert_eq!(what_to_do_about(D::InProgress), Fetch::JustWait);
    }

    /// **Two terminal states, for opposite reasons.** `Done` has the bytes;
    /// `Undecipherable` has bytes that cannot be read, and asking again fetches
    /// the same unreadable ones.
    #[test]
    fn nothing_is_asked_of_a_message_that_is_here_or_unreadable() {
        assert_eq!(what_to_do_about(D::Done), Fetch::Nothing);
        assert_eq!(what_to_do_about(D::Undecipherable), Fetch::Nothing);
    }

    /// The wait is a visible pause in a chat, because the room lane is held
    /// while it runs. It must stay short enough that nobody wonders whether the
    /// harness has died, and it is only reached in the rare case: `DownloadLimit`
    /// defaults to 0 and we never set it, so dc-core downloads everything.
    #[test]
    fn the_wait_is_short_enough_to_be_a_pause_and_not_a_hang() {
        assert!(WAIT_FOR_AN_ATTACHMENT <= std::time::Duration::from_secs(10));
    }
}

/// **Which build is running.**
#[cfg(test)]
mod saying_whose_build_this_is {
    use super::*;
    use std::path::PathBuf;

    fn home() -> PathBuf {
        vilago_core::test_support::scratch("vilagobuild")
    }

    /// **Silence when there is nothing to say.** An install that predates this,
    /// or a binary run straight out of `target/`, is not a fault -- and a
    /// warning at every boot about a file nobody asked for would be noise in
    /// the one place a person looks when something is wrong.
    #[test]
    fn a_home_with_no_marker_says_nothing_and_does_not_fail() {
        say_which_build_this_is(&home());
    }

    /// A blank or whitespace-only marker is the same as none. A failed
    /// `git rev-parse` writing an empty line must not produce `running `.
    #[test]
    fn an_empty_marker_is_the_same_as_none() {
        let h = home();
        std::fs::write(h.join("installed-from"), "   \n").unwrap();
        say_which_build_this_is(&h);
    }

    /// The shape `install.sh` writes: the commit, then the worktree it was
    /// built in. Both halves matter -- the commit says WHAT is running and the
    /// path says WHOSE, and with two sessions deploying to one binary the
    /// second question is the one that gets asked.
    #[test]
    fn the_marker_carries_the_commit_and_the_worktree() {
        let h = home();
        std::fs::write(
            h.join("installed-from"),
            "a51af8a /home/you/src/vilago-wt-callpeer\n",
        )
        .unwrap();
        let read = std::fs::read_to_string(h.join("installed-from")).unwrap();
        let read = read.trim();
        assert!(read.starts_with("a51af8a"), "the commit first: {read}");
        assert!(
            read.contains("vilago-wt-callpeer"),
            "and the worktree: {read}"
        );
        say_which_build_this_is(&h);
    }
}

/// **A message's media is resolved off the event loop, once per message**
/// (#359).
#[cfg(test)]
mod media_off_the_event_loop {
    use super::*;
    use crate::hermetic::Install;

    /// Yuki's pictures of `side` px to j1, as j1's account has them: from
    /// somebody heard, so they are looked at.
    async fn yukis_pictures(
        tag: &str,
        how_many: usize,
        side: u32,
    ) -> (Install, Context, Vec<Message>) {
        let i = Install::new(tag, &[("yuki", &["j1"])]).await;
        let chat = i.one_to_one("yuki", "j1").await;
        for n in 0..how_many {
            i.sends_file(
                "yuki",
                chat,
                Viewtype::Image,
                &format!("dot{n}.png"),
                &super::reading_a_picture::png(side, side),
            )
            .await;
        }
        let (inst, j1) = i.agent("j1");
        let mut pictures = Vec::new();
        for a in i.deliver().await {
            if a.account != Some(inst.account) {
                continue;
            }
            let m = Message::load_from_db(&j1, a.msg_id).await.expect("loaded");
            if m.get_viewtype() == Viewtype::Image {
                assert!(!m.rfc724_mid().is_empty(), "it has a Message-ID to key on");
                pictures.push(m);
            }
        }
        assert_eq!(pictures.len(), how_many, "they reached j1");
        (i, j1, pictures)
    }

    fn remembered(rfc724: &str) -> Option<Vec<vilago_core::Seen>> {
        LOOKED_AT
            .get_or_init(Default::default)
            .lock()
            .unwrap()
            .get(rfc724)
            .cloned()
    }

    /// The control: a message nobody has looked at is fitted and remembered,
    /// so the test below is not passing because nothing is ever decoded.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_image_is_fitted_and_remembered_by_message_id() {
        let (i, ctx, mut m) = yukis_pictures("look-fitted", 1, 4).await;
        let m = m.remove(0);
        let rfc = m.rfc724_mid().to_string();
        look_at(&i.st, m, ctx).await;
        let seen = remembered(&rfc).expect("remembered");
        assert_eq!(seen.len(), 1, "one image");
        assert_eq!(seen[0].media_type, "image/png");
    }

    /// **A message already remembered is not decoded again**: every agent's
    /// account receives its own copy, and each copy reaches `look_at`.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_already_remembered_is_not_decoded_again() {
        let (i, ctx, mut m) = yukis_pictures("look-remembered", 1, 4).await;
        let m = m.remove(0);
        let rfc = m.rfc724_mid().to_string();
        let marker = vilago_core::Seen {
            media_type: "image/png".into(),
            base64: "bWFya2Vy".into(),
            name: "the first copy's".into(),
        };
        note_what_it_showed(&rfc, vec![marker.clone()]);
        look_at(&i.st, m, ctx).await;
        assert_eq!(
            remembered(&rfc),
            Some(vec![marker]),
            "the second copy decoded it again and replaced the first"
        );
    }

    /// **Two copies of one message, together, are fitted once** (C4 on
    /// #1538): every agent's account receives its own copy of a group
    /// message, and both reach `look_at` before either has remembered it.
    #[tokio::test(flavor = "multi_thread")]
    async fn copies_of_one_picture_arriving_together_are_decoded_once() {
        let i = Install::new("look-copies", &[("yuki", &["j1", "j2"])]).await;
        let group = i.group("yuki", "pictures", &["j1", "j2"]).await;
        i.sends_file(
            "yuki",
            group,
            Viewtype::Image,
            "dot.png",
            &super::reading_a_picture::png(4, 4),
        )
        .await;
        let mut copies = Vec::new();
        for a in i.deliver().await {
            let Some(account) = a.account else { continue };
            let ctx = i.accounts[&account].clone();
            let m = Message::load_from_db(&ctx, a.msg_id).await.expect("loaded");
            if m.get_viewtype() == Viewtype::Image {
                copies.push((ctx, m));
            }
        }
        assert_eq!(copies.len(), 2, "on j1's account and j2's");
        let rfc = copies[0].1.rfc724_mid().to_string();
        let (second_ctx, second) = copies.pop().unwrap();
        let (first_ctx, first) = copies.pop().unwrap();
        tokio::join!(
            look_at(&i.st, first, first_ctx),
            look_at(&i.st, second, second_ctx)
        );
        assert_eq!(decoding::times(&rfc), 1, "decoded once per copy");
        assert!(remembered(&rfc).is_some());
    }

    /// **Pictures are decoded a few at a time** (C4 on #1538): each may
    /// take [`ATTACHMENT_ALLOC`], so six at once are not six decodes at once.
    #[tokio::test(flavor = "multi_thread")]
    async fn pictures_are_decoded_a_few_at_a_time() {
        let (i, ctx, pictures) = yukis_pictures("look-few", 6, 1200).await;
        let st = std::sync::Arc::new(i.st.clone());
        let mut looking = Vec::new();
        for m in pictures {
            let (st, ctx) = (st.clone(), ctx.clone());
            looking.push(tokio::spawn(async move { look_at(&st, m, ctx).await }));
        }
        for l in looking {
            l.await.unwrap();
        }
        let most = decoding::MOST.load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            (1..=DECODES_AT_ONCE).contains(&most),
            "{most} decoded at once"
        );
    }

    /// **The event loop does not wait for them.** A source check, because
    /// nothing in the suite drives `run_inner`'s loop: between the loop taking
    /// an `IncomingMsg` and the walk taking the room lane, the transcription
    /// and the image fitting come after the task is spawned, not before. The
    /// needles are put together here so this test's own text cannot match.
    #[test]
    fn transcription_and_images_happen_inside_the_spawned_task() {
        let src = crate::source();
        let from = src
            .find(
                &[
                    "let EventType::IncomingMsg",
                    " { chat_id, msg_id } = ev.typ else {",
                ]
                .concat(),
            )
            .expect("the IncomingMsg arm");
        let to = from
            + src[from..]
                .find(&["let _lane = lane", ".lock(lane_key2"].concat())
                .expect("the lane");
        let arm = &src[from..to];
        let spawn = arm
            .find(&["tokio::spawn(", "async move {"].concat())
            .expect("the task");
        let words = arm
            .find(&["words_of(", "&home2"].concat())
            .expect("the words");
        let images = arm
            .find(&["look_at(", "&st2, m, "].concat())
            .expect("the images");
        assert!(
            spawn < words && spawn < images,
            "a voice note or an image is resolved in the event loop again"
        );
    }
}

/// **An unknown sender's voice isn't heard** (#971 §1).
#[cfg(test)]
mod who_is_heard {
    use crate::dc::Viewtype;
    use crate::hermetic::Install;

    /// Whether `words_of` took the note with this Message-ID to be
    /// transcribed: it keeps every note it tries in `SAID`, heard or not.
    fn tried(rfc724: &str) -> bool {
        super::SAID.get().is_some_and(|m| {
            m.lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(rfc724)
        })
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_voice_note_from_somebody_unknown_is_never_sent_to_be_heard() {
        let mut i = Install::new("heard-who", &[("yuki", &["j1"])]).await;
        i.add_stranger("ann").await;
        let (inst, j1) = i.agent("j1");
        for (who, members) in [("ann", &["yuki", "j1"][..]), ("yuki", &["j1"][..])] {
            let group = i.group(who, &format!("{who}'s"), members).await;
            i.sends_file(who, group, Viewtype::Voice, "voice.ogg", b"OggS-voice")
                .await;
            let arrived = i.deliver().await;
            let a = arrived
                .iter()
                .find(|a| a.account == Some(inst.account))
                .expect("it reached j1");
            let rfc724 = crate::dc::Message::load_from_db(&j1, a.msg_id)
                .await
                .unwrap()
                .rfc724_mid()
                .to_string();
            // Not audio either way, so nothing is heard; what differs is
            // whether it was tried.
            assert_eq!(super::words_of(&i.home, &j1, &i.st, a.msg_id).await, None);
            assert_eq!(tried(&rfc724), who == "yuki", "{who}'s note");
        }
    }

    /// **Nor is a picture of theirs decoded** (C4 on #1538): ten large
    /// pictures from a stranger in a room of four asked for forty decodes.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_image_from_somebody_unknown_is_never_decoded() {
        let mut i = Install::new("looked-who", &[("yuki", &["j1"])]).await;
        i.add_stranger("ann").await;
        let (inst, j1) = i.agent("j1");
        for (who, members) in [("ann", &["yuki", "j1"][..]), ("yuki", &["j1"][..])] {
            let group = i.group(who, &format!("{who}'s pictures"), members).await;
            i.sends_file(
                who,
                group,
                Viewtype::Image,
                "dot.png",
                &super::reading_a_picture::png(4, 4),
            )
            .await;
            let mut picture = None;
            for a in i.deliver().await {
                if a.account != Some(inst.account) {
                    continue;
                }
                let m = crate::dc::Message::load_from_db(&j1, a.msg_id)
                    .await
                    .unwrap();
                if m.get_viewtype() == Viewtype::Image {
                    picture = Some(m);
                }
            }
            let m = picture.expect("it reached j1");
            let rfc724 = m.rfc724_mid().to_string();
            super::look_at(&i.st, m, j1.clone()).await;
            let shown = super::LOOKED_AT
                .get()
                .is_some_and(|l| l.lock().unwrap().contains_key(&rfc724));
            assert_eq!(
                super::decoding::times(&rfc724),
                usize::from(who == "yuki"),
                "{who}'s"
            );
            assert_eq!(shown, who == "yuki", "{who}'s");
        }
    }
}

/// **A picture from someone else is read by its content, within bounds**
/// (deploy's review of #1163, B1 and I2).
#[cfg(test)]
pub(crate) mod reading_a_picture {
    use super::*;

    pub(crate) fn png(w: u32, h: u32) -> Vec<u8> {
        let mut b = Vec::new();
        image::RgbImage::from_pixel(w, h, image::Rgb([200, 30, 30]))
            .write_to(&mut std::io::Cursor::new(&mut b), image::ImageFormat::Png)
            .unwrap();
        b
    }

    /// A valid ICO, its one image a 16 px RGBA PNG, as a Windows icon holds:
    /// the ICO decoder reads it.
    pub(crate) fn ico() -> Vec<u8> {
        let mut inner = Vec::new();
        image::RgbaImage::from_pixel(16, 16, image::Rgba([200, 30, 30, 255]))
            .write_to(
                &mut std::io::Cursor::new(&mut inner),
                image::ImageFormat::Png,
            )
            .unwrap();
        let mut b = vec![0, 0, 1, 0, 1, 0, 16, 16, 0, 0, 1, 0, 32, 0];
        b.extend_from_slice(&(inner.len() as u32).to_le_bytes());
        b.extend_from_slice(&22u32.to_le_bytes());
        b.extend_from_slice(&inner);
        b
    }

    /// A GIF whose screen is 0×0, with one 1×1 frame.
    const EMPTY_GIF: &[u8] = &[
        b'G', b'I', b'F', b'8', b'9', b'a', 0, 0, 0, 0, 0x80, 0, 0, 0, 0, 0, 255, 255, 255, 0x2C,
        0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 0x01, 0, 0x3B,
    ];

    fn scratch(tag: &str) -> std::path::PathBuf {
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-untrusted-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// **By its content, never its name** (B1): a PNG named `.ico` is read,
    /// and an ICO is refused whatever it is named -- its embedded PNG would be
    /// decoded with no limits at all.
    #[test]
    fn a_picture_is_read_by_its_content_never_its_name() {
        let d = scratch("named");
        let (p, i) = (png(16, 16), ico());
        std::fs::write(d.join("a.ico"), &p).unwrap();
        std::fs::write(d.join("b.png"), &i).unwrap();
        std::fs::write(d.join("c.ico"), &i).unwrap();
        assert!(
            fit_for_a_model(&d.join("a.ico")).is_ok(),
            "a PNG named .ico"
        );
        for name in ["b.png", "c.ico"] {
            let e = fit_for_a_model(&d.join(name)).expect_err(name);
            assert!(format!("{e:#}").contains("Ico"), "{name}: {e:#}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **Within bounds, whatever its kind**: over its side refused for a JPEG
    /// as for a PNG, a picture with no pixels refused (I2), and a file over
    /// its size never read.
    #[test]
    fn a_picture_is_read_within_bounds() {
        let mut jpeg = Vec::new();
        image::RgbImage::new(2049, 8)
            .write_to(
                &mut std::io::Cursor::new(&mut jpeg),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        assert!(
            decode_untrusted(&jpeg, 2048, 32 << 20).is_err(),
            "2049 px wide"
        );
        assert!(decode_untrusted(&jpeg, 4096, 32 << 20).is_ok());
        assert!(
            decode_untrusted(EMPTY_GIF, 2048, 32 << 20).is_err(),
            "no pixels"
        );
        let d = scratch("capped");
        std::fs::write(d.join("p.png"), png(4, 4)).unwrap();
        let len = std::fs::metadata(d.join("p.png")).unwrap().len();
        assert!(
            read_capped(&d.join("p.png"), len - 1).is_err(),
            "over its size"
        );
        assert_eq!(
            read_capped(&d.join("p.png"), len).unwrap().len() as u64,
            len
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}
