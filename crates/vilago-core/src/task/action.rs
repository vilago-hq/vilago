//! One name for each act on a row (#1575 step 4.1).

/// **Every act a row takes, by one name** (#1597): what a card's tap and
/// `task_act` name, what [`authorize`](super::authorize) rules on, and what a
/// [`State`](super::State) allows ([`State::allows`](super::State::allows)).
/// Its [`Action::as_str`] is the name on the wire, unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Action {
    Claim,
    Close,
    /// A close marked as a decision (#534).
    Decide,
    Decline,
    Fail,
    Reassign,
    Move,
    Cancel,
    Reopen,
    /// A deleted person's item, back (#1022).
    Restore,
    Note,
    /// A note, by its old name.
    Comment,
    /// A person's item, deleted (#1022).
    Delete,
    Title,
    When,
    Later,
    Notes,
    Now,
    Hand,
    Offer,
    /// What [`authorize`](super::authorize) rules an [`Action::Offer`]'s
    /// answer as (#1022 PR 7).
    OfferAnswer,
    Answer,
    Stop,
    Wait,
    /// **Goes next in its agent's lane** (#1649).
    Urgent,
    /// **Goes at once, pausing what runs** (#1649).
    Stat,
    /// **Neither** (#1649).
    NotUrgent,
    /// **A tag added** (#2080), by whoever may note the row.
    Tag,
    /// **A tag taken off** (#2080).
    Untag,
}

impl Action {
    /// Every act, in the order a card draws a state's: claim, close, decide,
    /// decline, fail, reassign, cancel, reopen, then the rest.
    pub const ALL: [Action; 29] = [
        Action::Claim,
        Action::Close,
        Action::Decide,
        Action::Decline,
        Action::Fail,
        Action::Reassign,
        Action::Move,
        Action::Cancel,
        Action::Reopen,
        Action::Restore,
        Action::Note,
        Action::Comment,
        Action::Delete,
        Action::Title,
        Action::When,
        Action::Later,
        Action::Notes,
        Action::Now,
        Action::Hand,
        Action::Offer,
        Action::OfferAnswer,
        Action::Answer,
        Action::Stop,
        Action::Wait,
        Action::Urgent,
        Action::Stat,
        Action::NotUrgent,
        Action::Tag,
        Action::Untag,
    ];

    /// Its name, as a tap and `task_act` send it.
    pub fn as_str(self) -> &'static str {
        match self {
            Action::Claim => "claim",
            Action::Close => "close",
            Action::Decide => "decide",
            Action::Decline => "decline",
            Action::Fail => "fail",
            Action::Reassign => "reassign",
            Action::Move => "move",
            Action::Cancel => "cancel",
            Action::Reopen => "reopen",
            Action::Restore => "restore",
            Action::Note => "note",
            Action::Comment => "comment",
            Action::Delete => "delete",
            Action::Title => "title",
            Action::When => "when",
            Action::Later => "later",
            Action::Notes => "notes",
            Action::Now => "now",
            Action::Hand => "hand",
            Action::Offer => "offer",
            Action::OfferAnswer => "offer_answer",
            Action::Answer => "answer",
            Action::Stop => "stop",
            Action::Wait => "wait",
            Action::Urgent => "urgent",
            Action::Stat => "stat",
            Action::NotUrgent => "not_urgent",
            Action::Tag => "tag",
            Action::Untag => "untag",
        }
    }
}

impl std::str::FromStr for Action {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Action::ALL
            .into_iter()
            .find(|a| a.as_str() == s)
            .ok_or_else(|| format!("unknown act {s:?}"))
    }
}

impl std::fmt::Display for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Every name, there and back** (#1597), each once, and an unknown
    /// one refused.
    #[test]
    fn every_action_round_trips_by_its_name() {
        let mut names = std::collections::BTreeSet::new();
        for a in Action::ALL {
            assert_eq!(a.as_str().parse::<Action>(), Ok(a), "{a:?}");
            assert_eq!(a.to_string(), a.as_str());
            assert!(names.insert(a.as_str()), "{a:?}'s name twice");
        }
        assert_eq!(
            "finish".parse::<Action>(),
            Err("unknown act \"finish\"".to_string())
        );
        assert!("".parse::<Action>().is_err());
        assert!("Claim".parse::<Action>().is_err(), "names are lower case");
    }
}
