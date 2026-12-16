//! 独立批准只在首次领用前核验。调用方另持三锁、核验原件与现场，排除已领用或未决意图。
//! 所有摘要均来自独立批准记录，不能从本次待验文件自签。此模块不创建授权或写入意图。
use super::{Document, Fifth, Result, Value, binding, document, json};
use crate::recovery::inputs::domain::scope_identifier;

pub(in crate::recovery) struct Pins<'a> {
    pub approval_sha256: &'a str,
    pub review_sha256: &'a str,
    pub marker_close_sha256: &'a str,
    // 第五代使用内层 generation 的规范内容摘要，其余四项使用文件原始字节摘要。
    pub current_generation_sha256: &'a str,
    pub report_sha256: &'a str,
}

impl Fifth<'_> {
    // 仅在外层已重建原任务、核验 v2 审阅和同一份上传索引后调用。
    pub(in crate::recovery) fn verify_approval<'a>(
        &self,
        pins: Option<&Pins<'_>>,
        approval: &'a Document,
        report: &Document,
        review: &Document,
        registration: &Value,
        ordered: &Value,
    ) -> Result<&'a Value> {
        check_pins(pins, approval, report, review, self.close, self.generation)?;
        check_documents(approval, report, review, self.close, self.generation)?;
        // 复用原次序与现场键集检查。禁止重排、替换、重发第 39 项或扩至其他桶。
        self.check_range(report, review, &approval.value, registration, ordered)?;
        Ok(&approval.value)
    }
}

fn check_pins(
    pins: Option<&Pins<'_>>,
    approval: &Document,
    report: &Document,
    review: &Document,
    close: &Document,
    generation: &Document,
) -> Result<()> {
    let pins = pins.ok_or("未登记独立批准的五项摘要，禁止领用")?;
    if [approval, report, review, close, generation]
        .iter()
        .any(|file| file.raw.is_empty())
    {
        return Err("五项批准原件不能使用空文件".into());
    }
    for (name, expected, actual) in [
        ("原批准", pins.approval_sha256, approval.sha256()),
        ("第五代审阅", pins.review_sha256, review.sha256()),
        ("标记补回签收", pins.marker_close_sha256, close.sha256()),
        (
            "第五代规范内容",
            pins.current_generation_sha256,
            document::hash(&generation.value)?,
        ),
        ("中断观察", pins.report_sha256, report.sha256()),
    ] {
        document::digest(&json!(expected), name)?;
        if expected != actual {
            return Err(format!("{name}与独立批准的精确摘要不符").into());
        }
    }
    Ok(())
}

fn check_documents(
    approval: &Document,
    report: &Document,
    review: &Document,
    close: &Document,
    generation: &Document,
) -> Result<()> {
    let parent = report.path.parent().ok_or("原观察缺少父目录")?;
    let value = &review.value;
    let scope = document::text(&value["scope"], "原独立测量范围")?;
    scope_identifier(scope)?;
    if !parent.is_absolute()
        || [approval, review, close]
            .iter()
            .any(|doc| doc.path.parent() != Some(parent))
        || [review, report, close]
            .iter()
            .any(|doc| doc.path == approval.path)
        || approval.value
            != json!({
                "format_version":1,"kind":"interrupted-copy-object-approval",
                "operation":"put-if-absent","scope_id":scope,
                "observation":binding(report),"review":binding(review)
            })
    {
        return Err("只接受原观察同级的独立批准及其绑定的单份审阅".into());
    }
    for doc in [review, report, close] {
        if doc.raw != document::canonical_bytes(&doc.value)? {
            return Err("正式审阅、原观察或标记收口并非原规范字节".into());
        }
    }
    document::binding_shape(&report.value["request"], "原中断观察请求")?;
    if value["format_version"] != 2
        || value["kind"] != "p16-r2-object-reconciliation-review"
        || value["operation"] != "conditional_create_missing_objects_only"
        || value["if_none_match"] != "*"
        || value["remote_writes"] != 0
        || value["observation"] != binding(report)
        || value["observation_request"] != report.value["request"]
        || value["marker_close"] != binding(close)
        || close.value["report"] != binding(report)
        || value["current"]["binding"]["generation"] != binding(generation)
        || value["current_generation_sha256"] != document::hash(&generation.value)?
        || [
            "ready_for_execution",
            "automatic_retry_permitted",
            "successor_authorized",
            "restore_qualified",
            "measurement_qualified",
        ]
        .iter()
        .any(|&key| value[key] != false)
    {
        return Err("第五代审批须独立绑定同一原观察、签收和只读审阅".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/inputs/measurement/resumed/fifth/approval.rs"]
mod tests;
