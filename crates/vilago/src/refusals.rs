//! **A provider's refusal, in words a person can act on** (#957; Yuki,
//! 2026-10-10). Every sentence about a [`Refused`] is written here, so the
//! room's notice, a one-to-one's repeat and a stopped work turn's line cannot
//! drift apart. See `docs/designs/2026-10-10-provider-refusals-lld.md`.

use std::path::Path;
use vilago_core::{HumanId, Kind, Refused, Service};

/// **When `until` is, said for a person**: `3:15 PM` today, `Mon 3:15 PM`
/// within six days, `Oct 12, 3:15 PM` after, in `tz`.
pub(crate) fn when_in<Z: chrono::TimeZone>(tz: &Z, until: u64, now: u64) -> String
where
    Z::Offset: std::fmt::Display,
{
    let (Some(at), Some(today)) = (
        tz.timestamp_opt(until as i64, 0).single(),
        tz.timestamp_opt(now as i64, 0).single(),
    ) else {
        return "later".to_string();
    };
    let days = (at.date_naive() - today.date_naive()).num_days();
    let form = match days {
        0 => "%-I:%M %p",
        1..=6 => "%a %-I:%M %p",
        _ => "%b %-d, %-I:%M %p",
    };
    at.format(form).to_string()
}

/// **The clock a person reads times on**: their zone (#825), or the
/// machine's when they have not said.
pub(crate) fn clock(home: &Path, person: &HumanId) -> impl Fn(u64) -> String {
    let zone = vilago_core::Zones::open(home).of(person);
    move |until| match zone {
        Some(tz) => when_in(&tz, until, vilago_core::now()),
        None => when_in(&chrono::Local, until, vilago_core::now()),
    }
}

/// Where a service's credits are added, when it has one place.
fn credits_at(s: &Service) -> &'static str {
    match s {
        Service::OpenRouter => "at openrouter.ai/settings/credits",
        Service::OllamaCloud => "at ollama.com/settings",
        _ => "to its account",
    }
}

/// **What the room is told**, the first time.
pub(crate) fn notice(agent: &str, r: &Refused, when: &dyn Fn(u64) -> String) -> String {
    let s = r.service.name();
    match &r.kind {
        Kind::UsageLimit => match r.until {
            Some(t) => format!(
                "[{agent}] I've hit {s}'s usage limit until {}. Write to me again after that.",
                when(t)
            ),
            None => format!("[{agent}] I've hit {s}'s usage limit. It resets within a few hours."),
        },
        Kind::RateLimited => {
            format!("[{agent}] {s} is limiting how often I can ask it. Try again in a minute.")
        }
        Kind::NoCredits => format!(
            "[{agent}] {s} has no credits left, so I couldn't answer. Add some {}, then write \
             to me again.",
            credits_at(&r.service)
        ),
        Kind::ModelUnavailable { model: Some(m) } => format!(
            "[{agent}] The model I'm set to use ({m}) isn't available on {s} now. Pick another \
             in Setup."
        ),
        Kind::ModelUnavailable { model: None } => format!(
            "[{agent}] The model I'm set to use isn't available on {s} now. Pick another in Setup."
        ),
        Kind::Overloaded => {
            format!("[{agent}] {s} couldn't reach the model just now. Try again shortly.")
        }
    }
}

/// **The short line a one-to-one hears when the same refusal comes back**
/// (Yuki, 2026-10-10): only for what a person fixes, credits and the model.
pub(crate) fn again(agent: &str, r: &Refused) -> Option<String> {
    let s = r.service.name();
    match &r.kind {
        Kind::NoCredits => Some(format!("[{agent}] {s} still has no credits.")),
        Kind::ModelUnavailable { model } => Some(format!(
            "[{agent}] {} still isn't available on {s}.",
            model.as_deref().unwrap_or("My model")
        )),
        _ => None,
    }
}

/// **Whose usage limit**: "Yuki's Claude usage limit" for the founder's
/// subscription another person's agent runs on (#996), else "Claude's usage
/// limit".
fn limit_of(service: &str, payer: Option<&str>) -> String {
    match payer {
        Some(p) => format!("{p}'s {service} usage limit"),
        None => format!("{service}'s usage limit"),
    }
}

