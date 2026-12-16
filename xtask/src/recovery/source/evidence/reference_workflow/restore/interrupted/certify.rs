//! 测量专用采集与原件重建。只在采集时进入原运行窗口，历史读取不获取工作锁。
use super::{
    super::{
        super::{local::OriginalWork, proof},
        begin::{BeginInputs, SealedBegin, independent_plan},
        completed::check_registration,
    },
    Document, Operation, Original, Result, combine, document,
    materialized::{Measurement, Source},
    now_order_key, path,
};
use crate::recovery::{
    clone::native::target_verify::{guard::Inputs, input::request_review::Kind},
    inputs::{
        independent_b1::Verified,
        measurement::resumed::{self, archive::Archive, fifth::approved::Approved as Generation},
        target::read_review,
        target_plan::{evidence::Frame, independent},
    },
    runtime::dataset_authority::reads,
};
use serde_json::{Value, json};
use std::path::Path;

pub(in crate::recovery) fn measure_interrupted(
    backend: &Path,
    archive: &Archive,
    generation: &Generation,
    directory: &Path,
    review_expired: bool,
    check: &dyn Fn() -> Result<()>,
) -> Result<Value> {
    let measurement = Measurement {
        archive,
        generation,
        review_expired,
    };
    check()?;
    let result: Result<Value> = (|| {
        let (report, original) = super::session(
            backend,
            &archive.request,
            directory,
            check,
            Operation::Measure(&measurement),
        )?;
        original.check(false)?;
        let previous = &archive.report.value["observation"];
        let copy = if review_expired {
            take_review(report, previous)?
        } else {
            take_copy(report, previous, directory)?
        };
        original.check(false)?;
        Ok(copy)
    })();
    combine(result, check())
}

fn take_review(mut report: Value, previous: &Value) -> Result<Value> {
    let review = report
        .as_object_mut()
        .and_then(|body| body.remove("observed"))
        .ok_or("缺少产品超时登记审阅")?;
    report["observed"] = previous["observed"].clone();
    if !previous["observed"].is_object()
        || report != *previous
        || review["kind"] != "measurement-registration-review"
        || review["remote_writes"] != 0
        || review["restore_qualified"] != false
        || review["write_authorized"] != false
        || review["measurement_issued"] != false
        || !matches!(review["status"].as_str(), Some("running" | "failed"))
    {
        return Err("登记审阅必须保持同一原始绑定，不授予操作权限或测量资格".into());
    }
    Ok(review)
}

fn take_copy(mut report: Value, previous: &Value, directory: &Path) -> Result<Value> {
    let copy = report
        .as_object_mut()
        .and_then(|body| body.remove("observed"))
        .ok_or("测量没有返回完整签收")?;
    if !previous["observed"].is_object()
        || copy["kind"] != resumed::KIND
        || copy["format_version"] != 2
        || copy["restore_qualified"] != false
        || copy["automatic_retry_permitted"] != false
        || copy["verified_objects"] != 256
        || copy["failed"] != previous["failed"]
        || document::binding_shape(&copy["product_observation"], "本次测量产品证据")?.path
            != directory.join("product.json")
    {
        return Err("观察结果不是原失败副本的测量专用证明".into());
    }
    report["observed"] = previous["observed"].clone();
    if report != *previous {
        return Err("测量会话与原观察的失败、写入或来源绑定不同".into());
    }
    Ok(copy)
}

