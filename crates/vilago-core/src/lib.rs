//! Core types and the logic on them, shared by the harness, the tools and the
//! adapters. No dc-core.
//!
//! **Not free of I/O** (#685). Besides the files of its own stores (the
//! timeline, the task store, memory, the proposal stores), two modules spawn
//! processes -- `child` runs a command with a deadline and kills its process
//! group, `mise` runs mise -- and two fetch over HTTP behind the default
//! `fetch` feature: `http`, and `models`, which reads the models.dev registry.
//! Code that has to be testable without a box keeps to the modules that do
//! neither.

pub mod actions;
pub mod activity;
pub mod agentcards;
pub mod atomic;
pub mod atproto;
pub mod attach;
pub mod badge;
#[cfg(feature = "fetch")]
pub mod bluesky;
pub mod browser_pay;
pub mod bug_reports;
pub mod callrequests;
pub mod calls;
pub mod cardrequests;
pub mod catchup;
pub mod child;
pub mod children;
pub mod claudelogins;
pub mod cleanups;
pub mod conformance;
pub mod crossing;
pub mod db;
pub mod definition;
pub mod digest;
pub mod edits;
pub mod event;
pub mod groupjoins;
pub mod grouprequests;
pub mod visits;
pub mod watches;
pub use visits::{VisitRequest, VisitRequests};
pub mod held;
pub mod hex;
pub mod history;
pub mod home;
#[cfg(feature = "fetch")]
pub mod http;
pub mod humans;
pub mod icons;
pub mod ids;
pub mod imagegen;
pub mod install;
pub mod installs;
pub mod intake;
pub mod invites;
pub mod json;
pub mod jsonl;
pub mod keycards;
pub mod mailfilter;
pub mod memory;
pub mod mise;
pub mod models;
pub mod naming;
pub mod next_steps;
pub mod observe;
pub mod openai_key;
pub mod outbox;
pub mod parsed;
pub mod pass;
pub mod persona;
pub mod ponto;
pub mod portable;
pub mod proposals;
pub mod provision;
pub mod reading;
pub mod refusal;
pub mod results;
pub mod rotation;
pub mod runtime;
pub mod schedule;
pub mod secrets;
pub mod shown;
pub mod skills;
pub mod soul;
pub mod sshsig;
pub mod stop;
pub mod supersede;
pub mod task;
/// Compiled for this crate's tests, and for another crate's when its
/// `[dev-dependencies]` turn on `test-support`: never into the harness (#683).
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod test_support;
pub mod text;
pub mod theirs;
pub mod timeline;
pub mod toolupdates;
pub mod unzip;
pub mod wake;
pub mod workasks;
pub mod xdc;
pub mod zones;

