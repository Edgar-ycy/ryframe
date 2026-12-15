use super::*;

#[test]
fn candidate_successor_requires_inventory_from_one_observation() -> Result<()> {
    let plan = Path::new("root/plan.json");
    let path = Path::new("root/cache-observation-a/observation.json");
    let receipt = Path::new("root/cache-observation-a/inventory/inventory.json");
    location(plan, path, receipt)?;
    for bad in [
        "root/cache-observation-b/inventory/inventory.json",
        "root/cache-observation-a/inventory.json",
        "other/cache-observation-a/inventory/inventory.json",
    ] {
        assert!(location(plan, path, Path::new(bad)).is_err());
    }
    assert!(location(Path::new("other/plan.json"), path, receipt).is_err());
    Ok(())
}

#[test]
fn candidate_successor_holds_intent_and_refuses_replay() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let intent = temp.path().join("intent.json");
    let value = json!({"automatic_retry":false});
    document::publish_new(&intent, &value, "独占意图")?;
    let held = Inputs::hold_file(&intent)?;
    assert!(document::publish_new(&intent, &value, "重复意图").is_err());
    assert!(std::fs::write(&intent, b"{}").is_err());
    assert!(std::fs::rename(&intent, temp.path().join("other.json")).is_err());
    held.check()?;
    assert_eq!(document::read(&intent)?, value);
    Ok(())
}
