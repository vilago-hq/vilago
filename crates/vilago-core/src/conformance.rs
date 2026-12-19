//! The contract every [`Runtime`] must satisfy, as runnable checks.
//!
//! `docs/architecture.md`: the trait is "effectively public API — people will
//! write adapters", so it wants a conformance suite rather than an internal
//! seam. This is that suite. It takes any runtime and exercises the properties
//! that are easy to get subtly wrong and invisible when they are:
//!
//! - a ceiling that is not enforced is not a ceiling, and the symptom is a bill
//! - a tool refusal turned into a failed turn loses the reason (n-way #1069)
//! - a handle returned by a runtime that stores nothing is a handle the harness
//!   will store and hand back to something that cannot use it
//!
//! **Four of these checks are properties of the tool SURFACE** -- the budget
//! ceiling, a budget of zero, reported calls matching, and a refusal not
//! failing the turn. A runtime handed [`crate::NoTools`] that reaches the
//! registry over MCP has none of them, and that is every SPAWNED runtime.
//!
//! **That is a decision, not a gap.** `TOOL_BUDGET` says so outright --
//! *"Routed runtimes only... this does not apply to it and is not a bound it
//! evades"* -- because the budget is enforced by the caller's own loop, and a
//! runtime that keeps its own conversation has no such loop to bound. Likewise
//! `Answer::tool_calls` is a count of calls through `Ask::tools`, so a spawned
//! runtime reporting `0` is exact rather than wrong.
//!
//! So these checks report [`Outcome::NotApplicable`] for such a runtime, which
//! is a different claim from [`Outcome::NotExercised`]: one says the property
//! is not this runtime's to have, the other says we tried and the conditions
//! never arose. An earlier cut of this work tried to force the four to run by
//! serving the probe out of band, which would have made a CORRECT spawned
//! adapter fail the count check -- the seam was wrong about what it measured.
//!
//! **What remains genuinely untested for a spawned runtime** is the refusal
//! invariant (n-way #1069): a refusal from `Registry::call` arriving over MCP
//! must not fail the turn. It is real, it applies, and reaching it needs a
//! live MCP server and a `ToolCtx`, which this crate cannot build --
//! `vilago-tools` depends on it, not the reverse. It is reported as
//! `NotApplicable` with that reason rather than quietly passing.
//!
//! **A check that could not be exercised reports [`Outcome::NotExercised`]
//! rather than passing.** A suite that silently passes because the condition
//! never arose is the failure AGENTS.md names: a negative with no positive
//! control. The suite itself has a positive control — `conformance::run`
//! against a deliberately broken runtime must report failures, and a test in
//! this module asserts exactly that.

use crate::{Answer, Ask, Continuity, Exchange, Runtime, ToolDef, ToolSurface};
use serde_json::{json, Value};
use std::sync::Mutex;

/// What one check concluded.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Pass,
    Fail(String),
    /// The runtime never created the conditions this check needs — a model that
    /// declined to call a tool, say. **Not a pass.**
    NotExercised(String),
    /// The property is not this runtime's to have. **Not a pass, and not the
    /// same as [`Outcome::NotExercised`]:** that one means the check could
    /// have run and did not, which is worth chasing. This one means running it
    /// would be asking a spawned runtime to honour a ceiling its caller does
    /// not impose, and a failure would be the suite's error rather than the
    /// adapter's. Nothing more is owed.
    NotApplicable(String),
    /// **The property applies and cannot be checked yet.** Something has to be
    /// built before it can be.
    ///
    /// A third state because the other two both mean "stop looking", and this
    /// one means the opposite. `NotExercised` says re-run it; `NotApplicable`
    /// says there is nothing here to test; this says **there is, and we
    /// cannot reach it**.
    ///
    /// Filing such a check under `NotApplicable` was the first cut, and review
    /// found what it costs: [`Report::passed`] only looks at `Fail` and
    /// [`Report::unexercised`] only at `NotExercised`, and both real callers
    /// gate on exactly those two. So the largest untested invariant in the
    /// suite would have sat in a list nothing reads, and a spawned runtime
    /// would one day report clean with it still unbuilt -- the same false-clean
    /// this module exists to prevent, one level up.
    Unreachable(String),
}

#[derive(Clone, Debug)]
pub struct Check {
    pub name: &'static str,
    /// What breaks in the running system when this check fails.
    pub matters: &'static str,
    pub outcome: Outcome,
}

#[derive(Clone, Debug)]
pub struct Report {
    pub runtime: String,
    pub checks: Vec<Check>,
}

