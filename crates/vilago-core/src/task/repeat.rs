//! A row's repeat: weekdays, which week of a month, and the rule.

use super::model::{DueDate, DAY_FORMAT};
use serde::{Deserialize, Serialize};

/// **A day of the week, as a repeat names it** (#1022 PR 5). Monday first,
/// as weeks run here (Yuki, 2026-10-13), so the order is a week's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Weekday {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

impl Weekday {
    const ALL: [Weekday; 7] = [
        Weekday::Mon,
        Weekday::Tue,
        Weekday::Wed,
        Weekday::Thu,
        Weekday::Fri,
        Weekday::Sat,
        Weekday::Sun,
    ];
    pub(crate) fn of(d: chrono::NaiveDate) -> Weekday {
        use chrono::Datelike;
        Self::ALL[d.weekday().num_days_from_monday() as usize]
    }
    fn short(self) -> &'static str {
        ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"][self as usize]
    }
    fn long(self) -> &'static str {
        [
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
            "Sunday",
        ][self as usize]
    }
}

/// Which of a month's matching days: "the second Tuesday", "the last weekday".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Nth {
    First,
    Second,
    Third,
    Fourth,
    Last,
}

impl Nth {
    fn word(self) -> &'static str {
        match self {
            Nth::First => "first",
            Nth::Second => "second",
            Nth::Third => "third",
            Nth::Fourth => "fourth",
            Nth::Last => "last",
        }
    }
}

/// What "the second …" counts: a weekday by name, any day, a weekday or a
/// weekend day.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnWhat {
    Day(Weekday),
    AnyDay,
    Weekday,
    WeekendDay,
}

impl OnWhat {
    fn word(&self) -> &'static str {
        match self {
            OnWhat::Day(d) => d.long(),
            OnWhat::AnyDay => "day",
            OnWhat::Weekday => "weekday",
            OnWhat::WeekendDay => "weekend day",
        }
    }
    fn matches(&self, d: chrono::NaiveDate) -> bool {
        let w = Weekday::of(d);
        match self {
            OnWhat::Day(x) => w == *x,
            OnWhat::AnyDay => true,
            OnWhat::Weekday => w <= Weekday::Fri,
            OnWhat::WeekendDay => w >= Weekday::Sat,
        }
    }
}

/// A monthly repeat's days: picked days of the month, or "on the …".
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MonthlyOn {
    Each(Vec<u8>),
    The { nth: Nth, what: OnWhat },
}

impl MonthlyOn {
    /// Its days in month `m` of year `y`, in order. **A picked day the month
    /// doesn't have falls on its last day** (LLD §7): bills fall due on the
    /// 30th in April, not in May.
    pub(crate) fn days_in(&self, y: i32, m: u32) -> Vec<chrono::NaiveDate> {
        let Some(first) = chrono::NaiveDate::from_ymd_opt(y, m, 1) else {
            return Vec::new();
        };
        let Some(last) = first
            .checked_add_months(chrono::Months::new(1))
            .and_then(|d| d.pred_opt())
        else {
            return Vec::new();
        };
        match self {
            MonthlyOn::Each(days) => {
                use chrono::Datelike;
                let mut out: Vec<chrono::NaiveDate> = days
                    .iter()
                    .filter_map(|d| first.with_day(u32::from(*d).min(last.day())))
                    .collect();
                out.sort();
                out.dedup();
                out
            }
            MonthlyOn::The { nth, what } => {
                let matching: Vec<chrono::NaiveDate> = first
                    .iter_days()
                    .take_while(|d| *d <= last)
                    .filter(|d| what.matches(*d))
                    .collect();
                let pick = match nth {
                    Nth::First => matching.first(),
                    Nth::Second => matching.get(1),
                    Nth::Third => matching.get(2),
                    Nth::Fourth => matching.get(3),
                    Nth::Last => matching.last(),
                };
                pick.copied().into_iter().collect()
            }
        }
    }
}

/// **How an item repeats** (#1022 PR 5; LLD §7, after Apple Reminders).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Rule {
    /// Every `every` days.
    Daily { every: u16 },
    /// Every `every` weeks, on the days picked. Weeks start on Monday.
    Weekly { every: u16, days: Vec<Weekday> },
    /// Every `every` months, on picked days or "on the …".
    Monthly { every: u16, on: MonthlyOn },
}

impl Rule {
    fn every(&self) -> u16 {
        match self {
            Rule::Daily { every } | Rule::Weekly { every, .. } | Rule::Monthly { every, .. } => {
                *every
            }
        }
    }
    /// The first day after `d` this rule gives.
    fn next_day(&self, d: chrono::NaiveDate) -> Option<chrono::NaiveDate> {
        use chrono::Datelike;
        match self {
            Rule::Daily { every } => d.checked_add_days(chrono::Days::new(u64::from(*every))),
            Rule::Weekly { every, days } => {
                let offset = u64::from(d.weekday().num_days_from_monday());
                let monday = d.checked_sub_days(chrono::Days::new(offset))?;
                let picked = |x: &chrono::NaiveDate| days.contains(&Weekday::of(*x));
                let in_week = |start: chrono::NaiveDate, from: u64| {
                    (from..7)
                        .filter_map(move |i| start.checked_add_days(chrono::Days::new(i)))
                        .find(|x| picked(x))
                };
                in_week(monday, offset + 1).or_else(|| {
                    let on = monday.checked_add_days(chrono::Days::new(7 * u64::from(*every)))?;
                    in_week(on, 0)
                })
            }
            Rule::Monthly { every, on } => {
                if let Some(x) = on.days_in(d.year(), d.month()).into_iter().find(|x| *x > d) {
                    return Some(x);
                }
                let total = d.year() * 12 + d.month0() as i32 + i32::from(*every);
                on.days_in(total.div_euclid(12), total.rem_euclid(12) as u32 + 1)
                    .into_iter()
                    .next()
            }
        }
    }
}

