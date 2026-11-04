//! Forecast, true retention, memory replay, and the optimizer's minimum
//! review count.

mod common;

use common::*;
use inza_sched::*;

#[test]
fn forecast_days_and_buried_cards() {
    let d = ctx(T0);
    let today = d.today;
    let mut buried = qcard("buried", "b", "d", review(today, 5, 5.0, 5));
    buried.flags = bury_manually(CardFlags::default(), &d);
    let tomorrow_step = Schedule {
        phase: Phase::Learning,
        due: Due::At {
            ms: d.next_day_start_ms + HOUR,
        },
        step_secs: 86_400,
        remaining_steps: 1,
        reps: 1,
        memory: memory(1.0, 5.0),
        last_review_day: Some(today),
        ..Schedule::new(0)
    };
    let interday = Schedule {
        due: Due::Day { day: today + 2 },
        ..tomorrow_step.clone()
    };
    let mut far = review(today, 5, 5.0, 5);
    far.due = Due::Day { day: today + 3 };
    let cards = vec![
        buried,
        qcard("step", "s", "d", tomorrow_step),
        qcard("interday", "i", "d", interday),
        qcard("far", "f", "d", far),
    ];
    let f = forecast(&cards, &d, 3);
    let days: Vec<i32> = f.iter().map(|x| x.day).collect();
    assert_eq!(days, [today, today + 1, today + 2]);
    let counts: Vec<(u32, u32)> = f.iter().map(|x| (x.learning, x.review)).collect();
    // The buried review counts tomorrow; the step due tomorrow counts as
    // learning tomorrow; interday learning on its day; "far" is past the
    // horizon.
    assert_eq!(counts, [(0, 0), (1, 1), (1, 0)]);
    assert!(forecast(&cards, &d, 0).is_empty());
}

fn rr(time_ms: i64, grade: Grade, kind: ReviewKind, last: u32) -> RetentionReview {
    RetentionReview {
        time_ms,
        grade,
        kind,
        last_interval_days: last,
    }
}

#[test]
fn true_retention_bounds_and_maturity() {
    let reviews = [
        rr(T0, Grade::Hard, ReviewKind::Review, 20),
        rr(T0, Grade::Again, ReviewKind::Review, 21),
        rr(T0 + DAY - 1, Grade::Easy, ReviewKind::Review, 21),
        // Outside the window: `to` is exclusive.
        rr(T0 + DAY, Grade::Again, ReviewKind::Review, 5),
        rr(T0 - 1, Grade::Again, ReviewKind::Review, 5),
        // Only review cards count.
        rr(T0, Grade::Again, ReviewKind::Relearning, 30),
        rr(T0, Grade::Again, ReviewKind::Learning, 0),
    ];
    let t = true_retention(&reviews, T0, T0 + DAY);
    // 20 days is young, 21 is mature; Hard passes.
    assert_eq!(
        (
            t.young_passed,
            t.young_failed,
            t.mature_passed,
            t.mature_failed
        ),
        (1, 0, 1, 1)
    );
    assert_eq!(t.young_retention, Some(1.0));
    assert_eq!(t.mature_retention, Some(0.5));
    assert_eq!(t.retention, Some(2.0 / 3.0));
    let none = true_retention(&reviews, T0 + 2 * DAY, T0 + 3 * DAY);
    assert_eq!(
        (none.retention, none.young_retention, none.mature_retention),
        (None, None, None)
    );
}

fn rv(day: i32, grade: Grade) -> ReplayReview {
    ReplayReview { day, grade }
}

#[test]
fn replay_treats_an_earlier_day_as_the_same_day() {
    // Reviews are replayed in log order; a review on a day before the
    // previous one has an elapsed time of 0 (device clocks can disagree).
    let out_of_order = replay_memory(
        &[rv(0, Grade::Good), rv(5, Grade::Good), rv(3, Grade::Good)],
        &[],
    );
    let same_day = replay_memory(
        &[rv(0, Grade::Good), rv(5, Grade::Good), rv(5, Grade::Good)],
        &[],
    );
    assert_eq!(out_of_order.unwrap(), same_day.unwrap());
    // The elapsed days matter otherwise.
    assert_ne!(
        replay_memory(&[rv(0, Grade::Good), rv(5, Grade::Good)], &[]).unwrap(),
        replay_memory(&[rv(0, Grade::Good), rv(9, Grade::Good)], &[]).unwrap()
    );
    assert_eq!(replay_memory(&[], &[]), Ok(None));
}

