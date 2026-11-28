use time::{Date, Duration, Month};

use crate::{
    Result,
    utc_timestamp::{SECONDS_PER_CYCLE, UtcOrderKey, YEARS_PER_CYCLE, rfc3339_from_order_key},
};

const INVALID: &str = "S3 时间响应头无效";
const LAST_YEAR: i32 = 262_142;
const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub(super) fn utc(value: &str) -> Result<String> {
    let key = parse(value).ok_or(INVALID)?;
    rfc3339_from_order_key(key).map_err(|_| INVALID.into())
}

// 原 RFC2822 解析在 HeaderValue::to_str 之后只会收到可打印 ASCII 和 HTAB。
fn parse(value: &str) -> Option<UtcOrderKey> {
    let value = trim_space(value);
    let (weekday, value) = if let Some((weekday, rest)) = short_name(value, &WEEKDAYS) {
        (Some(weekday), trim_space(rest.strip_prefix(',')?))
    } else {
        (None, value)
    };
    let (day, rest) = digits(value, 1, 2)?;
    let (month, rest) = short_name(space(rest)?, &MONTHS)?;
    let (year, rest) = year(space(rest)?)?;
    let (hour, rest) = digits(space(rest)?, 2, 2)?;
    let (minute, rest) = digits(trim_space(trim_space(rest).strip_prefix(':')?), 2, 2)?;
    let (second, rest) = if let Some(rest) = trim_space(rest).strip_prefix(':') {
        digits(rest, 2, 2)?
    } else {
        (0, rest)
    };
    let (offset, rest) = offset(space(rest)?)?;
    comments(rest)?;

    let month = Month::try_from(u8::try_from(month + 1).ok()?).ok()?;
    let date = Date::from_calendar_date(year.rem_euclid(YEARS_PER_CYCLE), month, day).ok()?;
    if weekday
        .is_some_and(|weekday| weekday != usize::from(date.weekday().number_days_from_monday()))
    {
        return None;
    }
    let leap = second == 60;
    let local = date
        .with_hms(hour, minute, if leap { 59 } else { second })
        .ok()?;
    let utc = local
        .assume_utc()
        .checked_sub(Duration::seconds(i64::from(offset)))?;
    let cycles = year.div_euclid(YEARS_PER_CYCLE);
    if utc.year() + cycles * YEARS_PER_CYCLE > LAST_YEAR {
        return None;
    }
    let seconds = utc.unix_timestamp() + i64::from(cycles) * SECONDS_PER_CYCLE;
    Some((seconds, u32::from(leap) * 1_000_000_000))
}

fn trim_space(value: &str) -> &str {
    value.trim_start_matches([' ', '\t'])
}

fn space(value: &str) -> Option<&str> {
    let rest = trim_space(value);
    (rest.len() < value.len()).then_some(rest)
}

fn short_name<'a>(value: &'a str, names: &[&str]) -> Option<(usize, &'a str)> {
    let (name, rest) = value.split_at_checked(3)?;
    let position = names
        .iter()
        .position(|value| value.eq_ignore_ascii_case(name))?;
    Some((position, rest))
}

fn digits(value: &str, minimum: usize, maximum: usize) -> Option<(u8, &str)> {
    let width = value
        .bytes()
        .take(maximum)
        .take_while(u8::is_ascii_digit)
        .count();
    if width < minimum {
        return None;
    }
    let (number, rest) = value.split_at(width);
    Some((number.parse().ok()?, rest))
}

fn year(value: &str) -> Option<(i32, &str)> {
    let width = value.bytes().take_while(u8::is_ascii_digit).count();
    let (number, rest) = value.split_at(width);
    let year = number.parse::<i32>().ok()?;
    let year = match (width, year) {
        (0..=1, _) => return None,
        (2, 0..=49) => 2000 + year,
        (2..=3, _) => 1900 + year,
        _ => year,
    };
    (year <= LAST_YEAR).then_some((year, rest))
}

fn offset(value: &str) -> Option<(i32, &str)> {
    let letters = value.bytes().take_while(u8::is_ascii_alphabetic).count();
    if letters != 0 {
        let (name, rest) = value.split_at(letters);
        let hours = match letters {
            1 if !name.eq_ignore_ascii_case("J") => 0,
            2..=3 => [
                ("UT", 0),
                ("GMT", 0),
                ("EDT", -4),
                ("EST", -5),
                ("CDT", -5),
                ("CST", -6),
                ("MDT", -6),
                ("MST", -7),
                ("PDT", -7),
                ("PST", -8),
            ]
            .into_iter()
            .find_map(|(known, hours)| name.eq_ignore_ascii_case(known).then_some(hours))?,
            _ => return None,
        };
        return Some((hours * 3600, rest));
    }
    let (sign, rest) = if let Some(rest) = value.strip_prefix('+') {
        (1, rest)
    } else {
        (-1, value.strip_prefix('-')?)
    };
    let (hour, rest) = digits(rest, 2, 2)?;
    let (minute, rest) = digits(rest, 2, 2)?;
    if hour >= 24 || minute >= 60 {
        return None;
    }
    Some((
        sign * (i32::from(hour) * 3600 + i32::from(minute) * 60),
        rest,
    ))
}

fn comments(mut value: &str) -> Option<()> {
    while !value.is_empty() {
        value = comment(trim_space(value))?;
    }
    Some(())
}

fn comment(value: &str) -> Option<&str> {
    let value = value.strip_prefix('(')?;
    let mut depth = 1;
    let mut escaped = false;
    for (index, byte) in value.bytes().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        match byte {
            b'\\' => escaped = true,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&value[index + 1..]);
                }
            }
            _ => {}
        }
    }
    None
}