/// `1st`, `2nd`, `3rd`, `11th`, `22nd`.
fn ordinal(n: u8) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// "A", "A and B", "A, B and C".
fn listed(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// **A repeat: its rule, and the day it ends** (#1022 PR 5; LLD §7). `until`
/// is End repeat, `YYYY-MM-DD`; `None` is never.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repeat {
    pub rule: Rule,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
}

impl Repeat {
    /// **LLD §7's checks, when it is set:** every 1 to 99; a weekly repeat
    /// names a day, each once; a monthly one's days are 1 to 31, each once;
    /// it ends no earlier than its first day; and it needs a due date.
    pub fn check(&self, due: Option<&DueDate>) -> Result<(), String> {
        let Some(due) = due else {
            return Err("a repeat needs a due date: set a day first".into());
        };
        let every = self.rule.every();
        if !(1..=99).contains(&every) {
            return Err(format!("a repeat is every 1 to 99, not {every}"));
        }
        match &self.rule {
            Rule::Weekly { days, .. } => {
                if days.is_empty() {
                    return Err("a weekly repeat needs at least one day".into());
                }
                let mut seen = std::collections::BTreeSet::new();
                if !days.iter().all(|d| seen.insert(*d)) {
                    return Err("a weekly repeat names each day once".into());
                }
            }
            Rule::Monthly {
                on: MonthlyOn::Each(days),
                ..
            } => {
                if days.is_empty() {
                    return Err("a monthly repeat needs at least one day of the month".into());
                }
                if days.iter().any(|d| !(1..=31).contains(d)) {
                    return Err("a day of the month is 1 to 31".into());
                }
                let mut seen = std::collections::BTreeSet::new();
                if !days.iter().all(|d| seen.insert(*d)) {
                    return Err("a monthly repeat names each day once".into());
                }
            }
            Rule::Daily { .. } | Rule::Monthly { .. } => {}
        }
        if let Some(until) = &self.until {
            let read = chrono::NaiveDate::parse_from_str(until, DAY_FORMAT)
                .ok()
                .filter(|d| d.format(DAY_FORMAT).to_string() == *until);
            if read.is_none() {
                return Err(format!("{until:?} is not a day: write it as 2026-10-16"));
            }
            if *until < due.day {
                return Err("a repeat can't end before its first day".into());
            }
        }
        Ok(())
    }

    /// **The summary line** (LLD §7, mockup 2e), in one place so the tools,
    /// the chat and the card say it the same way: "Every 2 weeks on Mon, Wed
    /// and Fri, until 30 Jun 2027". The card's `repeatSaid` is held to it by
    /// `the_repeat_words_are_the_same_on_both_sides`.
    pub fn said(&self) -> String {
        let every = |n: u16, one: &str, many: &str| {
            if n == 1 {
                one.to_string()
            } else {
                format!("Every {n} {many}")
            }
        };
        let mut said = match &self.rule {
            Rule::Daily { every: n } => every(*n, "Every day", "days"),
            Rule::Weekly { every: n, days } => {
                let mut days = days.clone();
                days.sort();
                days.dedup();
                let named = match days.as_slice() {
                    [one] => one.long().to_string(),
                    many => listed(
                        &many
                            .iter()
                            .map(|d| d.short().to_string())
                            .collect::<Vec<_>>(),
                    ),
                };
                format!("{} on {named}", every(*n, "Every week", "weeks"))
            }
            Rule::Monthly {
                every: n,
                on: MonthlyOn::Each(days),
            } => {
                let mut days = days.clone();
                days.sort();
                days.dedup();
                let named = listed(&days.iter().map(|d| ordinal(*d)).collect::<Vec<_>>());
                format!("{} on the {named}", every(*n, "Monthly", "months"))
            }
            Rule::Monthly {
                every: n,
                on: MonthlyOn::The { nth, what },
            } => format!(
                "{} on the {} {}",
                every(*n, "Every month", "months"),
                nth.word(),
                what.word()
            ),
        };
        if let Some(until) = self
            .until
            .as_deref()
            .and_then(|u| chrono::NaiveDate::parse_from_str(u, DAY_FORMAT).ok())
        {
            said.push_str(&format!(", until {}", until.format("%-d %b %Y")));
        }
        said
    }

    /// **The due after `due`** (LLD §7): the first day after its day that the
    /// rule gives, at its time and in its zone; `None` past `until`, where
    /// the series ends.
    pub fn next_after(&self, due: &DueDate) -> Option<DueDate> {
        let d = chrono::NaiveDate::parse_from_str(&due.day, DAY_FORMAT).ok()?;
        let day = self.rule.next_day(d)?.format(DAY_FORMAT).to_string();
        if self.until.as_ref().is_some_and(|u| day > *u) {
            return None;
        }
        Some(DueDate {
            day,
            at: due.at.clone(),
            zone: due.zone.clone(),
        })
    }
}
