//! The day boundary: day numbers, the day start hour, time zones with
//! negative, fractional, and large offsets, and DST changes.

mod common;

use common::*;
use inza_sched::*;

/// Unix ms of a UTC wall-clock time.
fn utc(y: i32, mo: u32, d: u32, h: i64, mi: i64) -> i64 {
    // Days from civil (Howard Hinnant), independent of the crate.
    let (y, m) = if mo <= 2 {
        (y - 1, mo + 9)
    } else {
        (y, mo - 3)
    };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m as i32 + 2) / 5 + d as i32 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = i64::from(era * 146_097 + doe - 719_468);
    days * DAY + h * HOUR + mi * MIN
}

#[test]
fn utc_helper_matches_known_instants() {
    assert_eq!(utc(1970, 1, 1, 0, 0), 0);
    assert_eq!(utc(2026, 1, 1, 12, 0), T0);
}

#[test]
fn day_numbers_count_local_days_from_1970() {
    // UTC, day starts at midnight: day N is the UTC date N days after
    // 1970-01-01.
    let b = boundary("UTC", 0);
    assert_eq!(day_for_timestamp(&b, utc(2026, 1, 1, 0, 0)).unwrap(), DAY0);
    assert_eq!(
        day_for_timestamp(&b, utc(2026, 1, 1, 0, 0) - 1).unwrap(),
        DAY0 - 1
    );
    assert_eq!(day_start_ms(&b, DAY0).unwrap(), utc(2026, 1, 1, 0, 0));
    // A leap day.
    assert_eq!(
        day_for_timestamp(&b, utc(2028, 2, 29, 12, 0)).unwrap(),
        DAY0 + 789
    );
}

#[test]
fn day_start_hour_23_and_0() {
    // With the day starting at 23:00, "2026-01-15" starts on the 15th at
    // 23:00, so the 15th at 22:59 is still the day of the 14th.
    let late = boundary("UTC", 23);
    assert_eq!(
        day_for_timestamp(&late, utc(2026, 1, 15, 22, 59)).unwrap(),
        DAY0 + 13
    );
    assert_eq!(
        day_for_timestamp(&late, utc(2026, 1, 15, 23, 0)).unwrap(),
        DAY0 + 14
    );
    assert_eq!(
        day_start_ms(&late, DAY0 + 14).unwrap(),
        utc(2026, 1, 15, 23, 0)
    );
    let midnight = boundary("UTC", 0);
    assert_eq!(
        day_for_timestamp(&midnight, utc(2026, 1, 15, 0, 0)).unwrap(),
        DAY0 + 14
    );
    assert_eq!(
        day_for_timestamp(&midnight, utc(2026, 1, 15, 0, 0) - 1).unwrap(),
        DAY0 + 13
    );
}

#[test]
fn negative_utc_offset() {
    // Los Angeles is UTC-8 in January. 2026-01-15 04:00 PST = 12:00 UTC.
    let b = boundary("America/Los_Angeles", 4);
    assert_eq!(
        day_start_ms(&b, DAY0 + 14).unwrap(),
        utc(2026, 1, 15, 12, 0)
    );
    assert_eq!(
        day_for_timestamp(&b, utc(2026, 1, 15, 11, 59)).unwrap(),
        DAY0 + 13
    );
    assert_eq!(
        day_for_timestamp(&b, utc(2026, 1, 15, 12, 0)).unwrap(),
        DAY0 + 14
    );
    // 2026-01-15 20:00 PST is already the 16th in UTC, but the local day
    // is the 15th.
    assert_eq!(
        day_for_timestamp(&b, utc(2026, 1, 16, 4, 0)).unwrap(),
        DAY0 + 14
    );
    // UTC-11: Pago Pago. 2026-01-15 04:00 local = 15:00 UTC.
    let b = boundary("Pacific/Pago_Pago", 4);
    assert_eq!(
        day_start_ms(&b, DAY0 + 14).unwrap(),
        utc(2026, 1, 15, 15, 0)
    );
}

