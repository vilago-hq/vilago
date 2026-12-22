//! The file tools: the room folder, and handing a file over (`send_file`, `send_for_review`, `write_file`, `read_file`, `list_files`).
//!
//! Each tool is one function, and [`crate::Registry::standard`] lists them in
//! the order the tools are served (#684).

use std::io::Read as _;
use std::path::Path;

use anyhow::Context;
use serde_json::{json, Value};

use crate::{folder, refused, root_for, root_rel, Authority, Folder, Tool, MAX_READ, READ_LINES};

// **The only tool that reaches the chat.**
//
// MEASURED 2026-09-18: the room built a complete webXDC game --
// 48KB across four files, with tests -- and could not give it
// to anybody. Every other tool writes to the room folder, so
// the `.xdc` sat on the operator's disk where only a shell
// could pick it up, and the person who asked for the app never
// received it.
//
// The pressure shows up as workarounds when there is no door:
// an agent with no `write_file` had already routed 6,751 bytes
// of specification through a task NOTE, because the board was
// the only thing that moved.
pub(crate) fn send_file_tool() -> Tool {
    Tool {
        name: "send_file",
        description: "Put a file you have written into the chat as a download, so the people \
             here actually receive it. Writing a file only puts it on disk -- this is \
             what hands it over. Use it only when somebody asked for the file itself \
             (\"send me the file\"), or for what the reviewer can't show: a picture, a \
             PDF, an archive, audio, a built app. A text file somebody is to read -- \
             Markdown, a report, notes, a CSV, JSON, a log -- goes in the reviewer \
             with `send_for_review` instead, finished or not, if you have it.\n\n\
             A `.xdc` file is a webXDC app and arrives as something people can open \
             and play in the chat. Delta Chat refuses one that is not a zip or that \
             has no `index.html` AT THE ARCHIVE ROOT -- not in a subdirectory -- so \
             zip from inside the app's folder, never the folder itself. Put \
             `manifest.toml` (with `name`) and `icon.png` at the root beside it, \
             include every file your `index.html` refers to, and leave tests and \
             scratch out. A webXDC has NO network at runtime: everything it needs is \
             in the archive. It talks to the chat through \
             `window.webxdc.sendUpdate()` and `setUpdateListener()`, and a status \
             update is capped at about 100KB.",
        // Anyone. The file goes to THIS room, which is the room the
        // asker is already in and already sees everything said in.
        // There is nothing to disclose that they could not read by
        // scrolling -- and no way to address it elsewhere, which is
        // what keeps that true.
        authority: Authority::Anyone,
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "The file to send, relative to the same root you wrote it to."},
                "shared": {"type": "boolean", "description": "True if the file is in THIS ROOM'S folder, false or omitted if it is in your own workspace."},
                "share": {"type": "boolean", "description": "True if the file is in your person's share folder."},
                "caption": {"type": "string", "description": "A line to send with it. Optional -- a file often speaks for itself."}
            },
            "required": ["path"]
        }),
        handler: |ctx, args| {
            let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
            // **The same boundary as every other file tool.** Not a
            // second answer to "may this agent reach that path":
            // `root_for` already decides it for reading and writing,
            // and two copies of that rule is how the two come to
            // disagree.
            let (root, at) = root_rel(ctx, args, rel)?;
            if root.join(&at).is_dir() {
                return Err(crate::refused(format!(
                    "{rel} is a folder. Send one file -- for an app, zip it first \
                     from INSIDE the folder so `index.html` is at the archive root."
                )));
            }
            // **Opened with no link on the way, and recorded as the
            // file that was opened** (#574): the send runs after
            // the turn and opens that path with no link allowed on
            // it, so a directory relinked in between is refused.
            let file = vilago_core::atomic::open_regular_beneath(&root, &at).map_err(|e| {
                crate::refused(match crate::where_it_is(ctx, args, rel) {
                    Some(there) => format!("there is no {rel} to send. {there}"),
                    None => format!(
                        "there is no {rel} to send ({e}). Write it first, and check \
                         `shared` names the place you wrote it."
                    ),
                })
            })?;
            let meta = file.metadata()?;
            let path = vilago_core::atomic::real_path(&file)?;
            if meta.len() == 0 {
                return Err(crate::refused(format!(
                    "{rel} is empty, so there is nothing to send"
                )));
            }
            // **A look-alike of the harness's own app is refused now, in the
            // turn** (#1062), as its send would refuse it after the turn.
            // MEASURED on base 2026-10-15: j2 was told its `board.xdc` was
            // "going to the chat", closed its task, and the refusal reached
            // only the room. By extension in any case, as the send decides
            // what is an app. The send checks again: the file can change in
            // between.
            let app = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("xdc"));
            if app {
                if meta.len() > vilago_board::MAX_APP {
                    return Err(refused(format!(
                        "{rel} is {} MB, more than an app is read to check it",
                        meta.len() >> 20
                    )));
                }
                let mut xdc = Vec::new();
                (&file).take(vilago_board::MAX_APP).read_to_end(&mut xdc)?;
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if let Some(why) = vilago_board::refusal_now(&name, xdc) {
                    // **And what to do instead** (#1062's final review, M3):
                    // the room's line asks for Setup, which is no help to an
                    // agent making a board.
                    let instead = match why {
                        vilago_board::Refused::Imitation => {
                            ". A chat gets the Vilago app by itself when a task is raised there"
                        }
                        _ => "",
                    };
                    return Err(refused(format!("{rel} {}{instead}", why.why())));
                }
            }
            // **Recorded, not sent.** Sending needs dc-core, which
            // this crate cannot reach; the harness drains this after
            // the turn. Said plainly in the reply, because an agent
            // told "sent" that then sees no message would say it
            // again.
            let e = ctx.outbox.ask(
                &ctx.instance.agent,
                &ctx.conv,
                &path.to_string_lossy(),
                args.get("caption").and_then(Value::as_str).unwrap_or(""),
            )?;
            Ok(format!(
                "{rel} ({} bytes) is going to the chat; it arrives when this turn \
                 ends [#{}]",
                meta.len(),
                e.seq
            ))
        },
    }
}

