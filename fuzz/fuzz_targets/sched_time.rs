//! The scheduler under odd time: time zones (DST gaps and folds), day start
//! hours, clock jumps, extreme timestamps and intervals, and chains of
//! answers. Checks, for every input that the scheduler accepts:
//!
//! - the day of an instant lies in its bounds: start(day) <= ms < start(day + 1);
//! - day numbers never go backwards when time goes forward;
//! - an answer to a valid schedule gives a valid schedule, due today or
//!   later, with an interval within the preset's maximum;
//! - memory replay and the queue never panic and stay finite.
#![no_main]

use arbitrary::Arbitrary;
use inza_sched::{
    self as sched, AnswerInput, CardFlags, DayBoundary, DeckPreset, DeckToday, Due, DueDateSpec,
    Grade, Phase, QueueCard, QueueRequest, ReplayReview, Schedule, UserSettings,
};
use libfuzzer_sys::fuzz_target;

const ZONES: &[&str] = &[
    "UTC",
    "Europe/Berlin",
    "America/New_York",
    "Australia/Lord_Howe", // 30-minute DST shift
    "Pacific/Apia",        // skipped a whole day in 2011
    "Pacific/Kiritimati",  // UTC+14
    "Pacific/Pago_Pago",   // UTC-11
    "Asia/Tashkent",
    "Asia/Kathmandu", // +05:45
    "America/Santiago",
    "Africa/Casablanca", // DST off during Ramadan
    "Antarctica/Troll",  // 2-hour DST shift
    "Etc/GMT-14",
];

#[derive(Arbitrary, Debug)]
enum Zone {
    Known(u8),
    Raw(String),
}

#[derive(Arbitrary, Debug)]
enum Instant {
    /// Around 2026, in seconds from 2026-01-01.
    Near(i32),
    Raw(i64),
}

impl Instant {
    fn ms(&self) -> i64 {
        match self {
            Instant::Near(s) => 1_767_225_600_000 + i64::from(*s) * 1000,
            Instant::Raw(m) => *m,
        }
    }
}

#[derive(Arbitrary, Debug)]
struct Step {
    /// Clock jump before the answer, in seconds (negative: back in time).
    jump: i32,
    grade: u8,
    duration_ms: u32,
}

#[derive(Arbitrary, Debug)]
struct Input {
    zone: Zone,
    hour: u8,
    start: Instant,
    probes: Vec<i32>,
    learning_steps: Vec<f32>,
    relearning_steps: Vec<f32>,
    max_interval: u32,
    retention: f32,
    steps: Vec<Step>,
    due_spec: String,
    replay: Vec<(i32, u8)>,
}

fn boundary(i: &Input) -> DayBoundary {
    DayBoundary {
        timezone: match &i.zone {
            Zone::Known(k) => ZONES[*k as usize % ZONES.len()].to_string(),
            Zone::Raw(s) => s.clone(),
        },
        day_start_hour: i.hour,
    }
}

