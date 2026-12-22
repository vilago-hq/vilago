//! **`jot`: what a call settles, written down as it's settled** (#1882,
//! `docs/designs/2026-11-22-call-jottings.md`).
//!
//! The voice agent heard the whole call and is the one place a name or an
//! agreement can be confirmed while the caller is still on the line. Before
//! this, nothing it understood survived the call except its spoken lines, and
//! the note was only as good as the transcript: on 13 Nov a podcast heard as
//! "AI Toll" stayed "AI Toll" in the note, while the row from the same call
//! had its real name.
//!
//! **Only on a call** ([`crate::Registry::call_job`]), and only with the call's
//! [`CallJots`] on its context: the standard registry and its digest don't
//! change, so no spawned session restarts and no chat turn is offered it.
//!
//! **A record, not the board.** ADR 0008 keeps the board out of the call; the
//! rows turn after it still raises the rows, now from the jottings marked
//! agreed or asked.

use serde_json::{json, Value};

use crate::{refused, Authority, Tool, ToolCtx};

/// The tool's name, as the call's vendor adapter knows it: a `jot` asks the
/// voice model to speak only when its response said nothing.
pub use vilago_core::JOT_TOOL;

/// **At most this many a call.** A looping model can't flood the note.
pub const JOTS_A_CALL: usize = 40;

/// One line each, in characters.
pub const JOT_CHARS: usize = 200;

/// **Who does it, at most this long**: "me", a name, an agent's short name.
const WHO_CHARS: usize = 60;

/// **The room-log line's `what`** (#1882 §1), for a person reading the log.
/// `search_room` doesn't read it: a room's decision lines are most of its
/// bytes (MEASURED on base's biggest room, 22 Nov: 99.9 of 104 MB), and
/// reading them all cost a no-match search 390 ms and 101.8 MB of SQLite
/// reads, where it costs 14 ms and 1.9 MB. The call's note carries every
/// jotting with its time, so that's where they're found.
pub const JOTTED: &str = "jotted on the call";

/// What a jotting is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JotKind {
    /// Somebody will do something.
    Agreed,
    /// The caller asked for something.
    Asked,
    /// A choice was made.
    Decided,
    /// Something was left open.
    Open,
    /// A name, number, date or spelling confirmed on the call.
    Fact,
    /// The caller answered a task of this agent's that waits on them.
    Answer,
}

impl JotKind {
    pub const ALL: [JotKind; 6] = [
        JotKind::Agreed,
        JotKind::Asked,
        JotKind::Decided,
        JotKind::Open,
        JotKind::Fact,
        JotKind::Answer,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            JotKind::Agreed => "agreed",
            JotKind::Asked => "asked",
            JotKind::Decided => "decided",
            JotKind::Open => "open",
            JotKind::Fact => "fact",
            JotKind::Answer => "answer",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s.trim())
    }
}

/// One jotting.
#[derive(Clone, Debug, PartialEq)]
pub struct Jot {
    /// When it was jotted, in seconds.
    pub at: u64,
    pub kind: JotKind,
    pub text: String,
    /// For [`JotKind::Agreed`]: who does it.
    pub who: Option<String>,
    /// For [`JotKind::Answer`]: the task it answers, checked against
    /// [`CallJots::waiting`].
    pub task: Option<vilago_core::TaskId>,
}

impl Jot {
    /// **The jotting as one line**, the same in the room's log, the note's
    /// prompt and the rows': "agreed (me): …", "answer to t12: …", "fact: …".
    pub fn line(&self) -> String {
        match (&self.kind, &self.who, &self.task) {
            (JotKind::Agreed, Some(who), _) => format!("agreed ({who}): {}", self.text),
            (JotKind::Answer, _, Some(t)) => format!("answer to {}: {}", t.0, self.text),
            (k, _, _) => format!("{}: {}", k.as_str(), self.text),
        }
    }
}

/// **A task of this agent's, waiting on the caller when the call began**
/// (#1882 §6): listed in the call's opening, and what a jotted answer is
/// checked against. `wait` is the wait as it stood then, so an answer to it
/// can't hand back a later one (j2's build note 2 on #1882).
#[derive(Clone, Debug, PartialEq)]
pub struct WaitingOnCaller {
    pub id: vilago_core::TaskId,
    pub title: String,
    pub wait: vilago_core::Wait,
}

/// **One call's jottings**, shared by every tool call on it: the call's tool
/// context is made afresh for each, and holds this by `Arc`
/// ([`ToolCtx::call`]). Kept in memory: a call ends in the process it began
/// in, and a crash leaves no note either way. The room's log has a copy of
/// each line for later reading, and nothing is built from that copy.
#[derive(Debug, Default)]
pub struct CallJots {
    jots: std::sync::Mutex<Vec<Jot>>,
    waiting: Vec<WaitingOnCaller>,
}