// 与输入层的静态读取窗口和同一第五代保护共同使用。此处不判断当前角色是否停机，
// 也不以业务启动后的可变数据替换已签收的两次实像。
pub(in crate::recovery) fn with_materialized<T>(
    backend: &Path,
    archive: &Archive,
    generation: &Generation,
    directory: &Path,
    product: &Document,
    visit: impl FnOnce(&Verified<'_>, &Document, &Value) -> Result<T>,
) -> Result<T> {
    if !reads::is_active()
        || product.path != directory.join("product.json")
        || directory.parent() != archive.result.path.parent()
    {
        return Err("测量归档必须在读取窗口内使用原续传同级的独立产品证据".into());
    }
    let input = &archive.request.value;
    let original = Original::read(backend, input, directory)?;
    let history = History::open(backend, input, &original)?;
    let plan = independent_plan(&history.reference, &history.target)?;
    let work = path(&plan["work_dir"])?;
    let owner = OriginalWork::read_completed(backend, plan, history.begin.work())?;
    let check_owner = |selected: &Path, projected: &Value| {
        check_selection(work, plan, selected, projected)?;
        owner.check_completed(selected, projected)?;
        original.check(false)
    };
    let frame = Frame::published(backend, &history.reference, history.target.clone())?;
    check_owner(work, plan)?;
    let (verified, _) =
        independent::verify_owned(backend, &frame, &check_owner, Default::default())?;
    let check = || {
        product.assert_unchanged()?;
        history.check()?;
        frame.check()?;
        // Verified::check 会再次调用 check_owner，复核无锁状态和完整目录归属。
        verified.check()
    };
    let result: Result<T> = (|| {
        let [backup, _, _, _, product_plan] = frame.evidence.as_slice() else {
            return Err("原目标计划缺少五份独立证据".into());
        };
        let inputs = history.inputs(plan, backup, product_plan)?;
        let proof = history
            .begin
            .verify_images(backend, &inputs, &history.running)?;
        if *proof.plan_hash() != history.running.value["plan_hash"]
            || verified.reference_plan() != plan
            || verified.backup.manifest != history.manifest.value
            || verified.arm.target_request.execution != original.execution
        {
            return Err("原运行产品、初始化、正式清单或执行根与当前投影不同".into());
        }
        let (init_binding, initialized) = verified.arm.initialized()?;
        if *init_binding != history.target.value["fresh_target"]["initialized"] {
            return Err("原初始化与独立目标计划的绑定不同".into());
        }
        let request = &verified.arm.target_request.document;
        let review = read_review(
            backend,
            &request.value["review"],
            Kind::B1RuntimeMeasurement,
        )?;
        let bindings = history.bindings(backup);
        let source = Source {
            backend,
            backup_root: inputs.root,
            initialized: &initialized.value,
            initialized_directory: initialized.path.parent().ok_or("原测量初始化缺少目录")?,
            original: resumed::Original {
                plan,
                target: &history.target,
                request,
                measurement_review: &review,
                manifest: &history.manifest,
                running: &history.running,
                failed: &original.failed,
                bindings: &bindings,
                writes: &original.writes,
            },
        };
        let measurement = Measurement {
            archive,
            generation,
            review_expired: false,
        };
        let held = || {
            proof.check()?;
            initialized.assert_unchanged()?;
            review.assert_unchanged()
        };
        let result = (|| {
            let projection = measurement.inspect(&source)?;
            let copy = measurement.project(&source, &projection, product)?;
            held()?;
            check()?;
            visit(&verified, &history.registration, &copy)
        })();
        combine(result, held())
    })();
    combine(result, check())
}

fn check_selection(work: &Path, plan: &Value, selected: &Path, projected: &Value) -> Result<()> {
    if selected != work || projected != plan {
        return Err("独立投影与原失败工作目录或完整参考计划不一致".into());
    }
    Ok(())
}

struct History {
    reference: Document,
    target: Document,
    registration: Document,
    manifest: Document,
    running: Document,
    begin: SealedBegin,
    files: Inputs,
}

impl History {
    fn open(backend: &Path, input: &Value, original: &Original) -> Result<Self> {
        let read = |descriptor: &Value, label: &str| {
            document::bound_file(backend, descriptor, label).map(|(_, doc)| doc)
        };
        let reference = read(&input["reference_plan"], "原参考计划")?;
        let target = read(&input["target_plan"], "原目标计划")?;
        let plan = independent_plan(&reference, &target)?;
        let registration = read(&input["runtime_registration"], "原运行登记")?;
        check_registration(&registration, &reference, &target)?;
        let failed = &original.failed.value;
        let running = read(&failed["record"], "原开始记录")?;
        let begin = SealedBegin::open(backend, plan, &target.value, &running)?;
        let backup = read(&target.value["backup_receipt"], "原备份")?;
        let manifest = read(&backup.value["result"]["manifest"], "原备份清单")?;
        if failed["begin_receipt"] != document::binding(begin.receipt())
            || failed["backup_receipt"] != document::binding(&backup)
            || failed["runtime_registration"] != document::binding(&registration)
            || failed["target_plan"] != document::binding(&target)
        {
            return Err("原中断收据与开始签收、登记或计划不一致".into());
        }
        proof::interrupted_record(
            &json!({
                "plan":plan,"manifest":manifest.value,"record":running.value,
                "product_plan":target.value["product_plan"],
            }),
            failed,
            now_order_key(),
        )?;
        let files = Inputs::open(
            [
                &reference,
                &target,
                &registration,
                &running,
                &manifest,
                &backup,
            ]
            .map(|doc| doc.path.clone()),
        )?;
        backup.assert_unchanged()?;
        let history = Self {
            reference,
            target,
            registration,
            manifest,
            running,
            begin,
            files,
        };
        history.check()?;
        Ok(history)
    }

    fn inputs<'a>(
        &'a self,
        plan: &'a Value,
        backup: &'a Document,
        product_plan: &'a Document,
    ) -> Result<BeginInputs<'a>> {
        let root = path(&backup.value["result"]["backup_root"])?;
        if document::binding(backup) != self.target.value["backup_receipt"]
            || self.manifest.path != root.join("manifest.json")
            || document::binding(&self.manifest) != backup.value["result"]["manifest"]
            || product_plan.value != self.target.value["product_plan"]
        {
            return Err("原产品计划、备份或清单未绑定同一恢复登记".into());
        }
        Ok(BeginInputs {
            root,
            reference: &self.reference,
            plan,
            backup_receipt: backup,
            target: &self.target,
            manifest: &self.manifest,
            registration: &self.registration,
            product_plan,
        })
    }

    fn bindings(&self, backup: &Document) -> Value {
        json!({
            "target_side":self.target.value["target_side"],"target_plan":document::binding(&self.target),
            "backup_receipt":document::binding(backup),"record":document::binding(&self.running),
            "begin_receipt":document::binding(self.begin.receipt()),
            "runtime_registration":document::binding(&self.registration),
        })
    }

    fn check(&self) -> Result<()> {
        self.files.check()?;
        self.begin.check()?;
        for doc in [
            &self.reference,
            &self.target,
            &self.registration,
            &self.manifest,
            &self.running,
        ] {
            doc.assert_unchanged()?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../../../../../../tests/unit/recovery/source/evidence/reference_workflow/restore/interrupted/certify.rs"]
mod tests;
