//! Exact US-dollar amounts.
//!
//! AWS returns costs as decimal strings such as `"12.3456789012"` or `"1.2E-7"`.
//! [`Usd`] parses them without floats and stores whole micro-dollars.

use std::fmt;

use thiserror::Error;

/// Micro-dollars per dollar.
const MICROS_PER_DOLLAR: i64 = 1_000_000;
/// Micro-dollars per cent.
const MICROS_PER_CENT: i64 = 10_000;

/// A US-dollar amount, stored as whole micro-dollars (one millionth of a dollar).
///
/// Values finer than one micro-dollar are truncated toward zero when parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Usd(i64);

/// Why a decimal string could not become a [`Usd`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum MoneyError {
    /// The text is not a decimal number.
    #[error("not a decimal amount: {0:?}")]
    NotDecimal(String),
    /// The number is too large to store.
    #[error("amount out of range: {0:?}")]
    OutOfRange(String),
    /// Adding amounts overflowed.
    #[error("sum of amounts overflowed")]
    Overflow,
}

impl Usd {
    /// Zero dollars.
    pub const ZERO: Self = Self(0);

    /// Builds an amount from whole micro-dollars.
    #[must_use]
    pub const fn from_micros(micros: i64) -> Self {
        Self(micros)
    }

    /// Builds an amount from whole cents.
    ///
    /// # Errors
    ///
    /// Returns [`MoneyError::Overflow`] if the value does not fit.
    pub fn from_cents(cents: i64) -> Result<Self, MoneyError> {
        cents
            .checked_mul(MICROS_PER_CENT)
            .map(Self)
            .ok_or(MoneyError::Overflow)
    }

    /// The amount in whole micro-dollars.
    #[must_use]
    pub const fn micros(self) -> i64 {
        self.0
    }

    /// True if the amount is below zero (credits, refunds).
    #[must_use]
    pub const fn is_negative(self) -> bool {
        self.0 < 0
    }

    /// Parses a decimal string as returned by AWS Cost Explorer or Budgets.
    ///
    /// Accepts an optional sign, digits with an optional `.`, and an optional `e`/`E` exponent.
    ///
    /// # Errors
    ///
    /// Returns [`MoneyError::NotDecimal`] for malformed text and
    /// [`MoneyError::OutOfRange`] if the value does not fit.
    pub fn parse(text: &str) -> Result<Self, MoneyError> {
        let not_decimal = || MoneyError::NotDecimal(text.to_owned());
        let out_of_range = || MoneyError::OutOfRange(text.to_owned());

        let trimmed = text.trim();
        let (negative, body) = match trimmed.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
        };
        let (mantissa, exponent) = match body.split_once(['e', 'E']) {
            Some((m, e)) => (m, e.parse::<i32>().map_err(|_| not_decimal())?),
            None => (body, 0),
        };
        let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let all_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
        if (int_part.is_empty() && frac_part.is_empty())
            || !all_digits(int_part)
            || !all_digits(frac_part)
        {
            return Err(not_decimal());
        }

        // value = digits * 10^(exponent - frac_len); micros = digits * 10^(shift).
        let frac_len = i32::try_from(frac_part.len()).map_err(|_| out_of_range())?;
        let shift = exponent
            .checked_sub(frac_len)
            .and_then(|v| v.checked_add(6))
            .ok_or_else(out_of_range)?;

        let digits = int_part.bytes().chain(frac_part.bytes());
        let digit_count = i32::try_from(int_part.len() + frac_part.len()).map_err(|_| out_of_range())?;
        // Digits past the micro-dollar place are dropped (truncate toward zero).
        let keep = if shift < 0 {
            digit_count.saturating_add(shift).max(0)
        } else {
            digit_count
        };
        let keep = usize::try_from(keep).map_err(|_| out_of_range())?;

        let mut value: i128 = 0;
        for byte in digits.take(keep) {
            value = value
                .checked_mul(10)
                .and_then(|v| v.checked_add(i128::from(byte - b'0')))
                .ok_or_else(out_of_range)?;
        }
        // Zero stays zero even with a huge exponent.
        if shift > 0 && value != 0 {
            let scale = 10_i128
                .checked_pow(u32::try_from(shift).map_err(|_| out_of_range())?)
                .ok_or_else(out_of_range)?;
            value = value.checked_mul(scale).ok_or_else(out_of_range)?;
        }
        if negative {
            value = -value;
        }
        i64::try_from(value).map(Self).map_err(|_| out_of_range())
    }

    /// Adds two amounts.
    ///
    /// # Errors
    ///
    /// Returns [`MoneyError::Overflow`] if the sum does not fit.
    pub fn checked_add(self, other: Self) -> Result<Self, MoneyError> {
        self.0.checked_add(other.0).map(Self).ok_or(MoneyError::Overflow)
    }

    /// Sums amounts.
    ///
    /// # Errors
    ///
    /// Returns [`MoneyError::Overflow`] if the sum does not fit.
    pub fn sum<I: IntoIterator<Item = Self>>(items: I) -> Result<Self, MoneyError> {
        items.into_iter().try_fold(Self::ZERO, Self::checked_add)
    }

    /// Change from `from` to `to`, in tenths of a percent (`123` means `+12.3%`).
    ///
    /// Returns `None` when `from` is zero (the change has no percent value).
    #[must_use]
    pub fn change_permille(from: Self, to: Self) -> Option<i64> {
        if from.0 == 0 {
            return None;
        }
        let delta = i128::from(to.0) - i128::from(from.0);
        let scaled = delta.checked_mul(1000)?.checked_div(i128::from(from.0).abs())?;
        i64::try_from(scaled).ok()
    }

    /// Share of `part` in `whole`, in tenths of a percent. `None` when `whole` is zero.
    #[must_use]
    pub fn share_permille(part: Self, whole: Self) -> Option<i64> {
        if whole.0 == 0 {
            return None;
        }
        let scaled = i128::from(part.0).checked_mul(1000)?.checked_div(i128::from(whole.0))?;
        i64::try_from(scaled).ok()
    }

    /// Rounds to whole cents, half away from zero.
    #[must_use]
    pub fn rounded_cents(self) -> i64 {
        let half = MICROS_PER_CENT / 2;
        let magnitude = (i128::from(self.0).abs() + i128::from(half)) / i128::from(MICROS_PER_CENT);
        let magnitude = i64::try_from(magnitude).unwrap_or(i64::MAX);
        if self.0 < 0 { -magnitude } else { magnitude }
    }
}

