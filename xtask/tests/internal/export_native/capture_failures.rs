use std::io::Write;

use super::*;

#[test]
fn source_generation_change_after_dump_preserves_sql_and_prevents_publication() {
    let fixture = Fixture::new();
    let context = context(&fixture);
    let mut rows = system_rows();
    add_cleanup(&mut rows, 0, CLEANUPS[0].1);
    let script = Script::new(&context, rows, false);
    let output = context.output();
    let dump = output.join("databases/shared-control.sql");
    let original = RefCell::new(None);
    let generation = || {
        let head = if dump.is_file() {
            let bytes = fs::read(&dump)?;
            assert!(original.borrow_mut().replace(bytes).is_none());
            "c"
        } else {
            "a"
        };
        Ok(json!({"source":{"head":head.repeat(40)}}))
    };

    let error = capture::capture_data(&context, &script, &generation, &|| Ok(()))
        .unwrap_err()
        .to_string();

    assert_eq!(error, "源导出期间源码、构建、配置、producer 或工具代次变化");
    let original = original.into_inner().unwrap();
    assert!(original.starts_with(b"-- ryframe-reference-data-v1\n"));
    assert_eq!(fs::read(&dump).unwrap(), original);
    let expected = BUCKETS
        .iter()
        .map(|bucket| Observation::Owner((*bucket).to_owned()))
        .chain([Observation::InventoryBefore])
        .collect::<Vec<_>>();
    assert_eq!(*script.observations.borrow(), expected);
    assert!(!output.join("objects").exists());
    assert!(!output.join("generation-after.json").exists());
    assert_no_publication(&output);
}

struct AppendToDump {
    script: Script,
    last_owner: PathBuf,
    dump: PathBuf,
    original: RefCell<Option<Vec<u8>>>,
}

impl Transport for AppendToDump {
    fn run(&self, command: CommandSpec) -> crate::Result<CommandOutput> {
        self.script.run(command)
    }

    fn s3(&self, request: Request) -> crate::Result<Value> {
        let at_last_owner = matches!(
            &request.operation,
            Operation::Get { destination, .. } if destination == &self.last_owner
        );
        let response = self.script.s3(request)?;
        if at_last_owner {
            let original = fs::read(&self.dump)?;
            assert!(self.original.borrow_mut().replace(original).is_none());
            fs::OpenOptions::new()
                .append(true)
                .open(&self.dump)?
                .write_all(b"unexpected")?;
        }
        Ok(response)
    }
}

#[test]
fn malformed_dump_after_object_capture_preserves_evidence_and_prevents_publication() {
    let fixture = Fixture::new();
    let context = context(&fixture);
    let mut rows = system_rows();
    add_cleanup(&mut rows, 0, CLEANUPS[0].1);
    let output = context.output();
    let object = output
        .join("objects")
        .join(sha(format!("uploads:{OBJECT_KEY}").as_bytes()));
    let transport = AppendToDump {
        script: Script::new(&context, rows, false),
        last_owner: object.join("owner-after-uploads.bin"),
        dump: output.join("databases/shared-control.sql"),
        original: RefCell::new(None),
    };

    let error = run(&context, &transport).unwrap_err().to_string();

    assert_eq!(error, "SQL 行结构无效或包含多语句");
    let original = transport.original.into_inner().unwrap();
    let mutated = [original.as_slice(), b"unexpected"].concat();
    assert_eq!(fs::read(&transport.dump).unwrap(), mutated);
    assert_eq!(fs::read(object.join("object.bin")).unwrap(), b"data");
    assert_eq!(
        fs::read_to_string(&transport.last_owner).unwrap(),
        "ryframe-owner:v1:fixture-source:object-storage:uploads"
    );
    assert!(object.join("capture.json").is_file());
    assert!(!output.join("generation-after.json").exists());
    assert_no_publication(&output);
}
