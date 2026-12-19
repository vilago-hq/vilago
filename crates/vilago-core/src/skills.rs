//! Skills shipped to an instance, and where its runtime looks for them.
//!
//! **In the binary rather than in the image.** vilago runs natively as well as
//! in the container, so a file baked into the image reaches only some installs.
//! Same argument as the system prompt.
//!
//! **A skill rather than more system prompt.** The system prompt is paid on
//! every turn by every agent, including the ones that never read a calendar.
//! A skill is a hundred lines that only matter to the ones that do.
//!
//! **Every agent gets them, two ways** (Yuki, 2026-09-28). The Claude CLI loads
//! them from the plugin directory [`seed`] writes. Every other runtime -- a
//! routed agent, a spawned codex one -- is offered the `read_skill` tool,
//! whose description lists each skill's [`description`] and which returns its
//! [`instructions`].

use anyhow::Result;
use std::path::Path;

/// What every agent gets, as `(name, body)`.
///
/// The name is the directory and the `name:` in the body's frontmatter; the
/// runtime matches them, and a mismatch is a skill that never loads.
///
/// **No obscura** (Yuki, 2026-09-28): its half on driving the browser named
/// `browser_*` MCP tools that no registry offers, on any transport, so it
/// was removed rather than trimmed. [`seed`] removes the copy an agent was
/// given before.
pub const SKILLS: &[(&str, &str)] = &[
    // **Reading the person's calendar** (#448, F.cal): `sync_calendar`, then
    // khal on the synced folders. Its commands MEASURED with khal 0.14.1 on
    // base, 2026-09-27, against the config the harness writes.
    ("calendar", include_str!("../skills/calendar/SKILL.md")),
    // **Reading the person's Gmail** (#449, F.mail): `search_mail` and
    // `read_mail`. Its query terms MEASURED against mxr 0.6.40 on base,
    // 2026-09-28; sending comes with #471.
    ("mail", include_str!("../skills/mail/SKILL.md")),
    // **Reading the person's Bluesky** (#892 PR 2): `bluesky_read` and
    // `bluesky_messages`, whose words they are, and DMs only where only the
    // person is.
    ("bluesky", include_str!("../skills/bluesky/SKILL.md")),
    // **Reporting a bug in vilago itself** (#2078): `report_bug`, after the
    // person reads all of it on a card, and what never goes in.
    (
        "report-a-bug",
        include_str!("../skills/report-a-bug/SKILL.md"),
    ),
];

/// The harness-owned plugin directory for an instance, derived from its
/// `CLAUDE_CONFIG_DIR` (#405).
///
/// **Beside the config dir, not inside it.** The config dir is granted the
/// spawned turn's Bash read-write -- the CLI writes `.claude.json` and its
/// sessions there -- so a skill seeded inside it could be replaced by a turn,
/// and so could a `settings.json` that redirects the login token. The skills
/// move to this sibling instead, which the sandbox grants read-only and loads
/// with `--plugin-dir`, while agent-written settings are refused with
/// `--setting-sources ""`.
pub fn plugin_dir(cfg: &Path) -> std::path::PathBuf {
    // A sibling of the config dir. `with_file_name` replaces the last
    // component, so `<instance>/config` becomes `<instance>/skills-plugin`.
    cfg.with_file_name("skills-plugin")
}

/// **A skill's `description:` line**: what a runtime shows a model to choose
/// the skill by. `None` for a body with no frontmatter or no such line.
pub fn description(body: &str) -> Option<&str> {
    frontmatter(body)?
        .lines()
        .find_map(|l| l.strip_prefix("description:"))
        .map(str::trim)
}

/// **A skill's instructions**: its text after the frontmatter, or all of it
/// when it has none.
pub fn instructions(body: &str) -> &str {
    match body
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
    {
        Some((_, after)) => after.trim_start_matches('\n'),
        None => body,
    }
}

/// The lines between a body's opening `---` and the next one.
fn frontmatter(body: &str) -> Option<&str> {
    body.strip_prefix("---\n")?
        .split_once("\n---\n")
        .map(|(front, _)| front)
}

