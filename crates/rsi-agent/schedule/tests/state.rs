use rsi_agent_schedule::{ReminderEdit, ScheduleRule, ScheduleState};
use rsi_agent_session_protocol::{DomainRequestId, SessionId};
fn message(value: &str) -> rsi_agent_session_protocol::MessageId {
    rsi_agent_session_protocol::MessageId::new(value).unwrap()
}
fn id(value: &str) -> DomainRequestId {
    DomainRequestId::new(value).unwrap()
}
#[test]
fn preview_does_not_spend_or_advance_a_reminder_and_reserve_retains_the_exact_input() {
    for rule in [
        ScheduleRule::At { at_ms: 2 },
        ScheduleRule::Every {
            interval_ms: 60_000,
        },
        cron_rule("*/5 * * * *", "UTC").unwrap(),
    ] {
        let mut state = ScheduleState::default();
        state
            .create(id("first"), None, "hello".into(), rule, 1, None)
            .unwrap();
        let before = state.clone();
        assert!(state.due_input(1).is_err());
        let input = state.due_input(2_000_000).unwrap().unwrap();
        assert_eq!(state, before);
        assert_eq!(state.reserve(2_000_000).unwrap(), &input);
        assert_eq!(state.reservation.as_ref().unwrap().input, input);
        assert!(state.due_input(2_000_000).is_err());
        state.validate().unwrap();
    }
}

#[test]
fn resume_refuses_the_whole_invalid_selection() {
    let mut state = ScheduleState::default();
    for i in 0..16 {
        state
            .create(
                id(&format!("r{i}")),
                None,
                "one".into(),
                ScheduleRule::After { delay_ms: 20 },
                1,
                None,
            )
            .unwrap();
    }
    state.resume(&[id("r0")]).unwrap();
    let before = state.clone();
    let mut ids: Vec<_> = state.reminders.iter().map(|r| r.id.clone()).collect();
    ids.push(id("extra"));
    assert!(state.resume(&ids).is_err());
    ids.pop();
    ids[15] = ids[0].clone();
    assert!(state.resume(&ids).is_err());
    assert_eq!(state, before);
    state.reminders[15].id = state.reminders[0].id.clone();
    assert!(state.validate().is_err());
}