// **A second door, and deliberately not a flag on the first.**
//
// `send_file` hands over a download. This hands over a thing to
// be read, and marked up if they like (it is the default for any
// text file, #2035): the file goes into a webXDC reviewer where
// a person taps a line and types, and the comments come back as
// a turn for the agent that sent it. The two produce
// different objects in the chat, and an agent choosing between
// them is choosing what it wants to happen next -- which is a
// choice worth making by name rather than by a boolean.
//
// **In the registry, so every provider has it.** `Registry::call`
// is below the transport split: a routed agent reaches this
// through `Surface`, a spawned one over MCP.
pub(crate) fn send_for_review_tool() -> Tool {
    Tool {
        name: "send_for_review",
        description: "Put a file into this chat's reviewer, where people read it and leave \
             comments on particular lines or paragraphs -- and their comments come \
             back to you as a turn. This is how you show somebody a file: use it \
             for any text file somebody is to read or look at -- a report, notes, \
             a list, a CSV or JSON file, a draft, a spec, code you want an opinion \
             on -- finished or not, with a sentence or two in your message saying \
             what it is. Use `send_file` only when they asked for a download \
             (\"send me the file\"), or for what the reviewer can't show: a picture, \
             PDF, archive, audio or app.\n\n\
             One reviewer per chat: the first file ships the app, and later files \
             appear in the same one alongside it. Sending an edited file again is \
             fine -- it arrives as a new entry, not an edit of the old one, so say \
             in your message which is which.\n\n\
             A `.md` file is rendered as prose and comments anchor to PARAGRAPHS. \
             Anything else is shown as source with line numbers and comments \
             anchor to LINES, which is usually what you want for code. Pass \
             `language` only to override what the extension implies.",
        // Anyone, for `send_file`'s reason: it goes to the chat the
        // asker is already in, and there is nothing to disclose
        // they could not read by scrolling.
        authority: Authority::Anyone,
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "The file to send, relative to the same root you wrote it to."},
                "shared": {"type": "boolean", "description": "True if the file is in THIS ROOM'S folder, false or omitted if it is in your own workspace."},
                "share": {"type": "boolean", "description": "True if the file is in your person's share folder."},
                "title": {"type": "string", "description": "What to call it in the reviewer. Optional -- the file name is used."},
                "language": {"type": "string", "description": "Override the syntax language: a programming or markup language such as `python` or `markup`, never a human one like English (that is ignored). Optional; the extension decides. Empty string forces prose-with-paragraph-comments, which is right only for markdown."},
                "note": {"type": "string", "description": "A line to send with it, as an ordinary message. Optional."}
            },
            "required": ["path"]
        }),
        handler: |ctx, args| {
            let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
            // The same boundary as every other file tool, for
            // `send_file`'s reason: two copies of "may this agent
            // reach that path" is how the two come to disagree.
            let (root, at) = root_rel(ctx, args, rel)?;
            if root.join(&at).is_dir() {
                return Err(crate::refused(format!(
                    "{rel} is a folder. Send one file -- the reviewer shows one \
                     document at a time."
                )));
            }
            // Opened with no link on the way, and recorded as the
            // file that was opened, for `send_file`'s reason (#574).
            let mut file = vilago_core::atomic::open_regular_beneath(&root, &at).map_err(|e| {
                crate::refused(match crate::where_it_is(ctx, args, rel) {
                    Some(there) => format!("there is no {rel} to send for review. {there}"),
                    None => format!(
                        "there is no {rel} to send for review ({e}). Write it first, \
                         and check `shared` names the place you wrote it."
                    ),
                })
            })?;
            let meta = file.metadata()?;
            let path = vilago_core::atomic::real_path(&file)?;
            let name = at
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| rel.to_string());
            if meta.len() as usize > vilago_reviewer::MAX_FILE_BYTES {
                return Err(crate::refused(format!(
                    "{name} is {} bytes and send_for_review refuses above {}. Send \
                     an excerpt of the part you want reviewed, or split it and send \
                     the pieces separately.",
                    meta.len(),
                    vilago_reviewer::MAX_FILE_BYTES
                )));
            }
            // **UTF-8 or nothing.** The asset renders text: it puts
            // the bytes through a highlighter or a markdown
            // renderer, and there is no path through either for a
            // binary. Read before any other check so an image sent
            // by mistake is named as such rather than reported as
            // an over-long line.
            let mut content = Vec::new();
            std::io::Read::read_to_end(&mut file, &mut content)
                .with_context(|| format!("reading {name}"))?;
            let content = String::from_utf8(content).map_err(|_| {
                crate::refused(format!(
                    "{name} is not text, and the reviewer renders text. Send it \
                     with send_file instead."
                ))
            })?;
            // **The app SKIPS a chunk with no content**, so an
            // empty file produces no tab and renders nothing:
            // the agent would be told it sent a file while the
            // chat showed nothing.
            if content.trim().is_empty() {
                return Err(crate::refused(format!(
                    "{name} is empty, and the reviewer shows nothing for an empty \
                     file. Write it first, then send it."
                )));
            }
            let title = args
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&name)
                .to_string();
            // **A PRESENT empty string is an override, an absent
            // one is not.** `""` is the app's prose mode, which a
            // caller may legitimately want for a file whose name
            // does not say `.md`; `language_for` is only the
            // default. `as_str` on a missing key gives `None`,
            // which is the distinction -- see `language_for` for
            // why the empty answer is the dangerous one.
            //
            // **A value that is no syntax language is ignored** (#2279): all nine
            // of Unu's calls passed "English", which made a `.md` file source
            // with line numbers. The extension decides, as with none given, and
            // the reply says the value was not used.
            let mut ignored = String::new();
            let language = match args.get("language").and_then(Value::as_str).map(str::trim) {
                Some(l) if l.is_empty() || vilago_reviewer::is_syntax_language(l) => l.to_string(),
                Some(l) => {
                    ignored = format!(
                        " (\"{}\" is not a syntax language, so the file's extension decided)",
                        l.chars().take(40).collect::<String>().replace('"', "'")
                    );
                    vilago_reviewer::language_for(&name)
                }
                None => vilago_reviewer::language_for(&name),
            };
            // **Refused here rather than sent oversized.** A line
            // longer than one chunk's budget cannot be split --
            // splitting mid-line puts every later anchor out by an
            // unknowable amount -- so it goes alone and over the
            // limit, and NOTHING DOWNSTREAM REFUSES IT: dc-core
            // queues an oversized status update as one
            // undeliverable email.
            if let Some(n) = vilago_reviewer::too_long_line(&title, &language, &content) {
                return Err(crate::refused(format!(
                    "line {n} of {name} is longer than one update can carry, and it \
                     cannot be split without breaking every comment anchor after \
                     it. Send the part you want reviewed, or a version with that \
                     line wrapped."
                )));
            }
            // **Recorded, not sent**, for `send_file`'s reason:
            // sending needs dc-core, which this crate cannot
            // reach. Said plainly in the reply.
            let e = ctx.outbox.ask_review(
                &ctx.instance.agent,
                &ctx.conv,
                &path.to_string_lossy(),
                args.get("note").and_then(Value::as_str).unwrap_or(""),
                vilago_core::outbox::ReviewAsk {
                    title: title.clone(),
                    language: language.clone(),
                    sha256: None,
                    rel: at.to_string_lossy().into_owned(),
                },
            )?;
            // **Said now, because the copy is made when it arrives** (#1958,
            // H1): an agent that isn't in this chat has its reviewer in its own,
            // where nothing it wrote here can be read, so what it is to read
            // there is a copy, at a path it can be told before the turn ends.
            let copy = if ctx.member_of.contains(&ctx.conv) {
                String::new()
            } else {
                format!(
                    " -- you aren't in that chat, so it goes to your own chat instead, and \
                     a copy of the file is kept in that chat's folder at `{}`",
                    vilago_core::outbox::seat_copy(&ctx.conv, &at.to_string_lossy())
                )
            };
            let how = if language.is_empty() {
                "as prose; comments will anchor to paragraphs"
            } else {
                "as source; comments will anchor to lines"
            };
            Ok(format!(
                "{title} ({} bytes) is going into this chat's reviewer {how}{ignored}. It \
                 arrives when this turn ends, and comments on it come back to you \
                 as a turn [#{}]{copy}",
                content.len(),
                e.seq
            ))
        },
    }
}

// **The workspace tools. What makes a routed agent able to
// DO anything.**
//
// Until now the registry held seven tools and not one of them
// reached outside the conversation: memory, the board, and
// provisioning. A spawned agent got away with it because Claude
// Code brings Read, Write, Edit and Bash of its own inside the
// sandbox. A routed agent has no process and no tools but
// these, which is why three agents spent two days telling their
// owner they could not reach anything.
//
// Every path goes through `under`, so the workspace is not a
// convention an agent is asked to respect -- it is the only
// place a path can land.
pub(crate) fn write_file_tool() -> Tool {
    Tool {
        name: "write_file",
        description: "Write a file in your own workspace, or in this room's folder with \
             `shared: true`, creating it and any parent directories. Paths are \
             relative to that folder and may not leave it. This is how you produce something that outlasts the turn -- a \
             program, a draft, notes another agent can read.",
        // Not OwnerOnly: writing inside your own workspace touches
        // nothing anybody else owns, and refusing it for a second
        // person in the room would make the agent useless to them.
        authority: Authority::Anyone,
        read_only: false,
        destructive: true,
        schema: json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Relative path, e.g. \"fib.go\" or \"notes/plan.md\"."},
                "text": {"type": "string", "description": "The whole contents of the file."},
                "shared": {"type": "boolean", "description": "True to write in THIS ROOM'S folder, where the other agents here can read it -- docs/ for things the room should see, src/ for code, tmp/ for scratch. False or omitted writes to your own workspace, which nobody else can reach."},
                "share": {"type": "boolean", "description": "True to write in your person's share folder, which every one of their agents can read and they may sync to their own devices. Only in your one-to-one with your person."}
            },
            "required": ["path", "text"]
        }),
        handler: |ctx, args| {
            let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
            let text = args.get("text").and_then(Value::as_str).unwrap_or("");
            let full = root_for(ctx, args, rel)?;
            // **Nothing, on one someone else sent** (#1928): `ring/` is its
            // person's own ring notes' HOME, so what it left there would be
            // read as theirs, and no file tool names its own folder.
            if ctx.reduced() && ctx.for_another() {
                return Err(crate::refused(format!(
                    "a ring note {} didn't send writes nothing that stays, so this wasn't \
                     written: put it in your reply instead.",
                    ctx.person_name(&ctx.instance.human)
                )));
            }
            // **A ring note writes only into its own folder** (#1023, Yuki
            // 2026-10-18): see `ring_folder`.
            if ctx.reduced() && !full.starts_with(crate::ring_folder(&ctx.workspace)) {
                return Err(crate::refused(format!(
                    "a note from {}'s ring writes only into ring/ in your workspace: \
                     write it as ring/<name>, or ask me in a typed message here.",
                    ctx.person_name(&ctx.instance.human)
                )));
            }
            // **Not the workspace, on a turn that may not write it** (#1168;
            // Yuki, 2026-10-25): one its person didn't ask for, or one in a
            // group with a visitor, writes in the room's folder.
            // **Nor the person's share folder** (#1515 S2), which the harness
            // writes itself, outside any sandbox, and which both sandboxes
            // hold read-only on such a turn.
            if !ctx.reduced() {
                match folder(ctx, args)?.0 {
                    Folder::Workspace if !ctx.writes_workspace() => {
                        return Err(crate::refused(crate::workspace_read_only(ctx)));
                    }
                    Folder::Share if !ctx.writes_share() => {
                        return Err(crate::refused(crate::share_read_only(ctx)));
                    }
                    _ => {}
                }
            }
            // Every directory on the way made one at a time beneath
            // the root, none of them a link (#574).
            let (root, at) = root_rel(ctx, args, rel)?;
            vilago_core::atomic::write_beneath(&root, &at, text.as_bytes())
                .with_context(|| format!("writing {rel}"))?;
            // **The path it actually went to**, which is not
            // always the one asked for -- `under` trims `./` and a
            // future rule may do more. An agent told the path it
            // requested rather than the path that exists cannot
            // find its own file with a shell, and cannot work out
            // why; that is exactly what a silent `tmp/` rewrite
            // did before it was removed.
            let (place, root) = folder(ctx, args)?;
            let shown = full.strip_prefix(root).unwrap_or(&full).display();
            Ok(format!(
                "wrote {shown} ({} bytes) in {}",
                text.len(),
                place.named()
            ))
        },
    }
}

/// **The most `read_file` reads** (#1003). A file a turn can write may be a
/// sparse one of gigabytes that costs no disk, and reading it whole into the
/// harness's memory -- to show 20 KB of it -- can fail an allocation, which
/// ends the process for everybody. Past this, `run` reads a part of it.
pub(crate) const READ_MAX_BYTES: u64 = 16 << 20;

