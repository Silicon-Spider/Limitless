//! Calendar time without a date library.

use std::time::{SystemTime, UNIX_EPOCH};

/// UTC as (year, month, day, hour, minute, second).
pub fn utc(seconds: u64) -> (i64, u32, u32, u32, u32, u32) {
    let (days, rest) = ((seconds / 86_400) as i64, (seconds % 86_400) as u32);
    // Days since 0000-03-01, in eras of 400 years. Starting the year in March
    // puts the leap day at the end.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * shifted_month + 2) / 5 + 1) as u32;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    } as u32;
    let year = year_of_era + era * 400 + (month <= 2) as i64;
    (year, month, day, rest / 3600, rest / 60 % 60, rest % 60)
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `2026-12-31T23:59:59Z`
pub fn iso(seconds: u64) -> String {
    let (y, mo, d, h, mi, s) = utc(seconds);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// `20261231-235959`, for directory names.
pub fn stamp(seconds: u64) -> String {
    let (y, mo, d, h, mi, s) = utc(seconds);
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_dates() {
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso(951_827_696), "2000-02-29T12:34:56Z");
        assert_eq!(iso(1_798_761_599), "2026-12-31T23:59:59Z");
        assert_eq!(stamp(4_107_542_400), "21000301-000000");
    }
}
