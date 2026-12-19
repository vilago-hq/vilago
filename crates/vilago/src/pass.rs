//! **What an agent's reply says about whether it takes the turn** (#685): the
//! words a reply opens with to pass or to ask for every agent's answer, and the
//! checks the walk and the prompt make on them. They were in `serve.rs`, so the
//! walk (`ring`), the turn and the prompt imported the event loop's module for
//! a few string checks.

/// **Did this half of the turn decline?** Two rules, because the two halves
/// mean different things by silence.
///
/// TRIAGE is asked one question and produces no prose when it accepts, so
/// silence is YES -- only the token is a decline. THE ANSWER is asked to speak,
/// so silence there is an agent with nothing to say, which is a decline.
///
/// There used to be a third input, whether triage had put work on the board,
/// which overrode both: taking work was taking the turn. Triage puts nothing on
/// the board any more (#278), so a pass is only ever a pass.
pub(crate) fn triage_declined(reply: &str) -> bool {
    opens_with(reply, PASS_TOKEN)
}

/// See [`triage_declined`]. The answer's silence IS a decline.
pub(crate) fn answer_declined(reply: &str) -> bool {
    let t = reply.trim();
    t.is_empty() || opens_with(t, PASS_TOKEN)
}

/// The word an agent replies with to decline. n-way's `DeclineToken`, and the
/// same token its `IsDecline` matches.
pub(crate) const PASS_TOKEN: &str = "PASS";

/// Does this reply OPEN with `word`?
///
/// **Exact-match on the whole reply was fragile, and about to get worse.**
/// `"PASS"` declined and `"PASS - not mine"` did not -- it fell through as
/// text, which means taking the turn, so an agent that declined in the most
/// natural way possible was handed the floor. `"EVERYONE - he's asking each of
/// us"` silently failed to classify the round and cost the chorus. Neither
/// was hypothetical the moment triage was allowed to write a line of its own.
///
/// The LEADING RUN OF LETTERS, so any punctuation or dash after the word is
/// fine and `PASSAGE` is not `PASS`.
pub(crate) fn opens_with(reply: &str, word: &str) -> bool {
    reply
        .trim_start()
        .chars()
        .take_while(|c| c.is_alphabetic())
        .collect::<String>()
        .eq_ignore_ascii_case(word)
}

/// What the FIRST agent of a round writes when the message asks each agent for
/// its own answer rather than asking for one answer.
///
/// **Inferred once, by an agent, instead of matched by the harness.** A literal
/// scan for "everyone" would miss "go around the room", "what does each of you
/// think", "give me four takes" -- and would fire on "everyone knows that".
/// The first candidate runs a triage call whatever happens, so the reading
/// costs nothing extra, and it settles the question for the rest of the round.
pub(crate) const EVERYONE_TOKEN: &str = "EVERYONE";

#[cfg(test)]
mod tests {
    use super::*;

    /// Triage used to be able to take work, and taking work overrode a pass.
    /// It cannot any more (#278), so what the text says is all there is.
    #[test]
    fn a_pass_is_the_token_and_the_answers_silence_is_one_too() {
        // Silence: triage's means YES (it produces no prose when it accepts),
        // the answer's means "nothing to say", which is a decline.
        assert!(!triage_declined(""), "triage silence is an accept");
        assert!(answer_declined(""), "answer silence is a decline");

        // The token is a decline in both.
        for token in ["PASS", "pass", "  Pass  "] {
            assert!(triage_declined(token), "{token}");
            assert!(answer_declined(token), "{token}");
        }

        // A real reply is not a decline either way.
        assert!(!answer_declined("here is the joke"));
    }
}
