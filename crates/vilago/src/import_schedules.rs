//! **A `.schedules.yaml` sent into a chat imports its jobs there** (#874):
//! how a person brings scheduled jobs over from n-way, which exports
//! dc-claude-channel's format and imported it the same way.
//!
//! Answered by the harness, with no turn, like the other things a person asks
//! for by name ([`crate::renewal::on_message`]): importing is the person
//! setting up their own schedules, and an agent is not asked to retype them.
//!
//! - **Only the agent's own person**, matched on the signing key, as
//!   `schedule_job` is `OwnerOnly`: an agent can send files, and a file from
//!   anybody else would hand out the scheduling an agent is refused.
//! - **Bound to the chat it arrived in**, whatever the export says.
//! - **On the person's clock** (#825): with no zone stored, a file holding a
//!   time of day imports nothing and asks for the zone, as `schedule_job` does.
//! - **Twice is twice**: the format has no job id, so a second send adds a
//!   second set. Said in the answer.

use crate::dc::{Context, Message};
use anyhow::{Context as _, Result};
use std::path::Path;
use vilago_core::{ConvId, HumanId};

/// The largest file read. A file of 8000-character prompts at this size holds
/// over a hundred jobs.
const MAX_FILE: u64 = 1 << 20;

/// Whether `name` is a schedules export, by its name as n-way recognises it.
pub(crate) fn is_a_schedules_file(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.ends_with(".schedules.yaml") || n.ends_with(".schedules.yml")
}

/// Import the file attached to `msg` into `conv` for `owner`, and say what
/// happened, for the chat.
pub(crate) async fn import(
    home: &Path,
    agent: &Context,
    msg: &Message,
    conv: &ConvId,
    owner: &HumanId,
) -> String {
    match import_inner(home, agent, msg, conv, owner).await {
        Ok(said) => said,
        Err(e) => {
            eprintln!(
                "vilago: a schedules file in {} did not import: {e:#}",
                conv.0
            );
            format!("That schedules file did not import: {e:#}. Nothing was added.")
        }
    }
}

async fn import_inner(
    home: &Path,
    agent: &Context,
    msg: &Message,
    conv: &ConvId,
    owner: &HumanId,
) -> Result<String> {
    let path = msg
        .get_file(agent)
        .context("its file is not on this account yet")?;
    let len = std::fs::metadata(&path)
        .with_context(|| format!("reading {}", path.display()))?
        .len();
    if len > MAX_FILE {
        anyhow::bail!("it is {len} bytes, over the {MAX_FILE} this reads");
    }
    let text = std::fs::read_to_string(&path).context("it is not text")?;
    let now = vilago_core::now();
    let file = vilago_core::portable::parse(&text, now)?;
    add(home, conv, owner, file, now)
}