#[test]
fn fractional_and_large_offsets() {
    // Kolkata UTC+5:30: 04:00 local = 22:30 UTC the day before.
    let b = boundary("Asia/Kolkata", 4);
    assert_eq!(
        day_start_ms(&b, DAY0 + 14).unwrap(),
        utc(2026, 1, 14, 22, 30)
    );
    // Kiritimati UTC+14: 04:00 local = 14:00 UTC the day before.
    let b = boundary("Pacific/Kiritimati", 4);
    assert_eq!(
        day_start_ms(&b, DAY0 + 14).unwrap(),
        utc(2026, 1, 14, 14, 0)
    );
    // Chatham UTC+13:45 in January (daylight time).
    let b = boundary("Pacific/Chatham", 4);
    assert_eq!(
        day_start_ms(&b, DAY0 + 14).unwrap(),
        utc(2026, 1, 14, 14, 15)
    );
}

#[test]
fn start_hour_in_a_dst_fold_uses_the_first_occurrence() {
    // New York, 2026-11-01: 02:00 EDT falls back to 01:00 EST, so 01:00
    // happens at 05:00 UTC and again at 06:00 UTC. The day starts at the
    // first one.
    let b = boundary("America/New_York", 1);
    let start = day_start_ms(&b, DAY0 + 304).unwrap();
    assert_eq!(start, utc(2026, 11, 1, 5, 0));
    assert_eq!(day_for_timestamp(&b, start - 1).unwrap(), DAY0 + 303);
    // The second 01:30 belongs to the new day.
    assert_eq!(
        day_for_timestamp(&b, utc(2026, 11, 1, 6, 30)).unwrap(),
        DAY0 + 304
    );
    let c = day_context(&b, start).unwrap();
    assert_eq!(c.next_day_start_ms - c.day_start_ms, 25 * HOUR);
}

#[test]
fn start_hour_in_a_midnight_dst_gap() {
    // São Paulo, 2018-11-04: 00:00 jumped to 01:00 (UTC-3 to UTC-2). With
    // the day starting at midnight, that day starts at 01:00 local, which
    // is 03:00 UTC, like the day before (00:00 at UTC-3). The 4th itself
    // ends at 00:00 UTC-2 on the 5th: 23 hours.
    let b = boundary("America/Sao_Paulo", 0);
    let c = day_context(&b, utc(2018, 11, 4, 12, 0)).unwrap();
    assert_eq!(c.day_start_ms, utc(2018, 11, 4, 3, 0));
    assert_eq!(c.next_day_start_ms, utc(2018, 11, 5, 2, 0));
    let before = day_context(&b, utc(2018, 11, 3, 12, 0)).unwrap();
    assert_eq!(before.today, c.today - 1);
    assert_eq!(before.next_day_start_ms - before.day_start_ms, 24 * HOUR);
    // The first instant after the gap starts the new day.
    assert_eq!(
        day_for_timestamp(&b, utc(2018, 11, 4, 3, 0) - 1).unwrap(),
        c.today - 1
    );
}

/// For every sampled instant, the day context contains it, day numbers
/// never go back, and each day's start maps back to that day. Samples every
/// 97 minutes within 2 days of a UTC offset change of the zone (from the
/// tz database through jiff, not from this crate), every 6 hours elsewhere.
fn check_zone_year(tz: &str, hour: u8, from_ms: i64, to_ms: i64) {
    let b = boundary(tz, hour);
    let zone = jiff::tz::TimeZone::get(tz).unwrap();
    let transitions: Vec<i64> = zone
        .following(jiff::Timestamp::from_millisecond(from_ms - 2 * DAY).unwrap())
        .map(|t| t.timestamp().as_millisecond())
        .take_while(|&ms| ms < to_ms + 2 * DAY)
        .collect();
    let near_transition = |t: i64| transitions.iter().any(|&x| (t - x).abs() <= 2 * DAY);
    let mut last_day = None;
    let mut t = from_ms;
    while t < to_ms {
        let c = day_context(&b, t).unwrap();
        assert!(
            c.day_start_ms <= t && t < c.next_day_start_ms,
            "{tz} {hour}: {t} not in [{}, {})",
            c.day_start_ms,
            c.next_day_start_ms
        );
        let len = c.next_day_start_ms - c.day_start_ms;
        assert!(
            (22 * HOUR..=26 * HOUR).contains(&len),
            "{tz} {hour}: day length {len}"
        );
        if let Some(last) = last_day {
            assert!(
                c.today == last || c.today == last + 1,
                "{tz} {hour}: {last} -> {}",
                c.today
            );
        }
        last_day = Some(c.today);
        assert_eq!(day_for_timestamp(&b, c.day_start_ms).unwrap(), c.today);
        assert_eq!(
            day_for_timestamp(&b, c.day_start_ms - 1).unwrap(),
            c.today - 1
        );
        assert_eq!(day_start_ms(&b, c.today + 1).unwrap(), c.next_day_start_ms);
        t += if near_transition(t) {
            97 * MIN
        } else {
            6 * HOUR
        };
    }
}