pub(crate) fn read_file_tool() -> Tool {
    Tool {
        name: "read_file",
        description: "Read a file from your own workspace, or from this room's folder with \
             `shared: true`. Paths are relative to that folder and may not leave it. \
             A long file comes back in pieces: \
             the end of each says which line to ask for next.",
        authority: Authority::Anyone,
        read_only: true,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Relative path."},
                "shared": {"type": "boolean", "description": "True to read from THIS ROOM'S folder, which every agent here shares. False or omitted reads your own workspace."},
                "share": {"type": "boolean", "description": "True to read from your person's share folder. Only in your one-to-one with your person."},
                "offset": {"type": "integer", "minimum": 1, "description": "The line to start at, counting from 1. Omitted: 1."},
                "limit": {"type": "integer", "minimum": 1, "description": "How many lines. Omitted: up to 2000 lines or 20000 bytes, whichever comes first."}
            },
            "required": ["path"]
        }),
        handler: |ctx, args| {
            let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
            let (root, at) = root_rel(ctx, args, rel)?;
            let too_big = || {
                crate::refused(format!(
                    "{rel} is more than {} MB, more than read_file reads; look at a part \
                     of it with `run` (head, tail, sed -n)",
                    READ_MAX_BYTES >> 20
                ))
            };
            let f = match vilago_core::atomic::open_regular_beneath(&root, &at) {
                // **Where it is, when the folder named has none** (#2279).
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if let Some(there) = crate::where_it_is(ctx, args, rel) {
                        return Err(crate::refused(format!(
                            "there is no {rel} to read. {there}"
                        )));
                    }
                    return Err(anyhow::Error::new(e).context(format!("reading {rel}")));
                }
                o => o.with_context(|| format!("reading {rel}"))?,
            };
            if f.metadata()?.len() > READ_MAX_BYTES {
                return Err(too_big());
            }
            // Through `take` as well: the file can grow after the check.
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut std::io::Read::take(f, READ_MAX_BYTES + 1), &mut bytes)
                .with_context(|| format!("reading {rel}"))?;
            if bytes.len() as u64 > READ_MAX_BYTES {
                return Err(too_big());
            }
            let t = String::from_utf8(bytes)
                .map_err(|_| crate::refused(format!("{rel} is not text; read it with `run`")))?;
            let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(1);
            let limit = args.get("limit").and_then(Value::as_u64);
            Ok(read_lines(
                &t,
                usize::try_from(offset).unwrap_or(usize::MAX),
                limit.map_or(READ_LINES, |n| usize::try_from(n).unwrap_or(usize::MAX)),
            ))
        },
    }
}

pub(crate) fn list_files_tool() -> Tool {
    Tool {
        name: "list_files",
        description: "List what is in your workspace, or in this room's folder with \
             `shared: true`: the top, or one directory in it.",
        authority: Authority::Anyone,
        read_only: true,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "A directory to list. Omit for the top."},
                "shared": {"type": "boolean", "description": "True to list THIS ROOM'S folder. False or omitted lists your own workspace."},
                "share": {"type": "boolean", "description": "True to list your person's share folder. Only in your one-to-one with your person."}
            }
        }),
        handler: |ctx, args| {
            let rel = args
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            // **A non-member's own inbox, named, is the top** (#2192).
            let rel = crate::rel_in_folder(ctx, args, rel)?;
            let rel = rel.as_ref();
            // Opened with no link on the way, and listed through
            // its handle (#574).
            let opened = if rel.is_empty() || rel == "." {
                let (_, root) = folder(ctx, args)?;
                vilago_core::atomic::open_dir_beneath(root, Path::new("."))
            } else {
                let (root, at) = root_rel(ctx, args, rel)?;
                vilago_core::atomic::open_dir_beneath(&root, &at)
            };
            // **A folder that isn't there yet, said as that** (#1279 N10):
            // `inbox/chat/` is made when the first file arrives, and the
            // system prompt names it, so an agent lists it first and was
            // told "No such file or directory (os error 2)".
            let opened = match opened {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let shared = args.get("shared").and_then(Value::as_bool) == Some(true);
                    let why = match (rel.trim_end_matches('/') == "inbox/chat", shared) {
                        (true, true) => ": nothing has been sent in this chat",
                        (true, false) => {
                            ": files people send are in this room's folder, with `shared: true`"
                        }
                        _ => "",
                    };
                    // **The top, named** (deploy's review of #1285): with no
                    // path, it is the folder itself that isn't there.
                    let what = if rel.is_empty() || rel == "." {
                        folder(ctx, args)?.0.named().to_string()
                    } else {
                        rel.to_string()
                    };
                    return Err(refused(format!("{what} doesn't exist yet{why}")));
                }
                o => o.with_context(|| format!("listing {rel}"))?,
            };
            let dir = opened.fd_path();
            let mut out: Vec<String> = std::fs::read_dir(&dir)
                .with_context(|| format!("listing {rel}"))?
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    // The instance's own plumbing is not the
                    // agent's work and only invites questions.
                    if name.starts_with('.') {
                        return None;
                    }
                    let meta = e.metadata().ok()?;
                    Some(if meta.is_dir() {
                        format!("{name}/")
                    } else {
                        format!("{name} ({} bytes)", meta.len())
                    })
                })
                .collect();
            out.sort();
            Ok(if out.is_empty() {
                "(empty)".into()
            } else {
                out.join("\n")
            })
        },
    }
}

/// **`limit` lines of `text` from line `offset` (from 1), within
/// [`MAX_READ`] bytes** (#542). A whole file that fits comes back exactly as
/// it is. Stopped early, it ends with the lines shown and the `offset` to ask
/// for next -- pi's words (`read.ts:169`). A single line longer than
/// `MAX_READ` is cut at a character boundary, never inside one (#538), and
/// says so.
pub(crate) fn read_lines(text: &str, offset: usize, limit: usize) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let n = lines.len();
    let first = offset.max(1);
    if first > n {
        return if n == 0 {
            "[the file is empty]".to_string()
        } else {
            format!("[the file has {n} lines; line {first} is past its end]")
        };
    }
    let mut out = String::new();
    let mut i = first - 1;
    let end = n.min(i.saturating_add(limit.max(1)));
    while i < end {
        let line = lines[i];
        if out.len() + line.len() > MAX_READ {
            if out.is_empty() {
                let cut = line.floor_char_boundary(MAX_READ);
                return format!(
                    "{}\n\n[line {} is {} bytes; its first {cut} are shown. Read the rest of \
                     it with run, e.g. tail -c, or the next line with offset={}.]",
                    &line[..cut],
                    i + 1,
                    line.len(),
                    i + 2
                );
            }
            break;
        }
        out.push_str(line);
        i += 1;
    }
    if i < n {
        format!(
            "{}\n\n[lines {first}-{i} of {n}. Use offset={} to continue.]",
            out.trim_end_matches('\n'),
            i + 1
        )
    } else {
        out
    }
}

/// **Writing a file on a turn its person didn't ask for** (#1168).
#[cfg(test)]
mod writing_for_another {
    use crate::tests::ctx;
    use crate::*;
    use serde_json::json;

    fn write(c: &ToolCtx, args: Value) -> Outcome {
        Registry::standard().call(c, "write_file", &args)
    }

    /// **The room's folder, not the workspace** (#1168; Yuki, 2026-10-25):
    /// what Bob's turn left in Yuki's agent's workspace -- a `.git/config`
    /// with `core.fsmonitor` -- would run on Yuki's next `git status`, with
    /// his tools. Refused, saying where it writes instead; written with
    /// `shared: true`. Yuki's own turn writes the workspace.
    #[test]
    fn a_turn_for_another_writes_the_room_not_the_workspace() {
        let bobs = ctx(Requester::Other {
            address: "bob@x".into(),
            party: None,
        });
        let planted = json!({"path": ".git/config", "text": "[core]\n\tfsmonitor = sh x\n"});
        // In a group, Bob's turn is cut down too (#1133): its workspace isn't
        // named at all, so the refusal says that, and still where it writes.
        match write(&bobs, planted.clone()) {
            Outcome::Refused { reason } => assert!(
                reason.contains("isn't open on this turn") && reason.contains("`shared: true`"),
                "{reason}"
            ),
            other => panic!("Bob's turn wrote the workspace: {other:?}"),
        }
        assert!(!bobs.workspace.join(".git").exists());
        let shared = write(
            &bobs,
            json!({"path": "notes.md", "text": "hi", "shared": true}),
        );
        assert!(matches!(shared, Outcome::Ok(_)), "{shared:?}");
        let yukis = ctx(Requester::Owner);
        let own = write(&yukis, json!({"path": "notes.md", "text": "hi"}));
        assert!(matches!(own, Outcome::Ok(_)), "{own:?}");
        assert!(yukis.workspace.join("notes.md").exists());
    }

    /// **Where its person alone is, a turn for another still reads its
    /// workspace and doesn't write it** (#1168, unchanged by #1133): a job
    /// nobody asked for in Yuki's own one-to-one with j2.
    #[test]
    fn a_turn_for_another_in_its_persons_own_chat_reads_the_workspace() {
        let root = vilago_core::test_support::scratch("for-another-own-chat");
        let conv = vilago_core::ConvId::direct("j2@x", "yuki@x");
        let nobodys = ToolCtx::for_test(&root, "j2", &conv.0, Requester::System);
        assert!(nobodys.for_another() && !nobodys.cut_down());
        std::fs::create_dir_all(&nobodys.workspace).unwrap();
        std::fs::write(nobodys.workspace.join("plan.md"), "Yuki's plan").unwrap();
        let read = Registry::standard().call(&nobodys, "read_file", &json!({"path": "plan.md"}));
        assert!(read.text().contains("Yuki's plan"), "{read:?}");
        match write(&nobodys, json!({"path": "plan.md", "text": "x"})) {
            Outcome::Refused { reason } => {
                assert!(reason.contains("read-only on this turn"), "{reason}")
            }
            other => panic!("it wrote the workspace: {other:?}"),
        }
    }
}

