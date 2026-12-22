use super::super::RESTORE;
use super::*;
use serde_json::json;

fn rows() -> Vec<Row> {
    vec![
        ("Idle", 0, 0, 1),
        ("unit", 24, 110, 2),
        ("unit#1", 28, 120, 3),
        ("_Total", 0, 0, 6),
    ]
    .into_iter()
    .map(|(name, pid, elapsed_time, n)| Row {
        name: name.into(),
        pid,
        elapsed_time,
        observed: 130,
        frequency: 10_000_000,
        working_set: n,
        private_bytes: n,
        virtual_bytes: n,
        thread_count: n as u32,
        handle_count: n as u32,
    })
    .collect()
}

#[test]
fn only_the_two_retired_git_identities_in_the_reviewed_stop_may_use_a_snapshot() -> Result<()> {
    for (pid, previous, current) in SLOTS {
        let boot = previous + 4_000_000_000;
        let original =
            json!({"pid":pid,"executable":r"D:\tools\git.exe","started":previous.to_string()});
        assert_eq!(
            assigned(&MEASUREMENT, &original, boot)?,
            Some((pid, current))
        );
        assert_eq!(assigned(&RESTORE, &original, boot)?, None);
        assert!(assigned(&MEASUREMENT, &original, previous).is_err());
        assert!(assigned(&MEASUREMENT, &original, current + 1).is_err());
        for (k, v) in [
            ("pid", json!(46)),
            ("started", json!((previous + 1).to_string())),
            ("executable", json!(r"D:\tools\worker.exe")),
        ] {
            let mut different = original.clone();
            different[k] = v;
            assert_eq!(assigned(&MEASUREMENT, &different, boot)?, None);
        }
    }
    Ok(())
}

#[test]
fn complete_counters_unique_ids_frequency_and_the_control_handle_are_required() -> Result<()> {
    assert_eq!(
        table(rows(), (24, 110))?,
        BTreeMap::from([(24, 110), (28, 120)])
    );
    assert!(table(rows(), (24, 111)).is_err());
    for i in 0..4 {
        let mut missing = rows();
        missing.remove(i);
        assert!(table(missing, (24, 110)).is_err());
        let mut repeat = rows();
        repeat.push(repeat[i].clone());
        assert!(table(repeat, (24, 110)).is_err());
    }
    for i in 0..10 {
        let mut bad = rows();
        let row = &mut bad[2];
        match i {
            0 => row.frequency = 1,
            1 => row.elapsed_time = 0,
            2 => row.elapsed_time = 131,
            3 => row.pid = 24,
            4 => row.working_set += 1,
            5 => row.private_bytes -= 1,
            6 => row.virtual_bytes = u64::MAX,
            7 => row.thread_count -= 1,
            8 => row.handle_count += 1,
            _ => row.name.clear(),
        }
        assert!(table(bad, (24, 110)).is_err());
    }
    Ok(())
}

#[test]
fn a_second_sample_must_have_every_exact_reused_creation_time() -> Result<()> {
    let expected = BTreeMap::from([(24, 110), (28, 120)]);
    observe(&BTreeMap::new(), || {
        panic!("ordinary handles need no snapshot")
    })?;
    observe(&expected, || table(rows(), (24, 110)))?;
    assert!(observe(&expected, || Err("counter unavailable".into())).is_err());
    for wrong in [
        BTreeMap::new(),
        BTreeMap::from([(24, 110)]),
        BTreeMap::from([(24, 110), (28, 121)]),
    ] {
        assert!(observe(&expected, || Ok(wrong)).is_err());
    }
    Ok(())
}
