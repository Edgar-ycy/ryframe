//! 本地日历门禁共用的日期来源与旧配置词法。

use std::fmt;

use time::{Date, Month, OffsetDateTime};

const YEARS_PER_CYCLE: i32 = 400;
const DAYS_PER_CYCLE: i32 = 146_097;
const LEGACY_YEARS: std::ops::RangeInclusive<i32> = -262_143..=262_142;

pub(super) fn today_julian_day() -> Result<i32, &'static str> {
    OffsetDateTime::now_local()
        .map(|local| local.date().to_julian_day())
        .map_err(|_| "无法确定主机本地日期")
}

pub(super) struct CalendarDate {
    year: i32,
    cycle_date: Date,
}

impl CalendarDate {
    fn new(year: i32, month: u8, day: u8) -> Option<Self> {
        if !LEGACY_YEARS.contains(&year) {
            return None;
        }
        let cycle_year = year.rem_euclid(YEARS_PER_CYCLE);
        let month = Month::try_from(month).ok()?;
        let cycle_date = Date::from_calendar_date(cycle_year, month, day).ok()?;
        Some(Self { year, cycle_date })
    }

    pub(super) fn to_julian_day(&self) -> i32 {
        self.cycle_date.to_julian_day() + self.year.div_euclid(YEARS_PER_CYCLE) * DAYS_PER_CYCLE
    }
}

impl fmt::Display for CalendarDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let month = self.cycle_date.month() as u8;
        let day = self.cycle_date.day();
        if (0..=9999).contains(&self.year) {
            write!(f, "{:04}-{month:02}-{day:02}", self.year)
        } else {
            write!(f, "{:+05}-{month:02}-{day:02}", self.year)
        }
    }
}

pub(super) fn parse_config_date(mut input: &str) -> Option<CalendarDate> {
    let year = parse_year(&mut input)?;
    input = input.strip_prefix('-')?;
    let month = date_number(&mut input, 2)?;
    input = input.strip_prefix('-')?;
    let day = date_number(&mut input, 2)?;
    if !input.is_empty() {
        return None;
    }
    CalendarDate::new(year, month, day)
}

pub(super) fn toml_calendar_date(value: &toml::Value) -> Option<CalendarDate> {
    let datetime = value.as_datetime()?;
    if datetime.time.is_some() || datetime.offset.is_some() {
        return None;
    }
    let date = datetime.date?;
    CalendarDate::new(date.year.into(), date.month, date.day)
}

pub(super) fn parse_year(input: &mut &str) -> Option<i32> {
    *input = (*input).trim_start();
    let value = *input;
    let sign = match value.as_bytes().first() {
        Some(b'+') => 1,
        Some(b'-') => -1,
        _ => return digits(input, 4)?.parse().ok(),
    };
    *input = &value[1..];
    // 年份的符号之后不再跳过空白，显式符号也解除原四位读取宽度。
    let year: i32 = digits(input, usize::MAX)?.parse().ok()?;
    year.checked_mul(sign)
}

pub(super) fn date_number(input: &mut &str, width: usize) -> Option<u8> {
    *input = (*input).trim_start();
    digits(input, width)?.parse().ok()
}

fn digits<'a>(input: &mut &'a str, width: usize) -> Option<&'a str> {
    let value = *input;
    let count = value
        .bytes()
        .take(width)
        .take_while(u8::is_ascii_digit)
        .count();
    let (number, remaining) = value.split_at(count);
    *input = remaining;
    (!number.is_empty()).then_some(number)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_calendar_dates_keep_the_original_chrono_examples() {
        for (input, display, day) in [
            ("2026-\u{2003}1-\u{00a0}2", "2026-01-02", 2_461_043),
            ("+000000001-01-01", "0001-01-01", 1_721_426),
            ("-0000-02-29", "0000-02-29", 1_721_119),
            ("-001-01-01", "-0001-01-01", 1_720_695),
            ("+10000-01-01", "+10000-01-01", 5_373_485),
            ("-10000-02-29", "-10000-02-29", -1_931_306),
            ("-262143-01-01", "-262143-01-01", -94_024_704),
            ("+262142-12-31", "+262142-12-31", 97_466_824),
        ] {
            let date = parse_config_date(input).unwrap();
            assert_eq!(date.to_string(), display, "{input:?}");
            assert_eq!(date.to_julian_day(), day, "{input:?}");
        }
        for input in [
            "2026-1\u{00a0}-2",
            "+\u{2003}26-11-28",
            "2026-11-28\u{2003}",
            "2026-001-01",
            "10000-01-01",
            "1900-02-29",
            "-262144-12-31",
            "+262143-01-01",
        ] {
            assert!(parse_config_date(input).is_none(), "{input:?}");
        }
        let values: toml::Table =
            toml::from_str("date = 0001-01-01\nzoned = 2026-11-28T00:00:00Z").unwrap();
        assert_eq!(
            toml_calendar_date(&values["date"]).unwrap().to_julian_day(),
            1_721_426
        );
        assert!(toml_calendar_date(&values["zoned"]).is_none());
    }
}