#[test]
fn replay_matches_answers_with_custom_parameters() {
    let mut params = default_parameters();
    params[2] = 3.5;
    params[8] = 1.7;
    let p = DeckPreset {
        fsrs_parameters: params.clone(),
        ..DeckPreset::default()
    };
    let mut s = Schedule::new(0);
    let mut log = vec![];
    for (offset, g) in [
        (0, Grade::Hard),
        (10 * MIN, Grade::Good),
        (2 * DAY, Grade::Good),
        (9 * DAY, Grade::Again),
        (9 * DAY + 10 * MIN, Grade::Good),
        (20 * DAY, Grade::Easy),
    ] {
        s = answer("c", &s, g, T0 + offset, &p);
        log.push(rv(s.last_review_day.unwrap(), g));
    }
    let replayed = replay_memory(&log, &params).unwrap();
    assert_eq!(replayed, s.memory);
    assert_ne!(
        replayed,
        replay_memory(&log, &[]).unwrap(),
        "the parameters are used"
    );
}

#[test]
fn invalid_parameters_are_errors() {
    let mut nan = default_parameters();
    nan[4] = f32::NAN;
    for params in [vec![1.0, 2.0], nan] {
        assert!(matches!(
            check_parameters(&params),
            Err(SchedError::InvalidParameters { .. })
        ));
        assert!(matches!(
            replay_memory(&[rv(0, Grade::Good)], &params),
            Err(SchedError::InvalidParameters { .. })
        ));
    }
    // The message says what is wrong and what to do.
    let m = check_parameters(&[1.0, 2.0]).unwrap_err().to_string();
    assert!(m.contains("2 values") && m.contains("defaults"), "{m}");
    assert_eq!(check_parameters(&[]), Ok(()));
    assert_eq!(check_parameters(&default_parameters()), Ok(()));
}

// ---------- optimizer ----------

fn history(card: &str, days: &[i32]) -> CardHistory {
    CardHistory {
        card_id: card.into(),
        reviews: days
            .iter()
            .enumerate()
            .map(|(i, d)| {
                rv(
                    *d,
                    if i % 5 == 3 {
                        Grade::Again
                    } else {
                        Grade::Good
                    },
                )
            })
            .collect(),
    }
}

#[test]
fn training_reviews_are_reviews_on_a_later_day() {
    // The first review and same-day reviews are not training reviews.
    assert_eq!(training_review_count(&[history("a", &[0, 0, 1, 1, 3])]), 2);
    assert_eq!(training_review_count(&[history("a", &[4])]), 0);
    // An earlier day than the previous review counts as the same day.
    assert_eq!(training_review_count(&[history("a", &[0, 5, 3])]), 1);
    assert_eq!(training_review_count(&[]), 0);
}

/// Simulated learners: each card is reviewed on growing intervals and
/// forgets with a probability that grows with the interval. 8 training
/// reviews per card.
fn simulated(cards: usize) -> Vec<CardHistory> {
    let mut out = vec![];
    for c in 0..cards {
        let mut day = 0;
        let mut ivl = 1;
        let mut reviews = vec![rv(day, Grade::Good)];
        for r in 0..8 {
            day += ivl;
            let h = fuzz_factor(fuzz_seed(&format!("sim{c}"), r));
            let forgot = h < 0.04 * ivl as f32 / 3.0;
            let grade = if forgot { Grade::Again } else { Grade::Good };
            reviews.push(rv(day, grade));
            ivl = if forgot { 1 } else { ivl * 3 };
        }
        out.push(CardHistory {
            card_id: format!("sim{c}"),
            reviews,
        });
    }
    out
}

#[test]
fn optimizer_minimum_is_inclusive_and_keeps_parameters_only_if_log_loss_improves() {
    let input = |histories: Vec<CardHistory>, current_parameters: Vec<f32>| OptimizeInput {
        histories,
        current_parameters,
        num_relearning_steps: 1,
    };
    // Exactly the minimum.
    let mut histories = simulated(50);
    assert_eq!(training_review_count(&histories), MIN_TRAINING_REVIEWS);
    let r = optimize_parameters(&input(histories.clone(), vec![])).unwrap();
    assert_eq!(r.review_count, MIN_TRAINING_REVIEWS);
    // The simulated learners differ from the defaults, so training helps.
    assert!(r.improved, "{r:?}");
    assert_eq!(r.improved, r.log_loss_after < r.log_loss_before);
    assert_eq!(r.parameters.len(), 21);

    // From the trained parameters, training finds the same parameters
    // again: the loss before is the first run's loss after, nothing
    // improves, and the parameters stay the same.
    let r2 = optimize_parameters(&input(histories.clone(), r.parameters.clone())).unwrap();
    assert_eq!(r2.log_loss_before, r.log_loss_after);
    assert_eq!(r2.improved, r2.log_loss_after < r2.log_loss_before);
    assert!(!r2.improved, "{r2:?}");
    assert_eq!(r2.parameters, r.parameters);

    // One review fewer than the minimum.
    histories[0].reviews.pop();
    assert_eq!(
        optimize_parameters(&input(histories, vec![])),
        Err(SchedError::NotEnoughReviews {
            have: MIN_TRAINING_REVIEWS - 1,
            need: MIN_TRAINING_REVIEWS
        })
    );
}
