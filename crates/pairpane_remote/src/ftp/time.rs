//! Times as an FTP server writes them (UTC, `YYYYMMDDHHMMSS` with an optional fraction), as milliseconds since the Unix
//! epoch. A time that is not a real one is `None`, so that an entry is kept without it and not given a wrong one.

/// The first year taken, and the last (four digits): the epoch, and what four digits hold.
const FIRST_YEAR: i64 = 1970;
const LAST_YEAR: i64 = 9999;

/// The milliseconds of a date and time in UTC; `None` for a year outside 1970 to 9999 or a field out of its range (a leap
/// second, `:60`, is not taken).
pub(super) fn utc_ms(year: i64, month: i64, day: i64, clock: (i64, i64, i64), millis: i64) -> Option<i64> {
    let (hour, minute, second) = clock;

    if !(FIRST_YEAR..=LAST_YEAR).contains(&year)
        || !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || !(0..24).contains(&hour)
        || !(0..60).contains(&minute)
        || !(0..60).contains(&second)
        || !(0..1000).contains(&millis)
    {
        return None;
    }

    let days = days_from_civil(year, month, day);

    Some((((days * 24 + hour) * 60 + minute) * 60 + second) * 1000 + millis)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The days from 1970-01-01 to the date (the proleptic Gregorian calendar).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let shifted = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * shifted + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;

    era * 146_097 + day_of_era - 719_468
}

/// The time of a `modify` fact or an `MDTM` answer: `YYYYMMDDHHMMSS`, then `.` and at least one digit when there is a
/// fraction (milliseconds are kept, finer is cut). `None` for anything else.
pub(super) fn parse_modify(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();

    if bytes.len() < 14 || !bytes[..14].iter().all(u8::is_ascii_digit) {
        return None;
    }

    let millis = match &bytes[14..] {
        [] => 0,
        [b'.', fraction @ ..] if !fraction.is_empty() && fraction.iter().all(u8::is_ascii_digit) => {
            let mut digits = fraction.iter().take(3).map(|digit| i64::from(digit - b'0'));

            [100, 10, 1]
                .iter()
                .map(|weight| weight * digits.next().unwrap_or(0))
                .sum()
        }
        _ => return None,
    };
    let number = |range: std::ops::Range<usize>| {
        bytes[range]
            .iter()
            .fold(0_i64, |value, digit| value * 10 + i64::from(digit - b'0'))
    };

    utc_ms(
        number(0..4),
        number(4..6),
        number(6..8),
        (number(8..10), number(10..12), number(12..14)),
        millis,
    )
}