/// **What a chat hears when its agent is held** (#957 PR 2), once per hold;
/// `None` for a rate limit, which says nothing. `payer` names the founder
/// when it is their subscription and not the agent's own person's (#996).
pub(crate) fn held(
    agent: &str,
    h: &crate::holds::Held,
    when: &dyn Fn(u64) -> String,
    payer: Option<&str>,
) -> Option<String> {
    let limit = limit_of(&h.service, payer);
    match (h.why, h.said) {
        (crate::holds::Why::Rate, _) => None,
        (crate::holds::Why::Limit, true) => Some(format!(
            "[{agent}] I've hit {limit} until {}. I'll answer then.",
            when(h.until)
        )),
        (crate::holds::Why::Limit, false) => Some(format!(
            "[{agent}] I've hit {limit}. I'll try again in an hour and answer then."
        )),
    }
}

/// **What a job's chat hears when it fires during a hold**, once per job.
pub(crate) fn job_waits(
    agent: &str,
    job: &str,
    h: &crate::holds::Held,
    when: &dyn Fn(u64) -> String,
    payer: Option<&str>,
) -> Option<String> {
    let limit = limit_of(&h.service, payer);
    match (h.why, h.said) {
        (crate::holds::Why::Rate, _) => None,
        (crate::holds::Why::Limit, true) => Some(format!(
            "[{agent}] {job} waits for {limit} to reset at {}.",
            when(h.until)
        )),
        (crate::holds::Why::Limit, false) => Some(format!(
            "[{agent}] {job} waits for {limit} to reset. I'll try it again in an hour."
        )),
    }
}