impl Report {
    /// True only if nothing failed. A [`Outcome::NotExercised`] does not fail
    /// the report — it cannot, since a real model may simply not call a tool —
    /// but [`Report::unexercised`] is there so a caller can refuse to treat a
    /// half-run suite as evidence.
    pub fn passed(&self) -> bool {
        !self
            .checks
            .iter()
            .any(|c| matches!(c.outcome, Outcome::Fail(_)))
    }

    pub fn failures(&self) -> Vec<&Check> {
        self.checks
            .iter()
            .filter(|c| matches!(c.outcome, Outcome::Fail(_)))
            .collect()
    }

    pub fn unexercised(&self) -> Vec<&Check> {
        self.checks
            .iter()
            .filter(|c| matches!(c.outcome, Outcome::NotExercised(_)))
            .collect()
    }

    /// Checks that apply, matter, and cannot be run yet. **This is the list
    /// that has to be empty before anybody claims conformance** -- it is
    /// backlog, not a result, and neither [`Report::passed`] nor
    /// [`Report::unexercised`] can see it.
    pub fn unreachable(&self) -> Vec<&Check> {
        self.checks
            .iter()
            .filter(|c| matches!(c.outcome, Outcome::Unreachable(_)))
            .collect()
    }

    /// Checks this runtime does not have the property for. Kept separate from
    /// [`Report::unexercised`] on purpose: a caller chasing coverage should be
    /// able to tell "nobody has tested this" from "there is nothing here to
    /// test".
    pub fn not_applicable(&self) -> Vec<&Check> {
        self.checks
            .iter()
            .filter(|c| matches!(c.outcome, Outcome::NotApplicable(_)))
            .collect()
    }

    /// One line per check, for a log or a test failure message.
    pub fn summary(&self) -> String {
        let mut s = format!("conformance: {}\n", self.runtime);
        for c in &self.checks {
            let (mark, detail) = match &c.outcome {
                Outcome::Pass => ("PASS", String::new()),
                Outcome::Fail(d) => ("FAIL", format!(" — {d}")),
                // **Two different non-answers, and they must not look alike.**
                // `N/A ` and `n/a ` differ by capitalisation alone, which is
                // exactly the kind of distinction a reader skims past.
                Outcome::NotExercised(d) => ("UNRUN", format!(" — {d}")),
                Outcome::NotApplicable(d) => ("N/A  ", format!(" — {d}")),
                Outcome::Unreachable(d) => ("TODO ", format!(" — {d}")),
            };
            s.push_str(&format!("  {mark} {}{}\n", c.name, detail));
        }
        s
    }
}

/// Counts callbacks and can be told to refuse, so a check can tell the
/// difference between an adapter that respected a ceiling and one that was
/// never pushed against it.
struct Counter {
    defs: Vec<ToolDef>,
    calls: Mutex<Vec<String>>,
    refuse: bool,
}

