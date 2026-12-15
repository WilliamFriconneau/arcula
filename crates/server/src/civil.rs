// SPDX-License-Identifier: AGPL-3.0-only
//! Calendar arithmetic for dashboards: dates as day numbers and the civil date in Paris.

/// Days since 1970-01-01 of a civil date (proleptic Gregorian calendar).
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// The day number of a `YYYY-MM-DD` text, or `None` when it is not a real date.
pub fn parse_date(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let number = |range: std::ops::Range<usize>| {
        let part = text.get(range)?;
        part.bytes().all(|b| b.is_ascii_digit()).then(|| part.parse::<i64>().ok()).flatten()
    };
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let days = days_from_civil(year, month, day);
    (civil_from_days(days) == (year, month, day)).then_some(days)
}

pub fn format_date(days: i64) -> String {
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The last Sunday of a month, as a day number.
fn last_sunday(year: i64, month: i64) -> i64 {
    let last = days_from_civil(year, month, 31);
    // 1970-01-01 was a Thursday: (day + 4) mod 7 counts days from Sunday (0).
    let weekday = (last + 4).rem_euclid(7);
    last - weekday
}

/// The day number of today in Europe/Paris: UTC+1, and UTC+2 from the last Sunday of
/// March to the last Sunday of October (both changes at 01:00 UTC).
pub fn paris_today(now: i64) -> i64 {
    (now + paris_offset(now)).div_euclid(86_400)
}

fn paris_offset(now: i64) -> i64 {
    let (year, _, _) = civil_from_days(now.div_euclid(86_400));
    let summer_start = last_sunday(year, 3) * 86_400 + 3_600;
    let summer_end = last_sunday(year, 10) * 86_400 + 3_600;
    if (summer_start..summer_end).contains(&now) {
        7_200
    } else {
        3_600
    }
}

/// The instant (seconds) a Paris day starts, for a day number. The clock changes at 01:00 UTC,
/// never at midnight Paris, so the offset one hour before midnight UTC is the one of that midnight.
pub fn paris_day_start(days: i64) -> i64 {
    let midnight = days * 86_400;
    midnight - paris_offset(midnight - 3_600)
}

/// The Paris wall-clock time of an instant, as `HH:MM`.
pub fn paris_clock(at: i64) -> String {
    let seconds = (at + paris_offset(at)).rem_euclid(86_400);
    format!("{:02}:{:02}", seconds / 3_600, seconds % 3_600 / 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip_and_invalid_ones_are_refused() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(
            parse_date("2026-12-02").map(format_date).as_deref(),
            Some("2026-12-02")
        );
        assert_eq!(
            parse_date("2028-02-29").map(format_date).as_deref(),
            Some("2028-02-29")
        );
        for bad in [
            "2026-02-30",
            "2026-13-01",
            "26-01-01",
            "2026-1-01",
            "abcd-ef-gh",
            "",
        ] {
            assert_eq!(parse_date(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_paris_date_follows_summer_and_winter_time() {
        // 23:30 UTC on 1 December is 00:30 on 2 December in Paris (winter, UTC+1).
        let winter = days_from_civil(2026, 12, 1) * 86_400 + 23 * 3_600 + 1_800;
        assert_eq!(format_date(paris_today(winter)), "2026-12-02");
        // 22:30 UTC on 1 July is 00:30 on 2 July (summer, UTC+2); 21:30 UTC is still 1 July.
        let summer = days_from_civil(2026, 7, 1) * 86_400 + 22 * 3_600 + 1_800;
        assert_eq!(format_date(paris_today(summer)), "2026-07-02");
        assert_eq!(format_date(paris_today(summer - 3_600)), "2026-07-01");
        // Changes: 29 March 2026 and 25 October 2026, at 01:00 UTC.
        let change = days_from_civil(2026, 3, 29) * 86_400 + 3_600;
        assert_eq!(last_sunday(2026, 3), days_from_civil(2026, 3, 29));
        assert_eq!(last_sunday(2026, 10), days_from_civil(2026, 10, 25));
        assert_eq!(format_date(paris_today(change + 20 * 3_600)), "2026-03-29");
        assert_eq!(
            format_date(paris_today(change + 21 * 3_600 + 1_800)),
            "2026-03-30"
        );
    }

    #[test]
    fn the_paris_clock_follows_summer_and_winter_time() {
        let winter = days_from_civil(2026, 12, 1) * 86_400 + 23 * 3_600 + 1_800;
        assert_eq!(paris_clock(winter), "00:30");
        let summer = days_from_civil(2026, 7, 1) * 86_400 + 8 * 3_600 + 5 * 60;
        assert_eq!(paris_clock(summer), "10:05");
    }
}
