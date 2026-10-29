//! The day boundary. A day starts at `day_start_hour` local time in the
//! user's IANA time zone. Day numbers count local calendar days since
//! 1970-01-01: the day that starts on 1970-01-01 is day 0.

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use crate::error::SchedError;

/// The per-user day boundary setting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayBoundary {
    /// IANA time zone name. The tz database is bundled, so every platform
    /// gives the same answer.
    pub timezone: String,
    /// 0–23.
    pub day_start_hour: u8,
}

/// "Today", computed once and passed to the other functions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayContext {
    pub today: i32,
    pub now_ms: i64,
    /// When today started, in Unix milliseconds.
    pub day_start_ms: i64,
    /// When the next day starts, in Unix milliseconds.
    pub next_day_start_ms: i64,
}

impl DayContext {
    /// Whole seconds until the next day starts.
    pub fn secs_until_next_day(&self) -> u32 {
        ((self.next_day_start_ms - self.now_ms).max(0) / 1000).min(u32::MAX as i64) as u32
    }

    /// The day of an instant, for counting: today for any instant before
    /// the next day starts (overdue counts today), then whole 24-hour days
    /// after that.
    pub(crate) fn day_of_ms(&self, ms: i64) -> i32 {
        if ms < self.next_day_start_ms {
            self.today
        } else {
            let days = (ms - self.next_day_start_ms) / 86_400_000;
            self.today
                .saturating_add(1)
                .saturating_add(days.min(i64::from(i32::MAX)) as i32)
        }
    }
}

fn time_zone(b: &DayBoundary) -> Result<TimeZone, SchedError> {
    if b.day_start_hour > 23 {
        return Err(SchedError::InvalidDayStartHour {
            hour: b.day_start_hour,
        });
    }
    TimeZone::get(&b.timezone).map_err(|_| SchedError::InvalidTimezone {
        name: b.timezone.clone(),
    })
}

/// Days from 1970-01-01 to a proleptic Gregorian date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date `days` after 1970-01-01.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

fn start_of(tz: &TimeZone, hour: u8, day: i64) -> Result<i64, SchedError> {
    let (y, m, d) = civil_from_days(day);
    let year = i16::try_from(y).map_err(|_| SchedError::TimeOutOfRange)?;
    let date = Date::new(year, m as i8, d as i8).map_err(|_| SchedError::TimeOutOfRange)?;
    // A start hour inside a DST gap resolves to the first valid instant
    // after it; inside a fold, to the first occurrence.
    let ts = tz
        .to_ambiguous_timestamp(date.at(hour as i8, 0, 0, 0))
        .compatible()
        .map_err(|_| SchedError::TimeOutOfRange)?;
    Ok(ts.as_millisecond())
}

/// The day number that contains the instant `ms`.
pub fn day_for_timestamp(boundary: &DayBoundary, ms: i64) -> Result<i32, SchedError> {
    let tz = time_zone(boundary)?;
    let ts = Timestamp::from_millisecond(ms).map_err(|_| SchedError::TimeOutOfRange)?;
    let date = ts.to_zoned(tz.clone()).date();
    let local_day = days_from_civil(
        i64::from(date.year()),
        i64::from(date.month()),
        i64::from(date.day()),
    );
    // Before the start hour, the instant belongs to an earlier day. Usually
    // the previous one; when the zone skipped a calendar day (Samoa,
    // 2011-12-30), that day has no instants and starts at the same time as
    // the next, so go back once more.
    let mut day = local_day;
    while ms < start_of(&tz, boundary.day_start_hour, day)? {
        if day < local_day - 2 {
            return Err(SchedError::TimeOutOfRange);
        }
        day -= 1;
    }
    i32::try_from(day).map_err(|_| SchedError::TimeOutOfRange)
}

/// When day `day` starts, in Unix milliseconds.
pub fn day_start_ms(boundary: &DayBoundary, day: i32) -> Result<i64, SchedError> {
    let tz = time_zone(boundary)?;
    start_of(&tz, boundary.day_start_hour, i64::from(day))
}

