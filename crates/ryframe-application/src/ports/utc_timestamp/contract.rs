use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser::Error as _};
use time::{Date, Duration, Month, OffsetDateTime, UtcOffset, macros::datetime};

const NANOS_PER_SECOND: u32 = 1_000_000_000;
const SECONDS_PER_DAY: i64 = 86_400;
const YEARS_PER_CYCLE: i32 = 400;
const SECONDS_PER_CYCLE: i64 = 146_097 * SECONDS_PER_DAY;
const YEAR_ZERO: i64 = datetime!(0000-01-01 00:00 UTC).unix_timestamp();
// 保留原备份 JSON 能读取的 UTC 年份范围。
const CONTRACT_YEARS: std::ops::RangeInclusive<i32> = -262_143..=262_142;

/// 备份证据使用的 UTC 时间，可以保留扩展年份与闰秒。
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct UtcTimestamp {
    seconds: i64,
    nanos: u32,
}

impl UtcTimestamp {
    /// 精确转换为可表示的普通 UTC 时间。
    pub fn as_offset_date_time(self) -> Option<OffsetDateTime> {
        OffsetDateTime::from_unix_timestamp(self.seconds)
            .ok()?
            .replace_nanosecond(self.nanos)
            .ok()
    }

    /// 闰秒以原整秒及至少十亿纳秒表示。
    pub const fn nanosecond(self) -> u32 {
        self.nanos
    }

    /// 按原备份时间规则计算带符号的间隔。
    pub fn signed_duration_since(self, earlier: Self) -> Duration {
        let time = self.seconds.rem_euclid(SECONDS_PER_DAY);
        let earlier_time = earlier.seconds.rem_euclid(SECONDS_PER_DAY);
        // 原规则分别计算 UTC 日期差和日内时间差，后者根据闰秒端点补偿。
        let leap_adjustment = if time > earlier_time && earlier.nanos >= NANOS_PER_SECOND {
            1
        } else if time < earlier_time && self.nanos >= NANOS_PER_SECOND {
            -1
        } else {
            0
        };
        let seconds = i128::from(self.seconds) - i128::from(earlier.seconds) + leap_adjustment;
        Duration::nanoseconds_i128(
            seconds * i128::from(NANOS_PER_SECOND) + i128::from(self.nanos)
                - i128::from(earlier.nanos),
        )
    }
}

impl From<OffsetDateTime> for UtcTimestamp {
    fn from(value: OffsetDateTime) -> Self {
        Self {
            seconds: value.unix_timestamp(),
            nanos: value.nanosecond(),
        }
    }
}

impl Serialize for UtcTimestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(value) = self.as_offset_date_time() {
            return super::serialize(&value, serializer);
        }
        let (year, date) = calendar(self.seconds);
        let date = date
            .replace_nanosecond(self.nanos % NANOS_PER_SECOND)
            .map_err(S::Error::custom)?;
        let mut encoded = super::encode::<S::Error>(&date, "Z", super::OUT_OF_RANGE)?;
        if self.nanos >= NANOS_PER_SECOND {
            encoded.replace_range(17..19, "60");
        }
        let year = if (0..=9999).contains(&year) {
            format!("{year:04}")
        } else {
            format!("{year:+05}")
        };
        encoded.replace_range(..4, &year);
        serializer.serialize_str(&encoded)
    }
}

impl<'de> Deserialize<'de> for UtcTimestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TimestampVisitor;

        impl de::Visitor<'_> for TimestampVisitor {
            type Value = UtcTimestamp;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an RFC 3339 formatted date and time string")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                parse(value).ok_or_else(|| E::custom("备份时间必须是有效的带时区时间"))
            }
        }

        deserializer.deserialize_str(TimestampVisitor)
    }
}

