use super::failure::{Failure, NativeResult};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const METRIC: &str = "ryframe_rate_limit_rejections_total";
const SCOPES: [&str; 4] = ["global_ip", "tenant_user", "api_ip", "tenant"];
// Prometheus 将 IntCounter 转成 f64 后编码。超过此值无法证明相邻增量。
const MAX_EXACT: u64 = (1 << 53) - 1;
type Snapshot = BTreeMap<String, u64>;

#[derive(Default)]
pub(super) struct Limits {
    initial: Snapshot,
    previous: Snapshot,
    observations: u64,
    invalid: Option<&'static str>,
}

impl Limits {
    pub(super) fn observe(&mut self, api: &str) -> NativeResult<()> {
        if let Some(reason) = self.invalid {
            return Err(Failure::new(reason));
        }
        let result = self.record(api);
        if let Err(error) = &result {
            self.invalid = Some(error.category);
        }
        result
    }

    fn record(&mut self, api: &str) -> NativeResult<()> {
        let current = snapshot(api)?;
        for (scope, previous) in &self.previous {
            match current.get(scope) {
                None => return Err(Failure::new("limit_series_missing")),
                Some(value) if value < previous => return Err(Failure::new("limit_counter_reset")),
                Some(_) => {}
            }
        }
        if self.observations == 0 {
            self.initial.clone_from(&current);
        }
        self.observations = self
            .observations
            .checked_add(1)
            .ok_or_else(|| Failure::new("limit_observations_overflow"))?;
        self.previous = current;
        Ok(())
    }

    pub(super) fn evidence(&self, expected: u64) -> NativeResult<Value> {
        if let Some(reason) = self.invalid {
            return Err(Failure::new(reason));
        }
        if self.observations < 2 {
            return Err(Failure::new("limit_observations_missing"));
        }
        if self.previous.iter().any(|(scope, &value)| {
            !SCOPES.contains(&scope.as_str()) && value != read(&self.initial, scope)
        }) {
            return Err(Failure::new("limit_unrelated_rejections"));
        }
        let before = SCOPES.map(|scope| (scope, read(&self.initial, scope)));
        let after = SCOPES.map(|scope| (scope, read(&self.previous, scope)));
        let delta = SCOPES.map(|scope| {
            (
                scope,
                read(&self.previous, scope) - read(&self.initial, scope),
            )
        });
        // 四个增量各不超过 MAX_EXACT，总和小于 2^55。
        let count: u64 = delta.iter().map(|(_, value)| value).sum();
        if count != expected {
            return Err(Failure::new("limit_count_mismatch"));
        }
        Ok(json!({
            "before": BTreeMap::from(before),
            "after": BTreeMap::from(after),
            "delta": BTreeMap::from(delta),
            "observations": self.observations,
            "count": count,
            "expected": expected,
        }))
    }
}

/// 随出现限流的容量样本一起保存。汇总从原始前后值重新计算四项增量。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::devex) struct Evidence {
    #[serde(deserialize_with = "counters")]
    before: Snapshot,
    #[serde(deserialize_with = "counters")]
    after: Snapshot,
    #[serde(deserialize_with = "counters")]
    delta: Snapshot,
    observations: u64,
    count: u64,
    expected: u64,
}

// 计数证明只有这四个范围。直接读 map 会让重复字段覆盖前一值。
fn counters<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Snapshot, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Counters {
        global_ip: u64,
        tenant_user: u64,
        api_ip: u64,
        tenant: u64,
    }
    let values: Counters = serde::Deserialize::deserialize(input)?;
    Ok(BTreeMap::from([
        ("global_ip".into(), values.global_ip),
        ("tenant_user".into(), values.tenant_user),
        ("api_ip".into(), values.api_ip),
        ("tenant".into(), values.tenant),
    ]))
}

impl Evidence {
    pub(in crate::devex) fn matches(&self, expected: u64) -> bool {
        if self.before.len() != SCOPES.len()
            || self.after.len() != SCOPES.len()
            || SCOPES.iter().any(|&scope| {
                !matches!((self.before.get(scope), self.after.get(scope)),
                    (Some(&before), Some(&after)) if before <= after && after <= MAX_EXACT)
            })
        {
            return false;
        }
        let limits = Limits {
            initial: self.before.clone(),
            previous: self.after.clone(),
            observations: self.observations,
            invalid: None,
        };
        limits
            .evidence(expected)
            .is_ok_and(|rebuilt| serde_json::to_value(self).is_ok_and(|actual| actual == rebuilt))
    }
}

fn read(values: &Snapshot, scope: &str) -> u64 {
    values.get(scope).copied().unwrap_or_default()
}

fn snapshot(api: &str) -> NativeResult<Snapshot> {
    let mut values = Snapshot::new();
    let mut help = false;
    let mut declared = false;
    for line in api.lines() {
        if let Some(description) = line
            .strip_prefix("# HELP ")
            .and_then(|header| header.strip_prefix(METRIC))
        {
            if !description.starts_with(' ') || help || declared || !values.is_empty() {
                return Err(Failure::new("limit_metric_help"));
            }
            help = true;
            continue;
        }
        if let Some(kind) = line
            .strip_prefix("# TYPE ")
            .and_then(|header| header.strip_prefix(METRIC))
        {
            if kind != " counter" || declared || !values.is_empty() {
                return Err(Failure::new("limit_metric_type"));
            }
            declared = true;
            continue;
        }
        if !line.trim_start().starts_with(METRIC) {
            continue;
        }
        let (scope, raw) = line
            .strip_prefix(METRIC)
            .and_then(|row| row.strip_prefix("{scope=\""))
            .and_then(|row| row.split_once("\"} "))
            .ok_or_else(|| Failure::new("limit_metric_format"))?;
        if !scope.starts_with(|c: char| c.is_ascii_lowercase())
            || !scope
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(Failure::new("limit_metric_scope"));
        }
        let value = raw
            .parse::<u64>()
            .ok()
            .filter(|&v| {
                v <= MAX_EXACT && !raw.starts_with('+') && (raw == "0" || !raw.starts_with('0'))
            })
            .ok_or_else(|| Failure::new("limit_metric_value"))?;
        if values.insert(scope.into(), value).is_some() {
            return Err(Failure::new("limit_series_duplicate"));
        }
    }
    if (help && !declared) || (declared && values.is_empty()) {
        return Err(Failure::new("limit_series_missing"));
    }
    Ok(values)
}

#[cfg(test)]
#[path = "../../../tests/unit/devex/runtime_native_limits.rs"]
mod tests;
