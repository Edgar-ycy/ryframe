use super::Checkpoints;

#[test]
fn image_and_write_require_separate_equivalence_and_live_checks() {
    let images = Checkpoints::new("independent-image");
    let writes = Checkpoints::new("independent-restore");
    let good = || Ok(true);
    let bad = || -> crate::Result<bool> { Err("现场变化".into()) };
    assert!(images.check(bad, || panic!("完整检查失败")).is_err());
    assert_eq!(images.calls.get(), 0);
    assert!(images.check(good, bad).is_err());
    assert!(!images.compared.get());
    images.check(good, good).unwrap();
    assert!(writes.check(good, || Ok(false)).is_err());
    assert!(!writes.compared.get());
    writes.check(good, good).unwrap();
    for state in [&images, &writes] {
        let before = state.elapsed.get();
        assert!(state.check(|| panic!("重复完整检查"), bad).is_err());
        assert_eq!(state.calls.get(), 3);
        assert!(state.elapsed.get() >= before);
    }
}