pub use calls::{
    Calls, Dialled, Dialling, Hold, IceServer, Prior, Ringing, Taken, Taking, Utterance, JOT_TOOL,
};
pub use definition::{Definition, Effort, Grant};
pub use digest::{Digest, RoomDigest, TurnEnd};
pub use event::{
    retracted, Actor, Arrival, Event, EventKind, Left, MediaKind, MsgRef, Part, Readiness, Rung,
    Usage, Via,
};
pub use humans::{AgentKind, Follow, Human, Instance, Registry as Humans, Visitor};
pub use ids::*;
pub use intake::{taken_in, waiting_in};
pub use memory::{Memory, Provenance, Record};
pub use models::{Catalog, Model};
pub use naming::{
    display as display_name, display_for, esperanto, next_number, number as serial_number, prefix,
    serial,
};
pub use next_steps::{
    raised_within, starts_a_round, steps_since_a_person, still_ended, who_is_asked, whose_round,
    NextSteps, NEXT_STEPS_BEFORE_A_PERSON,
};
pub use outbox::Outbox;
pub use pass::{Pass, Passes, PASS};
pub use persona::Persona;
pub use proposals::{Questions, PROPOSAL_MAX_AGE_SECS};
pub use provision::{CardAt, FromCard, Job, Pending, Proposal, Provisioning, TurnId};
// Only the store. `installs::Pending` and `installs::Proposal` keep their module
// path, because `provision`'s have those names at the root already and two
// different `Pending`s one import apart is a trap rather than a convenience.
pub use actions::OwnerActions;
pub use edits::Edits;
pub use installs::Installs;
pub use invites::Invites;
pub use refusal::{Kind, Refused, Service};
pub use results::{check_links, Opens, PathView, Place, Shown, LINKS_MAX, LINK_MAX};
pub use rotation::{Incoming, Plan, Ring, Rings, Why};
pub use runtime::{
    Answer, Ask, Came, Continuity, Exchange, Fake, LoginRefused, NoTools, Repeats, Runtime, Seen,
    Told, TooMuchContext, ToolDef, ToolReach, ToolSurface, WebSearch, Window, Withheld,
    RESERVED_FOR_RECORDING, THIRD_IDENTICAL_CALL, WEB_SEARCH, WEB_SEARCHES_PER_REQUEST,
    WEB_SEARCHES_PER_TURN, WITHHELD_RECORD,
};
pub use schedule::{
    check_prompt as check_job_prompt, describe as describe_cron, fires_in_the_next_week,
    next_match, now, one_shot_time, parse as parse_cron, parse_time, pins_a_wall_time,
    shortest_gap, timing_of_cron, Between, Due, Hours, JobNote, MailWake, Retimed, Schedule,
    ScheduleAct, ScheduleId, Schedules, Timing, ANY_MAIL_WOKEN_AT_MOST, HOURLY_MINUTES,
    MAIL_FROM_MAX, MAIL_REPLIES_TITLE, MAIL_SEEN_KEPT, MAIL_SYNC_EVERY_SECS,
    NEWS_MAX as JOB_NEWS_MAX, NOTE_MAX as JOB_NOTE_MAX, PROMPT_MAX as JOB_PROMPT_MAX,
    QUIET_FLOOR_SECS, TIMES_MAX, TOLD_MAX as JOB_TOLD_MAX,
};
pub use secrets::Secret;
pub use task::{
    act_from, act_with_links, add_tag, all_may_see, authorize, authorize_for, authorize_in,
    check_note, check_notes, child_of, could_hand_to, envoy_acts_on, envoy_sees, envoy_works_at,
    give_back, giver, hand_to, harness_state_allows, lift_tags, mark, marks_allow, may_go_to,
    may_see, near_miss, parties, put_off, readers, remove_tag, retitle, state_allows, tag_done,
    tag_of, tag_open, tags_in_use, tags_in_use_line, title, title_and_tags, whats_left, when,
    Action, ApplyRefused, AskedBy, Change, Choices, DueDate, ForWhom, GiveBack, Later, Mark,
    MonthlyOn, NewRow, Nth, Offer, OnWhat, Output, Party, Pointer, Repeat, Row, RowKind, RowNote,
    Rule, Scope, State, StopFor, StopRefused, StopWrote, Stopped, Sweep, Swept, TaskAct, TaskId,
    Tasks, Then, Transition, Urgency, Verb, View, Viewer, Wait, Wakes, Weekday, WhatsLeft,
    DAY_FORMAT, IN_THE_STATE_TABLE, LEFT_ENDED_PAGE, LEFT_OPEN_MAX, LIFT_REMOVES_FROM_TITLE,
    NOTES_MAX, NOTE_MAX, NOT_FINISHED, TAGS_IN_USE_MAX, TAGS_MAX, TAG_MAX, TITLE_MAX,
    URGENT_PER_LANE,
};
pub use theirs::THEIR_WORDS;
pub use timeline::{Narrow, Store, Timeline};
pub use wake::{
    handoffs_since_a_person, named_waits, orphaned_claims, resumed, room_file, stranded_since,
    unhanded, waiting_on, waits_named_on, wakes_for, what_it_waited_on, Waited, Wake,
    HANDOFFS_BEFORE_A_PERSON, INTERRUPTIONS_BEFORE_GIVING_UP, STRANDED_AFTER_SECS,
};
pub use zones::{parse_zone, Wall, Zones};

/// **`a == b`, taking as long whatever the first difference is**: for a
/// secret checked against what somebody presented -- an MCP turn's socket
/// secret, a Pebble ring's link (#1023). A length that differs is said at
/// once; the lengths compared here are fixed by the secret's kind.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

#[cfg(test)]
mod comparing_a_secret {
    #[test]
    fn same_is_equality() {
        assert!(super::same(b"abc", b"abc"));
        assert!(!super::same(b"abc", b"abd"));
        assert!(!super::same(b"abc", b"ab"));
        assert!(super::same(b"", b""));
    }
}
