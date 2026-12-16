use super::*;

#[test]
fn runtime_excludes_every_scope_in_both_directions() {
    let root = std::env::current_dir().unwrap();
    let output = root.join("runtime");
    let mut relation = json!({"collision_projection":{}});
    let sides = ["seed", "previous_candidate", "measurement", "candidate"];
    for side in sides {
        relation["collision_projection"][side] = json!({"paths":[{"identity":root.join(side)}]});
    }
    disjoint(&relation, &output).unwrap();
    for side in sides {
        let mut invalid = relation.clone();
        for occupied in [root.clone(), output.clone(), output.join("tmp")] {
            invalid["collision_projection"][side]["paths"][0]["identity"] = json!(occupied);
            assert!(disjoint(&invalid, &output).is_err());
        }
        #[cfg(windows)]
        {
            invalid["collision_projection"][side]["paths"][0]["identity"] =
                json!(root.join("RUNTIME"));
            assert!(disjoint(&invalid, &output).is_err());
        }
        invalid["collision_projection"][side]["paths"] = json!([]);
        assert!(disjoint(&invalid, &output).is_err());
    }
}

#[test]
fn private_runtime_uses_only_its_own_empty_tmp_and_rejects_substitution() {
    let temp = tempfile::tempdir().unwrap();
    let root =
        crate::recovery::fixture_control::portable_path(&fs::canonicalize(temp.path()).unwrap());
    let directory = root.join(".local-tests").join("runtime");
    fs::create_dir_all(&directory).unwrap();
    let tmp = directory.join("tmp");
    fs::create_dir(&tmp).unwrap();
    let (device, inode) =
        common::device_inode_for(&tmp, &fs::symlink_metadata(&tmp).unwrap()).unwrap();
    let identity = json!({"path":tmp,"device":device,"inode":inode});
    verify_temporary(&root, &tmp, &identity, true).unwrap();
    assert_eq!(
        runtime_document(&tmp).unwrap(),
        json!({"environment":{"APP_ENV":"test","TEMP":tmp,"TMP":tmp}})
    );
    fs::rename(&tmp, directory.join("previous")).unwrap();
    fs::create_dir(&tmp).unwrap();
    assert!(verify_temporary(&root, &tmp, &identity, true).is_err());
    let previous = directory.join("previous");
    let original = json!({"path":previous,"device":device,"inode":inode});
    verify_temporary(&root, &previous, &original, true).unwrap();
    fs::write(previous.join("residue"), b"retained").unwrap();
    assert!(verify_temporary(&root, &previous, &original, true).is_err());
}

#[test]
fn runtime_readback_rejects_unbound_scope_alias_and_side_files() -> Result<()> {
    let scratch = tempfile::tempdir()?;
    let root = crate::recovery::fixture_control::portable_path(&fs::canonicalize(scratch.path())?);
    let parent = root.join(".local-tests");
    let directory = parent.join("sibling");
    fs::create_dir_all(&directory)?;
    #[cfg(windows)]
    crate::windows_acl::secure_directory(&directory)?;
    files::private_permissions(&directory, true)?;
    let tmp = directory.join("tmp");
    fs::create_dir(&tmp)?;
    files::private_permissions(&tmp, true)?;
    let path = directory.join("environment.json");
    native::publish_new(&path, &runtime_document(&tmp)?, "测试私有环境")?;
    files::private_permissions(&path, false)?;
    let mut relation = json!({"format_version":2,"kind":"ryframe-candidate-successor-relationship",
        "ready_for_execution":false,"restore_qualified":false,"remote_writes":0,"target":{"scope_id":"test-next"},"collision_projection":{}});
    for side in ["seed", "previous_candidate", "measurement", "candidate"] {
        relation["collision_projection"][side] = json!({"paths":[{"identity":parent.join(side)}]});
    }
    let original = parent.join("relation.json");
    native::publish_new(&original, &relation, "测试关系")?;
    let descriptor = common::binding(&original)?;
    let receipt = verify_material(&root, &directory, &descriptor, &relation, false, true)?;
    let output = directory.join(RECEIPT);
    native::publish_new(&output, &receipt, "测试收据")?;
    files::private_permissions(&output, false)?;
    let issued = common::binding(&output)?;
    let receive =
        |candidate: &Value, first| read_verified(&root, candidate, &descriptor, &relation, first);
    // 没有完整历史的模拟关系只能验证文件协议，不能通过正式接收。
    assert!(read(&root, &issued, &descriptor, true).is_err());
    let (environment, temporary) = receive(&issued, true)?;
    assert_eq!(environment, common::binding(&path)?);
    assert_eq!(common::directory_identity(&root, &temporary)?, tmp);
    let mut wrong = issued.clone();
    wrong["sha256"] = json!("0".repeat(64));
    assert!(receive(&wrong, true).is_err());
    wrong["sha256"] = issued["sha256"].clone();
    wrong["path"] = json!(directory.join(".").join(RECEIPT));
    assert!(receive(&wrong, false).is_err());
    fs::write(tmp.join("used"), b"managed")?;
    assert!(receive(&issued, true).is_err());
    assert_eq!(receive(&issued, false)?, (environment, temporary));
    let mut forged = receipt.clone();
    forged["scope_id"] = json!("old");
    fs::write(&output, document::canonical_bytes(&forged)?)?;
    assert!(receive(&common::binding(&output)?, false).is_err());
    fs::write(&output, document::canonical_bytes(&receipt)?)?;
    fs::write(directory.join("failed.json"), b"{}")?;
    assert!(receive(&issued, false).is_err());
    Ok(())
}