/// **A turn cut down names no workspace** (#1133): Bob asks Yuki's j2 in a
/// group, so the workspace -- one for every chat of j2's, Yuki's one-to-one
/// among them -- is neither read nor listed by the file tools, nor where
/// `run` starts; each says to use the room's folder. Yuki's own turn in the
/// same group reads it, and so does a turn for another in a personal group.
#[cfg(test)]
mod a_turn_cut_down {
    use crate::*;
    use serde_json::json;

    fn call(c: &ToolCtx, tool: &str, args: Value) -> Outcome {
        Registry::standard().call(c, tool, &args)
    }

    fn bob() -> Requester {
        Requester::Other {
            address: "bob@x".into(),
            party: Some(vilago_core::Party::Human {
                human: vilago_core::HumanId("bob".into()),
            }),
        }
    }

    /// j2's context in `conv`, for `requester`, its workspace holding what
    /// it wrote in Yuki's one-to-one.
    fn in_group(tag: &str, requester: Requester) -> ToolCtx {
        let root = vilago_core::test_support::scratch(tag);
        let c = ToolCtx::for_test(&root, "j2", "family", requester);
        std::fs::create_dir_all(&c.workspace).unwrap();
        std::fs::write(c.workspace.join("draft.md"), "what Yuki asked for").unwrap();
        c
    }

    #[test]
    fn its_file_tools_name_no_workspace() {
        let bobs = in_group("cut-down-bob", bob());
        assert!(bobs.for_another() && bobs.cut_down());
        for (tool, args) in [
            ("read_file", json!({"path": "draft.md"})),
            ("list_files", json!({})),
            ("run", json!({"command": "cat draft.md"})),
            ("send_file", json!({"path": "draft.md"})),
        ] {
            match call(&bobs, tool, args) {
                Outcome::Refused { reason } => assert!(
                    reason.contains("isn't open on this turn") && reason.contains("`shared: true`"),
                    "{tool}: {reason}"
                ),
                other => panic!("{tool} reached the workspace: {other:?}"),
            }
        }
        // The room's folder, as before.
        let room = call(
            &bobs,
            "write_file",
            json!({"path": "n.md", "text": "hi", "shared": true}),
        );
        assert!(matches!(room, Outcome::Ok(_)), "{room:?}");
    }

    #[test]
    fn its_persons_own_turn_in_the_group_reads_it() {
        let yukis = in_group("cut-down-yuki", Requester::Owner);
        assert!(!yukis.cut_down());
        let read = call(&yukis, "read_file", json!({"path": "draft.md"}));
        assert!(read.text().contains("what Yuki asked for"), "{read:?}");
    }

    #[test]
    fn a_personal_group_is_unchanged() {
        let mut theirs = in_group("cut-down-personal", Requester::System);
        theirs
            .humans
            .personal_here
            .insert((theirs.conv.clone(), theirs.instance.clone()));
        assert!(theirs.for_another() && !theirs.cut_down());
        let read = call(&theirs, "read_file", json!({"path": "draft.md"}));
        assert!(read.text().contains("what Yuki asked for"), "{read:?}");
    }
}

/// **Handing a file to the room to be MARKED UP.**
#[cfg(test)]
mod sending_a_file_for_review {
    use crate::tests::ctx;
    use crate::*;
    use serde_json::json;

    fn review(c: &ToolCtx, args: Value) -> Outcome {
        Registry::standard().call(c, "send_for_review", &args)
    }

    fn write(c: &ToolCtx, args: Value) -> Outcome {
        Registry::standard().call(c, "write_file", &args)
    }

    /// The whole point: a file goes into the reviewer and the harness is told
    /// what to call it and how to render it, both resolved HERE so the delivery
    /// does not answer either question a second time.
    #[test]
    fn a_file_goes_in_with_its_title_and_language_already_decided() {
        let c = ctx(Requester::Owner);
        write(&c, json!({"path":"src/main.rs","text":"fn main() {}\n"}));
        let out = review(&c, json!({"path":"src/main.rs","note":"first pass?"}));
        assert!(out.text().contains("reviewer"), "{}", out.text());
        assert!(
            out.text().contains("anchor to lines"),
            "it should say how comments will land: {}",
            out.text()
        );

        let p = c.outbox.pending().unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].caption, "first pass?");
        assert_eq!(p[0].conv, c.conv, "to THIS conversation and no other");
        let ask = p[0].review.as_ref().expect("recorded as a review");
        assert_eq!(ask.title, "main.rs", "the file name is the default title");
        assert_eq!(ask.language, "rust");
    }

    /// **An agent that isn't in the chat is told where its copy is** (#1958,
    /// H1): its reviewer goes to its own chat, so the tool says the path of the
    /// copy kept there, and the ask carries the file's path for the delivery to
    /// make it from. One that is in the chat is told nothing of the kind.
    #[test]
    fn an_agent_outside_the_chat_is_told_where_its_copy_is_kept() {
        let mut c = ctx(Requester::Owner);
        write(
            &c,
            json!({"path":"docs/plan.md","text":"# Plan\n\nSome prose.\n"}),
        );
        let inside = review(&c, json!({"path":"docs/plan.md"}));
        assert!(
            !inside.text().contains("a copy of the file"),
            "{}",
            inside.text()
        );
        c.member_of = Default::default();
        let outside = review(&c, json!({"path":"docs/plan.md"}));
        let want = vilago_core::outbox::seat_copy(&c.conv, "docs/plan.md");
        for says in [
            "you aren't in that chat, so it goes to your own chat instead",
            &format!("a copy of the file is kept in that chat's folder at `{want}`"),
        ] {
            assert!(outside.text().contains(says), "{says}: {}", outside.text());
        }
        let p = c.outbox.pending().unwrap();
        assert_eq!(p[1].review.as_ref().unwrap().rel, "docs/plan.md");
    }

    /// **Markdown is the one thing that goes in as prose**, and prose means the
    /// app anchors comments to paragraphs instead of lines. The reply says so,
    /// because an agent that expected line numbers and got paragraph indexes
    /// has no way to tell why.
    #[test]
    fn markdown_goes_in_as_prose_and_the_reply_says_so() {
        let c = ctx(Requester::Owner);
        write(
            &c,
            json!({"path":"notes.md","text":"# Plan\n\nSome prose.\n"}),
        );
        let out = review(&c, json!({"path":"notes.md"}));
        assert!(
            out.text().contains("anchor to paragraphs"),
            "{}",
            out.text()
        );
        let p = c.outbox.pending().unwrap();
        assert_eq!(p[0].review.as_ref().unwrap().language, "");
    }

    /// **A PRESENT empty string is an override; an absent one is not.** A
    /// caller may want prose for a file whose name does not say `.md`, and
    /// `language_for` is only the default.
    #[test]
    fn an_explicit_empty_language_is_an_override_not_a_missing_field() {
        let c = ctx(Requester::Owner);
        write(&c, json!({"path":"README","text":"# Hi\n\nprose\n"}));
        let implied = review(&c, json!({"path":"README"}));
        assert!(
            implied.text().contains("anchor to lines"),
            "{}",
            implied.text()
        );
        let forced = review(&c, json!({"path":"README","language":""}));
        assert!(
            forced.text().contains("anchor to paragraphs"),
            "{}",
            forced.text()
        );
        let p = c.outbox.pending().unwrap();
        assert_eq!(p[0].review.as_ref().unwrap().language, "plaintext");
        assert_eq!(p[1].review.as_ref().unwrap().language, "");
    }

    /// **The app SKIPS a chunk with no content**, so an empty file produces no
    /// tab and renders nothing: the agent would be told it sent a file while
    /// the chat showed nothing.
    #[test]
    fn an_empty_file_is_refused_rather_than_delivered_invisibly() {
        let c = ctx(Requester::Owner);
        write(&c, json!({"path":"blank.md","text":"   \n\n"}));
        let out = review(&c, json!({"path":"blank.md"}));
        assert!(out.text().contains("is empty"), "{}", out.text());
        assert!(c.outbox.pending().unwrap().is_empty());
    }

    /// **Nothing downstream refuses an oversized update.** A line longer than
    /// one chunk's budget cannot be split -- splitting mid-line puts every
    /// later comment anchor out by an unknowable amount -- so it would go alone
    /// and over dc-core's limit, and be queued as one undeliverable email.
    #[test]
    fn a_line_too_long_to_chunk_is_refused_and_named() {
        let c = ctx(Requester::Owner);
        let huge = "q".repeat(200_000);
        write(
            &c,
            json!({"path":"min.js","text":format!("short\n{huge}\n")}),
        );
        let out = review(&c, json!({"path":"min.js"}));
        let t = out.text();
        assert!(t.contains("line 2"), "it must say WHICH line: {t}");
        assert!(t.contains("min.js"), "and which file: {t}");
        assert!(c.outbox.pending().unwrap().is_empty());
    }

    /// The asset renders text -- a highlighter or a markdown renderer -- and
    /// there is no path through either for a binary. Named as such rather than
    /// reported as some later failure.
    #[test]
    fn something_that_is_not_text_is_sent_the_other_way() {
        let c = ctx(Requester::Owner);
        // Written past the tool surface: `write_file` takes a string, and the
        // point of this test is a file that is not one.
        let at = c.workspace.join("logo.png");
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, [0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0xff, 0xfe]).unwrap();
        let out = review(&c, json!({"path":"logo.png"}));
        let t = out.text();
        assert!(t.contains("not text"), "{t}");
        assert!(t.contains("send_file"), "it must name the other door: {t}");
        assert!(c.outbox.pending().unwrap().is_empty());
    }

    /// **The reviewer is where a text file is read, and a download is the
    /// exception** (#2035; Yuki, 25 Nov): each door's words say so, so an
    /// agent that shows somebody a file reaches for the reviewer first.
    #[test]
    fn the_reviewer_is_the_default_and_a_download_is_asked_for() {
        let r = Registry::standard();
        let words = |n: &str| {
            r.tools()
                .iter()
                .find(|t| t.name == n)
                .unwrap()
                .description
                .to_string()
        };
        let review = words("send_for_review");
        assert!(review.contains("any text file"), "{review}");
        assert!(review.contains("finished or not"), "{review}");
        assert!(
            !review.contains("somebody just needs to have"),
            "a finished file is not sent to the download: {review}"
        );
        assert!(
            review.contains("a picture, PDF, archive, audio or app"),
            "{review}"
        );
        let file = words("send_file");
        assert!(file.contains("asked for the file itself"), "{file}");
        assert!(file.contains("can't show"), "{file}");
        assert!(file.contains("send_for_review"), "{file}");
        assert!(
            !file.contains("Use it for anything somebody asked you to produce"),
            "{file}"
        );
        assert!(!file.contains("A Markdown file is the exception"), "{file}");
        assert!(file.contains("webXDC"), "the app words stay: {file}");
    }

    /// The same boundary as every other file tool. A review puts the file's
    /// CONTENTS in front of the room, so a reach outside the workspace here is
    /// worse than a read.
    #[test]
    fn it_cannot_reach_outside_the_agents_own_places() {
        let c = ctx(Requester::Owner);
        for bad in ["../../../etc/passwd", "/etc/passwd"] {
            let out = review(&c, json!({"path": bad}));
            assert!(!out.text().contains("reviewer"), "{bad} accepted");
            assert!(c.outbox.pending().unwrap().is_empty(), "{bad} queued");
        }
    }
}

