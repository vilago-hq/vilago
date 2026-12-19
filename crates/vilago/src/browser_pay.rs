//! **A press on a website that would pay asks first** (#2040; Yuki, 25 Nov:
//! "paying on a website should ask"). The harness's half of
//! `vilago_browser::pay`: its relay holds a press that looks like paying and
//! puts it here.
//!
//! - **A yes for exactly this press, once**: kept by [`allow`] when the person
//!   says yes on the card, spent by the next press of the same agent, site and
//!   button ([`vilago_core::browser_pay`]).
//! - **Otherwise a card**: an `Action::BrowserPay`, asked in the person's
//!   one-to-one like a held request, with its row waiting for the answer
//!   (`held::wait_for`), which hands it back on a yes and fails it on a no.
//! - **The press is refused at once**, in words that tell the agent what to
//!   do: agent-browser gives up on a call after seconds, and a person may
//!   take an hour, so the press can't wait for the tap.

use anyhow::Result;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use vilago_browser::pay::{PayAnswer, PayAsk, PayGate};
use vilago_core::actions::{Action, BrowserPay};
use vilago_core::{ConvId, InstanceKey, TaskId, TurnId};

/// **The hook a turn's tools carry** (`ToolCtx::pay`): the gate for the
/// browser this turn starts.
pub(crate) fn hook(home: &Path) -> vilago_tools::PayHook {
    let home = home.to_path_buf();
    Arc::new(move |ctx: &vilago_tools::ToolCtx| {
        Arc::new(Gate {
            home: home.clone(),
            by: ctx.instance.clone(),
            conv: ctx.conv.clone(),
            turn: ctx.turn.clone(),
            task: ctx.task.clone(),
            person: ctx.person_name(&ctx.instance.human),
        }) as Arc<dyn PayGate>
    })
}

/// What the agent does next, after a held press.
const NEXT: &str = "A card asks them, and a task you're working now waits for their answer: \
                    stop this turn here, and don't fail or close the task -- it comes back to \
                    you with their answer. On a yes, press the same button on the same site \
                    again, and it goes through once.";

pub(crate) struct Gate {
    home: PathBuf,
    by: InstanceKey,
    conv: ConvId,
    turn: TurnId,
    task: Option<TaskId>,
    person: String,
}

impl PayGate for Gate {
    fn ask(&self, what: &PayAsk) -> PayAnswer {
        if vilago_core::browser_pay::spend(
            &self.home,
            &self.by.human.0,
            &self.by.agent.0,
            &what.site,
            &what.button,
        ) {
            return PayAnswer::Go;
        }
        match self.put(what) {
            Ok(said) => PayAnswer::Held(said),
            Err(e) => PayAnswer::Held(format!(
                "vilago: this press would pay, and could not be put to {}: {e:#}. Nothing was \
                 pressed; say so, and don't try it again.",
                self.person
            )),
        }
    }
}

impl Gate {
    /// **The press put to its person as a card**, its row waiting; the same
    /// press asked again is the same card.
    fn put(&self, what: &PayAsk) -> Result<String> {
        let action = Action::BrowserPay(BrowserPay {
            by: self.by.clone(),
            site: what.site.clone(),
            button: what.button.clone(),
            why: what.why.clone(),
            total: what.total.clone(),
            task: self.task.clone(),
        });
        let questions = vilago_core::Questions::open(&self.home)?;
        let key = &self.by;
        if questions
            .actions
            .waiting_same(&key.agent, &action)?
            .is_some()
        {
            return Ok(format!(
                "You pressed this already, and it waits for {}'s yes. {NEXT}",
                self.person
            ));
        }
        if questions.open_own(&key.agent)? >= vilago_tools::MAX_WAITING {
            anyhow::bail!(
                "{} requests are waiting on {} already",
                vilago_tools::MAX_WAITING,
                self.person
            );
        }
        let p = questions.actions.propose_as_with_reason(
            &key.human, &key.agent, &self.conv, &self.turn, action, false, None,
        )?;
        crate::held::wait_for(&self.home, p.seq, self.task.as_ref())?;
        println!(
            "vilago: asking {} about a press of {key}'s that would pay on {} ({})",
            key.human.0, what.site, p.seq
        );
        Ok(format!(
            "vilago: pressing {:?} on {} would pay ({}), so it waits for {}'s yes. {NEXT}",
            what.button, what.site, what.why, self.person
        ))
    }
}

