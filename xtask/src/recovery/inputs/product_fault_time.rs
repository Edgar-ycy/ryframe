//! 恢复故障时间的历史 UTC 文本合同。

use time::{Date, Month};

use crate::{
    Result,
    utc_timestamp::{SECONDS_PER_CYCLE, UtcOrderKey, YEARS_PER_CYCLE, rfc3339_from_order_key},
};

pub(super) fn parse(value: &str) -> Result<UtcOrderKey> {
    let body = value
        .strip_suffix('Z')
        .ok_or("恢复故障时间必须使用 UTC Z 格式")?;
    let key = parse_relaxed_utc(body).ok_or("恢复故障时间不是有效 UTC 时间")?;
    if !key.1.is_multiple_of(1_000)
        || !rfc3339_from_order_key(key)
            .is_ok_and(|rendered| rendered.strip_suffix("+00:00") == Some(body))
    {
        return Err("产品恢复故障时间必须使用 Rust 原生 UTC Z 格式及秒、毫秒或微秒精度".into());
    }
    Ok(key)
}

fn parse_relaxed_utc(mut input: &str) -> Option<UtcOrderKey> {
    let year = parse_year(&mut input)?;
    consume_separator(&mut input, '-')?;
    let month = Month::try_from(component(&mut input)?).ok()?;
    consume_separator(&mut input, '-')?;
    let day = component(&mut input)?;

    // 日期后的分隔只消耗一个 T、t 或 ASCII 空格。
    input = match input.as_bytes().first() {
        Some(b'T' | b't' | b' ') => &input[1..],
        _ => return None,
    };
    let hour = component(&mut input)?;
    consume_separator(&mut input, ':')?;
    let minute = component(&mut input)?;
    consume_separator(&mut input, ':')?;
    let second = component(&mut input)?;
    let nanos = if let Some(mut fraction) = input.strip_prefix('.') {
        let digits = take_digits(&mut fraction, usize::MAX)?;
        let significant = &digits[..digits.len().min(9)];
        input = fraction;
        significant.parse::<u32>().ok()? * 10_u32.pow(9 - significant.len() as u32)
    } else {
        0
    };
    if !input.trim_start().is_empty() {
        return None;
    }

    // 公历每四百年重复一次，保留旧合同的扩展年份和日期有效性。
    let cycle = i64::from(year.div_euclid(YEARS_PER_CYCLE));
    let date = Date::from_calendar_date(year.rem_euclid(YEARS_PER_CYCLE), month, day).ok()?;
    let (second, leap_nanos) = if second == 60 {
        (59, 1_000_000_000)
    } else {
        (second, 0)
    };
    let in_cycle = date.with_hms(hour, minute, second).ok()?.assume_utc();
    Some((
        in_cycle.unix_timestamp() + cycle * SECONDS_PER_CYCLE,
        nanos + leap_nanos,
    ))
}

fn parse_year(input: &mut &str) -> Option<i32> {
    *input = input.trim_start();
    let (sign, width) = match input.as_bytes().first() {
        Some(b'+') => (1, usize::MAX),
        Some(b'-') => (-1, usize::MAX),
        _ => (1, 4),
    };
    if width == usize::MAX {
        *input = &input[1..];
    }
    let year = sign * take_digits(input, width)?.parse::<i32>().ok()?;
    (-262_143..=262_142).contains(&year).then_some(year)
}

fn consume_separator(input: &mut &str, separator: char) -> Option<()> {
    *input = input.trim_start().strip_prefix(separator)?;
    Some(())
}

fn component(input: &mut &str) -> Option<u8> {
    *input = input.trim_start();
    take_digits(input, 2)?.parse().ok()
}

fn take_digits<'a>(input: &mut &'a str, width: usize) -> Option<&'a str> {
    let length = input
        .bytes()
        .take(width)
        .take_while(u8::is_ascii_digit)
        .count();
    if length == 0 {
        return None;
    }
    let (digits, rest) = (*input).split_at(length);
    *input = rest;
    Some(digits)
}

#[cfg(test)]
mod tests {
    use super::parse;
    use crate::utc_timestamp::UtcOrderKey;

    const NEEDS_UTC_Z: &str = "恢复故障时间必须使用 UTC Z 格式";
    const INVALID_TIME: &str = "恢复故障时间不是有效 UTC 时间";
    const NON_CANONICAL: &str = "产品恢复故障时间必须使用 Rust 原生 UTC Z 格式及秒、毫秒或微秒精度";

