//! DevEx 性能验证只读观察同一正式恢复运行代次。
use std::path::Path;

use serde_json::{Value, json};

use super::{
    bind::control::{Control, Operation},
    dataset_authority::{check, commands, cross, inputs::Inputs, path, reads::Window, schema},
    verify,
};
use crate::{
    Result,
    cli::RuntimeSources,
    local_test_path::{LocalTestPathKind, validate_absolute_path},
    recovery::{
        clone::native::json as strict,
        inputs::document::{self, Document},
    },
};

#[path = "performance_identity.rs"]
mod identity;
pub(crate) const MEASUREMENT_RUNTIME: &str = schema::MEASUREMENT;
pub(crate) const MEASUREMENT_SOURCE: &str = super::dataset_authority::independent::MEASUREMENT;
pub(crate) use identity::{identity_proof, measurement_authority, validate_identity_receipt};

pub(crate) fn observe(
    driver: &Path,
    backend: &Path,
    frontend: &Path,
    receipts: &Value,
) -> Result<Value> {
    let window = Window::direct()?;
    let mut inputs = Inputs::new(driver);
    #[cfg(windows)]
    let mut source = None;
    let selected: Result<_> = (|| {
        validate_absolute_path(driver, LocalTestPathKind::ExistingDirectory)?;
        let explicit = Explicit::read(&mut inputs, receipts)?;
        let before = explicit.control(driver, &mut inputs)?;
        #[cfg(windows)]
        {
            source = super::status::service_source(
                &before.snapshot["binding"],
                &before.launch.value["request"],
                &mut inputs,
            )?;
        }
        Ok((explicit, before))
    })();
    let (explicit, before) = match selected {
        Ok(value) => value,
        Err(error) => return window.finish(inputs.finish(Err(error))),
    };
    let observe = |inputs: &mut Inputs| -> Result<Value> {
        let observed = explicit.online(driver, backend, frontend, &before, inputs);
        let after = explicit.control(driver, inputs).and_then(|current| {
            check(
                current.same_generation_as(&before),
                "性能核验期间恢复运行生命周期或代次发生变化",
            )
        });
        let observed = finish(observed, after)?;
        Ok(json!({
            "generation":before.launch.value["generation"],
            "lifecycle":before.snapshot["lifecycle"],
            "verification":observed.reply(&explicit.runtime),
        }))
    };
    #[cfg(windows)]
    if let Some(source) = source {
        use super::bind::ownership::{Owner, control_root};
        // 慢速构建来源与业务探针不占服务锁。每次只在短锁内验证第五代活体。
        window.finish(inputs.finish(Ok(())))?;
        drop(window);
        let control = control_root(driver)?;
        let services = || {
            Owner::with(&control, &before.operation, |owner| {
                verify::check_services(driver, &source, owner)
            })
        };
        services()?;
        let result = (|| {
            let window = Window::direct()?;
            let verified = observe(&mut inputs);
            window.finish(inputs.finish(verified))
        })();
        return inputs.finish(finish(result, services()));
    }
    let result = observe(&mut inputs);
    window.finish(inputs.finish(result))
}

struct Explicit {
    runtime: Document,
    target: Document,
    registration: Document,
    launch: Document,
}

impl Explicit {
    fn read(inputs: &mut Inputs, receipts: &Value) -> Result<Self> {
        strict::exact(
            receipts,
            &[
                "runtime_receipt",
                "target_plan",
                "runtime_registration",
                "runtime_launch",
            ],
            "性能恢复运行收据绑定",
        )?;
        let explicit = Self {
            runtime: inputs.bound(&receipts["runtime_receipt"])?,
            target: inputs.bound(&receipts["target_plan"])?,
            registration: inputs.bound(&receipts["runtime_registration"])?,
            launch: inputs.bound(&receipts["runtime_launch"])?,
        };
        schema::performance_runtime(&explicit.runtime.value)?;
        Ok(explicit)
    }

    fn control(&self, driver: &Path, inputs: &mut Inputs) -> Result<Control> {
        let control = Control::read(inputs, &self.launch.path, Operation::Verify)?;
        self.check_explicit(&control)?;
        let runtime = &self.runtime.value;
        let request = &control.launch.value["request"];
        check(
            commands::same_path(driver, &path(&request["tools"]["coordinator_root"])?)?
                && commands::same_path(
                    &path(&runtime["paths"]["runtime_dir"])?,
                    &path(&control.launch.value["runtime_directory"])?,
                )?
                && commands::same_path(&path(&runtime["paths"]["launch"])?, &self.launch.path)?
                && runtime["digests"]["launch"] == self.launch.sha256(),
            "性能恢复运行收据的协调根、当代目录或 launch 原始摘要不同",
        )?;
        Ok(control)
    }