#[test]
fn every_instant_falls_in_its_day_across_dst_years() {
    let y2026 = (utc(2026, 1, 1, 0, 0), utc(2027, 1, 1, 0, 0));
    for tz in [
        "UTC",
        "Europe/Berlin",
        "America/Los_Angeles",
        "America/St_Johns",
        "Australia/Sydney",
        "Australia/Lord_Howe",
        "Asia/Kolkata",
        "Pacific/Chatham",
    ] {
        for hour in [0, 1, 2, 3, 4, 23] {
            check_zone_year(tz, hour, y2026.0, y2026.1);
        }
    }
    for hour in [0, 4, 23] {
        check_zone_year(
            "America/Sao_Paulo",
            hour,
            utc(2018, 1, 1, 0, 0),
            utc(2019, 1, 1, 0, 0),
        );
    }
}

#[test]
fn a_skipped_calendar_day_has_no_instants() {
    // Samoa skipped 2011-12-30 (UTC-10 to UTC+14 at the end of the 29th).
    // Day "30" has no instants: day 29 runs until 31st 04:00 local, and a
    // card due on the 30th is due on the 31st (due <= today).
    for hour in [0, 4, 23] {
        let b = boundary("Pacific/Apia", hour);
        let mut t = utc(2011, 12, 27, 0, 0);
        let mut last = None;
        while t < utc(2012, 1, 3, 0, 0) {
            let c = day_context(&b, t).unwrap();
            assert!(
                c.day_start_ms <= t && t < c.next_day_start_ms,
                "hour {hour}: {t} not in [{}, {}) of day {}",
                c.day_start_ms,
                c.next_day_start_ms,
                c.today
            );
            if let Some(last) = last {
                assert!(c.today >= last);
            }
            last = Some(c.today);
            t += 7 * MIN;
        }
    }
    let b = boundary("Pacific/Apia", 4);
    let d29 = day_for_timestamp(&b, utc(2011, 12, 29, 20, 0)).unwrap();
    // 2011-12-31 02:00 local (+14) is 2011-12-30 12:00 UTC: still day 29.
    assert_eq!(
        day_for_timestamp(&b, utc(2011, 12, 30, 12, 0)).unwrap(),
        d29
    );
    // 2011-12-31 04:00 local starts the next day, numbered as the 31st.
    assert_eq!(
        day_for_timestamp(&b, utc(2011, 12, 30, 14, 0)).unwrap(),
        d29 + 2
    );
}

#[test]
fn out_of_range_times_are_errors_not_panics() {
    let b = boundary("Europe/Berlin", 4);
    assert_eq!(
        day_for_timestamp(&b, i64::MAX),
        Err(SchedError::TimeOutOfRange)
    );
    assert_eq!(
        day_for_timestamp(&b, i64::MIN),
        Err(SchedError::TimeOutOfRange)
    );
    assert_eq!(day_start_ms(&b, i32::MAX), Err(SchedError::TimeOutOfRange));
    assert_eq!(day_start_ms(&b, i32::MIN), Err(SchedError::TimeOutOfRange));
    assert_eq!(day_context(&b, i64::MAX), Err(SchedError::TimeOutOfRange));
}
