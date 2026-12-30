//! Reset times built into the client (`GentleTime`): every day at 01:00 UTC, every week on Thursday and every month
//! on the first day, at the same hour. Its countdowns show exactly these times.

use serde::Deserialize;

pub const DAY_MS: i64 = 86_400_000;
const RESET_HOUR_MS: i64 = 3_600_000;

/// How often a purchase limit starts over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reset {
    Never,
    Daily,
    Weekly,
    Monthly,
}

impl Reset {
    /// 0 means never.
    pub fn next_ms(self, now_ms: i64) -> i64 {
        match self {
            Self::Never => 0,
            Self::Daily => next_daily_reset_ms(now_ms),
            Self::Weekly => next_weekly_reset_ms(now_ms),
            Self::Monthly => next_monthly_reset_ms(now_ms),
        }
    }
}

/// Number of the current day of the game. It changes at the daily reset, not at midnight.
pub fn day_number(now_ms: i64) -> i64 {
    (now_ms - RESET_HOUR_MS).div_euclid(DAY_MS)
}

pub fn day_start_ms(day: i64) -> i64 {
    day * DAY_MS + RESET_HOUR_MS
}

/// Always in the future and at most 24 hours away.
pub fn next_daily_reset_ms(now_ms: i64) -> i64 {
    day_start_ms(day_number(now_ms) + 1)
}

pub fn next_weekly_reset_ms(now_ms: i64) -> i64 {
    day_start_ms((week_number(now_ms) + 1) * 7)
}

/// The first day of the next month.
pub fn next_monthly_reset_ms(now_ms: i64) -> i64 {
    let today = day_number(now_ms);
    let mut next = today + 1;
    while day_of_month(next) != 1 {
        next += 1;
    }
    day_start_ms(next)
}

/// Number of the current week. Day 0 (1970-01-01) was a Thursday, the first day of a week.
pub fn week_number(now_ms: i64) -> i64 {
    day_number(now_ms).div_euclid(7)
}

/// Week of the year, 1 to 53. A week belongs to the year of the Thursday on which it starts.
pub fn week_of_year(now_ms: i64) -> usize {
    let thursday = week_number(now_ms) * 7;
    let new_year = (0..366).map(|back| thursday - back).find(|day| month_and_day(*day) == (JANUARY, 1));
    new_year.map_or(1, |day| (thursday - day) as usize / 7 + 1)
}

fn day_of_month(day: i64) -> i64 {
    month_and_day(day).1
}

/// Date and time in Korea, written like the dates in the tables of the client.
pub fn korean_time(now_ms: i64) -> String {
    let seconds = now_ms.div_euclid(1000) + 9 * 3600;
    let (day, time) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    let (year, month, day) = march_date(day);
    let (year, month) = if month >= JANUARY { (year + 1, month - 9) } else { (year, month + 3) };
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}", time / 3600, time / 60 % 60, time % 60)
}

/// Months count from March.
const JANUARY: i64 = 10;

fn month_and_day(day: i64) -> (i64, i64) {
    let (_, month, day) = march_date(day);
    (month, day)
}

/// Gregorian year, month and day of the month, counted in 400 year cycles of years that start in March.
fn march_date(day: i64) -> (i64, i64, i64) {
    let era = (day + 719_468).div_euclid(146_097);
    let day_of_era = (day + 719_468).rem_euclid(146_097);
    let year = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year + year / 4 - year / 100);
    let month = (5 * day_of_year + 2) / 153;
    (era * 400 + year, month, day_of_year - (153 * month + 2) / 5 + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR_MS: i64 = 3_600_000;
    const THURSDAY: i64 = 1_798_074_000_000; // 2026-12-24 01:00 UTC

    #[test]
    fn resets_are_strictly_ahead_and_aligned() {
        for (now, day, week) in [
            (THURSDAY - 1, THURSDAY, THURSDAY),
            (THURSDAY, THURSDAY + DAY_MS, THURSDAY + 7 * DAY_MS),
            (THURSDAY + 10 * HOUR_MS, THURSDAY + DAY_MS, THURSDAY + 7 * DAY_MS),
            (THURSDAY + 7 * DAY_MS - 1, THURSDAY + 7 * DAY_MS, THURSDAY + 7 * DAY_MS),
        ] {
            assert_eq!((next_daily_reset_ms(now), next_weekly_reset_ms(now)), (day, week));
        }
        assert_eq!(day_start_ms(day_number(THURSDAY)), THURSDAY);
        assert_eq!(day_number(THURSDAY - 1), day_number(THURSDAY) - 1);
    }

    #[test]
    fn dates_are_written_like_in_the_tables() {
        for (ms, text) in [
            (THURSDAY, "2026-12-24 10:00:00"),
            (THURSDAY + 7 * DAY_MS + 14 * HOUR_MS, "2027-01-01 00:00:00"),
            (951_793_199_000, "2000-02-29 11:59:59"),
            (-1, "1970-01-01 08:59:59"),
        ] {
            assert_eq!(korean_time(ms), text);
        }
    }

    #[test]
    fn weeks_start_on_thursday_and_belong_to_its_year() {
        let day = |n: i64| THURSDAY + n * DAY_MS;
        let weeks = [-1, 0, 6, 7, 13, 14].map(|n| week_of_year(day(n)));
        assert_eq!(weeks, [51, 52, 52, 53, 53, 1]); // 2026-12-31 is a Thursday, 2027-01-07 the next one
        assert_eq!(week_number(day(6)), week_number(day(0)));
        assert_eq!(week_number(day(7)), week_number(day(0)) + 1);
    }

    #[test]
    fn months_have_their_real_length() {
        let new_year = 1_798_765_200_000; // 2027-01-01 01:00 UTC
        assert_eq!(next_monthly_reset_ms(1_798_076_574_000), new_year);
        assert_eq!(next_monthly_reset_ms(new_year), new_year + 31 * DAY_MS);
        let feb_2028 = 1_832_979_600_000; // 2028-02-01 01:00 UTC, a leap year
        assert_eq!(next_monthly_reset_ms(feb_2028), feb_2028 + 29 * DAY_MS);
    }
}