impl Usd {
    /// Formats as plain dollars with two decimals and no symbol or commas, such as `1234.56`
    /// or `-0.05`. Meant for CSV and other machine-read output.
    #[must_use]
    pub fn to_plain_string(self) -> String {
        let cents = self.rounded_cents();
        let sign = if cents < 0 { "-" } else { "" };
        let abs = cents.unsigned_abs();
        format!("{sign}{}.{:02}", abs / 100, abs % 100)
    }
}

impl fmt::Display for Usd {
    /// Formats as `$1,234.56` or `-$1,234.56`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let cents = self.rounded_cents();
        let sign = if cents < 0 { "-" } else { "" };
        let abs = cents.unsigned_abs();
        let cents_per_dollar = u64::try_from(MICROS_PER_DOLLAR / MICROS_PER_CENT).unwrap_or(100);
        let dollars = abs / cents_per_dollar;
        let rest = abs % cents_per_dollar;
        write!(f, "{sign}$")?;
        write_grouped(f, dollars)?;
        write!(f, ".{rest:02}")
    }
}

/// Writes `n` with comma thousands separators.
fn write_grouped(f: &mut fmt::Formatter<'_>, n: u64) -> fmt::Result {
    if n < 1000 {
        return write!(f, "{n}");
    }
    write_grouped(f, n / 1000)?;
    write!(f, ",{:03}", n % 1000)
}

/// Formats tenths of a percent as `+12.3%`.
#[must_use]
pub fn format_permille(permille: i64) -> String {
    let sign = if permille < 0 { "-" } else { "+" };
    let abs = permille.unsigned_abs();
    format!("{sign}{}.{}%", abs / 10, abs % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_string_has_no_symbol_or_commas() {
        assert_eq!(Usd::from_micros(1_234_567_890).to_plain_string(), "1234.57");
        assert_eq!(Usd::from_micros(-50_000).to_plain_string(), "-0.05");
        assert_eq!(Usd::ZERO.to_plain_string(), "0.00");
    }

    #[test]
    fn parse_plain_decimal() {
        assert_eq!(Usd::parse("12.3456789"), Ok(Usd::from_micros(12_345_678)));
    }

    #[test]
    fn parse_integer_and_leading_dot() {
        assert_eq!(Usd::parse("7"), Ok(Usd::from_micros(7_000_000)));
        assert_eq!(Usd::parse(".5"), Ok(Usd::from_micros(500_000)));
        assert_eq!(Usd::parse("5."), Ok(Usd::from_micros(5_000_000)));
    }

    #[test]
    fn parse_negative_credit() {
        assert_eq!(Usd::parse("-0.01"), Ok(Usd::from_micros(-10_000)));
    }

    #[test]
    fn parse_exponent_forms() {
        assert_eq!(Usd::parse("1.2E-7"), Ok(Usd::ZERO));
        assert_eq!(Usd::parse("1.5e-6"), Ok(Usd::from_micros(1)));
        assert_eq!(Usd::parse("2.5E3"), Ok(Usd::from_micros(2_500_000_000)));
        assert_eq!(Usd::parse("0E400"), Ok(Usd::ZERO));
    }

    #[test]
    fn parse_long_fraction_truncates() {
        assert_eq!(
            Usd::parse("0.000000999999999999999999999999999999999999999999"),
            Ok(Usd::ZERO)
        );
    }

    #[test]
    fn parse_rejects_garbage() {
        for bad in ["", ".", "-", "abc", "1.2.3", "1e", "1,000", "--1", "e5"] {
            assert!(Usd::parse(bad).is_err(), "{bad:?} should fail");
        }
    }

    #[test]
    fn parse_rejects_huge() {
        assert!(matches!(Usd::parse("1e30"), Err(MoneyError::OutOfRange(_))));
    }

    #[test]
    fn display_groups_and_rounds() {
        assert_eq!(Usd::from_micros(1_234_567_890).to_string(), "$1,234.57");
        assert_eq!(Usd::from_micros(-5_000).to_string(), "-$0.01");
        assert_eq!(Usd::ZERO.to_string(), "$0.00");
        assert_eq!(Usd::from_micros(1_000_000_000_000).to_string(), "$1,000,000.00");
    }

    #[test]
    fn change_permille_handles_zero_base() {
        let a = Usd::from_micros(100);
        let b = Usd::from_micros(150);
        assert_eq!(Usd::change_permille(a, b), Some(500));
        assert_eq!(Usd::change_permille(b, a), Some(-333));
        assert_eq!(Usd::change_permille(Usd::ZERO, a), None);
        assert_eq!(format_permille(-333), "-33.3%");
    }

    #[test]
    fn sum_detects_overflow() {
        let big = Usd::from_micros(i64::MAX);
        assert_eq!(Usd::sum([big, Usd::from_micros(1)]), Err(MoneyError::Overflow));
    }
}
