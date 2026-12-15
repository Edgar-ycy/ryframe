use super::{PREFIX, render, verify};
use crate::Result;
use serde_json::{Value, json};

fn audience() -> Value {
    Value::Array(
        (1..=10)
            .map(|id| json!({"kind":"user","target_id":id.to_string()}))
            .collect(),
    )
}

#[test]
fn workloads_preserve_all_operations_and_bind_only_the_selected_dataset_and_users() -> Result<()> {
    let users = audience();
    let workflows = render("trial-01", &users)?;
    verify(&workflows, "trial-01", &users)?;
    let openapi = std::fs::read(crate::workspace::root_dir().join("openapi/openapi.json"))?;
    let catalog =
        crate::devex::runtime_configuration::operation_catalog(&serde_json::from_slice(&openapi)?)?;
    let list = "get_system_posts";
    let write =
        "post_system_posts put_system_posts_by_id get_system_posts_by_id delete_system_posts_by_id";
    let export = "post_system_posts_exports get_common_jobs_by_id get_common_jobs_by_id_download";
    for (suite, expected) in [
        (
            "api",
            &[
                ("list", list),
                ("filter", list),
                ("page", list),
                ("login-refresh", "post_auth_refresh get_auth_context"),
                ("write", write),
            ][..],
        ),
        (
            "jobs",
            &[
                ("export", export),
                (
                    "import",
                    "post_system_user_imports get_system_user_imports_by_id",
                ),
                ("message", "post_system_messages"),
                (
                    "schedule",
                    "post_monitor_schedules post_monitor_schedules_by_id_run",
                ),
            ][..],
        ),
        (
            "tenants",
            &[("list", list), ("write", write), ("export", export)][..],
        ),
    ] {
        let rows = workflows[suite].as_array().unwrap();
        assert_eq!(rows.len(), expected.len());
        for (row, &(name, operations)) in rows.iter().zip(expected) {
            assert_eq!(row["name"], name);
            let steps = row["steps"].as_array().unwrap();
            let actual = steps
                .iter()
                .map(|step| step["operation"].as_str().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(actual.join(" "), operations);
            assert!(
                actual
                    .iter()
                    .all(|operation| catalog.contains_key(*operation))
            );
        }
    }
    assert_eq!(workflows["jobs"][2]["steps"][0]["body"]["audiences"], users);
    assert_eq!(workflows["api"][1]["steps"][0]["query"]["code"], "trial-01");
    for (suite, index) in [("jobs", 0), ("tenants", 2)] {
        assert_eq!(
            workflows[suite][index]["steps"][0]["body"]["filter"]["code"],
            "trial-01"
        );
    }
    Ok(())
}

#[test]
fn workloads_refuse_unbound_inputs_and_changed_assertions() -> Result<()> {
    let users = audience();
    for prefix in [
        "",
        "ab",
        "A01",
        "abc%",
        "abc/def",
        "abc\n",
        "abc\u{0}",
        "abc${unique}",
        &"a".repeat(33),
    ] {
        assert!(render(prefix, &users).is_err());
    }
    for invalid in [
        json!(null),
        json!({"kind":"user"}),
        json!({"kind":"role","target_id":"11"}),
        json!({"kind":"user","target_id":"11","extra":true}),
        json!({"kind":"user","target_id":"2"}),
        json!({"kind":"user","target_id":"01"}),
        json!({"kind":"user","target_id":"9223372036854775808"}),
        json!({"kind":"user","target_id":11}),
    ] {
        let mut changed = users.clone();
        changed[0] = invalid;
        assert!(render("trial-01", &changed).is_err());
    }
    let mut short = users.clone();
    short.as_array_mut().unwrap().pop();
    assert!(render("trial-01", &short).is_err());
    let original = render("trial-01", &users)?;
    for (pointer, value) in [
        ("/api/1/steps/0/query/code", json!(PREFIX)),
        ("/api/4/steps/1/expect", json!([])),
        ("/jobs/1/steps/1/poll/failures", json!(["failed"])),
        ("/jobs/2/steps/0/body/audiences/0/target_id", json!("11")),
        ("/tenants/2/steps/0/body/confirm_all", json!(true)),
    ] {
        let mut changed = original.clone();
        *changed.pointer_mut(pointer).unwrap() = value;
        assert!(verify(&changed, "trial-01", &users).is_err());
    }
    Ok(())
}
