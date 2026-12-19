//! What a message is, read once for the whole room.
//!
//! **A reading is a claim, never a fact.** The harness records it and acts on
//! it; the model that produced it owns none of the ledger. A wrong reading
//! misroutes one message, where a wrong RULE is wrong the same way forever --
//! see ADR 0005, and the seven rules in it that each encoded a judgement and
//! each broke in a day of live use.
//!
//! This module is the shape and the comparison. It runs no model and reads no
//! clock, so a test can drive it in a microsecond.

use serde::{Deserialize, Serialize};

use crate::AgentId;

/// How many answers a message wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// Aimed at one particular agent. `Reading::aimed_at` says which.
    Directed,
    /// Wants one answer that somebody gets right, however many could give it.
    OneAnswer,
    /// Wants EVERY agent's own -- a joke each, an opinion each, a sound-off.
    /// Several different answers are the point.
    EachTheirOwn,
    /// Wants no answer at all: thanks, an acknowledgement, or the person saying
    /// something rather than asking.
    None,
}

/// What a reading claims about one message.
// **No `Eq`: `confidence` is an `f64`.** Nothing compares whole readings for
// equality outside tests; `readings_agree` compares `kind` and `aimed_at`,
// which is the comparison the ensemble actually means.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    pub kind: Kind,
    /// Set when `kind` is [`Kind::Directed`]. Not required to be: a reading that
    /// names an agent for any other kind is recorded as it came, and the
    /// disagreement below is what notices.
    #[serde(default)]
    pub aimed_at: Option<AgentId>,
    /// One line, in the model's words. Recorded so a person reading the
    /// timeline can see why, not so anything can act on it.
    #[serde(default)]
    pub why: String,
    /// **Whether this message creates work**, and the only thing that starts an
    /// extractor.
    ///
    /// Rows come out of the TRIAGE call today -- `assign_task` is one of its
    /// two tools -- so a routing that skips triage stops the board with nothing
    /// saying so. This is what replaces that, and it is why the reading asks a
    /// third question at all.
    ///
    /// MEASURED 2026-09-20: a third question is free. Two questions ran 264ms
    /// median over twenty items and three ran 230ms, because the decisions
    /// endpoint answers all of them in one round trip.
    ///
    /// `false` when absent, which is the safe direction for a reader that did
    /// not answer it: no extractor runs, and the fallback path raises rows the
    /// way it does today.
    #[serde(default)]
    pub work: bool,
    /// How far above a coin toss this reading is, when the model says.
    ///
    /// **A margin, not a probability.** MEASURED against the decisions
    /// endpoint 2026-09-20: `confidence = 2 * p(chosen) - 1` for a two-way
    /// question, exact to the two decimals it returns. So 0.00 is a coin toss,
    /// 0.50 is p = 0.75, 0.70 is p = 0.85. Reading it as a probability is how
    /// a review of #185 concluded the field was incoherent.
    ///
    /// `None` from a chat model, which reports no such number -- so a `None`
    /// here means "did not say", never "not confident". Both are absent from
    /// the fast path, and only one of them should be.
    #[serde(default)]
    pub confidence: Option<f64>,
}

/// What the harness can compute without asking anybody.
///
/// **Facts about the envelope and about the harness's own actions**, handed to
/// the reader as evidence and used afterwards to check what came back. An
/// `@mention` is a strong signal and NOT a fact: "j1 already covered this, so
/// can everyone else weigh in?" names j1 and is addressed to everyone but j1.
#[derive(Clone, Debug, Default)]
pub struct Signals {
    /// Agents the text names, by the same rule `addressed()` uses.
    pub names: Vec<AgentId>,
    /// The message this one quotes, when the client recorded one. The only
    /// hard fact about linking there is.
    pub quotes: Option<String>,
}

/// Where a reading and the computed signals disagree.
///
/// **This is the acceptance test.** Running the reader beside the existing walk
/// and "comparing what it claims against what the walk did" is a judgement call
/// every time; how often it contradicts something we can compute is a number.
/// Near zero means the reader is at least as good as the rules we ship. Often,
/// and right, is the case for switching. Often, and wrong, means the prompt is
/// wrong and we learned it with nothing depending on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Disagreement {
    /// The text names exactly one agent and the reading aimed elsewhere.
    NamedButAimedElsewhere {
        named: AgentId,
        aimed: Option<AgentId>,
    },
    /// Nothing was named and the reading aimed at somebody anyway. NOT an
    /// error: this is the unnamed follow-up, the case the reader exists for,
    /// and the one the rules get wrong. Counted so it can be counted.
    UnnamedButAimed { aimed: AgentId },
    /// `Directed` with nobody to direct it to.
    DirectedAtNobody,
}

impl Reading {
    /// How this reading differs from what the harness already knew.
    pub fn against(&self, signals: &Signals) -> Option<Disagreement> {
        if self.kind == Kind::Directed && self.aimed_at.is_none() {
            return Some(Disagreement::DirectedAtNobody);
        }
        match (signals.names.as_slice(), &self.aimed_at) {
            // Exactly one name, and the reading went elsewhere. Two names is
            // not a disagreement: a message naming two agents can be aimed at
            // either, or at neither.
            ([named], aimed) if Some(named) != aimed.as_ref() => {
                Some(Disagreement::NamedButAimedElsewhere {
                    named: named.clone(),
                    aimed: aimed.clone(),
                })
            }
            ([], Some(aimed)) => Some(Disagreement::UnnamedButAimed {
                aimed: aimed.clone(),
            }),
            _ => None,
        }
    }
}

