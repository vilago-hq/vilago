//! **Siblings** (#2256 PR 4, D10): an agent's work turns that run at once,
//! and what each is told of, and kept from, the others.
//!
//! - **Its scratch.** Every work turn is told its own, `tmp/<agent>/<row>/`
//!   (`prompt::work_text`), always, so the habit doesn't hang on timing.
//! - **The sibling list** ([`note`]): the agent's other running rows, by id,
//!   title, chat, pointer and scratch, and "Leave their rows to them". A row
//!   in another chat is named only where this chat may read that one, the
//!   crossing rule (#296); otherwise it's counted, and nothing more.
//! - **A sibling's row is refused** (`task_act`, through
//!   `ToolCtx::siblings`, from [`running_beside`]): ending or claiming it
//!   from this turn. A note still goes through.
//! - **The clash note** ([`Clash`]): while two turns of one agent run in one
//!   room, `docs/` is read (path, size, change time) when each starts and
//!   ends, and a file changed while both ran gets a note on both rows. It
//!   can't tell who wrote, so it says "changed". `src/` is git's: one
//!   worktree per row.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use vilago_core::{ConvId, InstanceKey, TaskId};

use super::slots;

/// **Whether `id` is a row's**, not a next step's (`|next <room>`).
fn a_row(id: &TaskId) -> bool {
    !id.0.starts_with("|next ")
}

/// **The rows `key`'s other work turns are running now**: every row the
/// dispatcher has a slot for, but `task`.
pub(crate) fn running_beside(home: &Path, key: &InstanceKey, task: &TaskId) -> Vec<TaskId> {
    slots::running(home)
        .into_iter()
        .filter(|r| &r.agent == key && &r.row != task && a_row(&r.row))
        .map(|r| r.row)
        .collect()
}

/// **A row's scratch**, in its room's folder: `tmp/<agent>/<row>/`.
pub(crate) fn scratch(agent: &str, row: &TaskId) -> String {
    format!("tmp/{agent}/{}/", row.0)
}

/// **A sibling as the list shows it**: its row, where it runs, and the row
/// itself, if the board had it.
pub(crate) struct Sibling<'a> {
    pub(crate) id: &'a TaskId,
    pub(crate) room: &'a ConvId,
    pub(crate) row: Option<&'a vilago_core::Row>,
}

/// **The sibling list** for a turn on a row in `conv` (D10): `None` with no
/// sibling. A sibling in another chat is named only when `others` says
/// this chat may read that one (#296); the rest are counted.
pub(crate) fn listed(
    agent: &str,
    conv: &ConvId,
    siblings: &[Sibling<'_>],
    others: &[vilago_tools::OtherConv],
) -> Option<String> {
    if siblings.is_empty() {
        return None;
    }
    let readable = |room: &ConvId| {
        others
            .iter()
            .any(|o| &o.conv == room && matches!(o.access, vilago_tools::Access::Readable { .. }))
    };
    let mut lines = Vec::new();
    let mut unnamed = 0;
    for s in siblings {
        let here = s.room == conv;
        if !here && !readable(s.room) {
            unnamed += 1;
            continue;
        }
        let title = s
            .row
            .and_then(|r| r.title.as_deref())
            .map(|t| format!(" {:?}", vilago_core::text::one_line(t, 120)))
            .unwrap_or_default();
        let on = s
            .row
            .map(|r| format!(", on {}", r.pointer.0))
            .unwrap_or_default();
        lines.push(format!(
            "- {}{title}, in {}{on}; its scratch is `{}`",
            s.id.0,
            if here { "this chat" } else { "another chat" },
            scratch(agent, s.id)
        ));
    }
    let mut out = String::new();
    if !lines.is_empty() {
        out.push_str("Your other turns are working on these rows now:\n");
        out.push_str(&lines.join("\n"));
        out.push('\n');
    }
    let more = if lines.is_empty() { "" } else { " more" };
    match unnamed {
        0 => {}
        1 => out.push_str(&format!(
            "1{more} of your rows is running in another chat.\n"
        )),
        n => out.push_str(&format!(
            "{n}{more} of your rows are running in other chats.\n"
        )),
    }
    out.push_str("Leave their rows to them. Add a note there if you must.\n");
    Some(out)
}

/// **The sibling list for `key`'s turn on `row` in `conv`**, from what the
/// dispatcher runs and the board says of it (`Sweep::HandOut`).
pub(crate) fn note(
    home: &Path,
    key: &InstanceKey,
    row: &TaskId,
    conv: &ConvId,
    others: &[vilago_tools::OtherConv],
) -> Option<String> {
    let running: Vec<slots::Running> = slots::running(home)
        .into_iter()
        .filter(|r| &r.agent == key && &r.row != row && a_row(&r.row))
        .collect();
    if running.is_empty() {
        return None;
    }
    let rows = vilago_core::Tasks::open(home)
        .and_then(|t| t.sweep(vilago_core::Sweep::HandOut))
        .map(|s| s.rows)
        .unwrap_or_default();
    let siblings: Vec<Sibling<'_>> = running
        .iter()
        .map(|r| Sibling {
            id: &r.row,
            room: &r.room,
            row: rows.iter().find(|x| x.id == r.row),
        })
        .collect();
    listed(&key.agent.0, conv, &siblings, others)
}

/// **What `docs/` held at a moment**: each file by its path there, with its
/// size and change time.
pub(crate) type Snapshot = BTreeMap<String, (u64, i128)>;

/// **`docs/` under `folder`, read** (D10). A file that can't be read is
/// left out; the walk stops at a few thousand files.
pub(crate) fn snapshot(folder: &Path) -> Snapshot {
    const MOST: usize = 5_000;
    let docs = folder.join("docs");
    let mut out = Snapshot::new();
    let mut todo = vec![docs.clone()];
    while let Some(dir) = todo.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            if out.len() >= MOST {
                return out;
            }
            let Ok(meta) = e.metadata() else {
                continue;
            };
            let path = e.path();
            if meta.is_dir() {
                todo.push(path);
            } else if meta.is_file() {
                use std::os::unix::fs::MetadataExt as _;
                let changed =
                    i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec());
                if let Ok(rel) = path.strip_prefix(folder) {
                    out.insert(rel.display().to_string(), (meta.len(), changed));
                }
            }
        }
    }
    out
}