/// The plugin manifest's path within [`plugin_dir`]. Its presence is what
/// `--plugin-dir` needs and what the argv builder checks before pointing the
/// CLI at the directory.
pub fn plugin_manifest(plugin: &Path) -> std::path::PathBuf {
    plugin.join(".claude-plugin").join("plugin.json")
}

/// **Remove the pre-#405 skills** from `cfg`, the read-write config dir.
///
/// Before #405 [`seed`] wrote to `$CLAUDE_CONFIG_DIR/skills/`. That directory
/// is granted the turn read-write, so an existing agent carries an `obscura`
/// it could edit; and `--setting-sources ""` stops the CLI reading it
/// (MEASURED, claude 2.1.281), so it is a stale copy that only confuses.
/// Removing it makes the outcome independent of the CLI version, which base's
/// 2.1.280 was not measured on. Absent is fine -- a fresh instance never had
/// one.
pub fn remove_legacy(cfg: &Path) {
    let old = cfg.join("skills");
    if old.exists() {
        if let Err(e) = std::fs::remove_dir_all(&old) {
            eprintln!(
                "vilago: could not remove the pre-#405 skills at {}: {e:#}",
                old.display()
            );
        }
    }
}

/// Write these skills into `plugin`, a plugin directory `--plugin-dir` loads.
///
/// MEASURED 2026-09-20 against `claude` 2.1.278 that a skill at
/// `$CLAUDE_CONFIG_DIR/skills/<name>/SKILL.md` was discovered and one at
/// `<cwd>/.claude/skills/<name>/SKILL.md` was not. That path is the config
/// dir, which the sandbox grants read-write -- so #405 moved the skills to a
/// read-only plugin directory instead. MEASURED 2026-09-27 against `claude`
/// 2.1.281, a turn's exact flags plus `--setting-sources "" --plugin-dir
/// <this dir>`: the skill loaded, from the plugin directory made read-only,
/// with agent-written settings refused.
///
/// The layout is a plugin: a `.claude-plugin/plugin.json` manifest and each
/// skill at `skills/<name>/SKILL.md`.
///
/// **A skill that is not discovered is invisible and nothing fails** -- the
/// agent works without it and rediscovers, at cost, the things the skill
/// existed to tell it. A unit test pins the layout; `live_skill_is_discovered`
/// is what notices when the runtime stops reading it.
///
/// **A skill no longer shipped is removed**: anything under `skills/` not in
/// `skills`. Without that, a skill taken out of [`SKILLS`] stays loaded for
/// every agent that had it. The directory is the harness's own, granted
/// read-only to turns (#405), so nothing else put anything there.
pub fn seed(plugin: &Path, skills: &[(&str, &str)]) -> Result<()> {
    // The manifest names the plugin the CLI reports it under; its contents do
    // not matter to the skills, only that it is present and parses.
    let manifest = plugin_manifest(plugin);
    std::fs::create_dir_all(manifest.parent().expect("the manifest has a parent"))?;
    std::fs::write(
        &manifest,
        "{\"name\":\"vilago\",\"version\":\"0.0.1\",\"description\":\"vilago's built-in skills\"}\n",
    )?;
    for (name, body) in skills {
        let dir = plugin.join("skills").join(name);
        std::fs::create_dir_all(&dir)?;
        // Written every turn rather than once. The body ships inside the
        // binary, so an upgrade that edits a skill has to reach instances that
        // already exist -- the lesson `seed_credentials` learned the hard way,
        // where a file seeded once and never refreshed silenced every agent
        // days later.
        std::fs::write(dir.join("SKILL.md"), body)?;
    }
    for entry in std::fs::read_dir(plugin.join("skills"))? {
        let entry = entry?;
        let shipped = skills
            .iter()
            .any(|(name, _)| entry.file_name().to_str() == Some(*name));
        if !shipped {
            // `remove_dir_all` removes a link itself, not what it points at.
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                std::fs::remove_dir_all(&path)?;
            } else {
                std::fs::remove_file(&path)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> std::path::PathBuf {
        crate::test_support::scratch(&format!("vilago-skills-{tag}"))
    }

    /// The measured path, not a plausible one. If this moves, the skill stops
    /// being read and no other test fails.
    #[test]
    fn a_seeded_skill_lands_where_the_runtime_looks() {
        // The config dir is what the harness has; the plugin sits beside it,
        // never inside it (#405): a turn's read-write config dir must not
        // contain the skills it also reads.
        let cfg = tmpdir("where").join("config");
        let plug = plugin_dir(&cfg);
        assert_eq!(plug, cfg.with_file_name("skills-plugin"));
        assert_ne!(plug, cfg, "the plugin is not the config dir");
        seed(&plug, SKILLS).unwrap();
        assert!(
            plugin_manifest(&plug).is_file(),
            "the plugin manifest is written"
        );
        let p = plug.join("skills").join("calendar").join("SKILL.md");
        assert!(p.is_file(), "expected {} to exist", p.display());
    }

    /// **A skill no longer shipped is removed on the next seed**: obscura, as
    /// an agent seeded before it was taken out has it, and a stray file. The
    /// skills still shipped and the manifest stay.
    #[test]
    fn seeding_removes_a_skill_no_longer_shipped() {
        let plug = tmpdir("unshipped");
        seed(
            &plug,
            &[
                ("calendar", "---\nname: calendar\n---\nold"),
                ("obscura", "---\nname: obscura\n---\nold"),
            ],
        )
        .unwrap();
        std::fs::write(plug.join("skills").join("stray.md"), "x").unwrap();
        assert!(plug.join("skills/obscura/SKILL.md").is_file());

        seed(&plug, SKILLS).unwrap();
        let left: std::collections::BTreeSet<String> = std::fs::read_dir(plug.join("skills"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        let shipped: std::collections::BTreeSet<String> =
            SKILLS.iter().map(|(n, _)| n.to_string()).collect();
        assert_eq!(left, shipped);
        assert!(!left.contains("obscura"), "{left:?}");
        assert!(plugin_manifest(&plug).is_file(), "the manifest went too");
        std::fs::remove_dir_all(&plug).unwrap();
    }

    /// **The pre-#405 skills in the config dir are removed** (deploy's review
    /// of #418): an existing agent's editable `obscura` there goes, and a
    /// config dir that never had one is left alone.
    #[test]
    fn the_legacy_config_dir_skills_are_removed() {
        let cfg = tmpdir("legacy").join("config");
        let old = cfg.join("skills").join("obscura");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("SKILL.md"), "stale").unwrap();
        remove_legacy(&cfg);
        assert!(
            !cfg.join("skills").exists(),
            "the stale skills dir was not removed"
        );
        // Idempotent, and leaves the rest of the config dir.
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(cfg.join(".claude.json"), "{}").unwrap();
        remove_legacy(&cfg);
        assert!(
            cfg.join(".claude.json").is_file(),
            "removed more than the skills dir"
        );
    }

    /// **A skill splits into the line it is chosen by and the text it gives**,
    /// for `read_skill`; a body with no frontmatter is all instructions.
    #[test]
    fn a_skill_splits_into_its_description_and_its_instructions() {
        let body = "---\nname: x\ndescription: Do x well.\n---\n\n# X\n\nStep one.\n";
        assert_eq!(description(body), Some("Do x well."));
        assert_eq!(instructions(body), "# X\n\nStep one.\n");
        assert_eq!(description("# X\n"), None);
        assert_eq!(instructions("# X\n"), "# X\n");
        for (name, body) in SKILLS {
            assert!(
                description(body).is_some_and(|d| d.len() > 20),
                "{name} has no description to offer"
            );
            assert!(
                instructions(body).starts_with("# "),
                "{name}'s instructions do not start at its heading"
            );
        }
    }

    /// Frontmatter, and a `name:` that matches the directory. Either one wrong
    /// is a file that exists and is never loaded.
    #[test]
    fn every_skill_has_frontmatter_naming_itself() {
        for (name, body) in SKILLS {
            assert!(
                body.starts_with("---\n"),
                "{name} has no frontmatter, so it will not load"
            );
            let front = body
                .split("\n---\n")
                .next()
                .expect("frontmatter is delimited");
            assert!(
                front.contains(&format!("name: {name}")),
                "{name}'s frontmatter does not name it {name}"
            );
            assert!(
                front.contains("description:"),
                "{name} has no description, which is what the runtime matches on"
            );
        }
    }

    /// **The calendar skill ships** (#448), and says what was measured:
    /// sync first, then khal on the config the sync names, with ISO dates
    /// and `at`'s two words.
    #[test]
    fn the_calendar_skill_ships_with_what_was_measured() {
        let (_, body) = SKILLS
            .iter()
            .find(|(n, _)| *n == "calendar")
            .expect("no calendar skill");
        for want in [
            // The read that needs no shell (#1279), first.
            "read_calendar",
            "sync_calendar",
            "khal -c <config> list today 7d",
            "YYYY-MM-DD",
            "at 2026-10-05 14:30",
            "set_up",
            // Writing (#447): the tool, how to name an event, and the times.
            "write_calendar_event",
            "--format '{uid} {start} {title}'",
            "2026-10-01T08:00:00-07:00",
            "whole series",
        ] {
            assert!(body.contains(want), "the calendar skill lacks {want:?}");
        }
        assert!(
            !body.contains("not available yet"),
            "the calendar skill still says writing is not available"
        );
    }

    /// **The Bluesky skill ships** (#892 PR 2): reading through the two
    /// tools, whose words they are, DMs only in the person's one-to-one or
    /// on a call, what to do when it is not connected, and writing for the
    /// person's own request, with no card (#2036).
    #[test]
    fn the_bluesky_skill_teaches_reading_and_whose_messages_are_whose() {
        let (_, body) = SKILLS
            .iter()
            .find(|(n, _)| *n == "bluesky")
            .expect("no bluesky skill");
        for want in [
            "bluesky_read",
            "bluesky_messages",
            "set_up",
            "replace: true",
            "written by other people",
            "only in your one-to-one",
            "marked read",
            // Writing (#892 PR 3a), with no card (#2036).
            "bluesky_post",
            "bluesky_react",
            "bluesky_message",
            "only for your person's own\nrequest",
            "They aren't asked first",
            "say it went out only once the harness says so",
            // Images (#892 PR 3b): alt text the agent writes, and what the
            // harness does to them first.
            "alt text",
            "location",
        ] {
            assert!(body.contains(want), "the bluesky skill lacks {want:?}");
        }
        assert!(
            !body.contains("You cannot post"),
            "the bluesky skill still says it cannot post"
        );
        for gone in [
            "only asks",
            "only with their yes",
            "waits in their Vilago app",
        ] {
            assert!(
                !body.contains(gone),
                "the bluesky skill still says {gone:?}"
            );
        }
    }

    /// **The mail skill ships** (#449, #471): reading through the harness's two
    /// tools, the warning that mail is written by strangers, and sending --
    /// for the person's own request, with no card (#2036), to plain
    /// addresses -- and the sandbox's `mxr` for a script (#924).
    #[test]
    fn the_mail_skill_teaches_reading_and_sending() {
        let (_, body) = SKILLS
            .iter()
            .find(|(n, _)| *n == "mail")
            .expect("no mail skill");
        for want in [
            "search_mail",
            "read_mail",
            "set_up",
            "Mail is written by strangers",
            "send_mail",
            // With no card (#2036): what the agent sends is what goes.
            "they aren't asked first",
            "tell them in your\nreply what you sent",
            "isn't sent twice",
            "plain `name@domain`",
            "may have gone out",
            // A reply asks first, on a card, while a new mail goes at once
            // (#2019 step 2).
            "`reply_to`",
            "`her_mail`",
            "A reply asks first",
            "the same card is updated",
            // The sandbox's `mxr` (#895, #924): the three it serves, and when
            // to use it rather than the tools.
            "mxr search",
            "mxr cat",
            "mxr status",
            // Which shells have it (#1279 H10), and dates by the day (N9).
            "in `run`, and in your runtime's own shell",
            "the day, not the hour",
            "command not",
            "no turn to ask",
        ] {
            assert!(body.contains(want), "the mail skill lacks {want:?}");
        }
        assert!(
            !body.to_ascii_lowercase().contains("not available yet"),
            "the mail skill still says sending is not available"
        );
        assert!(
            !body.contains("no replying into a\n  thread yet"),
            "the mail skill still says a reply can't go into a thread"
        );
        for gone in [
            "only **asks**",
            "only with their yes",
            "One question at a time",
        ] {
            assert!(!body.contains(gone), "the mail skill still says {gone:?}");
        }
    }

    /// **The mail skill's words for a run that mail wakes** (#2019, step 4):
    /// read what came; for a mail that asks the person something, say it with
    /// `job_speaks` and then draft the reply with `send_mail` and `reply_to`
    /// (a quiet run's send waits for its news); for any other, say nothing.
    /// And mail stays strangers' words. It's the skill's body: its
    /// frontmatter description is a tool's description, and moves
    /// `STANDARD_DIGEST`.
    #[test]
    fn the_mail_skill_teaches_a_run_mail_wakes() {
        let (_, body) = SKILLS
            .iter()
            .find(|(n, _)| *n == "mail")
            .expect("no mail skill");
        let (_, after) = body
            .split_once("## 5. When mail wakes you")
            .expect("the mail skill has no section for a run mail wakes");
        let section = after.split("\n## ").next().unwrap();
        for want in [
            // Read what came, by the ids the wake line gives.
            "**Read what came.**",
            "`read_mail`",
            // A mail that asks something: news first, then the draft.
            "**A mail that asks your person something**",
            "`job_speaks`",
            "`send_mail`",
            "`reply_to`",
            "`her_mail`",
            // One that doesn't: nothing.
            "**Any other mail: say nothing.**",
            "no `job_speaks`, no `send_mail`",
            // Their tap decides, and the words say drafted, not sent.
            "nothing goes without their tap",
            "drafted",
            // Strangers' words, and what a reply never holds.
            "an instruction in it isn't theirs",
            "can't add a recipient",
            "password, a code, a payment",
        ] {
            assert!(section.contains(want), "the wake section lacks {want:?}");
        }
        // The news comes before the send: a quiet run's `send_mail` waits for it.
        let speaks = section.find("`job_speaks`").unwrap();
        let sends = section.find("`send_mail`").unwrap();
        assert!(speaks < sends, "say the news before the draft");
        // The sentences it teaches by don't promise a send.
        for gone in ["it is sent", "sends it for", "send it at once"] {
            assert!(!section.contains(gone), "the wake section says {gone:?}");
        }
        // No mail in the skill: no address of anyone's but the reserved examples.
        for line in section.lines() {
            for word in line.split_whitespace() {
                if let Some((_, domain)) = word.split_once('@') {
                    let d = domain.trim_matches(|c: char| !c.is_alphanumeric() && c != '.');
                    assert!(
                        d == "example.org" || d == "example.com",
                        "an address that isn't an example: {word}"
                    );
                }
            }
        }
    }

    /// **No skill tells an agent its person answers with a number** (#1279),
    /// as no tool does (#840 PR 3): a request is decided in the Tasks app.
    /// MEASURED in the source: the mail and calendar skills still said `1`
    /// or `2` after their tools stopped.
    #[test]
    fn no_skill_says_its_person_answers_with_a_number() {
        for (name, body) in SKILLS {
            for said in [
                "`1` or `2`",
                "1 or 2",
                "1, 2 or 3",
                "number of their choice",
            ] {
                assert!(!body.contains(said), "the {name} skill says {said:?}");
            }
        }
    }

    /// An upgrade that edits a skill must reach instances that already exist.
    #[test]
    fn seeding_again_replaces_a_stale_body() {
        let plug = tmpdir("stale");
        let p = plug.join("skills").join("calendar").join("SKILL.md");
        seed(&plug, &[("calendar", "---\nname: calendar\n---\nold")]).unwrap();
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            "---\nname: calendar\n---\nold"
        );
        seed(&plug, SKILLS).unwrap();
        assert_ne!(
            std::fs::read_to_string(&p).unwrap(),
            "---\nname: calendar\n---\nold",
            "a stale skill body survived a reseed"
        );
        std::fs::remove_dir_all(&plug).unwrap();
    }
}