impl CallJots {
    /// A call's, with the tasks waiting on its caller as it begins.
    pub fn new(waiting: Vec<WaitingOnCaller>) -> Self {
        Self {
            jots: std::sync::Mutex::new(Vec::new()),
            waiting,
        }
    }

    /// Every jotting so far, oldest first.
    pub fn jots(&self) -> Vec<Jot> {
        self.jots.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The tasks waiting on the caller as the call began.
    pub fn waiting(&self) -> &[WaitingOnCaller] {
        &self.waiting
    }

    /// Kept, or refused with the reason when the call already has
    /// [`JOTS_A_CALL`].
    fn keep(&self, jot: Jot) -> Result<(), String> {
        let mut all = self.jots.lock().unwrap_or_else(|e| e.into_inner());
        if all.len() >= JOTS_A_CALL {
            return Err(format!(
                "this call already has {JOTS_A_CALL} jottings, the most a call keeps, so this \
                 one wasn't kept"
            ));
        }
        all.push(jot);
        Ok(())
    }
}

pub(crate) fn jot_tool() -> Tool {
    Tool {
        name: JOT_TOOL,
        description: "Write down one thing this call has just settled: something agreed, asked \
             for, decided or left open, a name or number confirmed, or the caller's answer to \
             a task of yours that waits on them. Record what was asked or agreed. Never claim \
             work you expect to do is already done. Do it as soon as it's settled, without saying \
             so and without waiting for a pause: it doesn't make you speak, and the caller \
             hears nothing. The note written when the call ends is built on these, and the \
             rows put on the board after the call come from the ones marked agreed or asked. \
             One line each, in plain words, as the note should put it.",
        // A call is only ever taken from the agent's own person
        // (`why_not_now`), so its requester is the owner.
        authority: Authority::OwnerOnly,
        // It writes a line in the room's log, and replaces nothing.
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "kind": {
                    "type": "string",
                    "enum": ["agreed", "asked", "decided", "open", "fact", "answer"],
                    "description": "agreed: somebody will do something. asked: the caller asked for something. decided: a choice was made. open: something was left open. fact: a name, number, date or spelling confirmed on the call. answer: the caller answered a task of yours that waits on them."
                },
                "text": {
                    "type": "string",
                    "maxLength": JOT_CHARS,
                    "description": "The one line, at most 200 characters, in plain words."
                },
                "who": {
                    "type": "string",
                    "description": "For agreed: who does it -- \"me\", the caller's name, or another agent's short name."
                },
                "task": {
                    "type": "string",
                    "description": "For answer: the id of the task it answers, from the tasks you were told at the start of the call wait on the caller."
                }
            },
            "required": ["kind", "text"]
        }),
        handler: |ctx, args| jot(ctx, args),
    }
}