#[test]
fn equal_deadlines_keep_the_same_order_across_reservation_and_settlement() {
    let mut state = ScheduleState::default();
    for name in ["second", "first"] {
        state
            .create(
                id(name),
                Some(format!("Title for {name}")),
                name.into(),
                ScheduleRule::At { at_ms: 5 },
                1,
                None,
            )
            .unwrap();
    }
    assert_eq!(state.next_due(), Some(5));
    assert_eq!(
        serde_json::to_value(state.next_mark()).unwrap(),
        serde_json::json!({
            "id":"first", "title":"Title for first", "due_ms":5, "workspace":false,
        })
    );
    assert!(state.reserve(4).is_err());
    let message = state.reserve(5).unwrap().message_id.clone();
    assert_eq!(state.reservation.as_ref().unwrap().reminder_id, id("first"));
    assert_eq!(state.next_due(), None);
    assert!(state.next_mark().is_none());
    assert!(state.reserve(5).is_err());
    state.settle(&message).unwrap();
    assert_eq!(state.next_due(), Some(5));
    assert_eq!(state.next_mark().unwrap().id, id("second"));
    state.reserve(5).unwrap();
    assert_eq!(
        state.reservation.as_ref().unwrap().reminder_id,
        id("second")
    );
}
#[test]
fn late_admission_follows_the_same_effective_deadline_as_the_clock() {
    let mut state = ScheduleState::default();
    for (name, at_ms) in [("held", 5_000), ("ready", 10_000), ("alpha", 64_000)] {
        state
            .create(
                id(name),
                None,
                name.into(),
                ScheduleRule::At { at_ms },
                1,
                None,
            )
            .unwrap();
    }
    state
        .run_now(
            &id("held"),
            message("manual"),
            4_000,
            &SessionId::new("source").unwrap(),
        )
        .unwrap();
    for (name, due) in [("ready", 10_000), ("held", 64_000), ("alpha", 64_000)] {
        let mark = state.next_mark().unwrap();
        assert_eq!((mark.id, mark.due_ms), (id(name), due));
        let preview = state.due_input(70_000).unwrap().unwrap();
        assert_eq!(state.reserve(70_000).unwrap(), &preview);
        assert_eq!(state.reservation.as_ref().unwrap().reminder_id, id(name));
        state.settle(&preview.message_id).unwrap();
    }
    assert!(state.next_mark().is_none());
}
#[test]
fn manual_and_timed_deliveries_share_a_floor_but_keep_the_original_occurrence() {
    let mut state = ScheduleState::default();
    let task = id("one-shot");
    state
        .create(
            task.clone(),
            None,
            "first\nsecond".into(),
            ScheduleRule::At { at_ms: 5000 },
            1,
            None,
        )
        .unwrap();
    let (text, previous) = state
        .run_now(
            &task,
            message("manual"),
            4000,
            &SessionId::new("source").unwrap(),
        )
        .unwrap();
    assert!(previous.is_none());
    assert!(
        text.unwrap()
            .contains(r#"reminder_prompt_json: "first\nsecond""#)
    );
    assert_eq!(state.reminders[0].due_ms, 5000);
    assert_eq!(state.next_due(), Some(64000));
    assert_eq!(state.next_mark().unwrap().due_ms, 64000);
    assert_eq!(state.allocated_rounds, 0);
    let held = state.clone();
    assert!(
        state
            .run_now(
                &task,
                message("too-soon"),
                63999,
                &SessionId::new("source").unwrap()
            )
            .is_err()
    );
    assert!(state.reserve(63999).is_err());
    assert_eq!(state, held);
    let automatic_id = state.reserve(64000).unwrap().message_id.clone();
    assert!(
        state
            .run_now(
                &task,
                message("still-running"),
                124_000,
                &SessionId::new("source").unwrap()
            )
            .is_err()
    );
    state.settle(&automatic_id).unwrap();
    assert!(state.next_due().is_none());
    assert!(
        state
            .run_now(
                &task,
                message("too-soon"),
                123_999,
                &SessionId::new("source").unwrap()
            )
            .is_err()
    );
    state
        .run_now(
            &task,
            message("ended"),
            124_000,
            &SessionId::new("source").unwrap(),
        )
        .unwrap();
    assert!(state.reminders[0].consumed);
    assert_eq!(state.reminders[0].due_ms, 5000);
    assert_eq!(state.allocated_rounds, 1);
    state.validate().unwrap();
}
#[test]
fn one_minute_floor_applies_to_creation_and_durable_reminders() {
    let mut state = ScheduleState::default();
    let create = |state: &mut ScheduleState, interval_ms| {
        state.create(
            id("minute"),
            None,
            "Check".into(),
            ScheduleRule::Every { interval_ms },
            1_000,
            None,
        )
    };
    assert!(create(&mut state, 59_999).is_err());
    create(&mut state, 60_000).unwrap();
    assert_eq!(state.next_due(), Some(61_000));
    state.validate().unwrap();
    state.reminders[0].recurrence = rsi_agent_schedule::Recurrence::Every {
        interval_ms: 59_999,
    };
    assert!(state.validate().is_err());
}

#[test]
fn delayed_fixed_rate_work_coalesces_and_keeps_its_original_anchor() {
    let mut state = ScheduleState::default();
    state
        .create(
            id("every"),
            None,
            "Check the build".into(),
            ScheduleRule::Every {
                interval_ms: 300_000,
            },
            1000,
            None,
        )
        .unwrap();
    assert_eq!(state.allocated_rounds, 0);
    assert!(state.reserve(300_999).is_err());
    let message = state.reserve(1_000_000).unwrap().message_id.clone();
    assert_eq!(state.reservation.as_ref().unwrap().occurrence_ms, 901_000);
    assert_eq!(state.reminders[0].due_ms, 1_201_000);
    assert_eq!(
        state.reminders[0]
            .last_delivery
            .as_ref()
            .unwrap()
            .available_ms,
        961_000
    );
    assert_eq!(state.allocated_rounds, 1);
    assert!(state.reserve(2_000_000).is_err());
    state.settle(&message).unwrap();
    assert_eq!(state.next_due(), Some(1_201_000));
    assert_eq!(
        serde_json::to_value(state.next_mark()).unwrap(),
        serde_json::json!({
            "id":"every", "due_ms":1_201_000, "workspace":false,
        })
    );
    state.validate().unwrap();
}
#[test]
fn one_shot_is_charged_once_and_selected_resume_cannot_replenish_it() {
    let mut state = ScheduleState::default();
    state
        .create(
            id("once"),
            None,
            "Check".into(),
            ScheduleRule::At { at_ms: 2000 },
            1000,
            None,
        )
        .unwrap();
    let message = state.reserve(9000).unwrap().message_id.clone();
    assert_eq!(
        state.reminders[0]
            .last_delivery
            .as_ref()
            .unwrap()
            .available_ms,
        69_000
    );
    state.settle(&message).unwrap();
    assert!(state.next_due().is_none());
    assert!(state.resume(&[id("once")]).is_err());
    state.delete(&id("once")).unwrap();
    assert_eq!(state.allocated_rounds, 1);
    state.validate().unwrap();
}
#[test]
fn resume_selects_pending_intent_without_losing_unselected_one_shots() {
    let mut state = ScheduleState::default();
    for name in ["first", "second"] {
        state
            .create(
                id(name),
                None,
                "Check".into(),
                ScheduleRule::After { delay_ms: 1 },
                1000,
                None,
            )
            .unwrap();
    }
    state.resume(&[id("first")]).unwrap();
    assert!(!state.reminders[1].active);
    state.resume(&[id("second")]).unwrap();
    assert!(state.reminders[1].active && !state.reminders[0].active);
    assert_eq!(state.allocated_rounds, 0);
}
#[test]
fn lifetime_allowance_survives_deletion_recreation_and_serialization() {
    let mut state = ScheduleState::default();
    for round in 1..=100 {
        let reminder = id(&format!("round-{round}"));
        state
            .create(
                reminder.clone(),
                None,
                "Check".into(),
                ScheduleRule::After { delay_ms: 1 },
                1000,
                None,
            )
            .unwrap();
        let input = state.reserve(2000).unwrap();
        assert_eq!(input.round, round);
        let message = input.message_id.clone();
        state.settle(&message).unwrap();
        state.delete(&reminder).unwrap();
        state = serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        state.validate().unwrap();
    }
    assert!(
        state
            .create(
                id("extra"),
                None,
                "Check".into(),
                ScheduleRule::After { delay_ms: 1 },
                1000,
                None
            )
            .is_err()
    );
    assert_eq!(state.allocated_rounds, 100);
}
#[test]
fn bounds_and_overflow_preserve_the_original_candidate() {
    let mut state = ScheduleState::default();
    for rule in [
        ScheduleRule::After { delay_ms: 0 },
        ScheduleRule::At { at_ms: 1000 },
        ScheduleRule::Every {
            interval_ms: 59_999,
        },
        ScheduleRule::After { delay_ms: u64::MAX },
    ] {
        assert!(
            state
                .create(id("bad"), None, "Check".into(), rule, 1000, None)
                .is_err()
        );
        assert_eq!(state, ScheduleState::default());
    }
    assert!(
        state
            .create(
                id("huge"),
                None,
                "x".repeat(2049),
                ScheduleRule::After { delay_ms: 1 },
                1000,
                None
            )
            .is_err()
    );
    for index in 0..16 {
        state
            .create(
                id(&format!("r-{index}")),
                None,
                "Check".into(),
                ScheduleRule::After { delay_ms: 1 },
                1000,
                None,
            )
            .unwrap();
    }
    assert!(
        state
            .create(
                id("extra"),
                None,
                "Check".into(),
                ScheduleRule::After { delay_ms: 1 },
                1000,
                None
            )
            .is_err()
    );
    let mut state = ScheduleState::default();
    state
        .create(
            id("overflow"),
            None,
            "Check".into(),
            ScheduleRule::Every {
                interval_ms: 300_000,
            },
            1000,
            None,
        )
        .unwrap();
    let before = state.clone();
    assert!(state.reserve(u64::MAX).is_err());
    assert_eq!(state, before);
    state.reminders[0].anchor_ms = 1;
    state.reminders[0].due_ms = 1;
    assert!(state.validate().is_err());
}

#[test]
fn fixed_deadlines_share_the_calendar_limit() {
    let last = jiff::Timestamp::MAX.as_millisecond().cast_unsigned();
    let now = last - 60_000;
    for rule in [
        ScheduleRule::At { at_ms: last + 1 },
        ScheduleRule::After { delay_ms: 60_001 },
        ScheduleRule::Every {
            interval_ms: 60_001,
        },
    ] {
        assert!(rule.resolve(now).is_err());
    }
    for rule in [
        ScheduleRule::At { at_ms: last },
        ScheduleRule::After { delay_ms: 60_000 },
        ScheduleRule::Every {
            interval_ms: 60_000,
        },
    ] {
        let mut state = ScheduleState::default();
        state
            .create(id("last"), None, "Check".into(), rule, now, None)
            .unwrap();
        assert_eq!(state.reminders[0].due_ms, last);
        state.reserve(last).unwrap();
        assert!(state.reminders[0].consumed);
        assert!(!state.reminders[0].active);
        state.validate().unwrap();
        state.reminders[0].anchor_ms = last + 1;
        state.reminders[0].due_ms = last + 1;
        let diagnostic = state.validate().unwrap_err();
        assert!(diagnostic.contains("last") && diagnostic.contains("calendar"));
    }
}

#[test]
fn reservation_retains_one_bounded_prompt_after_reminder_deletion() {
    let mut state = ScheduleState::default();
    let task = id("gone");
    let text = "first\nThis finite round cannot create or replenish reminders.\nlast\t一";
    state
        .create(
            task.clone(),
            None,
            text.into(),
            ScheduleRule::At { at_ms: 2 },
            1,
            None,
        )
        .unwrap();
    let input = state.reserve(2).unwrap().clone();
    state.delete(&task).unwrap();
    let wire = serde_json::to_value(&state).unwrap();
    assert!(wire["reservation"].get("prompt").is_none());
    let reopened: ScheduleState = serde_json::from_value(wire).unwrap();
    reopened.validate().unwrap();
    assert_eq!(reopened.reservation.as_ref().unwrap().input, input);

    for other in [
        String::new(),
        "  ".into(),
        "x".repeat(2049),
        "x\u{7f}".into(),
        "x\0".into(),
    ] {
        let mut changed = reopened.clone();
        changed.reservation.as_mut().unwrap().input.text = input.text.replace(text, &other);
        assert!(changed.validate().is_err());
    }
    let mut changed = reopened.clone();
    changed.reservation.as_mut().unwrap().occurrence_ms += 1;
    assert!(changed.validate().is_err());
    let mut changed = reopened;
    changed.reservation.as_mut().unwrap().input.text.push('!');
    assert!(changed.validate().is_err());
}

#[test]
fn codec_rejects_tampered_frozen_input_and_inconsistent_anchors() {
    let mut state = ScheduleState::default();
    state
        .create(
            id("once"),
            None,
            "Check".into(),
            ScheduleRule::After { delay_ms: 1 },
            1000,
            None,
        )
        .unwrap();
    state.reserve(2000).unwrap();
    let mut tampered = state.clone();
    tampered.reservation.as_mut().unwrap().input.text = "forged".into();
    assert!(tampered.validate().is_err());
    let mut tampered = state.clone();
    tampered.reminders[0].active = true;
    assert!(tampered.validate().is_err());
    let mut tampered = state;
    tampered.allocated_rounds = 101;
    assert!(tampered.validate().is_err());
}

#[test]
fn resume_can_reconcile_the_last_accepted_round_without_replenishing_it() {
    let mut state = ScheduleState::default();
    for round in 1..=100 {
        let reminder = id(&format!("round-{round}"));
        state
            .create(
                reminder.clone(),
                None,
                "Check".into(),
                ScheduleRule::After { delay_ms: 1 },
                1000,
                None,
            )
            .unwrap();
        let message = state.reserve(2000).unwrap().message_id.clone();
        state.resume(std::slice::from_ref(&reminder)).unwrap();
        assert!(!state.reminders[0].active);
        assert!(state.next_due().is_none());
        state.validate().unwrap();
        state.settle(&message).unwrap();
        assert!(state.resume(std::slice::from_ref(&reminder)).is_err());
        if round == 100 {
            let msg =
                rsi_agent_session_protocol::MessageId::new("manual-after-exhaustion").unwrap();
            state
                .run_now(&reminder, msg, 62000, &SessionId::new("source").unwrap())
                .unwrap();
            assert!(state.next_due().is_none());
            assert!(state.next_mark().is_none());
            state.validate().unwrap();
        }
        state.delete(&reminder).unwrap();
    }
    assert_eq!(state.allocated_rounds, 100);
}

fn utc(text: &str) -> u64 {
    text.parse::<jiff::Timestamp>()
        .unwrap()
        .as_millisecond()
        .try_into()
        .unwrap()
}

fn cron_rule(expression: &str, zone: &str) -> Result<ScheduleRule, serde_json::Error> {
    serde_json::from_value(
        serde_json::json!({"kind":"cron","expression":expression,"time_zone":zone}),
    )
}

#[test]
fn cron_skips_the_gap_and_runs_only_the_earlier_fold_after_reopen() {
    for (expression, start, expected, next) in [
        (
            "30 2 * * *",
            "2026-03-07T08:00Z",
            "2026-03-09T06:30Z",
            "2026-03-10T06:30Z",
        ),
        (
            "45 1 * * *",
            "2026-10-31T12:00Z",
            "2026-11-01T05:45Z",
            "2026-11-02T06:45Z",
        ),
    ] {
        let mut state = ScheduleState::default();
        state
            .create(
                id("calendar"),
                None,
                "Check".into(),
                cron_rule(expression, "America/New_York").unwrap(),
                utc(start),
                None,
            )
            .unwrap();
        assert_eq!(state.next_due(), Some(utc(expected)));
        let mut reopened: ScheduleState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        reopened.validate().unwrap();
        let message = reopened.reserve(utc(expected)).unwrap().message_id.clone();
        assert_eq!(
            reopened.reservation.as_ref().unwrap().occurrence_ms,
            utc(expected)
        );
        assert_eq!(reopened.allocated_rounds, 1);
        reopened.settle(&message).unwrap();
        assert_eq!(reopened.next_due(), Some(utc(next)));
        assert!(reopened.reserve(utc(expected) + 3_600_000).is_err());
    }
}

#[test]
fn overdue_cron_coalesces_to_the_latest_occurrence_and_keeps_its_accepted_message() {
    let mut state = ScheduleState::default();
    state
        .create(
            id("morning"),
            None,
            "Check".into(),
            cron_rule("45 1 * * *", "America/New_York").unwrap(),
            utc("2025-01-01T00:00Z"),
            None,
        )
        .unwrap();
    state.resume(&[id("morning")]).unwrap();
    // 01:30 EST is the second pass. Today's 01:45 EDT has already occurred.
    let msg = state
        .reserve(utc("2026-11-01T06:30Z"))
        .unwrap()
        .message_id
        .clone();
    assert_eq!(msg.as_str(), "schedule-round-1");
    assert_eq!(
        state.reservation.as_ref().unwrap().occurrence_ms,
        utc("2026-11-01T05:45Z")
    );
    let mut reopened: ScheduleState =
        serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();
    assert!(reopened.reserve(utc("2026-11-01T06:45Z")).is_err());
    assert_eq!(reopened.reservation.as_ref().unwrap().input.message_id, msg);
    reopened.settle(&msg).unwrap();
    assert_eq!(reopened.next_due(), Some(utc("2026-11-02T06:45Z")));
    assert_eq!(reopened.allocated_rounds, 1);
}

#[test]
fn cron_validates_numeric_fields_and_resolves_vixie_days_in_the_explicit_zone() {
    for (expr, zone, start, expected) in [
        (
            "0 0 13 * 5",
            "UTC",
            "2026-09-01T00:00Z",
            "2026-09-04T00:00Z",
        ),
        (
            "0 0 */2 * 5",
            "UTC",
            "2026-09-01T00:00Z",
            "2026-09-11T00:00Z",
        ),
        (
            "0,30 6-8/2 * * 7",
            "Pacific/Kiritimati",
            "2026-09-05T16:00Z",
            "2026-09-05T16:30Z",
        ),
        (
            "0 0 29 2 *",
            "UTC",
            "2096-03-01T00:00Z",
            "2104-02-29T00:00Z",
        ),
    ] {
        let mut state = ScheduleState::default();
        state
            .create(
                id("target"),
                None,
                "Check".into(),
                cron_rule(expr, zone).unwrap(),
                utc(start),
                None,
            )
            .unwrap();
        assert_eq!(state.next_due(), Some(utc(expected)), "{expr} in {zone}");
    }
    for expression in [
        "* * * *",
        "* * * * * *",
        "0/2 * * * *",
        "0 24 * * *",
        "*/0 * * * *",
        "0 * 31-28 * *",
        "*, 8 * * *",
        "0 0 * * Mon",
    ] {
        assert!(cron_rule(expression, "UTC").is_err(), "{expression}");
    }
    for zone in ["Earth/Unknown", "Etc/Unknown", "EST", "+05:00"] {
        assert!(cron_rule("* * * * *", zone).is_err(), "{zone}");
    }
    let mut state = ScheduleState::default();
    assert!(
        state
            .create(
                id("impossible"),
                None,
                "Check".into(),
                cron_rule("0 0 31 2 *", "UTC").unwrap(),
                utc("2026-01-01T00:00Z"),
                None
            )
            .is_err()
    );
    assert!(state.reminders.is_empty());
}

#[test]
fn backward_clock_change_crossing_midnight_keeps_the_elapsed_local_date() {
    let mut state = ScheduleState::default();
    state
        .create(
            id("night"),
            None,
            "Check".into(),
            cron_rule("30 1 * * *", "Antarctica/Casey").unwrap(),
            utc("2010-03-01T00:00Z"),
            None,
        )
        .unwrap();
    // At this instant the clock is on March 4 again. March 5 at 01:30
    // already ran with the previous +11 offset.
    state.reserve(utc("2010-03-04T15:30Z")).unwrap();
    assert_eq!(
        state.reservation.unwrap().occurrence_ms,
        utc("2010-03-04T14:30Z")
    );
    assert_eq!(state.reminders[0].due_ms, utc("2010-03-05T17:30Z"));
}

fn two_active_reminders() -> ScheduleState {
    let mut state = ScheduleState::default();
    for key in ["first", "other"] {
        state
            .create(
                id(key),
                None,
                key.into(),
                ScheduleRule::Every {
                    interval_ms: 60_000,
                },
                1,
                None,
            )
            .unwrap();
    }
    state
}

#[test]
fn equivalent_rules_preserve_the_committed_deadline_and_reject_empty_edits() {
    let daily = ScheduleRule::Daily {
        time: "09:00".into(),
        time_zone: "UTC".into(),
    };
    let all_week = ScheduleRule::Weekly {
        time: "09:00".into(),
        time_zone: "UTC".into(),
        weekdays_mask: 127,
    };
    for (rule, equivalent) in [
        (daily, all_week),
        (
            ScheduleRule::At { at_ms: 61_000 },
            ScheduleRule::After { delay_ms: 60_000 },
        ),
    ] {
        let mut state = ScheduleState::default();
        state
            .create(id("report"), None, "report".into(), rule, 1, None)
            .unwrap();
        let before = state.clone();
        let patch = ReminderEdit {
            rule: Some(equivalent),
            ..Default::default()
        };
        assert!(state.edit(&before.reminders[0], patch, 1_000).is_err());
        assert_eq!(state, before);
    }
}

#[test]
fn restating_a_finite_rule_after_its_last_occurrence_keeps_the_catch_up() {
    let mut state = ScheduleState::default();
    let rule = rrule("DTSTART:20260301T090000Z\nRRULE:FREQ=DAILY;COUNT=1").unwrap();
    let now = utc("2026-03-03T00:00:00Z");
    state
        .create(
            id("report"),
            None,
            "report".into(),
            rule.clone(),
            utc("2026-02-28T00:00:00Z"),
            None,
        )
        .unwrap();
    let before = state.reminders[0].clone();
    let patch = ReminderEdit {
        rule: Some(rule),
        title: Some("Updated".into()),
        ..Default::default()
    };
    state.edit(&before, patch, now).unwrap();
    assert_eq!(state.reminders[0].anchor_ms, before.anchor_ms);
    assert_eq!(state.reminders[0].due_ms, before.due_ms);
    assert_eq!(state.reminders[0].title.as_deref(), Some("Updated"));
    assert!(state.due_input(now).unwrap().is_some());
}

#[test]
fn editing_a_reminder_preserves_the_admitted_input_and_other_rules() {
    let mut state = two_active_reminders();
    let before_delivery = state.reminders[0].clone();
    let message = state.reserve(60_001).unwrap().message_id.clone();
    let admitted = state.clone();
    assert!(
        state
            .edit(
                &before_delivery,
                ReminderEdit {
                    prompt: Some("replace".into()),
                    ..ReminderEdit::default()
                },
                60_002
            )
            .is_err()
    );
    assert!(
        state
            .edit(
                &admitted.reminders[0],
                ReminderEdit {
                    prompt: Some("replace".into()),
                    rule: Some(ScheduleRule::At { at_ms: 2 }),
                    ..ReminderEdit::default()
                },
                60_002
            )
            .is_err()
    );
    assert_eq!(state, admitted);

    state
        .edit(
            &admitted.reminders[0],
            ReminderEdit {
                prompt: Some("New prompt".into()),
                active: Some(false),
                ..ReminderEdit::default()
            },
            60_003,
        )
        .unwrap();
    assert_eq!(state.reservation, admitted.reservation);
    assert_eq!(state.reminders[1], admitted.reminders[1]);
    assert_eq!(state.reminders[0].due_ms, admitted.reminders[0].due_ms);
    assert_eq!(
        state.reminders[0].anchor_ms,
        admitted.reminders[0].anchor_ms
    );
    assert!(!state.reminders[0].active);
    state.validate().unwrap();
    state.settle(&message).unwrap();

    let paused = state.reminders[0].clone();
    state
        .edit(
            &paused,
            ReminderEdit {
                rule: Some(ScheduleRule::After { delay_ms: 10 }),
                active: Some(true),
                ..ReminderEdit::default()
            },
            60_004,
        )
        .unwrap();
    assert_eq!(state.reminders[0].id, paused.id);
    assert_eq!(state.reminders[0].due_ms, 60_014);
    assert_eq!(state.reminders[0].last_delivery, paused.last_delivery);
    assert_eq!(state.allocated_rounds, 1);
    state.delete(&id("other")).unwrap();
    assert_eq!(state.next_due(), Some(120_001));
    let message = state.reserve(120_001).unwrap().message_id.clone();
    state.settle(&message).unwrap();
    let ended = state.reminders[0].clone();
    assert!(
        state
            .edit(
                &ended,
                ReminderEdit {
                    active: Some(true),
                    ..ReminderEdit::default()
                },
                120_002
            )
            .is_err()
    );
    assert_eq!(state.next_due(), None);
    state.validate().unwrap();
}

#[test]
fn dispatch_recovers_the_frozen_input_and_keeps_unsettled_work_outside_the_history_limit() {
    let task = id("in-new-session");
    let source = SessionId::new("original").unwrap();
    let rule = ScheduleRule::Every {
        interval_ms: 60_000,
    };
    let mut state = ScheduleState::default();
    for invalid in [0, 59, 604_801] {
        assert!(
            state
                .create(
                    task.clone(),
                    None,
                    "check".into(),
                    rule.clone(),
                    1,
                    Some(invalid)
                )
                .is_err()
        );
    }
    state
        .create(task.clone(), None, "check".into(), rule, 1, Some(65))
        .unwrap();
    for round in 1..=22 {
        let now = state.next_due().unwrap();
        assert!(state.reserve(now).is_err());
        let exact = state.dispatch(&source, now).unwrap().clone();
        assert!(state.next_due().is_none());
        let pending = state.clone().into_pending().unwrap();
        assert_eq!(pending.message_id, exact.message_id);
        assert_eq!(pending.text, exact.text);
        assert_eq!(exact.round, round);
        state.validate().unwrap();
        let frozen: ScheduleState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        frozen.validate().unwrap();
        assert_eq!(state, frozen);
        assert_eq!(
            pending.target_session_id,
            frozen.into_pending().unwrap().target_session_id
        );
        let reminder = state.reminders[0].clone();
        let before = state.clone();
        assert!(
            state
                .edit(
                    &reminder,
                    ReminderEdit {
                        title: None,
                        prompt: Some("changed".into()),
                        rule: None,
                        active: None,
                        new_session_interval_secs: None
                    },
                    now
                )
                .is_err()
        );
        assert!(state.delete(&task).is_err());
        assert!(state.settle(&exact.message_id).is_err());
        assert!(state.confirm(&message("wrong"), now).is_err());
        assert_eq!(state, before);
        let confirmed = state.clone().into_deliveries(&task).unwrap().len();
        assert_eq!(confirmed as u64, (round - 1).min(20));
        state.confirm(&exact.message_id, now + 7).unwrap();
        state.validate().unwrap();
        assert!(state.pending_id().is_none());
        assert_eq!(state.next_due(), Some(now + 65_007));
        let latest = state.reminders[0].last_delivery.as_ref().unwrap();
        assert_eq!(
            latest.target_session_id.as_ref(),
            Some(&pending.target_session_id)
        );
        assert_eq!(latest.lifetime_round, Some(round));
    }
    assert_eq!(
        state
            .clone()
            .into_deliveries(&task)
            .unwrap()
            .into_iter()
            .map(|r| r.lifetime_round.unwrap())
            .collect::<Vec<_>>(),
        (3..=22).rev().collect::<Vec<_>>()
    );
    state.delete(&task).unwrap();
    state.validate().unwrap();
    assert!(state.into_deliveries(&task).is_none());
}

#[test]
fn a_manual_dispatch_preserves_the_automatic_cadence_and_completed_cleanup_is_atomic() {
    let source = SessionId::new("original").unwrap();
    let task = id("one");
    let paused = id("paused");
    let mut state = ScheduleState::default();
    for name in [&task, &paused] {
        state
            .create(
                name.clone(),
                None,
                "fetch".into(),
                ScheduleRule::After { delay_ms: 1 },
                1,
                None,
            )
            .unwrap();
    }
    state
        .edit(
            &state.reminders[1].clone(),
            ReminderEdit {
                title: None,
                prompt: None,
                rule: None,
                active: Some(false),
                new_session_interval_secs: None,
            },
            1,
        )
        .unwrap();
    state
        .edit(
            &state.reminders[0].clone(),
            ReminderEdit {
                title: None,
                prompt: None,
                rule: None,
                active: None,
                new_session_interval_secs: Some(60),
            },
            1,
        )
        .unwrap();
    let manual = message("run-now");
    assert!(
        state
            .run_now(&task, manual.clone(), 1, &source)
            .unwrap()
            .0
            .is_none()
    );
    let pending = state.clone().into_pending().unwrap();
    assert!(pending.text.contains("fetch"));
    assert!(state.next_mark().is_none());
    assert_eq!(pending.message_id, manual);
    assert_eq!(state.allocated_rounds, 0);
    assert_eq!(state.reminders[0].due_ms, 2);
    state.validate().unwrap();
    state.confirm(&manual, 100).unwrap();
    assert!(
        state
            .run_now(&task, message("early"), 60_099, &source)
            .is_err()
    );
    let automatic = state.dispatch(&source, 60_100).unwrap().message_id.clone();
    assert!(state.delete_inactive(std::slice::from_ref(&task)).is_err());
    state.confirm(&automatic, 60_101).unwrap();
    let deliveries = state.clone().into_deliveries(&task).unwrap();
    assert_eq!(deliveries.len(), 2);
    assert_ne!(
        deliveries[0].target_session_id,
        deliveries[1].target_session_id
    );
    assert_eq!(deliveries[1].lifetime_round, None);
    let before = state.clone();
    assert!(
        state
            .delete_inactive(&[task.clone(), paused.clone()])
            .is_err()
    );
    assert!(
        state
            .delete_inactive(&[task.clone(), task.clone()])
            .is_err()
    );
    assert_eq!(state, before);
    state.delete_inactive(&[task]).unwrap();
    state.validate().unwrap();
    assert_eq!(state.reminders[0].id, paused);
    assert!(!state.reminders[0].active);
    assert_eq!(state.allocated_rounds, 1);
}

#[test]
fn local_weekdays_skip_missing_times_and_choose_the_earlier_fold() {
    let sunday = |time: &str| ScheduleRule::Weekly {
        weekdays_mask: 64,
        time: time.into(),
        time_zone: "America/New_York".into(),
    };
    let (after_gap, _) = sunday("02:30")
        .resolve(utc("2026-03-07T22:00:00Z"))
        .unwrap();
    assert_eq!(after_gap, utc("2026-03-15T06:30:00Z"));
    let (first, rule) = sunday("01:30")
        .resolve(utc("2026-10-31T23:00:00Z"))
        .unwrap();
    assert_eq!(first, utc("2026-11-01T05:30:00Z"));
    assert_eq!(
        rule.next(first, first).unwrap(),
        Some(utc("2026-11-08T06:30:00Z"))
    );
    let (at, _) = ScheduleRule::Monthly {
        day: 31,
        time: "07:00".into(),
        time_zone: "UTC".into(),
    }
    .resolve(utc("2026-02-01T00:00:00Z"))
    .unwrap();
    assert_eq!(at, utc("2026-03-31T07:00:00Z"));
}

fn rrule(value: &str) -> Result<ScheduleRule, serde_json::Error> {
    serde_json::from_value(serde_json::json!({"kind":"rrule","rrule":value}))
}

#[test]
fn rrule_counts_actual_occurrences_and_coalesces_without_replaying_the_gap() {
    assert!(rrule("DTSTART;TZID=America/New_York:20260308T023000\nRRULE:FREQ=DAILY").is_err());
    let (due, rule) =
        rrule("DTSTART;TZID=America/New_York:20260307T023000\nRRULE:FREQ=DAILY;COUNT=3")
            .unwrap()
            .resolve(utc("2026-03-01T00:00:00Z"))
            .unwrap();
    assert_eq!(due, utc("2026-03-07T07:30:00Z"));
    let now = utc("2026-03-09T12:00:00Z");
    let latest = rule.latest_due(due, now).unwrap();
    assert_eq!(latest, utc("2026-03-09T06:30:00Z"));
    let third = rule.next(latest, now).unwrap().unwrap();
    assert_eq!(third, utc("2026-03-10T06:30:00Z"));
    assert_eq!(rule.next(third, third).unwrap(), None);
    let (first, rule) =
        rrule("DTSTART;TZID=America/New_York:20261101T013000\nRRULE:FREQ=DAILY;COUNT=1")
            .unwrap()
            .resolve(utc("2026-10-30T00:00:00Z"))
            .unwrap();
    assert_eq!(first, utc("2026-11-01T05:30:00Z"));
    assert_eq!(rule.next(first, first).unwrap(), None);
}

#[test]
fn delayed_confirmation_preserves_cadence_without_replaying_missed_intervals() {
    let cadence = rsi_agent_schedule::Recurrence::Every {
        interval_ms: 60_000,
    };
    assert_eq!(cadence.next(61_000, 245_000).unwrap(), Some(301_000));
    assert_eq!(cadence.next(61_000, 60_000).unwrap(), Some(121_000));
}

#[test]
fn rrule_period_positions_year_days_and_weeks_use_unique_real_occurrences() {
    let start = utc("2025-12-31T23:59:59Z");
    let resolve = |body: &str| {
        rrule(&format!("DTSTART:20260101T080000Z\nRRULE:{body}"))
            .unwrap()
            .resolve(start)
            .unwrap()
    };
    let (first, rule) = resolve("FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1;COUNT=2");
    assert_eq!(first, utc("2026-01-30T08:00:00Z"));
    let second = rule.next(first, first).unwrap().unwrap();
    assert_eq!(second, utc("2026-02-27T08:00:00Z"));
    assert_eq!(rule.next(second, second).unwrap(), None);
    let (first, rule) = resolve("FREQ=YEARLY;BYYEARDAY=-1,1;COUNT=3");
    assert_eq!(first, utc("2026-01-01T08:00:00Z"));
    assert_eq!(
        rule.next(first, first).unwrap(),
        Some(utc("2026-12-31T08:00:00Z"))
    );
    let (first, _) = resolve("FREQ=YEARLY;BYWEEKNO=1;BYDAY=SU;WKST=MO");
    assert_eq!(first, utc("2026-01-04T08:00:00Z"));
    let (first, _) = resolve("FREQ=YEARLY;BYWEEKNO=-1;BYDAY=MO;WKST=MO");
    assert_eq!(first, utc("2026-12-28T08:00:00Z"));
    let (first, rule) = resolve("FREQ=DAILY;BYHOUR=8,10;BYSETPOS=1,-2;COUNT=2");
    let second = rule.next(first, first).unwrap().unwrap();
    assert_eq!(second, utc("2026-01-02T08:00:00Z"));
    assert_eq!(rule.next(second, second).unwrap(), None);
    let (first, rule) = resolve("FREQ=YEARLY;INTERVAL=500;COUNT=2");
    assert_eq!(
        rule.next(first, first).unwrap(),
        Some(utc("2526-01-01T08:00:00Z"))
    );
}

#[test]
fn rrule_rejects_ambiguous_or_intractable_period_filters() {
    for body in [
        "FREQ=MONTHLY;BYYEARDAY=3",
        "FREQ=YEARLY;BYWEEKNO=0",
        "FREQ=YEARLY;BYWEEKNO=1;BYDAY=1MO",
        "FREQ=WEEKLY;BYSETPOS=1",
        "FREQ=DAILY;BYHOUR=8,9;BYSETPOS=3",
        "FREQ=YEARLY;BYDAY=MO,TU,WE,TH,FR;BYHOUR=1,2,3,4,5,6,7;BYMINUTE=1,2,3,4,5,6",
    ] {
        assert!(
            rrule(&format!("DTSTART:20260101T080000Z\nRRULE:{body}")).is_err(),
            "{body}"
        );
    }
}
