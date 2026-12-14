//! UTC calendar dates and months.
//!
//! Cost Explorer works in UTC dates (`YYYY-MM-DD`, end date exclusive).
//! These types cover years 1970 to 9999, which is all Hawkins needs.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use thiserror::Error;

const MIN_YEAR: i32 = 1970;
const MAX_YEAR: i32 = 9999;
const SECONDS_PER_DAY: u64 = 86_400;

/// Why a date or month could not be built.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum CalendarError {
    /// The year, month, or day is outside its range.
    #[error("date out of range: {year:04}-{month:02}-{day:02}")]
    OutOfRange {
        /// Year given.
        year: i32,
        /// Month given.
        month: u8,
        /// Day given.
        day: u8,
    },
    /// The text is not `YYYY-MM-DD`.
    #[error("not an ISO date: {0:?}")]
    NotIso(String),
    /// The system clock is before 1970.
    #[error("system clock is before 1970")]
    ClockBeforeEpoch,
}

/// A valid UTC calendar date between 1970-01-01 and 9999-12-31.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    year: i32,
    month: u8,
    day: u8,
}

/// A valid calendar month between 1970-01 and 9999-12.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Month {
    year: i32,
    month: u8,
}

const fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

const fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl Date {
    /// Builds a date.
    ///
    /// # Errors
    ///
    /// Returns [`CalendarError::OutOfRange`] if the date does not exist or is outside 1970..=9999.
    pub fn new(year: i32, month: u8, day: u8) -> Result<Self, CalendarError> {
        let valid = (MIN_YEAR..=MAX_YEAR).contains(&year)
            && (1..=12).contains(&month)
            && day >= 1
            && day <= days_in_month(year, month);
        if valid {
            Ok(Self { year, month, day })
        } else {
            Err(CalendarError::OutOfRange { year, month, day })
        }
    }

    /// Today's date in UTC, from the system clock.
    ///
    /// # Errors
    ///
    /// Returns [`CalendarError::ClockBeforeEpoch`] if the clock reads before 1970.
    pub fn today_utc() -> Result<Self, CalendarError> {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| CalendarError::ClockBeforeEpoch)?
            .as_secs();
        Self::from_unix_days(secs / SECONDS_PER_DAY)
    }

    /// Builds a date from days since 1970-01-01.
    ///
    /// # Errors
    ///
    /// Returns [`CalendarError::OutOfRange`] past year 9999.
    pub fn from_unix_days(days: u64) -> Result<Self, CalendarError> {
        // Howard Hinnant's civil_from_days, restricted to non-negative days.
        let out = || CalendarError::OutOfRange { year: MAX_YEAR + 1, month: 1, day: 1 };
        let z = days.checked_add(719_468).ok_or_else(out)?;
        let era = z / 146_097;
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + u64::from(month <= 2);
        let year = i32::try_from(year).map_err(|_| out())?;
        let month = u8::try_from(month).map_err(|_| out())?;
        let day = u8::try_from(day).map_err(|_| out())?;
        Self::new(year, month, day)
    }

    /// Days since 1970-01-01.
    #[must_use]
    pub fn unix_days(self) -> u64 {
        // Howard Hinnant's days_from_civil. Year >= 1970 keeps every term non-negative.
        let month = u64::from(self.month);
        let year = u64::try_from(self.year).unwrap_or(0) - u64::from(self.month <= 2);
        let era = year / 400;
        let yoe = year - era * 400;
        let mp = (month + 9) % 12;
        let doy = (153 * mp + 2) / 5 + u64::from(self.day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    /// The next calendar day.
    ///
    /// # Errors
    ///
    /// Returns [`CalendarError::OutOfRange`] after 9999-12-31.
    pub fn next_day(self) -> Result<Self, CalendarError> {
        Self::from_unix_days(self.unix_days() + 1)
    }

    /// The date `days` days later.
    ///
    /// # Errors
    ///
    /// Returns [`CalendarError::OutOfRange`] after 9999-12-31.
    pub fn plus_days(self, days: u64) -> Result<Self, CalendarError> {
        let out = || CalendarError::OutOfRange { year: MAX_YEAR + 1, month: 1, day: 1 };
        Self::from_unix_days(self.unix_days().checked_add(days).ok_or_else(out)?)
    }

    /// The date `days` days earlier.
    ///
    /// # Errors
    ///
    /// Returns [`CalendarError::OutOfRange`] before 1970-01-01.
    pub fn minus_days(self, days: u64) -> Result<Self, CalendarError> {
        let out = || CalendarError::OutOfRange { year: MIN_YEAR - 1, month: 12, day: 31 };
        Self::from_unix_days(self.unix_days().checked_sub(days).ok_or_else(out)?)
    }

    /// Whole days from `earlier` to `self`, or `None` if `earlier` is later.
    #[must_use]
    pub fn days_since(self, earlier: Self) -> Option<u64> {
        self.unix_days().checked_sub(earlier.unix_days())
    }

    /// Parses `YYYY-MM-DD`.
    ///
    /// # Errors
    ///
    /// Returns [`CalendarError::NotIso`] for malformed text or
    /// [`CalendarError::OutOfRange`] for a date that does not exist.
    pub fn parse_iso(text: &str) -> Result<Self, CalendarError> {
        let bad = || CalendarError::NotIso(text.to_owned());
        let mut parts = text.split('-');
        let (Some(y), Some(m), Some(d), None) = (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(bad());
        };
        let digits = |s: &str, len: usize| s.len() == len && s.bytes().all(|b| b.is_ascii_digit());
        if !(digits(y, 4) && digits(m, 2) && digits(d, 2)) {
            return Err(bad());
        }
        let year = y.parse().map_err(|_| bad())?;
        let month = m.parse().map_err(|_| bad())?;
        let day = d.parse().map_err(|_| bad())?;
        Self::new(year, month, day)
    }

    /// The year.
    #[must_use]
    pub const fn year(self) -> i32 {
        self.year
    }

    /// The month, 1 to 12.
    #[must_use]
    pub const fn month(self) -> u8 {
        self.month
    }

    /// The day of the month, 1 to 31.
    #[must_use]
    pub const fn day(self) -> u8 {
        self.day
    }
}

impl fmt::Display for Date {
    /// Formats as `YYYY-MM-DD`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

const MONTH_NAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

impl Month {
    /// Builds a month.
    ///
    /// # Errors
    ///
    /// Returns [`CalendarError::OutOfRange`] outside 1970-01..=9999-12.
    pub fn new(year: i32, month: u8) -> Result<Self, CalendarError> {
        Date::new(year, month, 1).map(Self::of)
    }

    /// The month that contains `date`.
    #[must_use]
    pub const fn of(date: Date) -> Self {
        Self { year: date.year, month: date.month }
    }

    /// The first day of the month.
    #[must_use]
    pub const fn first_day(self) -> Date {
        Date { year: self.year, month: self.month, day: 1 }
    }

    /// The month before.
    ///
    /// # Errors
    ///
    /// Returns [`CalendarError::OutOfRange`] before 1970-01.
    pub fn prev(self) -> Result<Self, CalendarError> {
        if self.month == 1 {
            Self::new(self.year - 1, 12)
        } else {
            Self::new(self.year, self.month - 1)
        }
    }

    /// The month after.
    ///
    /// # Errors
    ///
    /// Returns [`CalendarError::OutOfRange`] after 9999-12.
    pub fn next(self) -> Result<Self, CalendarError> {
        if self.month == 12 {
            Self::new(self.year + 1, 1)
        } else {
            Self::new(self.year, self.month + 1)
        }
    }

    /// Steps back `count` months.
    ///
    /// # Errors
    ///
    /// Returns [`CalendarError::OutOfRange`] before 1970-01.
    pub fn back(self, count: u32) -> Result<Self, CalendarError> {
        (0..count).try_fold(self, |m, _| m.prev())
    }

    /// Number of days in the month.
    #[must_use]
    pub const fn days(self) -> u8 {
        days_in_month(self.year, self.month)
    }

    /// Short label such as `Dec 2026`.
    #[must_use]
    pub fn label(self) -> String {
        let name = MONTH_NAMES
            .get(usize::from(self.month).saturating_sub(1))
            .copied()
            .unwrap_or("???");
        format!("{name} {}", self.year)
    }
}

impl fmt::Display for Month {
    /// Formats as `YYYY-MM`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}", self.year, self.month)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_days_round_trip() {
        for days in [0_u64, 59, 60, 365, 10_957, 11_016, 20_000, 20_801, 2_932_000] {
            let date = Date::from_unix_days(days);
            assert!(date.is_ok(), "{days}");
            if let Ok(date) = date {
                assert_eq!(date.unix_days(), days, "{date}");
            }
        }
    }

    #[test]
    fn known_dates() {
        assert_eq!(Date::from_unix_days(0).map(|d| d.to_string()), Ok("1970-01-01".to_owned()));
        assert_eq!(Date::from_unix_days(11_016).map(|d| d.to_string()), Ok("2000-02-29".to_owned()));
        assert_eq!(Date::from_unix_days(20_801).map(|d| d.to_string()), Ok("2026-12-14".to_owned()));
    }

    #[test]
    fn rejects_invalid_dates() {
        assert!(Date::new(2026, 2, 29).is_err());
        assert!(Date::new(2024, 2, 29).is_ok());
        assert!(Date::new(1900, 2, 28).is_err());
        assert!(Date::new(2026, 13, 1).is_err());
        assert!(Date::new(2026, 4, 31).is_err());
    }

    #[test]
    fn parse_iso_strict() {
        assert_eq!(Date::parse_iso("2026-12-01"), Date::new(2026, 12, 1));
        for bad in ["2026-12-1", "2026/12/01", "2026-12-01-01", "", "abcd-ef-gh"] {
            assert!(Date::parse_iso(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn month_steps_cross_years() {
        let jan = Month::new(2026, 1);
        assert_eq!(jan.clone().and_then(Month::prev), Month::new(2025, 12));
        assert_eq!(Month::new(2025, 12).and_then(Month::next), jan);
        assert_eq!(Month::new(2026, 3).and_then(|m| m.back(5)), Month::new(2025, 10));
        assert_eq!(jan.map(Month::label), Ok("Jan 2026".to_owned()));
    }

    #[test]
    fn next_day_rolls_month() {
        assert_eq!(Date::new(2026, 2, 28).and_then(Date::next_day), Date::new(2026, 3, 1));
        assert_eq!(Date::new(2026, 12, 31).and_then(Date::next_day), Date::new(2027, 1, 1));
    }
}
