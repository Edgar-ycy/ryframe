use super::*;

#[test]
fn source_to_seed_reads_only_the_local_source_and_propagates_loss() {
    let backend = Path::new("backend");
    let run = backend.join("seed-run");
    let mut calls = Vec::new();
    let error = select_source_storage(
        backend,
        &run,
        &json!({"copy_stage":"source_to_seed"}),
        |root, directory, side| {
            assert_eq!(root, backend);
            calls.push((directory.to_owned(), side));
            Err("原登记源存储已退出".into())
        },
        |_, _| panic!("首次复制不能解析继承来源"),
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "原登记源存储已退出");
    assert_eq!(calls, [(run, CloneSide::Source)]);
}

#[test]
fn seed_to_arm_requires_the_published_seed_target_and_propagates_loss() {
    let backend = Path::new("backend");
    let run = backend.join("arm-run");
    let seed = backend.join("seed-run");
    let manifest = json!({"copy_stage":"seed_to_arm","source_request":{"id":"original"}});
    let storage = json!({"generation":7});
    for stopped in [false, true] {
        let mut calls = Vec::new();
        let observed = select_source_storage(
            backend,
            &run,
            &manifest,
            |root, directory, side| {
                assert_eq!(root, backend);
                calls.push((directory.to_owned(), side));
                match side {
                    CloneSide::Source => Ok(None),
                    CloneSide::Target if stopped => Err("继承的 seed 存储已退出".into()),
                    CloneSide::Target => Ok(Some(storage.clone())),
                }
            },
            |root, selected| {
                assert_eq!(root, backend);
                assert_eq!(selected, &manifest);
                Ok(json!({
                    "directory":seed,
                    "source_request":manifest["source_request"],
                    "storage":{"storage":storage}
                }))
            },
        );
        assert_eq!(
            calls,
            [
                (run.clone(), CloneSide::Source),
                (seed.clone(), CloneSide::Target)
            ]
        );
        if stopped {
            assert_eq!(observed.unwrap_err().to_string(), "继承的 seed 存储已退出");
        } else {
            assert_eq!(observed.unwrap(), Some(storage.clone()));
        }
    }
}
