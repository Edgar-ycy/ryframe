use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use time::{Date, Month};

use super::{documents, subject_identity};
use crate::Result;
use crate::utc_timestamp::{UtcOrderKey, rfc3339_order_key};

fn instant(value: &Value) -> Result<UtcOrderKey> {
    rfc3339_order_key(value.as_str().ok_or("来源验收时间必须带时区")?)
        .map_err(|_| "来源验收时间必须是有效的带时区时间".into())
}

fn login_time_key(value: &str) -> Option<UtcOrderKey> {
    const YEARS_PER_CYCLE: i32 = 400;
    const SECONDS_PER_CYCLE: i64 = 146_097 * 86_400;

    let value = value.trim_start();
    let (year, rest) = match value.as_bytes().first() {
        Some(b'-') => {
            let (year, rest) = digits(&value[1..], usize::MAX)?;
            (-year, rest)
        }
        Some(b'+') => digits(&value[1..], usize::MAX)?,
        _ => digits(value, 4)?,
    };
    if !(-262_143..=262_142).contains(&year) {
        return None;
    }
    let (month, rest) = time_field(rest, '-')?;
    let (day, rest) = time_field(rest, '-')?;
    let (hour, rest) = time_field(rest, 'T')?;
    let (minute, rest) = time_field(rest, ':')?;
    let (second, fraction) = time_field(rest, ':')?;
    let nanos = match fraction.strip_prefix('.') {
        Some(fraction) if !fraction.is_empty() && fraction.bytes().all(|b| b.is_ascii_digit()) => {
            let width = fraction.len().min(9);
            fraction[..width].parse::<u32>().ok()? * 10_u32.pow(9 - width as u32)
        }
        None if fraction.is_empty() => 0,
        _ => return None,
    };

    // 在一个公历周期内校验年月日，再按整周期秒数还原旧解析器支持的扩展年份。
    let date = Date::from_calendar_date(
        year.rem_euclid(YEARS_PER_CYCLE),
        Month::try_from(month).ok()?,
        day,
    )
    .ok()?;
    let leap = second == 60;
    let clock = date
        .with_hms(hour, minute, if leap { 59 } else { second })
        .ok()?;
    let seconds = clock.assume_utc().unix_timestamp()
        + i64::from(year.div_euclid(YEARS_PER_CYCLE)) * SECONDS_PER_CYCLE;
    Some((seconds, nanos + u32::from(leap) * 1_000_000_000))
}

fn time_field(value: &str, separator: char) -> Option<(u8, &str)> {
    let (number, rest) = digits(value.strip_prefix(separator)?.trim_start(), 2)?;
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

pub(in crate::recovery::source::evidence) fn login_audit(args: &Value) -> Result<Value> {
    documents::exact(
        args,
        &[
            "old_before",
            "old_after",
            "upper_id",
            "new_rows",
            "lineage",
            "subjects",
            "started_at",
            "completed_at",
        ],
        "来源登录审计参数",
    )?;
    let upper = args["upper_id"].as_u64().ok_or("来源旧登录上界无效")?;
    let rows = documents::array(&args["new_rows"], "来源新增登录日志")?;
    if args["old_before"].as_str().is_none_or(|value| {
        value.len() % 2 != 0
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    }) || args["old_before"] != args["old_after"]
        || rows.len() != 11
    {
        return Err("来源验收登录日志旧行或新增数量不可信".into());
    }
    let begin = instant(&args["started_at"])?;
    let end = instant(&args["completed_at"])?;
    if begin > end {
        return Err("来源验收登录日志时间顺序不成立".into());
    }
    let tenants = documents::array(&args["lineage"]["tenants"], "来源租户")?;
    let subjects = documents::array(&args["subjects"], "来源主体")?;
    if tenants.len() != 11 || subjects.len() != 11 {
        return Err("来源验收登录日志缺少十一租户身份".into());
    }
    let network = if args["lineage"]["kind"] == "restore-candidate-direct-dataset-lineage" {
        19
    } else {
        18
    };
    let mut expected = BTreeMap::new();
    for (index, (tenant, subject)) in tenants.iter().zip(subjects).enumerate() {
        let (id, _) = subject_identity(subject)?;
        if tenant["tenant_id"] != id
            || expected
                .insert(
                    id,
                    (
                        &tenant["username"],
                        format!("198.{network}.20.{}", index + 1),
                    ),
                )
                .is_some()
        {
            return Err("来源验收登录日志租户身份重复或不匹配".into());
        }
    }
    let mut seen = BTreeSet::new();
    let mut previous = upper;
    for row in rows {
        documents::exact(
            row,
            &[
                "id",
                "tenant_id",
                "user_name",
                "ipaddr",
                "login_location",
                "browser",
                "os",
                "status",
                "msg",
                "login_time",
            ],
            "来源验收登录日志",
        )?;
        let id_text = row["id"].as_str().ok_or("来源登录日志主键无效")?;
        if id_text.is_empty()
            || id_text.starts_with('0')
            || !id_text.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err("来源登录日志主键不是规范正整数文本".into());
        }
        let id = id_text.parse::<u64>().map_err(|_| "来源登录日志主键无效")?;
        let tenant = row["tenant_id"].as_str().ok_or("来源登录日志租户无效")?;
        let (username, address) = expected.get(tenant).ok_or("来源登录日志未知租户")?;
        let logged = row["login_time"]
            .as_str()
            .and_then(login_time_key)
            .ok_or("来源登录日志时间无效")?;
        if id <= previous
            || !seen.insert(tenant)
            || &row["user_name"] != *username
            || row["ipaddr"] != *address
            || row["status"] != "1"
            || !row["msg"].is_null()
            || logged < begin
            || logged > end
            || ["login_location", "browser", "os"]
                .iter()
                .any(|field| !row[*field].is_null() && !row[*field].is_string())
        {
            return Err("来源验收新增登录日志与本次十一主体不同".into());
        }
        previous = id;
    }
    if expected.keys().any(|key| !seen.contains(key)) {
        return Err("来源验收新增登录日志未精确覆盖十一租户".into());
    }
    Ok(json!({"old_rows_unchanged":true,"upper_id":upper.to_string(),"new_rows":rows}))
}