    fn check_explicit(&self, control: &Control) -> Result<()> {
        let registration = document::binding(&self.registration);
        let target = document::binding(&self.target);
        check(
            control.snapshot["binding"]
                == json!({"registration":registration,"target_plan":target})
                && control.snapshot["registration"] == registration
                && control.snapshot["target_plan"] == target
                && control.snapshot["launch"] == document::binding(&self.launch)
                && control.launch.path == self.launch.path
                && control.launch.raw == self.launch.raw,
            "性能显式登记、目标计划或启动收据与原代次的路径或原始字节不同",
        )
    }

    fn online(
        &self,
        driver: &Path,
        backend: &Path,
        frontend: &Path,
        control: &Control,
        inputs: &mut Inputs,
    ) -> Result<verify::Observed> {
        let runtime = &self.runtime.value;
        let reference = inputs.bound(&control.snapshot["reference_plan"])?;
        let documents = cross::read(inputs, runtime)?;
        let authority = if runtime["kind"] == schema::MEASUREMENT {
            // online_bound 在同一窗口从完整复制与测量签收重建权威，禁止把描述符当作清单。
            control.launch.value["request"]["authority"].clone()
        } else {
            let plan = if crate::recovery::inputs::reference::is_independent_b1(&reference.value) {
                &reference.value["reference_plan"]
            } else {
                &reference.value
            };
            cross::verify(
                runtime,
                &self.target.value,
                plan,
                &documents.bindings.value["manifest"],
                &documents,
            )?
        };
        let adapter = &authority["backend_adapter_contract"];
        let (adapter_contract, product_backend) = if adapter.is_null() {
            (None, None)
        } else {
            (
                Some(strict::text(adapter, "性能恢复后端适配合同")?.to_owned()),
                Some(path(&runtime["paths"]["backend_product_root"])?),
            )
        };
        let sources = RuntimeSources {
            source_backend: backend.to_owned(),
            source_frontend: frontend.to_owned(),
            adapter_contract,
            product_backend,
        };
        super::validate_sources(&sources)?;
        verify::online_bound(
            driver,
            &sources,
            &documents.bindings.path,
            runtime,
            &authority,
            inputs,
        )
    }
}

fn finish<T>(result: Result<T>, after: Result<()>) -> Result<T> {
    match (result, after) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(after)) => {
            Err(format!("{error}；性能恢复运行控制后验同时失败：{after}").into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_runtime_control_requires_each_original_binding_and_launch_bytes() -> Result<()> {
        let document = |name: &str| Document {
            path: name.into(),
            raw: b"{}".to_vec(),
            value: json!({}),
        };
        let explicit = Explicit {
            runtime: document("runtime.json"),
            target: document("target.json"),
            registration: document("registration.json"),
            launch: document("runtime-launch.json"),
        };
        let registration = document::binding(&explicit.registration);
        let target = document::binding(&explicit.target);
        let mut control = Control {
            launch: explicit.launch.clone(),
            directory: "generation-0001".into(),
            operation: "runtime-verify".into(),
            snapshot: json!({
                "binding":{"registration":registration,"target_plan":target},
                "registration":registration,"target_plan":target,"launch":document::binding(&explicit.launch),
            }),
        };
        explicit.check_explicit(&control)?;
        for field in ["binding", "registration", "target_plan", "launch"] {
            let original = std::mem::replace(&mut control.snapshot[field], Value::Null);
            assert!(explicit.check_explicit(&control).is_err(), "{field}");
            control.snapshot[field] = original;
        }
        control.launch.raw = b"{}\n".to_vec();
        assert!(explicit.check_explicit(&control).is_err());
        Ok(())
    }

    #[test]
    fn performance_failure_preserves_the_runtime_control_postcheck_failure() {
        let error = finish::<()>(Err("在线探针失败".into()), Err("原运行代次变化".into()))
            .unwrap_err()
            .to_string();
        assert!(error.contains("在线探针失败"));
        assert!(error.contains("原运行代次变化"));
    }

    #[test]
    fn performance_postcheck_requires_the_same_lifecycle_and_generation() {
        let observation = |lifecycle: &str, number| Control {
            launch: Document {
                path: "runtime-launch.json".into(),
                raw: b"{}".to_vec(),
                value: json!({}),
            },
            directory: "runtime".into(),
            operation: Operation::Verify.describe(&"a".repeat(64), &"b".repeat(64), number),
            snapshot: json!({
                "lifecycle": {"path":"lifecycle.json","bytes":45,"sha256":lifecycle.repeat(64)},
            }),
        };
        let before = observation("c", 1);
        assert!(observation("c", 1).same_generation_as(&before));
        assert!(!observation("d", 1).same_generation_as(&before));
        assert!(!observation("c", 2).same_generation_as(&before));
    }
}
