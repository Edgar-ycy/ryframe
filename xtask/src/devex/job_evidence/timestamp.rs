use serde_json::Value;
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset, Weekday};

const INVALID: &str = "invalid_attempt_timestamp";
const WITHOUT_TIMEZONE: &str = "timestamp_without_timezone";

pub(crate) fn timestamp(value: &Value) -> Result<OffsetDateTime, &'static str> {
    let text = value.as_str().ok_or("missing_attempt_timestamp")?;
    if text.ends_with('z') {
        return Err(INVALID);
    }
    let normalized = normalize_timestamp(text);
    if let Some((local, offset, leap)) = strict_timestamp(&normalized) {
        return timestamp_with_offset(local, offset, leap);
    }
    flexible_timestamp(&normalized)
}

fn strict_timestamp(text: &str) -> Option<(PrimitiveDateTime, UtcOffset, bool)> {
    let mut cursor = Cursor(text);
    let year = cursor.digits(4, 4)?.parse().ok()?;
    cursor.literal("-")?;
    let month = Month::try_from(cursor.component(Width::Exact)?).ok()?;
    cursor.literal("-")?;
    let day = cursor.component(Width::Exact)?;
    let date = Date::from_calendar_date(year, month, day).ok()?;
    let separator = cursor.0.get(..1)?;
    if !matches!(separator, "T" | "t" | " ") {
        return None;
    }
    cursor.literal(separator)?;
    let (clock, leap) = cursor.clock(Width::Exact, true, true)?;
    let offset = cursor.offset(Width::Exact)?;
    Some((date.with_time(clock), offset, leap))
}

fn flexible_timestamp(text: &str) -> Result<OffsetDateTime, &'static str> {
    let dates = [
        DateSyntax::Calendar(true),
        DateSyntax::Calendar(false),
        DateSyntax::Week(true),
        DateSyntax::Week(false),
    ];
    // 旧解析器虽也尝试只有小时的格式，但缺少分钟时无法构造时间。
    let clocks = [(true, true), (false, true), (true, false), (false, false)];
    for syntax in dates {
        let mut after_date = Cursor(text);
        let Some(date) = after_date.date(syntax) else {
            continue;
        };
        let after_t = after_date.0.strip_prefix('T').map(Cursor);
        // 格式中的空格允许零到多个空白，首个时分秒数字本身也会跳过它们。
        for after_separator in after_t.into_iter().chain([after_date]) {
            for (colons, seconds) in clocks {
                let mut cursor = after_separator;
                let Some((clock, leap)) = cursor.clock(Width::Flexible, colons, seconds) else {
                    continue;
                };
                if cursor.0.is_empty() {
                    return Err(no_timezone(date));
                }
                if let Some(offset) = cursor.offset(Width::Flexible) {
                    return timestamp_with_offset(date.with_time(clock), offset, leap);
                }
            }
        }
        if after_date.0.is_empty() {
            return Err(no_timezone(date));
        }
    }
    Err(INVALID)
}

fn timestamp_with_offset(
    local: PrimitiveDateTime,
    offset: UtcOffset,
    leap: bool,
) -> Result<OffsetDateTime, &'static str> {
    if leap || !valid_year(local.date()) {
        return Err(INVALID);
    }
    Ok(local.assume_offset(offset))
}

fn valid_year(date: Date) -> bool {
    (1..=9999).contains(&date.year())
}

fn no_timezone(date: Date) -> &'static str {
    if valid_year(date) {
        WITHOUT_TIMEZONE
    } else {
        INVALID
    }
}

fn normalize_timestamp(text: &str) -> String {
    // 保留逗号小数并截断至微秒，偏移统一把大写 Z 当作 +00:00。
    let mut normalized = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            'Z' => normalized.push_str("+00:00"),
            '.' | ',' => {
                normalized.push('.');
                let mut digits = 0;
                while characters.peek().is_some_and(char::is_ascii_digit) {
                    if let Some(digit) = characters.next() {
                        if digits < 6 {
                            normalized.push(digit);
                        }
                        digits += 1;
                    }
                }
            }
            _ => normalized.push(character),
        }
    }
    normalized
}

#[derive(Clone, Copy)]
enum DateSyntax {
    Calendar(bool),
    Week(bool),
}

#[derive(Clone, Copy)]
enum Width {
    Exact,
    Flexible,
}

#[derive(Clone, Copy)]
struct Cursor<'a>(&'a str);

impl<'a> Cursor<'a> {
    fn literal(&mut self, literal: &str) -> Option<()> {
        self.0 = self.0.strip_prefix(literal)?;
        Some(())
    }

