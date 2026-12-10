mod common;

use common::*;
use inza_sched::*;

#[test]
fn passing_reviews_are_ordered_and_capped() {
    let p = DeckPreset {
        maximum_interval_days: 30,
        ..DeckPreset::default()
    };
    let mut s = answer("c", &Schedule::new(0), Grade::Easy, T0, &p);
    for _ in 0..8 {
        let t = day_start_ms(&boundary("UTC", 4), due_day(&s)).unwrap() + 6 * HOUR;
        let all = preview_answers(&input("c", &s, Grade::Good, ctx(t), &p)).unwrap();
        let (h, g, e) = (
            all.hard.schedule.interval_days,
            all.good.schedule.interval_days,
            all.easy.schedule.interval_days,
        );
        assert!(h <= 30 && g <= 30 && e <= 30);
        assert!(h < g || g == 30, "{h} {g} {e}");
        assert!(g < e || e == 30, "{h} {g} {e}");
        s = all.good.schedule;
    }
    assert_eq!(s.interval_days, 30);
}

#[test]
fn replay_equals_incremental() {
    let p = DeckPreset::default();
    let grades = [
        (0, Grade::Good),
        (10 * MIN, Grade::Good),
        (3 * DAY, Grade::Good),
        (10 * DAY, Grade::Again),
        (10 * DAY + 10 * MIN, Grade::Good),
        (13 * DAY, Grade::Hard),
        (30 * DAY, Grade::Easy),
        (30 * DAY + HOUR, Grade::Again),
    ];
    let mut s = Schedule::new(0);
    let mut reviews = Vec::new();
    for (offset, g) in grades {
        let t = T0 + offset;
        s = answer("c", &s, g, t, &p);
        reviews.push(ReplayReview {
            day: s.last_review_day.unwrap(),
            grade: g,
        });
        let replayed = replay_memory(&reviews, &[]).unwrap();
        assert_eq!(replayed, s.memory, "after {} reviews", reviews.len());
    }
}

// ---------- stats ----------

#[test]
fn forecast_counts_due_cards_per_day() {
    let d = ctx(T0);
    let today = d.today;
    let mut future = review(today, 5, 5.0, 5);
    future.due = Due::Day { day: today + 2 };
    let mut overdue = review(today, 5, 5.0, 5);
    overdue.due = Due::Day { day: today - 3 };
    let learn = Schedule {
        phase: Phase::Learning,
        due: Due::At { ms: T0 + MIN },
        ..Schedule::new(0)
    };
    let mut suspended = qcard("s", "s", "d", review(today, 5, 5.0, 5));
    suspended.flags.suspended = true;
    let cards = vec![
        qcard("a", "a", "d", future),
        qcard("b", "b", "d", overdue),
        qcard("c", "c", "d", learn),
        qcard("n", "n", "d", Schedule::new(0)),
        suspended,
    ];
    let f = forecast(&cards, &d, 3);
    assert_eq!(f.len(), 3);
    assert_eq!((f[0].day, f[0].review, f[0].learning), (today, 1, 1));
    assert_eq!((f[1].review, f[2].review), (0, 1));
}

#[test]
fn settings_defaults_and_missing_fields() {
    let p = DeckPreset::default();
    assert_eq!((p.new_per_day, p.reviews_per_day), (20, 200));
    assert_eq!(p.learning_steps_mins, vec![1.0, 10.0]);
    assert_eq!(p.relearning_steps_mins, vec![10.0]);
    assert_eq!(
        (
            p.desired_retention,
            p.maximum_interval_days,
            p.leech_threshold
        ),
        (0.9, 36_500, 8)
    );
    assert!(!p.bury_new && !p.bury_reviews && !p.bury_interday_learning);
    // Missing fields take defaults.
    let partial: DeckPreset = serde_json::from_str(r#"{"new_per_day": 5}"#).unwrap();
    assert_eq!(partial.new_per_day, 5);
    assert_eq!(partial.reviews_per_day, 200);
    let u: UserSettings = serde_json::from_str(r#"{"timezone": "Asia/Tokyo"}"#).unwrap();
    assert_eq!((u.day_start_hour, u.learn_ahead_mins), (4, 20));
}