/// The jobs in `file`, added to `conv` for `owner`, and the answer. Split from
/// the reading so it is tested without dc-core.
pub(crate) fn add(
    home: &Path,
    conv: &ConvId,
    owner: &HumanId,
    file: vilago_core::portable::Portable,
    now: u64,
) -> Result<String> {
    let wall = vilago_core::Zones::open(home).wall_of(owner);
    if wall == vilago_core::Wall::Machine
        && file
            .entries
            .iter()
            .any(|e| vilago_core::pins_a_wall_time(&e.cron))
    {
        return Ok(format!(
            "Nothing was imported: these jobs run at times of day, and I do not know what \
             time zone {} is in. Tell me (\"I'm in America/Los_Angeles\"), then send the file \
             again.",
            owner.0
        ));
    }
    let store = vilago_core::Schedules::open(home)?;
    let mut lines = Vec::new();
    let mut passed = 0;
    for e in file.entries {
        let parsed = vilago_core::parse_cron(&e.cron)?;
        let next = wall.next_match(&parsed, now);
        let fire_at = if e.recurring {
            None
        } else {
            match next {
                Some(t) => Some(t),
                None => {
                    passed += 1;
                    continue;
                }
            }
        };
        let s = store.create(
            conv.clone(),
            e.cron.clone(),
            e.prompt.clone(),
            e.recurring,
            owner.clone(),
            e.expires_at,
            fire_at,
            // n-way's format has no such field: an imported job rings nobody
            // until its person sets it up again saying so (#935 1b).
            false,
            now,
        )?;
        let first: String = e
            .prompt
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(60)
            .collect();
        lines.push(format!(
            "{}  {}  {}  next {}  \u{201c}{first}\u{201d}",
            s.id.0,
            if e.recurring { "recurring" } else { "one-shot" },
            e.cron,
            next.map(|t| wall.rfc3339(t))
                .unwrap_or_else(|| "never".into()),
        ));
    }
    let mut said = format!(
        "Imported {} scheduled job(s) into this chat:\n{}",
        lines.len(),
        lines.join("\n")
    );
    if file.skipped_expired > 0 {
        said.push_str(&format!(
            "\n{} had already expired and were left out.",
            file.skipped_expired
        ));
    }
    if passed > 0 {
        said.push_str(&format!(
            "\n{passed} one-shot(s) had no time left to fire and were left out."
        ));
    }
    said.push_str(
        "\nSending the same file again adds them a second time; ask me to list the \
         schedules here if you are unsure, and to delete one by its id.",
    );
    println!(
        "vilago: imported {} schedule(s) into {} for {}",
        lines.len(),
        conv.0,
        owner.0
    );
    Ok(said)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(crons: &[(&str, bool)]) -> vilago_core::portable::Portable {
        vilago_core::portable::Portable {
            entries: crons
                .iter()
                .map(|(c, r)| vilago_core::portable::Entry {
                    cron: c.to_string(),
                    prompt: format!("do the {c} thing"),
                    recurring: *r,
                    expires_at: None,
                })
                .collect(),
            skipped_expired: 1,
        }
    }

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    #[test]
    fn a_schedules_file_is_known_by_its_name() {
        assert!(is_a_schedules_file("ai-ia.schedules.yaml"));
        assert!(is_a_schedules_file("X.SCHEDULES.YML"));
        assert!(!is_a_schedules_file("schedules.yaml.txt"));
        assert!(!is_a_schedules_file("notes.yaml"));
    }

    /// **Bound to this chat, as the owner's, on the owner's clock**, with an
    /// expired entry counted.
    #[test]
    fn jobs_are_added_to_this_chat_on_the_owners_clock() {
        let home = vilago_core::test_support::scratch("import-schedules");
        vilago_core::Zones::open(&home)
            .set(&yuki(), "Asia/Kolkata", 0)
            .unwrap();
        let conv = ConvId("grp-ai-ia".into());
        let now = vilago_core::now();
        let said = add(
            &home,
            &conv,
            &yuki(),
            file(&[("30 7 * * *", true), ("0 21 * * 1-5", true)]),
            now,
        )
        .unwrap();
        assert!(said.starts_with("Imported 2 scheduled job(s)"), "{said}");
        assert!(said.contains("T07:30:00+05:30"), "{said}");
        assert!(said.contains("1 had already expired"), "{said}");
        let live = vilago_core::Schedules::open(&home)
            .unwrap()
            .live(now)
            .unwrap();
        assert_eq!(live.len(), 2);
        assert!(live
            .iter()
            .all(|s| s.conv == conv && s.created_by == yuki()));
    }

    /// **No zone: a time of day imports nothing**, as `schedule_job` refuses it.
    #[test]
    fn with_no_zone_a_time_of_day_imports_nothing() {
        let home = vilago_core::test_support::scratch("import-schedules-nozone");
        let said = add(
            &home,
            &ConvId("g".into()),
            &yuki(),
            file(&[("0 7 * * *", true)]),
            vilago_core::now(),
        )
        .unwrap();
        assert!(said.starts_with("Nothing was imported"), "{said}");
        assert!(vilago_core::Schedules::open(&home)
            .unwrap()
            .live(0)
            .unwrap()
            .is_empty());
    }
}

/// **The whole way in, on hermetic dc-core accounts**: Yuki sends a
/// `.schedules.yaml` -- written as the n-way exporter writes it, prompts
/// JSON-quoted -- into his one-to-one, the walk takes it with no turn, the
/// jobs land in that chat as his, on his clock, and he is told.
#[cfg(test)]
mod sent_into_a_chat {
    use crate::hermetic::Install;
    use deltachat::message::{Message, Viewtype};

    const EXPORTED: &str = "version: 1\nexported_at: \"2026-10-06T08:00:00Z\"\nschedules:\n  \
        - cron: \"0 7 * * *\"\n    prompt: \"Good morning, Yuki!\\nSay \\\"hi\\\".\"\n    recurring: true\n  \
        - cron: \"0 17 * * 5\"\n    prompt: \"Search my email for receipts.\"\n    recurring: true\n";

    #[tokio::test(flavor = "multi_thread")]
    async fn a_schedules_file_yuki_sends_is_imported_into_that_chat() {
        let i = Install::new("import-schedules-dm", &[("yuki", &["is1"])]).await;
        let yuki = vilago_core::HumanId("yuki".into());
        vilago_core::Zones::open(&i.home)
            .set(&yuki, "America/Los_Angeles", 0)
            .unwrap();
        let dm = i.one_to_one("yuki", "is1").await;
        let mut m = Message::new(Viewtype::File);
        m.set_file_from_bytes(
            i.person("yuki"),
            "yuki-j1.schedules.yaml",
            EXPORTED.as_bytes(),
            None,
        )
        .unwrap();
        deltachat::chat::send_msg(i.person("yuki"), dm, &mut m)
            .await
            .unwrap();
        let arrived = i.deliver().await;
        i.walk(&arrived).await;

        let now = vilago_core::now();
        let live = vilago_core::Schedules::open(&i.home)
            .unwrap()
            .live(now)
            .unwrap();
        assert_eq!(live.len(), 2, "{live:?}");
        let seat = crate::rooms::seat_of(&i.st.registry, &i.agent("is1").0.key()).unwrap();
        assert!(live.iter().all(|s| s.conv == seat && s.created_by == yuki));
        assert_eq!(live[0].prompt, "Good morning, Yuki!\nSay \"hi\".");

        i.deliver().await;
        let said = i.texts("yuki", dm).await;
        assert!(
            said.iter()
                .any(|t| t.starts_with("Imported 2 scheduled job(s)")),
            "{said:?}"
        );
    }
}