    fn digits(&mut self, minimum: usize, maximum: usize) -> Option<&'a str> {
        let count = self
            .0
            .bytes()
            .take(maximum)
            .take_while(u8::is_ascii_digit)
            .count();
        if count < minimum {
            return None;
        }
        let (digits, rest) = self.0.split_at(count);
        self.0 = rest;
        Some(digits)
    }

    fn component(&mut self, width: Width) -> Option<u8> {
        match width {
            Width::Exact => self.digits(2, 2),
            Width::Flexible => {
                self.0 = self.0.trim_start();
                self.digits(1, 2)
            }
        }?
        .parse()
        .ok()
    }

    fn year(&mut self) -> Option<i32> {
        self.0 = self.0.trim_start();
        match self.0.as_bytes().first() {
            Some(b'+') => {
                self.literal("+")?;
                self.digits(1, usize::MAX)?.parse().ok()
            }
            Some(b'-') => {
                self.literal("-")?;
                let value: i64 = self.digits(1, usize::MAX)?.parse().ok()?;
                i32::try_from(-value).ok()
            }
            _ => self.digits(1, 4)?.parse().ok(),
        }
    }

    fn date(&mut self, syntax: DateSyntax) -> Option<Date> {
        let year = self.year()?;
        let extended = match syntax {
            DateSyntax::Calendar(extended) | DateSyntax::Week(extended) => extended,
        };
        if extended {
            self.literal("-")?;
        }
        if matches!(syntax, DateSyntax::Week(_)) {
            self.literal("W")?;
        }
        let first = self.component(Width::Flexible)?;
        if extended {
            self.literal("-")?;
        }
        match syntax {
            DateSyntax::Calendar(_) => {
                let month = Month::try_from(first).ok()?;
                let day = self.component(Width::Flexible)?;
                Date::from_calendar_date(year, month, day).ok()
            }
            DateSyntax::Week(_) => {
                self.0 = self.0.trim_start();
                let weekday = match self.digits(1, 1)? {
                    "1" => Weekday::Monday,
                    "2" => Weekday::Tuesday,
                    "3" => Weekday::Wednesday,
                    "4" => Weekday::Thursday,
                    "5" => Weekday::Friday,
                    "6" => Weekday::Saturday,
                    "7" => Weekday::Sunday,
                    _ => return None,
                };
                Date::from_iso_week_date(year, first, weekday).ok()
            }
        }
    }

    fn clock(&mut self, width: Width, colons: bool, has_seconds: bool) -> Option<(Time, bool)> {
        let hour = self.component(width)?;
        if colons {
            self.literal(":")?;
        }
        let minute = self.component(width)?;
        let (second, nanosecond) = if has_seconds {
            if colons {
                self.literal(":")?;
            }
            let second = self.component(width)?;
            (second, self.fraction()?)
        } else {
            (0, 0)
        };
        // 旧无偏移分支接受闰秒作为本地时间，带偏移分支随后会拒绝它。
        let leap = second == 60;
        let second = if leap { 59 } else { second };
        Time::from_hms_nano(hour, minute, second, nanosecond)
            .ok()
            .map(|clock| (clock, leap))
    }

    fn fraction(&mut self) -> Option<u32> {
        if self.literal(".").is_none() {
            return Some(0);
        }
        let digits = self.digits(1, 6)?;
        let value: u32 = digits.parse().ok()?;
        Some(value * 10_u32.pow(9 - u32::try_from(digits.len()).ok()?))
    }

    fn offset(&mut self, width: Width) -> Option<UtcOffset> {
        if matches!(width, Width::Flexible) {
            self.0 = self.0.trim_start();
        }
        let sign = match self.0.chars().next()? {
            '+' => {
                self.literal("+")?;
                1
            }
            negative @ ('-' | '−') => {
                self.0 = &self.0[negative.len_utf8()..];
                -1
            }
            _ => return None,
        };
        let hour = self.component(Width::Exact)?;
        let minute = match width {
            Width::Exact => {
                self.literal(":")?;
                self.component(Width::Exact)?
            }
            Width::Flexible => {
                self.0 = self
                    .0
                    .trim_start_matches(|c: char| c == ':' || c.is_whitespace());
                if self.0.is_empty() {
                    0
                } else {
                    self.component(Width::Exact)?
                }
            }
        };
        if hour > 23 || minute > 59 || !self.0.is_empty() {
            return None;
        }
        UtcOffset::from_hms(
            sign * i8::try_from(hour).ok()?,
            sign * i8::try_from(minute).ok()?,
            0,
        )
        .ok()
    }
}