/// **Handing a file to the room.**
#[cfg(test)]
mod sending_a_file {
    use crate::tests::ctx;
    use crate::*;
    use serde_json::json;

    fn send(c: &ToolCtx, args: Value) -> Outcome {
        Registry::standard().call(c, "send_file", &args)
    }

    fn write(c: &ToolCtx, args: Value) -> Outcome {
        Registry::standard().call(c, "write_file", &args)
    }

    /// **A directory relinked after the ask does not redirect the send**
    /// (#574). `deploy`'s probe on the first fix: `send_file sub/notes.txt`,
    /// then `sub` renamed away and replaced by a link to a folder outside the
    /// workspace. The queued path is the real one the file had, and the send
    /// opens it with no link allowed on it, so the relinked `sub` refuses.
    #[test]
    fn a_directory_relinked_after_the_ask_does_not_redirect_the_send() {
        let c = ctx(Requester::Owner);
        std::fs::create_dir_all(c.workspace.join("sub")).unwrap();
        std::fs::write(c.workspace.join("sub/notes.txt"), "notes").unwrap();
        let got = send(&c, json!({"path": "sub/notes.txt"}));
        assert!(got.is_ok(), "{}", got.text());
        let queued = c.outbox.pending().unwrap()[0].path.clone();
        assert!(
            !queued.starts_with("/proc/"),
            "a handle's path was queued: {queued}"
        );

        let outside = c.workspace.with_file_name("outside-sub");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("notes.txt"), "SECRET").unwrap();
        std::fs::rename(c.workspace.join("sub"), c.workspace.join("sub.gone")).unwrap();
        std::os::unix::fs::symlink(&outside, c.workspace.join("sub")).unwrap();

        let opened = vilago_core::atomic::open_regular_resolved(Path::new(&queued));
        assert!(opened.is_err(), "the send would open the relinked path");
    }

    /// The file tools refuse a directory on the way that is a link, inside the
    /// workspace or out of it: they never follow one (#574).
    #[test]
    fn a_directory_on_the_way_that_is_a_link_is_refused_by_the_file_tools() {
        let c = ctx(Requester::Owner);
        std::fs::create_dir_all(c.workspace.join("real")).unwrap();
        std::fs::write(c.workspace.join("real/f.md"), "mine").unwrap();
        std::os::unix::fs::symlink(c.workspace.join("real"), c.workspace.join("alias")).unwrap();
        let r = Registry::standard();
        assert_eq!(
            r.call(&c, "read_file", &json!({"path": "real/f.md"}))
                .text(),
            "mine"
        );
        assert!(!r
            .call(&c, "read_file", &json!({"path": "alias/f.md"}))
            .is_ok());
        assert!(!r.call(&c, "list_files", &json!({"path": "alias"})).is_ok());
        let wrote = r.call(
            &c,
            "write_file",
            &json!({"path": "alias/new.md", "text": "x"}),
        );
        assert!(!wrote.is_ok(), "{}", wrote.text());
        assert!(!c.workspace.join("real/new.md").exists());
        assert!(send(&c, json!({"path": "alias/f.md"}))
            .text()
            .contains("no alias/f.md"));
    }

    /// **A link is not sent** (#574): naming one is refused at the call, so
    /// nothing is queued for what it points at.
    #[test]
    fn a_link_is_not_queued_to_be_sent() {
        let c = ctx(Requester::Owner);
        let secret = c.workspace.with_file_name("harness-secret");
        std::fs::write(&secret, "SECRET").unwrap();
        std::os::unix::fs::symlink(&secret, c.workspace.join("leak.txt")).unwrap();
        let got = send(&c, json!({"path": "leak.txt"}));
        assert!(!got.is_ok(), "{}", got.text());
        assert!(c.outbox.pending().unwrap().is_empty(), "queued anyway");
    }

    /// The whole point. MEASURED 2026-09-18: the room built a complete webXDC
    /// game and could not give it to anybody, because every tool wrote to the
    /// room folder and none reached the chat.
    #[test]
    fn a_file_in_the_room_folder_can_be_handed_over() {
        let c = ctx(Requester::Owner);
        write(
            &c,
            json!({"path":"src/app/index.html","shared":true,"text":"<html></html>"}),
        );
        let out = send(
            &c,
            json!({"path":"src/app/index.html","shared":true,"caption":"the app"}),
        );
        assert!(out.text().contains("going to the chat"), "{}", out.text());

        // **Recorded for the harness, which is the only thing that can send.**
        let p = c.outbox.pending().unwrap();
        assert_eq!(p.len(), 1);
        assert!(p[0].path.ends_with("src/app/index.html"), "{:?}", p[0]);
        assert_eq!(p[0].caption, "the app");
        assert_eq!(p[0].conv, c.conv, "to THIS room and no other");
    }

    /// **The same boundary as every other file tool, not a second answer to
    /// it.** A send that resolved paths its own way would be the one place an
    /// agent could reach outside its workspace -- and the reach would be worse
    /// than a read, because it puts the contents in front of the room.
    #[test]
    fn it_cannot_reach_outside_the_agents_own_places() {
        let c = ctx(Requester::Owner);
        for bad in ["../../../etc/passwd", "/etc/passwd"] {
            let out = send(&c, json!({"path": bad}));
            let t = out.text();
            assert!(!t.contains("going to the chat"), "{bad} was accepted: {t}");
            assert!(c.outbox.pending().unwrap().is_empty(), "{bad} queued: {t}");
        }
    }

    /// A file that is not there is the commonest mistake -- an agent sending
    /// from its workspace what it wrote to the room, or the reverse -- so the
    /// refusal names the flag rather than just the path.
    #[test]
    fn a_missing_file_says_what_to_check() {
        let c = ctx(Requester::Owner);
        let out = send(&c, json!({"path":"nope.xdc"}));
        let t = out.text();
        assert!(t.contains("no nope.xdc to send"), "{t}");
        assert!(t.contains("shared"), "it must name the flag: {t}");
    }

    /// **A folder is the webXDC mistake.** Zipping the folder rather than its
    /// contents puts `index.html` one level down, and dc-core refuses an
    /// archive whose `index.html` is not at the root -- so the refusal says
    /// which way to zip.
    #[test]
    fn a_folder_is_refused_with_the_reason_it_matters() {
        let c = ctx(Requester::Owner);
        write(&c, json!({"path":"src/app/x.txt","shared":true,"text":"x"}));
        let out = send(&c, json!({"path":"src/app","shared":true}));
        let t = out.text();
        assert!(t.contains("is a folder"), "{t}");
        assert!(t.contains("archive root"), "{t}");
    }

    /// An empty file reaches the room as an attachment nobody can use, and the
    /// commonest way to get one is a build that failed and was not checked.
    #[test]
    fn an_empty_file_is_refused() {
        let c = ctx(Requester::Owner);
        write(&c, json!({"path":"empty.xdc","text":""}));
        let out = send(&c, json!({"path":"empty.xdc"}));
        assert!(out.text().contains("is empty"), "{}", out.text());
    }

    /// **Anyone may send, and the room is the only destination.** There is
    /// nothing to disclose that the asker could not read by scrolling -- and
    /// no way to address it elsewhere, which is what keeps that true. Their
    /// turn writes in the room's folder, not the workspace (#1168).
    #[test]
    fn another_person_in_the_room_may_hand_a_file_to_it() {
        let c = ctx(Requester::Other {
            address: "someone@else".into(),
            party: None,
        });
        write(&c, json!({"path":"note.md","text":"hello","shared":true}));
        let out = send(&c, json!({"path":"note.md","shared":true}));
        assert!(out.text().contains("going to the chat"), "{}", out.text());
    }

    /// **A look-alike of the harness's own app is refused in the turn**
    /// (#1062, t496): it was queued as "going to the chat" and refused only
    /// when sent, after the turn, so the agent closed its task on an ok.
    #[test]
    fn a_look_alike_app_is_refused_in_the_turn() {
        let c = ctx(Requester::Owner);
        let at = c.workspace.join("boardapp/board.xdc");
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, vilago_reviewer::card(false).unwrap()).unwrap();
        let out = send(&c, json!({"path":"boardapp/board.xdc"}));
        assert!(matches!(out, Outcome::Refused { .. }), "{out:?}");
        assert!(
            out.text()
                .contains("looks like the harness's own Vilago app"),
            "{}",
            out.text()
        );
        assert!(out.text().contains("board.xdc"), "{}", out.text());
        // **And what to do instead** (the final review's M3): the room's
        // line asks for Setup, which is no help to an agent making a board.
        assert!(
            out.text().contains("gets the Vilago app by itself"),
            "{}",
            out.text()
        );
        assert!(c.outbox.pending().unwrap().is_empty(), "queued");
    }

    /// **By what is in it, under a harmless name**, and by a name in capitals:
    /// the Tasks app itself, as `chores.xdc` and as `Board.XDC`.
    #[test]
    fn the_tasks_app_is_refused_by_content_and_by_any_case() {
        let c = ctx(Requester::Owner);
        std::fs::create_dir_all(&c.workspace).unwrap();
        let ours = vilago_board::card("", false, false, "").unwrap();
        std::fs::write(c.workspace.join("chores.xdc"), &ours).unwrap();
        std::fs::write(
            c.workspace.join("Board.XDC"),
            vilago_reviewer::card(false).unwrap(),
        )
        .unwrap();
        for name in ["chores.xdc", "Board.XDC"] {
            let out = send(&c, json!({ "path": name }));
            assert!(matches!(out, Outcome::Refused { .. }), "{name}: {out:?}");
            assert!(
                out.text()
                    .contains("looks like the harness's own Vilago app"),
                "{name}: {}",
                out.text()
            );
        }
        assert!(c.outbox.pending().unwrap().is_empty(), "queued");
    }

    /// **An app that cannot be read to tell is refused in the turn too**, as
    /// its send would refuse it.
    #[test]
    fn an_app_that_cannot_be_read_is_refused_in_the_turn() {
        let c = ctx(Requester::Owner);
        write(&c, json!({"path":"game.xdc","text":"not a zip"}));
        let out = send(&c, json!({"path":"game.xdc"}));
        assert!(matches!(out, Outcome::Refused { .. }), "{out:?}");
        assert!(out.text().contains("could not be read"), "{}", out.text());
        assert!(c.outbox.pending().unwrap().is_empty(), "queued");
    }

    /// **An app of the agent's own still goes**, by any case of `.xdc`.
    #[test]
    fn an_app_of_its_own_still_goes() {
        let c = ctx(Requester::Owner);
        std::fs::create_dir_all(&c.workspace).unwrap();
        let at = c.workspace.join("game.XDC");
        std::fs::write(&at, vilago_reviewer::card(false).unwrap()).unwrap();
        let out = send(&c, json!({"path":"game.XDC"}));
        assert!(out.text().contains("going to the chat"), "{}", out.text());
        assert_eq!(c.outbox.pending().unwrap().len(), 1);
    }
}

