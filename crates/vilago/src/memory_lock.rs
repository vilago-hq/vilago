//! **One task at a time writes an agent's own notes** (#2256 PR 7; the
//! owner, 22 Dec 2026: a lock, not a copy per turn and a merge).
//!
//! Claude Code keeps one auto-memory folder per agent, `MEMORY.md` and the
//! notes it points to, in the agent's config. Every turn of the agent where
//! [`crate::turn_spawned::memory_here`] has it on reads and writes it. With
//! up to [`crate::work::slots::AT_ONCE`] tasks of one agent running at once,
//! two of them could change it together, and one could lose the other's
//! change.
//!
//! **The lock:** a task's turn ([`takes_the_lock`]) takes its agent's lock
//! when its CLI's environment is made ([`for_a_task`]), and holds it until
//! the turn ends, however it ends: it goes with the turn's other guards.
//! **A task's turn that finds it held runs with auto memory off**, as an
//! envoy's turns do. It doesn't wait, so tasks still run at once. `remember`
//! and `recall`, the harness's own memory, are the same for both.
//!
//! **A chat reply takes no lock and keeps memory, as before.** A reply
//! usually starts the task it raised while it is still finishing. Holding the
//! lock, it would turn memory off for most tasks started from a chat. And a
//! task holding the lock for hours would turn it off for every reply in the
//! person's chat. So a reply and one task can still both write, as two chats
//! of one agent could before (the CLI's own changed-since-read check narrows
//! that). Two or three tasks can't.
//!
//! **Not a file:** the lock is in the install's state. A restart ends every
//! turn, and frees the lock with them.

use crate::turn_types::Phase;
use std::path::Path;
use vilago_core::InstanceKey;

/// **A turn's hold on its agent's notes**, released when it's dropped.
pub(crate) struct MemoryLock {
    _held: vilago_core::held::KeyGuard<InstanceKey>,
}

/// **This module's state, the install's**: one lock per agent.
#[derive(Default)]
struct MemoryLocks {
    held: vilago_core::held::KeyedLocks<InstanceKey>,
}

fn locks(home: &Path) -> &'static vilago_core::held::KeyedLocks<InstanceKey> {
    &vilago_core::install::Install::of(home)
        .get::<MemoryLocks>()
        .held
}

/// **Whether a turn in `phase` is a task's turn**: a row's work, or the
/// next step an agent said it will take, which works with a work turn's
/// tools. Every other phase is a reply or a short step around one.
pub(crate) fn takes_the_lock(phase: &Phase) -> bool {
    match phase {
        Phase::Work { .. } | Phase::NextStep { .. } => true,
        Phase::Triage { .. }
        | Phase::Answer
        | Phase::Note
        | Phase::Capture
        | Phase::Rows
        | Phase::Check
        | Phase::Connect { .. }
        | Phase::Quiet => false,
    }
}

/// **Whether `environment` leaves Claude's auto memory on**, as
/// [`crate::turn_spawned::memory_env`] writes it.
pub(crate) fn memory_on(environment: &[(String, String)]) -> bool {
    !environment
        .iter()
        .any(|(k, v)| k == "CLAUDE_CODE_DISABLE_AUTO_MEMORY" && v == "1")
}

/// **A task's turn and its agent's notes.** With memory on in `environment`
/// (the CLI's, as `spawned_env` made it): the agent's lock if it's free, and
/// `environment` as it is. If another of the agent's tasks holds it:
/// `environment` with auto memory turned off, and no lock. With memory
/// already off, nothing.
pub(crate) fn for_a_task(
    home: &Path,
    key: &InstanceKey,
    environment: &mut Vec<(String, String)>,
) -> Option<MemoryLock> {
    if !memory_on(environment) {
        return None;
    }
    match locks(home).try_lock(key.clone()) {
        Some(held) => Some(MemoryLock { _held: held }),
        None => {
            environment.extend(crate::turn_spawned::memory_env(false));
            println!(
                "vilago: another of {key}'s tasks has its own notes open, so this task's turn \
                 runs without them"
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work() -> Phase {
        Phase::Work {
            task: vilago_core::TaskId("t1".into()),
            handed_on: false,
            hops: 0,
            about: None,
        }
    }

    /// **Two tasks of one agent at once**: the first keeps its memory and
    /// holds the lock, the second runs with memory off. Once the first
    /// ends, the next has it again.
    #[test]
    fn a_second_task_at_once_runs_without_the_agents_notes() {
        let home = vilago_core::test_support::scratch("memory-lock-two");
        let j1 = InstanceKey::new("yuki", "j1");
        let mut first = Vec::new();
        let held = for_a_task(&home, &j1, &mut first);
        assert!(held.is_some(), "the first task takes the lock");
        assert!(memory_on(&first), "the first task keeps its memory");
        let mut second = Vec::new();
        assert!(for_a_task(&home, &j1, &mut second).is_none());
        assert!(!memory_on(&second), "the second task's memory is off");
        drop(held);
        let mut third = Vec::new();
        assert!(
            for_a_task(&home, &j1, &mut third).is_some(),
            "the lock goes with the first task"
        );
        assert!(memory_on(&third));
    }

    /// **Only that agent's**: another agent's task, in the same install,
    /// keeps its memory while j1's task holds j1's lock.
    #[test]
    fn another_agents_task_keeps_its_notes() {
        let home = vilago_core::test_support::scratch("memory-lock-other");
        let (j1, j2) = (
            InstanceKey::new("yuki", "j1"),
            InstanceKey::new("yuki", "j2"),
        );
        let _held = for_a_task(&home, &j1, &mut Vec::new()).expect("j1's lock");
        let mut env = Vec::new();
        assert!(for_a_task(&home, &j2, &mut env).is_some(), "j2's own lock");
        assert!(memory_on(&env));
    }

    /// **A task with memory off already takes no lock**, so it holds none
    /// back from a task that has it, and adds nothing to its environment.
    #[test]
    fn a_task_with_memory_off_takes_no_lock() {
        let home = vilago_core::test_support::scratch("memory-lock-off");
        let j1 = InstanceKey::new("yuki", "j1");
        let mut off = crate::turn_spawned::memory_env(false);
        assert!(for_a_task(&home, &j1, &mut off).is_none());
        assert_eq!(off, crate::turn_spawned::memory_env(false), "unchanged");
        assert!(for_a_task(&home, &j1, &mut Vec::new()).is_some());
    }

    /// **A row's work and a next step take it; nothing else does.** Every
    /// phase named, so a new one has to say.
    #[test]
    fn only_a_tasks_turn_takes_the_lock() {
        for (name, phase, want) in [
            (
                "triage",
                Phase::Triage {
                    alone: false,
                    opening: false,
                    answered: None,
                },
                false,
            ),
            ("answer", Phase::Answer, false),
            ("note", Phase::Note, false),
            ("capture", Phase::Capture, false),
            ("rows", Phase::Rows, false),
            ("work", work(), true),
            ("check", Phase::Check, false),
            ("next step", Phase::NextStep { follows: vec![] }, true),
            ("connect", Phase::Connect { search: false }, false),
            ("quiet", Phase::Quiet, false),
        ] {
            assert_eq!(takes_the_lock(&phase), want, "{name}");
        }
    }
}
