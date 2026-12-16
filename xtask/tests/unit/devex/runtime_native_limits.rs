use super::{Limits, MAX_EXACT, METRIC};
use serde_json::json;

#[test]
fn original_capacity_counters_reject_duplicate_scopes_even_when_values_match() {
    let mut limits = Limits::default();
    limits.observe("").unwrap();
    limits.observe(&row("tenant", 1)).unwrap();
    let proof = limits.evidence(1).unwrap().to_string();
    assert!(
        serde_json::from_str::<super::Evidence>(&proof)
            .unwrap()
            .matches(1)
    );
    for group in ["before", "after", "delta"] {
        let prefix = format!(r#""{group}":{{"#);
        let duplicate = proof.replace(&prefix, &format!(r#"{prefix}"global_ip":0,"#));
        assert!(
            serde_json::from_str::<super::Evidence>(&duplicate).is_err(),
            "{group}"
        );
    }
}

fn row(scope: &str, count: u64) -> String {
    format!("{METRIC}{{scope=\"{scope}\"}} {count}\n")
}

#[test]
fn absent_family_is_zero_until_first_rejection_but_requires_both_observations() {
    let mut limits = Limits::default();
    assert!(limits.evidence(0).is_err());
    let initial = "ryframe_process_start_time_seconds 12345.67\n";
    limits.observe(initial).unwrap();
    assert!(limits.evidence(0).is_err());
    limits.observe(initial).unwrap();
    assert_eq!(limits.evidence(0).unwrap()["count"], 0);
    let body = format!(
        "# HELP {METRIC} Rate-limit rejections by scope\n# TYPE {METRIC} counter\n{}",
        row("api_ip", 7)
    );
    limits.observe(&body).unwrap();
    assert!(limits.evidence(6).is_err());
    assert!(limits.evidence(8).is_err());
    assert_eq!(
        limits.evidence(7).unwrap(),
        json!({
            "before":{"global_ip":0,"tenant_user":0,"api_ip":0,"tenant":0},
            "after":{"global_ip":0,"tenant_user":0,"api_ip":7,"tenant":0},
            "delta":{"global_ip":0,"tenant_user":0,"api_ip":7,"tenant":0},
            "observations":3,"count":7,"expected":7,
        })
    );
}

#[test]
fn sums_each_middleware_delta_once_and_excludes_unchanged_login() {
    let mut limits = Limits::default();
    let login = row("login_ip", 7);
    limits
        .observe(&(row("tenant", 4) + &login + &row("global_ip", 2)))
        .unwrap();
    limits
        .observe(&(row("global_ip", 3) + &login + &row("tenant", 5)))
        .unwrap();
    limits
        .observe(
            &(login
                + &row("tenant_user", 3)
                + &row("tenant", 6)
                + &row("global_ip", 3)
                + &row("api_ip", 4)),
        )
        .unwrap();
    assert_eq!(
        limits.evidence(10).unwrap()["delta"],
        json!({
            "global_ip":1, "tenant_user":3, "api_ip":4, "tenant":2
        })
    );
}

#[test]
fn unrelated_rejections_cannot_be_counted_or_ignored() {
    for scope in ["login_ip", "captcha_ip", "new_scope"] {
        for baseline in [None, Some(2)] {
            let mut limits = Limits::default();
            limits
                .observe(&baseline.map(|n| row(scope, n)).unwrap_or_default())
                .unwrap();
            limits
                .observe(&(row(scope, 3) + &row("tenant", 1)))
                .unwrap();
            assert!(limits.evidence(1).is_err());
            assert!(limits.evidence(4 - baseline.unwrap_or_default()).is_err());
        }
    }
}

#[test]
fn losing_or_decreasing_any_series_even_mid_sample_invalidates_the_window() {
    for scope in ["tenant_user", "login_principal"] {
        for changed in [String::new(), row(scope, 3)] {
            let mut limits = Limits::default();
            limits.observe(&row(scope, 2)).unwrap();
            limits.observe(&row(scope, 4)).unwrap();
            assert!(limits.observe(&changed).is_err());
            assert!(limits.observe(&row(scope, 4)).is_err());
            assert!(
                limits
                    .evidence(if scope == "tenant_user" { 2 } else { 0 })
                    .is_err()
            );
        }
    }
}

#[test]
fn rejects_ambiguous_samples_and_does_not_log_the_body() {
    for suffix in [
        "",
        " 1",
        "{} 1",
        "{scope=\"\"} 1",
        "{source=\"tenant\"} 1",
        "{scope=\"tenant\",x=\"private\"} 1",
        "{scope=\"tenant\"} 1 42",
        "{scope=\"tenant\"} 1\nryframe_rate_limit_rejections_total{scope=\"tenant\"} 1",
        "{scope=\"tenant\"} -1",
        "{scope=\"tenant\"} +1",
        "{scope=\"tenant\"} 01",
        "{scope=\"tenant\"} 1.0",
        "{scope=\"tenant\"} 1e2",
        "{scope=\"tenant\"} NaN",
        "{scope=\"tenant\"} +Inf",
        "{scope=\"tenant\"} 18446744073709551616",
    ] {
        let error = Limits::default()
            .observe(&format!("{METRIC}{suffix}"))
            .unwrap_err();
        assert!(!format!("{error:?}").contains("private"));
    }
    for body in [
        format!("# HELP {METRIC} Rate-limit rejections by scope\n"),
        format!("# TYPE {METRIC} counter\n"),
        format!("# TYPE {METRIC} gauge\n{}", row("tenant", 1)),
        format!(" {}", row("tenant", 1)),
    ] {
        assert!(Limits::default().observe(&body).is_err());
    }
}

#[test]
fn only_exact_counter_values_and_checked_sample_counts_are_accepted() {
    let mut limits = Limits::default();
    limits.observe(&row("tenant", MAX_EXACT - 1)).unwrap();
    limits.observe(&row("tenant", MAX_EXACT)).unwrap();
    assert_eq!(limits.evidence(1).unwrap()["after"]["tenant"], MAX_EXACT);
    for bad in [MAX_EXACT + 1, u64::MAX] {
        assert!(Limits::default().observe(&row("tenant", bad)).is_err());
    }
    let mut full = Limits {
        observations: u64::MAX,
        ..Limits::default()
    };
    assert!(full.observe("").is_err());
    assert!(full.evidence(0).is_err());
}