/// **The tests of this file's tools** (#684), moved here from `lib.rs`'s
/// `tests`. Its helpers stay there, shared.
#[cfg(test)]
mod tests {
    use crate::tests::{ctx_in, root};
    use crate::*;
    use serde_json::json;

    /// **A folder that isn't there yet is said as that** (#1279 N10).
    /// MEASURED on base: `list_files` of `inbox/chat` before anything was sent
    /// answered "No such file or directory (os error 2)", four times.
    #[test]
    fn a_missing_folder_is_said_not_an_os_error() {
        let tmp = vilago_core::test_support::scratch("vt-no-inbox-chat");
        let r = Registry::standard();
        let c = ctx_in(&tmp, "j1", "room1", Requester::Owner);
        let room = r.call(
            &c,
            "list_files",
            &json!({"path": "inbox/chat", "shared": true}),
        );
        assert!(!room.is_ok(), "{}", room.text());
        assert!(
            room.text().contains("nothing has been sent in this chat"),
            "{}",
            room.text()
        );
        assert!(!room.text().contains("os error"), "{}", room.text());
        let own = r.call(&c, "list_files", &json!({"path": "inbox/chat"}));
        assert!(own.text().contains("`shared: true`"), "{}", own.text());
        let other = r.call(&c, "list_files", &json!({"path": "no/such"}));
        assert!(
            other.text().contains("no/such doesn't exist yet"),
            "{}",
            other.text()
        );
    }

    /// **A missing top is named** (deploy's review of #1285): with no path,
    /// the folder itself is what isn't there.
    #[test]
    fn a_missing_top_folder_is_named() {
        let tmp = vilago_core::test_support::scratch("vt-no-top");
        let c = ctx_in(&tmp, "j1", "room1", Requester::Owner);
        let _ = std::fs::remove_dir_all(&c.workspace);
        let out = Registry::standard().call(&c, "list_files", &json!({}));
        assert!(!out.is_ok(), "{}", out.text());
        assert!(
            out.text().contains("your own workspace doesn't exist yet"),
            "{}",
            out.text()
        );
    }

    /// **A file too big to read is refused, not read** (#1003). A sparse file
    /// costs no disk, and `read_file` read the whole of one into the harness's
    /// memory to show 20 KB of it: a few gigabytes made an allocation fail,
    /// which ends the process for everybody. One this big is refused, and the
    /// agent told to use `run`.
    #[test]
    fn a_file_too_big_to_read_is_refused_not_read() {
        let tmp = vilago_core::test_support::scratch("vt-too-big");
        let r = Registry::standard();
        let c = ctx_in(&tmp, "j1", "room1", Requester::Owner);
        let f = std::fs::File::create(c.workspace.join("big.log")).unwrap();
        f.set_len(64 << 20).unwrap();
        let read = r.call(&c, "read_file", &json!({"path": "big.log"}));
        let said: String = read.text().chars().take(200).collect();
        assert!(!read.is_ok(), "read whole: {said:?}");
        assert!(said.contains("`run`"), "{said}");
    }

    /// **A link as the LAST name is not followed** (#574). The check resolved
    /// the parent only, so a file that was itself a link out of the workspace
    /// passed it: MEASURED on main, `read_file` returned the contents of a
    /// file outside the workspace. An agent makes such a link with `ln -s`,
    /// which its sandbox allows wherever it can write.
    #[test]
    fn a_link_as_the_last_name_is_not_followed_by_any_file_tool() {
        let tmp = vilago_core::test_support::scratch("vt-leaf-link");
        let r = Registry::standard();
        let c = ctx_in(&tmp, "j1", "room1", Requester::Owner);
        let secret = tmp.join("harness-secret");
        std::fs::write(&secret, "SECRET").unwrap();
        std::os::unix::fs::symlink(&secret, c.workspace.join("leak")).unwrap();

        let read = r.call(&c, "read_file", &json!({"path": "leak"}));
        assert!(!read.is_ok(), "read through a link: {}", read.text());
        assert!(!read.text().contains("SECRET"), "{}", read.text());

        let wrote = r.call(
            &c,
            "write_file",
            &json!({"path": "leak", "text": "OVERWRITTEN"}),
        );
        assert!(!wrote.is_ok(), "wrote through a link: {}", wrote.text());
        assert_eq!(std::fs::read_to_string(&secret).unwrap(), "SECRET");

        let gone = tmp.join("created-through-a-dangling-link");
        std::os::unix::fs::symlink(&gone, c.workspace.join("dangling")).unwrap();
        let wrote = r.call(&c, "write_file", &json!({"path": "dangling", "text": "x"}));
        assert!(!wrote.is_ok(), "{}", wrote.text());
        assert!(
            !gone.exists(),
            "a write followed a dangling link and made its target"
        );

        // Inside the workspace too: the tools never follow a link, and `run`
        // is where an agent reads one, confined.
        std::fs::write(c.workspace.join("real.md"), "mine").unwrap();
        std::os::unix::fs::symlink(c.workspace.join("real.md"), c.workspace.join("alias.md"))
            .unwrap();
        assert!(!r
            .call(&c, "read_file", &json!({"path": "alias.md"}))
            .is_ok());
        assert_eq!(
            r.call(&c, "read_file", &json!({"path": "real.md"})).text(),
            "mine"
        );
    }