    #[test]
    fn fault_time_matches_the_chrono_oracle() {
        // 来自旧工具对这批输入的实际结果，保留原始字符串和时间键。
        let cases: &[(&str, Result<UtcOrderKey, &str>)] = &[
            ("2026-11-28T10:21:30Z", Ok((1795861290, 0))),
            ("2026-11-28T10:21:30z", Err(NEEDS_UTC_Z)),
            ("2026-11-28T10:21:30+00:00", Err(NEEDS_UTC_Z)),
            ("2026-11-28T10:21:30", Err(NEEDS_UTC_Z)),
            ("2026-11-28t10:21:30Z", Err(NON_CANONICAL)),
            ("2026-11-28 10:21:30Z", Err(NON_CANONICAL)),
            ("2026-11-28T10:21:30Z ", Err(NEEDS_UTC_Z)),
            ("2026-11-28T10:21:61Z", Err(INVALID_TIME)),
            ("2026-11-28T10:21:30.000Z", Err(NON_CANONICAL)),
            ("2026-11-28T10:21:30.1Z", Err(NON_CANONICAL)),
            ("2026-11-28T10:21:30.12Z", Err(NON_CANONICAL)),
            ("2026-11-28T10:21:30.120Z", Ok((1795861290, 120000000))),
            ("2026-11-28T10:21:30.120000Z", Err(NON_CANONICAL)),
            ("2026-11-28T10:21:30.1234Z", Err(NON_CANONICAL)),
            ("2026-11-28T10:21:30.123400Z", Ok((1795861290, 123400000))),
            ("2026-11-28T10:21:30.123456Z", Ok((1795861290, 123456000))),
            ("2026-11-28T10:21:30.123456000Z", Err(NON_CANONICAL)),
            ("2026-11-28T10:21:30.123456001Z", Err(NON_CANONICAL)),
            ("2016-12-31T23:59:60Z", Ok((1483228799, 1000000000))),
            ("2016-12-31T23:59:60.250Z", Ok((1483228799, 1250000000))),
            ("2016-12-31T23:59:60.250000Z", Err(NON_CANONICAL)),
            ("2016-12-31T23:59:60.123456Z", Ok((1483228799, 1123456000))),
            ("2016-12-31T23:59:60.123456001Z", Err(NON_CANONICAL)),
            ("0000-01-01T00:00:00Z", Ok((-62167219200, 0))),
            ("9999-12-31T23:59:59Z", Ok((253402300799, 0))),
            ("10000-01-01T00:00:00Z", Err(INVALID_TIME)),
            ("+9999-12-31T23:59:59Z", Err(NON_CANONICAL)),
            ("+10000-01-01T00:00:00Z", Ok((253402300800, 0))),
            ("+010000-01-01T00:00:00Z", Err(NON_CANONICAL)),
            ("-0001-01-01T00:00:00Z", Ok((-62198755200, 0))),
            (
                "-10000-01-01T00:00:00.123456Z",
                Ok((-377736739200, 123456000)),
            ),
            ("-262143-01-01T00:00:00Z", Ok((-8334601228800, 0))),
            (
                "+262142-12-31T23:59:60.123456Z",
                Ok((8210266876799, 1123456000)),
            ),
            ("+262143-01-01T00:00:00Z", Err(INVALID_TIME)),
        ];
        for &(input, expected) in cases {
            assert_eq!(
                parse(input).map_err(|error| error.to_string()),
                expected.map_err(str::to_owned),
                "{input:?}"
            );
        }
    }

    #[test]
    fn fault_time_keeps_the_relaxed_syntax_error_boundary() {
        for (input, expected) in [
            ("\u{2003}7 -\t1 -\t2  3 : 4 : 5 Z", NON_CANONICAL),
            ("2016-12-31T23:59:60.12345600099Z", NON_CANONICAL),
            ("2026-11-28\t10:21:30Z", INVALID_TIME),
            ("2026-11-28 T10:21:30Z", INVALID_TIME),
            ("+ 10000-01-01T00:00:00Z", INVALID_TIME),
            ("2026-11-28T10:21:30 .120Z", INVALID_TIME),
        ] {
            assert_eq!(parse(input).unwrap_err().to_string(), expected, "{input:?}");
        }
    }
}
