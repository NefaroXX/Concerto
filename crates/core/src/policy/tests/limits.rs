//! Live reservations, daily rollover, provider buckets and approval windows.

use super::*;

fn totals(tracker: &SpendTracker) -> (f64, f64, f64) {
    let task = tracker.inner.read().unwrap().task_spend_usd;
    (tracker.session_total(), task, tracker.daily_total())
}

#[test]
fn each_cap_allows_equality_and_rejects_overrun_without_partial_charge() {
    for (caps, name) in [
        ((Some(5.0), None, None), "session"),
        ((None, Some(5.0), None), "task"),
        ((None, None, Some(5.0)), "daily"),
    ] {
        let tracker = SpendTracker::new(caps.0, caps.1, caps.2);
        assert_eq!(tracker.session_cap(), caps.0);
        tracker.record(2.0);
        assert_eq!(totals(&tracker), (2.0, 2.0, 2.0));
        tracker.check(3.0).unwrap();
        let error = tracker.check_and_add(3.25).unwrap_err();
        assert!(error.to_string().contains(&format!("{name} spend cap")));
        assert_eq!(totals(&tracker), (2.0, 2.0, 2.0));
        tracker.check_and_add(3.0).unwrap();
        assert_eq!(totals(&tracker), (5.0, 5.0, 5.0));
        assert!(tracker.check(0.01).is_err());
        tracker.check(0.0).unwrap();
    }
}

#[test]
fn reservation_replacement_and_resets_preserve_independent_totals() {
    let tracker = SpendTracker::default();
    tracker.record(2.0);
    tracker.check_and_add(3.0).unwrap();
    tracker.settle_reservation(3.0, 0.25);
    assert_eq!(totals(&tracker), (2.25, 2.25, 2.25));
    tracker.reset_task();
    assert_eq!(totals(&tracker), (2.25, 0.0, 2.25));
    tracker.record(0.5);
    assert_eq!(totals(&tracker), (2.75, 0.5, 2.75));
    tracker.reset_session();
    assert_eq!(totals(&tracker), (0.0, 0.0, 2.75));
}

#[test]
fn old_daily_balance_is_reset_once_before_admission() {
    let tracker = SpendTracker::new(None, None, Some(3.0));
    tracker.record(2.0);
    tracker.inner.write().unwrap().last_reset_date = time::Date::MIN;
    tracker.check_and_add(2.5).unwrap();
    assert_eq!(totals(&tracker), (4.5, 4.5, 2.5));
    assert!(tracker.check_and_add(0.75).is_err());
    assert_eq!(totals(&tracker), (4.5, 4.5, 2.5));
}

#[test]
fn invalid_costs_cannot_release_a_reservation_or_corrupt_any_balance() {
    let tracker = SpendTracker::default();
    tracker.check_and_add(3.0).unwrap();
    for value in [-0.25, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(tracker.check(value).is_err());
        assert!(tracker.check_and_add(value).is_err());
        tracker.record(value);
        tracker.settle_reservation(value, 0.5);
        assert_eq!(totals(&tracker), (3.0, 3.0, 3.0));
        tracker.settle_reservation(1.0, value);
        assert_eq!(totals(&tracker), (3.0, 3.0, 3.0));
    }
}

#[test]
fn provider_override_and_exact_minute_window_are_independent() {
    let limiter = RpmLimiter::new(1);
    limiter.set_limit("second", 2);
    assert!(limiter.check("second").unwrap());
    assert!(limiter.check("second").unwrap());
    assert!(limiter.check("second").unwrap_err().to_string().contains("second: 2 RPM"));
    for (stamp, granted) in [(100, true), (159, false), (160, true), (160, false), (221, true)] {
        let slot = limiter.take_slot("first", stamp).unwrap();
        assert_eq!(
            slot,
            if granted { RateSlot::Granted } else { RateSlot::Exhausted { limit: 1 } }
        );
    }
}

#[tokio::test]
async fn acquire_spends_one_slot_then_waits_for_cancellation() {
    let limiter = RpmLimiter::new(1);
    let cancel = CancellationToken::new();
    // Both admission and cancellation must be ready on the first poll.
    // An incorrect rate verdict should fail here even under a frozen clock.
    use std::task::Poll;
    let first = limiter.acquire("first", &cancel);
    tokio::pin!(first);
    assert!(matches!(futures::poll!(&mut first), Poll::Ready(Ok(()))));
    let pending = limiter.acquire("first", &cancel);
    tokio::pin!(pending);
    assert!(futures::poll!(&mut pending).is_pending());
    cancel.cancel();
    assert!(matches!(futures::poll!(&mut pending), Poll::Ready(Err(PolicyError::Cancelled))));
    assert!(limiter.check("second").unwrap());
}

fn window(start_hour: u8, end_hour: u8, timezone: &str) -> TimeWindowCondition {
    TimeWindowCondition {
        start_hour,
        end_hour,
        timezone: timezone.into(),
        auto_approve_below_usd: 0.5,
    }
}

#[test]
fn calendar_windows_include_both_endpoints_across_midnight_and_dst() {
    use chrono::TimeZone;
    let ordinary = window(9, 17, "UTC");
    let night = window(22, 6, "UTC");
    let single = window(12, 12, "UTC");
    for hour in 0..24 {
        let now = chrono::Utc.with_ymd_and_hms(2026, 1, 5, hour, 30, 0).unwrap();
        assert_eq!(ordinary.outside_at(now), !(9..=17).contains(&hour));
        assert_eq!(night.outside_at(now), (7..22).contains(&hour));
        assert_eq!(single.outside_at(now), hour != 12);
    }
    let ny = window(9, 17, "America/New_York");
    let winter = chrono::Utc.with_ymd_and_hms(2026, 1, 5, 13, 30, 0).unwrap();
    let summer = chrono::Utc.with_ymd_and_hms(2026, 7, 6, 13, 30, 0).unwrap();
    assert!(ny.outside_at(winter));
    assert!(!ny.outside_at(summer));
    assert!(!window(9, 17, "Invalid/Timezone").outside_at(winter));
}

#[test]
fn automatic_approval_needs_a_finite_cost_strictly_below_the_threshold() {
    let far_hour = ((chrono::Utc::now().hour() + 12) % 24) as u8;
    let off_hours = window(far_hour, far_hour, "UTC");
    assert!(off_hours.is_outside_window());
    assert!(off_hours.should_auto_approve(0.0));
    assert!(off_hours.should_auto_approve(0.25));
    for amount in [0.5, 1.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(!off_hours.should_auto_approve(amount));
    }
    assert!(!window(0, 23, "UTC").should_auto_approve(0.25));
}