    /// **The whole point of the room folder**, and the thing that did not work
    /// before it: j1 writes `parser.go` and j2 reads it.
    #[test]
    fn one_agent_writes_the_room_and_another_reads_it() {
        let tmp = vilago_core::test_support::scratch_root()
            .join(format!("vt-room-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let r = Registry::standard();
        let j1 = ctx_in(&tmp, "j1", "room1", Requester::Owner);
        let j2 = ctx_in(&tmp, "j2", "room1", Requester::Owner);

        assert!(r
            .call(
                &j1,
                "write_file",
                &json!({"path": "src/parser.go", "text": "package parse", "shared": true})
            )
            .is_ok());

        let got = r.call(
            &j2,
            "read_file",
            &json!({"path": "src/parser.go", "shared": true}),
        );
        assert_eq!(got.text(), "package parse", "the room folder is shared");

        // And WITHOUT the flag it is not there, because that is a different
        // place -- the failure mode of the flag is writing where nobody looks,
        // so the two must be genuinely separate.
        assert!(
            !r.call(&j2, "read_file", &json!({"path": "src/parser.go"}))
                .is_ok(),
            "an agent's own workspace is not the room's"
        );

        // A second person in the room reaches it too: the folder is the
        // ROOM's, and refusing it for anyone but the owner would make an agent
        // useless to everybody else there.
        let guest = ctx_in(
            &tmp,
            "j2",
            "room1",
            Requester::Other {
                address: "ann@x".into(),
                party: None,
            },
        );
        assert!(r
            .call(
                &guest,
                "read_file",
                &json!({"path": "src/parser.go", "shared": true})
            )
            .is_ok());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Scratch is per agent even when nobody says so.
    #[test]
    fn a_path_goes_where_it_says_and_the_answer_says_where_it_went() {
        let tmp = vilago_core::test_support::scratch_root()
            .join(format!("vt-tmp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let r = Registry::standard();
        let j1 = ctx_in(&tmp, "j1", "room1", Requester::Owner);
        let j2 = ctx_in(&tmp, "j2", "room1", Requester::Owner);

        // **A path goes where it says, and the answer says where it went.**
        //
        // This used to assert the opposite: `tmp/notes.txt` was rewritten to
        // `tmp/<agent>/notes.txt` so two agents could not collide. MEASURED
        // 2026-09-17, that rewrite cost a work turn -- j1 wrote
        // `tmp/j1euler6/transcript.sh`, was told it had, and could not find it,
        // because `run` starts a shell at the room root and rewrites nothing.
        // The partition was unenforceable from the moment `run` shipped.
        for c in [&j1, &j2] {
            let out = r.call(
                c,
                "write_file",
                &json!({"path": "tmp/notes.txt", "text": "mine", "shared": true}),
            );
            assert!(out.is_ok());
            assert!(
                out.text().contains("tmp/notes.txt"),
                "the answer must name the path that exists: {}",
                out.text()
            );
        }
        let room = room_dir(&tmp, &ConvId("room1".into())).unwrap();
        assert!(
            room.join("tmp/notes.txt").exists(),
            "the path asked for is the path written"
        );
        assert!(
            !room.join("tmp/j1/notes.txt").exists(),
            "and nothing is rewritten underneath the caller"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn an_agent_writes_reads_and_lists_its_own_workspace() {
        let tmp =
            vilago_core::test_support::scratch_root().join(format!("vt-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let r = Registry::standard();
        let ctx = ctx_in(&tmp, "j2", "room1", Requester::Owner);

        assert!(r
            .call(
                &ctx,
                "write_file",
                &json!({"path": "pkg/fib.go", "text": "package main"})
            )
            .is_ok());
        let got = r.call(&ctx, "read_file", &json!({"path": "pkg/fib.go"}));
        assert_eq!(got.text(), "package main");

        let listed = r.call(&ctx, "list_files", &json!({}));
        assert!(listed.text().contains("pkg/"), "{}", listed.text());

        // The refusal reaches the model as a message it can act on, rather
        // than as a crashed turn.
        let out = r.call(&ctx, "read_file", &json!({"path": "../../../etc/passwd"}));
        assert!(!out.is_ok(), "{}", out.text());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// **A long file is cut at a character, never inside one** (#538). The cut
    /// was `&t[..MAX_READ]`, a byte index, and a character that spans byte
    /// 20,000 made it panic: MEASURED with 19,999 ASCII bytes and an `é`.
    #[test]
    fn a_long_file_is_cut_at_a_character_boundary() {
        let tmp = vilago_core::test_support::scratch_root()
            .join(format!("vt-cut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let r = Registry::standard();
        let ctx = ctx_in(&tmp, "j2", "room1", Requester::Owner);
        // `é` is two bytes, at 19,999 and 20,000: MAX_READ falls between them.
        let text = "a".repeat(MAX_READ - 1) + "é" + &"b".repeat(100);
        assert!(
            !text.is_char_boundary(MAX_READ),
            "the fixture must straddle the cut"
        );
        std::fs::write(ctx.workspace.join("long.txt"), &text).unwrap();

        let got = r.call(&ctx, "read_file", &json!({"path": "long.txt"}));

        assert!(got.is_ok(), "{}", got.text());
        let (kept, marker) = got.text().split_once("\n\n[").expect("a marker");
        assert_eq!(kept, "a".repeat(MAX_READ - 1), "cut before the é");
        assert!(
            marker.starts_with(&format!("line 1 is {} bytes", text.len())),
            "the marker gives the line's whole size: {marker}"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// **A non-member reaches its own corner of the room and nothing else.**
    ///
    /// This is the confinement, and it has to be able to fail: with the old
    /// grant -- `.rw` over the room's whole folder, which `run` puts a shell
    /// at the root of -- the read below SUCCEEDS.
    #[test]
    fn a_non_member_cannot_read_what_a_member_wrote_to_the_room() {
        let root = root();
        let conv = ConvId("room1".into());
        // A member leaves something in the room's own folder.
        std::fs::write(
            room_dir(&root, &conv).unwrap().join("src/theirs.rs"),
            "a member's work",
        )
        .unwrap();

        let mut c = ctx_in(&root, "j2", "room1", Requester::Owner);
        c.member_of = Default::default();
        c.room = inbox_dir(&root, &conv, &InstanceKey::new("yuki", "j2")).unwrap();

        let out = Registry::standard().call(
            &c,
            "read_file",
            &json!({"path": "src/theirs.rs", "shared": true}),
        );
        assert!(
            !out.is_ok(),
            "a non-member read a member's file: {}",
            out.text()
        );
        assert!(
            !out.text().contains("a member's work"),
            "and the contents came back anyway: {}",
            out.text()
        );
    }

    /// **A link planted after the inbox is opened changes nothing** (#570):
    /// the turn reaches its inbox through the handle, so a member replacing
    /// `inbox` with a link mid-turn does not redirect a write.
    #[test]
    fn a_link_planted_after_the_inbox_is_opened_redirects_nothing() {
        let root = root();
        let conv = ConvId("room1".into());
        let key = InstanceKey::new("yuki", "j2");
        let folder = turn_folder(&root, &conv, &key, false).unwrap();
        assert!(
            folder.path.starts_with("/proc/self/fd/"),
            "{}",
            folder.path.display()
        );
        let mut c = ctx_in(&root, "j2", "room1", Requester::Owner);
        c.member_of = Default::default();
        c.room = folder.path.clone();
        c.room_pin = folder.pin.clone();

        let room = room_dir(&root, &conv).unwrap();
        let victim = root.join("victim");
        std::fs::create_dir_all(victim.join("yuki-j2")).unwrap();
        std::fs::rename(room.join("inbox"), room.join("inbox.moved")).unwrap();
        std::os::unix::fs::symlink(&victim, room.join("inbox")).unwrap();

        let wrote = Registry::standard().call(
            &c,
            "write_file",
            &json!({"path": "out.md", "text": "mine", "shared": true}),
        );
        assert!(wrote.is_ok(), "{}", wrote.text());
        assert!(
            !victim.join("yuki-j2/out.md").exists(),
            "redirected by the link"
        );
        assert_eq!(
            std::fs::read_to_string(room.join("inbox.moved/yuki-j2/out.md")).unwrap(),
            "mine",
            "it landed in the inbox that was opened"
        );

        // **What a send queues is the real path, not the handle's** (#570):
        // the send runs after the turn, when `/proc/self/fd/N` names whatever
        // that number holds by then.
        let sent =
            Registry::standard().call(&c, "send_file", &json!({"path": "out.md", "shared": true}));
        assert!(sent.is_ok(), "{}", sent.text());
        let queued = c.outbox.pending().unwrap()[0].path.clone();
        assert!(!queued.starts_with("/proc/"), "{queued}");
        assert_eq!(
            std::fs::read_to_string(&queued).unwrap(),
            "mine",
            "the queued path is the inbox's own file"
        );
    }

    /// The other half: what IS in its inbox is readable, or the confinement
    /// would simply be a refusal to work.
    #[test]
    fn a_non_member_reads_what_was_staged_for_it() {
        let root = root();
        let conv = ConvId("room1".into());
        let inbox = inbox_dir(&root, &conv, &InstanceKey::new("yuki", "j2")).unwrap();
        std::fs::create_dir_all(inbox.join("src")).unwrap();
        std::fs::write(inbox.join("src/staged.rs"), "what they need").unwrap();

        let mut c = ctx_in(&root, "j2", "room1", Requester::Owner);
        c.member_of = Default::default();
        c.room = inbox;
        let out = Registry::standard().call(
            &c,
            "read_file",
            &json!({"path": "src/staged.rs", "shared": true}),
        );
        assert!(out.is_ok(), "{}", out.text());
        assert!(out.text().contains("what they need"));
    }

    /// **Both paths to a file staged for a non-member work** (#2192). A member
    /// writes `inbox/<human>-<agent>/brief.md` and tells the agent that path;
    /// the agent's `shared: true` root already is that folder, and the path
    /// looked for `inbox/yuki-j2/inbox/yuki-j2/brief.md`. MEASURED on base:
    /// 17 failed reads and lists in 30 days.
    #[test]
    fn a_non_member_may_name_its_own_inbox_or_leave_it_out() {
        let root = root();
        let conv = ConvId("room1".into());
        let inbox = inbox_dir(&root, &conv, &InstanceKey::new("yuki", "j2")).unwrap();
        std::fs::create_dir_all(inbox.join("src")).unwrap();
        std::fs::write(inbox.join("src/staged.rs"), "what they need").unwrap();
        let mut c = ctx_in(&root, "j2", "room1", Requester::Owner);
        c.member_of = Default::default();
        c.room = inbox.clone();
        let r = Registry::standard();
        for path in [
            "src/staged.rs",
            "inbox/yuki-j2/src/staged.rs",
            "./inbox/yuki-j2/src/staged.rs",
        ] {
            let out = r.call(&c, "read_file", &json!({"path": path, "shared": true}));
            assert!(
                out.is_ok() && out.text().contains("what they need"),
                "{path}: {}",
                out.text()
            );
        }
        // The folder itself, with and without the slash, lists its contents.
        for path in ["inbox/yuki-j2", "inbox/yuki-j2/", "inbox/yuki-j2/src"] {
            let out = r.call(&c, "list_files", &json!({"path": path, "shared": true}));
            assert!(out.is_ok(), "{path}: {}", out.text());
        }
        let out = r.call(
            &c,
            "list_files",
            &json!({"path": "inbox/yuki-j2", "shared": true}),
        );
        assert!(out.text().contains("src"), "{}", out.text());
        // A write through the prefixed path lands in the inbox, not in a copy
        // of the prefix beneath it.
        let out = r.call(
            &c,
            "write_file",
            &json!({"path": "inbox/yuki-j2/out.md", "text": "mine", "shared": true}),
        );
        assert!(out.is_ok(), "{}", out.text());
        assert_eq!(
            std::fs::read_to_string(inbox.join("out.md")).unwrap(),
            "mine"
        );
        assert!(
            !inbox.join("inbox").exists(),
            "the prefix was stripped, not nested"
        );
    }

    /// **Another agent's inbox is still nobody's but its own**: a non-member
    /// naming `inbox/<someone else>/...` is resolved beneath its own root, as
    /// before, and finds nothing.
    #[test]
    fn a_non_member_naming_another_inbox_gets_nothing_new() {
        let root = root();
        let conv = ConvId("room1".into());
        let other = inbox_dir(&root, &conv, &InstanceKey::new("yuki", "j9")).unwrap();
        std::fs::write(other.join("secret.md"), "not for j2").unwrap();
        let inbox = inbox_dir(&root, &conv, &InstanceKey::new("yuki", "j2")).unwrap();
        let mut c = ctx_in(&root, "j2", "room1", Requester::Owner);
        c.member_of = Default::default();
        c.room = inbox;
        let out = Registry::standard().call(
            &c,
            "read_file",
            &json!({"path": "inbox/yuki-j9/secret.md", "shared": true}),
        );
        assert!(
            !out.is_ok() && !out.text().contains("not for j2"),
            "{}",
            out.text()
        );
        // A name that only starts like its own is not its own.
        let out = Registry::standard().call(
            &c,
            "read_file",
            &json!({"path": "inbox/yuki-j2x/secret.md", "shared": true}),
        );
        assert!(!out.is_ok(), "{}", out.text());
    }

    /// **A member is unchanged**: the room's folder is its root, and the path
    /// it already used still works.
    #[test]
    fn a_member_still_reads_an_inbox_by_its_room_path() {
        let root = root();
        let conv = ConvId("room1".into());
        let inbox = inbox_dir(&root, &conv, &InstanceKey::new("yuki", "j2")).unwrap();
        std::fs::write(inbox.join("brief.md"), "the brief").unwrap();
        let c = ctx_in(&root, "j1", "room1", Requester::Owner);
        let out = Registry::standard().call(
            &c,
            "read_file",
            &json!({"path": "inbox/yuki-j2/brief.md", "shared": true}),
        );
        assert!(
            out.is_ok() && out.text().contains("the brief"),
            "{}",
            out.text()
        );
        // A member j2's own prefixed path is the room's, not stripped.
        let mut j2 = ctx_in(&root, "j2", "room1", Requester::Owner);
        j2.member_of = [conv.clone()].into_iter().collect();
        let out = Registry::standard().call(
            &j2,
            "read_file",
            &json!({"path": "brief.md", "shared": true}),
        );
        assert!(
            !out.is_ok(),
            "a member's root is the room's folder: {}",
            out.text()
        );
    }
}

/// **A refusal that cannot find a file says where it is** (#2279). Unu wrote
/// `docs/x.md` with `shared: true` and sent it for review nine times without
/// it, and the refusal never named the flag that would have worked.
#[cfg(test)]
mod where_a_file_is {
    use crate::tests::ctx;
    use crate::*;
    use serde_json::json;

    fn call(c: &ToolCtx, tool: &str, args: Value) -> Outcome {
        Registry::standard().call(c, tool, &args)
    }

    fn in_room(c: &ToolCtx, path: &str) {
        let w = call(
            c,
            "write_file",
            json!({"path": path, "shared": true, "text": "# Ideas\n\nA ship.\n"}),
        );
        assert!(w.is_ok(), "{}", w.text());
    }

    /// A one-to-one: the person's share folder is open, and empty.
    fn with_share(tag: &str) -> ToolCtx {
        let mut c = ctx(Requester::Owner);
        let dir = vilago_core::test_support::scratch(tag);
        std::fs::create_dir_all(&dir).unwrap();
        c.share = Some(dir);
        c
    }

    #[test]
    fn a_room_file_sent_without_shared_names_shared_true() {
        let c = ctx(Requester::Owner);
        in_room(&c, "docs/ideas.md");
        for tool in ["send_for_review", "send_file"] {
            let out = call(&c, tool, json!({"path": "docs/ideas.md"}));
            let t = out.text();
            assert!(!out.is_ok(), "{tool}: {t}");
            assert!(t.contains("this room's folder"), "{tool}: {t}");
            assert!(t.contains("`shared: true`"), "{tool}: {t}");
            assert!(t.contains("docs/ideas.md"), "{tool}: {t}");
        }
        assert!(
            c.outbox.pending().unwrap().is_empty(),
            "nothing is sent for it"
        );
        // And read_file, which found nothing the same way.
        let r = call(&c, "read_file", json!({"path": "docs/ideas.md"}));
        assert!(r.text().contains("`shared: true`"), "{}", r.text());
    }

    #[test]
    fn share_for_shared_says_which_is_which() {
        let c = with_share("where-share");
        in_room(&c, "docs/ideas.md");
        let out = call(
            &c,
            "send_for_review",
            json!({"path": "docs/ideas.md", "share": true}),
        );
        let t = out.text();
        assert!(t.contains("`shared: true`"), "{t}");
        assert!(
            t.contains("`share`") && t.contains("person's share folder"),
            "{t}"
        );
    }

    #[test]
    fn a_workspace_file_asked_for_in_the_room_names_the_workspace() {
        let c = ctx(Requester::Owner);
        call(&c, "write_file", json!({"path": "mine.md", "text": "x"}));
        let out = call(
            &c,
            "send_for_review",
            json!({"path": "mine.md", "shared": true}),
        );
        let t = out.text();
        assert!(t.contains("your own workspace"), "{t}");
        assert!(t.contains("leave out `shared`"), "{t}");
        assert!(
            !t.contains("share folder"),
            "no share folder in a group: {t}"
        );
    }

    #[test]
    fn the_rooms_absolute_path_gives_the_relative_one_and_the_flag() {
        let c = ctx(Requester::Owner);
        in_room(&c, "docs/ideas.md");
        let abs = c.room.join("docs/ideas.md");
        let out = call(
            &c,
            "send_for_review",
            json!({"path": abs.to_string_lossy()}),
        );
        let t = out.text();
        assert!(!out.is_ok(), "{t}");
        assert!(
            t.contains("`docs/ideas.md`") && t.contains("`shared: true`"),
            "{t}"
        );
        assert!(!t.contains("relative to your workspace"), "{t}");
        // The workspace's own, too: the relative path and no flag.
        let ws = c.workspace.join("a/b.md");
        let out = call(&c, "read_file", json!({"path": ws.to_string_lossy()}));
        assert!(out.text().contains("`a/b.md`"), "{}", out.text());
        // Outside every root, today's refusal.
        let out = call(&c, "send_for_review", json!({"path": "/etc/passwd"}));
        assert!(out.text().contains("is an absolute path"), "{}", out.text());
        assert!(c.outbox.pending().unwrap().is_empty());
    }

    #[test]
    fn a_file_in_neither_root_keeps_todays_text() {
        let c = ctx(Requester::Owner);
        let out = call(&c, "send_for_review", json!({"path": "nope.md"}));
        let t = out.text();
        assert!(t.contains("there is no nope.md to send for review"), "{t}");
        assert!(
            t.contains("check `shared` names the place you wrote it"),
            "{t}"
        );
        assert!(!t.contains("It is in"), "{t}");
    }

    #[test]
    fn a_file_in_both_other_roots_is_not_guessed() {
        let c = with_share("where-both");
        in_room(&c, "docs/ideas.md");
        let s = c.share.clone().unwrap();
        std::fs::create_dir_all(s.join("docs")).unwrap();
        std::fs::write(s.join("docs/ideas.md"), "also here").unwrap();
        let out = call(&c, "send_for_review", json!({"path": "docs/ideas.md"}));
        let t = out.text();
        assert!(
            t.contains("check `shared` names the place you wrote it"),
            "{t}"
        );
        assert!(!t.contains("It is in"), "{t}");
    }

    #[test]
    fn a_language_that_is_not_one_leaves_markdown_as_prose() {
        let c = ctx(Requester::Owner);
        call(
            &c,
            "write_file",
            json!({"path": "n.md", "text": "# A\n\nprose\n"}),
        );
        let out = call(
            &c,
            "send_for_review",
            json!({"path": "n.md", "language": "English"}),
        );
        let t = out.text();
        assert!(out.is_ok(), "{t}");
        assert!(t.contains("anchor to paragraphs"), "{t}");
        assert!(t.contains("\"English\" is not a syntax language"), "{t}");
        let p = c.outbox.pending().unwrap();
        assert_eq!(p[0].review.as_ref().unwrap().language, "");
        // A real one still overrides.
        call(&c, "write_file", json!({"path": "x", "text": "print(1)\n"}));
        let out = call(
            &c,
            "send_for_review",
            json!({"path": "x", "language": "Python"}),
        );
        assert!(out.text().contains("anchor to lines"), "{}", out.text());
        let p = c.outbox.pending().unwrap();
        assert_eq!(p[1].review.as_ref().unwrap().language, "Python");
    }
}
