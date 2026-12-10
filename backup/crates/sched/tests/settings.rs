//! `DeckPreset::validate` and `UserSettings::validate`: the bounds of each
//! option and the error for each.

use inza_sched::*;

fn preset_with(change: impl FnOnce(&mut DeckPreset)) -> DeckPreset {
    let mut p = DeckPreset::default();
    change(&mut p);
    p
}

/// The option an `InvalidOption` error names.
fn invalid_option(result: Result<(), SchedError>) -> &'static str {
    match result {
        Err(SchedError::InvalidOption { option, .. }) => option,
        other => panic!("expected InvalidOption, got {other:?}"),
    }
}

#[test]
fn desired_retention_is_0_70_to_0_99() {
    assert_eq!(DeckPreset::default().validate(), Ok(()));
    for value in [0.70, 0.99] {
        let p = preset_with(|p| p.desired_retention = value);
        assert_eq!(p.validate(), Ok(()), "{value}");
    }
    for value in [0.69, 0.991] {
        let p = preset_with(|p| p.desired_retention = value);
        assert_eq!(
            p.validate(),
            Err(SchedError::InvalidDesiredRetention { value })
        );
    }
}

#[test]
fn steps_are_one_second_to_the_maximum_interval() {
    // The longest step: MAX_INTERVAL_DAYS days, in minutes (exact in f32).
    let longest = (MAX_INTERVAL_DAYS * 1440) as f32;
    let a_day_more = ((MAX_INTERVAL_DAYS + 1) * 1440) as f32;
    // settings.rs allows steps from 1 second, so half a minute passes.
    for mins in [1.0, 0.5, 0.02, longest] {
        let p = preset_with(|p| p.learning_steps_mins = vec![mins]);
        assert_eq!(p.validate(), Ok(()), "learning {mins}");
        let p = preset_with(|p| p.relearning_steps_mins = vec![1.0, mins]);
        assert_eq!(p.validate(), Ok(()), "relearning {mins}");
    }
    // 0.01 minutes is 0.6 seconds.
    for mins in [0.01, 0.0, -1.0, f32::NAN, f32::INFINITY, a_day_more] {
        let p = preset_with(|p| p.learning_steps_mins = vec![1.0, mins]);
        assert_eq!(
            invalid_option(p.validate()),
            "learning_steps_mins",
            "learning {mins}"
        );
        let p = preset_with(|p| p.relearning_steps_mins = vec![mins]);
        assert_eq!(
            invalid_option(p.validate()),
            "relearning_steps_mins",
            "relearning {mins}"
        );
    }
    // No steps is valid.
    let p = preset_with(|p| {
        p.learning_steps_mins.clear();
        p.relearning_steps_mins.clear();
    });
    assert_eq!(p.validate(), Ok(()));
}

#[test]
fn maximum_interval_is_1_to_max_interval_days() {
    for days in [1, MAX_INTERVAL_DAYS] {
        let p = preset_with(|p| p.maximum_interval_days = days);
        assert_eq!(p.validate(), Ok(()), "{days}");
    }
    for days in [0, MAX_INTERVAL_DAYS + 1, u32::MAX] {
        let p = preset_with(|p| p.maximum_interval_days = days);
        assert_eq!(
            invalid_option(p.validate()),
            "maximum_interval_days",
            "{days}"
        );
    }
}

#[test]
fn user_settings_check_the_time_zone_and_day_start_hour() {
    assert_eq!(UserSettings::default().validate(), Ok(()));
    let user = |timezone: &str, day_start_hour: u8| UserSettings {
        timezone: timezone.into(),
        day_start_hour,
        ..UserSettings::default()
    };
    assert_eq!(user("Europe/Berlin", 0).validate(), Ok(()));
    assert_eq!(user("Asia/Kolkata", 23).validate(), Ok(()));
    assert_eq!(
        user("Mars/Olympus", 4).validate(),
        Err(SchedError::InvalidTimezone {
            name: "Mars/Olympus".into()
        })
    );
    assert_eq!(
        user("UTC", 24).validate(),
        Err(SchedError::InvalidDayStartHour { hour: 24 })
    );
}