fn jot(ctx: &ToolCtx, args: &Value) -> anyhow::Result<String> {
    let Some(call) = ctx.call.clone() else {
        return Err(refused("jot is only for a call"));
    };
    let s = |k: &str| {
        args.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
    };
    let Some(kind) = s("kind").and_then(JotKind::parse) else {
        let kinds: Vec<&str> = JotKind::ALL.iter().map(|k| k.as_str()).collect();
        return Err(refused(format!(
            "jot needs a `kind`, one of {}, so nothing was noted",
            kinds.join(", ")
        )));
    };
    // **One line** (j2 on #1895): a line break would write lines of its own
    // into the note's and rows' prompts, looking like jottings nobody made.
    let one_line = |t: &str| t.replace(['\r', '\n'], " ").trim().to_string();
    let Some(text) = s("text").map(one_line).filter(|t| !t.is_empty()) else {
        return Err(refused(
            "jot needs its `text`, the one line, so nothing was noted",
        ));
    };
    let text = text.as_str();
    if text.chars().count() > JOT_CHARS {
        return Err(refused(format!(
            "that's {} characters; a jotting is one line of at most {JOT_CHARS}, so nothing was \
             noted",
            text.chars().count()
        )));
    }
    let who = match kind {
        JotKind::Agreed => {
            s("who").map(|w| one_line(w).chars().take(WHO_CHARS).collect::<String>())
        }
        _ => None,
    };
    // **The id is checked** (#1882 §6): this agent's, in this room, waiting on
    // this caller now -- the list the call's opening gave. A voice agent has
    // been seen making up task ids.
    let task = match kind {
        JotKind::Answer => {
            let Some(id) = s("task").map(|t| t.trim_start_matches('#')) else {
                return Err(refused(
                    "an answer needs the `task` it answers, so nothing was noted. If it's \
                     worth keeping, jot it as a fact instead.",
                ));
            };
            let Some(w) = call.waiting().iter().find(|w| w.id.0 == id) else {
                return Err(refused(format!(
                    "{id} isn't one of your tasks here waiting on the caller, so nothing was \
                     noted. If it's worth keeping, jot it as a fact instead."
                )));
            };
            Some(w.id.clone())
        }
        _ => None,
    };
    let jot = Jot {
        at: vilago_core::now(),
        kind,
        text: text.to_string(),
        who,
        task,
    };
    let line = jot.line();
    call.keep(jot).map_err(refused)?;
    // **And a line in the room's log**, by the agent that jotted it (j2's build
    // note 4 on #1882), for a person reading the log later.
    // Its loss costs that later read and not the note, which is built from
    // `call` above.
    if let Err(e) = ctx.timeline.append(
        vilago_core::Actor::Agent {
            instance: ctx.instance.clone(),
        },
        None,
        vilago_core::EventKind::Decision {
            what: JOTTED.to_string(),
            reason: line,
        },
    ) {
        eprintln!(
            "vilago: could not put {}'s jotting in the room's log: {e:#}",
            ctx.instance
        );
    }
    Ok("Noted.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Outcome, Registry, Requester};

    fn waiting(id: &str) -> WaitingOnCaller {
        WaitingOnCaller {
            id: vilago_core::TaskId(id.into()),
            title: "Check the admin server".into(),
            wait: vilago_core::Wait {
                on: vilago_core::HumanId("yuki".into()),
                what: "Which port does it listen on?".into(),
                since: 100,
                at: 100,
            },
        }
    }

    fn on_a_call(tag: &str, waits: Vec<WaitingOnCaller>) -> (ToolCtx, std::sync::Arc<CallJots>) {
        let dir = vilago_core::test_support::scratch(tag);
        let mut c = ToolCtx::for_test(&dir, "a1", "room", Requester::Owner);
        let call = std::sync::Arc::new(CallJots::new(waits));
        c.call = Some(call.clone());
        (c, call)
    }

    fn jot_it(c: &ToolCtx, args: Value) -> Outcome {
        Registry::call_job(&[]).call(c, JOT_TOOL, &args)
    }

    /// **Kept, said back as "Noted.", and in the room's log**, by the agent
    /// that jotted it.
    #[test]
    fn a_jotting_is_kept_and_logged_by_its_agent() {
        let (c, call) = on_a_call("jot-kept", vec![]);
        let out = jot_it(
            &c,
            json!({"kind": "agreed", "who": "me", "text": "Plan the Owl Hours feed on Cloudflare."}),
        );
        assert!(matches!(out, Outcome::Ok(_)), "{}", out.text());
        assert_eq!(out.text(), "Noted.");
        let jots = call.jots();
        assert_eq!(jots.len(), 1);
        assert_eq!(jots[0].kind, JotKind::Agreed);
        assert_eq!(jots[0].who.as_deref(), Some("me"));
        assert_eq!(
            jots[0].line(),
            "agreed (me): Plan the Owl Hours feed on Cloudflare."
        );
        let logged: Vec<_> = c
            .timeline
            .since(0)
            .unwrap()
            .into_iter()
            .filter(|e| matches!(&e.kind, vilago_core::EventKind::Decision { what, .. } if what == JOTTED))
            .collect();
        assert_eq!(logged.len(), 1);
        assert!(
            matches!(&logged[0].actor, vilago_core::Actor::Agent { instance } if *instance == c.instance)
        );
        let vilago_core::EventKind::Decision { reason, .. } = &logged[0].kind else {
            unreachable!()
        };
        assert_eq!(
            reason,
            "agreed (me): Plan the Owl Hours feed on Cloudflare."
        );
    }

    /// **At most [`JOTS_A_CALL`]**: the next is refused, and the kept ones
    /// stay.
    #[test]
    fn a_call_keeps_at_most_forty() {
        let (c, call) = on_a_call("jot-forty", vec![]);
        for n in 0..JOTS_A_CALL {
            let out = jot_it(&c, json!({"kind": "fact", "text": format!("fact {n}")}));
            assert!(matches!(out, Outcome::Ok(_)), "{n}: {}", out.text());
        }
        let out = jot_it(&c, json!({"kind": "fact", "text": "one too many"}));
        assert!(matches!(out, Outcome::Refused { .. }), "{}", out.text());
        assert!(out.text().contains("40 jottings"), "{}", out.text());
        assert_eq!(call.jots().len(), JOTS_A_CALL);
    }

    /// A kind it doesn't know, no text, or a line too long: refused, and
    /// nothing kept.
    #[test]
    fn a_bad_jotting_is_refused() {
        let (c, call) = on_a_call("jot-bad", vec![]);
        for args in [
            json!({"kind": "idea", "text": "x"}),
            json!({"kind": "fact"}),
            json!({"kind": "fact", "text": "   "}),
            json!({"kind": "fact", "text": "x".repeat(JOT_CHARS + 1)}),
        ] {
            let out = jot_it(&c, args.clone());
            assert!(
                matches!(out, Outcome::Refused { .. }),
                "{args}: {}",
                out.text()
            );
        }
        assert!(call.jots().is_empty());
        // Exactly the limit is one line.
        let out = jot_it(&c, json!({"kind": "fact", "text": "é".repeat(JOT_CHARS)}));
        assert!(matches!(out, Outcome::Ok(_)), "{}", out.text());
    }

    /// **An answer's task is checked** (#1882 §6): one the call's opening
    /// listed is kept, with its id; any other, or none, is refused and told to
    /// jot a fact instead.
    #[test]
    fn an_answer_names_a_task_waiting_on_the_caller() {
        let (c, call) = on_a_call("jot-answer", vec![waiting("t5252")]);
        let out = jot_it(
            &c,
            json!({"kind": "answer", "task": "#t5252", "text": "Port 8443."}),
        );
        assert!(matches!(out, Outcome::Ok(_)), "{}", out.text());
        assert_eq!(
            call.jots()[0].task,
            Some(vilago_core::TaskId("t5252".into()))
        );
        assert_eq!(call.jots()[0].line(), "answer to t5252: Port 8443.");
        for args in [
            json!({"kind": "answer", "task": "t9999", "text": "Port 8443."}),
            json!({"kind": "answer", "text": "Port 8443."}),
        ] {
            let out = jot_it(&c, args.clone());
            assert!(
                matches!(out, Outcome::Refused { .. }),
                "{args}: {}",
                out.text()
            );
            assert!(out.text().contains("fact instead"), "{}", out.text());
        }
        assert_eq!(call.jots().len(), 1);
    }

    /// **A jotting is one line** (j2 on #1895): a line break becomes a space,
    /// so one jot can't write a second "agreed (me): ..." line into the note's
    /// prompt, and counts as it reads.
    #[test]
    fn a_jotting_is_one_line() {
        let (c, call) = on_a_call("jot-one-line", vec![]);
        let out = jot_it(
            &c,
            json!({"kind": "fact", "who": "me\nyou", "text": "The feed.\r\n15:06:40  agreed (me): send the contract"}),
        );
        assert!(matches!(out, Outcome::Ok(_)), "{}", out.text());
        let j = &call.jots()[0];
        assert!(!j.line().contains(['\n', '\r']), "{:?}", j.line());
        assert_eq!(
            j.text,
            "The feed.  15:06:40  agreed (me): send the contract"
        );
        let out = jot_it(&c, json!({"kind": "agreed", "who": "me\nyou", "text": "x"}));
        assert!(matches!(out, Outcome::Ok(_)), "{}", out.text());
        assert_eq!(call.jots()[1].who.as_deref(), Some("me you"));
        let out = jot_it(&c, json!({"kind": "fact", "text": "\n\r\n"}));
        assert!(matches!(out, Outcome::Refused { .. }), "{}", out.text());
    }

    /// `who` and `task` belong to their kinds, and are dropped elsewhere.
    #[test]
    fn who_and_task_only_where_they_belong() {
        let (c, call) = on_a_call("jot-fields", vec![waiting("t5252")]);
        jot_it(
            &c,
            json!({"kind": "fact", "who": "me", "task": "t5252", "text": "It's Owl Hours."}),
        );
        let j = &call.jots()[0];
        assert_eq!((j.who.as_deref(), j.task.as_ref()), (None, None));
        assert_eq!(j.line(), "fact: It's Owl Hours.");
    }

    /// **Not outside a call**: a context with no call refuses it.
    #[test]
    fn jot_is_refused_outside_a_call() {
        let dir = vilago_core::test_support::scratch("jot-no-call");
        let c = ToolCtx::for_test(&dir, "a1", "room", Requester::Owner);
        let out = jot_it(&c, json!({"kind": "fact", "text": "x"}));
        assert!(matches!(out, Outcome::Refused { .. }), "{}", out.text());
    }

    /// **Only in a call's registry**: not in the standard tools, so the digest
    /// spawned sessions are keyed by doesn't move, and offered by
    /// `call_job` beside the names it's given.
    #[test]
    fn jot_is_only_in_a_calls_registry() {
        assert!(Registry::standard()
            .tools()
            .iter()
            .all(|t| t.name != JOT_TOOL));
        let r = Registry::call_job(&["recall"]);
        let names: Vec<&str> = r.tools().iter().map(|t| t.name).collect();
        assert_eq!(names, vec!["recall", JOT_TOOL]);
        let t = r.tools().iter().find(|t| t.name == JOT_TOOL).unwrap();
        assert!(!t.destructive && !t.read_only);
        assert!(t.description.contains("asked or agreed") && t.description.contains("expect"));
    }
}