/// **A press's yes, kept** (`questions::run_action`) for its agent's next
/// identical press, and what the chat is told.
pub(crate) fn allow(home: &Path, request: u64, p: &BrowserPay) -> Result<String> {
    vilago_core::browser_pay::keep(
        home,
        vilago_core::browser_pay::Yes {
            id: format!("actions:{request}"),
            human: p.by.human.0.clone(),
            agent: p.by.agent.0.clone(),
            site: p.site.clone(),
            button: p.button.clone(),
            at: vilago_core::now(),
        },
    )?;
    let back = p
        .task
        .as_ref()
        .map(|t| format!(" {} is back with me, to press it.", t.0))
        .unwrap_or_else(|| " Ask me to press it again.".to_string());
    Ok(format!(
        "Allowed once: {:?} on {}.{back}",
        vilago_core::text::one_line(&p.button, 80),
        vilago_core::text::one_line(&p.site, 80)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate(home: &Path) -> Gate {
        Gate {
            home: home.to_path_buf(),
            by: InstanceKey::new("yuki", "j1"),
            conv: ConvId("crew".into()),
            turn: TurnId::message("m@x"),
            task: Some(TaskId("t7".into())),
            person: "Yuki".into(),
        }
    }

    fn ask(button: &str) -> PayAsk {
        PayAsk {
            site: "shop.example".into(),
            button: button.into(),
            total: Some("Total: $40.00".into()),
            why: "its words say it places the order or pays".into(),
        }
    }

    /// **A press that would pay is put to its person as a once-only card**,
    /// the press is refused at once in words that say what to do, the row
    /// waits, and the same press asked again is the same card.
    #[test]
    fn a_held_press_is_a_card_and_asked_once() {
        let home = vilago_core::test_support::scratch("pay-gate-card");
        let g = gate(&home);
        let PayAnswer::Held(said) = g.ask(&ask("Place order")) else {
            panic!("held");
        };
        assert!(said.contains("waits for Yuki's yes"), "{said}");
        assert!(
            said.contains("press the same button on the same site again"),
            "{said}"
        );
        let waiting = vilago_core::OwnerActions::open(&home)
            .unwrap()
            .waiting_all()
            .unwrap();
        assert_eq!(waiting.len(), 1);
        let Action::BrowserPay(p) = &waiting[0].proposal.what else {
            panic!("a browser press");
        };
        assert_eq!(
            (p.site.as_str(), p.button.as_str()),
            ("shop.example", "Place order")
        );
        assert_eq!(p.total.as_deref(), Some("Total: $40.00"));
        assert_eq!(waiting[0].proposal.what.do_line(), "Allow it once");
        let again = g.ask(&ask("Place order"));
        assert!(
            matches!(&again, PayAnswer::Held(s) if s.contains("already")),
            "{again:?}"
        );
        assert_eq!(
            vilago_core::OwnerActions::open(&home)
                .unwrap()
                .waiting_all()
                .unwrap()
                .len(),
            1,
            "one card"
        );
    }

    /// **A yes lets that press through once**, and not another site's or
    /// button's.
    #[test]
    fn a_yes_lets_the_same_press_through_once() {
        let home = vilago_core::test_support::scratch("pay-gate-yes");
        let g = gate(&home);
        let p = BrowserPay {
            by: g.by.clone(),
            site: "shop.example".into(),
            button: "Place order".into(),
            why: "x".into(),
            total: None,
            task: None,
        };
        let said = allow(&home, 5, &p).unwrap();
        assert!(said.contains("Allowed once"), "{said}");
        assert!(
            matches!(g.ask(&ask("Pay now")), PayAnswer::Held(_)),
            "another button"
        );
        assert_eq!(g.ask(&ask("Place order")), PayAnswer::Go);
        assert!(
            matches!(g.ask(&ask("Place order")), PayAnswer::Held(_)),
            "once"
        );
    }

    /// **A yes for a page with no web address is spent only there** (#2067):
    /// its site is the page's kind, which no website's host can be, so the
    /// same button pressed on a real site is still held.
    #[test]
    fn a_yes_for_a_page_with_no_host_is_not_spent_on_a_website() {
        let home = vilago_core::test_support::scratch("pay-gate-no-host");
        let g = gate(&home);
        let site = vilago_browser::pay::site_of(&vilago_browser::pay::Seen {
            url: "data:text/html,<button>Place order</button>".into(),
            ..Default::default()
        });
        assert_eq!(site, "(a data: page)");
        let p = BrowserPay {
            by: g.by.clone(),
            site: site.clone(),
            button: "Place order".into(),
            why: "x".into(),
            total: None,
            task: None,
        };
        assert!(allow(&home, 5, &p).unwrap().contains("(a data: page)"));
        let on = |site: &str| PayAsk {
            site: site.into(),
            ..ask("Place order")
        };
        for real in ["shop.example", "localhost", "127.0.0.1", "data", ""] {
            assert!(
                matches!(g.ask(&on(real)), PayAnswer::Held(_)),
                "spent on {real:?}"
            );
        }
        assert_eq!(g.ask(&on(&site)), PayAnswer::Go, "kept for its own page");
    }
}