fn parse(value: &str) -> Option<UtcTimestamp> {
    let (year, rest) = match value.trim_start() {
        input if input.starts_with('-') => {
            let (year, rest) = digits(&input[1..], usize::MAX)?;
            (-year, rest)
        }
        input if input.starts_with('+') => digits(&input[1..], usize::MAX)?,
        input => digits(input, 4)?,
    };
    if !CONTRACT_YEARS.contains(&year) {
        return None;
    }
    let (month, rest) = field(rest.trim_start().strip_prefix('-')?)?;
    let (day, rest) = field(rest.trim_start().strip_prefix('-')?)?;
    let (hour, rest) = field(rest.strip_prefix(['T', 't', ' '])?)?;
    let (minute, rest) = field(rest.trim_start().strip_prefix(':')?)?;
    let (second, rest) = field(rest.trim_start().strip_prefix(':')?)?;
    let (nanos, rest) = fraction(rest)?;
    let offset = parse_offset(rest.trim_start())?;

    let date = Date::from_calendar_date(
        year.rem_euclid(YEARS_PER_CYCLE),
        Month::try_from(month).ok()?,
        day,
    )
    .ok()?;
    let leap = second == 60;
    let instant = date
        .with_hms(hour, minute, if leap { 59 } else { second })
        .ok()?;
    let seconds = instant.assume_utc().unix_timestamp()
        + i64::from(year.div_euclid(YEARS_PER_CYCLE)) * SECONDS_PER_CYCLE
        - i64::from(offset.whole_seconds());
    if !CONTRACT_YEARS.contains(&calendar(seconds).0) {
        return None;
    }
    Some(UtcTimestamp {
        seconds,
        nanos: nanos + u32::from(leap) * NANOS_PER_SECOND,
    })
}

fn calendar(seconds: i64) -> (i32, OffsetDateTime) {
    let elapsed = seconds - YEAR_ZERO;
    let cycles = elapsed.div_euclid(SECONDS_PER_CYCLE);
    // 先映射到 0..=399 年，再还原完整年份，保留原公历闰年规则。
    let in_cycle = YEAR_ZERO + elapsed.rem_euclid(SECONDS_PER_CYCLE);
    let instant = OffsetDateTime::from_unix_timestamp(in_cycle).expect("公历周期时刻有效");
    (instant.year() + cycles as i32 * YEARS_PER_CYCLE, instant)
}

fn field(value: &str) -> Option<(u8, &str)> {
    let (number, rest) = digits(value.trim_start(), 2)?;
    Some((u8::try_from(number).ok()?, rest))
}

fn digits(value: &str, maximum: usize) -> Option<(i32, &str)> {
    let width = value
        .bytes()
        .take(maximum)
        .take_while(u8::is_ascii_digit)
        .count();
    let (number, rest) = value.split_at(width);
    Some((number.parse().ok()?, rest))
}

fn fraction(value: &str) -> Option<(u32, &str)> {
    let Some(value) = value.strip_prefix('.') else {
        return Some((0, value));
    };
    let width = value.bytes().take_while(u8::is_ascii_digit).count();
    let retained = width.min(9);
    let nanos = value[..retained].parse::<u32>().ok()? * 10_u32.pow(9 - retained as u32);
    Some((nanos, &value[width..]))
}

fn parse_offset(value: &str) -> Option<UtcOffset> {
    let utc = if value
        .get(..3)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("UTC"))
    {
        Some(&value[3..])
    } else {
        value.strip_prefix(['Z', 'z'])
    };
    if let Some(rest) = utc {
        return rest.trim_start().is_empty().then_some(UtcOffset::UTC);
    }
    let (sign, rest) = if let Some(rest) = value.strip_prefix('+') {
        (1, rest)
    } else {
        (-1, value.strip_prefix(['-', '−'])?)
    };
    let (hours, rest) = offset_field(rest)?;
    let (minutes, rest) =
        offset_field(rest.trim_start_matches(|c: char| c == ':' || c.is_whitespace()))?;
    if hours >= 24 || !rest.trim_start().is_empty() {
        return None;
    }
    UtcOffset::from_hms(sign * hours, sign * minutes, 0).ok()
}

fn offset_field(value: &str) -> Option<(i8, &str)> {
    let (field, rest) = value.split_at_checked(2)?;
    if !field.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((field.parse().ok()?, rest))
}

/// 读取备份时间格式，并精确映射可存储的普通 UTC 时刻。
pub mod contract_offset {
    use serde::{Deserialize, Deserializer, de};
    use time::OffsetDateTime;

    pub use super::super::serialize;
    use super::UtcTimestamp;

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<OffsetDateTime, D::Error> {
        as_offset(UtcTimestamp::deserialize(deserializer)?)
    }

    fn as_offset<E: de::Error>(value: UtcTimestamp) -> Result<OffsetDateTime, E> {
        if value.nanosecond() >= super::NANOS_PER_SECOND {
            return Err(E::custom("时间不能精确表示闰秒"));
        }
        value
            .as_offset_date_time()
            .ok_or_else(|| E::custom(super::super::OUT_OF_RANGE))
    }

    /// 读取可空备份时间，保留 JSON null。
    pub mod option {
        use serde::{Deserialize, Deserializer};
        use time::OffsetDateTime;