/// What the harness does with a reading, when it is allowed to act on one.
///
/// **Every variant but [`Route::Walk`] skips the per-agent triage call.** `Walk`
/// is the fallback and means exactly today's behaviour -- see the design,
/// `docs/designs/2026-09-20-fast-triage-lld.md` §3, where the list of things
/// that produce it IS the accuracy floor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// One named agent answers. Nobody else is asked.
    One(AgentId),
    /// One agent answers and the ring chooses which. The label says HOW MANY,
    /// not who, so this is the one route whose outcome the reader's accuracy
    /// does not bound.
    Someone,
    /// Every agent answers, in parallel.
    Everyone,
    /// Today's ring walk, unchanged.
    Walk(&'static str),
}

impl Reading {
    /// How to run the round, or [`Route::Walk`] to run it as today.
    ///
    /// **`members` is the harness's fact and the reading's claim is checked
    /// against it.** A reading may name anybody -- it is handed a roster and
    /// asked to pick, and nothing stops it picking a name that has left the
    /// room or was never in it. Routing to an agent who is not here would be a
    /// round offered to nobody, which is the silence this whole change is
    /// trying to reduce.
    ///
    /// **`none` walks rather than staying silent** (owner, 2026-09-20). It is
    /// the label whose error is silence at a person, and the one the reader is
    /// measurably worst at: five of its eight misses on `evals/reader` were
    /// greetings labelled `none` when one hello was due.
    pub fn route(&self, members: &[AgentId]) -> Route {
        match self.kind {
            Kind::Directed => match &self.aimed_at {
                Some(a) if members.contains(a) => Route::One(a.clone()),
                Some(_) => Route::Walk("it named an agent that is not in this room"),
                None => Route::Walk("directed at nobody"),
            },
            Kind::OneAnswer => Route::Someone,
            Kind::EachTheirOwn => Route::Everyone,
            Kind::None => {
                Route::Walk("it read as wanting no answer, which is the one to be sure of")
            }
        }
    }
}