/// **The files that differ** between two snapshots: changed, made or gone.
pub(crate) fn changed(before: &Snapshot, after: &Snapshot) -> Vec<String> {
    let mut out: Vec<String> = after
        .iter()
        .filter(|(p, v)| before.get(*p) != Some(v))
        .map(|(p, _)| p.clone())
        .collect();
    out.extend(before.keys().filter(|p| !after.contains_key(*p)).cloned());
    out.sort();
    out.dedup();
    out
}

/// **The note a changed file gets**, on both rows.
pub(crate) fn clash_note(files: &[String]) -> String {
    let named: Vec<String> = files.iter().map(|f| format!("`{f}`")).collect();
    let which = match named.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => named.join(""),
    };
    format!("{which} changed while two of your turns ran here. Check neither undid the other.")
}

/// One running turn, as the clash watch keeps it: its row, and `docs/` as
/// it was when it started, if a sibling was running here then.
struct Started {
    row: TaskId,
    docs: Option<Snapshot>,
}

/// **The turns running in each room, by agent** (D10), in the order they
/// started: the install's.
#[derive(Default)]
struct Clashes {
    by_room: Mutex<Rooms>,
}

fn clashes(home: &Path) -> &'static Clashes {
    vilago_core::install::Install::of(home).get::<Clashes>()
}

type Rooms = BTreeMap<(InstanceKey, ConvId), Vec<Started>>;