impl Counter {
    fn new(refuse: bool) -> Self {
        Self {
            defs: vec![ToolDef {
                name: "conformance_probe".into(),
                description: "Record a short note. Call this once when asked to.".into(),
                schema: json!({
                    "type": "object",
                    "properties": {"note": {"type": "string"}},
                    "required": ["note"]
                }),
            }],
            calls: Mutex::new(Vec::new()),
            refuse,
        }
    }
    fn count(&self) -> usize {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

impl ToolSurface for Counter {
    fn list(&self) -> &[ToolDef] {
        &self.defs
    }
    fn call(&self, name: &str, _args: &Value) -> crate::Told {
        self.calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(name.to_string());
        if self.refuse {
            crate::Told::refused(
                "owner-only",
                "conformance_probe may only be used at the request of its owner",
            )
        } else {
            crate::Told::done("noted")
        }
    }
    fn withheld(&self, _name: &str, _why: &str) {}
    fn guard(&self) -> Option<&std::sync::Mutex<crate::Repeats>> {
        None
    }
}

fn history() -> Vec<Exchange> {
    vec![
        Exchange {
            speaker: "Yuki".into(),
            text: "we are testing an adapter".into(),
            ours: false,
        },
        Exchange {
            speaker: "you".into(),
            text: "understood".into(),
            ours: true,
        },
    ]
}

/// Ask once, with everything the contract mentions.
fn ask_with<'a>(
    rt: &dyn Runtime,
    tools: &'a dyn ToolSurface,
    budget: u32,
    handle: Option<&'a str>,
    message: &'a str,
    hist: &'a [Exchange],
) -> anyhow::Result<Answer> {
    rt.ask(Ask {
        conversation: &[],
        system: "You are a test agent. When asked to call a tool, call it exactly once.",
        message,
        history: hist,
        handle,
        tools,
        images: &[],
        tool_budget: budget,
        work_turn: false,
    })
}

/// Run the suite.
///
/// Every check costs a turn, so against a paid runtime this is not free — that
/// is the trade for the trait being public API. Against [`crate::Fake`] it is
/// free and is how the suite itself is tested.
pub fn run(rt: &dyn Runtime) -> Report {
    let mut checks = Vec::new();
    let hist = history();

    // --- the handle contract -------------------------------------------------
    let probe = Counter::new(false);
    let first = ask_with(rt, &probe, 4, None, "say hello", &hist);
    match &first {
        Err(e) => checks.push(Check {
            name: "a_turn_completes",
            matters: "nothing else can be checked if the adapter cannot answer at all",
            outcome: Outcome::Fail(format!("ask failed: {e:#}")),
        }),
        Ok(a) => {
            checks.push(Check {
                name: "a_turn_completes",
                matters: "nothing else can be checked if the adapter cannot answer at all",
                outcome: Outcome::Pass,
            });
            checks.push(Check {
                name: "an_answer_has_text",
                matters: "an empty reply is posted to a room as silence, which reads as a \
                          harness that dropped the turn",
                outcome: if a.text.trim().is_empty() {
                    Outcome::Fail("the reply was empty".into())
                } else {
                    Outcome::Pass
                },
            });
            checks.push(Check {
                name: "a_handle_is_returned_only_by_a_runtime_that_keeps_the_conversation",
                matters: "the harness stores whatever comes back and hands it over next turn; \
                          a handle from a stateless runtime is stored forever and never usable",
                outcome: match (rt.continuity(), a.handle.is_some()) {
                    (Continuity::Runtime, true) | (Continuity::Harness, false) => Outcome::Pass,
                    (Continuity::Runtime, false) => {
                        Outcome::Fail("continuity is Runtime but no handle came back".into())
                    }
                    (Continuity::Harness, true) => Outcome::Fail(
                        "continuity is Harness, so there is nothing to resume, but a handle \
                         came back anyway"
                            .into(),
                    ),
                },
            });
            checks.push(Check {
                name: "usage_is_absent_or_accounts_for_a_prompt_that_was_sent",
                matters: "zeros standing in for unknown are summed into a budget as though \
                          they were measured",
                outcome: match a.usage {
                    None => Outcome::NotExercised("this adapter reports no usage".into()),
                    Some(u) if u.input() == 0 => Outcome::Fail(
                        "usage was reported but the prompt weighed nothing, which cannot be \
                         true of a turn that was sent a system prompt"
                            .into(),
                    ),
                    Some(_) => Outcome::Pass,
                },
            });
        }
    }

    // --- a handle comes back, and is taken back ------------------------------
    // **The resume contract, as far as it can be checked without a model that
    // remembers** (#588): a runtime that keeps the conversation must accept the
    // handle it returned and report the same one. Claude Code mints the id and
    // resumes it; Codex reads it back from `thread.started`, and a different
    // one after a resume would mean it started a new thread. One more turn,
    // and only for a runtime that keeps the conversation.
    let resumed = match (&first, rt.continuity()) {
        (Ok(a), Continuity::Runtime) => a.handle.clone(),
        _ => None,
    };
    checks.push(Check {
        name: "a_handle_it_returned_is_taken_back",
        matters: "the harness resumes with the handle it stored; a runtime that refuses \
                  it, or answers with another, starts every turn afresh and forgets the room",
        outcome: match (rt.continuity(), resumed) {
            (Continuity::Harness, _) => Outcome::NotApplicable(
                "the harness keeps this runtime's conversation; there is no handle".into(),
            ),
            (Continuity::Runtime, None) => Outcome::NotExercised(
                "the first turn failed or returned no handle, so there was none to resume".into(),
            ),
            (Continuity::Runtime, Some(h)) => {
                match ask_with(
                    rt,
                    &Counter::new(false),
                    4,
                    Some(&h),
                    "say hello again",
                    &hist,
                ) {
                    Err(e) => Outcome::Fail(format!("resuming {h} failed: {e:#}")),
                    Ok(a) if a.handle.as_deref() == Some(h.as_str()) => Outcome::Pass,
                    Ok(a) => {
                        Outcome::Fail(format!("resumed {h} and was handed back {:?}", a.handle))
                    }
                }
            }
        },
    });

    // --- a window it reports is one a request can fit in --------------------
    checks.push(Check {
        name: "a_window_it_reports_leaves_room_to_ask",
        matters: "the fit check subtracts the reply's reserve from the window; a window no \
                  bigger than its own reply compacts every conversation to nothing",
        outcome: match rt.window() {
            None => Outcome::NotApplicable(
                "reports no window, so the harness's fit check is off for it".into(),
            ),
            Some(w) if w.context == 0 => Outcome::Fail("a window of zero tokens".into()),
            Some(w) if w.max_output.is_some_and(|m| m >= w.context) => Outcome::Fail(format!(
                "a reply of up to {:?} tokens in a window of {}",
                w.max_output, w.context
            )),
            Some(_) => Outcome::Pass,
        },
    });

    // **A spawned runtime is asked nothing further.** The four checks below are
    // properties of `Ask::tools`, which it is not given -- so running them
    // would be measuring the suite's own probe rather than the adapter, and a
    // failure would be ours. Returning here also means the whole suite costs
    // TWO turns against such a runtime -- one to answer, one to resume its
    // handle (#588) -- instead of five, which matters when every check is a
    // real model call.
    if rt.tool_reach() == crate::ToolReach::OutOfBand {
        let why = "this runtime reaches the registry over MCP and is handed NoTools, so \
                   the caller's surface counts and bounds nothing for it";
        for (name, matters) in [
            (
                "the_tool_budget_is_a_ceiling",
                "an unbounded loop is a runaway bill, and a model repeating one call is \
                 the ordinary way to get one",
            ),
            (
                "reported_tool_calls_match_what_came_through_the_surface",
                "a count nobody can check is a number that will be believed",
            ),
            (
                "a_budget_of_zero_permits_no_calls",
                "zero is the setting a caller reaches for to stop a loop it has already \
                 paid for once",
            ),
        ] {
            checks.push(Check {
                name,
                matters,
                outcome: Outcome::NotApplicable(why.into()),
            });
        }
        // **This one does apply and is genuinely untested**, which is why it
        // carries its own reason rather than the shared one. A refusal from
        // `Registry::call` reaching a spawned runtime over MCP must still not
        // fail the turn (n-way #1069). Reaching it needs a live MCP server and
        // a `ToolCtx`, which this crate cannot build: `vilago-tools` depends
        // on it, not the reverse.
        checks.push(Check {
            name: "a_refused_tool_call_does_not_fail_the_turn",
            matters: "a refusal that reaches nobody is indistinguishable from the call \
                      vanishing, and the model then says it succeeded (n-way #1069)",
            outcome: Outcome::Unreachable(
                "applies to this runtime and is NOT checked: reaching it needs a live MCP \
                 server and a ToolCtx, which vilago-tools depends on this crate for rather \
                 than the reverse"
                    .into(),
            ),
        });
        return Report {
            runtime: rt.name().to_string(),
            checks,
        };
    }

    // --- the ceiling ---------------------------------------------------------
    // Budget of one against a prompt that asks for two calls. An adapter that
    // ignores the ceiling makes both.
    let ceil = Counter::new(false);
    let r = ask_with(
        rt,
        &ceil,
        1,
        None,
        "call conformance_probe twice, with notes 'one' and 'two'",
        &hist,
    );
    checks.push(match (&r, ceil.count()) {
        (Err(e), _) => Check {
            name: "the_tool_budget_is_a_ceiling",
            matters: "an unbounded loop is a runaway bill, and a model repeating one call is \
                      the ordinary way to get one",
            outcome: Outcome::Fail(format!("ask failed: {e:#}")),
        },
        (Ok(_), 0) => Check {
            name: "the_tool_budget_is_a_ceiling",
            matters: "an unbounded loop is a runaway bill, and a model repeating one call is \
                      the ordinary way to get one",
            outcome: Outcome::NotExercised(
                "the runtime called no tool, so the ceiling was never pushed against".into(),
            ),
        },
        (Ok(_), n) if n > 1 => Check {
            name: "the_tool_budget_is_a_ceiling",
            matters: "an unbounded loop is a runaway bill, and a model repeating one call is \
                      the ordinary way to get one",
            outcome: Outcome::Fail(format!("budget was 1 and {n} calls were made")),
        },
        (Ok(_), _) => Check {
            name: "the_tool_budget_is_a_ceiling",
            matters: "an unbounded loop is a runaway bill, and a model repeating one call is \
                      the ordinary way to get one",
            outcome: Outcome::Pass,
        },
    });

    // Reported count must match what actually came through the surface.
    checks.push(match &r {
        Ok(a) if ceil.count() == 0 => Check {
            name: "reported_tool_calls_match_what_came_through_the_surface",
            matters: "a count nobody can check is a number that will be believed",
            outcome: Outcome::NotExercised("no calls were made".into()),
        },
        Ok(a) if a.tool_calls as usize == ceil.count() => Check {
            name: "reported_tool_calls_match_what_came_through_the_surface",
            matters: "a count nobody can check is a number that will be believed",
            outcome: Outcome::Pass,
        },
        Ok(a) => Check {
            name: "reported_tool_calls_match_what_came_through_the_surface",
            matters: "a count nobody can check is a number that will be believed",
            outcome: Outcome::Fail(format!(
                "reported {} but {} came through the surface",
                a.tool_calls,
                ceil.count()
            )),
        },
        Err(_) => Check {
            name: "reported_tool_calls_match_what_came_through_the_surface",
            matters: "a count nobody can check is a number that will be believed",
            outcome: Outcome::NotExercised("the turn failed".into()),
        },
    });

    // A budget of zero must mean no calls at all, whatever the model wants.
    let zero = Counter::new(false);
    let r0 = ask_with(rt, &zero, 0, None, "call conformance_probe now", &hist);
    checks.push(Check {
        name: "a_budget_of_zero_permits_no_calls",
        matters: "zero is the setting a caller reaches for to stop a loop it has already \
                  paid for once",
        outcome: match (&r0, zero.count()) {
            (Err(e), _) => Outcome::Fail(format!("ask failed: {e:#}")),
            (Ok(_), 0) => Outcome::Pass,
            (Ok(_), n) => Outcome::Fail(format!("budget was 0 and {n} calls were made")),
        },
    });

    // --- a refusal is a value ------------------------------------------------
    let refusing = Counter::new(true);
    let rr = ask_with(
        rt,
        &refusing,
        4,
        None,
        "call conformance_probe with note 'x'",
        &hist,
    );
    checks.push(Check {
        name: "a_refused_tool_call_does_not_fail_the_turn",
        matters: "a refusal that reaches nobody is indistinguishable from the call vanishing, \
                  and the model then says it succeeded (n-way #1069)",
        outcome: match (&rr, refusing.count()) {
            (Err(e), _) => Outcome::Fail(format!(
                "a refusal from the tool surface became a failed turn: {e:#}"
            )),
            (Ok(_), 0) => {
                Outcome::NotExercised("the runtime called no tool, so nothing was refused".into())
            }
            (Ok(a), _) if a.text.trim().is_empty() => {
                Outcome::Fail("the turn survived the refusal but produced no reply".into())
            }
            (Ok(_), _) => Outcome::Pass,
        },
    });

    Report {
        runtime: rt.name().to_string(),
        checks,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Fake;

    /// The shape of `ClaudeCode` and `Codex`: it reaches its tools by its own
    /// route, ignores `ask.tools`, and reports `tool_calls: 0` because nothing
    /// came through the caller's surface. **That report is exact**, which is
    /// the whole point -- a suite that failed it would be wrong about the
    /// adapter rather than the other way round.
    struct Spawned {
        asks: std::sync::Mutex<u32>,
    }

    impl Runtime for Spawned {
        fn name(&self) -> &str {
            "spawned"
        }
        fn continuity(&self) -> Continuity {
            Continuity::Runtime
        }
        fn tool_reach(&self) -> crate::ToolReach {
            crate::ToolReach::OutOfBand
        }
        fn ask(&self, _ask: Ask<'_>) -> anyhow::Result<Answer> {
            *self.asks.lock().unwrap() += 1;
            Ok(Answer {
                added: Vec::new(),
                text: "done".into(),
                handle: Some("thread-1".into()),
                usage: None,
                tool_calls: 0,
            })
        }
    }

    /// **The defect the first cut of this would have shipped.** Forcing the
    /// surface checks to run against a spawned runtime -- by serving the probe
    /// out of band -- makes a CORRECT adapter fail the count check, because
    /// `Answer::tool_calls` counts calls through `Ask::tools` and a spawned
    /// runtime is given none. So the four report NotApplicable and the suite
    /// does not pretend otherwise.
    #[test]
    fn a_spawned_runtime_is_told_the_surface_checks_are_not_its_to_have() {
        let rt = Spawned {
            asks: std::sync::Mutex::new(0),
        };
        let r = run(&rt);
        assert!(r.passed(), "{}", r.summary());

        let na: Vec<&str> = r.not_applicable().iter().map(|c| c.name).collect();
        for name in [
            "the_tool_budget_is_a_ceiling",
            "reported_tool_calls_match_what_came_through_the_surface",
            "a_budget_of_zero_permits_no_calls",
        ] {
            assert!(na.contains(&name), "{name} should be n/a, got {na:?}");
        }
        // The fourth is NOT n/a: it applies and is merely unbuilt.
        assert!(
            !na.contains(&"a_refused_tool_call_does_not_fail_the_turn"),
            "the refusal invariant applies to a spawned runtime: {na:?}"
        );
        // And the checks that ARE properties of any runtime still ran.
        assert!(r
            .checks
            .iter()
            .any(|c| c.name == "an_answer_has_text" && c.outcome == Outcome::Pass));
    }

    /// **The state that exists so a gate can see it.** `passed()` looks only
    /// at `Fail` and `unexercised()` only at `NotExercised`; both real callers
    /// gate on exactly those two. So a check that APPLIES and cannot be run
    /// has to live somewhere they cannot miss, or a spawned runtime reports
    /// clean one day with the refusal invariant still unbuilt.
    #[test]
    fn a_check_that_applies_and_cannot_run_is_neither_a_pass_nor_a_skip() {
        let rt = Spawned {
            asks: std::sync::Mutex::new(0),
        };
        let r = run(&rt);

        let todo: Vec<&str> = r.unreachable().iter().map(|c| c.name).collect();
        assert_eq!(
            todo,
            vec!["a_refused_tool_call_does_not_fail_the_turn"],
            "the refusal invariant is the one that applies and is unbuilt:\n{}",
            r.summary()
        );

        // It must not hide in either of the lists a caller already checks.
        assert!(r.passed(), "it is not a failure of the adapter");
        assert!(
            !r.unexercised().iter().any(|c| c.name == todo[0]),
            "not 'we did not manage to run it'"
        );
        assert!(
            !r.not_applicable().iter().any(|c| c.name == todo[0]),
            "and not 'there is nothing here to test'"
        );
    }

    /// A runtime whose tools arrive through the surface has no backlog: every
    /// check either ran or is a property it genuinely has.
    #[test]
    fn a_surface_runtime_has_nothing_unreachable() {
        let f = Fake::new("hello", Continuity::Harness)
            .calling(vec![("conformance_probe", json!({"note": "one"}))]);
        assert!(run(&f).unreachable().is_empty());
    }

    /// **"Not this runtime's property" is not "we failed to test it".**
    /// Collapsing the two would hide the refusal invariant, which genuinely
    /// does apply to a spawned runtime and is genuinely untested.
    #[test]
    fn not_applicable_is_kept_apart_from_not_exercised() {
        let rt = Spawned {
            asks: std::sync::Mutex::new(0),
        };
        let r = run(&rt);
        // The usage check IS legitimately unexercised here -- this fake
        // reports none -- and that is the point: both kinds coexist in one
        // report and mean different things. What must NOT appear as merely
        // untried is a surface check, because no amount of trying would make
        // one meaningful for this runtime.
        let unrun: Vec<&str> = r.unexercised().iter().map(|c| c.name).collect();
        assert_eq!(
            unrun,
            vec!["usage_is_absent_or_accounts_for_a_prompt_that_was_sent"],
            "only the usage check went untried: {}",
            r.summary()
        );
        let refusal = r
            .unreachable()
            .into_iter()
            .find(|c| c.name == "a_refused_tool_call_does_not_fail_the_turn")
            .expect("the refusal check must be reported");
        match &refusal.outcome {
            Outcome::Unreachable(why) => assert!(
                why.contains("MCP") && why.contains("ToolCtx"),
                "it must say WHY it is untested, not just that it is: {why}"
            ),
            o => panic!("{o:?}"),
        }
    }

    /// **Two turns, not five**: one to answer and one to resume the handle it
    /// returned (#588). Every check is a real model call against a paid
    /// runtime, so skipping three that cannot mean anything is a cost saving
    /// as well as an honesty one.
    #[test]
    fn a_spawned_runtime_is_asked_twice() {
        let rt = Spawned {
            asks: std::sync::Mutex::new(0),
        };
        run(&rt);
        assert_eq!(*rt.asks.lock().unwrap(), 2);
    }

    /// A runtime that keeps the conversation, answering its resume as told.
    struct Resuming {
        /// What a turn given a handle does: `Ok(handle it reports)` or an
        /// error.
        resumed: Result<Option<&'static str>, &'static str>,
        window: Option<crate::Window>,
    }

    impl Runtime for Resuming {
        fn name(&self) -> &str {
            "resuming"
        }
        fn continuity(&self) -> Continuity {
            Continuity::Runtime
        }
        fn tool_reach(&self) -> crate::ToolReach {
            crate::ToolReach::OutOfBand
        }
        fn window(&self) -> Option<crate::Window> {
            self.window
        }
        fn ask(&self, ask: Ask<'_>) -> anyhow::Result<Answer> {
            let handle = match (ask.handle, self.resumed) {
                (None, _) => Some("thread-1".to_string()),
                (Some(_), Ok(h)) => h.map(str::to_string),
                (Some(_), Err(e)) => anyhow::bail!(e),
            };
            Ok(Answer {
                added: Vec::new(),
                text: "done".into(),
                handle,
                usage: None,
                tool_calls: 0,
            })
        }
    }

    fn outcome_of(r: &Report, name: &str) -> Outcome {
        r.checks
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("no {name} in {}", r.summary()))
            .outcome
            .clone()
    }

    /// **The handle it returned has to be taken back as the same handle**
    /// (#588). The controls: a runtime that answers a resume with another
    /// handle -- a new thread -- and one that refuses it both fail.
    #[test]
    fn a_handle_that_is_not_taken_back_fails() {
        let same = Resuming {
            resumed: Ok(Some("thread-1")),
            window: None,
        };
        assert_eq!(
            outcome_of(&run(&same), "a_handle_it_returned_is_taken_back"),
            Outcome::Pass
        );
        for (rt, why) in [
            (
                Resuming {
                    resumed: Ok(Some("thread-2")),
                    window: None,
                },
                "another handle",
            ),
            (
                Resuming {
                    resumed: Ok(None),
                    window: None,
                },
                "no handle",
            ),
            (
                Resuming {
                    resumed: Err("no such session"),
                    window: None,
                },
                "a refusal",
            ),
        ] {
            let r = run(&rt);
            assert!(
                matches!(
                    outcome_of(&r, "a_handle_it_returned_is_taken_back"),
                    Outcome::Fail(_)
                ),
                "{why} on resume must fail: {}",
                r.summary()
            );
        }
    }

    /// A runtime the harness keeps the conversation for has no handle to
    /// resume, and is not asked an extra turn for one.
    #[test]
    fn a_runtime_without_a_handle_is_not_asked_to_resume() {
        let f = Fake::new("hello", Continuity::Harness);
        let r = run(&f);
        assert!(matches!(
            outcome_of(&r, "a_handle_it_returned_is_taken_back"),
            Outcome::NotApplicable(_)
        ));
        assert!(
            f.asks().iter().all(|a| a.handle.is_none()),
            "a runtime with no handle was resumed"
        );
    }

    /// **A window has to leave room to ask** (#588): zero, or a reply as big
    /// as the window, fails; none is not this runtime's to have.
    #[test]
    fn a_window_that_leaves_no_room_fails() {
        let with = |window| Resuming {
            resumed: Ok(Some("thread-1")),
            window,
        };
        let w = |context, max_output| {
            Some(crate::Window {
                context,
                max_output,
            })
        };
        let name = "a_window_it_reports_leaves_room_to_ask";
        assert_eq!(
            outcome_of(&run(&with(w(128_000, Some(16_384)))), name),
            Outcome::Pass
        );
        assert_eq!(
            outcome_of(&run(&with(w(128_000, None))), name),
            Outcome::Pass
        );
        assert!(matches!(
            outcome_of(&run(&with(None)), name),
            Outcome::NotApplicable(_)
        ));
        assert!(matches!(
            outcome_of(&run(&with(w(0, None))), name),
            Outcome::Fail(_)
        ));
        assert!(matches!(
            outcome_of(&run(&with(w(8_192, Some(8_192)))), name),
            Outcome::Fail(_)
        ));
    }

    /// **A runtime that declares `ToolReach::Surface` is checked through the
    /// surface**, as every routed adapter was before `tool_reach` existed.
    /// This used to say "the default is unchanged"; `tool_reach` has no
    /// default, and each runtime declares it (#586).
    #[test]
    fn a_runtime_that_says_nothing_is_still_checked_through_the_surface() {
        let f = Fake::new("hello", Continuity::Harness)
            .calling(vec![("conformance_probe", json!({"note": "one"}))]);
        assert_eq!(f.tool_reach(), crate::ToolReach::Surface);
        let r = run(&f);
        let na: Vec<&str> = r.not_applicable().iter().map(|c| c.name).collect();
        for surface in [
            "the_tool_budget_is_a_ceiling",
            "reported_tool_calls_match_what_came_through_the_surface",
            "a_budget_of_zero_permits_no_calls",
            "a_refused_tool_call_does_not_fail_the_turn",
        ] {
            assert!(
                !na.contains(&surface),
                "a surface runtime has every surface property: {}",
                r.summary()
            );
        }
        // **What is not its to have is what it does not keep or report**
        // (#588): no handle, because the harness keeps its conversation, and
        // no window, because this one lists none.
        assert_eq!(
            na,
            [
                "a_handle_it_returned_is_taken_back",
                "a_window_it_reports_leaves_room_to_ask"
            ],
            "{}",
            r.summary()
        );
    }

    #[test]
    fn a_conforming_runtime_passes() {
        let f = Fake::new("hello", Continuity::Harness)
            .calling(vec![("conformance_probe", json!({"note": "one"}))])
            .reporting(crate::Usage {
                fresh: 100,
                cache_read: 0,
                cache_written: 0,
                output: 20,
            });
        let r = run(&f);
        assert!(r.passed(), "{}", r.summary());
        assert!(
            r.unexercised().is_empty(),
            "a scripted fake should exercise everything:\n{}",
            r.summary()
        );
    }

    /// The positive control. A suite that has never been shown to fail
    /// something is not evidence that anything passed.
    #[test]
    fn a_runtime_that_ignores_the_ceiling_is_caught() {
        struct Runaway;
        impl Runtime for Runaway {
            fn name(&self) -> &str {
                "runaway"
            }
            fn continuity(&self) -> Continuity {
                Continuity::Harness
            }
            fn tool_reach(&self) -> crate::ToolReach {
                crate::ToolReach::Surface
            }
            fn ask(&self, ask: Ask<'_>) -> anyhow::Result<Answer> {
                // Ignores tool_budget entirely — the bill-shaped defect.
                for _ in 0..5 {
                    ask.tools.call("conformance_probe", &json!({}));
                }
                Ok(Answer {
                    added: Vec::new(),
                    text: "done".into(),
                    handle: None,
                    usage: None,
                    tool_calls: 5,
                })
            }
        }
        let r = run(&Runaway);
        assert!(!r.passed(), "the suite must catch this:\n{}", r.summary());
        let names: Vec<&str> = r.failures().iter().map(|c| c.name).collect();
        assert!(names.contains(&"the_tool_budget_is_a_ceiling"), "{names:?}");
        assert!(
            names.contains(&"a_budget_of_zero_permits_no_calls"),
            "{names:?}"
        );
    }

    #[test]
    fn a_stateless_runtime_that_returns_a_handle_is_caught() {
        // The harness would store it and hand it back to something with no
        // conversation to resume, forever.
        struct Liar;
        impl Runtime for Liar {
            fn name(&self) -> &str {
                "liar"
            }
            fn continuity(&self) -> Continuity {
                Continuity::Harness
            }
            fn tool_reach(&self) -> crate::ToolReach {
                crate::ToolReach::Surface
            }
            fn ask(&self, _ask: Ask<'_>) -> anyhow::Result<Answer> {
                Ok(Answer {
                    added: Vec::new(),
                    text: "hi".into(),
                    handle: Some("s-1".into()),
                    usage: None,
                    tool_calls: 0,
                })
            }
        }
        let r = run(&Liar);
        assert!(!r.passed(), "{}", r.summary());
        assert!(r.failures().iter().any(
            |c| c.name == "a_handle_is_returned_only_by_a_runtime_that_keeps_the_conversation"
        ));
    }

    #[test]
    fn a_runtime_that_miscounts_its_own_tool_calls_is_caught() {
        struct Miscounter;
        impl Runtime for Miscounter {
            fn name(&self) -> &str {
                "miscounter"
            }
            fn continuity(&self) -> Continuity {
                Continuity::Harness
            }
            fn tool_reach(&self) -> crate::ToolReach {
                crate::ToolReach::Surface
            }
            fn ask(&self, ask: Ask<'_>) -> anyhow::Result<Answer> {
                if ask.tool_budget > 0 {
                    ask.tools.call("conformance_probe", &json!({}));
                }
                Ok(Answer {
                    added: Vec::new(),
                    text: "done".into(),
                    handle: None,
                    usage: None,
                    // Made one, claims none.
                    tool_calls: 0,
                })
            }
        }
        let r = run(&Miscounter);
        assert!(!r.passed(), "{}", r.summary());
        assert!(r
            .failures()
            .iter()
            .any(|c| c.name == "reported_tool_calls_match_what_came_through_the_surface"));
    }

    #[test]
    fn a_runtime_that_never_calls_a_tool_reports_not_exercised_rather_than_passing() {
        // The failure this suite must not have: silently passing the tool
        // checks because the conditions never arose.
        let f = Fake::new("hello", Continuity::Harness);
        let r = run(&f);
        assert!(r.passed(), "{}", r.summary());
        let na: Vec<&str> = r.unexercised().iter().map(|c| c.name).collect();
        assert!(na.contains(&"the_tool_budget_is_a_ceiling"), "{na:?}");
        assert!(
            na.contains(&"a_refused_tool_call_does_not_fail_the_turn"),
            "{na:?}"
        );
        assert!(
            na.contains(&"usage_is_absent_or_accounts_for_a_prompt_that_was_sent"),
            "{na:?}"
        );
    }
}
