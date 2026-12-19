use super::*;

// 2026-10-14T00:00Z.
const OCT14: u64 = 1_791_936_000;

#[test]
fn a_due_counts_its_days_in_its_own_zone() {
    let la = DueDate::new("2026-10-14", None, "America/Los_Angeles").unwrap();
    // 06:00Z on the 14th is still the 13th in Los Angeles.
    assert_eq!(la.days_from_today(OCT14 + 6 * 3600), 1);
    assert!(!la.is_overdue(OCT14 + 6 * 3600));
    // 08:00Z on the 15th is 01:00 on the 15th there: a day late.
    assert_eq!(la.days_from_today(OCT14 + 32 * 3600), -1);
    assert!(la.is_overdue(OCT14 + 32 * 3600));
}

#[test]
fn a_due_at_a_time_is_overdue_once_it_passes() {
    let at3 = DueDate::new("2026-10-14", Some("15:00"), "UTC").unwrap();
    assert_eq!(at3.days_from_today(OCT14 + 14 * 3600 + 1800), 0);
    assert!(!at3.is_overdue(OCT14 + 14 * 3600 + 1800), "14:30");
    assert!(!at3.is_overdue(OCT14 + 15 * 3600), "15:00 itself");
    assert!(at3.is_overdue(OCT14 + 15 * 3600 + 60), "15:01");
    let any = DueDate::new("2026-10-14", None, "UTC").unwrap();
    assert!(!any.is_overdue(OCT14 + 23 * 3600), "any time that day");
}

#[test]
fn days_step_across_a_month_end() {
    let d = DueDate::new("2026-10-31", None, "UTC").unwrap();
    assert_eq!(d.next_day(), "2026-11-01");
    assert_eq!(
        DueDate::new("2026-11-01", None, "UTC")
            .unwrap()
            .day_before(),
        "2026-10-31"
    );
}