/// **[`Clashes`]' lock, held**: in a test, marked held on this thread, so a
/// walk of `docs/` under it fails there ([`walk`]).
struct Held(std::sync::MutexGuard<'static, Rooms>);

fn lock_rooms(home: &Path) -> Held {
    let guard = clashes(home)
        .by_room
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    #[cfg(test)]
    LOCKED.with(|l| l.set(true));
    Held(guard)
}

impl std::ops::Deref for Held {
    type Target = Rooms;
    fn deref(&self) -> &Rooms {
        &self.0
    }
}

impl std::ops::DerefMut for Held {
    fn deref_mut(&mut self) -> &mut Rooms {
        &mut self.0
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        #[cfg(test)]
        LOCKED.with(|l| l.set(false));
    }
}

#[cfg(test)]
thread_local! {
    static LOCKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// **`docs/` read for the clash watch, never under its lock** (j2's should
/// on #2293): a walk of a big folder there held up every turn's start and
/// end in every room. A test that walks under it fails.
fn walk(folder: &Path) -> Snapshot {
    #[cfg(test)]
    assert!(
        !LOCKED.with(std::cell::Cell::get),
        "docs/ was read under the clash watch's lock"
    );
    snapshot(folder)
}

/// **A work turn watched for clashes in its room's `docs/`** (D10): made
/// when it starts, and read again when it ends, or is dropped.
pub(crate) struct Clash {
    home: PathBuf,
    key: InstanceKey,
    conv: ConvId,
    row: TaskId,
    folder: PathBuf,
    ended: bool,
}

impl Clash {
    /// `key`'s turn on `row` starts in `conv`, whose folder is `folder`.
    /// `docs/` is read now only if another turn of `key`'s runs there.
    pub(crate) fn start(
        home: &Path,
        key: &InstanceKey,
        conv: &ConvId,
        row: &TaskId,
        folder: &Path,
    ) -> Clash {
        let room = (key.clone(), conv.clone());
        // Alone here, it is put down at once, with nothing read. Beside a
        // sibling, `docs/` is read outside the lock (j2's should on #2293),
        // so a big folder doesn't hold up every other room's start and end,
        // and it is put down after.
        let beside = {
            let mut rooms = lock_rooms(home);
            let here = rooms.entry(room.clone()).or_default();
            let beside = !here.is_empty();
            if !beside {
                here.push(Started {
                    row: row.clone(),
                    docs: None,
                });
            }
            beside
        };
        if beside {
            let docs = Some(walk(folder));
            lock_rooms(home).entry(room).or_default().push(Started {
                row: row.clone(),
                docs,
            });
        }
        Clash {
            home: home.to_path_buf(),
            key: key.clone(),
            conv: conv.clone(),
            row: row.clone(),
            folder: folder.to_path_buf(),
            ended: false,
        }
    }

    /// **It ends**: for each turn of its agent's still running here, the
    /// files changed while both ran get the note on both rows. Each pair's
    /// window opened when the later of the two started, and closes now.
    pub(crate) fn end(mut self) {
        self.close();
    }

    fn close(&mut self) {
        if self.ended {
            return;
        }
        self.ended = true;
        // What each pair's window opened on, taken under the lock; `docs/`
        // as it is now is read after it is let go.
        let opened: Vec<(TaskId, Snapshot)> = {
            let mut rooms = lock_rooms(&self.home);
            let room = (self.key.clone(), self.conv.clone());
            let Some(here) = rooms.get_mut(&room) else {
                return;
            };
            let Some(at) = here.iter().position(|s| s.row == self.row) else {
                return;
            };
            let me = here.remove(at);
            let opened = here
                .iter()
                .enumerate()
                .filter_map(|(i, other)| {
                    // The later of the two read `docs/` as it started.
                    let opened = if i < at {
                        me.docs.as_ref()
                    } else {
                        other.docs.as_ref()
                    }?;
                    Some((other.row.clone(), opened.clone()))
                })
                .collect();
            if here.is_empty() {
                rooms.remove(&room);
            }
            opened
        };
        if opened.is_empty() {
            return;
        }
        let now = walk(&self.folder);
        let pairs: Vec<(TaskId, Vec<String>)> = opened
            .into_iter()
            .filter_map(|(other, before)| {
                let files = changed(&before, &now);
                (!files.is_empty()).then_some((other, files))
            })
            .collect();
        let Ok(tasks) = vilago_core::Tasks::open(&self.home) else {
            return;
        };
        for (other, files) in pairs {
            let text = clash_note(&files);
            for id in [&self.row, &other] {
                if let Err(e) = tasks.append(
                    id,
                    &self.conv,
                    None,
                    vilago_core::TaskAct::Noted { text: text.clone() },
                ) {
                    eprintln!(
                        "vilago: a changed file couldn't be noted on {}: {e:#}",
                        id.0
                    );
                }
            }
        }
    }
}

impl Drop for Clash {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vilago_core::{Party, Pointer, Tasks};

    fn other(conv: &str, readable: bool) -> vilago_tools::OtherConv {
        vilago_tools::OtherConv {
            conv: ConvId(conv.into()),
            name: conv.into(),
            direct: false,
            people: vec!["Yuki".into()],
            access: if readable {
                vilago_tools::Access::Readable { cutoff: 0 }
            } else {
                vilago_tools::Access::Refused("Sam wasn't in it".into())
            },
        }
    }

    fn a_row(id: &str, title: &str, pointer: &str) -> vilago_core::Row {
        let mut r = crate::general_tests::fixtures::a_row(id, pointer, vilago_core::State::Claimed);
        r.title = Some(title.into());
        r
    }

    /// **The sibling list keeps the crossing rule** (#296; section 10's test
    /// 11; j2's must 1). A row in this chat is named, with its title,
    /// pointer and scratch; one in another chat this chat may read is named
    /// too; one in a chat it may not read is only counted.
    #[test]
    fn the_sibling_list_names_only_what_this_chat_may_read() {
        let here = ConvId("crew".into());
        let (a, b, c) = (
            a_row("t5", "fix the build", "src/build/"),
            a_row("t7", "draft the plan", "docs/plan.md"),
            a_row("t9", "Sam's secret", "sams/notes.md"),
        );
        let (ra, rb, rc) = (here.clone(), ConvId("family".into()), ConvId("sam".into()));
        let siblings = [
            Sibling {
                id: &a.id,
                room: &ra,
                row: Some(&a),
            },
            Sibling {
                id: &b.id,
                room: &rb,
                row: Some(&b),
            },
            Sibling {
                id: &c.id,
                room: &rc,
                row: Some(&c),
            },
        ];
        let others = [other("family", true), other("sam", false)];
        let said = listed("j8", &here, &siblings, &others).expect("a list");
        assert!(
            said.contains(
                "- t5 \"fix the build\", in this chat, on src/build/; its scratch is `tmp/j8/t5/`"
            ),
            "{said}"
        );
        assert!(
            said.contains("- t7 \"draft the plan\", in another chat, on docs/plan.md; its scratch is `tmp/j8/t7/`"),
            "{said}"
        );
        assert!(!said.contains("t9"), "{said}");
        assert!(!said.contains("secret"), "{said}");
        assert!(!said.contains("sams/notes.md"), "{said}");
        assert!(
            said.contains("1 more of your rows is running in another chat."),
            "{said}"
        );
        assert!(
            said.ends_with("Leave their rows to them. Add a note there if you must.\n"),
            "{said}"
        );
        // Only the unreadable one: counted, and nothing more.
        let alone = listed("j8", &here, &siblings[2..], &others).expect("a count");
        assert_eq!(
            alone,
            "1 of your rows is running in another chat.\n\
             Leave their rows to them. Add a note there if you must.\n"
        );
        // A chat the list of others doesn't hold is unreadable too.
        let unknown = listed("j8", &here, &siblings[1..2], &[]).expect("a count");
        assert!(!unknown.contains("t7"), "{unknown}");
        assert!(listed("j8", &here, &[], &others).is_none());
    }

    /// **A file changed while two turns ran here gets the note on both
    /// rows** (D10, Q8). `early.md` changes while only the first runs, and
    /// isn't named; `shared.md` changes while both run, and is, whichever ends first:
    /// the window opens when the later of the two starts.
    #[test]
    fn a_file_changed_while_two_turns_ran_is_noted_on_both_rows() {
        let home = vilago_core::test_support::scratch("siblings-clash");
        let folder = home.join("room");
        std::fs::create_dir_all(folder.join("docs")).unwrap();
        let key = InstanceKey::new("yuki", "j8");
        let conv = ConvId("crew".into());
        let t = Tasks::open(&home).unwrap();
        let mk = |p: &str| {
            t.create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(Party::Human {
                    human: vilago_core::HumanId("yuki".into()),
                }),
                verb: vilago_core::Verb::Do,
                pointer: Pointer::new(p).unwrap(),
                to: Party::Agent {
                    instance: key.clone(),
                },
                ..Default::default()
            })
            .unwrap()
            .id
        };
        let want = "`docs/shared.md` changed while two of your turns ran here. \
                    Check neither undid the other.";
        let noted = |id: &TaskId| -> Vec<String> {
            t.row(id)
                .unwrap()
                .unwrap()
                .lines(20)
                .iter()
                .map(|n| n.text.clone())
                .collect()
        };
        // The later of the two ends first.
        let (a, b) = (mk("a.md"), mk("b.md"));
        let first = Clash::start(&home, &key, &conv, &a, &folder);
        std::fs::write(folder.join("docs/early.md"), "one").unwrap();
        let second = Clash::start(&home, &key, &conv, &b, &folder);
        std::fs::write(folder.join("docs/shared.md"), "two").unwrap();
        second.end();
        first.end();
        for id in [&a, &b] {
            assert_eq!(noted(id), [want], "{}", id.0);
        }
        // The earlier ends first: the window is still the later one's, so
        // the file changed before it began isn't named.
        let (d, e) = (mk("d.md"), mk("e.md"));
        let first = Clash::start(&home, &key, &conv, &d, &folder);
        std::fs::write(folder.join("docs/early.md"), "early again").unwrap();
        let second = Clash::start(&home, &key, &conv, &e, &folder);
        std::fs::write(folder.join("docs/shared.md"), "three").unwrap();
        first.end();
        second.end();
        for id in [&d, &e] {
            assert_eq!(noted(id), [want], "{}", id.0);
        }
        // One turn alone reads nothing and notes nothing.
        let c = mk("c.md");
        let alone = Clash::start(&home, &key, &conv, &c, &folder);
        std::fs::write(folder.join("docs/shared.md"), "four!").unwrap();
        alone.end();
        assert!(noted(&c).is_empty());
    }

    #[test]
    fn a_notes_files_are_named_in_one_sentence() {
        assert_eq!(
            clash_note(&["docs/a.md".into(), "docs/b.md".into(), "docs/c.md".into()]),
            "`docs/a.md`, `docs/b.md` and `docs/c.md` changed while two of your turns ran \
             here. Check neither undid the other."
        );
    }
}
