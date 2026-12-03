use super::*;

fn registered() -> Value {
    Value::Array(
        (0..11)
            .map(|index| {
                let tenant = if index == 0 {
                    "system".to_owned()
                } else {
                    format!("fixture-{index:02}")
                };
                json!({"tenant_id":tenant,"username":format!("操作员{index}")})
            })
            .collect(),
    )
}

fn observed(query: &Query) -> Vec<String> {
    query
        .subjects
        .iter()
        .enumerate()
        .map(|(index, subject)| {
            let (tenant, user) = subject.hex();
            let id = 9_007_199_254_740_993_u64 + index as u64;
            format!("{tenant}\t{user}\t{id}\t{}\t{}", index + 1, index + 2)
        })
        .collect()
}

#[test]
fn authorization_versions_binds_exact_tenant_names_and_canonical_snowflakes() {
    let query = Query::new("fixture_control", &registered()).unwrap();
    let sql = query.sql();
    assert!(sql.starts_with("SELECT HEX(t.tenant_id),HEX(u.username)"));
    assert!(sql.contains("`fixture_control`.`sys_tenant`"));
    assert!(sql.contains("`fixture_control`.`sys_user`"));
    assert!(sql.contains("ON HEX(u.tenant_id)=HEX(t.tenant_id)"));
    assert!(sql.contains("WHERE u.del_flag='0'"));
    assert!(sql.contains(&hex::encode_upper("操作员0")));
    assert!(!sql.contains("操作员0"));

    let mut raw = observed(&query);
    raw.reverse();
    let rows = query.rows(&raw.join("\r\n")).unwrap();
    assert_eq!(rows[0]["tenant_id"], "system");
    assert_eq!(rows[0]["user_id"], "9007199254740993");
    assert_eq!(rows[0]["tenant_authorization_epoch"], 1);
    assert_eq!(rows[10]["user_authorization_version"], 12);
}

#[test]
fn authorization_versions_rejects_missing_duplicate_and_foreign_rows() {
    let query = Query::new("fixture_control", &registered()).unwrap();
    let raw = observed(&query);
    assert!(query.rows(&raw[..10].join("\n")).is_err());
    let mut extra = raw.clone();
    extra.push(raw[0].clone());
    assert!(query.rows(&extra.join("\n")).is_err());
    let mut duplicate = raw.clone();
    duplicate[0] = raw[1].clone();
    assert!(query.rows(&duplicate.join("\n")).is_err());
    let mut foreign = raw;
    foreign[0] = foreign[0].replacen("73797374656D", "464F524549474E", 1);
    assert!(query.rows(&foreign.join("\n")).is_err());
}

#[test]
fn authorization_versions_rejects_invalid_identifiers_and_versions() {
    let mut tenants = registered();
    assert!(Query::new("invalid database", &tenants).is_err());
    tenants[10]["tenant_id"] = tenants[0]["tenant_id"].clone();
    assert!(Query::new("fixture_control", &tenants).is_err());

    let query = Query::new("fixture_control", &registered()).unwrap();
    for version in ["0", "02", "-1", "2147483648", "NULL"] {
        let mut raw = observed(&query);
        let version_start = raw[0].rfind('\t').unwrap() + 1;
        raw[0].truncate(version_start);
        raw[0].push_str(version);
        assert!(query.rows(&raw.join("\n")).is_err(), "{version}");
    }
}

#[test]
fn authorization_versions_bind_both_redis_values_to_sql_and_actual_login() {
    let query = Query::new("fixture_control", &registered()).unwrap();
    let rows = query.rows(&observed(&query).join("\n")).unwrap();
    let mut subjects = Value::Array(
        rows.as_array()
            .unwrap()
            .iter()
            .map(|row| {
                json!({"tenant_id":row["tenant_id"],"user_id":row["user_id"],
            "user_authorization_version":row["user_authorization_version"]})
            })
            .collect(),
    );
    let proof = Captured {
        binding: Value::Null,
        rows,
    };
    let namespace = "ryframe:{test-scope}:";
    let mirrors = proof.mirrors(namespace, &subjects).unwrap();
    assert_eq!(mirrors.len(), 22);
    assert_eq!(
        mirrors["ryframe:{test-scope}:authorization:{system}:epoch"],
        "1"
    );
    assert_eq!(
        mirrors["ryframe:{test-scope}:authorization:{system}:user:9007199254740993:version"],
        "2"
    );
    for (field, mismatch) in [
        ("tenant_id", json!("renamed")),
        ("user_id", json!("904")),
        ("user_authorization_version", json!(99)),
    ] {
        let original = subjects[0][field].clone();
        subjects[0][field] = mismatch;
        assert!(proof.mirrors(namespace, &subjects).is_err());
        subjects[0][field] = original;
    }
}