fuzz_target!(|input: Input| {
    if input.steps.len() > 40 || input.probes.len() > 40 || input.replay.len() > 200 {
        return;
    }
    let b = boundary(&input);
    let start = input.start.ms();

    // Day bounds and monotonic days.
    let mut probes: Vec<i64> = input
        .probes
        .iter()
        .map(|p| start.saturating_add(i64::from(*p) * 997))
        .collect();
    probes.push(start);
    probes.sort();
    let mut last: Option<i32> = None;
    for &ms in &probes {
        let Ok(day) = sched::day_for_timestamp(&b, ms) else {
            continue;
        };
        if let (Ok(lo), Ok(hi)) = (sched::day_start_ms(&b, day), sched::day_start_ms(&b, day + 1)) {
            assert!(lo <= ms && ms < hi, "{b:?}: {ms} is day {day} but day bounds are {lo}..{hi}");
            assert!(lo < hi);
        }
        if let Some(l) = last {
            assert!(day >= l, "{b:?}: day went back from {l} to {day} at {ms}");
        }
        last = Some(day);
        let _ = sched::day_context(&b, ms).map(|c| c.secs_until_next_day());
    }

    // A chain of answers with clock jumps.
    let mut preset = DeckPreset::default();
    if !input.learning_steps.is_empty() {
        preset.learning_steps_mins = input.learning_steps.iter().take(8).copied().collect();
    }
    if !input.relearning_steps.is_empty() {
        preset.relearning_steps_mins = input.relearning_steps.iter().take(8).copied().collect();
    }
    if input.max_interval != 0 {
        preset.maximum_interval_days = input.max_interval;
    }
    if input.retention != 0.0 {
        preset.desired_retention = input.retention;
    }
    let preset_ok = preset.validate().is_ok();
    let mut schedule = Schedule::new(0);
    let mut now = start;
    for st in &input.steps {
        now = now.saturating_add(i64::from(st.jump) * 1000);
        let Ok(day) = sched::day_context(&b, now) else {
            continue;
        };
        let grade = Grade::from_number(1 + u32::from(st.grade) % 4).unwrap();
        let ai = AnswerInput {
            card_id: "d:n:".into(),
            schedule: schedule.clone(),
            grade,
            day,
            preset: preset.clone(),
            duration_ms: st.duration_ms,
            load_balance: None,
        };
        let _ = sched::preview_answers(&ai);
        let Ok(out) = sched::answer_card(&ai) else {
            continue;
        };
        if preset_ok && schedule.validate().is_ok() {
            out.schedule
                .validate()
                .unwrap_or_else(|e| panic!("{e}: {:?} after {:?} on {day:?}", out.schedule, schedule));
            match out.schedule.due {
                Due::Day { day: d } => assert!(d >= day.today, "due day {d} before today {day:?}"),
                Due::At { ms } => assert!(ms >= now, "due at {ms} before now {now}"),
                Due::New { .. } => panic!("an answered card is new"),
            }
            if out.schedule.phase == Phase::Review {
                assert!(
                    out.schedule.interval_days <= preset.maximum_interval_days.max(1),
                    "interval {} above max {}",
                    out.schedule.interval_days,
                    preset.maximum_interval_days
                );
            }
        }
        schedule = out.schedule;

        // The queue with this card never panics.
        let req = QueueRequest {
            cards: vec![QueueCard {
                card_id: "d:n:".into(),
                note_id: "n".into(),
                deck_id: "d".into(),
                tags: vec![],
                schedule: schedule.clone(),
                flags: CardFlags::default(),
            }],
            decks: vec![DeckToday {
                deck_id: "d".into(),
                preset: preset.clone(),
                new_done_today: 0,
                reviews_done_today: 0,
            }],
            tag_filter: vec![],
            user: UserSettings::default(),
            user_new_done_today: 0,
            user_reviews_done_today: 0,
            day,
        };
        let _ = sched::build_queue(&req);
        let _ = sched::forecast(&req.cards, &day, 30);
    }

    // Set due date text and the action itself.
    if let (Ok(spec), Ok(day)) = (input.due_spec.parse::<DueDateSpec>(), sched::day_context(&b, now)) {
        assert!(spec.validate().is_ok() && spec.min_days <= spec.max_days);
        let s = sched::set_due_date("d:n:", &schedule, spec, &day);
        if let Due::Day { day: d } = s.due {
            assert!(d >= day.today);
        }
    }

    // Replay of arbitrary review days and grades.
    let reviews: Vec<ReplayReview> = input
        .replay
        .iter()
        .map(|(d, g)| ReplayReview {
            day: *d,
            grade: Grade::from_number(1 + u32::from(*g) % 4).unwrap(),
        })
        .collect();
    if let Ok(Some(m)) = sched::replay_memory(&reviews, &sched::default_parameters()) {
        assert!(m.stability.is_finite() && m.difficulty.is_finite(), "{m:?}");
    }
});