        pub use super::super::super::serialize_optional as serialize;
        use super::{UtcTimestamp, as_offset};

        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<OffsetDateTime>, D::Error> {
            Option::<UtcTimestamp>::deserialize(deserializer)?
                .map(as_offset)
                .transpose()
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use std::cmp::Ordering;

    use super::*;

    fn from_text(value: &str) -> UtcTimestamp {
        serde_json::from_value(json!(value)).unwrap()
    }

    #[test]
    fn backup_timestamp_preserves_legacy_json_bytes_and_sha256() {
        let inputs = [
            "2026 - 11 - 28t 12 : 2 : 3.25 −08\u{2003}00 ",
            "2016-12-31T23:59:60.123456 utc",
            "-10000-02-29T08:15:31.123456789987 +08::\u{2003}00",
            "+9999-12-31T23:00:00-0100",
        ];
        let current = inputs.map(from_text);
        let expected = concat!(
            r#"["2026-11-28T20:02:03.250Z","2016-12-31T23:59:60.123456Z","#,
            r#""-10000-02-29T00:15:31.123456789Z","+10000-01-01T00:00:00Z"]"#,
        );
        let current_bytes = serde_json::to_vec(&current).unwrap();
        assert_eq!(current_bytes, expected.as_bytes());
        assert_eq!(
            hex::encode(Sha256::digest(&current_bytes)),
            "cdf2e9e87366b2931cdc7873c5d48e9caf7424459d40d30f735a001ff25a1e38"
        );
    }

    #[test]
    fn backup_timestamp_matches_legacy_relaxed_syntax_and_utc_range() {
        for (input, expected_utc, expected_nanos) in [
            (
                "\u{2003}7 -\t1 -\t2  3 : 4 : 5 z\u{2003}",
                "0007-01-02T03:04:05Z",
                0,
            ),
            (
                "+00000002000-2-29T0:0:0.0000001 Z",
                "2000-02-29T00:00:00.000000100Z",
                100,
            ),
            ("0000-01-01T00:00:00+23:59", "-0001-12-31T00:01:00Z", 0),
            ("-262143-01-01T23:59:59+23:59", "-262143-01-01T00:00:59Z", 0),
            ("+262142-12-31T00:00:59-23:59", "+262142-12-31T23:59:59Z", 0),
            ("-262143-01-01T00:00:00Z", "-262143-01-01T00:00:00Z", 0),
            (
                "+262142-12-31T23:59:60.123456Z",
                "+262142-12-31T23:59:60.123456Z",
                1_123_456_000,
            ),
            (
                "2016-12-31T23:59:60Z",
                "2016-12-31T23:59:60Z",
                1_000_000_000,
            ),
            (
                "2016-12-31T23:59:60.1Z",
                "2016-12-31T23:59:60.100Z",
                1_100_000_000,
            ),
            (
                "2016-12-31T23:59:60.000000001Z",
                "2016-12-31T23:59:60.000000001Z",
                1_000_000_001,
            ),
        ] {
            let current = from_text(input);
            assert_eq!(current.nanosecond(), expected_nanos, "{input}");
            assert_eq!(
                serde_json::to_value(current).unwrap(),
                json!(expected_utc),
                "{input}"
            );
            assert_eq!(
                serde_json::from_value::<UtcTimestamp>(json!(current)).unwrap(),
                current
            );
        }
        for input in [
            json!("2026-11-28T20:02:03"),
            json!("2026-11-28\t20:02:03Z"),
            json!("2026-11-28 T20:02:03Z"),
            json!("2026-11-28T20:02:03. UTC"),
            json!("2026-11-28T20:02:61Z"),
            json!("2026-11-28T20:02:03 + 0100"),
            json!("2026-11-28T20:02:03 +1:00"),
            json!("2026-11-28T20:02:03 +23:60"),
            json!("2026-11-28T20:02:03 +24:00"),
            json!("2026-11-28T20:02:03 −25:59"),
            json!("2026-11-28T20:02:03UTC!"),
            json!("10000-01-01T00:00:00Z"),
            json!("-10001-02-29T00:00:00Z"),
            json!("-262143-01-01T00:00:00+00:01"),
            json!("+262142-12-31T23:59:59-00:01"),
            json!("+262143-01-01T00:00:00+00:01"),
            json!(null),
            json!(42),
        ] {
            assert!(
                serde_json::from_value::<UtcTimestamp>(input.clone()).is_err(),
                "{input}"
            );
        }
    }

    #[test]
    fn backup_timestamp_preserves_legacy_order_and_signed_duration() {
        let samples: [&str; 11] = [
            "-262143-01-01T00:00:00Z",
            "1969-12-31T23:59:59.999999999Z",
            "1970-01-01T00:00:00Z",
            "2016-12-31T22:59:60.250Z",
            "2016-12-31T23:59:59.500Z",
            "2016-12-31T23:29:60.250Z",
            "2017-01-01T00:29:59.500Z",
            "2017-01-01T00:29:60.250Z",
            "2016-12-31T23:29:59.500Z",
            "2017-01-01T01:29:59.500+01:00",
            "+262142-12-31T23:59:60.123456Z",
        ];
        // 用旧矩阵逐格的顺序值、竖线、带符号纳秒及一个换行，分别计算每行的 SHA-256。
        let expected_rows: [&str; 11] = [
            "9d400bbbcfd22349f12d0ff95afd0524b0c9366a481d78a0d371d0a33fd82058",
            "531097e8f3f6af19d21af2a91773a89ab1b786b3af4d693218dab339087afc9d",
            "d51b7a581abf8b74ff2b76167a00066a67723fde52781c8f25c6fbfaf9938ad4",
            "86864d28d5f38e26e9e4567ee173a58f570c0ba2e94822b605623260f6266935",
            "cd7283296e458b27640c4d4e1acf835660c30886c4c62b8fe206309b85721ef1",
            "42b47b5fa8d3ccf7bbe1a36188b3b09f72eaf94ea80f0da1baf9c6dd5d594714",
            "e44756e0b5640624acb452a76d6e92a48d316005c3cbff4e368ffe4b390551c0",
            "b1677c3b540fb250613775ed39cfa259c88624a9d9121190a40c3717c78257d6",
            "52510ca21ddc3ad74af1587d40a31e93229eb55cec86782b170b8c863578e176",
            "e44756e0b5640624acb452a76d6e92a48d316005c3cbff4e368ffe4b390551c0",
            "6fde665260e8c6b8bd118202c26c77d2c1a66eb4ab0b10e757a24d5f72a65add",
        ];
        let current = samples.map(from_text);
        for (index, (&left, expected)) in current.iter().zip(expected_rows).enumerate() {
            let mut digest = Sha256::new();
            for &right in &current {
                let order = match left.cmp(&right) {
                    Ordering::Less => -1,
                    Ordering::Equal => 0,
                    Ordering::Greater => 1,
                };
                let signed_ns = left.signed_duration_since(right).whole_nanoseconds();
                digest.update(format!("{order}|{signed_ns}\n").as_bytes());
            }
            assert_eq!(
                hex::encode(digest.finalize()),
                expected,
                "时间比较矩阵第 {} 行，左操作数为 {}",
                index + 1,
                samples[index]
            );
        }
    }

    #[test]
    fn physical_backup_timestamp_preserves_ordinary_utc_and_refuses_loss() {
        #[derive(Debug, Deserialize, Serialize)]
        struct Times {
            #[serde(with = "contract_offset")]
            observed: OffsetDateTime,
            #[serde(with = "contract_offset::option")]
            completed: Option<OffsetDateTime>,
        }

        let mut value = json!({"observed":"2020-2-3 04:05:06.123456 +0230", "completed":null});
        let parsed = serde_json::from_value::<Times>(value.clone()).unwrap();
        assert_eq!(parsed.observed, datetime!(2020-02-03 01:35:06.123456 UTC));
        assert_eq!(
            UtcTimestamp::from(parsed.observed).as_offset_date_time(),
            Some(parsed.observed)
        );
        assert_eq!(
            serde_json::to_value(parsed).unwrap(),
            json!({"observed":"2020-02-03T01:35:06.123456Z", "completed":null})
        );
        value["completed"] = json!("2020-2-3 04:05:06.250 utc");
        let parsed = serde_json::from_value::<Times>(value.clone()).unwrap();
        assert_eq!(
            serde_json::to_value(parsed).unwrap()["completed"],
            "2020-02-03T04:05:06.250Z"
        );

        for (input, error) in [
            ("2016-12-31T23:59:60.123456Z", "时间不能精确表示闰秒"),
            ("+10000-01-01T00:00:00Z", super::super::OUT_OF_RANGE),
            ("9999-12-31T23:59:00-00:01", super::super::OUT_OF_RANGE),
        ] {
            assert!(from_text(input).as_offset_date_time().is_none());
            let mut invalid = value.clone();
            invalid["observed"] = json!(input);
            assert!(
                serde_json::from_value::<Times>(invalid)
                    .unwrap_err()
                    .to_string()
                    .contains(error)
            );
            let mut invalid = value.clone();
            invalid["completed"] = json!(input);
            assert!(
                serde_json::from_value::<Times>(invalid)
                    .unwrap_err()
                    .to_string()
                    .contains(error)
            );
        }
    }
}