/// Pull the reading out of whatever the model wrote around it.
///
/// Models fence JSON, prefix it, and explain it. The first `{` to the last `}`
/// is what an eval harness over 120 items needed and it is what this needs.
pub fn parse(text: &str) -> Option<Reading> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str(&text[start..=end]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> AgentId {
        AgentId(s.into())
    }

    fn read(kind: Kind, aimed: Option<&str>) -> Reading {
        Reading {
            kind,
            aimed_at: aimed.map(a),
            why: String::new(),
            work: false,
            confidence: None,
        }
    }

    /// **The routes that skip triage, and they are the point of the change.**
    #[test]
    fn a_reading_says_who_answers() {
        let members = [a("j1"), a("j2"), a("pa")];
        assert_eq!(
            read(Kind::Directed, Some("j2")).route(&members),
            Route::One(a("j2"))
        );
        assert_eq!(read(Kind::OneAnswer, None).route(&members), Route::Someone);
        assert_eq!(
            read(Kind::EachTheirOwn, None).route(&members),
            Route::Everyone
        );
    }

    /// **Every one of these is the accuracy floor**: a route that falls through
    /// runs today's walk, so the worst case is today's behaviour plus one
    /// reading. Red if any of them ever starts routing instead.
    #[test]
    fn anything_uncertain_runs_todays_walk() {
        let members = [a("j1"), a("j2")];

        // A name the room does not have. The reading is handed a roster and
        // asked to pick; nothing stops it picking somebody who left, and
        // routing there is a round offered to nobody.
        assert!(matches!(
            read(Kind::Directed, Some("scout")).route(&members),
            Route::Walk(_)
        ));

        // Directed at nobody is not a route, it is a contradiction.
        assert!(matches!(
            read(Kind::Directed, None).route(&members),
            Route::Walk(_)
        ));

        // **`none` walks rather than staying silent** -- owner, 2026-09-20.
        // Five of the reader's eight misses on `evals/reader` were greetings
        // labelled `none` when one hello was due, so this is the label whose
        // error is the failure the room is most afraid of.
        assert!(matches!(
            read(Kind::None, None).route(&members),
            Route::Walk(_)
        ));

        // And the reason is carried, because a round that did not take the fast
        // path should say why in the log rather than look like one that did.
        for r in [
            read(Kind::Directed, Some("scout")),
            read(Kind::Directed, None),
            read(Kind::None, None),
        ] {
            let Route::Walk(why) = r.route(&members) else {
                panic!("expected a fallback")
            };
            assert!(!why.is_empty(), "a fallback must say why");
        }
    }

    /// **`acted` and `routed` are different questions, and an earlier cut
    /// conflated them.** `acted` says the ensemble chose this reading; `routed`
    /// says the walk then used it. Every fallback here is a round where a
    /// reading is chosen and steers nothing, so a marker that cannot tell them
    /// apart counts every round as routed and measures nothing.
    ///
    /// This is the signal the design's safety claim is checked against on live
    /// traffic, which is why it has a test rather than a comment.
    #[test]
    fn a_chosen_reading_does_not_mean_a_routed_round() {
        let members = [a("j1"), a("j2")];
        let routes = |r: Reading| !matches!(r.route(&members), Route::Walk(_));

        // Chosen and used.
        assert!(routes(read(Kind::Directed, Some("j1"))));
        assert!(routes(read(Kind::OneAnswer, None)));
        assert!(routes(read(Kind::EachTheirOwn, None)));

        // Chosen and NOT used. Each of these is a round the old marker would
        // have called routed.
        assert!(!routes(read(Kind::None, None)));
        assert!(!routes(read(Kind::Directed, Some("somebody-else"))));
        assert!(!routes(read(Kind::Directed, None)));
    }

    /// An empty room cannot be routed into, whatever the reading says.
    #[test]
    fn a_room_with_nobody_in_it_walks() {
        assert!(matches!(
            read(Kind::Directed, Some("j1")).route(&[]),
            Route::Walk(_)
        ));
    }

    /// `work` defaults false, which is the safe direction: a reader that did
    /// not answer the question starts no extractor, and the fallback raises
    /// rows the way it does today.
    #[test]
    fn a_reading_that_says_nothing_about_work_creates_none() {
        let r = parse(r#"{"kind":"one-answer"}"#).expect("work is optional");
        assert!(!r.work);
        let r = parse(r#"{"kind":"one-answer","work":true}"#).unwrap();
        assert!(r.work);
    }

    #[test]
    fn a_fenced_reading_still_parses() {
        let r = parse("```json\n{\"kind\":\"directed\",\"aimed_at\":\"scout\",\"why\":\"x\"}\n```")
            .expect("models fence their JSON and that is not a failure");
        assert_eq!(r.kind, Kind::Directed);
        assert_eq!(r.aimed_at, Some(a("scout")));
    }

    #[test]
    fn a_reading_without_an_addressee_parses() {
        let r = parse(r#"{"kind": "each-their-own"}"#).expect("aimed_at and why are optional");
        assert_eq!(r.kind, Kind::EachTheirOwn);
        assert_eq!(r.aimed_at, None);
    }

    #[test]
    fn prose_with_no_json_is_not_a_reading() {
        assert!(parse("I think this is directed at scout.").is_none());
        assert!(parse("").is_none());
    }

    #[test]
    fn agreeing_with_the_signals_is_silence() {
        let named = Signals {
            names: vec![a("j1")],
            quotes: None,
        };
        let r = Reading {
            kind: Kind::Directed,
            aimed_at: Some(a("j1")),
            why: String::new(),
            work: false,
            confidence: None,
        };
        assert_eq!(r.against(&named), None);
    }

    #[test]
    fn aiming_past_the_one_name_in_the_text_is_a_disagreement() {
        // The case worth catching: the text says j1 and the reading says scout.
        let r = Reading {
            kind: Kind::Directed,
            aimed_at: Some(a("scout")),
            why: String::new(),
            work: false,
            confidence: None,
        };
        assert_eq!(
            r.against(&Signals {
                names: vec![a("j1")],
                quotes: None
            }),
            Some(Disagreement::NamedButAimedElsewhere {
                named: a("j1"),
                aimed: Some(a("scout"))
            })
        );
    }

    #[test]
    fn two_names_is_not_a_disagreement_whoever_it_aims_at() {
        // "@pa can you find out what models j1 and scout use" names three and
        // is aimed at one. Nothing computable says which.
        let two = Signals {
            names: vec![a("j1"), a("scout")],
            quotes: None,
        };
        for aim in [Some(a("j1")), Some(a("scout")), None] {
            let r = Reading {
                kind: if aim.is_some() {
                    Kind::Directed
                } else {
                    Kind::OneAnswer
                },
                aimed_at: aim,
                why: String::new(),
                work: false,
                confidence: None,
            };
            assert_eq!(r.against(&two), None);
        }
    }

    #[test]
    fn the_unnamed_follow_up_is_recorded_not_condemned() {
        // "can you explain that again?" after an exchange with scout. The rules
        // we ship cannot get this right; it is the reason the reader exists. So
        // it is a DISAGREEMENT to be counted, never an error to be corrected.
        let r = Reading {
            kind: Kind::Directed,
            aimed_at: Some(a("scout")),
            why: String::new(),
            work: false,
            confidence: None,
        };
        assert_eq!(
            r.against(&Signals::default()),
            Some(Disagreement::UnnamedButAimed { aimed: a("scout") })
        );
    }

    #[test]
    fn directed_at_nobody_is_incoherent() {
        let r = Reading {
            kind: Kind::Directed,
            aimed_at: None,
            why: String::new(),
            work: false,
            confidence: None,
        };
        assert_eq!(
            r.against(&Signals::default()),
            Some(Disagreement::DirectedAtNobody)
        );
    }
}