/// Today's day number and its bounds at `now_ms`.
pub fn day_context(boundary: &DayBoundary, now_ms: i64) -> Result<DayContext, SchedError> {
    let today = day_for_timestamp(boundary, now_ms)?;
    Ok(DayContext {
        today,
        now_ms,
        day_start_ms: day_start_ms(boundary, today)?,
        next_day_start_ms: day_start_ms(boundary, today + 1)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(tz: &str, hour: u8) -> DayBoundary {
        DayBoundary {
            timezone: tz.into(),
            day_start_hour: hour,
        }
    }

    fn ms(tz: &str, y: i16, mo: i8, d: i8, h: i8, mi: i8) -> i64 {
        TimeZone::get(tz)
            .unwrap()
            .to_ambiguous_timestamp(jiff::civil::date(y, mo, d).at(h, mi, 0, 0))
            .compatible()
            .unwrap()
            .as_millisecond()
    }

    #[test]
    fn civil_roundtrip() {
        for day in [-800_000, -1, 0, 1, 19_000, 20_000, 2_000_000] {
            let (y, m, d) = civil_from_days(day);
            assert_eq!(days_from_civil(y, m, d), day);
        }
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
    }

    #[test]
    fn utc_midnight_start() {
        let bd = b("UTC", 0);
        assert_eq!(day_for_timestamp(&bd, 0).unwrap(), 0);
        assert_eq!(day_for_timestamp(&bd, -1).unwrap(), -1);
        assert_eq!(day_for_timestamp(&bd, 86_400_000).unwrap(), 1);
        assert_eq!(day_start_ms(&bd, 1).unwrap(), 86_400_000);
    }

    #[test]
    fn day_start_hour_edges() {
        let bd = b("Europe/Berlin", 4);
        let tz = "Europe/Berlin";
        let d = day_for_timestamp(&bd, ms(tz, 2026, 1, 15, 12, 0)).unwrap();
        // 03:59 belongs to the previous day, 04:00 to the new one.
        assert_eq!(
            day_for_timestamp(&bd, ms(tz, 2026, 1, 16, 3, 59)).unwrap(),
            d
        );
        assert_eq!(
            day_for_timestamp(&bd, ms(tz, 2026, 1, 16, 4, 0)).unwrap(),
            d + 1
        );
        assert_eq!(
            day_for_timestamp(&bd, ms(tz, 2026, 1, 16, 4, 0) - 1).unwrap(),
            d
        );
        // Just after local midnight is still yesterday.
        assert_eq!(
            day_for_timestamp(&bd, ms(tz, 2026, 1, 16, 0, 30)).unwrap(),
            d
        );
        let ctx = day_context(&bd, ms(tz, 2026, 1, 16, 0, 30)).unwrap();
        assert_eq!(ctx.day_start_ms, ms(tz, 2026, 1, 15, 4, 0));
        assert_eq!(ctx.next_day_start_ms, ms(tz, 2026, 1, 16, 4, 0));
    }

    #[test]
    fn dst_spring_forward_day_is_23_hours() {
        // Europe/Berlin: 2026-03-29 02:00 → 03:00.
        let bd = b("Europe/Berlin", 4);
        let ctx = day_context(&bd, ms("Europe/Berlin", 2026, 3, 28, 12, 0)).unwrap();
        assert_eq!(ctx.next_day_start_ms - ctx.day_start_ms, 23 * 3_600_000);
        let next = day_context(&bd, ctx.next_day_start_ms).unwrap();
        assert_eq!(next.today, ctx.today + 1);
        assert_eq!(next.next_day_start_ms - next.day_start_ms, 24 * 3_600_000);
    }

    #[test]
    fn dst_fall_back_day_is_25_hours() {
        // America/New_York: 2026-11-01 02:00 → 01:00.
        let bd = b("America/New_York", 4);
        let ctx = day_context(&bd, ms("America/New_York", 2026, 10, 31, 12, 0)).unwrap();
        assert_eq!(ctx.next_day_start_ms - ctx.day_start_ms, 25 * 3_600_000);
        // Both 01:30s belong to the same day.
        let first = ms("America/New_York", 2026, 11, 1, 1, 30);
        assert_eq!(day_for_timestamp(&bd, first).unwrap(), ctx.today);
        assert_eq!(
            day_for_timestamp(&bd, first + 3_600_000).unwrap(),
            ctx.today
        );
    }

    #[test]
    fn start_hour_inside_dst_gap() {
        // Day starts at 02:00, which does not exist on 2026-03-08 in New York.
        let bd = b("America/New_York", 2);
        let tz = "America/New_York";
        let before = day_for_timestamp(&bd, ms(tz, 2026, 3, 8, 1, 59)).unwrap();
        let after = day_for_timestamp(&bd, ms(tz, 2026, 3, 8, 3, 0)).unwrap();
        assert_eq!(after, before + 1);
        // The start resolves to 03:00 local, which is 07:00 UTC.
        assert_eq!(
            day_start_ms(&bd, after).unwrap(),
            ms("UTC", 2026, 3, 8, 7, 0)
        );
    }

    #[test]
    fn same_instant_different_zones() {
        let t = ms("UTC", 2026, 6, 1, 23, 0);
        let utc = day_for_timestamp(&b("UTC", 0), t).unwrap();
        let tokyo = day_for_timestamp(&b("Asia/Tokyo", 0), t).unwrap();
        assert_eq!(tokyo, utc + 1);
    }

    #[test]
    fn invalid_settings() {
        assert!(matches!(
            day_for_timestamp(&b("Mars/Olympus", 4), 0),
            Err(SchedError::InvalidTimezone { .. })
        ));
        assert!(matches!(
            day_for_timestamp(&b("UTC", 24), 0),
            Err(SchedError::InvalidDayStartHour { hour: 24 })
        ));
    }
}