/// **Why a work turn stopped**, for its line on the board
/// ("⚠️ j1 stopped on <row>: <this>. It's still j1's."). `None` for anything
/// that is not a provider's refusal or a refused login.
pub(crate) fn stopped_because(e: &anyhow::Error, when: &dyn Fn(u64) -> String) -> Option<String> {
    // **A held turn goes on at the reset** (#957 PR 2): the row stays the
    // agent's and is handed back then.
    if let Some(h) = e.downcast_ref::<crate::holds::Held>() {
        let s = &h.service;
        return Some(match (h.why, h.said) {
            (crate::holds::Why::Limit, true) => format!(
                "{s}'s usage limit is reached until {}, and it goes on then",
                when(h.until)
            ),
            (crate::holds::Why::Limit, false) => {
                format!("{s}'s usage limit is reached, and it goes on in an hour")
            }
            (crate::holds::Why::Rate, _) => {
                format!("{s} is limiting how often it can be asked, and it goes on shortly")
            }
        });
    }
    if e.downcast_ref::<vilago_core::LoginRefused>().is_some() {
        return Some("its login or key was refused".to_string());
    }
    let r = e.downcast_ref::<Refused>()?;
    let s = r.service.name();
    Some(match &r.kind {
        Kind::UsageLimit => match r.until {
            Some(t) => format!("{s}'s usage limit is reached until {}", when(t)),
            None => format!("{s}'s usage limit is reached"),
        },
        Kind::RateLimited => format!("{s} is limiting how often it can be asked"),
        Kind::NoCredits => format!("{s} has no credits left"),
        Kind::ModelUnavailable { model: Some(m) } => format!("{m} isn't available on {s} now"),
        Kind::ModelUnavailable { model: None } => format!("its model isn't available on {s} now"),
        Kind::Overloaded => format!("{s} couldn't reach the model"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-10-10 15:00 UTC is 08:00 in UTC-7.
    const NOW: u64 = 1_791_644_400;

    fn pdt() -> chrono::FixedOffset {
        chrono::FixedOffset::west_opt(7 * 3600).unwrap()
    }

    fn at_315(_: u64) -> String {
        "3:15 PM".to_string()
    }

    fn refused(service: Service, kind: Kind, until: Option<u64>) -> Refused {
        Refused {
            service,
            kind,
            until,
            raw: "raw".into(),
        }
    }

    #[test]
    fn a_time_is_said_by_how_far_off_it_is() {
        let tz = pdt();
        assert_eq!(when_in(&tz, NOW + 7 * 3600 + 15 * 60, NOW), "3:15 PM");
        assert_eq!(
            when_in(&tz, NOW + 2 * 86_400 + 7 * 3600 + 15 * 60, NOW),
            "Mon 3:15 PM"
        );
        assert_eq!(when_in(&tz, NOW + 9 * 86_400, NOW), "Oct 19, 8:00 AM");
    }

    /// **Tomorrow in the person's zone is tomorrow** (Review Focus), even
    /// when it is still today in UTC: 01:30 UTC on the 11th is 6:30 PM on the
    /// 10th in UTC-7, and 08:30 UTC on the 11th is 1:30 AM on the 11th there.
    #[test]
    fn tomorrow_is_read_in_the_persons_zone() {
        let tz = pdt();
        let midnight_utc = 1_791_676_800; // 2026-10-11 00:00 UTC
        assert_eq!(when_in(&tz, midnight_utc + 90 * 60, NOW), "6:30 PM");
        assert_eq!(
            when_in(&tz, midnight_utc + 8 * 3600 + 30 * 60, NOW),
            "Sun 1:30 AM"
        );
    }

    #[test]
    fn each_kind_is_said_as_approved() {
        let n = |s, k, u| notice("j1", &refused(s, k, u), &at_315);
        assert_eq!(
            n(Service::Claude, Kind::UsageLimit, Some(NOW)),
            "[j1] I've hit Claude's usage limit until 3:15 PM. Write to me again after that."
        );
        assert_eq!(
            n(Service::Codex, Kind::UsageLimit, None),
            "[j1] I've hit Codex's usage limit. It resets within a few hours."
        );
        assert_eq!(
            n(Service::OpenRouter, Kind::RateLimited, None),
            "[j1] OpenRouter is limiting how often I can ask it. Try again in a minute."
        );
        assert_eq!(
            n(Service::OpenRouter, Kind::NoCredits, None),
            "[j1] OpenRouter has no credits left, so I couldn't answer. Add some at \
             openrouter.ai/settings/credits, then write to me again."
        );
        assert_eq!(
            n(Service::OllamaCloud, Kind::NoCredits, None),
            "[j1] Ollama Cloud has no credits left, so I couldn't answer. Add some at \
             ollama.com/settings, then write to me again."
        );
        assert_eq!(
            n(Service::Other("local".into()), Kind::NoCredits, None),
            "[j1] local has no credits left, so I couldn't answer. Add some to its account, \
             then write to me again."
        );
        assert_eq!(
            n(
                Service::OpenRouter,
                Kind::ModelUnavailable {
                    model: Some("qwen3-coder".into())
                },
                None
            ),
            "[j1] The model I'm set to use (qwen3-coder) isn't available on OpenRouter now. \
             Pick another in Setup."
        );
        assert_eq!(
            n(Service::Codex, Kind::ModelUnavailable { model: None }, None),
            "[j1] The model I'm set to use isn't available on Codex now. Pick another in Setup."
        );
        assert_eq!(
            n(Service::OpenRouter, Kind::Overloaded, None),
            "[j1] OpenRouter couldn't reach the model just now. Try again shortly."
        );
    }

    #[test]
    fn a_one_to_one_hears_again_only_what_a_person_fixes() {
        let a = |k, u| again("j1", &refused(Service::OpenRouter, k, u));
        assert_eq!(
            a(Kind::NoCredits, None).as_deref(),
            Some("[j1] OpenRouter still has no credits.")
        );
        assert_eq!(
            a(
                Kind::ModelUnavailable {
                    model: Some("qwen3-coder".into())
                },
                None
            )
            .as_deref(),
            Some("[j1] qwen3-coder still isn't available on OpenRouter.")
        );
        assert_eq!(a(Kind::UsageLimit, Some(NOW)), None);
        assert_eq!(a(Kind::RateLimited, None), None);
        assert_eq!(a(Kind::Overloaded, None), None);
    }

    #[test]
    fn a_stopped_work_turn_says_why_in_the_same_words() {
        let s =
            |k, u| stopped_because(&anyhow::Error::new(refused(Service::Claude, k, u)), &at_315);
        assert_eq!(
            s(Kind::UsageLimit, Some(NOW)).as_deref(),
            Some("Claude's usage limit is reached until 3:15 PM")
        );
        assert_eq!(
            s(Kind::NoCredits, None).as_deref(),
            Some("Claude has no credits left")
        );
        assert_eq!(
            stopped_because(
                &anyhow::Error::new(vilago_core::LoginRefused("x".into())),
                &at_315
            )
            .as_deref(),
            Some("its login or key was refused")
        );
        assert_eq!(
            stopped_because(&anyhow::anyhow!("timed out"), &at_315),
            None
        );
        // The board's own reasons leave these phrases as they are.
        for k in [
            Kind::UsageLimit,
            Kind::RateLimited,
            Kind::NoCredits,
            Kind::Overloaded,
        ] {
            let p = s(k, Some(NOW)).unwrap().to_lowercase();
            for word in [
                "401",
                "oauth",
                "429",
                "rate limit",
                "timed out",
                "timeout",
                "deadline",
                "panic",
                "too long",
            ] {
                assert!(
                    !p.contains(word),
                    "{p:?} would be re-read by the board as {word:?}"
                );
            }
        }
    }

    fn held_by(why: crate::holds::Why, said: bool) -> crate::holds::Held {
        crate::holds::Held {
            entry: crate::holds::Entry {
                paid_by: None,
                name: "cc".into(),
            },
            why,
            service: "Claude".into(),
            until: NOW,
            said,
        }
    }

    #[test]
    fn a_hold_is_said_as_approved() {
        use crate::holds::Why;
        assert_eq!(
            held("j1", &held_by(Why::Limit, true), &at_315, None).as_deref(),
            Some("[j1] I've hit Claude's usage limit until 3:15 PM. I'll answer then.")
        );
        assert_eq!(
            held("j1", &held_by(Why::Limit, false), &at_315, None).as_deref(),
            Some("[j1] I've hit Claude's usage limit. I'll try again in an hour and answer then.")
        );
        assert_eq!(
            held("j1", &held_by(Why::Rate, true), &at_315, None),
            None,
            "a rate hold says nothing"
        );
        assert_eq!(
            job_waits(
                "j1",
                "News briefing",
                &held_by(Why::Limit, true),
                &at_315,
                None
            )
            .as_deref(),
            Some("[j1] News briefing waits for Claude's usage limit to reset at 3:15 PM.")
        );
        assert_eq!(
            job_waits("j1", "News briefing", &held_by(Why::Limit, false), &at_315, None).as_deref(),
            Some("[j1] News briefing waits for Claude's usage limit to reset. I'll try it again in an hour.")
        );
        assert_eq!(
            job_waits(
                "j1",
                "News briefing",
                &held_by(Why::Rate, false),
                &at_315,
                None
            ),
            None
        );
    }

    #[test]
    fn a_held_work_turn_says_it_goes_on_then() {
        use crate::holds::Why;
        let s = |why, said| stopped_because(&anyhow::Error::new(held_by(why, said)), &at_315);
        assert_eq!(
            s(Why::Limit, true).as_deref(),
            Some("Claude's usage limit is reached until 3:15 PM, and it goes on then")
        );
        assert_eq!(
            s(Why::Limit, false).as_deref(),
            Some("Claude's usage limit is reached, and it goes on in an hour")
        );
        // Free of the board's keywords, as PR 1's are.
        for why in [Why::Limit, Why::Rate] {
            let p = s(why, true).unwrap().to_lowercase();
            for word in [
                "401",
                "oauth",
                "429",
                "rate limit",
                "timed out",
                "timeout",
                "deadline",
                "panic",
                "too long",
            ] {
                assert!(!p.contains(word), "{p:?} would be re-read as {word:?}");
            }
        }
    }

    /// **A hold on the founder's subscription is said as theirs** (#996) to
    /// another person's agent; the founder's own agents say it as before.
    #[test]
    fn a_shared_hold_names_whose_subscription_it_is() {
        let h = crate::holds::Held {
            entry: crate::holds::Entry {
                paid_by: Some(HumanId("yuki".into())),
                name: "claude-yuki".into(),
            },
            why: crate::holds::Why::Limit,
            service: "Claude".into(),
            until: 1,
            said: true,
        };
        let at = |_| "3:15 PM".to_string();
        assert_eq!(
            held("m1", &h, &at, Some("Yuki")).unwrap(),
            "[m1] I've hit Yuki's Claude usage limit until 3:15 PM. I'll answer then."
        );
        assert_eq!(
            held("j1", &h, &at, None).unwrap(),
            "[j1] I've hit Claude's usage limit until 3:15 PM. I'll answer then."
        );
        let unsaid = crate::holds::Held {
            said: false,
            ..h.clone()
        };
        assert_eq!(
            held("m1", &unsaid, &at, Some("Yuki")).unwrap(),
            "[m1] I've hit Yuki's Claude usage limit. I'll try again in an hour and answer then."
        );
        assert_eq!(
            job_waits("m1", "News briefing", &h, &at, Some("Yuki")).unwrap(),
            "[m1] News briefing waits for Yuki's Claude usage limit to reset at 3:15 PM."
        );
    }
}
